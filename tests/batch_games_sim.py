"""A small single-player pipe simulator for tests/batch_games.mojo.

Each game lasts a few decisions that depend on its seed and its `level` setting. Some seeds fail on
their third step. Every request's opcode and environment count go to the log file named on the
command line, so the test can see which calls arrived grouped.
"""

import json
import struct
import sys

MAGIC = 0x31464141
SCHEMA = {
    "protocol_version": 1,
    "game": "batch_games_fixture",
    "game_version": "1",
    "capabilities": [],
    "name_lists": {},
    "entity_types": [
        {
            "name": "state",
            "capacity": 1,
            "fields": [
                {"name": name, "kind": "float"} for name in ("turn", "total", "level")
            ],
        }
    ],
    "action_fields": [{"name": "weight", "kind": "float"}],
    "action_types": [{"name": "move", "slots": []}],
    "max_actions": 3,
    "outcome": {"scalars": [{"name": "total"}]},
    "settings": [{"name": "level", "kind": "int", "min": 0, "max": 3, "default": 0}],
}


class Game:
    def __init__(self, seed, level):
        self.seed = seed
        self.level = level
        self.turn = 0
        self.total = seed % 97
        self.length = 3 + (seed * 7 + level) % 6
        self.done = False
        self.error = ""

    def step(self, action):
        """Returns done, status, score and the outcome scalar."""
        if self.done:
            return self.fail("step on a finished game")
        if not 0 <= action < 3:
            return self.fail(f"invalid action {action}")
        if self.seed % 5 == 2 and self.turn == 2:
            return self.fail(f"fixture failure for seed {self.seed}")
        self.total = (self.total * 31 + action + 1 + self.level) % 1009
        self.turn += 1
        if self.turn < self.length:
            return 0, 0, 0.0, 0.0
        self.done = True
        return 1, 0, float(self.total % 2), float(self.total)

    def fail(self, message):
        self.done = True
        self.error = message
        return 1, -1, 0.0, 0.0

    def frame(self):
        if self.done:
            return struct.pack("<6I", MAGIC, 24, 1, 0, 0, 0)
        actions = 3
        body = struct.pack("<i3f", 0, self.turn, self.total, self.level)
        body += struct.pack(f"<{actions}i", *[0] * actions)
        body += struct.pack(f"<{actions}i", *[0] * actions)
        body += struct.pack(
            f"<{actions}f", *[(self.total + i) % 5 for i in range(actions)]
        )
        return struct.pack("<6I", MAGIC, 24 + len(body), 1, actions, 0, 1) + body


def serve(log):
    source, sink = sys.stdin.buffer, sys.stdout.buffer
    games = {}
    size = 0
    while header := source.read(4):
        data = source.read(struct.unpack("<I", header)[0])
        op = struct.unpack_from("<I", data)[0]
        reply, status = b"", 0
        try:
            if op == 1:
                reply = json.dumps(SCHEMA).encode()
            elif op == 2:
                size = struct.unpack_from("<I", data, 4)[0]
                games = {}
            elif op in (3, 4, 5):
                n = struct.unpack_from("<I", data, 4)[0]
                log.write(f"{op} {n}\n")
                log.flush()
                ids = struct.unpack_from(f"<{n}i", data, 8 + 8 * n * (op == 3))
                if any(not 0 <= env < size for env in ids) or len(set(ids)) != n:
                    raise ValueError("bad environment ids")
                if op == 3:
                    seeds = struct.unpack_from(f"<{n}Q", data, 8)
                    settings = json.loads(data[8 + 12 * n :] or b"{}")
                    if set(settings) - {"level"}:
                        raise ValueError("unknown setting")
                    for env, seed in zip(ids, seeds):
                        games[env] = Game(seed, settings.get("level", 0))
                elif op == 4:
                    actions = struct.unpack_from(f"<{n}i", data, 8 + 4 * n)
                    rows = [
                        games[env].step(action) for env, action in zip(ids, actions)
                    ]
                    reply = struct.pack(f"<{n}i", *[row[0] for row in rows])
                    reply += struct.pack(f"<{n}i", *[row[1] for row in rows])
                    reply += struct.pack(f"<{n}f", *[row[2] for row in rows])
                    reply += struct.pack(f"<{n}f", *[row[3] for row in rows])
                else:
                    reply = struct.pack("<I", n) + b"".join(
                        games[env].frame() for env in ids
                    )
            elif op == 11:
                env = struct.unpack_from("<i", data, 4)[0]
                reply = games[env].error.encode() if env in games else b""
            elif op != 14:
                raise ValueError(f"unsupported opcode {op}")
        except (
            ValueError,
            IndexError,
            KeyError,
            struct.error,
        ) as error:  # A call error: the reply carries the message.
            reply, status = str(error).encode(), 1
        sink.write(struct.pack("<II", len(reply) + 4, status) + reply)
        sink.flush()
        if op == 14:
            break


if __name__ == "__main__":
    with open(sys.argv[1], "w") as log:
        serve(log)
