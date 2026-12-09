# Adapted from AlphaDefect (https://github.com/hmty-CHEN/AlphaDefect-Public, MIT, (c) 2026 Qiyue Chen), python/sts2rl/bridge.py at 51b6ccb.
"""Remote actors over TCP (PRD T3), AlphaDefect's two-machine design.

Learner side (`BridgeServer`, started by `alphaarena train` when `[train.bridge] enabled`): listens on
`bind:port`. Every connection first authenticates: the server sends a 32-byte random challenge, the client
answers with HMAC-SHA256(secret, challenge), where the secret is the content of `token_file` (the same
file on both machines, never in the repository). The client then sends one role byte:

- `H` hello: the server answers with a JSON frame `{"schema_hash", "version", "seed_block"}` and closes;
  remote actors check that they run the same game before starting.
- `T` trajectories: the client sends frames, each one actor message `["traj", rank, {"batch", "info"}]`
  (the batch holds segments and finished games, with the cut segments' bootstrap frames, rollout.py);
  the server puts them into the learner's feed exactly like a local actor's (a full feed blocks the
  connection: backpressure reaches the remote actors).
- `W` weights: the client sends the version it has (int64) and the snapshot versions it holds (uint64
  length + JSON list); the server waits for a different version and sends `[version int64][header length
  uint64][header JSON][weights file bytes][snapshot file bytes ...]`. The header is `{"pool": [...],
  "size": weights bytes, "files": [[version, bytes], ...]}`: the snapshot pool of multiplayer self-play
  (selfplay.py) and the snapshot files the client lacks, in that order. Version -2 with an empty header
  means the learner stopped.
- `S` seeds: the client sends a count (int64); the server answers with the first seed (int64) of a block
  of that many training seeds, from the learner's allocator (disjoint from every other actor's).

Frames never use pickle (pickle over a network can run code): a frame is `b"AAB1"`, the header length
and payload length (uint64 each), a JSON header describing the structure, and the arrays' raw bytes
(zlib level 1). Decoding builds only dicts, lists, numbers, strings and NumPy arrays of plain dtypes, plus
the `PackedFrames` / `TrajBatch` dataclasses from their fields.

Remote side: `alphaarena actor CONFIG --connect HOST:PORT --token-file F [--actors N]` (`actor_main`)
starts N actor processes (`actor.run_actor`, unchanged) with ranks from `--rank-base` (default 100), and
threads that keep a local weights file (and the snapshot pool next to it) current, fill the actors' seed
queue and send their games.
"""
from __future__ import annotations

import argparse
import hashlib
import hmac
import json
import multiprocessing as mp
import os
import queue
import secrets
import signal
import socket
import struct
import sys
import tempfile
import threading
import time
import zlib
from dataclasses import fields
from pathlib import Path
from typing import Callable

import numpy as np

from ..model.batch import PackedFrames
from .rollout import TrajBatch

MAGIC = b"AAB1"
MAX_FRAME = 1 << 30
STOPPED = -2
SOCK_BUF = 256 << 10                     # TCP buffer for trajectory streams (bounds data in flight, hence staleness)
LOST_AFTER = 600.0                       # remote actors stop when they get no new weights for this long
MAX_PENDING = 32                         # connections allowed to be authenticating at once
AUTH_TIMEOUT = 10.0                      # seconds a new connection has to authenticate
_ALLOWED_DTYPES = {"bool", "int8", "int16", "int32", "int64", "uint8", "uint16", "uint32", "uint64", "float16",
                   "float32", "float64"}
_DATACLASSES = {"PackedFrames": PackedFrames, "TrajBatch": TrajBatch}


def load_token(path: str | os.PathLike) -> bytes:
    """The shared secret: the file's content (stripped). Hex text of 32+ bytes is the usual choice
    (`python -c "import secrets; print(secrets.token_hex(32))" > bridge.token`)."""
    tok = Path(os.path.expanduser(os.fspath(path))).read_bytes().strip()
    if len(tok) < 16:
        raise ValueError(f"{path}: the bridge token must be at least 16 bytes")
    return tok


# ---- encoding -----------------------------------------------------------------------------------

def encode(obj) -> bytes:
    arrays: list[np.ndarray] = []

    def enc(x):
        if isinstance(x, np.ndarray):
            a = np.ascontiguousarray(x)
            if a.dtype.name not in _ALLOWED_DTYPES:
                raise TypeError(f"cannot send arrays of dtype {a.dtype}")
            arrays.append(a)
            return {"__a": len(arrays) - 1, "dt": a.dtype.str, "sh": list(a.shape)}
        name = type(x).__name__
        if name in _DATACLASSES and isinstance(x, _DATACLASSES[name]):
            return {"__c": name, "f": {f.name: enc(getattr(x, f.name)) for f in fields(x)}}
        if isinstance(x, dict):
            return {"__d": [[enc(k), enc(v)] for k, v in x.items()]}
        if isinstance(x, (list, tuple)):
            return [enc(v) for v in x]
        if isinstance(x, np.generic):
            return x.item()
        if x is None or isinstance(x, (bool, int, float, str)):
            return x
        raise TypeError(f"cannot send {type(x).__name__}")

    tree = json.dumps(enc(obj), separators=(",", ":")).encode()
    sizes = json.dumps([a.nbytes for a in arrays]).encode()
    head = struct.pack("<Q", len(sizes)) + sizes + tree
    payload = zlib.compress(b"".join(a.tobytes() for a in arrays), 1)
    return MAGIC + struct.pack("<QQ", len(head), len(payload)) + head + payload


def decode(head: bytes, payload: bytes):
    (ns,) = struct.unpack_from("<Q", head, 0)
    sizes = json.loads(head[8:8 + ns])
    tree = json.loads(head[8 + ns:])
    if not isinstance(sizes, list) or any(not isinstance(s, int) or s < 0 for s in sizes) or sum(sizes) > MAX_FRAME:
        raise ValueError("bad array sizes")
    d = zlib.decompressobj()
    raw = d.decompress(payload, sum(sizes))          # never more than the header announced
    if len(raw) != sum(sizes) or d.unconsumed_tail or not d.eof:
        raise ValueError("payload does not match the array sizes")
    offs = np.concatenate([[0], np.cumsum(sizes)]).astype(np.int64)

    def dec(x):
        if isinstance(x, dict):
            if "__a" in x:
                dt = np.dtype(x["dt"])
                if dt.name not in _ALLOWED_DTYPES:
                    raise ValueError(f"dtype {dt} not allowed")
                i = int(x["__a"])
                shape = [int(s) for s in x["sh"]]
                count = int(np.prod(shape, dtype=np.int64))
                if count * dt.itemsize != sizes[i]:
                    raise ValueError("array shape does not match its size")
                return np.frombuffer(raw, dtype=dt, count=count, offset=int(offs[i])).reshape(shape).copy()
            if "__c" in x:
                cls = _DATACLASSES.get(x["__c"])
                if cls is None:
                    raise ValueError(f"unknown class {x['__c']!r}")
                names = {f.name for f in fields(cls)}
                return cls(**{k: dec(v) for k, v in x["f"].items() if k in names})
            if "__d" in x:
                return {dec(k): dec(v) for k, v in x["__d"]}
            raise ValueError("unknown object marker")
        if isinstance(x, list):
            return [dec(v) for v in x]
        return x

    return dec(tree)


def check_frames(f: PackedFrames) -> None:
    """Internal consistency of decoded packed frames (a malformed batch must not crash the learner later)."""
    def offs(o, n_items, what):
        o = np.asarray(o)
        if o.ndim != 1 or len(o) < 1 or o[0] != 0 or o[-1] != n_items or (np.diff(o) < 0).any():
            raise ValueError(f"bad offsets for {what}")
        return len(o) - 1
    n = offs(f.act_off, len(f.act_type), "actions")
    if not (len(f.ent_ids) == len(f.ent_fields) == len(f.ent_off)):
        raise ValueError("entity arrays do not match")
    for t, (ids, fl, o) in enumerate(zip(f.ent_ids, f.ent_fields, f.ent_off)):
        if ids.ndim != 1 or fl.ndim != 2 or len(fl) != len(ids) or offs(o, len(ids), f"entity type {t}") != n:
            raise ValueError(f"bad arrays for entity type {t}")
    na = len(f.act_type)
    if f.act_id.shape != (na,) or f.act_slots.ndim != 2 or len(f.act_slots) != na or f.act_fields.ndim != 2 \
            or len(f.act_fields) != na:
        raise ValueError("bad action arrays")


def check_message(item) -> None:
    """An actor message from the network: ["traj", rank, {"batch": TrajBatch | None, "info": dict, ...}]."""
    if (not isinstance(item, list) or len(item) != 3 or item[0] != "traj" or not isinstance(item[1], int)
            or not isinstance(item[2], dict) or not isinstance(item[2].get("info"), dict)):
        raise ValueError("frame is not an actor message")
    info = item[2]["info"]
    for k, v in info.items():
        if k == "error_messages":
            if not isinstance(v, list) or not all(isinstance(e, dict) for e in v):
                raise ValueError("info.error_messages must be a list of objects")
        elif not isinstance(v, (int, float)) or isinstance(v, bool):
            raise ValueError(f"info.{k} must be a number")
    b = item[2].get("batch")
    if b is None:
        return
    if not isinstance(b, TrajBatch) or not isinstance(b.frames, PackedFrames):
        raise ValueError("batch is not a TrajBatch")
    if b.rank is None or not isinstance(b.settings, list) or not all(isinstance(x, dict) for x in b.settings):
        raise ValueError("batch settings / rank missing")
    if b.next_frames is not None and not isinstance(b.next_frames, PackedFrames):
        raise ValueError("batch next_frames is not PackedFrames")
    b.check()
    check_frames(b.frames)
    if b.next_frames is not None:
        check_frames(b.next_frames)
    counts = b.frames.action_counts()
    if b.score.size and not ((b.score >= 0) & (b.score <= 1)).all():
        raise ValueError("scores must be in [0, 1]")
    if (b.action < 0).any() or (b.action >= counts).any():
        raise ValueError("actions out of range")


def _recv_exact(sock: socket.socket, n: int) -> bytes:
    buf = bytearray(n)
    view = memoryview(buf)
    got = 0
    while got < n:
        k = sock.recv_into(view[got:], n - got)
        if k == 0:
            raise ConnectionError("connection closed by the other side")
        got += k
    return bytes(buf)


def recv_frame(sock: socket.socket):
    if _recv_exact(sock, 4) != MAGIC:
        raise ValueError("bad frame magic")
    hl, pl = struct.unpack("<QQ", _recv_exact(sock, 16))
    if hl > MAX_FRAME or pl > MAX_FRAME:
        raise ValueError("frame too large")
    return decode(_recv_exact(sock, hl), _recv_exact(sock, pl)), 20 + hl + pl


def _send_json(sock: socket.socket, obj) -> None:
    b = json.dumps(obj).encode()
    sock.sendall(struct.pack("<Q", len(b)) + b)


def _recv_json(sock: socket.socket):
    (n,) = struct.unpack("<Q", _recv_exact(sock, 8))
    if n > 1 << 20:
        raise ValueError("JSON frame too large")
    return json.loads(_recv_exact(sock, n))


# ---- learner side -------------------------------------------------------------------------------

class BridgeServer:
    """In the learner: accepts remote actors, puts their messages into `feed` (a queue.Queue; blocking put
    = backpressure), serves the weights file and seed blocks. `port=0` picks a free port (`self.port`)."""

    def __init__(self, bind: str, port: int, token: bytes, feed, weights_path: str | os.PathLike, allocator, *,
                 schema_hash: str = "", block: int = 256, log: Callable[[str], None] | None = None,
                 pool_dir: str | os.PathLike | None = None):
        self.token, self.feed, self.weights_path, self.allocator = token, feed, Path(weights_path), allocator
        self.schema_hash, self.block = schema_hash, int(block)
        self.pool_dir = Path(pool_dir) if pool_dir is not None else self.weights_path.parent / "pool"
        self.log = log or (lambda s: print(s, flush=True))
        self.version = -1
        self.pool: list[int] = []
        self.closed = threading.Event()
        self.lock = threading.Lock()
        self.cond = threading.Condition(self.lock)
        self.n_msgs = self.n_steps = self.n_bytes = self.n_bad = self.n_auth_fail = 0
        self.conns = 0
        self.pending = 0                     # connections that have not authenticated yet
        self.last_seen = 0.0
        self.sock = socket.socket(socket.AF_INET6 if ":" in bind else socket.AF_INET, socket.SOCK_STREAM)
        self.sock.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        self.sock.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, SOCK_BUF)    # inherited by accepted sockets
        self.sock.bind((bind, int(port)))
        self.sock.listen(64)
        self.port = self.sock.getsockname()[1]
        self._clients: set[socket.socket] = set()
        threading.Thread(target=self._accept, daemon=True, name="bridge-accept").start()

    def set_version(self, v: int, pool: list[int] | None = None) -> None:
        with self.cond:
            self.version = int(v)
            self.pool = [int(x) for x in pool or []]
            self.cond.notify_all()

    def stats(self) -> dict:
        with self.lock:
            out = {"msgs": self.n_msgs, "steps": self.n_steps, "mb": round(self.n_bytes / 2**20, 2), "bad": self.n_bad,
                   "auth_failed": self.n_auth_fail, "conns": self.conns,
                   "idle_s": round(time.time() - self.last_seen, 1) if self.last_seen else None}
            self.n_msgs = self.n_steps = self.n_bytes = 0
        return out

    def close(self) -> None:
        if self.closed.is_set():
            return
        self.closed.set()
        with self.cond:
            self.version = STOPPED
            self.cond.notify_all()
        try:
            self.sock.close()
        except OSError:
            pass
        time.sleep(1.0)                      # let weight streams send the stop marker
        with self.lock:
            clients = list(self._clients)
        for c in clients:
            try:
                c.shutdown(socket.SHUT_RDWR)
            except OSError:
                pass

    def _accept(self) -> None:
        while not self.closed.is_set():
            try:
                c, addr = self.sock.accept()
            except OSError:
                if self.closed.is_set():
                    return
                time.sleep(0.5)              # e.g. out of file descriptors: keep listening
                continue
            with self.lock:
                full = self.pending >= MAX_PENDING
                if not full:
                    self.pending += 1
            if full:                         # too many connections that have not authenticated yet
                c.close()
                continue
            threading.Thread(target=self._serve, args=(c, addr), daemon=True, name=f"bridge-{addr[0]}").start()

    def _auth(self, c: socket.socket) -> bool:
        nonce = secrets.token_bytes(32)
        c.sendall(nonce)
        mac = _recv_exact(c, 32)
        return hmac.compare_digest(mac, hmac.new(self.token, nonce, hashlib.sha256).digest())

    def _serve(self, c: socket.socket, addr) -> None:
        counted = False
        pending = True
        try:
            c.settimeout(AUTH_TIMEOUT)
            ok = self._auth(c)
            with self.lock:
                self.pending -= 1
            pending = False
            if not ok:
                with self.lock:
                    self.n_auth_fail += 1
                self.log(f"bridge: {addr[0]} failed authentication")
                return
            role = _recv_exact(c, 1)
            c.settimeout(None)
            c.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
            with self.lock:
                self.conns += 1
                self._clients.add(c)
            counted = True
            if role == b"H":
                _send_json(c, {"schema_hash": self.schema_hash, "version": self.version, "seed_block": self.block})
            elif role == b"T":
                self._traj(c, addr)
            elif role == b"W":
                self._weights(c)
            elif role == b"S":
                while not self.closed.is_set():
                    (n,) = struct.unpack("<q", _recv_exact(c, 8))
                    start, _ = self.allocator.alloc(max(1, min(int(n), 1 << 20)))
                    c.sendall(struct.pack("<q", start))
            else:
                self.log(f"bridge: {addr[0]} sent unknown role {role!r}")
        except (ConnectionError, OSError):
            pass
        except Exception as e:
            self.log(f"bridge: {addr[0]}: {type(e).__name__}: {e}")
        finally:
            with self.lock:
                if pending:
                    self.pending -= 1
                if counted:
                    self.conns -= 1
                    self._clients.discard(c)
            try:
                c.close()
            except OSError:
                pass

    def _traj(self, c: socket.socket, addr) -> None:
        while not self.closed.is_set():
            try:
                item, nb = recv_frame(c)
                check_message(item)
            except (ConnectionError, OSError):
                raise
            except Exception as e:           # a bad frame: count it and drop the connection (the client reconnects)
                with self.lock:
                    self.n_bad += 1
                self.log(f"bridge: bad frame from {addr[0]}, disconnecting: {e}")
                return
            with self.lock:
                self.n_msgs += 1
                self.n_steps += int(item[2]["info"].get("steps", 0))
                self.n_bytes += nb
                self.last_seen = time.time()
            while not self.closed.is_set():
                try:
                    self.feed.put(("traj", int(item[1]), item[2]), timeout=0.5)
                    break
                except queue.Full:
                    pass

    def _weights(self, c: socket.socket) -> None:
        from .selfplay import pool_path
        while True:                          # ends with the stop marker once the bridge closes
            (have,) = struct.unpack("<q", _recv_exact(c, 8))
            (hn,) = struct.unpack("<Q", _recv_exact(c, 8))
            if hn > 1 << 20:
                raise ValueError("snapshot list too large")
            held = {int(x) for x in json.loads(_recv_exact(c, hn))}
            with self.cond:                  # any other version is news (a resumed learner may be behind)
                while self.version in (have, -1):
                    self.cond.wait(timeout=1.0)
                v, pool = self.version, list(self.pool)
            if v == STOPPED:
                head = json.dumps({"pool": [], "size": 0, "files": []}).encode()
                c.sendall(struct.pack("<qQ", STOPPED, len(head)) + head)
                return
            data = self.weights_path.read_bytes()
            files = []
            for x in pool:
                if x not in held:
                    try:
                        files.append((x, pool_path(self.pool_dir, x).read_bytes()))
                    except OSError:              # dropped from the pool meanwhile
                        pass
            head = json.dumps({"pool": pool, "size": len(data), "files": [[x, len(b)] for x, b in files]}).encode()
            c.sendall(struct.pack("<qQ", v, len(head)) + head + data)
            for _, b in files:
                c.sendall(b)


# ---- remote side --------------------------------------------------------------------------------

def connect(host: str, port: int, token: bytes, role: bytes, timeout: float = 30.0) -> socket.socket:
    s = socket.create_connection((host, port), timeout=timeout)
    try:
        if role == b"T":                     # small buffers: games wait in the actors' queue, not in the network
            s.setsockopt(socket.SOL_SOCKET, socket.SO_SNDBUF, SOCK_BUF)
        s.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        nonce = _recv_exact(s, 32)
        s.sendall(hmac.new(token, nonce, hashlib.sha256).digest() + role)
        s.settimeout(None)
    except BaseException:
        s.close()
        raise
    return s


def hello(host: str, port: int, token: bytes) -> dict:
    s = connect(host, port, token, b"H")
    try:
        s.settimeout(30)
        return _recv_json(s)
    except ConnectionError as e:
        raise ConnectionError(f"the learner at {host}:{port} closed the connection (wrong token?)") from e
    finally:
        s.close()


def _write_atomic(path: Path, data: bytes) -> None:
    tmp = path.with_name(path.name + ".tmp")
    tmp.write_bytes(data)
    os.replace(tmp, path)


def weights_loop(host: str, port: int, token: bytes, path: Path, stop: threading.Event, status: dict) -> None:
    """Keep `path` (what local actors read) at the learner's latest weights, and the snapshot pool in
    `pool/` next to it (written before the weights that list it); sets `stop` when the learner stops."""
    from .selfplay import pool_path
    pool_dir = path.parent / "pool"
    pool_dir.mkdir(parents=True, exist_ok=True)
    have = -1
    while not stop.is_set():
        try:
            s = connect(host, port, token, b"W")
            with s:
                while not stop.is_set():
                    held = json.dumps(sorted(int(f.stem[1:]) for f in pool_dir.glob("v*.pt"))).encode()
                    s.sendall(struct.pack("<qQ", have, len(held)) + held)
                    v, hn = struct.unpack("<qQ", _recv_exact(s, 16))
                    if hn > 1 << 20:
                        raise ValueError("weights header too large")
                    head = json.loads(_recv_exact(s, hn))
                    if v == STOPPED:
                        status["learner_stopped"] = True
                        stop.set()
                        return
                    if head["size"] > MAX_FRAME or any(n > MAX_FRAME for _, n in head["files"]):
                        raise ValueError("weights too large")
                    data = _recv_exact(s, int(head["size"]))
                    for x, n in head["files"]:
                        _write_atomic(pool_path(pool_dir, int(x)), _recv_exact(s, int(n)))
                    keep = {pool_path(pool_dir, int(x)).name for x in head["pool"]}
                    for f in pool_dir.glob("v*.pt"):
                        if f.name not in keep:
                            f.unlink(missing_ok=True)
                    _write_atomic(path, data)
                    have = v
                    status["version"] = v
                    status["last_ok"] = time.time()
        except Exception as e:
            status["weights_err"] = f"{time.strftime('%H:%M:%S')} {e}"
            stop.wait(2.0)


def seeds_loop(host: str, port: int, token: bytes, block: int, seed_q, stop: threading.Event, status: dict) -> None:
    """Keep the local actors' seed queue filled with blocks from the learner."""
    while not stop.is_set():
        try:
            s = connect(host, port, token, b"S")
            with s:
                while not stop.is_set():
                    s.sendall(struct.pack("<q", block))
                    (start,) = struct.unpack("<q", _recv_exact(s, 8))
                    while not stop.is_set():
                        try:
                            seed_q.put((start, block), timeout=0.5)
                            break
                        except queue.Full:
                            pass
        except Exception as e:
            status["seeds_err"] = f"{time.strftime('%H:%M:%S')} {e}"
            stop.wait(2.0)


def traj_loop(host: str, port: int, token: bytes, out_q, stop: threading.Event, status: dict) -> None:
    """Send the local actors' messages to the learner; actor errors are recorded locally (status) and stop
    this side, they are not sent (the learner would stop)."""
    pending = None
    while not stop.is_set():
        try:
            s = connect(host, port, token, b"T")
            with s:
                status["connected"] = True
                while not stop.is_set():
                    if pending is None:
                        try:
                            item = out_q.get(timeout=0.5)
                        except queue.Empty:
                            continue
                        if item[0] != "traj":
                            status.setdefault("actor_errors", []).append(f"actor {item[1]}:\n{item[2]}")
                            stop.set()
                            return
                        pending = encode(list(item))
                    s.sendall(pending)
                    status["sent"] = status.get("sent", 0) + 1
                    status["sent_mb"] = status.get("sent_mb", 0.0) + len(pending) / 2**20
                    pending = None
        except Exception as e:
            status["connected"] = False
            status["traj_err"] = f"{time.strftime('%H:%M:%S')} {e}"
            stop.wait(2.0)


def run_remote(cfg, host: str, port: int, token: bytes, n_actors: int, rank_base: int = 100,
               stop: threading.Event | None = None, log: Callable[[str], None] | None = None) -> int:
    """Run `n_actors` actors feeding the learner at host:port until the learner stops, `stop` is set, or an
    actor fails. Returns a process exit code."""
    from ..sim import load_schema
    from .actor import run_actor
    log = log or (lambda s: print(s, flush=True))
    stop = stop or threading.Event()
    info = hello(host, port, token)
    schema = load_schema(cfg)
    if info.get("schema_hash") and info["schema_hash"] != schema.hash:
        log(f"the learner's schema {info['schema_hash'][:12]} differs from this simulator's {schema.hash[:12]}: "
            "run the same game version on both machines")
        return 1
    status: dict = {}
    work = Path(tempfile.mkdtemp(prefix="alphaarena-actor-"))
    weights = work / "weights.pt"
    ctx = mp.get_context("spawn")
    out_q = ctx.Queue(maxsize=max(4, n_actors))
    seed_q = ctx.Queue(maxsize=max(2, 2 * n_actors))
    stop_ev = ctx.Event()
    block = int(info.get("seed_block") or max(64, cfg.train.envs_per_actor))
    threads = [threading.Thread(target=f, args=a, daemon=True, name=n) for n, f, a in (
        ("weights", weights_loop, (host, port, token, weights, stop, status)),
        ("seeds", seeds_loop, (host, port, token, block, seed_q, stop, status)),
        ("traj", traj_loop, (host, port, token, out_q, stop, status)))]
    for t in threads:
        t.start()
    procs = [ctx.Process(target=run_actor, args=(rank_base + i, cfg, str(weights), out_q, seed_q, stop_ev, os.getpid()),
                         name=f"actor-{rank_base + i}", daemon=True) for i in range(n_actors)]
    for p in procs:
        p.start()
    log(f"{n_actors} actors (ranks {rank_base}..{rank_base + n_actors - 1}) feeding the learner at {host}:{port}")
    rc = 0
    last = time.time()
    try:
        while not stop.is_set():
            stop.wait(1.0)
            dead = [p for p in procs if not p.is_alive()]
            if dead and not stop.is_set():
                log(f"actor process(es) exited: {[(p.name, p.exitcode) for p in dead]}")
                rc = 1
                break
            if time.time() - status.get("last_ok", time.time()) > LOST_AFTER:
                log(f"no weights from the learner for {LOST_AFTER:.0f} s: stopping")
                break
            if time.time() - last > 30:
                last = time.time()
                log(f"bridge: version {status.get('version')}, sent {status.get('sent', 0)} messages "
                    f"({status.get('sent_mb', 0.0):.1f} MB)" + "".join(f"; {k}: {status[k]}" for k in
                                                                     ("weights_err", "traj_err", "seeds_err") if k in status))
    finally:
        stop.set()
        stop_ev.set()
        for e in status.get("actor_errors", []):
            log(e)
            rc = 1
        from .run import _shutdown
        _shutdown(procs, out_q, other_queues=(seed_q,))
        for t in threads:
            t.join(timeout=3)
        import shutil
        shutil.rmtree(work, ignore_errors=True)
    if status.get("learner_stopped"):
        log("the learner stopped")
    return rc


def actor_main(argv: list[str] | None = None) -> int:
    """`alphaarena actor CONFIG --connect HOST:PORT --token-file F [--actors N]`."""
    from ..cli import add_config_args, load_config_args
    ap = argparse.ArgumentParser(prog="alphaarena actor",
                                 description="Run actors on this machine for a learner on another (train.bridge).")
    add_config_args(ap)
    ap.add_argument("--connect", required=True, metavar="HOST:PORT", help="the learner's bridge address")
    ap.add_argument("--token-file", required=True, help="file with the shared secret (same as the learner's train.bridge.token_file)")
    ap.add_argument("--actors", type=int, default=None, help="actor processes (default train.n_actors)")
    ap.add_argument("--rank-base", type=int, default=100, help="first actor rank (distinct per machine; >= 100)")
    args = ap.parse_args(argv)
    cfg = load_config_args(args)
    host, _, port = args.connect.rpartition(":")
    if not host or not port.isdigit():
        raise SystemExit(f"--connect expects HOST:PORT, got {args.connect!r}")
    stop = threading.Event()

    def on_signal(signum, frame):
        stop.set()
    for s in (signal.SIGINT, signal.SIGTERM):
        signal.signal(s, on_signal)
    try:
        return run_remote(cfg, host, int(port), load_token(args.token_file),
                          args.actors if args.actors is not None else cfg.train.n_actors, args.rank_base, stop)
    except (OSError, ValueError) as e:
        print(f"alphaarena actor: {e}", file=sys.stderr)
        return 1
