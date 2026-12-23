"""Evaluate a Skirmish checkpoint against a bot and account for each lost minimax point."""

import argparse
import json
from pathlib import Path
from statistics import fmean

from benchmarks.audit import replay
from benchmarks.league_history.native import Native
from optimizer.store import digest, read, write

from .correct import solve


def analyze(games, analyses):
    rows = []
    for game, trace in zip(games, analyses, strict=True):
        seat = game["seat"]
        own = other = 0.0
        mistakes = []
        start = None
        for i, step in enumerate(trace["steps"]):
            before, after = step["before"], step["after"]
            if not 0 <= after <= before <= 1:
                raise ValueError("invalid minimax score")
            ours = step["seat"] == seat
            if start is None:
                start = before if ours else 1 - before
            if after < before:
                if ours:
                    own += before - after
                    mistakes.append({"step": i + 1, **step})
                else:
                    other += before - after
        if start is None or start - own + other != game["score"]:
            raise ValueError("minimax accounting mismatch")
        rows.append(
            {
                "seed": game["seed"],
                "seat": seat,
                "initial": start,
                "score": game["score"],
                "lost": own,
                "gained": other,
                "mistakes": mistakes,
            }
        )
    return rows


def summary(rows):
    return {
        key: fmean(r[key] for r in rows)
        for key in ("initial", "score", "lost", "gained")
    } | {
        "games": len(rows),
        "mistake_games": sum(bool(r["mistakes"]) for r in rows),
        "opening_mistakes": sum(
            bool(r["mistakes"]) and r["mistakes"][0]["step"] == 1 for r in rows
        ),
    }


def evaluate(config, player, out, solver, start, games, holdout=None):
    if games < 2 or start < 0 or start % 2 or games % 2:
        raise ValueError("use complete two-seat pairs")
    out.mkdir(parents=True, exist_ok=False)
    seeds = list(range(start, start + games))
    extra = ["--set", f"seeds.eval_start={start}", "--set", f"seeds.eval_count={games}"]
    if holdout:
        held = read(holdout)
        if not held or any(s < 0 or s % 2 for s in held) or len(set(held)) != len(held):
            raise ValueError("need distinct even layout seeds")
        seeds = [s + i for s in held for i in (0, 1)]
        games = len(seeds)
        write(out / "seeds.json", seeds)
        extra = ["--set", f"seeds.eval_file={(out / 'seeds.json').resolve()}"]
    native = Native()
    path = out / "recorded.json"
    native.run(
        [
            "eval",
            str(config),
            "--seeds",
            str(games),
            *extra,
            "--player",
            str(player),
            "--opponent",
            "reference",
            "--record-actions",
            "--json",
            str(path),
        ]
    )
    panel = read(path)
    if (
        panel["game"] != "skirmish"
        or panel["seed_split"] != "validation"
        or not panel["greedy"]
    ):
        raise ValueError("need greedy Skirmish validation games")
    audit = replay(panel, config, native.binary)
    records = panel["games_detail"]
    if [(r["seed"], r["seat"]) for r in records] != [(s, s % 2) for s in seeds]:
        raise ValueError("unexpected seat assignment")
    if holdout and audit["initial_views"] != len(held):
        raise ValueError("layout count mismatch")
    traces = solve(solver, records)
    rows = analyze(records, traces)
    result = {
        "audit": audit,
        "solver": digest(solver),
        "player": digest(player),
        "overall": summary(rows),
        "by_seat": [summary([r for r in rows if r["seat"] == i]) for i in (0, 1)],
    }
    write(out / "mistakes.json", rows)
    write(out / "report.json", result)
    print(json.dumps(result["overall"]))


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("config", type=Path)
    p.add_argument("player", type=Path)
    p.add_argument("--out", required=True, type=Path)
    p.add_argument(
        "--solver", type=Path, default=Path("target/release/examples/regret")
    )
    choice = p.add_mutually_exclusive_group(required=True)
    choice.add_argument("--start", type=int)
    choice.add_argument("--holdout", type=Path)
    p.add_argument("--games", type=int, default=512)
    a = p.parse_args()
    evaluate(a.config, a.player, a.out, a.solver, a.start or 0, a.games, a.holdout)


if __name__ == "__main__":
    main()
