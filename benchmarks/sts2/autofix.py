#!/usr/bin/env python3
"""Fix the differences parity cycles find, unattended, behind a gate.

    python3 benchmarks/sts2/autofix.py PARITY_DIR AUTOFIX_DIR [--once] [--agents N] [--agent codex|claude]

Run from the repository root with AA_STS2_ROOT set. It keeps running until
AUTOFIX_DIR/STOP exists (with --once, until nothing is left to do) and tracks
every difference and every fix attempt in AUTOFIX_DIR/issues.db:

1. it records the differences of each new parity cycle; the two latest cycles
   are worked on, newest first;
2. it groups untried differences by cycle and kind and keeps up to `--agents`
   headless agents busy, one group each (at most 5 games), each in its own git
   worktree. A kind that an agent is already fixing, for any cycle, is held
   back until that fix has landed or been parked; the held games are then
   replayed on the current build and only those that still differ are handed
   out, so the same bug is not fixed twice;
3. it gates each agent's commits, one branch at a time, on a checkout of the
   current HEAD: they must apply, build, pass the adapter tests, fix at least
   one assigned game, and leave no game of the cycle newly different;
4. it fast-forwards the current branch to what passed, rebuilds, runs
   `alphaarena check` (a failure reverts the fix), and interrupts the trainer
   so train_loop.sh restarts it on the new build: once no other fix is on its
   way, or half an hour after the merge at the latest.

Fixes that fail the gate stay on their `autofix/...` branch and are listed as
parked in the database. Nothing is pushed.

Tables: `differences` (one row per cycle and game: open, assigned, fixed,
resolved = already matching when rechecked, tried = an agent failed on it,
expired = its cycle is no longer worked on), `issues` (one row per fix
attempt), `baselines` (the games of a cycle known to differ).
"""

import argparse
import collections
import concurrent.futures
import json
import os
import shutil
import sqlite3
import subprocess
import sys
import time
from pathlib import Path

ROOT = Path.cwd()
SHARDS = 8
MAX_CASES, AGENT_MINUTES = 5, 55
LIVE_CYCLES = 2      # cycles whose differences are still handed out
RECHECK = 15         # games of one group replayed before handing it out
RESTART_WITHIN = 30 * 60  # longest a merged fix waits for the trainer restart
FLIGHT = ("agent working", "waiting for the gate", "in the gate")
MOVED = "the branch changed while the gate ran"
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


class Store:
    """The issue database. Only the main thread writes to it."""

    def __init__(self, path):
        self.db = sqlite3.connect(path, isolation_level=None)
        self.db.executescript("""
            PRAGMA journal_mode=WAL;
            CREATE TABLE IF NOT EXISTS differences(
                cycle TEXT, seed TEXT, case_no INTEGER, character TEXT, ascension INTEGER, floor INTEGER,
                step INTEGER, field TEXT, game TEXT, rust TEXT, won INTEGER, status TEXT, issue TEXT,
                updated REAL, PRIMARY KEY(cycle, seed));
            CREATE TABLE IF NOT EXISTS issues(
                id TEXT PRIMARY KEY, cycle TEXT, kind TEXT, status TEXT, reason TEXT, started REAL,
                finished REAL, games INTEGER, fixed INTEGER, data TEXT);
            CREATE TABLE IF NOT EXISTS baselines(cycle TEXT PRIMARY KEY, seeds TEXT);
        """)

    def cycles(self):
        return [r[0] for r in self.db.execute("SELECT cycle FROM baselines")]

    def baseline(self, cycle):
        return set(json.loads(self.db.execute("SELECT seeds FROM baselines WHERE cycle=?", (cycle,)).fetchone()[0]))

    def set_baseline(self, cycle, seeds):
        self.db.execute("INSERT OR REPLACE INTO baselines VALUES(?,?)", (cycle, json.dumps(sorted(seeds))))

    def add_cycle(self, cycle, found):
        with self.db:
            for m in found:
                self.db.execute(
                    "INSERT OR IGNORE INTO differences VALUES(?,?,?,?,?,?,?,?,?,?,?,'open',NULL,?)",
                    (cycle, m["seed"], m["case"], m.get("character"), m.get("ascension"), m.get("floor"),
                     m.get("step"), m["field"], str(m.get("game")), str(m.get("rust")), int(bool(m.get("won"))),
                     time.time()))
            self.set_baseline(cycle, {m["seed"] for m in found})

    def mark(self, cycle, seeds, status, issue=None):
        self.db.executemany("UPDATE differences SET status=?, issue=COALESCE(?, issue), updated=? WHERE cycle=? AND seed=?",
                            [(status, issue, time.time(), cycle, s) for s in seeds])

    def expire(self, live):
        marks = ",".join("?" * len(live))
        self.db.execute(f"UPDATE differences SET status='expired', updated=? WHERE status='open' AND cycle NOT IN ({marks})",
                        (time.time(), *live))

    def open_groups(self, live):
        """Untried differences of the live cycles as {(cycle, kind): [case dicts]}, newest cycle first."""
        groups = collections.OrderedDict()
        for cycle in reversed(live):
            rows = self.db.execute(
                "SELECT field, case_no, seed, ascension, step, game, rust FROM differences "
                "WHERE cycle=? AND status='open' ORDER BY case_no", (cycle,)).fetchall()
            found = collections.defaultdict(list)
            for field, case, seed, ascension, step, game, rust in rows:
                found[field].append({"case": case, "seed": seed, "ascension": ascension, "step": step,
                                     "field": field, "game": game, "rust": rust})
            for kind, cases in sorted(found.items(), key=lambda kv: -len(kv[1])):
                groups[(cycle, kind)] = cases
        return groups

    def save(self, item):
        self.db.execute("INSERT OR REPLACE INTO issues VALUES(?,?,?,?,?,?,?,?,?,?)",
                        (item["id"], item["cycle"], item["kind"], item["status"], item.get("reason"),
                         item.get("started"), item.get("finished"), len(item["cases"]),
                         len(item.get("fixed", [])), json.dumps(item)))

    def items(self, where="1", args=()):
        return [json.loads(r[0]) for r in self.db.execute(f"SELECT data FROM issues WHERE {where} ORDER BY started", args)]

    def count(self, cycle):
        return self.db.execute("SELECT COUNT(*) FROM issues WHERE cycle=?", (cycle,)).fetchone()[0]

    def import_state(self, path, parity_dir):
        """Carry over the records of the JSON file this database replaced."""
        if not path.exists() or self.db.execute("SELECT COUNT(*) FROM issues").fetchone()[0]:
            return
        old = json.loads(path.read_text())
        for cycle, seeds in old["baseline"].items():
            summary = parity_dir / cycle / "summary.json"
            if summary.exists():
                self.add_cycle(cycle, json.loads(summary.read_text())["mismatches"])
            self.set_baseline(cycle, seeds)
        for item in old["items"]:
            self.save(item)
            fixed = set(item.get("fixed", [])) if item["status"] == "merged" else set()
            seeds = {m["seed"] for m in item["cases"]}
            self.mark(item["cycle"], fixed, "fixed", item["id"])
            self.mark(item["cycle"], seeds - fixed, "tried", item["id"])


def run_agent(item, args, traces, summary):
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


def gate(item, gate_dir, traces, baseline):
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
    new = bad - baseline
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


def alive(lock):
    try:
        pid = int(lock.read_text())
        return "autofix.py" in Path(f"/proc/{pid}/cmdline").read_text()
    except (OSError, ValueError):
        return False


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("parity_dir", type=Path)
    ap.add_argument("autofix_dir", type=Path)
    ap.add_argument("--tools", default=str(ROOT / "runs/sts2-train/tools"))
    ap.add_argument("--agents", type=int, default=5)
    ap.add_argument("--agent", choices=["codex", "claude"], default="codex", help="headless CLI that runs the fix")
    ap.add_argument("--model", default="gpt-6.3-astra", help="model for the codex agent")
    ap.add_argument("--once", action="store_true", help="exit when nothing is left to fix or gate")
    ap.add_argument("--regate", metavar="TAG", help="gate cycle TAG's parked fixes again, start no agents, and exit")
    args = ap.parse_args()
    args.parity_dir = args.parity_dir.resolve()
    af = args.autofix_dir.resolve()
    af.mkdir(parents=True, exist_ok=True)
    lock = af / "lock"
    if alive(lock):
        print("autofix is already running")
        return 0
    lock.write_text(str(os.getpid()))
    try:
        return Fixer(args, af).run()
    finally:
        lock.unlink(missing_ok=True)


class Fixer:
    def __init__(self, args, af):
        self.args, self.af = args, af
        self.store = Store(af / "issues.db")
        self.store.import_state(af / "state.json", args.parity_dir)
        self.pool = concurrent.futures.ThreadPoolExecutor(args.agents)
        self.running = {}                 # issue id -> (item, future)
        self.queue = collections.deque()  # issues waiting for the gate
        self.unreleased = None            # when the oldest fix the trainer has not picked up was merged
        self.skipped = {}                 # (cycle, seed) -> when its recheck last did not finish
        self.live = []

    def traces(self, cycle):
        return self.args.parity_dir / cycle / "selected.jsonl"

    def log(self, item):
        print(json.dumps({k: item.get(k) for k in ("id", "kind", "status", "reason", "fixed")}), flush=True)

    def run(self):
        self.recover()
        if self.args.regate:
            for item in self.store.items("cycle=? AND status='parked'", (self.args.regate,)):
                if item["commits"]:
                    self.enqueue(item)
        while True:
            stopping = (self.af / "STOP").exists()
            self.ingest()
            self.collect()
            started = 0 if stopping or self.args.regate else self.start()
            self.release()
            if self.queue:
                self.land(self.queue.popleft())
                continue
            if not self.running and (stopping or ((self.args.once or self.args.regate) and not started)):
                return 0
            time.sleep(20)

    def recover(self):
        """Pick up what an earlier process left in flight, and fixes the gate refused only because the branch moved."""
        for item in self.store.items(f"status IN ({','.join('?' * len(FLIGHT))})", FLIGHT):
            work = Path(item["worktree"])
            if work.exists():
                item["commits"] = git("rev-list", "--reverse", f"{item['base']}..HEAD", cwd=work).stdout.split()
            if item["commits"]:
                self.enqueue(item)
            else:
                self.park(item, "interrupted before the agent committed", retry=True)
        for item in self.store.items("status='parked' AND reason=?", (MOVED,)):
            if item["commits"] and self.traces(item["cycle"]).exists():
                item["regates"] = 0
                self.enqueue(item)

    def ingest(self):
        history = [json.loads(line) for line in open(self.args.parity_dir / "history.jsonl") if line.strip()]
        tags = [h["tag"] for h in history]
        known = set(self.store.cycles())
        for tag in tags[-LIVE_CYCLES:]:
            summary = self.args.parity_dir / tag / "summary.json"
            if tag not in known and summary.exists():
                self.store.add_cycle(tag, json.loads(summary.read_text())["mismatches"])
        self.live = [t for t in tags[-LIVE_CYCLES:] if self.traces(t).exists()]
        if self.live:
            self.store.expire(self.live)

    def enqueue(self, item):
        item["status"], item["reason"] = "waiting for the gate", None
        self.store.save(item)
        self.queue.append(item)

    def park(self, item, reason, retry=False):
        """Park an attempt. Its games count as tried, unless the agent never got a fair go at them."""
        item["status"], item["reason"], item["finished"] = "parked", reason, time.time()
        self.store.save(item)
        self.store.mark(item["cycle"], [m["seed"] for m in item["cases"]], "open" if retry else "tried", item["id"])
        git("worktree", "remove", "--force", item["worktree"])
        self.log(item)

    def collect(self):
        for ident, (item, future) in list(self.running.items()):
            if not future.done():
                continue
            del self.running[ident]
            if future.exception():
                self.park(item, f"the agent could not be run ({future.exception()})", retry=True)
            elif item["commits"]:
                self.enqueue(item)
            else:
                self.park(item, "the agent made no commit" + (" (timed out)" if item["agent_exit"] == 124 else ""))

    def start(self):
        """Hand untried groups to free agents; returns how many were started."""
        started = 0
        busy = {item["kind"] for item in self.store.items(f"status IN ({','.join('?' * len(FLIGHT))})", FLIGHT)}
        for (cycle, kind), cases in self.store.open_groups(self.live).items():
            if len(self.running) >= self.args.agents:
                break
            if kind in busy:
                continue
            # Replay before handing out: a fix that landed since may already cover these games.
            now = time.time()
            cases = [m for m in cases if now - self.skipped.get((cycle, m["seed"]), 0) > 1800][:RECHECK]
            if not cases:
                continue
            result = verify(ROOT, self.traces(cycle), self.af / f"recheck-{cycle}", [m["case"] for m in cases])
            if result is None:
                for m in cases:
                    self.skipped[(cycle, m["seed"])] = now
                continue
            bad, incomplete = result
            self.store.mark(cycle, [m["seed"] for m in cases if m["seed"] not in bad | incomplete], "resolved")
            for m in cases:
                if m["seed"] in incomplete:
                    self.skipped[(cycle, m["seed"])] = now
            cases = [m for m in cases if m["seed"] in bad][:MAX_CASES]
            if not cases:
                continue
            base = git("rev-parse", "HEAD").stdout.strip()
            ident = f"{cycle}-{self.store.count(cycle)}"  # numbered on, so parked branches are kept
            d, work = self.af / ident, self.af / f"wt-{ident}"
            d.mkdir(exist_ok=True)
            if git("worktree", "add", "-b", f"autofix/{ident}", str(work), base).returncode:
                print(f"{ident}: could not create its worktree", flush=True)
                continue
            prepare(work)
            item = {"id": ident, "cycle": cycle, "kind": kind, "cases": cases, "base": base, "dir": str(d),
                    "worktree": str(work), "branch": f"autofix/{ident}", "status": "agent working",
                    "started": time.time(), "reason": None, "commits": []}
            self.store.save(item)
            self.store.mark(cycle, [m["seed"] for m in cases], "assigned", ident)
            summary = self.args.parity_dir / cycle / "summary.json"
            self.running[ident] = (item, self.pool.submit(run_agent, item, self.args, self.traces(cycle), summary))
            busy.add(kind)
            started += 1
        return started

    def land(self, item):
        gate_dir = self.af / "gate"
        if not gate_dir.exists():
            git("worktree", "add", "--detach", str(gate_dir), "HEAD")
        prepare(gate_dir)
        item["status"] = "in the gate"
        self.store.save(item)
        cycle = item["cycle"]
        baseline = self.store.baseline(cycle)
        reason = gate(item, gate_dir, self.traces(cycle), baseline)
        # Move the branch to exactly the commits the gate tested; if it moved meanwhile, gate again.
        if reason is None and git("merge", "--ff-only", item["tip"]).returncode:
            if item.get("regates", 0) < 3:
                item["regates"] = item.get("regates", 0) + 1
                return self.enqueue(item)
            reason = MOVED
        if reason is None:
            reason = self.build_here(item)
        if reason is not None:
            return self.park(item, reason)
        item["status"], item["reason"], item["finished"] = "merged", None, time.time()
        self.store.save(item)
        self.store.set_baseline(cycle, item["bad_after"])
        seeds = {m["seed"] for m in item["cases"]}
        self.store.mark(cycle, item["fixed"], "fixed", item["id"])
        self.store.mark(cycle, seeds - set(item["fixed"]), "tried", item["id"])
        self.unreleased = self.unreleased or time.time()
        git("worktree", "remove", "--force", item["worktree"])
        self.log(item)

    def build_here(self, item):
        """Rebuild and check the checkout the trainer runs from; a failure reverts the fix."""
        log = self.af / f"final-{item['id']}.log"
        env = dict(os.environ, PATH=f"{ROOT / '.venv/bin'}:{os.environ['PATH']}")
        if build(ROOT, log) and tests(ROOT, log) and sh(
                ["target/release/alphaarena", "check", "benchmarks/sts2/train.toml"], log=log, env=env) == 0:
            return None
        # Revert only this fix's commits, newest first; other commits may have landed meanwhile.
        reverted = git("revert", "--no-edit", *item["picked"]).returncode == 0
        if not reverted:
            git("revert", "--abort")
        build(ROOT, log)
        return "the build or check failed after merging; " + (
            "reverted" if reverted else "THE REVERT FAILED: the branch still holds these commits")

    def release(self):
        """Restart the trainer on the new build once no fix is on its way, or after RESTART_WITHIN at the latest."""
        idle = not self.queue and not self.running
        if self.unreleased and (idle or time.time() - self.unreleased > RESTART_WITHIN):
            subprocess.run(["pkill", "-INT", "-f", TRAIN])
            self.unreleased = None


if __name__ == "__main__":
    sys.exit(main())
