"""The out-of-process server (docs/protocol.md section 6), the Python twin of
crates/aa-sim/src/server.rs. Request: u32 length, u32 opcode, payload. Response: u32 length,
u32 status (0 ok, 1 error with a UTF-8 message), payload. Little-endian."""

from __future__ import annotations

import json
import os
import socket
import sys
import struct
import threading

from .sim import CallError, Sim

SCHEMA, NEW, RESET, STEP, ENCODE, STEP_ENCODE, SNAPSHOT, RESTORE, RELEASE, REFERENCE = range(1, 11)
LAST_ERROR, DESCRIBE, ENCODE_JSON, CLOSE, SAMPLE, STATE_KEYS, OBSERVATION_KEYS, PROOF, HEURISTIC = range(11, 20)


class Payload:
    def __init__(self, data: bytes):
        self.data, self.pos = data, 0

    def take(self, fmt: str, n: int) -> tuple:
        size = struct.calcsize("<" + fmt) * n
        if self.pos + size > len(self.data):
            raise CallError("request payload too short")
        values = struct.unpack_from(f"<{n}{fmt}", self.data, self.pos)
        self.pos += size
        return values

    def count(self) -> int:
        return self.take("I", 1)[0]

    def ids(self, n: int) -> tuple:
        return self.take("i", n)

    def text(self) -> str:
        try:
            return self.data[self.pos:].decode()
        except UnicodeDecodeError:
            raise CallError("string payload is not UTF-8") from None

    def object(self) -> dict:
        text = self.text()
        try:
            value = json.loads(text) if text else {}
        except json.JSONDecodeError:
            raise CallError("payload is not JSON") from None
        if not isinstance(value, dict):
            raise CallError("payload must be a JSON object")
        return value


def pack(fmt: str, values) -> bytes:
    return struct.pack(f"<{len(values)}{fmt}", *values)


class Connection:
    """One connection is one simulator. `make_sim(n_envs, options)` builds it at NEW."""

    def __init__(self, schema_json: str, make_sim):
        self.schema_json, self.make_sim = schema_json, make_sim
        self.sim: Sim | None = None

    def step(self, p: Payload) -> tuple[bytes, tuple]:
        n = p.count()
        ids, actions = p.ids(n), p.ids(n)
        done, status, scores, scalars = self.sim.step_many(ids, actions)
        flat = [x for row in scores for x in row] + [x for game in scalars for seat in game for x in seat]
        return pack("i", done) + pack("i", status) + pack("f", flat), ids

    def handle(self, opcode: int, p: Payload) -> bytes:
        if opcode == SCHEMA:
            return self.schema_json.encode()
        if opcode == NEW:
            self.sim = self.make_sim(p.count(), p.object())
            return b""
        if opcode == CLOSE:
            return b""
        sim = self.sim
        if sim is None:
            raise CallError("NEW must come before this call")
        if opcode == RESET:
            n = p.count()
            seeds = p.take("Q", n)
            sim.reset_many(p.ids(n), seeds, p.object())
            return b""
        if opcode == STEP:
            return self.step(p)[0]
        if opcode == ENCODE:
            return sim.encode_frames(p.ids(p.count()))
        if opcode == STEP_ENCODE:
            out, ids = self.step(p)
            return out + sim.encode_frames(ids)
        if opcode == SNAPSHOT:
            n = p.count()
            return struct.pack("<I", n) + pack("Q", sim.snapshot_many(p.ids(n)))
        if opcode == RESTORE:
            n = p.count()
            handles = p.take("Q", n)
            sim.restore_many(p.ids(n), handles)
            return b""
        if opcode == RELEASE:
            sim.release_many(p.take("Q", p.count()))
            return b""
        if opcode == REFERENCE:
            return pack("i", sim.reference_actions(p.ids(p.count())))
        if opcode == LAST_ERROR:
            return sim.last_error(p.ids(1)[0]).encode()
        if opcode == DESCRIBE:
            return sim.describe(p.ids(1)[0]).encode()
        if opcode == ENCODE_JSON:
            return sim.encode_json(p.ids(p.count())).encode()
        if opcode == SAMPLE:
            n = p.count()
            seeds = p.take("Q", n)
            return pack("i", sim.sample_many(p.ids(n), seeds))
        if opcode in (STATE_KEYS, OBSERVATION_KEYS):
            n = p.count()
            keys = sim.state_keys(p.ids(n)) if opcode == STATE_KEYS else sim.observation_keys(p.ids(n))
            return struct.pack("<I", n) + pack("Q", keys)
        if opcode in (PROOF, HEURISTIC):
            raise CallError("capability is not declared")
        raise CallError(f"unknown opcode {opcode}")

    def serve(self, read, write) -> None:
        """Serves until CLOSE or end of input. `read(n)` returns exactly n bytes, or b"" at end."""
        while True:
            head = read(4)
            if not head:
                return
            message = read(struct.unpack("<I", head)[0])
            if len(message) < 4:
                raise OSError("request without an opcode")
            opcode = struct.unpack_from("<I", message)[0]
            try:
                status, body = 0, self.handle(opcode, Payload(message[4:]))
            except Exception as e:  # noqa: BLE001 - every failure of a call is an error response
                status, body = 1, (str(e) if isinstance(e, CallError) else f"internal error: {e!r}").encode()
                if self.sim is not None:
                    self.sim.call_error = body.decode()
            write(struct.pack("<II", 4 + len(body), status) + body)
            if opcode == CLOSE:
                return


def exact_reader(stream):
    def read(n: int) -> bytes:
        chunks, left = [], n
        while left:
            chunk = stream.read(left)
            if not chunk:
                if left == n:
                    return b""
                raise OSError("stream ended inside a message")
            chunks.append(chunk)
            left -= len(chunk)
        return b"".join(chunks)

    return read


def serve_stdio(schema_json: str, make_sim) -> None:
    """Talks on stdin/stdout. Anything else the process prints goes to stderr."""
    output = os.fdopen(os.dup(1), "wb")
    os.dup2(2, 1)
    with os.fdopen(os.dup(0), "rb") as input_:

        def write(data: bytes) -> None:
            output.write(data)
            output.flush()

        Connection(schema_json, make_sim).serve(exact_reader(input_), write)


def remove_socket(path: str) -> None:
    import stat

    try:
        if stat.S_ISSOCK(os.lstat(path).st_mode):
            os.unlink(path)
    except FileNotFoundError:
        pass


def serve_socket(schema_json: str, make_sim, path: str, once: bool) -> None:
    """Listens on a Unix socket; each connection is one simulator on its own thread."""
    remove_socket(path)
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as listener:
        listener.bind(path)
        listener.listen()
        try:
            while True:
                conn, _ = listener.accept()

                def run(conn=conn):
                    with conn, conn.makefile("rb") as input_:
                        try:
                            Connection(schema_json, make_sim).serve(exact_reader(input_), conn.sendall)
                        except OSError as e:
                            print(f"aa-openspiel: connection ended: {e}", file=sys.stderr)

                if once:
                    run()
                    return
                threading.Thread(target=run, daemon=True).start()
        finally:
            remove_socket(path)
