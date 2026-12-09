"""`alphaarena serve CONFIG (--socket PATH | --stdio)`: run any simulator AlphaArena can load as a protocol
section 6 server, so a Python or in-process simulator can run in its own process (and to test the client).

With `--socket`, each connection is its own simulator instance (connections are served in parallel
threads). With `--stdio`, requests come on stdin and responses go to stdout; anything else the simulator
prints to stdout is redirected to stderr so it cannot corrupt the stream.
"""
from __future__ import annotations

import argparse
import json
import os
import signal
import socket
import struct
import sys
import threading
from dataclasses import replace

import numpy as np

from ..config import Config
from .backend import (OP_CLOSE, OP_DESCRIBE, OP_ENCODE, OP_ENCODE_JSON, OP_LAST_ERROR, OP_NAMES, OP_NEW, OP_REFERENCE,
                      OP_RELEASE, OP_RESET, OP_RESTORE, OP_SCHEMA, OP_SNAPSHOT, OP_STEP, OP_STEP_ENCODE, Backend,
                      SimulatorError, Stream, load_schema_json, open_backend)

_U32 = struct.Struct("<I")
_I32 = struct.Struct("<i")


class Session:
    """One connection = one simulator instance (created by NEW)."""

    def __init__(self, cfg: Config, schema_json: str):
        self.cfg, self.schema_json = cfg, schema_json
        self.backend: Backend | None = None
        self.P, self.K = 1, 0

    def _sim(self) -> Backend:
        if self.backend is None:
            raise SimulatorError("NEW must come before calls that use envs")
        return self.backend

    @staticmethod
    def _ids(p: memoryview, off: int = 0) -> tuple[np.ndarray, int]:
        (n,) = _U32.unpack_from(p, off)
        if len(p) < off + 4 + 4 * n:
            raise SimulatorError("request shorter than its env count says")
        return np.frombuffer(p, "<i4", n, off + 4).copy(), off + 4 + 4 * n

    def _step(self, p: memoryview, encode: bool) -> list:
        sim = self._sim()
        ids, off = self._ids(p)
        n = ids.size
        if len(p) < off + 4 * n:
            raise SimulatorError("STEP request shorter than its env count says")
        acts = np.frombuffer(p, "<i4", n, off).copy()
        done, status = np.zeros(n, np.uint8), np.zeros(n, np.int8)
        scores = np.zeros((n, self.P), np.float32)
        scalars = np.zeros((n, self.P, self.K), np.float32)
        sim.step_many(ids, acts, done, status, scores, scalars)
        parts = [done.astype("<i4"), status.astype("<i4"), scores.astype("<f4", copy=False),
                 scalars.astype("<f4", copy=False)]
        if encode:
            parts.append(sim.encode_frames(ids))
        return parts

    def handle(self, op: int, p: memoryview) -> list:
        if op == OP_SCHEMA:
            return [self.schema_json.encode("utf-8")]
        if op == OP_CLOSE:
            return []
        if op == OP_NEW:
            (n,) = _U32.unpack_from(p)
            opts = dict(self.cfg.simulator.options)
            text = bytes(p[4:]).decode("utf-8").strip()
            opts.update(json.loads(text) if text else {})
            if self.backend is not None:
                self.backend.close()
                self.backend = None
            self.backend = open_backend(replace(self.cfg.simulator, options=opts, frames="binary"), int(n), self.cfg.path)
            self.P, self.K = self.backend.schema.max_players, len(self.backend.schema.outcome_scalars)
            return []
        if op == OP_RESET:
            sim = self._sim()
            (n,) = _U32.unpack_from(p)
            if len(p) < 4 + 12 * n:
                raise SimulatorError("RESET request shorter than its env count says")
            seeds = np.frombuffer(p, "<u8", n, 4).copy()
            ids = np.frombuffer(p, "<i4", n, 4 + 8 * n).copy()
            sim.reset_many(ids, seeds, bytes(p[4 + 12 * n:]).decode("utf-8") or "{}")
            return []
        if op == OP_STEP:
            return self._step(p, False)
        if op == OP_STEP_ENCODE:
            return self._step(p, True)
        if op == OP_ENCODE:
            return [self._sim().encode_frames(self._ids(p)[0])]
        if op == OP_ENCODE_JSON:
            return [self._sim().encode_json(self._ids(p)[0]).encode("utf-8")]
        if op == OP_SNAPSHOT:
            ids = self._ids(p)[0]
            h = np.zeros(ids.size, np.uint64)
            self._sim().snapshot_many(ids, h)
            return [_U32.pack(ids.size), h]
        if op == OP_RESTORE:
            (n,) = _U32.unpack_from(p)
            if len(p) < 4 + 12 * n:
                raise SimulatorError("RESTORE request shorter than its count says")
            h = np.frombuffer(p, "<u8", n, 4).copy()
            ids = np.frombuffer(p, "<i4", n, 4 + 8 * n).copy()
            self._sim().restore_many(ids, h)
            return []
        if op == OP_RELEASE:
            (n,) = _U32.unpack_from(p)
            self._sim().release_many(np.frombuffer(p, "<u8", n, 4).copy())
            return []
        if op == OP_REFERENCE:
            ids = self._ids(p)[0]
            out = np.zeros(ids.size, np.int32)
            self._sim().reference_actions(ids, out)
            return [out]
        if op == OP_LAST_ERROR:
            (e,) = _I32.unpack_from(p)
            return [(self._sim().last_error(e) or "").encode("utf-8")]
        if op == OP_DESCRIBE:
            (e,) = _I32.unpack_from(p)
            return [self._sim().describe(e).encode("utf-8")]
        raise SimulatorError(f"unknown opcode {op}")

    def close(self) -> None:
        if self.backend is not None:
            self.backend.close()
            self.backend = None


def serve_stream(cfg: Config, stream: Stream, schema_json: str, log=sys.stderr) -> None:
    """Answer requests on one connection until CLOSE or the other side hangs up."""
    sess = Session(cfg, schema_json)
    try:
        while True:
            msg = stream.read_message()
            if msg is None:
                return
            op, payload = msg
            try:
                parts = sess.handle(op, payload)
                status = 0
            except Exception as e:      # a call error: report it, keep serving
                parts, status = [f"{type(e).__name__}: {e}".encode("utf-8")], 1
                print(f"alphaarena serve: {OP_NAMES.get(op, op)} failed: {e}", file=log, flush=True)
            stream.write_message(status, *parts)
            if op == OP_CLOSE:
                return
    except (OSError, SimulatorError) as e:
        print(f"alphaarena serve: connection ended: {e}", file=log, flush=True)
    finally:
        sess.close()
        stream.close()


def serve_socket(cfg: Config, path: str, once: bool = False) -> None:
    schema_json = load_schema_json(cfg.simulator, cfg.path)
    if os.path.exists(path):
        os.unlink(path)
    srv = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    srv.bind(path)
    srv.listen(16)
    print(f"alphaarena serve: listening on {path}", file=sys.stderr, flush=True)
    try:
        while True:
            conn, _ = srv.accept()
            stream = Stream(sock=conn)
            if once:
                serve_stream(cfg, stream, schema_json)
                return
            threading.Thread(target=serve_stream, args=(cfg, stream, schema_json), daemon=True).start()
    finally:
        srv.close()
        try:
            os.unlink(path)
        except OSError:
            pass


def serve_stdio(cfg: Config) -> None:
    out = os.fdopen(os.dup(1), "wb", buffering=0)
    os.dup2(2, 1)                        # stray prints (Python or native) go to stderr, not into the stream
    inp = os.fdopen(os.dup(0), "rb", buffering=0)
    serve_stream(cfg, Stream(rfile=inp, wfile=out), load_schema_json(cfg.simulator, cfg.path))


def main(argv: list[str]) -> int:
    from ..cli import add_config_args, load_config_args
    ap = argparse.ArgumentParser(prog="alphaarena serve", description=__doc__.split("\n\n")[0])
    add_config_args(ap)
    g = ap.add_mutually_exclusive_group(required=True)
    g.add_argument("--socket", metavar="PATH", help="listen on this Unix socket path")
    g.add_argument("--stdio", action="store_true", help="talk on stdin/stdout (for simulator.kind = 'pipe')")
    ap.add_argument("--once", action="store_true", help="with --socket: exit after the first connection closes")
    args = ap.parse_args(argv)
    cfg = load_config_args(args)
    signal.signal(signal.SIGTERM, lambda *_: sys.exit(0))
    try:
        if args.stdio:
            serve_stdio(cfg)
        else:
            serve_socket(cfg, args.socket, args.once)
    except KeyboardInterrupt:
        pass
    except SimulatorError as e:
        print(f"alphaarena serve: {e}", file=sys.stderr)
        return 1
    return 0
