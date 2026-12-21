#!/usr/bin/env python3
"""Paired recipe experiments on the zero-knowledge track, with exact probes (docs/transfer.md).

`cli.py dev` compares recipes under the full protocol. This is the cheaper loop before it: train
candidate arms on a few games and seeds, score each checkpoint on the validation seeds against the
reference bot and random play (or alone, for single-player games), and add exact measures where
the repository has them: oracle move accuracy for tic_tac_toe and connect_four, exploitability
for kuhn_poker and leduc_poker. Training uses the zero-knowledge track's own overrides
(`engine.train_overrides`), so a recipe found here can be frozen unchanged.

    python3 benchmarks/transfer/explore.py grid SPEC.json --out runs/explore/NAME [--jobs 3]
    python3 benchmarks/transfer/explore.py table runs/explore/NAME [MORE_DIRS] [--baseline base]
    python3 benchmarks/transfer/explore.py arena runs/explore/NAME [--arms a,b] [--games g,h]
    python3 benchmarks/transfer/explore.py reprobe runs/explore/NAME [--all]

SPEC.json:

    {"games": ["tic_tac_toe", "connect_four"], "seeds": [1, 2, 3],
     "budget": {"env_steps": 1000000, "minutes": 60},
     "game_budget": {"hextrade": {"env_steps": 2000000, "minutes": 120}},
     "eval_games": 240,
     "threads": 4,                                    # train.learner_threads
     "train": ["train.actor_threads=2"],              # added to every arm
     "arms": {"base": [], "e4v": ["train.epochs=4", "train.value_norm=true"]},
     "binary": {"base": "target/other/alphaarena"}}   # per-arm launcher (default ./alphaarena)

Each finished cell appends one line to OUT/results.jsonl; a rerun skips the cells already there.
Arms of one seed start together, so with `--jobs` equal to the number of arms, time-limited arms
share the machine with each other rather than with other seeds.
"""

from __future__ import annotations

import argparse
import json
import math
import os
import shutil
import subprocess
import sys
import threading
import time
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from typing import Any

BENCH_DIR = Path(__file__).resolve().parent.parent
if str(BENCH_DIR) not in sys.path:
    sys.path.insert(0, str(BENCH_DIR))

from lib import REPO_ROOT, load_toml, set_override_args, t_crit_95  # noqa: E402

from transfer import engine  # noqa: E402
from transfer.probe import probe_game  # noqa: E402

MANIFEST_PATH = BENCH_DIR / "transfer" / "manifest.toml"
DEFAULT_BIN = str(REPO_ROOT / "alphaarena")
ORACLE_GAMES = {"tic_tac_toe", "connect_four"}
EXPLOIT_SAMPLES = {"kuhn_poker": 1000, "leduc_poker": 200}
# Head-to-head games between greedy players start from random openings so they differ.
ARENA_SETTINGS = {"tic_tac_toe": ["opening_plies=2"], "connect_four": ["opening_plies=4"]}
WRITE_LOCK = threading.Lock()


def game_facts(binary: str, manifest: dict[str, Any], game: str) -> dict[str, Any]:
    facts = probe_game(binary, manifest, game, cwd=REPO_ROOT)
    if not facts.get("available"):
        raise SystemExit(f"{game}: {facts.get('reason')}: {facts.get('detail')}")
    facts["metric"] = manifest["games"][game].get("metric", "score")
    return facts


def arm_recipe(spec: dict[str, Any], game: str, arm: str, facts: dict[str, Any]) -> dict[str, Any]:
    overrides = list(spec.get("train", [])) + list(spec.get("game_train", {}).get(game, [])) + list(spec["arms"][arm])
    return engine.game_recipe({"overrides": overrides}, facts["metric"], facts["disabled_hints"])


def budget(spec: dict[str, Any], game: str) -> dict[str, Any]:
    out = dict(spec.get("budget", {}))
    out.update(spec.get("game_budget", {}).get(game, {}))
    return out


def train_argv(spec: dict[str, Any], game: str, arm: str, seed: int, facts: dict[str, Any], run_dir: Path) -> list[str]:
    plan = budget(spec, game)
    overrides = engine.train_overrides({}, arm_recipe(spec, game, arm, facts)) + [
        f"train.seed={seed}",
        f"train.total_env_steps={int(plan.get('env_steps', 0))}",
        f"train.time_limit_minutes={float(plan.get('minutes', 0))}",
        f"train.total_updates={int(plan.get('updates', 0))}",
        f"train.learner_threads={int(spec.get('threads', 0))}",
        "eval.background=false",
    ]
    if spec.get("actors"):
        overrides.append(f"train.n_actors={int(spec['actors'])}")
    return [binary_for(spec, arm), "train", f"configs/{game}.toml", "--run-dir", str(run_dir)] + set_override_args(overrides)


def eval_inputs(spec: dict[str, Any], game: str, arm: str, facts: dict[str, Any]) -> list[str]:
    """What an evaluation needs to rebuild the arm's inputs (the model shape comes from the checkpoint)."""
    return engine.direct_overrides({}, arm_recipe(spec, game, arm, facts))


def binary_for(spec: dict[str, Any], arm: str) -> str:
    path = spec.get("binary", {}).get(arm)
    return str((REPO_ROOT / path).resolve()) if path else DEFAULT_BIN


def evaluate(binary: str, game: str, player: str, opponent: str | None, games: int, overrides: list[str], metric: str, log: Path, settings: list[str] | None = None) -> dict[str, Any]:
    argv = [binary, "eval", f"configs/{game}.toml", "--player", player, "--seeds", str(games), "--quiet", "--json", "-"]
    if opponent:
        argv += ["--opponent", opponent]
    for item in settings or []:
        argv += ["--settings", item]
    proc = subprocess.run(argv + set_override_args(overrides), cwd=REPO_ROOT, capture_output=True, text=True, timeout=7200)
    if proc.returncode != 0:
        with open(log, "a") as handle:
            handle.write(proc.stderr)
        return {"status": "failed", "reason": proc.stderr.strip().splitlines()[-1:]}
    data = json.loads(proc.stdout)
    values = []
    for row in data.get("games_detail", []):
        if int(row.get("result", 0)) < 0:
            continue
        value = row.get("score") if metric == "score" else (row.get("scalars") or {}).get(metric)
        if value is not None:
            values.append(float(value))
    n = len(values)
    mean = sum(values) / n if n else float("nan")
    var = sum((v - mean) ** 2 for v in values) / (n - 1) if n > 1 else 0.0
    return {
        "status": "ok",
        "opponent": opponent or "solo",
        "score": mean,
        "se": math.sqrt(var / n) if n else float("nan"),
        "games": n,
        "errors": int(data.get("errors", 0) or 0),
        "win_rate": data.get("win_rate"),
    }


def probes(game: str, run_dir: Path, inputs: list[str], log: Path, binary: str) -> dict[str, Any]:
    """Oracle move grades and poker exploitability. These tools call ./alphaarena, which runs
    ALPHAARENA_BIN when it is set, so they use the arm's own build."""
    out: dict[str, Any] = {}
    env = dict(os.environ)
    if Path(binary).resolve() != Path(DEFAULT_BIN).resolve():
        env["ALPHAARENA_BIN"] = str(Path(binary).resolve())
    if game in ORACLE_GAMES:
        argv = [sys.executable, "-m", "benchmarks.oracles", "run", game, "--player", str(run_dir), "--split", "validation", "--json", "-"]
        proc = subprocess.run(argv, cwd=REPO_ROOT, capture_output=True, text=True, timeout=3600, env=env)
        if proc.returncode == 0:
            m = json.loads(proc.stdout)["metrics"]
            out["oracle"] = {
                "accuracy": m["outcome_preserving_accuracy"]["rate"],
                "decisive": m["outcome_preserving_accuracy_decisive"]["rate"],
            }
        else:
            with open(log, "a") as handle:
                handle.write(proc.stderr)
            out["oracle"] = {"status": "failed"}
    if game in EXPLOIT_SAMPLES:
        # The tool chooses greedy or sampled play itself, so it gets the inputs without `eval.*`.
        inputs = [o for o in inputs if not o.startswith("eval.")]
        for name, extra in (("greedy", []), ("sampled", ["--samples", str(EXPLOIT_SAMPLES[game])])):
            argv = ["games/openspiel/run", "-m", "aa_openspiel.exploit", f"configs/{game}.toml", "--player", str(run_dir), "--json", "-"]
            proc = subprocess.run(argv + extra + set_override_args(inputs), cwd=REPO_ROOT, capture_output=True, text=True, timeout=3600, env=env)
            if proc.returncode == 0:
                out["exploit_" + name] = json.loads(proc.stdout.strip().splitlines()[-1])["exploitability"]
            else:
                with open(log, "a") as handle:
                    handle.write(proc.stderr)
                out["exploit_" + name] = None
    return out


def cell(spec: dict[str, Any], out: Path, game: str, arm: str, seed: int, facts: dict[str, Any]) -> dict[str, Any]:
    work = out / "work" / f"{arm}-{game}-s{seed}"
    if work.exists():
        shutil.rmtree(work)
    work.mkdir(parents=True)
    log = work / "log.txt"
    argv = train_argv(spec, game, arm, seed, facts, work / "run")
    # The time limit stops training; the margin covers start-up and the final save.
    minutes = float(budget(spec, game).get("minutes", 0)) or 240.0
    started = time.time()
    with open(log, "a") as handle:
        handle.write("$ " + " ".join(argv) + "\n")
        handle.flush()
        proc = subprocess.run(argv, cwd=REPO_ROOT, stdout=handle, stderr=subprocess.STDOUT, timeout=minutes * 60 + 1800)
    row: dict[str, Any] = {"game": game, "arm": arm, "seed": seed, "train_wall_s": time.time() - started, "split": facts["split"], "metric": facts["metric"]}
    if proc.returncode != 0:
        return row | {"status": "failed", "reason": log.read_text().strip().splitlines()[-1:]}
    summary = json.loads((work / "run" / "summary.json").read_text())
    metrics = [json.loads(line) for line in (work / "run" / "metrics.jsonl").read_text().splitlines() if line.strip()]
    row |= {
        "status": "ok",
        "version": summary.get("version"),
        "env_steps": summary.get("env_steps"),
        "stop_reason": summary.get("stop_reason"),
        "t_collect": sum(m.get("t_collect", 0) for m in metrics),
        "t_ppo": sum(m.get("t_ppo", 0) for m in metrics),
        "last": {k: metrics[-1].get(k) for k in ("entropy", "explained_variance", "approx_kl", "clip_frac", "loss_v")} if metrics else {},
    }
    binary = binary_for(spec, arm)
    inputs = eval_inputs(spec, game, arm, facts)
    row["eval"] = {
        (opponent or "solo"): evaluate(binary, game, str(work / "run"), opponent, int(spec.get("eval_games", 240)), inputs, facts["metric"], log)
        for opponent in engine.game_opponents(facts)
    }
    row["probes"] = probes(game, work / "run", inputs, log, binary)
    if not spec.get("keep_runs", True):
        shutil.rmtree(work / "run", ignore_errors=True)
    return row


def read_rows(out: Path) -> list[dict[str, Any]]:
    path = out / "results.jsonl"
    return [json.loads(line) for line in path.read_text().splitlines() if line.strip()] if path.exists() else []


def grid(args: argparse.Namespace) -> int:
    spec = json.loads(Path(args.spec).read_text())
    out = Path(args.out)
    out.mkdir(parents=True, exist_ok=True)
    (out / "spec.json").write_text(json.dumps(spec, indent=1))
    done = {(r["game"], r["arm"], r["seed"]) for r in read_rows(out) if r.get("status") == "ok"}
    manifest = load_toml(MANIFEST_PATH)
    facts = {g: game_facts(DEFAULT_BIN, manifest, g) for g in spec["games"]}
    todo = [(g, a, s) for s in spec["seeds"] for g in spec["games"] for a in spec["arms"] if (g, a, s) not in done]
    print(f"{len(todo)} cells to run, {len(done)} already done", flush=True)

    def work(item: tuple[str, str, int]) -> None:
        game, arm, seed = item
        try:
            row = cell(spec, out, game, arm, seed, facts[game])
        except Exception as exc:  # a timeout or a broken run must not stop the other cells
            row = {"game": game, "arm": arm, "seed": seed, "status": "failed", "reason": repr(exc)}
        with WRITE_LOCK:
            with open(out / "results.jsonl", "a") as handle:
                handle.write(json.dumps(row) + "\n")
            brief = {k: row.get(k) for k in ("game", "arm", "seed", "status", "version", "env_steps")}
            brief["eval"] = {k: round(v.get("score", float("nan")), 4) for k, v in row.get("eval", {}).items()}
            print(json.dumps(brief), flush=True)

    with ThreadPoolExecutor(max_workers=max(1, args.jobs)) as pool:
        list(pool.map(work, todo))
    return 0


def mean_sd(values: list[float]) -> tuple[float, float]:
    m = sum(values) / len(values)
    sd = (sum((v - m) ** 2 for v in values) / (len(values) - 1)) ** 0.5 if len(values) > 1 else 0.0
    return m, sd


def lookup(row: dict[str, Any], key: str) -> Any:
    value: Any = row.get("probes", {})
    for part in key.split("."):
        value = value.get(part) if isinstance(value, dict) else None
    return value


MEASURES = (
    ("oracle.accuracy", "oracle"),
    ("oracle.decisive", "decisive"),
    ("exploit_greedy", "expl_g"),
    ("exploit_sampled", "expl_s"),
)


def measures(row: dict[str, Any]) -> dict[str, float]:
    """Every number a cell is judged on: its score per opponent and its probes."""
    out = {name: float(e["score"]) for name, e in row.get("eval", {}).items() if e.get("status") == "ok"}
    for key, label in MEASURES:
        value = lookup(row, key)
        if isinstance(value, (int, float)):
            out[label] = float(value)
    return out


def table(args: argparse.Namespace) -> int:
    """Mean ± sd over seeds per game and arm. With --baseline, each arm also gets its paired
    difference from the baseline over the seeds both have (mean ± 95% t interval)."""
    rows = [r for d in args.dir for r in read_rows(Path(d)) if r.get("status") == "ok"]
    order = list(load_toml(MANIFEST_PATH)["games"])
    games = sorted({r["game"] for r in rows}, key=order.index)
    arms = list(dict.fromkeys(r["arm"] for r in rows))
    for game in games:
        print(f"== {game}")
        base = {r["seed"]: measures(r) for r in rows if r["game"] == game and r["arm"] == args.baseline}
        for arm in arms:
            cells = [r for r in rows if r["game"] == game and r["arm"] == arm]
            if not cells:
                continue
            values = [measures(c) for c in cells]
            parts = []
            for name in dict.fromkeys(k for v in values for k in v):
                column = [v[name] for v in values if name in v]
                text = "{} {:.3f}±{:.3f}".format(name, *mean_sd(column))
                diffs = [measures(c)[name] - base[c["seed"]][name] for c in cells if arm != args.baseline and name in base.get(c["seed"], {}) and name in measures(c)]
                if len(diffs) > 1:
                    m, sd = mean_sd(diffs)
                    text += " ({:+.3f}±{:.3f})".format(m, t_crit_95(len(diffs) - 1) * sd / math.sqrt(len(diffs)))
                parts.append(text)
            steps = sum(c.get("env_steps") or 0 for c in cells) / len(cells)
            wall = sum(c.get("train_wall_s") or 0 for c in cells) / len(cells)
            print(f"  {arm:12s} n={len(cells)} steps={steps:,.0f} wall={wall:.0f}s  " + "  ".join(parts))
    return 0


def arena(args: argparse.Namespace) -> int:
    """Each pair of arms' checkpoints of the same seed play `--games-per-pair` games on the
    validation seeds (seats rotate), scored for the first arm. Model players take their network
    shape from their checkpoints, so arms with different `model.*` overrides can meet."""
    out = Path(args.dir)
    spec = json.loads((out / "spec.json").read_text())
    ok = {(r["game"], r["arm"], r["seed"]) for r in read_rows(out) if r.get("status") == "ok"}
    arms = args.arms.split(",") if args.arms else list(spec["arms"])
    games = args.games.split(",") if args.games else spec["games"]
    cache = out / "arena.jsonl"
    done = {}
    if cache.exists():
        for line in cache.read_text().splitlines():
            if line.strip():
                r = json.loads(line)
                done[(r["game"], r["a"], r["b"], r["seed"])] = r
    manifest = load_toml(MANIFEST_PATH)
    for game in games:
        facts = game_facts(DEFAULT_BIN, manifest, game)
        if int(facts.get("players", {}).get("max", 1)) <= 1:
            continue
        print(f"== {game}")
        for i, a in enumerate(arms):
            for b in arms[i + 1:]:
                scores = []
                for seed in spec["seeds"]:
                    if (game, a, seed) not in ok or (game, b, seed) not in ok:
                        continue
                    key = (game, a, b, seed)
                    if key not in done:
                        run_a = out / "work" / f"{a}-{game}-s{seed}" / "run"
                        run_b = out / "work" / f"{b}-{game}-s{seed}" / "run"
                        result = evaluate(binary_for(spec, a), game, str(run_a), str(run_b), args.games_per_pair, eval_inputs(spec, game, a, facts), facts["metric"], out / "arena.log", ARENA_SETTINGS.get(game, []))
                        done[key] = {"game": game, "a": a, "b": b, "seed": seed, "score": result.get("score"), "se": result.get("se"), "games": result.get("games")}
                        with open(cache, "a") as handle:
                            handle.write(json.dumps(done[key]) + "\n")
                    scores.append(done[key]["score"])
                if scores:
                    m, sd = mean_sd(scores)
                    print(f"  {a} vs {b}: {m:.3f}±{sd:.3f} over {len(scores)} seeds  " + " ".join(f"{v:.3f}" for v in scores))
    return 0


def reprobe(args: argparse.Namespace) -> int:
    """Probe finished cells again: those whose probes failed, or all with --all. Rewrites
    results.jsonl, so run it only while no grid writes to the directory."""
    out = Path(args.dir)
    spec = json.loads((out / "spec.json").read_text())
    manifest = load_toml(MANIFEST_PATH)
    rows = read_rows(out)
    facts: dict[str, dict[str, Any]] = {}
    changed = 0
    for row in rows:
        if row.get("status") != "ok" or row["arm"] not in spec["arms"]:
            continue
        current = row.get("probes") or {}
        failed = any(v is None or (isinstance(v, dict) and v.get("status") == "failed") for v in current.values())
        work = out / "work" / f"{row['arm']}-{row['game']}-s{row['seed']}"
        if not (failed or args.all) or not (work / "run").exists():
            continue
        if row["game"] not in facts:
            facts[row["game"]] = game_facts(DEFAULT_BIN, manifest, row["game"])
        inputs = eval_inputs(spec, row["game"], row["arm"], facts[row["game"]])
        row["probes"] = probes(row["game"], work / "run", inputs, work / "log.txt", binary_for(spec, row["arm"]))
        changed += 1
        print(row["arm"], row["game"], row["seed"], row["probes"], flush=True)
    (out / "results.jsonl").write_text("".join(json.dumps(r) + "\n" for r in rows))
    print(f"{changed} cells probed again")
    return 0


def main() -> int:
    p = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    sub = p.add_subparsers(dest="cmd", required=True)
    g = sub.add_parser("grid", help="train and score every cell of a spec")
    g.add_argument("spec")
    g.add_argument("--out", required=True)
    g.add_argument("--jobs", type=int, default=1)
    t = sub.add_parser("table", help="mean ± sd across seeds for each game and arm")
    t.add_argument("dir", nargs="+", help="one or more grid directories, read together")
    t.add_argument("--baseline", default="base", help="arm the paired differences are taken from")
    r = sub.add_parser("arena", help="head-to-head games between arms of the same seed")
    r.add_argument("dir")
    r.add_argument("--arms", default="")
    r.add_argument("--games", default="")
    r.add_argument("--games-per-pair", type=int, default=240)
    q = sub.add_parser("reprobe", help="run the exact probes again")
    q.add_argument("dir")
    q.add_argument("--all", action="store_true")
    a = p.parse_args()
    return {"grid": grid, "table": table, "arena": arena, "reprobe": reprobe}[a.cmd](a)


if __name__ == "__main__":
    sys.exit(main())
