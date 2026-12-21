#!/usr/bin/env python3
"""Time one PPO update per game for one or more alphaarena binaries.

Usage: python3 benchmarks/speed/update.py --bin NAME=PATH [--bin ...] [--games a,b] [--steps N] --out FILE.json
Runs from the repository root. Each run trains `--updates` updates (default 1) with background
evaluation off and reports the last update's collection and PPO seconds from metrics.jsonl.
"""
import argparse, json, shutil, subprocess, sys, tempfile, time
from pathlib import Path

GAMES = ["tic_tac_toe", "connect_four", "kuhn_poker", "solitaire", "hextrade", "checkers",
         "othello", "leduc_poker", "deckbuilder", "chess", "blackjack"]


def main() -> int:
    p = argparse.ArgumentParser()
    p.add_argument("--bin", action="append", required=True, help="NAME=PATH")
    p.add_argument("--games", default=",".join(GAMES))
    p.add_argument("--steps", type=int, default=2048)
    p.add_argument("--updates", type=int, default=1)
    p.add_argument("--set", action="append", default=[])
    p.add_argument("--out", required=True)
    a = p.parse_args()
    results = []
    out = Path(a.out)
    for game in a.games.split(","):
        for spec in a.bin:
            name, path = spec.split("=", 1)
            run = Path(tempfile.mkdtemp(prefix=f"speed-{name}-{game}-"))
            argv = [path, "train", f"configs/{game}.toml", "--run-dir", str(run / "run"),
                    "--set", f"train.total_updates={a.updates}", "--set", "eval.background=false",
                    "--set", f"train.steps_per_update={a.steps}", "--set", "train.time_limit_minutes=0"]
            for s in a.set:
                argv += ["--set", s]
            start = time.time()
            proc = subprocess.run(argv, capture_output=True, text=True)
            wall = time.time() - start
            row = {"game": game, "binary": name, "wall_s": wall, "ok": proc.returncode == 0}
            if proc.returncode == 0:
                lines = (run / "run" / "metrics.jsonl").read_text().splitlines()
                m = json.loads(lines[-1])
                row.update({k: m.get(k) for k in ("t_collect", "t_ppo", "env_steps", "fresh_steps", "loss_pi", "loss_v", "entropy")})
            else:
                row["error"] = (proc.stderr or proc.stdout).strip().splitlines()[-1:] 
            results.append(row)
            print(json.dumps(row), flush=True)
            shutil.rmtree(run, ignore_errors=True)
            out.write_text(json.dumps(results, indent=1))
    return 0


if __name__ == "__main__":
    sys.exit(main())
