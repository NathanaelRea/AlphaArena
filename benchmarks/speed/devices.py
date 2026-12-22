#!/usr/bin/env python3
"""Measure training throughput per game for each device setup, as training sees it.

Usage: python3 benchmarks/speed/devices.py --out FILE.json [--games a,b] [--setups cpu,split,gpu]
           [--epochs 2,4] [--repeats 3] [--updates 2] [--lock FILE] [--bin PATH]
       python3 benchmarks/speed/devices.py --out FILE.json --table

Runs from the repository root. Every run trains `--updates` updates of the game's default
config with background evaluation off and records the last update: collection seconds, PPO
seconds, and env steps per second of the whole update. Setups:

  cpu    learner and actors on the CPU
  split  learner on the GPU, actors on the CPU
  gpu    learner and actors on the GPU

The output file is rewritten after every run and finished runs are skipped, so an interrupted
sweep resumes. With `--lock` each run holds that file lock, so other heavy jobs on the machine
can take turns. GPU runs start under `choom -n 1000` so the kernel stops them first if memory
runs out. `--table` prints the medians as a Markdown table.
"""
import argparse, json, shutil, statistics, subprocess, sys, tempfile, time
from pathlib import Path

GAMES = ["tic_tac_toe", "connect_four", "kuhn_poker", "solitaire", "hextrade", "checkers",
         "othello", "leduc_poker", "deckbuilder", "catanatron", "chess", "blackjack"]
SETUPS = {"cpu": ("cpu", "cpu"), "split": ("gpu", "cpu"), "gpu": ("gpu", "gpu")}
KEYS = ("t_collect", "t_ppo", "update_s", "steps_per_s", "fresh_steps")


def run_one(a, game, setup, epochs):
    device, actor_device = SETUPS[setup]
    run = Path(tempfile.mkdtemp(prefix=f"devices-{game}-{setup}-"))
    argv = [a.bin, "train", f"configs/{game}.toml", "--run-dir", str(run / "run"),
            "--set", f"train.total_updates={a.updates}", "--set", "eval.background=false",
            "--set", "train.time_limit_minutes=0", "--set", f"train.epochs={epochs}",
            "--set", f"train.device={device}", "--set", f"train.actor_device={actor_device}"]
    for s in a.set:
        argv += ["--set", s]
    if setup != "cpu":
        argv = ["choom", "-n", "1000", "--"] + argv
    if a.lock:
        argv = ["flock", "-w", "7200", a.lock] + argv
    start = time.time()
    try:
        proc = subprocess.run(argv, capture_output=True, text=True, timeout=a.timeout)
        code, tail = proc.returncode, (proc.stderr or proc.stdout).strip().splitlines()[-1:]
    except subprocess.TimeoutExpired:
        code, tail = -1, ["timed out"]
    row = {"game": game, "setup": setup, "epochs": epochs, "wall_s": time.time() - start,
           "ok": code == 0}
    metrics = run / "run" / "metrics.jsonl"
    if code == 0 and metrics.exists():
        m = json.loads(metrics.read_text().splitlines()[-1])
        row.update({k: m.get(k) for k in KEYS})
    else:
        row["error"] = tail
    shutil.rmtree(run, ignore_errors=True)
    return row


def table(rows):
    groups = {}
    for r in rows:
        if r["ok"]:
            groups.setdefault((r["game"], r["epochs"], r["setup"]), []).append(r)
    med = {k: {m: statistics.median(r[m] for r in v) for m in KEYS} for k, v in groups.items()}
    print("| Game | Epochs | Setup | Collect s | PPO s | Env steps/s | vs CPU |")
    print("|---|---|---|---|---|---|---|")
    for game in GAMES:
        for epochs in sorted({k[1] for k in med if k[0] == game}):
            base = med.get((game, epochs, "cpu"))
            for setup in SETUPS:
                m = med.get((game, epochs, setup))
                if not m:
                    continue
                ratio = f"{m['steps_per_s'] / base['steps_per_s']:.2f}x" if base else ""
                print(f"| {game} | {epochs} | {setup} | {m['t_collect']:.2f} | {m['t_ppo']:.2f} "
                      f"| {m['steps_per_s']:.0f} | {ratio} |")


def main() -> int:
    p = argparse.ArgumentParser()
    p.add_argument("--out", required=True)
    p.add_argument("--bin", default="./alphaarena")
    p.add_argument("--games", default=",".join(GAMES))
    p.add_argument("--setups", default="cpu,split,gpu")
    p.add_argument("--epochs", default="2,4")
    p.add_argument("--repeats", type=int, default=3)
    p.add_argument("--updates", type=int, default=2)
    p.add_argument("--timeout", type=float, default=3600)
    p.add_argument("--lock", default="")
    p.add_argument("--set", action="append", default=[])
    p.add_argument("--table", action="store_true")
    a = p.parse_args()
    out = Path(a.out)
    rows = json.loads(out.read_text()) if out.exists() else []
    if a.table:
        table(rows)
        return 0
    for game in a.games.split(","):
        for epochs in [int(e) for e in a.epochs.split(",")]:
            for setup in a.setups.split(","):
                done = sum(1 for r in rows
                           if (r["game"], r["epochs"], r["setup"]) == (game, epochs, setup))
                for _ in range(done, a.repeats):
                    row = run_one(a, game, setup, epochs)
                    rows.append(row)
                    print(json.dumps(row), flush=True)
                    out.write_text(json.dumps(rows, indent=1))
    return 0


if __name__ == "__main__":
    sys.exit(main())
