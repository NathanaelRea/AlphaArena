"""Compare the last sampled policy with a private uniform checkpoint draw per game."""

import argparse
import json
import subprocess
from pathlib import Path

from optimizer.discovery import SimulatorError

from . import evaluate, plan


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("config", type=Path)
    p.add_argument("run", type=Path)
    p.add_argument("--out", type=Path, required=True)
    p.add_argument("--start", type=int, required=True)
    p.add_argument("--games", type=int, required=True)
    p.add_argument("--draw-seed", type=int, required=True)
    p.add_argument(
        "--last", type=int, default=0, help="Use the last N saved updates (default all)"
    )
    p.add_argument(
        "--opponent",
        choices=("reference", "random"),
        help="Required for multiplayer games",
    )
    p.add_argument(
        "--verify",
        action="store_true",
        help="Regenerate and compare every trace without replacing it",
    )
    args = p.parse_args()
    try:
        spec = plan(
            args.config,
            args.run,
            args.start,
            args.games,
            args.draw_seed,
            args.last,
            args.opponent,
        )
        result, _, _ = evaluate(spec, args.out, args.verify)
        print(json.dumps(result, indent=2))
    except (
        KeyError,
        TypeError,
        ValueError,
        SimulatorError,
        OSError,
        subprocess.CalledProcessError,
    ) as e:
        p.error(str(e))


if __name__ == "__main__":
    main()
