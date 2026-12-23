"""Collect paired, counterbalanced human playtests of a frozen rule proposal."""

import argparse
import json
import random
from collections import defaultdict
from pathlib import Path
from statistics import fmean

from benchmarks.audit import _move_label, serve
from benchmarks.audit.branches import public_view
from optimizer.discovery import SimulatorClient, _canonical_schema_hash
from optimizer.runner import BINARY
from optimizer.scheduler import simulator_digest
from optimizer.store import digest, identity, read, write


def describe(schema, frame, layout):
    """Name only the public columns in the acting seat's frame."""
    view = public_view(frame, layout)
    for kind, entity, indices in zip(
        schema["entity_types"],
        view["entities"],
        layout["entity_public_indices"],
        strict=True,
    ):
        fields = [kind["fields"][i]["name"] for i in indices]
        for index, (identifier, values) in enumerate(
            zip(entity["ids"], entity["fields"], strict=True)
        ):
            detail = " ".join(f"{k}={v:g}" for k, v in zip(fields, values, strict=True))
            yield f"{entity['name']}[{index}] id={identifier} {detail}"
    fields = [
        schema["action_fields"][i]["name"] for i in layout["action_public_indices"]
    ]
    width = layout["max_slots"]
    for a, values in enumerate(view["legal"]["fields"]):
        label = _move_label(schema, frame, a, width).split(" ", 1)[1]
        detail = " ".join(f"{k}={v:g}" for k, v in zip(fields, values, strict=True))
        targets = [i for i in frame.action_slots[a * width : (a + 1) * width] if i >= 0]
        yield f"{a}  {label} {detail}" + (f" rows={targets}" if targets else "")


def game(client, schema, seed, settings, seat, limit, ask=input, show=print):
    client.reset_many([0], [seed], settings)
    rng = random.Random(seed)
    actions = []
    for _ in range(limit):
        frame = client.encode_frames([0])[0]
        if frame.to_play == seat:
            # Do not expose simulator descriptions, hidden state or a bot's preferred move.
            for line in describe(schema, frame, client.layout):
                show(line)
            choice = ask("Choose a move > ")
            while not choice.isdecimal() or int(choice) >= frame.n_actions:
                choice = ask("Choose a listed move > ")
            action = int(choice)
        elif "reference_bot" in schema["capabilities"]:
            action = client.reference_actions([0])[0]
        else:
            action = rng.randrange(frame.n_actions)
        actions.append(action)
        outcome = client.step_many([0], [action])[0]
        if outcome["status"]:
            raise ValueError("simulator failed during human play")
        if outcome["done"]:
            score = outcome["scores"][seat]
            show(f"Game over. Your score was {score:.2f}.")
            rating = ask("How much did you enjoy this game (1 to 5)? ")
            while rating not in ("1", "2", "3", "4", "5"):
                rating = ask("Enter 1 to 5 > ")
            return {
                "actions": actions,
                "score": score,
                "rating": int(rating),
                "comment": ask("What affected your experience? "),
            }
    raise ValueError("game exceeded the decision limit")


def paired(sessions):
    groups = defaultdict(list)
    for session in sessions:
        first, second = session["games"]
        if {first["arm"], second["arm"]} != {"control", "candidate"}:
            raise ValueError("incomplete comparison")
        a, b = sorted((first, second), key=lambda r: r["arm"])
        groups[session["participant"]].append(a["rating"] - b["rating"])
    means = [fmean(v) for v in groups.values()]
    return {
        "participants": len(means),
        "pairs": len(sessions),
        "preferred_change": sum(x > 0 for x in means),
        "preferred_original": sum(x < 0 for x in means),
        "tied": means.count(0),
        "mean_rating_change": fmean(means) if means else None,
    }


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("root", type=Path)
    p.add_argument("--participant", help="anonymous study code, omit for summary")
    p.add_argument(
        "--candidate", type=int, default=0, help="index in the frozen rule list"
    )
    a = p.parse_args()
    exp = read(a.root / "experiment.json")
    frozen = read(a.root / "rules/frozen.json")
    patches = frozen.get("patches", [frozen["patch"]])
    if not 0 <= a.candidate < len(patches):
        p.error("candidate was not frozen")
    key = identity([exp["id"], frozen, a.candidate])
    path = a.root / "human" / key
    sessions = [read(f) for f in sorted(path.glob("*.json"))]
    if a.participant:
        cfg = exp["request"]["config"]
        if (
            digest(cfg) != exp["request"]["config_sha256"]
            or simulator_digest(exp["config"]) != exp["simulator_sha256"]
        ):
            p.error("configuration or simulator changed")
        rules = read(a.root / "rules.json")
        candidates = [rules, *rules.get("other_candidates", [])]
        if a.candidate >= len(candidates):
            p.error("candidate never reached confirmation")
        candidate = candidates[a.candidate]
        if (
            candidate.get("candidate") != patches[a.candidate]
            or "unchanged" not in candidate
        ):
            p.error("candidate has no unchanged-player comparison")
        conditions = candidate["unchanged"]["before"]["openings"]
        index = len(sessions)
        participant = identity(a.participant)
        row = conditions[(index // 2) % len(conditions)]
        arms = [("control", {}), ("candidate", patches[a.candidate])]
        if index % 2:
            arms.reverse()
        session = {
            "participant": participant,
            "seed": row["seed"],
            "seat": row["seat"],
            "games": [],
        }
        with SimulatorClient(serve(BINARY, cfg, exp["request"]["set"])) as client:
            schema = client.schema()
            if _canonical_schema_hash(schema) != exp["schema"]["hash"]:
                p.error("schema changed")
            client.new(1)
            for arm, patch in arms:
                result = game(
                    client,
                    schema,
                    row["seed"],
                    row["settings"] | patch,
                    row["seat"],
                    exp["config"]["eval"]["max_steps"],
                )
                session["games"].append(dict(arm=arm, **result))
        write(path / f"{index:06}.json", session)
        sessions.append(session)
    print(json.dumps(paired(sessions), indent=2))


if __name__ == "__main__":
    main()
