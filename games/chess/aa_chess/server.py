"""Out-of-process server (docs/protocol.md section 6) over stdin/stdout or a Unix socket.

Request: u32 length (of what follows), u32 opcode, payload. Response: u32 length, u32 status
(0 ok, 1 error with a UTF-8 message), payload. Little-endian.
"""

from __future__ import annotations

import os
import socket
import struct
import sys
import threading

from .schema import SCHEMA_JSON
from .sim import Sim

(SCHEMA, NEW, RESET, STEP, ENCODE, STEP_ENCODE, SNAPSHOT, RESTORE, RELEASE, REFERENCE, LAST_ERROR,
 DESCRIBE, ENCODE_JSON, CLOSE, SAMPLE, STATE_KEYS, OBSERVATION_KEYS, PROOF, HEURISTIC) = range(1, 20)


class Payload:
    def __init__(self, data: bytes):
        self.data = data
        self.pos = 0

    def take(self, fmt: str, n: int = 1) -> tuple:
        size = struct.calcsize("<" + fmt) * n
        if self.pos + size > len(self.data):
            raise ValueError("request payload too short")
        values = struct.unpack_from(f"<{n}{fmt}", self.data, self.pos)
        self.pos += size
        return values

    def count(self) -> int:
        (n,) = self.take("I")
        if n > len(self.data):
            raise ValueError("request payload too short")
        return n

    def ids(self) -> tuple:
        return self.take("i", self.count())

    def text(self) -> str:
        text = self.data[self.pos:].decode("utf-8")
        self.pos = len(self.data)
        return text


def pack(fmt: str, values) -> bytes:
    return struct.pack(f"<{len(values)}{fmt}", *values)


def step(sim: Sim, p: Payload) -> tuple:
    n = p.count()
    ids = p.take("i", n)
    actions = p.take("i", n)
    done, status, scores, scalars = sim.step_many(ids, actions)
    return pack("i", done) + pack("i", status) + pack("f", scores) + pack("f", scalars), ids


def handle(state: dict, opcode: int, p: Payload) -> bytes:
    if opcode == SCHEMA:
        return SCHEMA_JSON.encode()
    if opcode == NEW:
        (n,) = p.take("I")
        if state.get("sim") is not None:
            state["sim"].close()
        state["sim"] = Sim(n, p.text())
        return b""
    if opcode == CLOSE:
        return b""
    sim = state.get("sim")
    if sim is None:
        raise ValueError("NEW must come before this call")
    if opcode == RESET:
        n = p.count()
        seeds = p.take("Q", n)
        sim.reset_many(p.take("i", n), seeds, p.text())
        return b""
    if opcode == STEP:
        return step(sim, p)[0]
    if opcode == ENCODE:
        return sim.encode_frames(p.ids())
    if opcode == STEP_ENCODE:
        body, ids = step(sim, p)
        return body + sim.encode_frames(ids)
    if opcode == SNAPSHOT:
        handles = sim.snapshot_many(p.ids())
        return struct.pack("<I", len(handles)) + pack("Q", handles)
    if opcode == RESTORE:
        n = p.count()
        handles = p.take("Q", n)
        sim.restore_many(p.take("i", n), handles)
        return b""
    if opcode == RELEASE:
        sim.release_many(p.take("Q", p.count()))
        return b""
    if opcode == REFERENCE:
        return pack("i", sim.reference_actions(p.ids()))
    if opcode == LAST_ERROR:
        return sim.last_error(p.take("i")[0]).encode()
    if opcode == DESCRIBE:
        return sim.describe(p.take("i")[0]).encode()
    if opcode == ENCODE_JSON:
        return sim.encode_json(p.ids()).encode()
    if opcode == SAMPLE:
        n = p.count()
        seeds = p.take("Q", n)
        return pack("i", sim.sample_many(p.take("i", n), seeds))
    if opcode in (STATE_KEYS, OBSERVATION_KEYS):
        keys = sim.keys(p.ids())
        return struct.pack("<I", len(keys)) + pack("Q", keys)
    if opcode == HEURISTIC:
        return pack("f", sim.heuristic_values(p.ids()))
    if opcode == PROOF:
        raise ValueError("capability terminal_proof is not declared")
    raise ValueError(f"unknown opcode {opcode}")


def read_exact(stream, n: int) -> bytes:
    chunks = []
    while n > 0:
        chunk = stream.read(n)
        if not chunk:
            raise EOFError
        chunks.append(chunk)
        n -= len(chunk)
    return b"".join(chunks)


def serve(reader, writer) -> None:
    """Serves one connection (one simulator) until CLOSE or end of input."""
    state: dict = {}
    try:
        while True:
            try:
                (length,) = struct.unpack("<I", read_exact(reader, 4))
            except EOFError:
                return
            message = read_exact(reader, length)
            if length < 4:
                raise ValueError("request without an opcode")
            (opcode,) = struct.unpack_from("<I", message)
            try:
                status, body = 0, handle(state, opcode, Payload(message[4:]))
            except Exception as error:
                status, body = 1, f"{type(error).__name__}: {error}".encode()
            writer.write(struct.pack("<II", 4 + len(body), status) + body)
            writer.flush()
            if opcode == CLOSE:
                return
    finally:
        if state.get("sim") is not None:
            state["sim"].close()


def serve_stdio() -> None:
    """Keeps a private copy of stdout for messages and points fd 1 at stderr, so nothing else
    (a stray print, a child process) can write into the message stream."""
    out = os.fdopen(os.dup(1), "wb")
    os.dup2(2, 1)
    sys.stdout = sys.stderr
    serve(sys.stdin.buffer, out)


def serve_socket(path: str, once: bool) -> None:
    if os.path.exists(path):
        os.unlink(path)
    listener = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    listener.bind(path)
    listener.listen()
    try:
        while True:
            connection, _ = listener.accept()
            files = (connection.makefile("rb"), connection.makefile("wb"))
            if once:
                serve(*files)
                return
            threading.Thread(target=serve, args=files, daemon=True).start()
    finally:
        listener.close()
        if os.path.exists(path):
            os.unlink(path)
