"""Produce paired imitation datasets by correcting a public Skirmish bot with exact search."""

import argparse
import json
import subprocess
import time
import tomllib
from itertools import groupby
from pathlib import Path

from optimizer.discovery import SimulatorClient
from optimizer.runner import BINARY
from optimizer.store import digest, read, write


def solve(binary, games):
    payload = "".join(json.dumps(row) + "\n" for row in games)
    result = subprocess.run(
        [binary], check=False, input=payload, text=True, capture_output=True
    )
    if result.returncode:
        raise ValueError(result.stderr[-500:])
    answers = [json.loads(line) for line in result.stdout.splitlines()]
    for game, answer in zip(games, answers, strict=True):
        if (
            answer["seed"] != game["seed"]
            or answer["settings"] != game["settings"]
            or [d["action"] for d in answer["steps"]] != game["actions"]
        ):
            raise ValueError("oracle trace mismatch")
    return answers


def label(row, action):
    menu = row["frame"]["actions"]
    if type(action) is not int or not 0 <= action < len(menu):
        raise ValueError("illegal teacher action")
    move = menu[action]
    key = ":".join(map(str, [move["type"], move["id"], *move["slots"]]))
    return row | {
        "value": None,
        "target": {"action": action, "action_key": key, "policy": None},
    }


def pairs(records, analysis):
    for row, step in zip(records, analysis["steps"], strict=True):
        if step["seat"] != row["seat"] or row["target"]["action"] != step["action"]:
            raise ValueError("wrong actor or action")
        if (step["after"] < step["before"]) != (step["alternative"] is not None):
            raise ValueError("inconsistent alternative")
        if step["before"] == 0:
            continue
        base = label(row, step["action"])
        best = step["alternative"]
        corrected = label(row, best if best is not None else step["action"])
        if "optimal" in step:
            choices = step["optimal"]
            n = len(row["frame"]["actions"])
            if (
                not choices
                or not all(type(i) is int and 0 <= i < n for i in choices)
                or sorted(set(choices)) != choices
                or corrected["target"]["action"] not in choices
                or (step["action"] in choices) != (best is None)
            ):
                raise ValueError("inconsistent optimal menu")
            corrected["target"]["policy"] = [
                1 / len(choices) if i in choices else 0.0 for i in range(n)
            ]
        yield base, corrected | {"teacher": "exact_skirmish"}


def training_subset(config, traces, panel):
    # The two adjacent seeds are one board. Keep only one copy for cloning.
    excluded = read(panel)
    if not excluded or any(seed < 0 or seed % 2 for seed in excluded):
        raise ValueError("expected even layout representatives")
    settings = traces[0]["settings"]

    def unique(client, seeds):
        views = {}
        for offset in range(0, len(seeds), 128):
            batch = seeds[offset : offset + 128]
            ids = list(range(len(batch)))
            client.reset_many(ids, batch, settings)
            for seed, frame in zip(batch, client.encode_frames(ids), strict=True):
                views.setdefault(frame.raw_bytes, seed)
        return views

    with SimulatorClient([str(BINARY), "serve", str(config), "--stdio"]) as client:
        client.new(128)
        held = unique(client, excluded)
        if len(held) != len(excluded):
            raise ValueError("duplicate held layout")
        available = unique(client, [t["seed"] for t in traces])
        keep = {seed for key, seed in available.items() if key not in held}
    if not keep:
        raise ValueError("empty training subset")
    return [t for t in traces if t["seed"] in keep]


def collect(
    config, out, binary, games, panel=None, teacher="reference", all_optimal=False
):

    cfg = tomllib.loads(config.read_text())
    if games <= 0 or cfg["simulator"]["kind"] != "capi":
        raise ValueError("need a positive game count and a native simulator")
    out.mkdir(parents=True, exist_ok=False)
    source = out / "reference.jsonl"
    subprocess.run(
        [
            "./alphaarena",
            "teacher-collect",
            config,
            "--teacher",
            teacher,
            "--games",
            str(games),
            "--out",
            source,
        ],
        check=True,
    )
    traces = []
    with source.open() as f:
        header = json.loads(next(f))
        if (
            header["game"] != "skirmish"
            or header["split"] != "train"
            or header["channel"] != "public"
            or header["teacher"]["observation"] != "public"
            or header["schema_hash"] != header["input_hash"]
        ):
            raise ValueError("expected unaugmented public Skirmish training data")
        settings = cfg["settings"]["train"]
        if any(not isinstance(v, str) for v in settings.values()):
            raise ValueError("training settings must be fixed")
        for seed, rows in groupby(map(json.loads, f), key=lambda r: r["seed"]):
            actions = []
            for row in rows:
                if seed < cfg["seeds"]["train_start"] or row["step"] != len(actions):
                    raise ValueError("expected consecutive steps from training seeds")
                actions.append(row["target"]["action"])
            traces.append({"seed": seed, "settings": settings, "actions": actions})
    if len(traces) != games or len({t["seed"] for t in traces}) != games:
        raise ValueError("incomplete games")
    if panel:
        traces = training_subset(config, traces, panel)
    if all_optimal:
        for trace in traces:
            trace["all_optimal"] = True
    start = time.monotonic()
    answers = solve(binary, traces)
    cost = {
        "oracle_seconds": time.monotonic() - start,
        "expanded": sum(r["expanded"] for r in answers),
        "solver_sha256": digest(binary),
        "source_sha256": digest(source),
        "holdout_sha256": digest(panel) if panel else None,
        "source_teacher": header["teacher"],
    }
    total = changed = tied = 0
    with (
        source.open() as f,
        (out / "control.jsonl").open("w") as control,
        (out / "corrected.jsonl").open("w") as corrected,
    ):
        next(f)
        meta = header | {
            "filter": "positive minimax value for acting player",
            "oracle": cost,
        }
        print(json.dumps(meta), file=control)
        print(
            json.dumps(
                meta
                | {
                    "teacher": {
                        "kind": "exact_skirmish",
                        "spec": f"{teacher} corrected by minimax",
                        "observation": "public",
                    }
                }
            ),
            file=corrected,
        )
        lookup = {a["seed"]: a for a in answers}
        for seed, records in groupby(map(json.loads, f), key=lambda r: r["seed"]):
            if seed not in lookup:
                continue
            answer = lookup[seed]
            for base, exact in pairs(records, answer):
                total += 1
                changed += base["target"]["action"] != exact["target"]["action"]
                policy = exact["target"]["policy"]
                if all_optimal and policy is None:
                    raise ValueError("solver did not return optimal menus")
                tied += bool(policy and max(policy) < 1)
                print(json.dumps(base, separators=(",", ":")), file=control)
                print(json.dumps(exact, separators=(",", ":")), file=corrected)
    stats = cost | {
        "labels": total,
        "changed": changed,
        "tied": tied if all_optimal else None,
        "games": games,
        "retained_games": len(traces),
        "decisions": sum(len(t["actions"]) for t in traces),
    }
    write(out / "summary.json", stats)
    print(stats)


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("config", type=Path)
    p.add_argument("--out", required=True, type=Path)
    p.add_argument("--games", type=int, default=4096)
    p.add_argument(
        "--solver", type=Path, default=Path("target/release/examples/regret")
    )
    p.add_argument("--holdout", type=Path)
    p.add_argument("--teacher", default="reference")
    p.add_argument("--all-optimal", action="store_true")
    a = p.parse_args()
    collect(a.config, a.out, a.solver, a.games, a.holdout, a.teacher, a.all_optimal)


if __name__ == "__main__":
    main()
