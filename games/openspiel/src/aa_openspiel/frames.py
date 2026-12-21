"""Frames (docs/protocol.md sections 3 and 7).

Inside the adapter a frame is the JSON form of section 7:

    {"to_play": int,
     "entities": {"<type>": {"ids": [int], "fields": [[float]]}},
     "actions": [{"type": "<name>", "id": int, "slots": [int x S], "fields": [float x G]}]}

`Layout` knows the schema's shapes and turns that into the binary form of section 3.1.
"""

from __future__ import annotations

import hashlib
import struct

MAGIC = 0x31464141  # "AAF1"


def empty_frame() -> dict:
    return {"to_play": 0, "entities": {}, "actions": []}


class Layout:
    def __init__(self, schema: dict):
        self.types = [
            (t["name"], t["capacity"], len(t["fields"]), [bool(f.get("privileged")) for f in t["fields"]])
            for t in schema["entity_types"]
        ]
        self.action_index = {a["name"]: i for i, a in enumerate(schema["action_types"])}
        self.n_slots = max((len(a["slots"]) for a in schema["action_types"]), default=0)
        self.n_action_fields = len(schema["action_fields"])
        self.max_actions = schema["max_actions"]

    def check(self, frame: dict) -> None:
        """Raises ValueError when a frame would break a schema limit (a game error, section 5.2)."""
        for name, capacity, width, _ in self.types:
            entity = frame["entities"].get(name)
            if entity is None:
                continue
            if len(entity["ids"]) > capacity:
                raise ValueError(f"{len(entity['ids'])} {name} entities exceed capacity {capacity}")
            if len(entity["fields"]) != len(entity["ids"]) or any(len(r) != width for r in entity["fields"]):
                raise ValueError(f"{name} fields do not match the schema")
        if len(frame["actions"]) > self.max_actions:
            raise ValueError(f"{len(frame['actions'])} actions exceed max_actions {self.max_actions}")

    def binary(self, frame: dict) -> bytes:
        counts, body = [], []
        for name, _, _, _ in self.types:
            entity = frame["entities"].get(name)
            n = len(entity["ids"]) if entity else 0
            counts.append(n)
            if n:
                flat = [x for row in entity["fields"] for x in row]
                body.append(struct.pack(f"<{n}i", *entity["ids"]))
                body.append(struct.pack(f"<{len(flat)}f", *flat))
        actions = frame["actions"]
        n = len(actions)
        if n:
            body.append(struct.pack(f"<{n}i", *(self.action_index[a["type"]] for a in actions)))
            body.append(struct.pack(f"<{n}i", *(a["id"] for a in actions)))
            slots = [s for a in actions for s in a["slots"]]
            fields = [x for a in actions for x in a["fields"]]
            body.append(struct.pack(f"<{len(slots)}i", *slots))
            body.append(struct.pack(f"<{len(fields)}f", *fields))
        payload = b"".join(body)
        length = 4 * (5 + len(counts)) + len(payload)
        header = struct.pack(f"<{5 + len(counts)}I", MAGIC, length, len(counts), n, frame["to_play"], *counts)
        return header + payload

    def batch(self, frames: list[dict]) -> bytes:
        return struct.pack("<I", len(frames)) + b"".join(self.binary(f) for f in frames)

    def public_bytes(self, frame: dict) -> bytes:
        """What the acting seat's policy sees: the frame with every privileged field zeroed."""
        public = {"to_play": frame["to_play"], "actions": frame["actions"], "entities": {}}
        for name, _, _, privileged in self.types:
            entity = frame["entities"].get(name)
            if entity:
                rows = [[0.0 if p else x for x, p in zip(row, privileged)] for row in entity["fields"]]
                public["entities"][name] = {"ids": entity["ids"], "fields": rows}
        return self.binary(public)


def key64(data: bytes) -> int:
    """A nonzero 64-bit key (0 is reserved for finished games)."""
    return int.from_bytes(hashlib.blake2b(data, digest_size=8).digest(), "little") or 1
