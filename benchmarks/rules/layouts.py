"""Pick one non-test seed per possible Relay Skirmish starting layout."""

import argparse
import tomllib
from pathlib import Path

from optimizer.discovery import SimulatorClient
from optimizer.runner import BINARY
from optimizer.store import write

# Five start columns, four paired walls, three of the remaining ten cover pairs.
LAYOUTS = 5 * 4 * 120


def representatives(client, start, stop):
    if client.schema()["game"] != "skirmish":
        raise ValueError("requires Relay Skirmish")
    if start < 0 or start % 2 or stop <= start:
        raise ValueError("need an even nonnegative start and a nonempty range")
    seen = {}
    client.new(128)
    for first in range(start, stop, 256):
        seeds = list(range(first, min(stop, first + 256), 2))
        ids = list(range(len(seeds)))
        client.reset_many(ids, seeds, {"opening": "standard"})
        for frame, seed in zip(client.encode_frames(ids), seeds, strict=True):
            seen.setdefault(frame.raw_bytes, seed)
        if len(seen) >= LAYOUTS:
            break
    if len(seen) != LAYOUTS:
        raise ValueError(f"expected {LAYOUTS} layouts, found {len(seen)}")
    return list(seen.values())


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("config", type=Path)
    p.add_argument("--out", type=Path, required=True)
    p.add_argument("--start", type=int, default=0)
    args = p.parse_args()
    seeds = tomllib.loads(args.config.read_text())["seeds"]
    stop = min(seeds["train_start"], seeds["test_start"])
    with SimulatorClient([str(BINARY), "serve", str(args.config), "--stdio"]) as client:
        panel = representatives(client, args.start, stop)
    write(args.out, panel)
    print(
        f"{len(panel)} layouts, seeds {panel[0]} through {panel[-1]}. Evaluate both seats explicitly."
    )


if __name__ == "__main__":
    main()
