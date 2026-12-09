"""Plateau detection (PRD L1): has the evaluation score stopped improving?

    uv run alphaarena plateau RUN_DIR [--json OUT] [--margin M] [--window W]

It reads the background evaluator's `RUN_DIR/eval.jsonl` (eval/background.py) and the run's `[loop]` settings
from `RUN_DIR/run.json` (`--margin` and `--window` override `plateau_margin` and `plateau_window`).

**The test.** Let v be the newest evaluated version. The evaluations of the last `plateau_window` updates
(versions v - window < x <= v: the *recent* window) are compared with those of the window before
(v - 2 window < x <= v - window: the *previous* window). The improvement over `window` updates is

    d = mean score of the recent window's evaluations - mean score of the previous window's

where the score is each evaluation's mean score (the win rate in single-player games; in multiplayer games
against the first fixed opponent). Each evaluation's standard error is the half-width of its own 95% interval
(`score_ci95`) / 1.96 (the Wilson interval's when that one is empty because every game scored alike), a
window's mean has the standard error sqrt(sum se_i^2) / k, and d's 95% interval is
d +- 1.96 sqrt(se_recent^2 + se_previous^2). Then

    plateau       the whole interval is below `plateau_margin`: confidently no improvement by more than it
                  (`declining` when it is below 0)
    improving     the whole interval is above the margin
    unclear       the interval contains the margin: the evaluations are too noisy to tell (more games per
                  evaluation, more evaluations per window, a longer window or a larger margin would decide)
    insufficient  no evaluation yet in one of the two windows

So one lucky or unlucky evaluation neither signals a plateau nor hides one: it moves d only by its share of
its window's mean, and its noise widens the interval. Only evaluations comparable with the newest one count
(same number of games, seeds and first opponent): a resumed run with a different `[eval]` starts over.

**Choosing the margin.** The interval's half-width is about 1.96 sqrt(2 p (1 - p) / (games k)) for scores
near p with k evaluations of `games` games in each window (p = 0.5, 200 games, k = 5: 0.044). A margin
below that can only come out `unclear`; the shipped configs set `[loop]` to fit their `[eval]`.

**During training** the status is marked as it happens: the background evaluator adds `plateau` (the status
with the new evaluation) to each eval.jsonl line; `alphaarena train` adds `plateau` (the status of the newest
evaluation) to every metrics.jsonl line, writes `RUN_DIR/plateau.json` (this command's JSON) when it changes,
logs the change, and stops with stop reason `plateau` when `[loop] plateau_stop = true`.

Output (`--json`, `-` for stdout): status, the margin and window, the newest version, both windows (versions,
evaluations, mean and interval), the improvement with its interval, the best evaluation, `since` (the first
version of the current run of plateau statuses, evaluated prefix by prefix) and `history` (the status after
each evaluation). Exit code 0 whatever the status; 1 when the run directory has no evaluations to read.
"""
from __future__ import annotations

import argparse
import json
import math
import os
import sys
from pathlib import Path
from typing import Any, Sequence

Z = 1.959964
STATUSES = ("plateau", "improving", "unclear", "insufficient")


# ---- the test -----------------------------------------------------------------------------------

def _se(r: dict) -> float:
    """Standard error of one evaluation's mean score, from its 95% interval."""
    lo, hi = (r.get("score_ci95") or [None, None])[:2]
    if lo is not None and hi is not None and hi > lo:
        return (float(hi) - float(lo)) / (2 * Z)
    n = int(r.get("games") or 0)
    if n <= 0:
        return math.inf
    from ..eval.play import wilson
    wl, wh = wilson(int(round(float(r["score"]) * n)), n)
    return (wh - wl) / (2 * Z)


def _key(r: dict) -> tuple:
    return (r.get("games"), json.dumps(r.get("seeds")), r.get("opponent"))


def comparable(records: Sequence[dict]) -> list[dict]:
    """The evaluations comparable with the newest one (same games, seeds and first opponent), one per version
    (the last line for a version wins), in version order."""
    recs = [r for r in records if isinstance(r, dict) and r.get("version") is not None and r.get("score") is not None]
    if not recs:
        return []
    key = _key(recs[-1])
    by: dict[int, dict] = {}
    for r in recs:
        if _key(r) == key:
            by[int(r["version"])] = r
    return [by[v] for v in sorted(by)]


def _window(recs: list[dict]) -> dict:
    k = len(recs)
    mean = sum(float(r["score"]) for r in recs) / k
    se = math.sqrt(sum(_se(r) ** 2 for r in recs)) / k
    return {"versions": [int(recs[0]["version"]), int(recs[-1]["version"])], "evaluations": k,
            "mean": round(mean, 6), "se": round(se, 6),
            "ci95": [round(mean - Z * se, 6), round(mean + Z * se, 6)]}


def detect(records: Sequence[dict], margin: float, window: int) -> dict:
    """The plateau test (module docstring) on eval.jsonl records; returns status and the numbers behind it."""
    if window < 1:
        raise ValueError(f"plateau_window must be at least 1, got {window}")
    recs = comparable(records)
    out: dict[str, Any] = {"status": "insufficient", "plateau": False, "margin": margin, "window": window,
                           "metric": "score", "evaluations": len(recs), "version": None, "recent": None,
                           "previous": None, "improvement": None, "improvement_ci95": [None, None],
                           "declining": False, "best": None}
    if not recs:
        out["reason"] = "no evaluations"
        return out
    v = int(recs[-1]["version"])
    out["version"] = v
    best = max(recs, key=lambda r: (float(r["score"]), int(r["version"])))
    out["best"] = {"version": int(best["version"]), "score": float(best["score"]),
                   "score_ci95": best.get("score_ci95")}
    recent = [r for r in recs if v - window < int(r["version"]) <= v]
    prev = [r for r in recs if v - 2 * window < int(r["version"]) <= v - window]
    if not prev:
        out["recent"] = _window(recent)
        lo_v, hi_v = max(0, v - 2 * window + 1), v - window
        out["reason"] = (f"no evaluation in the {window} updates before the last {window} "
                         + (f"(versions {lo_v}..{hi_v})" if hi_v >= lo_v else f"(the run is at version {v}, "
                            f"so they start before version 0)"))
        return out
    a, b = _window(recent), _window(prev)
    d = a["mean"] - b["mean"]
    se = math.sqrt(a["se"] ** 2 + b["se"] ** 2)
    lo, hi = d - Z * se, d + Z * se
    status = "plateau" if hi < margin else "improving" if lo > margin else "unclear"
    out.update(status=status, plateau=status == "plateau", recent=a, previous=b, improvement=round(d, 6),
               improvement_ci95=[round(lo, 6), round(hi, 6)], declining=bool(hi < 0))
    out["reason"] = {
        "plateau": f"the improvement over {window} updates is below the margin {margin:g} with 95% confidence",
        "improving": f"the improvement over {window} updates is above the margin {margin:g} with 95% confidence",
        "unclear": f"the improvement's 95% interval contains the margin {margin:g}: too noisy to tell"}[status]
    return out


HISTORY = 100          # evaluations listed in `history` (the newest)


def analyze(records: Sequence[dict], margin: float, window: int) -> dict:
    """`detect` on all records, plus `history` (the status after each of the newest `HISTORY` comparable
    evaluations, in order) and `since` (the first version of the current run of plateau statuses, or None)."""
    recs = comparable(records)
    res = detect(recs, margin, window)
    hist: list[dict] = []
    since, going = None, True
    for i in range(len(recs) - 1, -1, -1):
        if len(hist) >= HISTORY and not going:
            break
        s = res["status"] if i == len(recs) - 1 else detect(recs[:i + 1], margin, window)["status"]
        v = int(recs[i]["version"])
        if len(hist) < HISTORY:
            hist.append({"version": v, "status": s})
        if going:
            if s == "plateau":
                since = v
            else:
                going = False
    res["since"] = since
    res["history"] = hist[::-1]
    return res


def describe(res: dict) -> str:
    """One line for logs and the command's output."""
    v = res.get("version")
    if res["status"] == "insufficient":
        return f"plateau: insufficient at v{v}: {res.get('reason')}"
    lo, hi = res["improvement_ci95"]
    a, b = res["recent"], res["previous"]
    line = (f"plateau: {res['status']} at v{v}: improvement over {res['window']} updates {res['improvement']:+.4f} "
            f"[{lo:+.4f}, {hi:+.4f}] against the margin {res['margin']:g} (v{a['versions'][0]}-v{a['versions'][1]}: "
            f"{a['mean']:.4f} from {a['evaluations']}, v{b['versions'][0]}-v{b['versions'][1]}: {b['mean']:.4f} from "
            f"{b['evaluations']} evaluations)")
    if res.get("since") is not None:
        line += f"; since v{res['since']}"
    if res.get("declining"):
        line += "; declining"
    return line


# ---- run directories ----------------------------------------------------------------------------

def loop_settings(run_dir: str | os.PathLike) -> tuple[float, int]:
    """(plateau_margin, plateau_window) of the run's config (run.json), or the defaults."""
    from ..config import ConfigError, LoopConfig, from_dict
    lc = LoopConfig()
    try:
        rec = json.loads((Path(run_dir) / "run.json").read_text())
        lc = from_dict(rec.get("config") or {}).loop
    except (OSError, ValueError, ConfigError, TypeError):
        pass
    return float(lc.plateau_margin), int(lc.plateau_window)


def _write_json(path: Path, obj: dict) -> None:
    tmp = path.with_name(path.name + ".tmp")
    tmp.write_text(json.dumps(obj, indent=1))
    os.replace(tmp, path)


class PlateauWatch:
    """For `alphaarena train`: re-reads `run_dir/eval.jsonl` when it changes, keeps the analysis and writes it to
    `run_dir/plateau.json`. `poll()` returns the new analysis when the status changed, else None."""

    def __init__(self, run_dir: str | os.PathLike, margin: float, window: int):
        self.run_dir = Path(run_dir)
        self.margin, self.window = float(margin), int(window)
        self._sig = None
        self.result: dict | None = None

    @property
    def status(self) -> str | None:
        return self.result["status"] if self.result is not None else None

    def poll(self) -> dict | None:
        from ..eval.background import read_eval_log
        try:
            st = os.stat(self.run_dir / "eval.jsonl")
            sig = (st.st_size, st.st_mtime_ns)
        except OSError:
            return None
        if sig == self._sig:
            return None
        self._sig = sig
        old = self.status
        try:
            self.result = analyze(read_eval_log(self.run_dir), self.margin, self.window)
            _write_json(self.run_dir / "plateau.json", self.result)
        except (OSError, ValueError, KeyError, TypeError):
            return None
        return self.result if self.result["status"] != old else None


# ---- command ------------------------------------------------------------------------------------

def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(prog="alphaarena plateau",
                                 description="Has the evaluation score stopped improving? (reads RUN_DIR/eval.jsonl)")
    ap.add_argument("run_dir", metavar="RUN_DIR", help="a training run directory with eval.jsonl")
    ap.add_argument("--json", help="write the analysis here (`-` = stdout)")
    ap.add_argument("--margin", type=float, help="override [loop] plateau_margin")
    ap.add_argument("--window", type=int, help="override [loop] plateau_window (updates)")
    args = ap.parse_args(argv)
    from ..eval.background import read_eval_log
    run = Path(args.run_dir)
    if not run.is_dir():
        print(f"alphaarena plateau: {run} is not a directory", file=sys.stderr)
        return 1
    records = read_eval_log(run)
    if not records:
        print(f"alphaarena plateau: no evaluations in {run / 'eval.jsonl'} (the background evaluator writes them: "
              "[eval] background = true)", file=sys.stderr)
        return 1
    margin, window = loop_settings(run)
    margin = args.margin if args.margin is not None else margin
    window = args.window if args.window is not None else window
    try:
        res = analyze(records, margin, window)
    except ValueError as e:
        print(f"alphaarena plateau: {e}", file=sys.stderr)
        return 1
    res["run_dir"] = str(run)
    if args.json == "-":
        print(json.dumps(res, indent=1))
        return 0
    if args.json:
        Path(args.json).parent.mkdir(parents=True, exist_ok=True)
        _write_json(Path(args.json), res)
    print(describe(res))
    return 0
