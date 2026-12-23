"""Audit a native eval JSON file. Add --replay to verify recorded actions."""

import argparse
import json
from pathlib import Path

from optimizer.discovery import SimulatorError
from optimizer.runner import BINARY

from . import check, replay
from .worlds import worlds


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("evaluation", type=Path)
    parser.add_argument("--replay", metavar="CONFIG", type=Path)
    parser.add_argument(
        "--worlds",
        type=Path,
        metavar="CONFIG",
        help="probe matching opening and midgame views",
    )
    parser.add_argument(
        "--pairs",
        type=Path,
        help="expected equivalent or revealed prefixes for --worlds",
    )
    parser.add_argument("--draws", type=int, default=4)
    parser.add_argument("--batch", type=int, default=32)
    parser.add_argument(
        "--allow-cutoffs",
        action="store_true",
        help="diagnose decision limits with --replay, counting unfinished games as non-wins",
    )
    parser.add_argument(
        "--public-actions",
        action="store_true",
        help="check greedy model choices when the public frame repeats during replay",
    )
    parser.add_argument(
        "--repetitions",
        type=int,
        metavar="MIN_DECISIONS",
        help="find long repeated move sequences anywhere in replayed games",
    )
    args = parser.parse_args()
    if args.pairs and not args.worlds:
        parser.error("--pairs requires --worlds")
    if args.repetitions is not None and not args.replay:
        parser.error("--repetitions requires --replay")
    if args.public_actions and not args.replay:
        parser.error("--public-actions requires --replay")
    if args.allow_cutoffs and not args.replay:
        parser.error("--allow-cutoffs requires --replay")
    try:
        data = json.loads(args.evaluation.read_text())
        result = (
            replay(
                data,
                args.replay,
                BINARY,
                args.batch,
                allow_cutoffs=args.allow_cutoffs,
                public_actions=args.public_actions,
                repetitions=args.repetitions,
            )
            if args.replay
            else check(data)
        )
        if args.worlds:
            result["worlds"] = worlds(
                data,
                args.worlds,
                BINARY,
                args.draws,
                json.loads(args.pairs.read_text()) if args.pairs else (),
            )
    except (
        KeyError,
        IndexError,
        TypeError,
        ValueError,
        OSError,
        SimulatorError,
    ) as error:
        parser.error(str(error))
    print(json.dumps(result, indent=2, allow_nan=False))
    if any(
        result.get(k, {}).get("status") == "review"
        for k in ("worlds", "public_actions")
    ):
        raise SystemExit(1)


if __name__ == "__main__":
    main()
