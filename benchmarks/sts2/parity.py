#!/usr/bin/env python3
"""One parity cycle: play the current checkpoint, replay the games on the real game.

    python3 benchmarks/sts2/parity.py RUN_DIR PARITY_DIR [--per-ascension N] [--budget N] [--pause]

Run from the repository root with AA_STS2_ROOT pointing at the game host. The
cycle snapshots RUN_DIR's latest checkpoint, records `--per-ascension` games at
each ascension 0-10 (split across characters and greedy/sampled play), and
replays `--budget` games with verify.py:

- up to half are this cycle's deep games: wins first, then games that reached Act 3;
- a quarter are earlier cycles' deep games that matched the real game, kept in
  PARITY_DIR/pool.jsonl, so a simulator fix that breaks an older rule shows up;
- the rest are a random draw from this cycle's other games, which keeps the
  estimated share of differing games honest once most games run deep.

Slots a part cannot fill go to the others.

It writes PARITY_DIR/<tag>/summary.json, appends a line to
PARITY_DIR/history.jsonl, and raises an alarm when an estimated 1% of
games played or more than 5% of verified wins differ from the game. With --pause an
alarm also creates RUN_DIR/STOP, which ends train_loop.sh.
"""

import argparse
import collections
import json
import os
import random
import re
import shutil
import subprocess
import sys
import time
from pathlib import Path

CHARACTERS = ("IRONCLAD", "SILENT", "DEFECT", "REGENT", "NECROBINDER")
LEVELS = list(range(11))
SHARDS = 8
ACT2_FLOOR, ACT3_FLOOR = 17, 34
GAME_ALARM, WIN_ALARM, WIN_ALARM_MIN = 0.01, 0.05, 20
# Evaluation seeds must stay below the training seeds, which start at 100000, and
# `eval` checks a 500-seed window, so the cursor wraps before it gets there.
SEED_START, SEED_END = 40000, 99500
POOL_MAX = 20000  # earlier deep games kept for replay; the oldest drop out first


def is_deep(trace):
    return trace["won"] or trace["floor"] >= ACT3_FLOOR


def outcomes(directory):
    """Seeds that differed, and seeds that were not replayed to the end, in a cycle's verify output."""
    bad, cut = set(), set()
    for path in directory.glob("verify-*.out"):
        for line in open(path):
            try:
                d = json.loads(line)
            except ValueError:
                continue
            if "case" in d:
                bad.add(d["seed"])
            elif "matched" not in d:
                cut.add(d.get("unsupported") or d.get("outdated") or d.get("seed"))
    return bad, cut


def load_pool(parity_dir):
    """Earlier deep games that matched; built from the finished cycles the first time."""
    path = parity_dir / "pool.jsonl"
    if path.exists():
        return [json.loads(line) for line in open(path) if line.strip()]
    pool = {}
    for cycle in sorted(parity_dir.glob("p[0-9]*")):
        if not (cycle / "summary.json").exists() or not (cycle / "selected.jsonl").exists():
            continue
        bad, cut = outcomes(cycle)
        for line in open(cycle / "selected.jsonl"):
            t = json.loads(line)
            if is_deep(t) and t["seed"] not in bad and t["seed"] not in cut:
                pool[t["seed"]] = dict(t, cycle=cycle.name)
    return list(pool.values())


def choose(games, pool, budget, rng):
    """Split the replay budget between this cycle's deep games, its other games, and earlier games."""
    wins = [t for t in games if t["won"]]
    act3 = [t for t in games if not t["won"] and t["floor"] >= ACT3_FLOOR]
    rest = [t for t in games if not is_deep(t)]
    fresh = {t["seed"] for t in games}  # seeds come round again; the new game replaces the old one
    old = [t for t in pool if t["seed"] not in fresh]
    for group in (wins, act3, rest, old):
        rng.shuffle(group)
    deep = wins + act3
    old.sort(key=lambda t: not t["won"])  # stable: wins first
    n_old = min(len(old), budget // 4)
    n_deep = min(len(deep), budget // 2)
    n_rest = min(len(rest), budget - n_old - n_deep)
    spare = budget - n_old - n_deep - n_rest
    more = min(len(deep) - n_deep, spare)
    n_deep, spare = n_deep + more, spare - more
    n_old += min(len(old) - n_old, spare)
    return deep[:n_deep] + rest[:n_rest], old[:n_old], deep, rest


def reach(trace):
    if trace["won"]:
        return "won"
    if trace["floor"] >= ACT3_FLOOR:
        return "act3"
    if trace["floor"] >= ACT2_FLOOR:
        return "act2"
    return "act1"


def grid(traces):
    out = {a: {"act1": 0, "act2": 0, "act3": 0, "won": 0} for a in LEVELS}
    for t in traces:
        out[t["ascension"]][reach(t)] += 1
    return out


def character_grids(traces):
    return {c: grid(t for t in traces if t.get("character", "IRONCLAD") == c)
            for c in CHARACTERS}


def last_version(run_dir):
    try:
        with open(run_dir / "metrics.jsonl", "rb") as f:
            f.seek(max(0, os.path.getsize(f.name) - 20000))
            return json.loads(f.read().splitlines()[-1]).get("version")
    except (OSError, ValueError, IndexError):
        return None


def play(out, snap, per_ascension, first_seed):
    traces = out / "traces"
    traces.mkdir(exist_ok=True)
    env = dict(os.environ, AA_STS2_TRACE=str(traces.resolve()))
    base, extra = divmod(per_ascension, 2 * len(CHARACTERS))
    seed = first_seed
    for asc in LEVELS:
        # Spread any remainder across characters, rotating the first at each level.
        for i in range(2 * len(CHARACTERS)):
            count = base + (i < extra)
            if not count:
                continue
            round_index, offset = divmod(i, len(CHARACTERS))
            character = CHARACTERS[(asc + offset) % len(CHARACTERS)]
            mode = ["--sample"] if (round_index + offset) % 2 else []
            cmd = ["target/release/alphaarena", "eval", "benchmarks/sts2/train.toml",
                   "--player", str(snap), "--seeds", str(count),
                   "--set", f"seeds.eval_start={seed}", "--settings", f"ascension={asc}",
                   "--settings", f"character={character}", "--device", "cpu", "--envs", "32",
                   "--json", str(out / f"eval-{character}-a{asc}{'-sample' if mode else ''}.json")] + mode
            with open(out / "eval.log", "a") as log:
                subprocess.run(cmd, env=env, stdout=log, stderr=subprocess.STDOUT)
            seed += count
    games = []
    for path in sorted(traces.glob("*.jsonl")):
        with open(path) as f:
            games += [json.loads(line) for line in f if line.strip()]
    return games, seed


def verify(out, selected):
    path = out / "selected.jsonl"
    with open(path, "w") as f:
        for t in selected:
            f.write(json.dumps(t) + "\n")
    procs = []
    for s in range(SHARDS):
        o, e = open(out / f"verify-{s}.out", "w"), open(out / f"verify-{s}.err", "w")
        procs.append(subprocess.Popen(
            [sys.executable, "verify.py", "--traces", str(path.resolve()), "--max-steps", "30000",
             "--shards", str(SHARDS), "--shard", str(s)], cwd="benchmarks/sts2", stdout=o, stderr=e))
    for p in procs:
        p.wait()
    totals, mismatches, unsupported, outdated, shards = collections.Counter(), [], set(), set(), 0
    for s in range(SHARDS):
        for line in open(out / f"verify-{s}.out"):
            try:
                d = json.loads(line)
            except ValueError:
                continue
            if "case" in d:
                mismatches.append(d)
            elif "matched" in d:
                shards += 1
                totals.update({k: v for k, v in d.items() if isinstance(v, int)})
            elif "unsupported" in d:
                unsupported.add(d["unsupported"])
            elif "host_crashed" in d and d.get("seed"):
                unsupported.add(d["seed"])  # not replayed to the end, so not a match
            elif "outdated" in d:
                outdated.add(d["outdated"])  # a later fix changed this game: its recording is spent
    return totals, mismatches, unsupported, outdated, shards


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("run_dir", type=Path)
    ap.add_argument("parity_dir", type=Path)
    ap.add_argument("--per-ascension", type=int, default=300)
    ap.add_argument("--budget", type=int, default=2000)
    ap.add_argument("--pause", action="store_true")
    args = ap.parse_args()

    args.parity_dir.mkdir(parents=True, exist_ok=True)
    state_path = args.parity_dir / "state.json"
    state = json.loads(state_path.read_text()) if state_path.exists() else {"next_seed": SEED_START, "cycle": 0}
    state["cycle"] += 1
    expected = args.per_ascension * len(LEVELS)
    if state["next_seed"] + expected > SEED_END:
        state["next_seed"] = SEED_START
    tag = f"p{state['cycle']:03d}"
    out = args.parity_dir / tag
    out.mkdir(exist_ok=True)
    started = time.time()
    version = last_version(args.run_dir)
    snap = out / "snap.aa"
    shutil.copy(args.run_dir / "checkpoints" / "latest.aa", snap)
    (args.parity_dir / "running.json").write_text(json.dumps({"tag": tag, "started": started, "version": version}))

    games, state["next_seed"] = play(out, snap, args.per_ascension, state["next_seed"])
    state_path.write_text(json.dumps(state))

    rng = random.Random(state["cycle"])
    pool = load_pool(args.parity_dir)
    selected, past, deep, rest = choose(games, pool, args.budget, rng)
    totals, mismatches, cut, outdated, shards = verify(out, selected + past)

    by_seed = {t["seed"]: t for t in selected + past}
    past_seeds = {t["seed"] for t in past}
    differing = {m["seed"] for m in mismatches}
    bad, past_bad = differing - past_seeds, differing & past_seeds
    unsupported = (cut | outdated) - past_seeds
    finished = shards == SHARDS and totals.get("cases", 0) >= len(selected) + len(past)
    # A shard that stopped early says nothing about the games it never reached.
    matched = [t for t in selected if t["seed"] not in bad and t["seed"] not in unsupported] if finished else []
    wins = [t for t in selected if t["won"] and t["seed"] not in unsupported] if finished else []
    wins_bad = [t for t in wins if t["seed"] in bad]
    groups = collections.Counter()
    listed = []
    for m in mismatches:
        diff = list(m["difference"]) + ["", ""]  # engine errors and step limits carry two fields
        field = re.sub(r"\.\d+\.", ".N.", str(diff[0]))
        groups[field] += 1
        listed.append({"case": m["case"], "seed": m["seed"], "character": m.get("character", "IRONCLAD"),
                       "ascension": m["ascension"], "floor": m["floor"],
                       "step": m["step"], "field": field, "won": by_seed.get(m["seed"], {}).get("won", False),
                       "regression": m["seed"] in past_seeds,
                       "game": str(diff[1])[:160], "rust": str(diff[2])[:160]})

    checked = len(selected) - len(unsupported)
    # Deep games are all verified and the others only sampled, so weight each
    # group back to its share of the games played.
    rate = 0.0
    for group in (deep, rest):
        seeds = {t["seed"] for t in group} & set(by_seed)
        seen = len(seeds - unsupported)
        if seen and games:
            rate += len(seeds & bad) / seen * len(group) / len(games)
    alarm = None
    if len(games) < expected // 2:
        alarm = f"only {len(games)} of {expected} games were recorded (see {tag}/eval.log)"
    elif not finished:
        alarm = f"verification did not finish ({shards} of {SHARDS} shards reported)"
    elif rate > GAME_ALARM:
        alarm = f"an estimated {100 * rate:.1f}% of games differ from the game ({len(bad)} found)"
    elif len(wins) >= WIN_ALARM_MIN and len(wins_bad) / len(wins) > WIN_ALARM:
        alarm = f"{len(wins_bad)} of {len(wins)} verified wins differ from the game"
    elif past_bad:
        alarm = f"{len(past_bad)} earlier games that matched the game now differ"

    if finished:
        # Spent and broken recordings leave the pool; this cycle's matching deep games join it.
        gone = past_bad | (outdated & past_seeds) | {t["seed"] for t in games}
        pool = [t for t in pool if t["seed"] not in gone]
        pool += [dict(t, cycle=tag) for t in matched if is_deep(t)]
        pool = pool[-POOL_MAX:]
        tmp = args.parity_dir / "pool.tmp"
        with open(tmp, "w") as f:
            for t in pool:
                f.write(json.dumps(t) + "\n")
        tmp.replace(args.parity_dir / "pool.jsonl")

    summary = {
        "tag": tag, "time": time.time(), "seconds": time.time() - started, "version": version,
        "played": len(games), "verified": len(selected), "matched": len(matched), "mismatched": len(bad),
        "unsupported": len(unsupported), "outdated": totals.get("outdated", 0),
        "host_crashed": totals.get("host_crashed", 0), "positions": totals.get("matched_positions", 0),
        "past_verified": len(past), "past_mismatched": len(past_bad),
        "past_outdated": len(outdated & past_seeds), "pool": len(pool),
        "wins_played": sum(t["won"] for t in games), "wins_verified": len(wins), "wins_mismatched": len(wins_bad),
        "played_grid": grid(games), "matched_grid": grid(matched),
        "played_grid_by_character": character_grids(games),
        "matched_grid_by_character": character_grids(matched),
        "estimated_rate": rate, "groups": groups.most_common(), "mismatches": listed, "alarm": alarm,
    }
    (out / "summary.json").write_text(json.dumps(summary, indent=1))
    with open(args.parity_dir / "history.jsonl", "a") as f:
        f.write(json.dumps({k: v for k, v in summary.items() if k != "mismatches"}) + "\n")
    (args.parity_dir / "running.json").unlink(missing_ok=True)
    shutil.rmtree(out / "traces", ignore_errors=True)
    print(json.dumps({k: summary[k] for k in ("tag", "version", "played", "verified", "matched", "mismatched",
                                              "unsupported", "wins_verified", "wins_mismatched", "alarm")}))
    if alarm and args.pause and "differ" in alarm:
        (args.run_dir / "STOP").write_text(f"parity alarm in {tag}: {alarm}\n")
    return 0


if __name__ == "__main__":
    sys.exit(main())
