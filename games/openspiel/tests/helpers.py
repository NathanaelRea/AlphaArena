"""Shared test helpers: a frame validator (docs/protocol.md section 3.2) and a wire client."""

from __future__ import annotations

import math
import os
import random
import struct
import subprocess

ADAPTER = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
ROOT = os.path.dirname(os.path.dirname(ADAPTER))
RUN = os.path.join(ADAPTER, "run")
GAMES = ["kuhn_poker", "leduc_poker", "othello", "checkers", "blackjack"]


def validate_frame(schema: dict, frame: dict) -> None:
    """Raises AssertionError unless `frame` is a valid frame of a running game."""
    players = schema.get("players", {"max": 1})["max"]
    assert 0 <= frame["to_play"] < players
    lists = schema["name_lists"]
    counts = {}
    for kind in schema["entity_types"]:
        entity = frame["entities"].get(kind["name"], {"ids": [], "fields": []})
        counts[kind["name"]] = len(entity["ids"])
        assert len(entity["ids"]) <= kind["capacity"], kind["name"]
        assert len(entity["fields"]) == len(entity["ids"])
        limit = len(lists[kind["names"]]) if kind.get("names") else 1
        assert all(0 <= i < limit for i in entity["ids"]), kind["name"]
    assert set(frame["entities"]) <= set(counts)
    for kind in schema["entity_types"]:
        for row in frame["entities"].get(kind["name"], {"fields": []})["fields"]:
            assert len(row) == len(kind["fields"])
            for value, field in zip(row, kind["fields"]):
                where = f"{kind['name']}.{field['name']} = {value}"
                assert math.isfinite(value), where
                if field["kind"] == "bool":
                    assert value in (0, 1), where
                elif field["kind"] == "cat":
                    size = field["size"] if "size" in field else len(lists[field["names"]])
                    assert value == int(value) and 0 <= value < size, where
    types = {a["name"]: a for a in schema["action_types"]}
    n_slots = max(len(a["slots"]) for a in schema["action_types"])
    assert 1 <= len(frame["actions"]) <= schema["max_actions"]
    for act in frame["actions"]:
        kind = types[act["type"]]
        limit = len(lists[kind["names"]]) if kind.get("names") else 1
        assert 0 <= act["id"] < limit
        assert len(act["slots"]) == n_slots and len(act["fields"]) == len(schema["action_fields"])
        for i, slot in enumerate(act["slots"]):
            if i < len(kind["slots"]):
                assert 0 <= slot < counts[kind["slots"][i]["target"]], act
            else:
                assert slot == -1


def playout(sim, seed: int, env: int = 0, choose=None, on_frame=None):
    """Plays one game with random legal actions (or `choose(frame, rng)`); returns the frames'
    bytes and the final (scores, scalars)."""
    rng = random.Random(seed)
    sim.reset_many([env], [seed])
    frames = []
    while True:
        frame = sim.frame(env)
        frames.append(sim.layout.binary(frame))
        if on_frame:
            on_frame(frame)
        action = choose(frame, rng) if choose else rng.randrange(len(frame["actions"]))
        done, status, scores, scalars = sim.step_many([env], [action])
        assert status == [0], sim.last_error(env)
        if done[0]:
            return frames, (scores[0], scalars[0])


class Client:
    """Speaks docs/protocol.md section 6 to an adapter process on its stdin/stdout."""

    def __init__(self, *args: str):
        self.process = subprocess.Popen([RUN, "--stdio", *args], stdin=subprocess.PIPE, stdout=subprocess.PIPE)

    def call(self, opcode: int, payload: bytes = b"") -> tuple[int, bytes]:
        self.process.stdin.write(struct.pack("<II", 4 + len(payload), opcode) + payload)
        self.process.stdin.flush()
        length, status = struct.unpack("<II", self.process.stdout.read(8))
        return status, self.process.stdout.read(length - 4)

    def ok(self, opcode: int, payload: bytes = b"") -> bytes:
        status, body = self.call(opcode, payload)
        assert status == 0, body.decode()
        return body

    def kill(self) -> None:
        """Cleanup for a test that did not close the connection itself."""
        if self.process.poll() is None:
            self.process.kill()
        for stream in (self.process.stdin, self.process.stdout):
            if not stream.closed:
                stream.close()
        self.process.wait()

    def close(self) -> int:
        self.ok(14)
        self.process.stdin.close()
        self.process.stdout.close()
        return self.process.wait(timeout=20)


def ids(*values: int) -> bytes:
    return struct.pack(f"<I{len(values)}i", len(values), *values)
