"""Run discovery inside the same process group and cost ledger as native jobs."""

import sys
from pathlib import Path

from .discovery import profile
from .runner import BINARY
from .store import read, write


def main(root):
    cfg = read(root / "config.json")
    cfg["_overrides"] = read(root / "request.json")["set"]
    result = profile(
        cfg, cfg["seeds"]["train_start"], steps=512, bench_seconds=0.05, alphaarena_bin=BINARY
    )
    result["schema_hash"] = read(root / "schema.json")["hash"]
    write(root / "profile.json", result)


if __name__ == "__main__":
    main(Path(sys.argv[1]))
