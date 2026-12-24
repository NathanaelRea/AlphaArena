"""Ascension mix for the long STS2 run, chosen from the run's own win rates.

Most games go to the frontier: the highest ascension the policy already wins
regularly, and the two above it. Every other ascension keeps a small share, so
the harder rules stay in view and the easier ones are not forgotten.

    python3 curriculum.py RUN_DIR            # prints the ascension list as JSON
    python3 curriculum.py RUN_DIR --report   # also prints the win rates it used

The frontier only moves up; its position is kept in RUN_DIR/curriculum.json.
"""

import argparse
import json
from pathlib import Path

LEVELS = range(11)
WINDOW = 1000  # most recent updates the win rates are measured over
MIN_GAMES = 2000  # games an ascension needs in the window before it is judged
THRESHOLD = 0.20  # win rate at which the frontier moves onto an ascension
FOCUS = 3  # ascensions sharing the bulk of the games
SLOTS = 40  # length of the list; one slot is 2.5% of the games


def win_rates(run):
    games = {a: 0 for a in LEVELS}
    wins = {a: 0.0 for a in LEVELS}
    metrics = run / "metrics.jsonl"
    if metrics.exists():
        lines = metrics.read_text().splitlines()[-WINDOW:]
        for line in lines:
            for key, row in json.loads(line).get("by_settings", {}).items():
                # Keys look like "ascension=3" or "ascension=3,character=SILENT":
                # the mix is judged on each ascension's games across all characters.
                level = int(dict(part.split("=", 1) for part in key.split(","))["ascension"])
                games[level] += row["n"]
                wins[level] += row["n"] * row["win_rate"]
    return {a: (wins[a] / games[a] if games[a] else 0.0, games[a]) for a in LEVELS}


def frontier(rates, previous):
    """The highest ascension won at least THRESHOLD of the time; never below `previous`."""
    base = previous
    for level in LEVELS:
        rate, games = rates[level]
        if games >= MIN_GAMES and rate >= THRESHOLD:
            base = max(base, level)
    return base


def mix(base):
    focus = [a for a in range(base, base + FOCUS) if a in LEVELS]
    counts = {a: 1 for a in LEVELS}
    for i in range(SLOTS - len(LEVELS)):
        counts[focus[i % len(focus)]] += 1
    return [a for a in LEVELS for _ in range(counts[a])]


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("run", type=Path)
    parser.add_argument("--report", action="store_true")
    args = parser.parse_args()
    state_path = args.run / "curriculum.json"
    previous = json.loads(state_path.read_text())["frontier"] if state_path.exists() else 0
    rates = win_rates(args.run)
    base = frontier(rates, previous)
    if args.run.exists():
        state_path.write_text(json.dumps({"frontier": base}))
    levels = mix(base)
    if args.report:
        for a in LEVELS:
            rate, games = rates[a]
            share = levels.count(a) / len(levels)
            print(f"A{a}: win rate {100 * rate:.2f}% over {games} games, share {100 * share:.1f}%")
        print("frontier", base)
    print(json.dumps(levels, separators=(",", ":")))


if __name__ == "__main__":
    main()
