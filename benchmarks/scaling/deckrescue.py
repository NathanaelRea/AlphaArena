"""Replay Deckbuilder losses and hand timed-out fights to the reference player."""

import argparse
import json
import re
from pathlib import Path

from benchmarks.audit import replay
from optimizer.discovery import SimulatorClient, SimulatorError
from optimizer.runner import BINARY

CONFIG = "configs/deckbuilder.toml"
TURNS = 39


class Fights:
    """Track the final fight separately from the first observable takeover trigger."""

    def __init__(self, trigger):
        self.trigger = trigger
        self.first = {}
        self.starts = {}
        self.timeouts = {}

    def observe(self, client, i, row, decision, frame, out):
        entity, field = client.layout["entity_field_index"]["player.turn"]
        turn = int(frame.entity_fields[entity][field])
        seed = row["seed"]
        starts = self.starts.setdefault(seed, {})
        if not turn or (turn == 1 and len(starts) > 1):
            starts.clear()
        if turn:
            starts.setdefault(turn, decision - 1)
        if turn == self.trigger:
            self.first.setdefault(seed, decision - 1)
        if out["done"] and not row["win"]:
            match = re.search(r"Game over: LOST\. HP (\d+)/", client.describe(i))
            if not match:
                raise ValueError(f"unexpected loss at seed {seed}")
            if int(match[1]):
                if list(starts) != list(range(1, TURNS + 1)):
                    raise ValueError("expected 39 playable turns in the last fight")
                self.timeouts[seed] = int(match[1])


def branches(client, row, starts, limit):
    """Each copy keeps its recorded prefix and gets the original decision budget."""
    active = list(range(len(starts)))
    client.reset_many(active, [row["seed"]] * len(active), row["settings"])
    fights = client.layout["scalar_names"].index("fights_won")
    results = [{"decision": start + 1, "result": "cutoff"} for start in starts]
    for step in range(limit):
        takeover = [i for i in active if step >= starts[i]]
        choices = (
            dict(zip(takeover, client.reference_actions(takeover), strict=True))
            if takeover
            else {}
        )
        actions = [choices[i] if i in choices else row["actions"][step] for i in active]
        remaining = []
        for i, out in zip(active, client.step_many(active, actions), strict=True):
            if out["status"] < 0:
                raise ValueError("reference branch failed")
            if not out["done"]:
                remaining.append(i)
                continue
            cleared = (
                not row["error"]
                and out["scalars"][0][fights] > row["scalars"]["fights_won"]
            )
            results[i]["result"] = (
                "won" if out["scores"][0] == 1 else "cleared" if cleared else "lost"
            )
        active = remaining
        if not active:
            break
    return results


def study(data, legacy_limit=None, trigger=10):
    if "max_steps" not in data:
        if legacy_limit is None:
            raise ValueError(
                "older traces need --legacy-limit with the original decision budget"
            )
        data = dict(data, max_steps=legacy_limit)
    if not 1 <= trigger <= TURNS:
        raise ValueError("trigger must be a playable turn")
    if (
        data["game"] != "deckbuilder"
        or data["seed_split"] != "validation"
        or data["config"] != CONFIG
    ):
        raise ValueError("expected a stock Deckbuilder validation panel")
    rows = data["games_detail"]
    fights = Fights(trigger)
    stats = replay(data, CONFIG, BINARY, allow_cutoffs=True, on_step=fights.observe)
    limit = data["max_steps"]
    details = []
    changes = []
    with SimulatorClient([str(BINARY), "serve", CONFIG, "--stdio"]) as client:
        client.schema()
        client.new(TURNS)
        for row in rows:
            seed = row["seed"]
            if seed in fights.timeouts:
                starts = list(fights.starts[seed].values())
                details.append(
                    {
                        "seed": seed,
                        "hp": fights.timeouts[seed],
                        "branches": branches(client, row, starts, limit),
                    }
                )
            if seed in fights.first:
                branch = branches(client, row, [fights.first[seed]], limit)[0]
                changes.append(
                    {
                        "seed": seed,
                        "original_win": row["win"],
                        "decision": branch["decision"],
                        "won": branch["result"] == "won",
                        "cutoff": branch["result"] == "cutoff",
                    }
                )
    return {
        "games": stats["games"],
        "max_steps": data["max_steps"],
        "wins": stats["wins"],
        "cutoffs": data["errors"],
        "timeouts": details,
        "trigger": trigger,
        "takeovers": changes,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("evaluation", type=Path)
    parser.add_argument(
        "--legacy-limit",
        type=int,
        help="original max_steps for traces missing that field",
    )
    parser.add_argument(
        "--trigger",
        type=int,
        default=10,
        help="switch at the first fight to reach this turn",
    )
    args = parser.parse_args()
    try:
        result = study(
            json.loads(args.evaluation.read_text()), args.legacy_limit, args.trigger
        )
    except (OSError, KeyError, ValueError, SimulatorError) as error:
        parser.error(str(error))
    print(json.dumps(result, indent=2))


if __name__ == "__main__":
    main()
