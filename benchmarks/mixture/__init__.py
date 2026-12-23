"""Evaluate a uniform private draw from a frozen checkpoint archive per game."""

import hashlib
import re
import subprocess
import tomllib
from pathlib import Path
from statistics import fmean
from tempfile import TemporaryDirectory

from benchmarks.audit import replay
from optimizer.runner import BINARY
from optimizer.store import digest, read, write
from optimizer.validation import opening_scores, paired


def draw(key, index, count):
    """Counter-based, domain-separated uniform draws. No game seeds are inputs."""
    if key < 0 or index < 0 or not 1 <= count <= 2**64:
        raise ValueError("invalid key, index or checkpoint count")
    modulus = 2**64
    retry = 0
    while True:
        message = f"alphaarena/mixture/v1/{key}/{index}/{retry}"
        number = int.from_bytes(hashlib.sha256(message.encode()).digest()[:8], "big")
        if number < modulus - modulus % count:
            return number % count
        retry += 1


def plan(config, run, start, games, key, last, opponent):
    cfg = tomllib.loads(config.read_text())
    seeds = cfg["seeds"]
    if (
        games < 2
        or start < 0
        or last < 0
        or key < 0
        or start + games > min(seeds["train_start"], seeds["test_start"])
        or seeds.get("eval_file")
    ):
        raise ValueError(
            "need at least two contiguous non-test validation seeds and nonnegative draw settings"
        )
    if opponent not in ("reference", "random", None):
        raise ValueError("unsupported opponent")
    meta = read(run / "run.json")
    training = read(run / "summary.json")
    if any(training["totals"][k] for k in ("errors", "skipped", "truncated")):
        raise ValueError("unhealthy training run")
    if meta["game"] in ("skirmish", "chess") and (games < 4 or games % 2 or start % 2):
        raise ValueError("need at least two complete opening pairs")
    files = sorted(
        (
            p
            for p in (run / "checkpoints").glob("v*.aa")
            if re.fullmatch(r"v\d+\.aa", p.name)
        ),
        key=lambda p: int(p.stem[1:]),
    )
    if last > len(files):
        raise ValueError("insufficient saved checkpoints")
    pool = [
        {"path": str(p), "version": int(p.stem[1:]), "sha256": digest(p)}
        for p in files[-last:]
    ]
    if (
        len(pool) < 2
        or len({m["version"] for m in pool}) != len(pool)
        or pool[-1]["version"] != training["version"]
    ):
        raise ValueError(
            "need at least two distinct updates including the final version"
        )
    assignments = [draw(key, i, len(pool)) for i in range(games)]
    return {
        "config": str(config),
        "config_hash": digest(config),
        "engine": digest(BINARY),
        "game": meta["game"],
        "schema_hash": meta["schema_hash"],
        "training_seed": meta["config"]["train"]["seed"],
        "pool": pool,
        "opponent": opponent,
        "start": start,
        "games": games,
        "draw_seed": key,
        "assignments": assignments,
    }


def run_batch(spec, slot, seeds, path, verify):
    model = spec["pool"][slot]
    if digest(model["path"]) != model["sha256"]:
        raise ValueError("checkpoint changed")
    with TemporaryDirectory() as tmp:
        seed_file = Path(tmp) / "panel.json"
        write(seed_file, seeds)
        output = Path(tmp) / "result.json" if verify else path
        cmd = [
            str(BINARY),
            "eval",
            spec["config"],
            "--player",
            model["path"],
            "--sample",
            "--seeds",
            str(seed_file),
            "--record-actions",
            "--json",
            str(output),
            "--set",
            "hints.lookahead.enabled=false",
            "--set",
            "eval.use_ema=true",
            "--set",
            "eval.repeat_penalty=0",
        ]
        if spec["opponent"]:
            cmd += ["--opponent", spec["opponent"]]
        subprocess.run(cmd, check=True, stdout=subprocess.DEVNULL)
        data = read(path)
        if verify:
            fresh = read(output)
            for field in (
                "games_detail",
                "assistance",
                "checkpoint",
                "schema_hash",
                "version",
                "opponent",
            ):
                if fresh.get(field) != data.get(field):
                    raise ValueError(f"native reproduction mismatch in {path}: {field}")
    rows = validate(data, spec, slot, seeds)
    replay(data, spec["config"], BINARY)
    return rows


def validate(data, spec, slot, seeds):
    model = spec["pool"][slot]
    if (
        data["game"] != spec["game"]
        or data["schema_hash"] != spec["schema_hash"]
        or data["checkpoint"] != model["path"]
        or data["version"] != model["version"]
        or data["player"] != "model"
        or data["greedy"]
        or not data["ema"]
        or data["temperature"] != 1
        or data["seed_split"] != "custom"
        or data["assistance"]["search"]["enabled"]
        or data["assistance"]["hints"]["lookahead"]
        or data.get("opponent", {}).get("player") != spec["opponent"]
    ):
        raise ValueError(f"unexpected model or settings in {model['path']}")
    rows = data["games_detail"]
    if [row["seed"] for row in rows] != seeds or any(
        row["players"] < 1
        or row["seat"] != row["seed"] % row["players"]
        or len(row["actions"]) != row["steps"]
        or (row["opponent"] or None) != spec["opponent"]
        for row in rows
    ):
        raise ValueError("unexpected seeds, seats, opponents or action counts")
    return rows


def summary(spec, base, mixed):
    seeds = list(range(spec["start"], spec["start"] + spec["games"]))
    for panel in (base, mixed):
        if [r["seed"] for r in panel] != seeds:
            raise ValueError("incomplete or unordered panel")
    for i, (a, b) in enumerate(zip(base, mixed, strict=True)):
        if any(a[k] != b[k] for k in ("settings", "seat", "players", "opponent")):
            raise ValueError("unmatched settings or seats")
        if spec["assignments"][i] == len(spec["pool"]) - 1 and a != b:
            raise ValueError("same checkpoint produced different outcomes")

    def scores(panel):
        return opening_scores(spec["game"], seeds, [r["score"] for r in panel])

    evidence = paired([scores(base)], [scores(mixed)], 0)
    if not evidence["standard_error"]:
        evidence["decision"] = "inconclusive"
    result = {
        "comparison": evidence,
        "usage": [spec["assignments"].count(i) for i in range(len(spec["pool"]))],
    }
    for name, rows in (("final", base), ("mixture", mixed)):
        result[name] = {
            "score": fmean(r["score"] for r in rows),
            "wins": sum(r["win"] for r in rows),
            "review": fmean(r["win"] for r in rows) >= 0.99,
            "actions": sum(r["steps"] for r in rows),
            "by_seat": {
                str(seat): fmean(r["score"] for r in rows if r["seat"] == seat)
                for seat in sorted({r["seat"] for r in rows})
            },
        }
    return result


def evaluate(spec, out, verify=False):
    path = out / "plan.json"
    if verify:
        if read(path) != spec:
            raise ValueError("changed evaluation plan, inputs or assignment")
    else:
        out.mkdir(parents=True, exist_ok=False)
        write(path, spec)
    seeds = list(range(spec["start"], spec["start"] + spec["games"]))
    base = run_batch(spec, -1, seeds, out / "final.json", verify)
    mixed = {}
    for slot in range(len(spec["pool"])):
        panel = [
            s for s, i in zip(seeds, spec["assignments"], strict=True) if i == slot
        ]
        if panel:
            rows = run_batch(spec, slot, panel, out / f"member-{slot}.json", verify)
            mixed.update((r["seed"], r) for r in rows)
    ordered = [mixed[s] for s in seeds]
    result = summary(spec, base, ordered)
    if verify:
        if read(out / "report.json") != result:
            raise ValueError("report mismatch")
    else:
        write(out / "report.json", result)
    return result, base, ordered
