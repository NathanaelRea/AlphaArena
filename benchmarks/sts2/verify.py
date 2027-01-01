"""Compare the native simulator with a local format-28 headless host, decision by decision."""

import argparse
import gzip
import hashlib
import itertools
import json
import os
import struct
import subprocess
import sys
from contextlib import ExitStack, contextmanager
from pathlib import Path

import normalization as diff
from cases import PlayCards, policy, variations

HERE = Path(__file__).resolve().parent
RUNS = HERE.parents[1] / "runs"

HEADER = struct.Struct("<34i")
BOSSES = ("TEST_SUBJECT_BOSS", "AEONGLASS_BOSS", "QUEEN_BOSS")


@contextmanager
def process(*command):
    with subprocess.Popen(
        command, stdin=subprocess.PIPE, stdout=subprocess.PIPE
    ) as proc:
        try:
            yield proc
        finally:
            proc.stdin.close()
            try:
                proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                proc.kill()


def report_game(proc):
    """Report the DLL actually mapped by .NET, including resolved Steam symlinks."""
    maps = Path(f"/proc/{proc.pid}/maps")
    if not maps.is_file():
        print("Cannot identify the loaded assembly without /proc", file=sys.stderr)
        return
    paths = {
        Path(line.split(maxsplit=5)[-1])
        for line in maps.read_text().splitlines()
        if line.lower().endswith("/sts2.dll")
    }
    if len(paths) != 1:
        raise RuntimeError(f"expected a single mapped sts2.dll, found {paths}")
    assembly = paths.pop()
    metadata = assembly.parent.parent / "release_info.json"
    info = json.loads(metadata.read_text()) if metadata.exists() else {}
    with assembly.open("rb") as stream:
        digest = hashlib.file_digest(stream, "sha256").hexdigest()
    print(
        json.dumps(
            {
                "assembly": str(assembly),
                "sha256": digest,
                "version": info.get("version"),
                "commit": info.get("commit"),
            }
        ),
        file=sys.stderr,
        flush=True,
    )


def send(proc, **request):
    proc.stdin.write((json.dumps(request) + "\n").encode())
    proc.stdin.flush()


def host(proc, **request):
    send(proc, **request)
    (length,) = struct.unpack("<i", proc.stdout.read(4))
    if not 0 < length <= 64 * 1024 * 1024:
        raise RuntimeError(f"unexpected host message size {length}")
    reply = proc.stdout.read(length)
    if len(reply) != length:
        raise RuntimeError("truncated host reply")
    if reply.startswith(b"\xff" * 4):
        raise RuntimeError(reply[4:].decode(errors="replace"))
    return reply


def pairs():
    # Survive both fights even with a policy that always takes the first action.
    for first, second in itertools.permutations(BOSSES, 2):
        yield {
            "character": "IRONCLAD",
            "ascension": 10,
            "act": 2,
            "seed": "PAIR",
            "room": "Boss",
            "encounter": first,
            "next_encounter": second,
            "hp": 4000,
            "max_hp": 5000,
            "deck": [{"id": "BLUDGEON", "upgrades": 1}] * 6,
            "relics": ["PANTOGRAPH", "PEN_NIB"],
            "potions": ["STRENGTH_POTION"],
        }


def replay_specs(cs, directory):
    for path in sorted(directory.glob("*.gz")):
        with gzip.open(path) as stream:
            run = json.loads(next(stream))
            bosses = [
                c for c in run["combats"] if c["act"] == 2 and c["room"] == "Boss"
            ]
            if not bosses:
                continue
            data = host(
                cs,
                op="reset",
                mode="run",
                character="IRONCLAD",
                ascension=10,
                seed=run["seed"],
                obs_format=28,
                loop_cut=True,
                stall_turns=20,
                route_summary=True,
                privileged=True,
            )
            for line in stream:
                h = HEADER.unpack_from(data)
                if (
                    h[1] == 11 and h[7] == bosses[0]["floor"] - 1
                ):  # map before first boss
                    snapshot = json.loads(host(cs, op="player"))["snapshot"]
                    yield {
                        "character": "IRONCLAD",
                        "ascension": 10,
                        "act": 2,
                        "seed": run["seed"],
                        "room": "Boss",
                        "encounter": bosses[0]["encounter"],
                        "next_encounter": bosses[1]["encounter"]
                        if len(bosses) > 1
                        else "",
                        "player_snapshot": snapshot,
                    }
                    break
                data = host(cs, op="step", action=json.loads(line)["a"])
            else:
                raise RuntimeError(f"could not reach the recorded boss map in {path}")


def forms(ti, tf, width, private=None):
    # Format 11 moved the last two Test Subject values into critic-only fields.
    split = private is not None and width == 26
    return [
        list(tf[i * width : i * width + 3]) + private[2 * i : 2 * i + 2]
        if split
        else list(tf[i * width : i * width + 5])
        for i in range(len(ti) // 5)
        if ti[5 * i] == 15 and ti[5 * i + 2] == 2 and tf[i * width] == 1
    ]


def canonical_pair(reference, result, running):
    if not running:
        return diff.canon_cs(reference), diff.canon_rs(result)
    state = result["state"]
    if reference["decision"] == "GameOver" or state["decision"] == "GameOver":
        # Outcome, floor and HP are checked in the shared header below.
        return {"decision": reference["decision"]}, {"decision": state["decision"]}
    if reference.get("in_combat"):
        if not state.get("combat"):
            return {"combat": True}, {"combat": False}
        return diff.canon_cs(reference), diff.canon_rs(
            {**result, "state": state["combat"]}
        )
    if state.get("combat") and state["decision"] in ("Combat", "CardSelect"):
        return {"combat": False}, {"combat": True}
    return diff.canon_run_cs(reference), diff.canon_run_rs(
        state, result["actions"]
    )


def compare(cs, rust, spec, limit, controlled, first, rng, totals, running=False):
    request = {"op": "reset", "spec": spec}
    recorded = spec.get("actions")
    if running:
        request = {
            "op": "reset",
            "mode": "run",
            "seed": spec["seed"],
            "ascension": spec.get("ascension", 10),
            "character": spec.get("character", "IRONCLAD"),
        }
        data = host(
            cs,
            obs_format=28,
            privileged=True,
            route_summary=True,
            **request,
        )
    else:
        data = host(cs, mode="combat", obs_format=28, privileged=True, **request)
    if first:
        report_game(cs)
    for step in range(limit):
        send(rust, **request)
        result = json.loads(rust.stdout.readline())
        if not result["ok"]:
            return step, ("engine", result["error"])
        h = HEADER.unpack_from(data)
        if h[0] == 28 and h[15] and recorded is not None:
            # The host cannot present this decision. Nothing later is comparable.
            totals["unsupported"] = totals.get("unsupported", 0) + 1
            print(
                json.dumps(
                    {
                        "unsupported": spec.get("seed"),
                        "step": step,
                        "decision": result["state"].get("decision"),
                        "actions": result.get("actions", [])[:4],
                    }
                ),
                flush=True,
            )
            return step + 1, None
        if h[0] != 28 or h[15]:
            raise RuntimeError(f"unexpected host format or decision {h}")
        reference = json.loads(host(cs, op="state"))
        if (
            recorded is not None
            and result["state"]["decision"] == "GameOver"
            and result["header"][5]
        ):
            # After the last boss the game still walks through a reward screen
            # and the closing event, one forced step each, before it reports the
            # victory. The engine ends the run at the kill.
            for _ in range(6):
                if h[4] or h[3] != 1:
                    break
                data = host(cs, op="step", action=0)
                h = HEADER.unpack_from(data)
                reference = json.loads(host(cs, op="state"))
        a, b = canonical_pair(reference, result, running)
        if reference.get("in_combat") and "player" in b:
            # The upstream comparison ignores empty slots and automatic potions.
            a["player"]["belt"] = reference["player"]["potions"]
            b["player"]["belt"] = result["belt"]
        mismatch = diff.first_diff(a, b)
        if mismatch:
            return step, mismatch
        if a.get("choices") != b.get("choices"):
            return step, ("action order", a.get("choices"), b.get("choices"))
        if not step:
            prior_wins = h[12]  # The reference host counts victories across resets.
        # Shared decision, player, campaign and boss fields. Format-specific
        # sizes, process counters and speculative hand previews are excluded.
        for i in (1, *range(3, 14), 15, 16, 17, *range(23, 29)):
            if running and h[4] and not h[5] and i in (24, 25):
                continue  # the host clears the boss in progress after a defeat
            if recorded is not None and h[4] and h[5] and i in (8, 13):
                continue  # the host zeroes HP and counts the closing steps
            expected = h[i] - (prior_wins if i == 12 else 0)
            if expected != result["header"][i]:
                return step, (f"header[{i}]", expected, result["header"][i])
        n = h[2]
        ti = struct.unpack_from(f"<{n * 5}i", data, HEADER.size)
        tf = struct.unpack_from(f"<{n * 22}f", data, HEADER.size + 20 * n)
        expected = forms(ti, tf, 22)
        width = 26 if result["header"][0] == 11 else 20
        actual = forms(result["ti"], result["tf"], width, result["tp"])
        if expected != actual:
            return step, ("forms", expected, actual)
        if h[4]:
            if controlled and (not h[5] or h[23] != 1):
                raise RuntimeError("controlled case did not defeat both bosses")
            totals["terminal"] += 1
            totals["second_fight"] += int(h[23] == 1)
            totals["victories"] += h[5]
            return step + 1, None
        if limit == 1:
            return 1, None
        if step + 1 == limit:
            break
        action = 0
        if recorded is not None:
            if step == len(recorded):
                return step + 1, None  # the training stall rule ended this game
            action = recorded[step]
            if action >= h[3]:
                # An engine fix changed this game after the recording.
                totals["outdated"] = totals.get("outdated", 0) + 1
                print(json.dumps({"outdated": spec.get("seed"), "step": step}), flush=True)
                return step + 1, None
        elif isinstance(rng, PlayCards):
            action = rng.choose(a["choices"])
        elif rng:
            action = rng.randrange(h[3])
        request = {"op": "step", "action": action}
        data = host(cs, **request)
    return limit, ("step limit", limit)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    cases = parser.add_mutually_exclusive_group()
    cases.add_argument("--exam", type=Path, help="AlphaDefect combat exam JSON")
    cases.add_argument(
        "--replays", type=Path, help="Ironclad A10 pilot replay directory"
    )
    cases.add_argument(
        "--runs", type=int, help="compare full A10 Ironclad runs from AA0 onward"
    )
    cases.add_argument(
        "--traces",
        type=Path,
        nargs="+",
        help="replay runs recorded with AA_STS2_TRACE (JSON lines)",
    )
    parser.add_argument(
        "--min-floor", type=int, default=0, help="skip traces ending below this floor"
    )
    parser.add_argument(
        "--suite",
        choices=("exam", "regression", "fresh", "stress", "matrix"),
        default="exam",
        help="which cases to derive from --exam",
    )
    parser.add_argument(
        "--case",
        type=int,
        action="append",
        help="only run this zero-based case (repeatable)",
    )
    parser.add_argument(
        "--shards", type=int, default=1, help="split a suite into independent parts"
    )
    parser.add_argument(
        "--shard", type=int, default=0, help="zero-based part to execute"
    )
    parser.add_argument("--max-steps", type=int, default=2000)
    parser.add_argument("--openings-only", action="store_true")
    parser.add_argument(
        "--action-seed",
        type=int,
        help="sample legal actions instead of choosing index zero",
    )
    parser.add_argument(
        "--pilot", type=Path, default=os.getenv("AA_STS2_ROOT", RUNS / "sts2-pilot")
    )
    parser.add_argument("--binary", type=Path, default=HERE / "target/release/aa-sts2")
    args = parser.parse_args()
    if args.suite != "exam" and not args.exam:
        parser.error("--suite needs --exam")
    if not 0 <= args.shard < args.shards or args.max_steps < 2:
        parser.error("expected 0 <= shard < shards and max-steps >= 2")
    selected = set(args.case or [])
    if any(i < 0 or i % args.shards != args.shard for i in selected):
        parser.error("case indices must be nonnegative and belong to this shard")
    dll = args.pilot / "preview/Sts2Headless/bin/Release/net9.0/Sts2Headless.dll"
    matched = count = positions = 0
    totals = {"terminal": 0, "second_fight": 0, "victories": 0}
    with ExitStack() as stack:
        cs = stack.enter_context(process(args.pilot / "sdk/dotnet", dll, "serve"))
        rust = stack.enter_context(process(args.binary, "--probe"))
        specs = pairs()
        if args.exam:
            specs = variations(json.loads(args.exam.read_text())["items"], args.suite)
        if args.runs is not None:
            specs = ({"seed": f"AA{i}"} for i in range(args.runs))
        if args.replays:
            specs = replay_specs(cs, args.replays)
        if args.traces:
            specs = [
                trace
                for path in args.traces
                for trace in map(json.loads, path.read_text().splitlines())
                if trace["floor"] >= args.min_floor
            ]
        for i, spec in enumerate(specs):
            if i % args.shards != args.shard or (selected and i not in selected):
                continue
            finished = totals["terminal"]
            try:
                steps, mismatch = compare(
                    cs,
                    rust,
                    spec,
                    1 if args.openings_only else args.max_steps,
                    not (args.exam or args.replays or args.runs or args.traces)
                    and args.action_seed is None,
                    first=count == 0,
                    totals=totals,
                    rng=policy(args.suite, i, args.action_seed),
                    running=args.runs is not None or bool(args.traces),
                )
            except (struct.error, RuntimeError, BrokenPipeError):
                if not args.traces:
                    raise
                # The game host died mid-run. Record it and carry on with a new host.
                totals["host_crashed"] = totals.get("host_crashed", 0) + 1
                print(json.dumps({"host_crashed": i, "seed": spec.get("seed")}), flush=True)
                steps, mismatch = 0, None
                rust.kill()
                rust = stack.enter_context(process(args.binary, "--probe"))
            if mismatch and args.traces:
                # A host that has already played other runs sometimes presents a
                # reward screen wrongly. Only a mismatch that repeats on a fresh
                # host is real.
                cs.kill()
                cs = stack.enter_context(
                    process(args.pilot / "sdk/dotnet", dll, "serve")
                )
                scratch = dict(totals)
                steps2, again = compare(
                    cs,
                    rust,
                    spec,
                    args.max_steps,
                    False,
                    first=False,
                    totals=scratch,
                    rng=policy(args.suite, i, args.action_seed),
                    running=True,
                )
                if again != mismatch or steps2 != steps:
                    totals["retried"] = totals.get("retried", 0) + 1
                    for key in ("terminal", "victories", "outdated", "unsupported"):
                        if key in scratch:
                            totals[key] = scratch[key]
                    steps, mismatch = steps2, again
                finished = totals["terminal"]
            count += 1
            positions += steps
            if totals["terminal"] == finished:
                # The host keeps pending work from a run that stops early.
                cs.kill()
                cs = stack.enter_context(
                    process(args.pilot / "sdk/dotnet", dll, "serve")
                )
            if mismatch:
                print(
                    json.dumps(
                        {
                            "case": i,
                            "step": steps,
                            "seed": spec["seed"],
                            "ascension": spec.get("ascension"),
                            "character": spec.get("character", "IRONCLAD"),
                            "floor": spec.get("floor"),
                            "encounter": spec.get("encounter"),
                            "difference": mismatch,
                        }
                    ),
                    flush=True,
                )
            else:
                matched += 1
    if selected and len(selected) != count:
        parser.error("requested case index out of range")
    if not count:
        parser.error("no eligible cases")
    print(
        json.dumps(
            {
                "matched": matched,
                "cases": count,
                "matched_positions": positions,
                **totals,
            }
        )
    )
    return int(matched != count)


if __name__ == "__main__":
    sys.exit(main())
