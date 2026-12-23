"""Compare repeated self-search distillation against continued PPO."""

import argparse
import fcntl
import subprocess
from pathlib import Path

from benchmarks.iteration import experiment


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("config", type=Path)
    p.add_argument("--out", required=True, type=Path)
    p.add_argument("--planner", choices=["rollout", "mcts", "beam"], default="rollout")
    p.add_argument(
        "--ablate", action="store_true", help="also train PPO with search cost deducted"
    )
    p.add_argument("--select", choices=["all","uncertainty","mistakes","corrections"], default="all")
    p.add_argument("--candidate-games", type=int, default=8)
    p.add_argument("--labels", type=int, default=32)
    p.add_argument("--eval-start", type=int, help="start of fresh validation range")
    p.add_argument("--share", type=float, default=0.25)
    p.add_argument("--minimum", type=float, default=0.01)
    for name, default in [
        ("replicas", 3),
        ("rounds", 2),
        ("warmup", 8),
        ("steps", 32768),
        ("games", 48),
        ("seed", 3000),
        ("worlds", 2),
        ("sim-steps", 64),
        ("threads", 2),
    ]:
        p.add_argument("--" + name, type=int, default=default)
    args = p.parse_args()
    if (
        any(
            type(n) is int and n < 1
            for key, n in vars(args).items()
            if key != "eval_start"
        )
        or args.replicas < 2
    ):
        p.error("use positive counts and at least two training replicas")
    if not 0 < args.share < 1 or not 0 <= args.minimum <= 1 or args.steps > 40_000_000:
        p.error(
            "require 0 < share < 1, 0 <= minimum <= 1 and at most 40M steps per round"
        )
    args.out.mkdir(parents=True, exist_ok=True)
    try:
        with (args.out / ".lock").open("a") as lock:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
            result = experiment(args)
    except (OSError, ValueError, subprocess.CalledProcessError) as exc:
        p.error(str(exc))
    print(result["decision"], args.out / "report.md")


if __name__ == "__main__":
    main()
