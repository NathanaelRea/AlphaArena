"""Counterfactuals from real evaluation ledgers, with live policy continuations."""

import argparse
import itertools
import time
from collections import Counter, defaultdict
from pathlib import Path
from statistics import fmean

from optimizer.budget import Budget
from optimizer.runner import BINARY
from optimizer.store import digest, read, write

from . import _move_label, check, replay, serve


def simulator_options(argv):
    return [
        item
        for key, item in itertools.pairwise(argv)
        if key == "--set" and item.startswith("simulator.")
    ]


def simulator_identity(config, overrides):
    import tomllib

    from optimizer.discovery import load_config
    from optimizer.scheduler import simulator_digest

    cfg = load_config(config)
    for setting in overrides:
        key, _, value = setting.partition("=")
        try:
            decoded = tomllib.loads("value=" + value)["value"]
        except tomllib.TOMLDecodeError:
            decoded = value
        cfg.setdefault("simulator", {})[key.removeprefix("simulator.")] = decoded
    cfg.setdefault("simulator", {}).setdefault("kind", "mojo")
    return {
        "config": digest(config),
        "simulator": simulator_digest(cfg),
        "overrides": overrides,
    }


def public_view(frame, layout):
    """Strip privileged columns before serializing a decision."""

    def columns(values, width, indices, count):
        return [[values[i * width + j] for j in indices] for i in range(count)]

    return {
        "hash": frame.public_obs_hash,
        "actor": frame.to_play,
        "entities": [
            {
                "name": name,
                "ids": ids,
                "fields": columns(fields, width, indices, len(ids)),
            }
            for name, ids, fields, width, indices in zip(
                layout["entity_names"],
                frame.entity_ids,
                frame.entity_fields,
                layout["entity_field_counts"],
                layout["entity_public_indices"],
                strict=True,
            )
        ],
        "legal": {
            "types": frame.action_types,
            "ids": frame.action_ids,
            "slots": frame.action_slots,
            "fields": columns(
                frame.action_fields,
                layout["n_action_fields"],
                layout["action_public_indices"],
                frame.n_actions,
            ),
        },
    }


def review(data, config, *, step=None, alternative=None, limit=8, overrides=()):
    """Select the first eligible decision on each opening without conditioning on score."""
    decisions = {}
    by_seat = defaultdict(Counter)
    offers = Counter()
    chosen = Counter()
    traces = {
        r["seed"]: {
            k: r[k] for k in ("seed", "settings", "seat", "score", "steps", "error")
        }
        | {"opening": None}
        for r in data["games_detail"]
    }
    seen = defaultdict(dict)
    cycles = {}
    candidates = defaultdict(list)
    priorities = {r["seed"]: i for i, r in enumerate(data["games_detail"])}

    def observe(client, env, row, decision, frame, out):
        seed = row["seed"]
        if "state_key" in client.schema()["capabilities"] and not out["done"]:
            # on_step sees the actual simulator *after* this action. Never use
            # private keys as a feature or to pick a policy intervention.
            state = client.state_key(env)
            if state in seen[seed]:
                first = seen[seed][state]
                candidate = {
                    "seed": seed,
                    "settings": row["settings"],
                    "prefix": row["actions"][:first],
                    "cycle": row["actions"][first:decision],
                }
                if seed not in cycles or len(candidate["cycle"]) < len(
                    cycles[seed]["cycle"]
                ):
                    cycles[seed] = candidate
            seen[seed][state] = decision
        if frame.to_play != row["seat"]:
            return
        index = decision - 1
        action = row["actions"][index]
        schema = client.schema()
        moves = [
            _move_label(schema, frame, i, client.layout["max_slots"]).split(" ", 1)[1]
            for i in range(frame.n_actions)
        ]
        if row["error"] and frame.n_actions > 1:
            candidates[seed].append(index)
        by_seat[row["seat"]][moves[action]] += 1
        if len(set(moves)) > 1:
            offers.update(set(moves))
            chosen[moves[action]] += 1
        if traces[seed]["opening"] is None:
            traces[seed] = {
                "seed": seed,
                "settings": row["settings"],
                "seat": row["seat"],
                "opening": moves[action],
                "score": row["score"],
                "steps": row["steps"],
                "error": row["error"],
            }
        if (
            seed in decisions
            or priorities[seed] >= limit
            or (step is not None and step != index)
            or frame.n_actions < 2
        ):
            return
        other = (action + 1) % frame.n_actions if alternative is None else alternative
        if other == action or not 0 <= other < frame.n_actions:
            raise ValueError(
                f"need a different legal action at seed {seed}, step {index}"
            )
        decisions[seed] = {
            "seed": seed,
            "settings": row["settings"],
            "seat": row["seat"],
            "opponent": row["opponent"],
            "players": row["players"],
            "prefix": row["actions"][:index],
            "step": index,
            "action": action,
            "alternative": other,
            "labels": moves,
            "information": public_view(frame, client.layout),
        }

    result = replay(
        data,
        config,
        BINARY,
        allow_cutoffs=True,
        repetitions=6,
        on_step=observe,
        overrides=overrides,
    )
    # A separate, explicitly retrospective panel starts at the earliest
    # non-forced hero choice inside each repeated cutoff suffix.
    diagnostics = {}
    for row in data["games_detail"]:
        seed = row["seed"]
        tail = result["cutoff_tails"].get(seed)
        if (
            not tail
            or tail["count"] < 2 * len(tail["cycle"])
            or len(diagnostics) >= limit
        ):
            continue
        pos = next(
            (n for n in candidates[seed] if n >= tail["first_decision"] - 1), None
        )
        if pos is not None:
            diagnostics[seed] = pos
    table = [
        {"move": m, "offers": n, "chosen": chosen[m], "rate": chosen[m] / n}
        for m, n in offers.most_common()
    ]
    return {
        "audit": result,
        "decisions": decisions,
        "cycles": list(cycles.values()),
        "diagnostic_steps": diagnostics,
        "openings": list(traces.values()),
        "choices": table,
        "by_seat": dict(by_seat),
    }


def diagnostic_branches(root, budget, argv, data, steps):
    """Minimize the replay prefix without using a loss-selected panel for a treatment effect."""
    from optimizer.discovery import SimulatorClient

    decisions = {}
    with SimulatorClient(serve(BINARY, argv[2], simulator_options(argv))) as client:
        schema = client.schema()
        client.new(1)
        for row in data["games_detail"]:
            seed = row["seed"]
            if seed not in steps:
                continue
            step = steps[seed]
            prefix = row["actions"][:step]
            client.reset_many([0], [seed], row["settings"])
            for a in prefix:
                out = client.step_many([0], [a])[0]
                if out["done"] or out["status"]:
                    raise ValueError("diagnostic prefix no longer legal")
            f = client.encode_frames([0])[0]
            action = row["actions"][step]
            decisions[seed] = {
                "seed": seed,
                "seat": row["seat"],
                "players": row["players"],
                "settings": row["settings"],
                "opponent": row["opponent"],
                "step": step,
                "prefix": prefix,
                "action": action,
                "alternative": (action + 1) % f.n_actions,
                "information": public_view(f, client.layout),
                "labels": [
                    _move_label(schema, f, i, client.layout["max_slots"]).split(" ", 1)[
                        1
                    ]
                    for i in range(f.n_actions)
                ],
            }
    return branch(root, budget, argv, data, decisions)


def paired_rows(before, after):
    for k in ("game", "schema_hash", "max_steps"):
        if before[k] != after[k]:
            raise ValueError(f"changed {k}")
    for a, b in zip(before["games_detail"], after["games_detail"], strict=True):
        if any(
            a[k] != b[k] for k in ("seed", "settings", "players", "seat", "opponent")
        ):
            raise ValueError("unmatched openings")
        yield a, b


def effects(before, after):
    pairs = list(paired_rows(before, after))

    def stats(rows):
        return {
            "wins": sum(r["win"] for r in rows),
            "cutoffs": sum(bool(r["error"]) for r in rows),
            "turn_limit_losses": sum(
                not r["error"] and not r["win"] and r["scalars"].get("hp_left", 0) > 0
                for r in rows
            ),
            "mean_steps": fmean(r["steps"] for r in rows),
            "score": fmean(r["score"] for r in rows),
        }

    control, changed = stats(before["games_detail"]), stats(after["games_detail"])
    return {
        "games": len(pairs),
        "control": control,
        "changed": changed,
        "eligible": sum("intervention" in b for a, b in pairs),
        "gained": [a["seed"] for a, b in pairs if b["win"] and not a["win"]],
        "sacrificed": [a["seed"] for a, b in pairs if a["win"] and not b["win"]],
        "length_change": changed["mean_steps"] - control["mean_steps"],
    }


def evaluate(root, budget, label, argv, seeds, plan=None):
    output = root / f"{label}.json"
    panel = root / f"{label}-seeds.json"
    write(panel, seeds)
    cmd = [
        *map(str, argv),
        "--seeds",
        str(panel),
        "--record-actions",
        "--json",
        str(output),
        "--quiet",
    ]
    if plan:
        path = root / f"{label}-intervention.json"
        write(path, plan)
        cmd.extend(["--intervene", str(path)])
    cost = budget.run(label, cmd)
    data = read(output)
    check(data, allow_cutoffs=True)
    if [r["seed"] for r in data["games_detail"]] != seeds:
        raise ValueError("panel changed")
    return data, {
        "command": cmd,
        "wall_s": cost["wall_s"],
        "decisions": sum(r["steps"] for r in data["games_detail"]),
    }


def branch(root, budget, argv, data, decisions):
    if not decisions:
        return {"status": "no eligible decision"}
    plan = {
        "mode": "branch",
        "branches": {
            str(seed): {"step": d["step"], "action": d["alternative"]}
            for seed, d in decisions.items()
        },
    }
    original = dict(
        data, games_detail=[r for r in data["games_detail"] if r["seed"] in decisions]
    )
    after, charge = evaluate(
        root,
        budget,
        "branches",
        argv,
        [r["seed"] for r in original["games_detail"]],
        plan,
    )
    traces = []
    for a, b in paired_rows(original, after):
        d = decisions[a["seed"]]
        prefix = d["prefix"]
        if b["actions"][: len(prefix) + 1] != prefix + [d["alternative"]] or b.get(
            "intervention", {}
        ).get("first_step") != len(prefix):
            raise ValueError("branch failed to reproduce prefix and intervention")

        def outcome(r):
            return {
                k: r[k]
                for k in ("scores", "score", "steps", "error", "scalars", "actions")
            }

        traces.append(dict(**d, baseline=outcome(a), counterfactual=outcome(b)))
    result = {
        "game": data["game"],
        "schema_hash": data["schema_hash"],
        "policy": argv,
        "identity": simulator_identity(argv[2], simulator_options(argv)),
        "checkpoint_sha256": digest(data["checkpoint"])
        if data.get("checkpoint")
        else None,
        "assistance": data["assistance"],
        "max_steps": data["max_steps"],
        "charge": charge,
        "effects": effects(original, after),
        "traces": traces,
    }
    from .reproduce import verify

    result["verified_continuations"] = verify(
        result, argv[2], overrides=simulator_options(argv)
    )
    write(root / "traces.json", result)
    return result


def deck_study(root, budget, argv, development, held_out, thresholds):
    if set(development) & set(held_out) or not thresholds or min(thresholds) < 1:
        raise ValueError("need separate panels and positive thresholds")
    charges = []

    def run(name, seeds, plan=None):
        data, charge = evaluate(root, budget, name, argv, seeds, plan)
        charges.append(charge)
        if data.get("checkpoint"):
            sha = digest(data["checkpoint"])
            if charges[0].setdefault("checkpoint_sha256", sha) != sha:
                raise ValueError("checkpoint changed during the study")
        if data["game"] != "deckbuilder":
            raise ValueError("expected Deckbuilder")
        return data

    base = run("development", development)
    screen = {}
    for turns in thresholds:
        plan = {"mode": "one-fight", "turns": turns}
        screen[turns] = effects(base, run(f"development-{turns}", development, plan))
    best = max(
        screen,
        key=lambda t: (
            screen[t]["changed"]["wins"],
            -screen[t]["changed"]["cutoffs"],
            -screen[t]["changed"]["mean_steps"],
            t,
        ),
    )
    frozen = {"mode": "one-fight", "turns": best}
    write(
        root / "frozen.json",
        {
            "argv": argv,
            "development": development,
            "checkpoint_sha256": charges[0].get("checkpoint_sha256"),
            "schema_hash": base["schema_hash"],
            "identity": simulator_identity(argv[2], simulator_options(argv)),
            "assistance": base["assistance"],
            "max_steps": base["max_steps"],
            "screen": screen,
            "plan": frozen,
            "held_out": held_out,
        },
    )
    baseline = run("held-out", held_out)
    return {
        "screen": screen,
        "frozen": frozen,
        "temporary": effects(baseline, run("temporary", held_out, frozen)),
        "permanent": effects(
            baseline, run("permanent", held_out, {"mode": "permanent", "turn": 10})
        ),
        "charges": charges,
    }


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("config", type=Path)
    p.add_argument("--player", required=True)
    p.add_argument("--opponent")
    p.add_argument("--out", type=Path, required=True)
    p.add_argument("--set", action="append", default=[])
    p.add_argument("--start", type=int, default=0)
    p.add_argument("--games", type=int, default=32)
    p.add_argument("--seconds", type=float, default=600)
    p.add_argument("--step", type=int, help="zero-based global decision index")
    p.add_argument("--action", type=int)
    p.add_argument("--deck", nargs="+", type=int, metavar="TURNS")
    p.add_argument("--test-games", type=int, help="size of fresh Deckbuilder panel")
    a = p.parse_args()
    if a.test_games is not None and (not a.deck or a.test_games < 1):
        p.error("--test-games requires --deck and a positive count")
    if a.deck and (a.step is not None or a.action is not None):
        p.error("choose a fixed branch or the Deckbuilder trigger")
    if any(x.startswith("seeds.") for x in a.set):
        p.error("seed boundaries come from the config")
    if (
        a.games < 1
        or a.start < 0
        or a.seconds <= 0
        or (a.step is not None and a.step < 0)
    ):
        p.error("invalid panel, step or budget")
    root = a.out
    root.mkdir(parents=True)
    argv = [str(BINARY), "eval", str(a.config), "--player", a.player, "--envs", "1"]
    if a.opponent:
        argv += ["--opponent", a.opponent]
    for item in a.set:
        argv += ["--set", item]
    budget = Budget(root, a.seconds)
    seeds = list(range(a.start, a.start + a.games))
    if a.deck:
        report = deck_study(
            root,
            budget,
            argv,
            seeds,
            list(
                range(a.start + a.games, a.start + a.games + (a.test_games or a.games))
            ),
            a.deck,
        )
    else:
        data, charge = evaluate(root, budget, "control", argv, seeds)
        start = time.monotonic()
        selection = review(
            data,
            a.config,
            step=a.step,
            alternative=a.action,
            limit=a.games,
            overrides=a.set,
        )
        report = dict(
            control=charge,
            replay_seconds=time.monotonic() - start,
            **branch(root, budget, argv, data, selection["decisions"]),
        )
    write(root / "report.json", report)
    print(root / "report.json")


if __name__ == "__main__":
    main()
