"""Recompute the native evaluation ledger and replay its actions via the pipe protocol."""

import math
from collections import Counter
from statistics import fmean

from benchmarks.lib import wilson_ci
from optimizer.discovery import SimulatorClient, _canonical_schema_hash

from .choices import Choices


def check(data, *, allow_cutoffs=False):
    rows = data["games_detail"]
    n = len(rows)
    cutoffs = [r["seed"] for r in rows if r["error"]]
    if (
        not n
        or n != data["games"]
        or data["errors"] != len(cutoffs)
        or (cutoffs and not allow_cutoffs)
    ):
        raise ValueError("empty, incomplete or errored evaluation")
    if len({row["seed"] for row in rows}) != n:
        raise ValueError("duplicate seed")
    if "max_steps" in data:
        limit = data["max_steps"]
        if (
            type(limit) is not int
            or limit <= 0
            or any(
                r["steps"] > limit or (r["error"] and r["steps"] != limit) for r in rows
            )
        ):
            raise ValueError("recorded steps disagree with the decision limit")
    for row in rows:
        seat = row["seat"]
        scores = row["scores"]
        if row["error"]:
            if (
                row["steps"] <= 0
                or row["error"] != f"cut off after {row['steps']} steps"
                or not 0 <= seat < row["players"]
                or scores != []
                or row["scalars"] != {}
                or row["score"] != 0
                or row["win"] is not False
                or row["result"] != -1
            ):
                raise ValueError(f"invalid cutoff at seed {row['seed']}")
            continue
        if (
            not 0 <= seat < row["players"] == len(scores)
            or not all(0 <= s <= 1 for s in scores)
            or row["score"] != scores[seat]
            or row["win"] is not (scores[seat] == 1)
            or row["result"] != int(row["win"])
        ):
            raise ValueError(f"invalid outcome at seed {row['seed']}")
    wins = sum(row["win"] for row in rows)
    score = fmean(r["score"] for r in rows)
    if (
        data["wins"] != wins
        or not math.isclose(data["win_rate"], wins / n, abs_tol=1e-10)
        or not math.isclose(data["score"], score, abs_tol=1e-10)
    ):
        raise ValueError("aggregate disagrees with per-seat results")
    review = wins * 100 >= n * 99
    if "near_perfect" in data and data["near_perfect"] is not review:
        raise ValueError("near-perfect flag disagrees with win count")
    seat_counts = {}
    seat_scores = Counter()
    if any(r["players"] > 1 for r in rows):
        for r in rows:
            key = f"seat {r['seat']} of {r['players']}"
            counts = seat_counts.setdefault(key, {"wins": 0, "games": 0})
            counts["games"] += 1
            counts["wins"] += r["win"]
            seat_scores[key] += r["score"]
    flagged = {
        k: v for k, v in seat_counts.items() if v["wins"] * 100 >= 99 * v["games"]
    }
    if "near_perfect_seats" in data and data["near_perfect_seats"] != flagged:
        raise ValueError("near-perfect seat counts disagree with game records")
    if "by_seat" in data:
        reported = data["by_seat"]
        if not isinstance(reported, dict) or reported.keys() != seat_counts.keys():
            raise ValueError("seat totals disagree with game records")
        for key, counts in seat_counts.items():
            entry = reported[key]
            games = counts["games"]
            if (
                not isinstance(entry, dict)
                or any(entry.get(k) != v for k, v in counts.items())
                or not math.isclose(
                    entry.get("win_rate", -1), counts["wins"] / games, abs_tol=1e-10
                )
                or not math.isclose(
                    entry.get("score", -1), seat_scores[key] / games, abs_tol=1e-10
                )
            ):
                raise ValueError("seat totals disagree with game records")
    return {
        "review_seats": flagged,
        "cutoffs": cutoffs,
        "games": n,
        "wins": wins,
        "score": score,
        "win_rate": wins / n,
        "wilson95": wilson_ci(wins, n),
        "seats": dict(Counter(r["seat"] for r in rows)),
        "opponents": dict(Counter(r["opponent"] or "solo" for r in rows)),
        "review": review,
    }


def _move_label(schema, frame, action, width):
    """Resolve slot targets before comparing moves across different legal lists."""
    kind = schema["action_types"][frame.action_types[action]]
    label = [str(frame.to_play), kind["name"], str(frame.action_ids[action])]
    entities = {e["name"]: i for i, e in enumerate(schema["entity_types"])}
    for j, slot in enumerate(kind.get("slots", [])):
        index = frame.action_slots[action * width + j]
        if index < 0:
            continue
        t = entities[slot["target"]]
        entity_id = frame.entity_ids[t][index]
        names = schema.get("name_lists", {}).get(
            schema["entity_types"][t].get("names"), []
        )
        target = names[entity_id] if 0 <= entity_id < len(names) else str(entity_id)
        label.append(f"{slot['name']}={target}")
    return " ".join(label)


def _repeated_tail(moves):
    """Longest periodic suffix, preferring the shortest period on ties."""
    best = 1
    period = 1
    for size in range(1, min(16, len(moves) // 2) + 1):
        count = size
        while (
            count < len(moves) and moves[-count - 1][0] == moves[-count - 1 + size][0]
        ):
            count += 1
        if count >= size * 2 and count > best:
            best, period = count, size
    return _describe_repeat(moves, len(moves) - best, best, period)


def _longest_repeat(moves, minimum):
    """Search all positions in linear time per candidate period."""
    longest = minimum - 1
    start = period = 0
    for size in range(1, min(16, len(moves) // 2) + 1):
        count = size
        for i in range(size, len(moves)):
            count = count + 1 if moves[i][0] == moves[i - size][0] else size
            if count >= size * 2 and count > longest:
                longest, start, period = count, i + 1 - count, size
    if period:
        return _describe_repeat(moves, start, longest, period)
    return None


def _describe_repeat(moves, start, count, period):
    return {
        "cycle": [m[0] for m in moves[start : start + period]],
        "first_decision": start + 1,
        "count": count,
        "distinct_views": len({m[1] for m in moves[start : start + count]}),
    }


def serve(binary,config,overrides=()):
    return [str(binary),"serve",str(config),"--stdio",
            *(v for item in overrides if item.startswith("simulator.") for v in ("--set",item))]


def replay(
    data,
    config,
    binary,
    batch=32,
    *,
    allow_cutoffs=False,
    public_actions=False,
    repetitions=None,
    on_step=None,
    overrides=(),
):
    """Optional observers see the pre-move frame and the simulator after each step."""
    result = check(data, allow_cutoffs=allow_cutoffs)
    if batch <= 0:
        raise ValueError("need a positive batch size")
    rows = data["games_detail"]
    choices = Choices(data) if public_actions else None
    checked = reference = 0
    observations = set()
    if repetitions is not None and repetitions < 2:
        raise ValueError("repetitions needs at least two decisions")
    repeats = {}
    tails = {}
    with SimulatorClient(serve(binary,config,overrides)) as client:
        schema = client.schema()
        if schema["game"] != data["game"]:
            raise ValueError("game mismatch")
        if _canonical_schema_hash(schema) != data["schema_hash"]:
            raise ValueError("schema mismatch")
        client.new(batch)
        names = client.layout["scalar_names"]
        for start in range(0, len(rows), batch):
            chunk = rows[start : start + batch]
            moves = [[] for _ in chunk]
            active = list(range(len(chunk)))
            for i, row in enumerate(chunk):
                if not row.get("actions") or len(row["actions"]) != row["steps"]:
                    raise ValueError("need a complete --record-actions trace")
                client.reset_many([i], [row["seed"]], row["settings"])
            turn = 0
            while active:
                frames = client.encode_frames(active)
                actions = []
                bots = []
                for i, frame in zip(active, frames, strict=True):
                    row = chunk[i]
                    action = row["actions"][turn]
                    if type(action) is not int or not 0 <= action < frame.n_actions:
                        raise ValueError(
                            f"illegal action at seed {row['seed']} step {turn}"
                        )
                    if not 0 <= frame.to_play < row["players"]:
                        raise ValueError("acting seat outside roster")
                    if not turn:
                        observations.add(frame.public_obs_hash)
                    if row["error"] or repetitions is not None:
                        label = _move_label(
                            schema, frame, action, client.layout["max_slots"]
                        )
                        moves[i].append((label, frame.public_obs_hash))
                    who = (
                        data["player"]
                        if frame.to_play == row["seat"]
                        else row["opponent"]
                    )
                    if choices and frame.to_play == row["seat"]:
                        choices.observe(frame, action, row["seed"], turn + 1)
                    if who == "reference":
                        bots.append(i)
                    actions.append(action)
                if bots:
                    for i, action in zip(
                        bots, client.reference_actions(bots), strict=True
                    ):
                        if chunk[i]["actions"][turn] != action:
                            raise ValueError(
                                f"reference move differs at seed {chunk[i]['seed']} step {turn}"
                            )
                    reference += len(bots)
                outcomes = client.step_many(active, actions)
                checked += len(actions)
                turn += 1
                remaining = []
                for i, frame, out in zip(active, frames, outcomes, strict=True):
                    row = chunk[i]
                    last = row["steps"] == turn
                    if out["status"] < 0 or out["done"] != (last and not row["error"]):
                        raise ValueError(
                            f"termination mismatch at seed {row['seed']} step {turn}"
                        )
                    if on_step is not None:
                        on_step(client, i, row, turn, frame, out)
                    if not last:
                        remaining.append(i)
                        continue
                    if repetitions is not None:
                        match = _longest_repeat(moves[i], repetitions)
                        if match:
                            if "describe" in schema.get("capabilities", []):
                                match["final_description"] = client.describe(i)
                            repeats[row["seed"]] = match
                    if row["error"]:
                        tails[row["seed"]] = _repeated_tail(moves[i])
                        continue
                    scalars = dict(zip(names, out["scalars"][row["seat"]], strict=True))
                    if (
                        row["scores"] != out["scores"][: row["players"]]
                        or scalars != row["scalars"]
                    ):
                        raise ValueError(
                            f"replayed outcome differs at seed {row['seed']}"
                        )
                active = remaining
    if repetitions is not None:
        result["repetitions"] = repeats
    if choices:
        result["public_actions"] = choices.result()
    return dict(
        result,
        cutoff_tails=tails,
        actions=checked,
        reference_actions=reference,
        initial_views=len(observations),
    )
