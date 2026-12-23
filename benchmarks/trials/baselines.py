"""Held-out, seat-rotated controls for every experimental adapter."""

import argparse
from pathlib import Path
from statistics import fmean

from optimizer.store import write
from optimizer.validation import paired

from .native import Study

GAMES = (
    "auction",
    "dungeon",
    "dice",
    "council",
    "workers",
    "expedition",
    "territory",
    "draft",
    "supply",
    "arena",
)


def compare(study, levels):
    results = {}
    for level in levels:
        arms = {}
        for player in ("random", "reference"):
            matrix = []
            for seat in range(study.players):
                data = study.eval(
                    f"level-{level}-{player}-{seat}",
                    player,
                    "confirmation",
                    settings={"settings.eval.difficulty": level},
                    opponent="random" if study.players > 1 else None,
                    seat=seat,
                )
                matrix.append(study.boards(data))
            arms[player] = {
                "mean": fmean(map(fmean, matrix)),
                "seats": list(map(fmean, matrix)),
                "boards": [fmean(x) for x in zip(*matrix, strict=True)],
            }
        arms["paired"] = paired(
            [arms["random"]["boards"]],
            [arms["reference"]["boards"]],
            0,
            looks=len(levels) * len(GAMES),
        )
        results[level] = arms
    study.report["controls"] = results
    study.save()
    return results


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--out", type=Path, required=True)
    p.add_argument("--games", type=int, default=256)
    p.add_argument("--budget", type=int, default=120, help="per adapter, seconds")
    p.add_argument("--levels", nargs="+", type=int, choices=(1, 2, 3), default=[1, 3])
    a = p.parse_args()
    if a.games < 2 or a.budget <= 0:
        p.error("need at least two games and a positive budget")
    a.out.mkdir(parents=True)
    report = {}
    for name in GAMES:
        sub = argparse.Namespace(**vars(a))
        sub.out = a.out / name
        sub.config = Path("configs") / (name + ".toml")
        sub.set = []
        try:
            study = Study(sub)
            report[name] = compare(study, a.levels)
        except (OSError, RuntimeError, ValueError) as error:
            report[name] = {"failure": str(error)}
        write(a.out / "report.json", report)
    print(a.out / "report.json")
    if any("failure" in row for row in report.values()):
        raise SystemExit(1)


if __name__ == "__main__":
    main()
