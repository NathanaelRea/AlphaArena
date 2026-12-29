#!/usr/bin/env python3
"""A small live dashboard for an STS2 training run.

    python3 benchmarks/sts2/dashboard.py RUN_DIR [--host HOST] [--port PORT] [--unit UNIT]

Shows curriculum, win rates, training metrics and optional diagnostic studies.
Anyone with dashboard access can adjust RUN_DIR/throttle. Bind only on a trusted network.
"""

import argparse
import json
import math
import os
import re
import sqlite3
import subprocess
import tempfile
import threading
import time
from collections import deque
from functools import lru_cache
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

BIN = 100  # updates per plotted point
WINDOW = 1000  # updates behind the dashboard's "current" win rates
LEVELS = list(range(11))
WEIGHTED = ("loss_pi", "loss_v", "entropy", "approx_kl", "clip_frac", "grad_norm")
COUNTERS = ("fresh_steps", "discarded_steps", "stale_steps", "skipped", "errors")
FIELDS = WEIGHTED + COUNTERS + (
    "version", "games_total", "time", "trained_steps_per_s", "games", "update_s",
    "minibatches", "explained_variance", "lr",
)
MAX_DIAGNOSTICS_BYTES = 1024 * 1024


def _number(x):
    return type(x) is int or (type(x) is float and math.isfinite(x))


def _object(value):
    return value if isinstance(value, dict) else {}


def _parse_object(data):
    try:
        obj = json.loads(data)
        if isinstance(obj, dict):
            json.dumps(obj, allow_nan=False)  # also reject overflows like 1e999
            return obj
    except (ValueError, RecursionError):
        pass
    return None


def _read_object(path, limit=1024 * 1024):
    """Read a bounded JSON object from a fixed path, ignoring incomplete writes."""
    try:
        if path.is_symlink() or not path.is_file():
            return None
        with path.open("rb") as f:
            data = f.read(limit + 1)
        return _parse_object(data) if len(data) <= limit else None
    except OSError:
        return None


@lru_cache(maxsize=512)
def _settings(key):
    try:
        parts = dict(part.split("=", 1) for part in key.split(","))
        return int(parts["ascension"]), parts.get("character", "").strip('"')
    except (ValueError, KeyError):
        return ()


def _row(d):
    row = {key: d[key] for key in FIELDS if _number(d.get(key))}
    floor = _object(d.get("scalars")).get("floor")
    if _number(floor):
        row["floor"] = floor
    per = {}
    for key, value in _object(d.get("by_settings")).items():
        cell = _object(value)
        n, rate = cell.get("n"), cell.get("win_rate")
        if not _number(n) or n <= 0 or not _number(rate):
            continue
        for slot in _settings(key):
            if slot != "":
                count, wins = per.get(slot, (0, 0.0))
                per[slot] = count + n, wins + rate * n
    row["per"] = per
    return row


def _mean(rows, key, weight=None):
    total = count = 0
    for row in rows:
        n = row.get(weight, 0) if weight else 1
        if key in row and n > 0:
            total += row[key] * n
            count += n
    return total / count if count else None


def _learning(rows):
    # learner.mojo divides these six sums by *accepted* minibatches.
    out = {key: _mean(rows, key, "minibatches") for key in WEIGHTED}
    out["explained_variance"] = _mean(rows, "explained_variance")
    out["lr"] = next((r["lr"] for r in reversed(rows) if "lr" in r), None)
    for key in COUNTERS:
        values = [r[key] for r in rows if key in r]
        out[key] = sum(values) if values else None
    # Match numerator and denominator even with mixed generations of logs.
    timed = [r for r in rows if "fresh_steps" in r and r.get("update_s", 0) > 0]
    out["steps_per_s"] = (sum(r["fresh_steps"] for r in timed)
                          / sum(r["update_s"] for r in timed)) if timed else None
    return out


class Run:
    def __init__(self, run_dir, unit, parity_dir=None, autofix_dir=None):
        self.autofix_dir = autofix_dir
        self.parity_dir = parity_dir
        self.run_dir = os.fspath(run_dir).rstrip("/")
        self.unit = unit
        self.lock = threading.Lock()
        self._reset()

    def _reset(self, identity=None):
        self.identity = identity
        self.offset = 0
        self.tail = b""
        self.rows = deque(maxlen=WINDOW)
        self.updates = 0
        self.bins = []
        self.totals = dict.fromkeys(COUNTERS)

    def _append(self, row):
        self.rows.append(row)
        self.updates += 1
        for key in COUNTERS:
            if key in row:
                self.totals[key] = (self.totals[key] or 0) + row[key]
        if self.updates % BIN == 0:
            chunk = list(self.rows)[-BIN:]
            rates = self._rates(chunk)
            names = sorted({k for r in chunk for k in r["per"] if isinstance(k, str)})
            self.bins.append({
                "characters": {name: v["rate"] for name, v in self._rates(chunk, names).items()},
                "games": row.get("games_total", 0),
                "version": row["version"],
                "decisions": self.totals["fresh_steps"],
                "floor": _mean(chunk, "floor", "games"),
                "rates": {a: v["rate"] for a, v in rates.items()},
                "n": {a: v["n"] for a, v in rates.items()},
                **_learning(chunk),
            })

    def _read_new(self):
        try:
            with open(os.path.join(self.run_dir, "metrics.jsonl"), "rb") as f:
                self._read_lines(f)
        except FileNotFoundError:
            self._reset()

    def _read_lines(self, f):
        stat = os.fstat(f.fileno())
        identity = (stat.st_dev, stat.st_ino)
        # Check the previous line too, in case of truncation followed by
        # regrowth past our offset between two refreshes.
        f.seek(self.offset - len(self.tail))
        if identity != self.identity or f.read(len(self.tail)) != self.tail:
            self._reset(identity)
            f.seek(0)
        for line in f:
            if not line.endswith(b"\n"):
                break  # retry the partial line on the next refresh
            self.offset += len(line)
            self.tail = line[-128:]
            try:
                d = json.loads(line)
            except (ValueError, RecursionError):
                continue
            if isinstance(d, dict) and _number(d.get("version")):
                self._append(_row(d))

    @staticmethod
    def _rates(rows, keys=LEVELS):
        out = {}
        for a in keys:
            n = sum(r["per"].get(a, (0, 0))[0] for r in rows)
            w = sum(r["per"].get(a, (0, 0))[1] for r in rows)
            out[a] = {"n": n, "rate": (w / n) if n else None}
        return out

    def _model(self):
        info = _read_object(Path(self.run_dir) / "run.json", 16 * 1024 * 1024) or {}
        sessions = info.get("sessions")
        session = _object(sessions[-1]) if isinstance(sessions, list) and sessions else {}
        config = _object(session.get("config")) or _object(info.get("config"))
        model = _object(config.get("model"))
        return {name: model[key] if _number(model.get(key)) else None
                for name, key in (("width", "d_model"), ("layers", "n_layers"))}

    def _throttle(self):
        try:
            with open(os.path.join(self.run_dir, "throttle"), "rb") as f:
                raw = f.read(32).strip()
            if raw.isdigit() and 1 <= int(raw) <= 100:
                return int(raw)
        except OSError:
            pass
        return None

    def set_throttle(self, percent):
        # The loop reads this asynchronously. A partial or empty file means full speed.
        path = Path(self.run_dir) / "throttle"
        with tempfile.TemporaryDirectory(dir=self.run_dir) as directory:
            tmp = Path(directory) / "throttle"
            tmp.write_text(f"{percent}\n")
            tmp.replace(path)

    def _log_facts(self):
        mix, exits = None, []
        try:
            with open(self.run_dir + ".log", errors="replace") as f:
                prev = ""
                for line in f:
                    line = line.strip()
                    if line.startswith("curriculum "):
                        m = re.search(r"(\[[\d,\s]+\])\s*$", line)
                        if m:
                            try:
                                mix = json.loads(m.group(1))
                            except ValueError:
                                continue
                    elif line.startswith("trainer exited at "):
                        exits.append({"when": line[len("trainer exited at "):], "why": prev[:160]})
                    elif line and "trained steps/s" not in line:
                        prev = line
        except OSError:
            pass
        return mix, exits

    def _parity(self):
        d = self.parity_dir
        if not d or not os.path.isdir(d):
            return None
        d = Path(d)
        history = deque(maxlen=12)
        total = {a: {"act1": 0, "act2": 0, "act3": 0, "won": 0} for a in LEVELS}
        try:
            with (d / "history.jsonl").open("rb") as f:
                for line in f:
                    h = _parse_object(line)
                    if not h or not isinstance(h.get("tag"), str):
                        continue
                    history.append(h)
                    grid = _object(h.get("matched_grid"))
                    for a, counts in total.items():
                        for k, v in _object(grid.get(str(a))).items():
                            if k in counts and _number(v):
                                counts[k] += v
        except OSError:
            pass
        latest = None
        if history:
            latest = history[-1].copy()
            tag = latest["tag"]
            if re.fullmatch(r"[\w-]+", tag):
                summary = _read_object(d / tag / "summary.json", 8 * 1024 * 1024)
                if summary and summary.get("tag", tag) == tag:
                    latest.update(summary)
            for key in ("groups", "mismatches"):
                if not isinstance(latest.get(key), list):
                    latest[key] = []
        running = _read_object(d / "running.json")
        keep = ("tag", "time", "version", "verified", "matched", "mismatched", "unsupported",
                "wins_verified", "wins_mismatched", "past_verified", "past_mismatched", "alarm")
        fixes = []
        if self.autofix_dir:
            try:
                db = sqlite3.connect("file:" + os.path.join(self.autofix_dir, "issues.db") + "?mode=ro", uri=True)
                rows = db.execute("SELECT id, kind, status, reason, games, fixed, started FROM issues "
                                  "ORDER BY started DESC LIMIT 30").fetchall()
                db.close()
                keys = ("id", "kind", "status", "reason", "games", "fixed", "started")
                fixes = [dict(zip(keys, r)) for r in reversed(rows)]
            except sqlite3.Error:
                pass
        return {"latest": latest, "running": running, "coverage": total, "fixes": fixes,
                "history": [{k: h.get(k) for k in keep} for h in history]}

    def snapshot(self):
        with self.lock:
            self._read_new()
            rows = list(self.rows)
            bins = self.bins.copy()
            totals = self.totals.copy()
        learning = {
            **_learning(rows[-BIN:]),
            "updates": min(BIN, len(rows)),
            "floor": _mean(rows[-BIN:], "floor", "games"),
            "totals": totals,
            **self._model(),
            "throttle": self._throttle(),
        }
        diagnostics = _read_object(Path(self.run_dir) / "diagnostics.json", MAX_DIAGNOSTICS_BYTES)
        if not rows:
            return {"empty": True, "learning": learning, "diagnostics": diagnostics}
        last = rows[-1]
        recent = rows[-20:]
        current = self._rates(rows)
        names = sorted({k for r in rows for k in r["per"] if isinstance(k, str)})
        characters = self._rates(rows, names)
        mix, exits = self._log_facts()
        curriculum = _read_object(Path(self.run_dir) / "curriculum.json") or {}
        frontier = curriculum.get("frontier")
        shifts = [s for s in curriculum.get("shifts") or [] if isinstance(s, dict)]
        try:
            active = subprocess.run(["systemctl", "--user", "is-active", self.unit],
                                    check=False, capture_output=True, text=True, timeout=5).stdout.strip()
        except (OSError, subprocess.SubprocessError):
            active = "unknown"
        try:
            with open(os.path.join(self.run_dir, "STOP")) as f:
                stop = f.read().strip() or "stop requested"
        except OSError:
            stop = None
        shares = {a: (mix.count(a) / len(mix) if mix else None) for a in LEVELS}
        return {
            "now": time.time(),
            "version": last["version"],
            "games": last.get("games_total", 0),
            "last_update": last.get("time", 0),
            "steps_per_s": _mean(recent, "trained_steps_per_s"),
            "games_per_hour": (last.get("games_total", 0) - recent[0].get("games_total", 0))
                              / max(last.get("time", 0) - recent[0].get("time", 0), 1) * 3600,
            "floor": _mean(recent, "floor"),
            "learning": learning,
            "diagnostics": diagnostics,
            "service": active,
            "stop": stop,
            "parity": self._parity(),
            "frontier": frontier,
            "shifts": shifts,
            "current": current,
            "characters": characters,
            "shares": shares,
            "exits": exits[-5:],
            "exit_count": len(exits),
            "bins": bins,
            "bin_updates": BIN,
            "window": WINDOW,
        }


def _page(snapshot):
    page = Path(__file__).with_name("dashboard.html").read_text(encoding="utf-8")
    init = json.dumps(snapshot, allow_nan=False).replace("<", "\\u003c")
    return page.replace("/*INIT*/null", init, 1).encode("utf-8")


def _handler(run):
    class Handler(BaseHTTPRequestHandler):
        def do_PUT(self):
            # PUT requires a browser preflight across origins. We don't enable CORS.
            if self.path != "/throttle":
                return self.send_error(404)
            length = self.headers.get("Content-Length")
            if length not in ("1", "2", "3"):
                return self.send_error(400)
            raw = self.rfile.read(int(length))
            if not raw.isdigit() or int(raw) not in range(5, 101, 5):
                return self.send_error(400)
            try:
                run.set_throttle(int(raw))
            except OSError:
                return self.send_error(500, "Could not save throttle")
            self.send_response(204)
            self.end_headers()

        def do_GET(self):
            path = self.path.split("?")[0]
            if path in ("/", "/index.html"):
                body, kind = _page(run.snapshot()), "text/html; charset=utf-8"
            elif path == "/data.json":
                body, kind = json.dumps(run.snapshot(), allow_nan=False).encode(), "application/json"
            else:
                self.send_error(404)
                return
            self.send_response(200)
            self.send_header("Content-Type", kind)
            self.send_header("Content-Length", str(len(body)))
            self.send_header("Cache-Control", "no-store")
            self.end_headers()
            self.wfile.write(body)

        def log_message(self, format, *args):
            pass

    return Handler


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("run_dir")
    ap.add_argument("--host", default="127.0.0.1")
    ap.add_argument("--port", type=int, default=8377)
    ap.add_argument("--unit", default="sts2-train")
    ap.add_argument("--parity", help="directory written by parity.py")
    ap.add_argument("--autofix", help="directory written by autofix.py")
    args = ap.parse_args()
    run = Run(args.run_dir, args.unit, args.parity, args.autofix)

    ThreadingHTTPServer((args.host, args.port), _handler(run)).serve_forever()


if __name__ == "__main__":
    main()
