"""Challenge every flagged standard Skirmish mirror with different optimal defenses."""

import argparse
import json
import tomllib
from pathlib import Path
from statistics import fmean

from benchmarks.audit import check
from optimizer.runner import BINARY
from optimizer.store import digest, read, write

from .budget import freeze
from .defense import DEFENSES, challenge
from .layouts import LAYOUTS


def flagged(roots, additional=None):
    if additional and len(roots) != 1:
        raise ValueError("specify one search matching the round robin")
    extra = set()
    if additional:
        if read(additional / "plan.json")["training"] != read(roots[0] / "plan.json"):
            raise ValueError("unmatched round robin")
        for a, b in read(additional / "comparison.json")["review_lineups"]:
            raw = read(additional / f"{a}-{b}.json")
            if (
                not check(raw)["review"]
                or raw["settings"]["scoring"] != "standard"
                or raw["settings"]["opening"] != "standard"
            ):
                raise ValueError("invalid flagged lineup")
            extra.add((a, raw["checkpoint"]))

    for root in roots:
        plan = read(root / "plan.json")
        cfg = tomllib.loads(Path(plan["config"]).read_text())
        if (
            plan["game"] != "skirmish"
            or plan["rule"] != "scoring"
            or cfg["settings"]["eval"]["opening"] != "standard"
        ):
            raise ValueError("expected a standard opening scoring search")
        arm = plan["rules"].index("standard")
        for seed in plan["seeds"]:
            folder = root / str(seed) / str(arm)
            receipt = read(folder / "result.json")
            raw = read(folder / f"evaluation-{arm}.json")
            audit = check(raw)
            player = receipt["checkpoint"]
            if (
                receipt["seed"] != seed
                or receipt["rule"] != "standard"
                or receipt["review"] != audit["review"]
                or receipt["sha256"] != digest(player)
                or raw["checkpoint"] != player
                or raw["opponent"]["checkpoint"] != player
                or any(
                    r["seat"] != 0
                    or r["settings"]["opening"] != "standard"
                    or r["settings"]["scoring"] != "standard"
                    for r in raw["games_detail"]
                )
            ):
                raise ValueError("unexpected original evaluation")
            # A second pass can test only players not caught by the original screen.
            if (not additional and audit["review"]) or (
                additional and not audit["review"] and (seed, player) in extra
            ):
                yield {
                    "seed": seed,
                    "checkpoint": player,
                    "sha256": receipt["sha256"],
                    "mirror_wins": audit["wins"],
                    "mirror_games": audit["games"],
                }


def run(args):
    out = args.out
    panel = read(args.layouts)
    cfg = tomllib.loads(args.config.read_text())
    if len(panel) != LAYOUTS or any(
        s + 1 >= min(cfg["seeds"]["test_start"], cfg["seeds"]["train_start"])
        for s in panel
    ):
        raise ValueError("need all validation layouts")
    players = list(flagged(args.search, args.additional))
    if len({p["seed"] for p in players}) != len(players):
        raise ValueError("need unique flagged training seeds")
    freeze(
        out / "plan.json",
        {
            "players": players,
            "solver": digest(args.solver),
            "binary": digest(BINARY),
            "config": digest(args.config),
            "layouts": digest(args.layouts),
            "library": digest(cfg["simulator"]["library"]),
        },
    )
    results = []
    for p in players:
        scores = {}
        for name in DEFENSES:
            bot = out / f"{name}.toml"
            text = args.config.read_text().replace(
                'bot = "tactical"', f'bot = "{name}"'
            )
            if tomllib.loads(text)["settings"]["eval"] != {
                "bot": name,
                "opening": "standard",
                "scoring": "standard",
            }:
                raise ValueError("expected standard tactical evaluation")
            bot.write_text(text)
            target = out / str(p["seed"]) / name
            scores[name] = challenge(
                bot, Path(p["checkpoint"]), target, args.solver, args.layouts
            )
        worst = list(map(min, zip(*scores.values(), strict=True)))
        row = p | {
            "by_defense": {k: fmean(v) for k, v in scores.items()},
            "worst": fmean(worst),
            "wins_all": worst.count(1),
            "zero_against_one": worst.count(0),
        }
        results.append(row)
        print(json.dumps(row), flush=True)
    write(out / "results.json", results)


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("config", type=Path)
    p.add_argument("layouts", type=Path)
    p.add_argument("search", type=Path, nargs="+")
    p.add_argument("--out", type=Path, required=True)
    p.add_argument(
        "--additional",
        type=Path,
        help="only newly flagged players from this round robin",
    )
    p.add_argument(
        "--solver", type=Path, default=Path("target/release/examples/regret")
    )
    run(p.parse_args())


if __name__ == "__main__":
    main()
