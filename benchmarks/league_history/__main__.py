"""Entry point: `python3 -m benchmarks.league_history` or `python3 benchmarks/league_history`."""

import sys
from pathlib import Path

if not __package__:  # run as a directory or a file: make the package importable
    sys.path.insert(0, str(Path(__file__).resolve().parents[2]))

from benchmarks.league_history.cli import main

if __name__ == "__main__":
    raise SystemExit(main())
