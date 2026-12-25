#!/usr/bin/env python3
"""Fix the differences a parity cycle found, unattended, behind a gate.

    python3 benchmarks/sts2/autofix.py PARITY_DIR AUTOFIX_DIR [--tools DIR] [--agents N] [--agent codex|claude]

Run from the repository root with AA_STS2_ROOT set, after parity.py. For the
latest cycle it:

1. re-checks every difference on the current build and drops the ones that are
   already fixed or were already handed to an agent once;
2. groups the rest by kind and starts one headless agent per group, each in its
   own git worktree, at most `--agents` at a time;
3. gates each agent's commits, one branch at a time, on a checkout of the
   current HEAD: they must apply, build, pass the adapter tests, fix at least
   one assigned game, and leave no game of the cycle newly different;
4. cherry-picks what passes onto the current branch, rebuilds, runs
   `alphaarena check`, and interrupts the trainer so train_loop.sh restarts it
   on the new build. A failed final check reverts the picks.

Each run takes up to 10 kinds of difference, 5 games each; run it again for the rest of the
cycle. It exits 3 when the cycle has nothing left that has not been tried.

Fixes that fail the gate stay on their `autofix/...` branch and are listed as
parked in AUTOFIX_DIR/state.json. Nothing is pushed.
"""

import argparse
import collections
import concurrent.futures
import json
import os
import shutil
import subprocess
import sys
import time
from pathlib import Path

ROOT = Path.cwd()
SHARDS = 8
MAX_GROUPS, MAX_CASES, AGENT_MINUTES = 10, 5, 55
LIBS = ["games/sts2/vendor/sts2-core/src/lib.rs", "games/sts2/vendor/sts2-content/src/lib.rs",
        "games/sts2/crates/sts2-serve/src/lib.rs"]
MANIFEST = "benchmarks/sts2/Cargo.toml"
TRAIN = "alphaarena train benchmarks/sts2/train.toml"

BRIEF = """# Brief: fix Rust STS2 simulator differences from the real game

You are fixing rule bugs in a vendored Rust simulator of Slay the Spire 2 (`games/sts2/`, adapter in
`benchmarks/sts2/`). A policy we are training plays games in the Rust simulator; we replay the exact same
action sequences in the real game (a headless .NET host that loads the installed game) and compare
normalized state at every decision. Each case below is a place where Rust differs from the game. The game
is ground truth. Find the root cause of your assigned cases and fix the Rust engine.

MAIN = {main}  (the parent checkout; READ-ONLY for you)
You are in your own git worktree, already set up: `runs/sts2-data` is copied, `runs/sts2-pilot` links to the
game host, and AA_STS2_ROOT is set. Work only inside this worktree.

## Setup
1. `cargo build --release --locked --manifest-path benchmarks/sts2/Cargo.toml` (rebuild after each engine edit).
2. Debug tools: `{tools}` (read its README.md). Run them from YOUR checkout root so they use YOUR build.
3. Recorded games: `{traces}`. Reproduce a case:
   `cd benchmarks/sts2 && python3 verify.py --traces {traces} --max-steps 30000 --case N 2>/dev/null`
   A line with "difference" is a mismatch at that step: [field, game_value, rust_value]. The last line counts
   matches. "outdated" means the recorded actions stopped being legal after your fix (expected, counts as fine).

## Your cases
{cases}

## Method and rules
- Black box only. Do NOT decompile the game or install decompilers. Infer the game's behaviour from experiments
  on the host (`exp.py` runs custom combat specs on both engines; `dbg.py`/`hist.py`/`hdr.py` replay recorded runs).
  Form a hypothesis, test it on several seeds or specs, then fix.
- RNG streams must stay in lockstep with the game: a fix that makes a visible value right but consumes random
  numbers differently shows up as later mismatches.
- Keep fixes minimal and general (fix the rule, not the one seed). No decompiled code, no new dependencies.
- Do not touch anything outside your worktree. Do not run or kill `alphaarena` processes, do not use the GPU.
  A training job is using the machine: use at most 3 parallel processes. Do not start subagents.
- Before committing, run the engine tests of the module you touched
  (`cd games/sts2 && cargo test --release -p sts2-content --lib <name-filter>`) and update any test whose pinned
  behaviour your fix deliberately changes. Some engine tests already fail on the base commit; leave those.

## Done means
- Each assigned case passes `--case N` or ends "outdated", and shards 0 and 1 of the whole file still pass as
  well as before (`--shards 8 --shard K`). Other known differences are in `{summary}` (key "mismatches").
- `cargo test --release --locked --manifest-path benchmarks/sts2/Cargo.toml` passes.
- Commit on your worktree branch, one commit per bug, with a plain descriptive message. Do not push or open a PR.
  An automated gate re-runs every game in the file on your commits and rejects them if any game that matched
  before now differs, so only commit what you have verified.
- Hard time box: {minutes} minutes in total. If a bug resists about 15 minutes of work, stop on it and say what
  you learned instead of guessing a fix.

## Final message
For each bug: root cause in one or two sentences, the fix, the evidence, anything you are unsure about.
"""


def sh(cmd, cwd=ROOT, log=None, timeout=None, env=None):
    out = open(log, "a") if log else subprocess.DEVNULL
    try:
        return subprocess.run(cmd, cwd=cwd, stdout=out, stderr=subprocess.STDOUT, timeout=timeout, env=env).returncode
    except subprocess.TimeoutExpired:
        return 124
    finally:
        if log:
            out.close()


def git(*args, cwd=ROOT):
    return subprocess.run(["git", *args], cwd=cwd, capture_output=True, text=True)


def verify(checkout, traces, out, cases=None):
    """Replay `cases` (or every game) with the build in `checkout`.

    Returns the seeds that differ and the seeds whose replay did not reach the end
    (unsupported decision or host crash), or None if a replay process did not report.
    """
    out.mkdir(parents=True, exist_ok=True)
    base = [sys.executable, "verify.py", "--traces", str(traces), "--max-steps", "30000"]
    jobs = []
    if cases is None:
        for s in range(SHARDS):
            jobs.append((base + ["--shards", str(SHARDS), "--shard", str(s)], out / f"full-{s}.out"))
    else:
        cmd = list(base)
        for c in cases:
            cmd += ["--case", str(c)]
        jobs.append((cmd, out / f"cases-{int(time.time() * 1000)}.out"))
    procs = [subprocess.Popen(cmd, cwd=Path(checkout) / "benchmarks/sts2", stdout=open(path, "w"),
                              stderr=subprocess.DEVNULL) for cmd, path in jobs]
    for p in procs:
        p.wait()
    bad, incomplete, reports = set(), set(), 0
    for _, path in jobs:
        for line in open(path):
            try:
                d = json.loads(line)
            except ValueError:
                continue
            if "case" in d:
                bad.add(d["seed"])
            elif "matched" in d:
                reports += 1
            elif "unsupported" in d:
                incomplete.add(d["unsupported"])
            elif "host_crashed" in d and d.get("seed"):
                incomplete.add(d["seed"])
    return (bad, incomplete) if reports == len(jobs) else None


def build(checkout, log):
    for lib in LIBS:
        (Path(checkout) / lib).touch()
    return sh(["cargo", "build", "--release", "--locked", "--manifest-path", MANIFEST], cwd=checkout, log=log) == 0


def tests(checkout, log):
    return sh(["cargo", "test", "--release", "--locked", "--manifest-path", MANIFEST], cwd=checkout, log=log) == 0


def prepare(checkout):
    runs = Path(checkout) / "runs"
    runs.mkdir(exist_ok=True)
    if not (runs / "sts2-data").exists():
        shutil.copytree(ROOT / "runs/sts2-data", runs / "sts2-data")
    if not (runs / "sts2-pilot").exists():
        (runs / "sts2-pilot").symlink_to(ROOT / "runs/sts2-pilot")


class State:
    def __init__(self, path):
        self.path = path
        self.data = json.loads(path.read_text()) if path.exists() else {"attempted": {}, "items": [], "baseline": {}}

    def save(self):
        tmp = self.path.with_suffix(".tmp")
        tmp.write_text(json.dumps(self.data, indent=1))
        tmp.replace(self.path)


def run_agent(item, args, traces, summary, state):
    work = Path(item["worktree"])
    lines = [f"- case {m['case']} (seed {m['seed']}, ascension {m['ascension']}, step {m['step']}): field "
             f"`{m['field']}`; game {m['game']} ; rust {m['rust']}" for m in item["cases"]]
    brief = BRIEF.format(main=ROOT, tools=args.tools, traces=traces, summary=summary,
                         cases="\n".join(lines), minutes=AGENT_MINUTES - 10)
    (Path(item["dir"]) / "brief.md").write_text(brief)
    # The agent commits from a git worktree, whose metadata lives outside its directory, and drives
    # the game host under runs/sts2-pilot, so a directory-scoped sandbox cannot hold it.
    if args.agent == "codex":
        cmd = ["codex", "exec", "-m", args.model, "-C", str(work),
               "--dangerously-bypass-approvals-and-sandbox", brief]
    else:
        cmd = ["claude", "-p", brief, "--permission-mode", "acceptEdits",
               "--allowedTools", "Bash", "Read", "Edit", "Write", "Grep", "Glob"]
    code = sh(cmd, cwd=work, log=Path(item["dir"]) / "agent.log", timeout=AGENT_MINUTES * 60)
    item["agent_exit"] = code
    item["commits"] = git("rev-list", "--reverse", f"{item['base']}..HEAD", cwd=work).stdout.split()


def gate(item, gate_dir, traces, state, tag):
    log = Path(item["dir"]) / "gate.log"
    head = git("rev-parse", "HEAD").stdout.strip()
    git("cherry-pick", "--abort", cwd=gate_dir)
    if git("checkout", "--detach", "--force", head, cwd=gate_dir).returncode:
        return "the gate checkout could not be reset"
    if git("cherry-pick", *item["commits"], cwd=gate_dir).returncode:
        git("cherry-pick", "--abort", cwd=gate_dir)
        return "its commits do not apply to the current branch"
    item["tip"] = git("rev-parse", "HEAD", cwd=gate_dir).stdout.strip()
    item["picked"] = git("rev-list", f"{head}..HEAD", cwd=gate_dir).stdout.split()  # newest first
    if not build(gate_dir, log):
        return "it does not build"
    if not tests(gate_dir, log):
        return "the adapter tests fail"
    out = Path(item["dir"]) / "gate"
    mine = {m["seed"] for m in item["cases"]}
    result = verify(gate_dir, traces, out, [m["case"] for m in item["cases"]])
    if result is None:
        return "verification of its cases did not finish"
    item["fixed"] = sorted(mine - result[0] - result[1])  # a replay cut short is not a fix
    if not item["fixed"]:
        return "none of its assigned games match yet"
    result = verify(gate_dir, traces, out)
    if result is None:
        return "the full replay did not finish"
    bad = result[0]
    new = bad - set(state.data["baseline"][tag])
    if new:
        index = {json.loads(line)["seed"]: i for i, line in enumerate(open(traces))}
        again = verify(gate_dir, traces, out, [index[s] for s in new])
        # Only a retry that ran to the end clears a difference.
        confirmed = new & (again[0] | again[1]) if again is not None else new
        bad -= new - confirmed  # cleared on retry: keep them out of the next baseline
        new = confirmed
    if new:
        # The cycle may have recorded these games as unsupported, so they are missing from the
        # baseline without ever having matched. Replay them without the fix before blaming it.
        if git("checkout", "--detach", "--force", head, cwd=gate_dir).returncode or not build(gate_dir, log):
            return "the gate checkout could not be reset"
        without = verify(gate_dir, traces, out, [index[s] for s in new])
        if without is not None:
            new -= without[0]
    if new:
        return f"{len(new)} games that matched before now differ ({', '.join(sorted(new)[:5])})"
    item["bad_after"] = sorted(bad)
    return None


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("parity_dir", type=Path)
    ap.add_argument("autofix_dir", type=Path)
    ap.add_argument("--tools", default=str(ROOT / "runs/sts2-train/tools"))
    ap.add_argument("--agents", type=int, default=5)
    ap.add_argument("--agent", choices=["codex", "claude"], default="codex", help="headless CLI that runs the fix")
    ap.add_argument("--model", default="gpt-6.3-astra", help="model for the codex agent")
    ap.add_argument("--regate", metavar="TAG", help="gate cycle TAG's parked fixes again instead of starting agents")
    args = ap.parse_args()
    af = args.autofix_dir.resolve()
    af.mkdir(parents=True, exist_ok=True)
    lock = af / "lock"
    if lock.exists() and time.time() - lock.stat().st_mtime < 6 * 3600:
        print("autofix is already running")
        return 0
    lock.write_text(str(os.getpid()))
    try:
        return run(args, af)
    finally:
        lock.unlink(missing_ok=True)


def run(args, af):
    state = State(af / "state.json")
    history = [json.loads(line) for line in open(args.parity_dir / "history.jsonl") if line.strip()]
    tag = args.regate or history[-1]["tag"]
    cycle = (args.parity_dir / tag).resolve()
    traces, summary = cycle / "selected.jsonl", cycle / "summary.json"
    found = json.loads(summary.read_text())["mismatches"]
    state.data["baseline"].setdefault(tag, sorted({m["seed"] for m in found}))
    # Seeds come round again in later cycles, so an earlier cycle's attempt does not count.
    todo = [m for m in found if not state.data["attempted"].get(m["seed"], "").startswith(tag + "-")]
    if args.regate:
        todo = []
        items = [i for i in state.data["items"] if i["cycle"] == tag and i["status"] == "parked" and i["commits"]]
        base = git("rev-parse", "HEAD").stdout.strip()
    elif todo:
        still = verify(ROOT, traces, af / f"recheck-{tag}", [m["case"] for m in todo])
        if still is not None:
            todo = [m for m in todo if m["seed"] in still[0]]
    if not todo and not args.regate:
        print(f"{tag}: nothing new to fix")
        return 3
    if not args.regate:
        items, base = start_agents(args, af, state, tag, todo, traces, summary)
    return land(af, state, tag, items, base, traces)


def start_agents(args, af, state, tag, todo, traces, summary):
    groups = collections.defaultdict(list)
    for m in todo:
        groups[m["field"]].append(m)
    base = git("rev-parse", "HEAD").stdout.strip()
    items = []
    # Number on from earlier attempts at this cycle so their parked branches are kept.
    first = sum(i["cycle"] == tag for i in state.data["items"])
    for n, (kind, cases) in enumerate(sorted(groups.items(), key=lambda kv: -len(kv[1]))[:MAX_GROUPS], first):
        ident = f"{tag}-{n}"
        d = af / ident
        d.mkdir(exist_ok=True)
        work = af / f"wt-{ident}"
        if git("worktree", "add", "-b", f"autofix/{ident}", str(work), base).returncode:
            continue
        prepare(work)
        item = {"id": ident, "cycle": tag, "kind": kind, "cases": cases[:MAX_CASES], "base": base, "dir": str(d),
                "worktree": str(work), "branch": f"autofix/{ident}", "status": "agent working",
                "started": time.time(), "reason": None, "commits": []}
        for m in item["cases"]:
            state.data["attempted"][m["seed"]] = ident
        items.append(item)
        state.data["items"].append(item)
    state.save()

    with concurrent.futures.ThreadPoolExecutor(args.agents) as pool:
        list(pool.map(lambda it: run_agent(it, args, traces, summary, state), items))
    for item in items:
        item["status"] = "waiting for the gate" if item["commits"] else "parked"
        if not item["commits"]:
            item["reason"] = "the agent made no commit" + (" (timed out)" if item["agent_exit"] == 124 else "")
    state.save()
    return items, base


def land(af, state, tag, items, base, traces):
    gate_dir = af / "gate"
    if not gate_dir.exists():
        git("worktree", "add", "--detach", str(gate_dir), base)
    prepare(gate_dir)
    merged = []
    baseline = list(state.data["baseline"][tag])
    for item in items:
        if not item["commits"]:
            continue
        item["status"] = "in the gate"
        state.save()
        reason = gate(item, gate_dir, traces, state, tag)
        # Move the branch to exactly the commits the gate tested; refuse if it moved meanwhile.
        if reason is None and git("merge", "--ff-only", item["tip"]).returncode:
            reason = "the branch changed while the gate ran"
        if reason is None:
            item["status"], item["reason"] = "merged", None
            state.data["baseline"][tag] = item["bad_after"]
            merged.append(item)
        else:
            item["status"], item["reason"] = "parked", reason
        item["finished"] = time.time()
        state.save()

    if merged:
        log = af / f"final-{tag}.log"
        env = dict(os.environ, PATH=f"{ROOT / '.venv/bin'}:{os.environ['PATH']}")
        ok = build(ROOT, log) and tests(ROOT, log) and sh(
            ["target/release/alphaarena", "check", "benchmarks/sts2/train.toml"], log=log, env=env) == 0
        if not ok:
            # Revert only what this run picked, newest first; other commits may have landed meanwhile.
            picked = [sha for item in reversed(merged) for sha in item["picked"]]
            reverted = git("revert", "--no-edit", *picked).returncode == 0
            if reverted:
                state.data["baseline"][tag] = baseline
            else:
                git("revert", "--abort")
            build(ROOT, log)
            for item in merged:
                item["status"] = "parked" if reverted else "merged, failing"
                item["reason"] = "the build or check failed after merging; " + (
                    "reverted" if reverted else "THE REVERT FAILED: the branch still holds these commits")
        else:
            subprocess.run(["pkill", "-INT", "-f", TRAIN])
        state.save()
    for item in items:
        git("worktree", "remove", "--force", item["worktree"])
    print(json.dumps({"cycle": tag, "items": [{k: i.get(k) for k in ("id", "kind", "status", "reason", "fixed")}
                                             for i in items]}))
    return 0


if __name__ == "__main__":
    sys.exit(main())
