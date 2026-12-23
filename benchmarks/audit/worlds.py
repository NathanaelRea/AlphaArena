"""Look for hidden information in search using naturally matched initial views."""

import json

from optimizer.discovery import SimulatorClient


def probe(client, rows, draws):
    """Do not use observation keys to choose pairs. Those keys are under test."""
    if draws < 1:
        raise ValueError("need at least one sampling seed")
    required = {"sample_hidden", "observation_key", "state_key"}
    missing = required.difference(client.schema()["capabilities"])
    if missing:
        raise ValueError(f"missing planning capabilities: {sorted(missing)}")
    client.new(2)
    views = {}
    failures = []
    pairs = matched_draws = identical = declined = 0
    for row in rows:
        seed, settings = row["seed"], row["settings"]
        client.reset_many([0], [seed], settings)
        view = client.encode_frames([0])[0].public_obs_hash
        key = json.dumps(settings, sort_keys=True), view
        state = client.state_key(0)
        if key not in views:
            views[key] = (seed, state)
            continue
        prior, old_state = views[key]
        if old_state == state:
            identical += 1
            continue
        pairs += 1
        client.reset_many([1], [prior], settings)
        observed = [client.observation_key(i) for i in (0, 1)]
        if observed[0] != observed[1]:
            failures.append(
                {"seeds": [prior, seed], "reason": "different observation keys"}
            )
        for draw in range(draws):
            if draw:
                client.reset_many([0, 1], [seed, prior], settings)
            sampled = [client.sample_hidden(i, draw) for i in (0, 1)]
            if not all(sampled):
                declined += 1
                if sampled[0] != sampled[1]:
                    failures.append(
                        {
                            "seeds": [prior, seed],
                            "draw": draw,
                            "reason": "different sampling availability",
                        }
                    )
                continue
            if any(
                frame.public_obs_hash != view for frame in client.encode_frames([0, 1])
            ):
                reason = "sampling changed a public view"
            elif any(client.observation_key(i) != observed[i] for i in (0, 1)):
                reason = "sampling changed the observation key"
            elif client.state_key(0) != client.state_key(1):
                reason = "same sampling seed produced different worlds"
            else:
                matched_draws += 1
                continue
            failures.append({"seeds": [prior, seed], "draw": draw, "reason": reason})
    return {
        "distinct_views": len(views),
        "matched_pairs": pairs,
        "identical_states": identical,
        "matched_draws": matched_draws,
        "declined": declined,
        "status": "review"
        if failures
        else ("consistent" if matched_draws else "inconclusive"),
        "failures": failures,
    }


def worlds(data, config, binary, draws):
    with SimulatorClient([str(binary), "serve", str(config), "--stdio"]) as client:
        if client.schema()["game"] != data["game"]:
            raise ValueError("game mismatch")
        return probe(client, data["games_detail"], draws)
