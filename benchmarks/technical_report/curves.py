#!/usr/bin/env python3
"""Learning curves from saved checkpoints: measure every numbered checkpoint of training runs
against an exact reference.

    python3 benchmarks/technical_report/curves.py --out rows.jsonl --bin target/exp/aa-v1 \\
        runs/exp/g1/work/base-tic_tac_toe-s1/run runs/exp/g1/work/base-kuhn_poker-s1/run ...

Run from the repository root. Run directories are named the way `benchmarks/transfer/explore.py`
names them, `<arm>-<game>-s<seed>/run`, which gives each row its arm, game and seed. Training
saves `checkpoints/vNNNNNN.aa` every `train.checkpoint_every` versions, and each checkpoint's
environment steps and training time come from the run's `metrics.jsonl`.

- tic_tac_toe, connect_four: oracle move accuracy on the validation positions
  (`python3 -m benchmarks.oracles run`), overall and on decisive positions. Mode `greedy`.
- kuhn_poker, leduc_poker: exploitability (`aa_openspiel.exploit`), of greedy play (exact) and of
  sampled play (`--samples`, an upper estimate). Modes `greedy` and `sampled`.

`--bin` sets ALPHAARENA_BIN, so checkpoints are measured with the build that trained them. Rows
already in `--out` are skipped, so an interrupted run resumes.
"""
import argparse
import json
import os
import re
import subprocess
import sys
import threading
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
ORACLE_GAMES = {"tic_tac_toe", "connect_four"}
POKER_SAMPLES = {"kuhn_poker": 1000, "leduc_poker": 200}
NAME = re.compile(r"^(?P<arm>.+)-(?P<game>" + "|".join(sorted(ORACLE_GAMES | set(POKER_SAMPLES))) + r")-s(?P<seed>\d+)$")


def measure(game: str, mode: str, ckpt: Path, env: dict) -> dict:
    if game in ORACLE_GAMES:
        argv = [sys.executable, "-m", "benchmarks.oracles", "run", game, "--player", str(ckpt), "--split", "validation", "--json", "-"]
        proc = subprocess.run(argv, cwd=ROOT, capture_output=True, text=True, env=env, timeout=3600, check=True)
        metrics = json.loads(proc.stdout)["metrics"]
        return {"accuracy": metrics["outcome_preserving_accuracy"]["rate"], "decisive": metrics["outcome_preserving_accuracy_decisive"]["rate"]}
    argv = ["games/openspiel/run", "-m", "aa_openspiel.exploit", f"configs/{game}.toml", "--player", str(ckpt), "--json", "-"]
    if mode == "sampled":
        argv += ["--samples", str(POKER_SAMPLES[game])]
    proc = subprocess.run(argv, cwd=ROOT, capture_output=True, text=True, env=env, timeout=3600, check=True)
    return {"exploitability": json.loads(proc.stdout.strip().splitlines()[-1])["exploitability"]}


def main() -> int:
    p = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    p.add_argument("runs", nargs="+", type=Path, help="run directories, <arm>-<game>-s<seed>/run")
    p.add_argument("--out", required=True)
    p.add_argument("--bin", help="the alphaarena binary the runs trained with")
    p.add_argument("--jobs", type=int, default=4)
    a = p.parse_args()
    done = set()
    if os.path.exists(a.out):
        with open(a.out) as f:
            for line in f:
                r = json.loads(line)
                done.add((r["arm"], r["game"], r["seed"], r["version"], r["mode"]))
    env = dict(os.environ)
    if a.bin:
        env["ALPHAARENA_BIN"] = str(Path(a.bin).resolve())
    jobs = []
    for run in a.runs:
        match = NAME.match(run.resolve().parent.name)
        if not match:
            p.error(f"{run}: expected a directory <arm>-<game>-s<seed>/run")
        arm, game, seed = match["arm"], match["game"], int(match["seed"])
        with open(run / "metrics.jsonl") as f:
            steps = {m["version"]: (m["env_steps"], m["elapsed_s"]) for m in map(json.loads, f)}
        modes = ["greedy"] if game in ORACLE_GAMES else ["greedy", "sampled"]
        for ckpt in sorted((run / "checkpoints").glob("v*.aa")):
            version = int(ckpt.stem[1:])
            for mode in modes:
                if (arm, game, seed, version, mode) not in done:
                    jobs.append((arm, game, seed, version, mode, ckpt, steps[version]))
    print(len(jobs), "checkpoints to measure", flush=True)
    lock = threading.Lock()

    def run_one(job):
        arm, game, seed, version, mode, ckpt, (env_steps, elapsed) = job
        try:
            result = measure(game, mode, ckpt, env)
        except subprocess.CalledProcessError as error:
            print("failed", ckpt, mode, (error.stderr or "")[-500:], file=sys.stderr, flush=True)
            return
        row = {"arm": arm, "game": game, "seed": seed, "version": version, "env_steps": env_steps,
               "elapsed_s": round(elapsed, 2), "mode": mode, **result}
        with lock, open(a.out, "a") as f:
            f.write(json.dumps(row) + "\n")

    with ThreadPoolExecutor(max_workers=a.jobs) as pool:
        list(pool.map(run_one, jobs))
    return 0


if __name__ == "__main__":
    sys.exit(main())
