# Adapted from AlphaDefect (https://github.com/hmty-CHEN/AlphaDefect-Public, MIT, (c) 2026 Qiyue Chen), python/sts2rl/evaluator.py at 51b6ccb.
"""Background evaluator during training (PRD E4): `alphaarena train` starts it when `[eval] background = true`.

It runs in its own process, so it never takes the learner's time: it watches the weights the learner
publishes (`run_dir/weights.pt`, a stat() a second) and evaluates a version once it is `[eval] every` updates
past the last one it evaluated (versions every, 2 every, ...; while it is busy it skips versions and takes the
newest). Each evaluation plays greedy (`[eval] greedy`), with the EMA weights (`use_ema`) when the run has
them, on the first `[eval] games` held-out seeds with `[settings.eval]`; in multiplayer games once against
each of `[eval] opponents` (the reference bot, then random play, by default; S3), in one seat rotating with
the seed. Results:

    eval.jsonl          one line per evaluation: version, env steps and training time at that version, when it
                        was evaluated and how long it took, games, win rate (95% Wilson interval), mean score
                        (95% interval) and the fair share, errors, mean steps, outcome scalars, the split by
                        settings and by seat, and in multiplayer games the same against every opponent
                        (`by_opponent`; the top-level numbers are against the first); `plateau`: the plateau
                        status (L1, loop/plateau.py) with this evaluation included
    eval/vNNNNNN.csv    per-seed results (E3); multiplayer: vNNNNNN-<opponent>.csv
    best/               the best `[eval] best_keep` versions by mean score (then win rate, then the newer) as
                        checkpoints (raw weights and EMA: `alphaarena eval --player run/best/best.pt` plays
                        what was evaluated, and training can restart from them), `best.pt` (a copy of the top
                        one) and `index.json`. Only evaluations on the same seeds, settings and opponent
                        compete (a resumed run with a different `[eval]` starts a new ranking).
    eval_status.json    the evaluator's pid, niceness, threads, device and what it is doing
    eval_errors.txt     tracebacks of failed evaluations (it gives up after 3 failures in a row)

Idle resources, as in AlphaDefect: it runs on `[eval] background_device` (the CPU by default, not the
learner's GPU), with `background_threads` torch threads, at `background_nice` added niceness (19: it gets
CPU time only when training leaves some; its simulator processes inherit that), and ignores Ctrl-C (the run
stops it). It cannot crash the run: start-up failures are logged and training goes on without it; a failed
evaluation is written to eval_errors.txt. It stops with the run, abandoning an evaluation in progress; a
resumed run skips versions already in eval.jsonl.
"""
from __future__ import annotations

import dataclasses
import hashlib
import json
import multiprocessing as mp
import os
import shutil
import signal
import time
import traceback
from pathlib import Path
from typing import Any, Callable

from ..config import Config

POLL_S = 1.0                # seconds between looks at the weights file
MAX_FAILURES = 3            # failed evaluations in a row before the evaluator gives up
METRICS_WAIT_S = 10.0       # how long to wait for the version's metrics line (env steps) after an evaluation


class Stopped(Exception):
    """The run is stopping (or its process is gone): abandon the evaluation."""


# ---- in the training process --------------------------------------------------------------------

class BackgroundEvaluator:
    """Handle on the evaluator process (`start_background`)."""

    def __init__(self, process, stop_event, ready_event):
        self.process, self.stop_event, self.ready_event = process, stop_event, ready_event

    @property
    def pid(self) -> int | None:
        return self.process.pid

    def is_alive(self) -> bool:
        return self.process.is_alive()

    def request_stop(self) -> None:
        try:
            self.stop_event.set()
        except Exception:
            pass

    def stop(self, timeout: float = 10.0) -> None:
        """Stop the evaluator: it abandons an evaluation in progress at the next finished game. One that is still
        starting (importing, loading the schema) is terminated at once; one that does not stop in `timeout`
        seconds too. Never raises."""
        p = self.process
        try:
            self.request_stop()
            if p.is_alive() and not self.ready_event.is_set():
                p.terminate()
            p.join(timeout)
            if p.is_alive():
                p.terminate()
                p.join(5)
            if p.is_alive():
                p.kill()
                p.join(5)
        except Exception:
            pass


def start_background(cfg: Config, run_dir: str | os.PathLike, log: Callable[[str], None] = print
                     ) -> BackgroundEvaluator | None:
    """Start the background evaluator for a run; None (logged) if it is switched off or cannot start."""
    ec = cfg.eval
    if not ec.background or ec.games <= 0:
        return None
    try:
        ctx = mp.get_context("spawn")
        stop_ev, ready = ctx.Event(), ctx.Event()
        p = ctx.Process(target=run_background, args=(cfg, str(run_dir), stop_ev, ready, os.getpid()),
                        name="evaluator", daemon=True)
        p.start()
    except Exception as e:                       # never stop training for the evaluator
        log(f"background evaluator not started: {type(e).__name__}: {e}")
        return None
    log(f"background evaluator (pid {p.pid}): every {max(1, ec.every)} updates, {ec.games} held-out games on "
        f"{ec.background_device}, {ec.background_threads} threads, nice +{max(0, ec.background_nice)} -> eval.jsonl")
    return BackgroundEvaluator(p, stop_ev, ready)


# ---- the evaluator process ----------------------------------------------------------------------

def run_background(cfg: Config, run_dir: str, stop_event, ready_event, parent_pid: int) -> None:
    """Process entry point: evaluate published weights until the run stops or its process is gone."""
    signal.signal(signal.SIGINT, signal.SIG_IGN)            # the run stops us through stop_event
    rd = Path(run_dir)
    ev = None
    try:
        ev = Evaluator(cfg, rd, stop_event, parent_pid)
        ready_event.set()
        ev.loop()
    except Stopped:
        pass
    except BaseException:
        _append_error(rd, "evaluator failed:\n" + traceback.format_exc())
    finally:
        if ev is not None:
            ev.status("stopped")


def _append_error(run_dir: Path, text: str) -> None:
    try:
        with open(run_dir / "eval_errors.txt", "a") as f:
            f.write(f"--- {time.strftime('%Y-%m-%dT%H:%M:%S')}\n{text}\n")
    except OSError:
        pass


def _lower_priority(nice: int) -> int | None:
    if nice > 0:
        try:
            os.nice(int(nice))
        except OSError:
            pass
    try:
        return os.getpriority(os.PRIO_PROCESS, 0)
    except (AttributeError, OSError):
        return None


def read_eval_log(run_dir: str | os.PathLike) -> list[dict]:
    """The lines of run_dir/eval.jsonl (a cut-off last line is skipped)."""
    out = []
    try:
        with open(Path(run_dir) / "eval.jsonl") as f:
            for line in f:
                try:
                    out.append(json.loads(line))
                except json.JSONDecodeError:
                    pass
    except OSError:
        pass
    return out


class _MetricsTail:
    """Env steps and training time by version, read incrementally from metrics.jsonl."""

    def __init__(self, path: Path):
        self.path, self.pos, self.by_version = path, 0, {}

    def get(self, version: int, wait: float = 0.0, stopped: Callable[[], bool] = lambda: False) -> dict:
        t_end = time.time() + wait
        while True:
            self._read()
            if version in self.by_version or time.time() >= t_end or stopped():
                return self.by_version.get(version, {})
            time.sleep(0.2)

    def _read(self) -> None:
        try:
            with open(self.path, "rb") as f:
                f.seek(self.pos)
                data = f.read()
        except OSError:
            return
        end = data.rfind(b"\n")
        if end < 0:
            return
        for line in data[:end].splitlines():
            try:
                m = json.loads(line)
                self.by_version[int(m["version"])] = {"env_steps": m.get("env_steps"), "elapsed_s": m.get("elapsed_s")}
            except (ValueError, KeyError, TypeError):
                pass
        self.pos += end + 1


class Evaluator:
    """The evaluator's state: network, seeds, opponents, which versions are done, the best so far."""

    def __init__(self, cfg: Config, run_dir: Path, stop_event, parent_pid: int):
        import torch

        from ..hints import hint_fields, make_hint_provider
        from ..model.device import pick_device
        from ..model.inputs import InputSpec
        from ..model.net import PolicyValueNet
        from ..sim import load_schema
        from .play import fixed_opponents, heldout_seeds
        self.cfg, self.run_dir = cfg, run_dir
        self.stop_event, self.parent_pid = stop_event, parent_pid
        ec = cfg.eval
        self.nice = _lower_priority(ec.background_nice)
        torch.set_num_threads(max(1, int(ec.background_threads)))
        self.device = pick_device(ec.background_device)
        self.schema = load_schema(cfg)
        self.provider = make_hint_provider(cfg, self.schema)
        self.spec = InputSpec.build(self.schema, cfg, extra_action_fields=hint_fields(self.provider))
        mc = dataclasses.replace(cfg.model, compile=False)
        self.net = PolicyValueNet(self.spec, mc).to(self.device).eval()
        self.save_net = PolicyValueNet(self.spec, mc).eval()     # raw weights, for best checkpoints
        self.seeds = heldout_seeds(cfg, ec.games)
        self.multi = self.schema.multiplayer
        self.opponents = fixed_opponents(cfg, self.schema, device=self.device) if self.multi else [None]
        self.every = max(1, int(ec.every))
        self.done = {int(r["version"]) for r in read_eval_log(run_dir) if "version" in r}
        self.metrics = _MetricsTail(run_dir / "metrics.jsonl")
        self.evaluations = 0
        primary = self.opponents[0].label if self.multi else ""
        key = {"seeds": [len(self.seeds), self.seeds[0], self.seeds[-1]], "settings": cfg.settings.get("eval", {}),
               "opponent": primary, "repeat_penalty": ec.repeat_penalty, "greedy": ec.greedy, "ema": ec.use_ema, "max_steps": ec.max_steps}
        self.key = hashlib.sha256(json.dumps(key, sort_keys=True, default=str).encode()).hexdigest()[:16]
        self.status("waiting")

    # ---- helpers ---------------------------------------------------------------------------------
    def stopped(self) -> bool:
        return self.stop_event.is_set() or os.getppid() != self.parent_pid

    def wait(self, seconds: float) -> None:
        self.stop_event.wait(seconds)
        if self.stopped():
            raise Stopped

    def status(self, state: str, **kw) -> None:
        import torch
        rec = {"pid": os.getpid(), "state": state, "nice": self.nice, "threads": torch.get_num_threads(),
               "device": str(self.device), "every": self.every, "games": len(self.seeds),
               "opponents": [o.label for o in self.opponents if o is not None], "evaluations": self.evaluations,
               "updated": round(time.time(), 2), **kw}
        try:
            tmp = self.run_dir / "eval_status.json.tmp"
            tmp.write_text(json.dumps(rec, indent=1))
            os.replace(tmp, self.run_dir / "eval_status.json")
        except OSError:
            pass

    def next_version(self) -> int:
        """The first version that is due: `every` past the last one evaluated (a multiple of `every`)."""
        return (max(self.done) // self.every + 1) * self.every if self.done else self.every

    # ---- the loop --------------------------------------------------------------------------------
    def loop(self) -> None:
        from ..train.actor import read_weights
        path = self.run_dir / "weights.pt"
        seen = None
        failures = 0
        while not self.stopped():
            try:
                st = os.stat(path)
                sig = (st.st_mtime_ns, st.st_ino, st.st_size)
            except OSError:
                sig = None
            if sig is None or sig == seen:
                self.wait(POLL_S)
                continue
            try:
                blob = read_weights(path)
            except Exception:                    # replaced while reading: look again
                self.wait(POLL_S)
                continue
            seen = sig
            v = int(blob["version"])
            if v in self.done or v < self.next_version():
                continue
            try:
                self.evaluate(v, blob, st.st_mtime)
                failures = 0
            except Stopped:
                raise
            except Exception:
                failures += 1
                _append_error(self.run_dir, f"evaluation of version {v} failed:\n" + traceback.format_exc())
                if failures >= MAX_FAILURES:
                    self.status("failed", version=v)
                    return
            self.done.add(v)
            self.status("waiting", last_version=v)

    def _progress(self, k: int, n: int) -> None:
        if self.stopped():
            raise Stopped

    def evaluate(self, v: int, blob: dict, weights_time: float) -> dict:
        from .play import ModelPlayer, play, summarize, write_csv
        cfg, ec = self.cfg, self.cfg.eval
        t0 = time.time()
        ema = ec.use_ema and blob.get("ema") is not None
        self.net.load_state_dict(blob["ema"] if ema else blob["state"])
        self.status("evaluating", version=v)
        player = ModelPlayer(self.net, self.spec, greedy=ec.greedy, device=self.device, provider=self.provider,
                             info={"version": v, "ema": ema}, label=f"v{v}")
        out_dir = self.run_dir / "eval"
        out_dir.mkdir(exist_ok=True)
        per: dict[str, dict] = {}
        files = []
        for opp in self.opponents:
            res = play(cfg, player, self.seeds, opponent=opp, progress=self._progress)
            label = opp.label if opp is not None else ""
            name = f"v{v:06d}" + (f"-{_safe(label)}" if label else "") + ".csv"
            write_csv(out_dir / name, res, self.schema.outcome_scalars, self.schema.max_players)
            files.append(f"eval/{name}")
            per[label] = summarize(res)
        m = self.metrics.get(v, METRICS_WAIT_S, self.stopped)
        primary = next(iter(per))
        s = per[primary]
        rec: dict[str, Any] = {
            "version": v, "env_steps": m.get("env_steps"), "train_elapsed_s": m.get("elapsed_s"),
            "weights_time": round(weights_time, 2), "time": round(time.time(), 2), "eval_s": round(time.time() - t0, 2),
            "weights": "ema" if ema else "raw", "greedy": ec.greedy,
            "seeds": [self.seeds[0], self.seeds[-1]], **_core(s)}
        for k in ("by_settings", "by_seat"):
            if k in s:
                rec[k] = s[k]
        if self.multi:
            rec["opponent"] = primary
            rec["by_opponent"] = {k: {**_core(x), **({"by_seat": x["by_seat"]} if "by_seat" in x else {})}
                                  for k, x in per.items()}
        rec["csv"] = files
        try:                                    # plateau detection (L1) with this evaluation included
            from ..loop.plateau import detect
            rec["plateau"] = detect(read_eval_log(self.run_dir) + [rec], cfg.loop.plateau_margin,
                                    cfg.loop.plateau_window)["status"]
        except Exception:                       # never lose an evaluation over it
            rec["plateau"] = None
        with open(self.run_dir / "eval.jsonl", "a") as f:
            f.write(json.dumps(rec, default=float) + "\n")
        self.evaluations += 1
        try:
            self.keep_best(v, rec, blob)
        except Exception:
            _append_error(self.run_dir, f"keeping version {v} among the best failed:\n" + traceback.format_exc())
        return rec

    # ---- best checkpoints ------------------------------------------------------------------------
    def keep_best(self, v: int, rec: dict, blob: dict) -> bool:
        """Keep version v in best/ if it ranks among the best `best_keep`; True if it does."""
        from ..model.checkpoint import save_checkpoint
        keep = int(self.cfg.eval.best_keep)
        if keep <= 0:
            return False
        d = self.run_dir / "best"
        d.mkdir(exist_ok=True)
        idx_path = d / "index.json"
        try:
            index = json.loads(idx_path.read_text()).get("best", [])
        except (OSError, ValueError):
            index = []
        same = [x for x in index if x.get("key") == self.key]
        other = [x for x in index if x.get("key") != self.key]
        name = f"v{v:06d}.pt"
        entry = {"version": v, "file": name, "score": rec["score"], "win_rate": rec["win_rate"],
                 "ci95": rec["ci95"], "score_ci95": rec["score_ci95"], "games": rec["games"],
                 "opponent": rec.get("opponent", ""), "env_steps": rec["env_steps"], "time": rec["time"], "key": self.key}

        def rank(x):
            return (x["score"] if x["score"] is not None else -1.0, x["win_rate"] or 0.0, x["version"])
        same = [x for x in same if x["file"] != name]
        if len(same) >= keep and rank(entry) <= min(map(rank, same)):
            return False
        self.save_net.load_state_dict(blob["state"])
        ema = blob.get("ema")
        save_checkpoint(d / name, self.save_net, self.spec,
                        {"ema": ema, "version": v, "source": "background evaluator",
                         "eval": {k: entry[k] for k in ("score", "win_rate", "ci95", "score_ci95", "games", "opponent")},
                         "schema_hash": self.schema.hash, "config": self.cfg.to_dict()})
        same = sorted(same + [entry], key=rank, reverse=True)
        keep_files = {x["file"] for x in same[:keep]} | {x["file"] for x in other}
        for x in same[keep:]:
            if x["file"] not in keep_files:
                try:
                    os.unlink(d / x["file"])
                except OSError:
                    pass
        same = same[:keep]
        tmp = d / "index.json.tmp"
        tmp.write_text(json.dumps({"metric": "score, then win_rate, then version", "best": same + other}, indent=1))
        os.replace(tmp, idx_path)
        if same[0]["file"] == name:
            shutil.copyfile(d / name, d / "best.pt.tmp")
            os.replace(d / "best.pt.tmp", d / "best.pt")
        return True


def _core(s: dict) -> dict:
    return {k: s[k] for k in ("games", "wins", "win_rate", "ci95", "score", "score_ci95", "fair_share", "errors",
                              "mean_steps", "scalars")}


def _safe(label: str) -> str:
    """A player label as part of a file name (checkpoint paths become their last parts)."""
    p = Path(label)
    if len(p.parts) > 1 or p.suffix:
        label = "_".join(p.with_suffix("").parts[-2:])
    return "".join(c if c.isalnum() or c in "-_." else "_" for c in label)
