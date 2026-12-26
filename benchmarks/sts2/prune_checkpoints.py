#!/usr/bin/env python3
"""Delete old numbered checkpoints of a run, keeping milestones and the most recent ones.

    python3 benchmarks/sts2/prune_checkpoints.py CHECKPOINT_DIR [--every 500] [--last 20] [--dry-run]

Keeps every vNNNNNN.aa whose version is a multiple of --every, the --last highest
versions, and every file that is not a numbered checkpoint (latest.aa among them).
"""

import argparse
import re
from pathlib import Path


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("directory", type=Path)
    ap.add_argument("--every", type=int, default=500)
    ap.add_argument("--last", type=int, default=20)
    ap.add_argument("--dry-run", action="store_true")
    args = ap.parse_args()
    numbered = []
    for path in args.directory.iterdir():
        m = re.fullmatch(r"v(\d+)\.aa", path.name)
        if m and path.is_file():
            numbered.append((int(m.group(1)), path))
    numbered.sort()
    recent = {v for v, _ in numbered[-args.last:]} if args.last else set()
    drop = [p for v, p in numbered if v % args.every and v not in recent]
    freed = sum(p.stat().st_size for p in drop)
    if not args.dry_run:
        for p in drop:
            p.unlink()
    verb = "would delete" if args.dry_run else "deleted"
    print(f"{verb} {len(drop)} of {len(numbered)} checkpoints, {freed / 2**30:.1f} GiB")


if __name__ == "__main__":
    main()
