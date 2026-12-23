"""Native population, curriculum and architecture experiments."""

import argparse
from pathlib import Path

from .native import Study, curriculum, hardware, population, size


def main():
    p = argparse.ArgumentParser(description=__doc__)
    modes = {
        "population": population,
        "curriculum": curriculum,
        "size": size,
        "hardware": hardware,
    }
    p.add_argument("mode", choices=modes)
    p.add_argument("config", type=Path)
    p.add_argument("--out", required=True, type=Path)
    for name, default in (
        ("budget", 3600),
        ("replicas", 3),
        ("games", 32),
        ("updates", 12),
        ("rounds", 2),
        ("seed", 123),
        ("steps", 8192),
    ):
        p.add_argument("--" + name, type=int, default=default)
    p.add_argument("--seconds", type=float, default=10)
    p.add_argument("--quality", type=float, default=0.5)
    p.add_argument("--latency", type=float, default=20)
    p.add_argument("--opponent", action="append", default=[])
    p.add_argument("--set", action="append", default=[])
    p.add_argument("--historical", action="store_true")
    a = p.parse_args()
    if (
        min(a.replicas, a.games) < 2
        or min(a.budget, a.updates, a.rounds, a.seed, a.steps, a.seconds, a.latency)
        <= 0
        or not 0 <= a.quality <= 1
    ):
        p.error("need positive costs and at least two games and replicas")
    if any(k.startswith("seeds.") for k in a.set):
        p.error("seed boundaries come from the configuration")
    s = Study(a)
    try:
        modes[a.mode](s)
    finally:
        s.save()
    print(s.root / "report.json")


if __name__ == "__main__":
    main()
