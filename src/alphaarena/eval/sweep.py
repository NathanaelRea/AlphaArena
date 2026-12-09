"""`alphaarena sweep`: short trainings over a grid or a random sample of settings, ranked (PRD T5).

    uv run alphaarena sweep CONFIG [--mode grid|random] [--trials N] [--parallel N] [--out DIR] [--set k=v ...]

The space is `[sweep] space`: dotted config keys (`train.lr`, `train.gamma`, `train.entropy_coef`,
`train.steps_per_update`, a reward shaping weight as `reward.shaping.0.weight`, ...), each a list of values,
`{ uniform = [lo, hi] }` or `{ log_uniform = [lo, hi] }`. `grid` runs every combination of the lists (ranges
are not allowed there); `random` draws `[sweep] trials` points, uniformly from lists and ranges (log-uniformly
for `log_uniform`), rounded to 3 significant digits, and to integers for keys whose default is an integer;
the draws are seeded by `train.seed`, so a sweep is repeatable.

Each trial is CONFIG with the sweep's `--set` overrides and its point, trained with `alphaarena train` in a
child process for `[sweep] updates` updates and/or `time_limit_minutes` (whichever comes first; the
background evaluator off), then evaluated with `alphaarena eval` on the first `[sweep] eval_games` held-out
seeds: greedy with the EMA weights (`[eval]`), in multiplayer games against the first of `[eval] opponents`
(the reference bot by default) with the seat rotating. Every trial trains from the same `train.seed` and is
scored on the same seeds. Trials are ranked by mean score (the win rate in single-player games), then win
rate; a failed trial ranks last. Trials run one after another; `--parallel N` runs N at once (each with its
own actors, so mind the GPU; on the CPU each trial gets 1/N of the threads unless the config sets them).

Output directory (default `runs/sweep-<config>-<time>`):

    results.csv         the ranked table: rank, trial, status, score and its 95% interval, win rate, each
                        swept key, the version reached, env steps, training and evaluation seconds, run dir
    sweep.json          the space, mode, trial settings, every trial's point, results and training metrics,
                        the ranking and the winner
    best.toml           the winning config, ready for the long run: CONFIG as written (comments dropped),
                        with the sweep's `--set` overrides and the winner's values (not the trial length)
    trial_NNN/          each trial's run directory (run.json, metrics.jsonl, checkpoints/), train.log, and
                        eval.json / eval.csv / eval.log (per-seed results, E3)
"""
from __future__ import annotations

import argparse
import csv
import itertools
import json
import math
import os
import re
import subprocess
import sys
import threading
import time
import tomllib
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from typing import Any, Callable

import numpy as np

from ..config import Config, ConfigError, load


# ---- the space ----------------------------------------------------------------------------------

def parse_space(cfg: Config) -> dict[str, tuple]:
    """`[sweep] space` as {key: ("list", values) | ("uniform", lo, hi) | ("log_uniform", lo, hi)}; checks that
    every key is a config key and every value is valid."""
    out: dict[str, tuple] = {}
    for key, spec in cfg.sweep.space.items():
        if isinstance(spec, list):
            if not spec:
                raise ConfigError(f"sweep.space.{key}: empty list")
            dim = ("list", list(spec))
            samples = list(spec)
        elif isinstance(spec, dict) and len(spec) == 1 and next(iter(spec)) in ("uniform", "log_uniform"):
            kind, rng = next(iter(spec.items()))
            if (not isinstance(rng, list) or len(rng) != 2 or not all(isinstance(x, (int, float)) for x in rng)
                    or rng[0] > rng[1] or (kind == "log_uniform" and rng[0] <= 0)):
                raise ConfigError(f"sweep.space.{key}: {kind} needs [lo, hi] with lo <= hi" +
                                  (" and lo > 0" if kind == "log_uniform" else ""))
            dim = (kind, float(rng[0]), float(rng[1]))
            samples = [_cast(cfg, key, float(x)) for x in rng]
        else:
            raise ConfigError(f"sweep.space.{key}: expected a list of values, {{ uniform = [lo, hi] }} or "
                              f"{{ log_uniform = [lo, hi] }}, got {spec!r}")
        for v in samples:
            cfg.with_overrides({key: v})              # an unknown key or an invalid value fails here
        out[key] = dim
    if not out:
        raise ConfigError("sweep: [sweep.space] is empty")
    return out


def _default(cfg: Config, key: str) -> Any:
    node: Any = cfg.to_dict()
    for p in key.split("."):
        node = node[int(p)] if isinstance(node, list) else node.get(p) if isinstance(node, dict) else None
    return node


def _cast(cfg: Config, key: str, x: float) -> Any:
    if isinstance(_default(cfg, key), int) and not isinstance(_default(cfg, key), bool):
        return int(round(x))
    return float(f"{x:.3g}")


def points(cfg: Config, space: dict[str, tuple], mode: str, trials: int) -> list[dict[str, Any]]:
    """The trials' settings: every combination (`grid`) or `trials` random draws (`random`)."""
    keys = list(space)
    if mode == "grid":
        ranges = [k for k in keys if space[k][0] != "list"]
        if ranges:
            raise ConfigError(f"sweep: grid mode needs value lists, but {ranges} are ranges (use mode random)")
        return [dict(zip(keys, combo)) for combo in itertools.product(*(space[k][1] for k in keys))]
    if mode != "random":
        raise ConfigError(f"sweep: mode {mode!r} is not grid or random")
    if trials < 1:
        raise ConfigError("sweep: trials must be at least 1")
    rng = np.random.default_rng((0x5EEB, int(cfg.train.seed)))
    out = []
    for _ in range(trials):
        p = {}
        for k in keys:
            d = space[k]
            if d[0] == "list":
                p[k] = d[1][int(rng.integers(len(d[1])))]
            elif d[0] == "uniform":
                p[k] = _cast(cfg, k, float(rng.uniform(d[1], d[2])))
            else:
                p[k] = _cast(cfg, k, float(math.exp(rng.uniform(math.log(d[1]), math.log(d[2])))))
        out.append(p)
    return out


# ---- writing the winning config -----------------------------------------------------------------

_BARE = re.compile(r"^[A-Za-z0-9_-]+$")


def _key(k: str) -> str:
    return k if _BARE.match(k) else json.dumps(k)


def _value(v: Any) -> str:
    if isinstance(v, bool):
        return "true" if v else "false"
    if isinstance(v, int):
        return str(v)
    if isinstance(v, float):
        if math.isnan(v):
            return "nan"
        if math.isinf(v):
            return "inf" if v > 0 else "-inf"
        return repr(v)
    if isinstance(v, str):
        return json.dumps(v)
    if isinstance(v, (list, tuple)):
        return "[" + ", ".join(_value(x) for x in v) + "]"
    if isinstance(v, dict):
        return "{ " + ", ".join(f"{_key(k)} = {_value(x)}" for k, x in v.items() if x is not None) + " }"
    raise TypeError(f"cannot write {type(v).__name__} to TOML")


def dump_toml(d: dict) -> str:
    """A TOML document for nested dicts (tables), lists of dicts (arrays of tables) and plain values;
    `tomllib.loads(dump_toml(d)) == d` for anything `tomllib` produces (None values are left out)."""
    lines: list[str] = []

    def is_tables(v):
        return isinstance(v, list) and v and all(isinstance(x, dict) for x in v)

    def inline(k, v):        # `"train.lr" = { log_uniform = [...] }`, `"player.hp" = { scale = 80 }`
        return (isinstance(v, dict) and "." in k
                and not any(isinstance(x, dict) or is_tables(x) for x in v.values()))

    def plain(k, v):
        return v is not None and (inline(k, v) or (not isinstance(v, dict) and not is_tables(v)))

    def table(node: dict, path: list[str]):
        for k, v in node.items():
            if plain(k, v):
                lines.append(f"{_key(k)} = {_value(v)}")
        for k, v in node.items():
            if isinstance(v, dict) and not inline(k, v):
                p = path + [k]
                has_plain = any(plain(a, x) for a, x in v.items())
                if has_plain or not v:
                    lines.append("")
                    lines.append("[" + ".".join(_key(x) for x in p) + "]")
                table(v, p)
        for k, v in node.items():
            if is_tables(v):
                for item in v:
                    lines.append("")
                    lines.append("[[" + ".".join(_key(x) for x in path + [k]) + "]]")
                    table(item, path + [k])
    table(d, [])
    return "\n".join(lines).lstrip("\n") + "\n"


def _set_raw(d: dict, key: str, val: Any) -> None:
    """Set a dotted key in a TOML document's data, creating tables the file left out."""
    node: Any = d
    parts = key.split(".")
    for p in parts[:-1]:
        if isinstance(node, list):
            node = node[int(p)]
        else:
            node = node.setdefault(p, {})
    if isinstance(node, list):
        node[int(parts[-1])] = val
    else:
        node[parts[-1]] = val


def _trial_keys(overrides: dict[str, Any]) -> dict[str, Any]:
    """The overrides that shape a trial (not the sweep's own `sweep.*` settings)."""
    return {k: v for k, v in overrides.items() if not (k == "sweep" or k.startswith("sweep."))}


def winning_toml(cfg: Config, overrides: dict[str, Any], point: dict[str, Any], header: str) -> str:
    """CONFIG's own TOML data with `overrides` and the winner's `point` applied (`{config_dir}` in commands
    made absolute, so the file works from another directory)."""
    with open(cfg.path, "rb") as f:
        data = tomllib.load(f)
    for k, v in {**_trial_keys(overrides), **point}.items():
        _set_raw(data, k, v)
    cmd = data.get("simulator", {}).get("command")
    if isinstance(cmd, list):
        cdir = str(Path(cfg.path).parent)
        data["simulator"]["command"] = [x.replace("{config_dir}", cdir) if isinstance(x, str) else x for x in cmd]
    return "".join(f"# {line}\n" for line in header.splitlines()) + "\n" + dump_toml(data)


# ---- running trials -----------------------------------------------------------------------------

def _set_args(over: dict[str, Any]) -> list[str]:
    out = []
    for k, v in over.items():
        out += ["--set", f"{k}={json.dumps(v)}"]
    return out


def _read_json(path: Path) -> dict:
    try:
        return json.loads(path.read_text())
    except (OSError, ValueError):
        return {}


def _last_metrics(run: Path) -> dict:
    try:
        lines = (run / "metrics.jsonl").read_text().splitlines()
        return json.loads(lines[-1]) if lines else {}
    except (OSError, ValueError, IndexError):
        return {}


class _Runner:
    """Runs one trial (train, then eval) in child processes; `stop` keeps new ones from starting."""

    def __init__(self, cfg: Config, overrides: dict, trial_over: dict, eval_games: int, opponent: str | None,
                 out: Path, log: Callable[[str], None], n: int, env: dict | None = None):
        self.cfg, self.overrides, self.trial_over, self.env = cfg, overrides, trial_over, env
        self.eval_games, self.opponent, self.out, self.log, self.n = eval_games, opponent, out, log, n
        self.stop = threading.Event()
        self.procs: set = set()
        self.lock = threading.Lock()

    def _run(self, cmd: list[str], log_path: Path) -> int:
        with open(log_path, "w") as lf:
            p = subprocess.Popen(cmd, stdout=lf, stderr=subprocess.STDOUT, env=self.env)
            with self.lock:
                self.procs.add(p)
            try:
                return p.wait()
            finally:
                with self.lock:
                    self.procs.discard(p)

    def __call__(self, k: int, point: dict) -> dict:
        d = self.out / f"trial_{k:03d}"
        d.mkdir(parents=True, exist_ok=True)
        rec: dict[str, Any] = {"trial": k, "params": point, "run_dir": str(d), "status": "ok", "error": None}
        over = {**self.overrides, **point}
        if self.stop.is_set():
            return {**rec, "status": "skipped"}
        try:
            self.cfg.with_overrides({**over, **self.trial_over})
        except ConfigError as e:
            return {**rec, "status": "failed", "error": f"config: {e}"}
        py = [sys.executable, "-m", "alphaarena"]
        t0 = time.time()
        rc = self._run(py + ["train", self.cfg.path, "--run-dir", str(d), *_set_args({**over, **self.trial_over})],
                       d / "train.log")
        rec["train_s"] = round(time.time() - t0, 1)
        m = _last_metrics(d)
        summ = _read_json(d / "summary.json")
        rec.update(version=summ.get("version", m.get("version")), env_steps=m.get("env_steps"),
                   stop_reason=summ.get("stop_reason"), steps_per_s=m.get("steps_per_s"),
                   train_win_rate=m.get("win_rate"), train_score=m.get("score"))
        if rc != 0 or not (d / "checkpoints" / "latest.pt").exists():
            return {**rec, "status": "failed", "error": f"training exited with code {rc} (see {d / 'train.log'})"}
        if self.stop.is_set():
            return {**rec, "status": "interrupted"}
        t1 = time.time()
        cmd = py + ["eval", self.cfg.path, *_set_args(over), "--player", str(d), "--seeds", str(self.eval_games),
                    "--json", str(d / "eval.json"), "--csv", str(d / "eval.csv"), "--quiet"]
        if self.opponent:
            cmd += ["--opponent", self.opponent]
        rc = self._run(cmd, d / "eval.log")
        rec["eval_s"] = round(time.time() - t1, 1)
        ev = _read_json(d / "eval.json")
        if rc != 0 or "score" not in ev:
            return {**rec, "status": "interrupted" if self.stop.is_set() else "failed",
                    "error": f"evaluation exited with code {rc} (see {d / 'eval.log'})"}
        rec.update({k: ev.get(k) for k in ("score", "score_ci95", "win_rate", "ci95", "games", "errors",
                                           "fair_share")})
        lo, hi = rec["score_ci95"]
        self.log(f"trial {k + 1}/{self.n} {_fmt(point)}: score {rec['score']:.3f} [{lo or 0:.3f}, {hi or 0:.3f}], "
                 f"win rate {rec['win_rate']:.3f} at v{rec['version']} ({rec['train_s']:.0f} s training, "
                 f"{rec['eval_s']:.0f} s evaluation)")
        return rec

    def interrupt(self) -> None:
        self.stop.set()


def thread_shares(cfg: Config, parallel: int) -> tuple[dict[str, Any], dict | None]:
    """Trial overrides and child environment that split the CPUs among `parallel` trials (PyTorch's default
    thread counts in every trial at once oversubscribe the CPU, and its threads then slow each other down many
    times over). Thread counts the config sets itself are kept."""
    if parallel <= 1:
        return {}, None
    share = max(1, (os.cpu_count() or 2) // parallel)
    over: dict[str, Any] = {}
    tc = cfg.train
    if getattr(tc, "learner_threads", None) == 0:
        over["train.learner_threads"] = max(1, share // 2)
    if getattr(tc, "actor_threads", None) == 0:
        over["train.actor_threads"] = max(1, share // (2 * max(1, tc.n_actors)))
    return over, {**os.environ, "OMP_NUM_THREADS": str(share)}


def _fmt(point: dict) -> str:
    return " ".join(f"{k}={v:g}" if isinstance(v, float) else f"{k}={v}" for k, v in point.items())


def _rank_key(r: dict):
    ok = r["status"] == "ok" and r.get("score") is not None
    return (0 if ok else 1, -(r.get("score") or 0.0), -(r.get("win_rate") or 0.0), r["trial"])


def sweep(cfg: Config, *, mode: str | None = None, trials: int | None = None, out: str | os.PathLike | None = None,
          parallel: int = 1, overrides: dict[str, Any] | None = None, log: Callable[[str], None] | None = None) -> dict:
    """Run the sweep `cfg` describes (CONFIG must be a file: trials run `alphaarena train CONFIG`); `overrides`
    are the `--set` overrides `cfg` was loaded with, passed on to every trial. Returns sweep.json's content."""
    from ..sim import load_schema
    log = log or (lambda s: print(s, flush=True))
    if not cfg.path:
        raise ConfigError("sweep: the config must come from a file (trials run `alphaarena train CONFIG`)")
    overrides = dict(overrides or {})
    sw = cfg.sweep
    mode = mode or sw.mode
    space = parse_space(cfg)
    pts = points(cfg, space, mode, int(trials if trials is not None else sw.trials))
    if sw.updates <= 0 and sw.time_limit_minutes <= 0:
        raise ConfigError("sweep: set [sweep] updates or time_limit_minutes (a trial would never end)")
    if sw.eval_games < 1:
        raise ConfigError("sweep: eval_games must be at least 1")
    trial_over = {"train.total_updates": int(max(0, sw.updates)),
                  "train.time_limit_minutes": float(max(0.0, sw.time_limit_minutes)), "eval.background": False}
    schema = load_schema(cfg)
    opponent = None
    if schema.multiplayer:
        names = [n for n in cfg.eval.opponents if n != "reference" or schema.has("reference_bot")] or ["random"]
        opponent = names[0]
    out_dir = Path(out) if out is not None else Path("runs") / f"sweep-{Path(cfg.path).stem}-{time.strftime('%Y%m%d-%H%M%S')}"
    out_dir.mkdir(parents=True, exist_ok=True)
    n = len(pts)
    length = " and ".join(([f"{sw.updates} updates"] if sw.updates > 0 else []) +
                          ([f"{sw.time_limit_minutes:g} minutes"] if sw.time_limit_minutes > 0 else []))
    log(f"sweep over {', '.join(space)} ({mode}): {n} trials of {length}, each scored on {sw.eval_games} held-out "
        f"seeds" + (f" against {opponent}" if opponent else "") + f"; {max(1, parallel)} at a time -> {out_dir}")
    threads, env = thread_shares(cfg, int(parallel))
    trial_over.update({k: v for k, v in threads.items() if k not in overrides})
    runner = _Runner(cfg, overrides, trial_over, sw.eval_games, opponent, out_dir, log, n, env)
    t0 = time.time()
    results: list[dict | None] = [None] * n
    head = {"config": cfg.path, "overrides": overrides, "mode": mode, "space": cfg.sweep.space,
            "updates": sw.updates, "time_limit_minutes": sw.time_limit_minutes, "eval_games": sw.eval_games,
            "opponent": opponent, "game": schema.game, "schema_hash": schema.hash, "points": pts}
    interrupted = False
    with ThreadPoolExecutor(max_workers=max(1, int(parallel))) as pool:
        futs = [pool.submit(runner, k, p) for k, p in enumerate(pts)]
        try:
            for k, f in enumerate(futs):
                results[k] = f.result()
                _write_results(out_dir, head, [r for r in results if r is not None], space, cfg, overrides,
                               final=False, t0=t0)
        except KeyboardInterrupt:
            interrupted = True
            runner.interrupt()
            log("interrupted: finishing the trials that are running (Ctrl-C again to abort them)")
            for k, f in enumerate(futs):
                try:
                    results[k] = f.result()
                except Exception as e:
                    results[k] = {"trial": k, "params": pts[k], "status": "failed", "error": str(e),
                                  "run_dir": str(out_dir / f"trial_{k:03d}")}
    done = [r for r in results if r is not None]
    res = _write_results(out_dir, head, done, space, cfg, overrides, final=True, t0=t0)
    res["interrupted"] = interrupted
    _print_table(res, log)
    return res


def _write_results(out_dir: Path, head: dict, done: list[dict], space: dict, cfg: Config, overrides: dict, *,
                   final: bool, t0: float) -> dict:
    ranked = sorted(done, key=_rank_key)
    for i, r in enumerate(ranked):
        r["rank"] = i + 1 if r["status"] == "ok" else None
    best = ranked[0] if ranked and ranked[0]["status"] == "ok" else None
    res = {**head, "trials": sorted(done, key=lambda r: r["trial"]), "ranking": [r["trial"] for r in ranked],
           "best": best, "best_config": None, "elapsed_s": round(time.time() - t0, 1), "complete": final}
    keys = list(space)
    cols = ["rank", "trial", "status", "score", "score_lo", "score_hi", "win_rate", *keys, "version", "env_steps",
            "train_s", "eval_s", "run_dir", "error"]
    tmp = out_dir / "results.csv.tmp"
    with open(tmp, "w", newline="") as f:
        w = csv.writer(f)
        w.writerow(cols)
        for r in ranked:
            lo, hi = r.get("score_ci95") or (None, None)
            w.writerow([r.get("rank") or "", r["trial"], r["status"], _num(r.get("score")), _num(lo), _num(hi),
                        _num(r.get("win_rate")), *[r["params"].get(k, "") for k in keys], r.get("version", ""),
                        r.get("env_steps", ""), r.get("train_s", ""), r.get("eval_s", ""), r.get("run_dir", ""),
                        r.get("error") or ""])
    os.replace(tmp, out_dir / "results.csv")
    if final and best is not None:
        lo, hi = best["score_ci95"]
        header = (f"Winning config of `alphaarena sweep {cfg.path}` ({head['mode']}, {len(done)} trials of "
                  f"{head['updates']} updates / {head['time_limit_minutes']:g} min, scored on {head['eval_games']} "
                  f"held-out seeds).\nTrial {best['trial']}: score {best['score']:.4f} [{lo or 0:.4f}, {hi or 0:.4f}], "
                  f"win rate {best['win_rate']:.4f}.\nSwept: " + _fmt(best["params"]) +
                  (("\nAlso set for every trial: " + _fmt(_trial_keys(overrides))) if _trial_keys(overrides) else "") +
                  f"\nWritten {time.strftime('%Y-%m-%d %H:%M:%S')}; comments of the original file are not kept.")
        text = winning_toml(cfg, overrides, best["params"], header)
        (out_dir / "best.toml").write_text(text)
        load(out_dir / "best.toml")                        # it must load
        res["best_config"] = str(out_dir / "best.toml")
    tmp = out_dir / "sweep.json.tmp"
    tmp.write_text(json.dumps(res, indent=1, default=str))
    os.replace(tmp, out_dir / "sweep.json")
    return res


def _num(x) -> str:
    return "" if x is None else f"{x:.4f}"


def _print_table(res: dict, log: Callable[[str], None]) -> None:
    keys = list(res["space"])
    rows = [["rank", "trial", "score", "95% interval", "win rate", *keys, "version"]]
    by = {r["trial"]: r for r in res["trials"]}
    for t in res["ranking"]:
        r = by[t]
        lo, hi = r.get("score_ci95") or (None, None)
        rows.append([str(r.get("rank") or "-"), str(t),
                     f"{r['score']:.3f}" if r.get("score") is not None else r["status"],
                     f"[{lo:.3f}, {hi:.3f}]" if lo is not None else "",
                     f"{r['win_rate']:.3f}" if r.get("win_rate") is not None else "",
                     *[f"{r['params'][k]:g}" if isinstance(r["params"].get(k), float) else str(r["params"].get(k))
                       for k in keys], str(r.get("version", ""))])
    wid = [max(len(row[i]) for row in rows) for i in range(len(rows[0]))]
    for row in rows:
        log("  " + "  ".join(c.rjust(w) for c, w in zip(row, wid)))
    if res.get("best_config"):
        log(f"winner: trial {res['best']['trial']} -> {res['best_config']}")
    else:
        log("no trial finished: no winning config")


def main(argv: list[str] | None = None) -> int:
    from ..cli import add_config_args, load_config_args, parse_overrides
    ap = argparse.ArgumentParser(prog="alphaarena sweep",
                                 description="Short trainings over a grid or random sample of settings, ranked.")
    add_config_args(ap)
    ap.add_argument("--mode", choices=("grid", "random"), help="default [sweep] mode")
    ap.add_argument("--trials", type=int, help="random mode: number of trials (default [sweep] trials)")
    ap.add_argument("--parallel", type=int, default=1, help="trials run at once (default 1)")
    ap.add_argument("--out", help="output directory (default runs/sweep-<config>-<time>)")
    args = ap.parse_args(argv)
    cfg = load_config_args(args)
    try:
        res = sweep(cfg, mode=args.mode, trials=args.trials, out=args.out, parallel=args.parallel,
                    overrides=parse_overrides(args.overrides))
    except (ConfigError, OSError, ValueError) as e:
        print(f"alphaarena sweep: {e}", file=sys.stderr)
        return 1
    if res.get("interrupted"):
        return 130
    return 0 if res.get("best_config") else 1
