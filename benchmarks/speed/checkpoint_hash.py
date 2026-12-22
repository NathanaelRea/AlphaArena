#!/usr/bin/env python3
"""Hash a checkpoint's weights, moving averages, optimizer state and random state, leaving out its
metadata (which holds wall-clock seconds, timestamps and the run directory), and print what in the metadata
differs between two checkpoints apart from those.

Usage: python3 benchmarks/speed/checkpoint_hash.py A.aa [B.aa]
Two runs trained alike print the same hash.
"""
import hashlib, json, struct, sys


def read(path):
    data = open(path, "rb").read()
    pos = 0

    def text():
        nonlocal pos
        (n,) = struct.unpack_from("<Q", data, pos)
        pos += 8 + n
        return data[pos - n:pos]

    head = [text(), text(), text()]
    metadata = json.loads(text())
    digest = hashlib.sha256(b"\0".join(head) + data[pos:]).hexdigest()
    return digest, metadata


def strip(metadata):
    metadata = json.loads(json.dumps(metadata))
    metadata.get("counters", {}).pop("seconds", None)
    for key in ("config", "recipe"):
        metadata.pop(key, None)
    for member in metadata.get("pool_members", []):
        member.pop("captured", None)
        for key in ("file", "origin", "source"):
            member.pop(key, None)
    return metadata


def main():
    rows = [read(path) for path in sys.argv[1:]]
    for path, (digest, _) in zip(sys.argv[1:], rows):
        print(digest, path)
    if len(rows) == 2:
        a, b = strip(rows[0][1]), strip(rows[1][1])
        print("same tensors:", rows[0][0] == rows[1][0])
        print("same metadata (without times, paths, config and recipe):", a == b)
        return 0 if rows[0][0] == rows[1][0] and a == b else 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
