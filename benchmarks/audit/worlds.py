"""Check matched information sets before and after recorded decisions."""

import json

from optimizer.discovery import SimulatorClient, SimulatorError

from . import serve


def _position(client, env, row, step):
    client.reset_many([env], [row["seed"]], row["settings"])
    for action in row.get("actions", [])[:step]:
        out = client.step_many([env], [action])[0]
        if out["status"] or out["done"]:
            raise ValueError("invalid prefix before privacy probe")


def _legal(frame):
    return frame.action_types, frame.action_ids, frame.action_slots


def compare(client, left, right, draws, *, reveal=False):
    """Compare independently specified equivalent prefixes, including the legal menu.

    A declared reveal permits divergence *after* the move. The caller must establish
    equivalence before it. Randomized bots can legitimately differ across openings.
    """

    def reset():
        for env, (row, step) in enumerate((left, right)):
            _position(client, env, row, step)

    reset()
    frames = client.encode_frames([0, 1])
    failures = []
    result = {"failures": failures, "matched_draws": 0, "declined": 0, "reveals": 0}
    if frames[0].public_obs_hash != frames[1].public_obs_hash:
        if reveal:
            result["reveals"] = 1
        else:
            failures.append(
                {
                    "reason": "different legal actions"
                    if _legal(frames[0]) != _legal(frames[1])
                    else "different public frames"
                }
            )
        return result
    caps = client.schema()["capabilities"]
    if "reference_bot" in caps:
        a, b = client.reference_actions([0, 1])
        if a != b:
            failures.append({"reason": "different bot choices", "actions": [a, b]})
    keys = [client.observation_key(i) for i in (0, 1)]
    if keys[0] != keys[1]:
        failures.append({"reason": "different observation keys"})
    for draw in range(draws):
        if draw:
            reset()
        try:
            sampled = [client.sample_hidden(i, draw) for i in (0, 1)]
        except SimulatorError as exc:
            failures.append({"reason": str(exc), "draw": draw})
            continue
        if not all(sampled):
            result["declined"] += 1
            if sampled[0] != sampled[1]:
                failures.append(
                    {"reason": "different sampling availability", "draw": draw}
                )
            continue
        after = client.encode_frames([0, 1])
        if any(_legal(a) != _legal(b) for a, b in zip(frames, after)):
            reason = "sampling changed legal actions"
        elif any(a.public_obs_hash != b.public_obs_hash for a, b in zip(frames, after)):
            reason = "sampling changed a public view"
        elif any(client.observation_key(i) != keys[i] for i in (0, 1)):
            reason = "sampling changed the observation key"
        elif client.state_key(0) != client.state_key(1):
            reason = "same sampling seed produced different worlds"
        else:
            result["matched_draws"] += 1
            continue
        failures.append({"draw": draw, "reason": reason})
    return result


def probe(client, rows, draws, pairs=()):
    """Match on the acting seat's observations, never on keys under test."""
    if draws < 1:
        raise ValueError("need at least one sampling seed")
    missing = {"sample_hidden", "observation_key", "state_key"}.difference(
        client.schema()["capabilities"]
    )
    if missing:
        raise ValueError(f"missing planning capabilities: {sorted(missing)}")
    client.new(2)
    views = {}
    failures = []
    totals = {
        "matched_pairs": 0,
        "identical_states": 0,
        "matched_draws": 0,
        "declined": 0,
        "midgame_pairs": 0,
        "reveals": 0,
    }

    def test(left, right, reveal=False):
        result = compare(client, left, right, draws, reveal=reveal)
        for key in ("matched_draws", "declined", "reveals"):
            totals[key] += result[key]
        if not result["reveals"]:
            totals["matched_pairs"] += 1
            totals["midgame_pairs"] += int(bool(left[1] or right[1]))
        for failure in result["failures"]:
            failures.append(
                dict(
                    seeds=[left[0]["seed"], right[0]["seed"]],
                    prefixes=[r.get("actions", [])[:n] for r, n in (left, right)],
                    **failure,
                )
            )

    for row in rows:
        _position(client, 0, row, 0)
        actions = row.get("actions", [])
        for step in range(max(1, len(actions))):
            frame = client.encode_frames([0])[0]
            key = json.dumps(row["settings"], sort_keys=True), frame.public_obs_hash
            state = client.state_key(0)
            if key not in views:
                views[key] = (row, step, state)
            else:
                other, index, old = views[key]
                if old == state:
                    totals["identical_states"] += 1
                else:
                    test((other, index), (row, step))
                    _position(client, 0, row, step)
            if step + 1 < len(actions):
                out = client.step_many([0], [actions[step]])[0]
                if out["status"] or out["done"]:
                    raise ValueError("invalid trace during privacy probe")
    for pair in pairs:
        left, right = pair["left"], pair["right"]
        test(
            (left, len(left["actions"])),
            (right, len(right["actions"])),
            pair.get("reveal", False),
        )
    return dict(
        **totals,
        distinct_views=len(views),
        failures=failures,
        status="review"
        if failures
        else ("consistent" if totals["matched_draws"] else "inconclusive"),
    )


def worlds(data, config, binary, draws, pairs=(), *, overrides=()):
    with SimulatorClient(serve(binary, config, overrides)) as client:
        if client.schema()["game"] != data["game"]:
            raise ValueError("game mismatch")
        return probe(client, data["games_detail"], draws, pairs)
