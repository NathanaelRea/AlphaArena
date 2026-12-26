"""Ascension mix for the long STS2 run, chosen from the run's own win rates.

The frontier is the highest ascension the policy already wins regularly. Games
are spread over it and every harder ascension, most just above the frontier and
fewer further up, so the mix shifts by a few points when the frontier moves.
Easier ascensions keep a small share so they are not forgotten.

    python3 curriculum.py RUN_DIR            # prints the ascension list as JSON
    python3 curriculum.py RUN_DIR --report   # also prints the win rates it used

The frontier only moves up. RUN_DIR/curriculum.json keeps its position and, under
"shifts", the update and game count at which each move happened.
"""

import argparse
import json
from pathlib import Path

LEVELS = range(11)
WINDOW = 500  # most recent updates the win rates are measured over
MIN_GAMES = 2000  # games an ascension needs in the window before it is judged
THRESHOLD = 0.20  # win rate at which the frontier moves onto an ascension
SLOTS = 100  # length of the list; one slot is 1% of the games
BELOW = (5, 4)  # slots for the ascension just under the frontier, and for each one further down
# Relative weight of the frontier and each ascension above it; the last value repeats.
ABOVE = (12, 16, 16, 12, 10, 8, 7, 5)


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
    counts = {a: BELOW[0] if a == base - 1 else BELOW[1] for a in LEVELS if a < base}
    weights = {a: ABOVE[min(a - base, len(ABOVE) - 1)] for a in LEVELS if a >= base}
    left = SLOTS - sum(counts.values())
    exact = {a: left * w / sum(weights.values()) for a, w in weights.items()}
    counts.update({a: int(x) for a, x in exact.items()})
    # Hand out what rounding down left over, largest remainder first.
    for a in sorted(exact, key=lambda a: counts[a] - exact[a])[: SLOTS - sum(counts.values())]:
        counts[a] += 1
    return [a for a in LEVELS for _ in range(counts[a])]


def position(run):
    """The update and game count the run has reached, for dating a frontier move."""
    try:
        with open(run / "metrics.jsonl", "rb") as f:
            f.seek(max(0, f.seek(0, 2) - 65536))
            row = json.loads(f.read().splitlines()[-1])
        return {"version": row["version"], "games": row["games_total"], "time": row["time"]}
    except (OSError, ValueError, KeyError, IndexError):
        return {}


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("run", type=Path)
    parser.add_argument("--report", action="store_true")
    args = parser.parse_args()
    state_path = args.run / "curriculum.json"
    state = json.loads(state_path.read_text()) if state_path.exists() else {"frontier": 0}
    rates = win_rates(args.run)
    base = frontier(rates, state["frontier"])
    if base != state["frontier"]:
        state.setdefault("shifts", []).append({"frontier": base, **position(args.run)})
    state["frontier"] = base
    if args.run.exists():
        state_path.write_text(json.dumps(state))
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
