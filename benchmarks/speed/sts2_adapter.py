"""Pipe adapter for the local v0.111.1 Ironclad timing pilot.

Requires the separately installed game and the local preview host. See sts2.md.
"""

from __future__ import annotations

import argparse
import json
import os
import struct
import sys
from pathlib import Path

import numpy as np

ROOT = Path(
    os.environ.get(
        "AA_STS2_ROOT", Path(__file__).resolve().parents[2] / "runs/sts2-pilot"
    )
)
PUBLIC = np.array([1, 6, 7, 8, 9, 10, 11, 12, 13, 16, 17, *range(24, 34)])
COMBATS = PUBLIC.tolist().index(12)
FRAME = struct.Struct("<7I")
MAGIC = 0x31464141


def request(seed):
    return {
        "mode": "run",
        "character": "IRONCLAD",
        "ascension": 10,
        "seed": f"AA{seed}",
        "obs_format": 28,
        "loop_cut": True,
        "stall_turns": 8,
        "route_summary": True,
        "privileged": True,
    }


def fields(prefix, n, **kw):
    return [{"name": prefix + str(i), "kind": "float", **kw} for i in range(n)]


def schema(actions, grouped=False):
    record = [
        {"name": "kind", "kind": "cat", "size": 24},
        {"name": "zone", "kind": "cat", "size": 24},
        {"name": "owner", "kind": "ref", "target": "record"},
        {"name": "aux", "kind": "float"},
        *fields("public", 22),
        *fields("hidden", 2, privileged=True),
    ]
    if grouped:
        record.extend(
            [{"name": "group", "kind": "float"}, {"name": "members", "kind": "float"}]
        )
    slots = [
        {"name": s, "target": "record", "optional": True} for s in ("source", "target")
    ]
    return {
        "protocol_version": 1,
        "game": "sts2_ironclad_a10",
        "game_version": "0.111.1",
        "capabilities": [],
        "name_lists": {"content": [f"c{i}" for i in range(2287)]},
        "entity_types": [
            {"name": "record", "capacity": 192, "names": "content", "fields": record},
            {"name": "state", "capacity": 1, "fields": fields("h", len(PUBLIC))},
        ],
        "action_fields": fields("preview", 14, hint_group="previews"),
        "action_types": [
            {"name": a.name.lower(), "names": "content", "slots": slots}
            for a in actions
        ],
        "max_actions": 96,
        "outcome": {"scalars": [{"name": "floor"}]},
        "settings": [],
    }


def token_groups(ti, ci):
    """Format 28. Keep every selectable item distinct, including pile cards.

    Use only public kind, zone, owner and candidate references. Each group
    label is one plus the first row in a pile or the index of its owner.
    Singletons use zero. A group size preserves multiplicity after averaging.
    """
    kinds = ti[:, 0].tolist()
    zones = ti[:, 2].tolist()
    owners = ti[:, 3].tolist()
    referenced = set(ci[:, 1:3].ravel().tolist())
    groups = [0] * len(kinds)
    piles = {}
    for i, kind in enumerate(kinds):
        if i in referenced:
            continue
        zone = zones[i]
        if kind == 4 and 4 <= zone <= 7:  # draw, discard, exhaust, deck
            groups[i] = piles.setdefault(zone, i + 1)
        elif kind == 5 and zone == 1:  # equipped relics
            groups[i] = piles.setdefault("relics", i + 1)
        elif kind in (3, 10, 15):  # powers, move previews and combat counters
            owner = owners[i]
            if 0 <= owner < len(kinds) and kinds[owner] == 2:
                groups[i] = groups[owner] = owner + 1
        elif kind == 16 and kinds[0] == 1:  # encounter pool and world state
            groups[i] = groups[0] = 1
    counts = np.bincount(groups, minlength=1)
    counts[0] = 1
    return groups, counts[groups]


def pack(obs, initial_wins, grouped=False):
    if obs.done:
        return FRAME.pack(MAGIC, FRAME.size, 2, 0, 0, 0, 0)
    ti, ci = obs.tok_ints, obs.cand_ints
    if obs.header[0] != 28 or len(ti) > 192 or not 0 < len(ci) <= 96:
        raise ValueError("unexpected observation size or format")
    if ((ti[:, 0] == 17) | (ti[:, 0] == 20)).any():
        raise ValueError("future-content records cannot enter the policy")
    features = np.empty((len(ti), 30 if grouped else 28), dtype="<f4")
    features[:, 0] = ti[:, 0]
    features[:, 1:4] = ti[:, 2:]
    features[:, 4:26] = obs.tok_feats[:, :22]
    features[:, 26:28] = obs.tok_priv
    if grouped:
        features[:, 28], features[:, 29] = token_groups(ti, ci)
    header = obs.header[PUBLIC].astype("<f4")
    # UiFlows.CombatsWon counts wins over the process lifetime. Do the
    # subtraction in integer space, without mutating the cached observation.
    header[COMBATS] = int(obs.header[12]) - initial_wins
    payload = b"".join(
        (
            ti[:, 1].tobytes(),
            features.tobytes(),
            bytes(4),
            header.tobytes(),
            ci[:, 0].tobytes(),
            ci[:, 3].tobytes(),
            ci[:, 1:3].tobytes(),
            obs.cand_feats[:, :14].tobytes(),
        )
    )
    return (
        FRAME.pack(MAGIC, FRAME.size + len(payload), 2, len(ci), 0, len(ti), 1)
        + payload
    )


def finish_resets(engine, pending, obs, wins, ids):
    """Wait for requested rows only. Also retain any other completed resets."""
    need = pending.intersection(ids)
    while need:
        for env, result in engine.recv_ready():
            if isinstance(result, Exception):
                raise result
            pending.remove(env)
            need.discard(env)
            obs[env] = result
            wins[env] = result.combats_won


class GameTrace:
    """One binary request/reply stream per actor, keyed by its first seed."""

    def __init__(self, directory: Path, mode: str, grouped: bool):
        self.directory = directory / ("grouped" if grouped else "raw")
        self.mode = mode
        self.stream = None

    def exchange(self, data, reply=None):
        op, n = struct.unpack_from("<II", data)
        if self.stream is None:
            if op != 3 or not n:
                raise ValueError("game trace must start with a reset")
            seed = struct.unpack_from("<Q", data, 8)[0]
            path = self.directory / f"{seed}.bin"
            if self.mode == "record":
                self.directory.mkdir(parents=True, exist_ok=True)
            self.stream = path.open("xb" if self.mode == "record" else "rb")
        f = self.stream
        if self.mode == "record":
            f.write(struct.pack("<II", len(data), len(reply)))
            f.write(data)
            f.write(reply)
            if op in (4, 6):
                f.flush()
            return reply
        where = f"{f.name} at byte {f.tell()}"
        header = f.read(8)
        if len(header) != 8:
            raise ValueError(f"missing game trace record in {where}")
        request_size, size = struct.unpack("<II", header)
        if request_size != len(data) or f.read(request_size) != data:
            raise ValueError(f"request mismatch in {where} (opcode {op})")
        if size > os.fstat(f.fileno()).st_size - f.tell():
            raise ValueError(f"truncated game trace in {where}")
        expected = f.read(size)
        if self.mode == "verify" and expected != reply:
            raise ValueError(f"game reply mismatch in {where} (opcode {op})")
        return expected

    def close(self):
        if self.stream is not None:
            self.stream.close()


def serve(grouped=False, async_reset=False, trace=None):
    os.environ["DOTNET_ROOT"] = str(ROOT / "sdk")
    os.environ.setdefault("DOTNET_TieredCompilation", "0")
    os.environ["STS2_HOST"] = "preview"
    sys.path.insert(0, str(ROOT / "iron/python"))
    from sts2env.env import VecEnv
    from sts2env.protocol import ActionKind

    src, dst = sys.stdin.buffer, sys.stdout.buffer
    engine = None
    size = 0
    obs = {}
    wins = {}
    pending = set()
    try:
        while h := src.read(4):
            data = src.read(struct.unpack("<I", h)[0])
            op = struct.unpack_from("<I", data)[0]
            reply = b""
            if op == 1:
                reply = json.dumps(schema(ActionKind, grouped)).encode()
            elif op == 2:
                size = struct.unpack_from("<I", data, 4)[0]
            elif op in (3, 4, 5, 6) and trace and trace.mode == "replay":
                reply = trace.exchange(data)
            elif op in (3, 4, 5, 6):
                n = struct.unpack_from("<I", data, 4)[0]
                if engine is None:
                    engine = VecEnv(size, log=sys.stderr, engine="csharp")
                ids = struct.unpack_from(f"<{n}i", data, 8 + 8 * n * (op == 3))
                if pending:
                    finish_resets(engine, pending, obs, wins, ids)
                if op == 3:
                    seeds = struct.unpack_from(f"<{n}Q", data, 8)
                    requests = {i: request(s) for i, s in zip(ids, seeds, strict=True)}
                    if async_reset:
                        for i, req in requests.items():
                            engine.send(i, dict(req, op="reset"))
                            pending.add(i)
                    else:
                        started = engine.reset_some(requests)
                        obs.update(started)
                        wins.update((i, o.combats_won) for i, o in started.items())
                if op in (4, 6):
                    actions = [None] * size
                    for i, a in zip(
                        ids, struct.unpack_from(f"<{n}i", data, 8 + 4 * n), strict=True
                    ):
                        actions[i] = a
                    stepped = engine.step(actions)
                    for i in ids:
                        obs[i] = stepped[i]
                    reply = b"".join(
                        struct.pack(
                            f"<{n}{dtype}", *(getattr(obs[i], attr) for i in ids)
                        )
                        for attr, dtype in (
                            ("done", "i"),
                            ("stuck", "i"),
                            ("victory", "f"),
                            ("floor", "f"),
                        )
                    )
                if op in (5, 6):
                    reply += struct.pack("<I", n) + b"".join(
                        pack(obs[i], wins[i], grouped) for i in ids
                    )
                if trace:
                    trace.exchange(data, reply)
            elif op not in (11, 14):
                raise ValueError(f"unsupported opcode {op}")
            dst.write(struct.pack("<II", len(reply) + 4, 0) + reply)
            dst.flush()
            if op == 14:
                break
    except BrokenPipeError:
        # An overlapped actor can be stopped with a reply in flight.
        # Redirect the buffered writer so its final flush cannot fail again.
        with open(os.devnull, "wb") as sink:
            os.dup2(sink.fileno(), dst.fileno())
    except (
        ValueError,
        OSError,
        RuntimeError,
        KeyError,
        IndexError,
        struct.error,
    ) as error:
        message = str(error).encode()
        dst.write(struct.pack("<II", len(message) + 4, 1) + message)
        dst.flush()
        raise
    finally:
        if trace:
            trace.close()
        if engine is not None:
            engine.close()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--group", action="store_true")
    parser.add_argument("--async-reset", action="store_true")
    modes = parser.add_mutually_exclusive_group()
    modes.add_argument("--record", type=Path, help="save game requests and replies")
    modes.add_argument(
        "--verify", type=Path, help="check live games against a recording"
    )
    modes.add_argument(
        "--replay", type=Path, help="replace games with recorded replies"
    )
    args = parser.parse_args()
    trace = None
    for mode in ("record", "verify", "replay"):
        directory = getattr(args, mode)
        if directory is not None:
            trace = GameTrace(directory, mode, args.group)
    serve(args.group, args.async_reset, trace)
