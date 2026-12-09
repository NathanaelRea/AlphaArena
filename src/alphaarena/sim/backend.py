"""Simulator backends. Each presents the protocol's section 5.1 call set to Python, whatever carries it:

- `ModuleBackend`: a Python extension module (PyO3) or any module with `schema()` and `Simulator` (5.1).
- `CLibBackend`: a plain shared library through ctypes (5.3).
- `ClientBackend`: a simulator in another process, over a Unix socket or the process's stdin/stdout (6).
- `JsonFramesBackend`: wraps any backend so frames are read through `encode_json` (7, P5 debug mode).

`open_backend(sim_cfg, n_envs)` builds the one a `[simulator]` config section asks for. The rest of
AlphaArena does not use backends directly; it uses `VecSim` (vec.py).

Call set (arrays are C-contiguous NumPy arrays with exactly these dtypes; outputs are written in place;
P = schema.max_players, K = number of outcome scalars):
    reset_many(env_ids i32[n], seeds u64[n], settings_json) ; step_many(env_ids, actions i32[n], done u8[n],
    status i8[n], scores f32[n,P], scalars f32[n,P,K]) ; encode_into(env_ids, bufs) ;
    encode_frames(env_ids) -> bytes ; encode_json(env_ids) -> str ; last_error(env_id) -> str | None ;
    snapshot_many(env_ids, handles u64[n]) ; restore_many(env_ids, handles) ; release_many(handles) ;
    reference_actions(env_ids, out i32[n]) ; describe(env_id) -> str ;
    step_encode(env_ids, actions, done, status, scores, scalars, bufs) ; close()
"""
from __future__ import annotations

import ctypes
import importlib
import importlib.util
import json
import os
import socket
import struct
import subprocess
import sys
import tempfile
import time
import weakref
from pathlib import Path

import numpy as np

from ..config import SimulatorConfig
from ..frames import decode_frames_into, json_into
from ..schema import Schema


class SimulatorError(RuntimeError):
    """The simulator failed a call (misuse, a crash, a lost connection), as opposed to a game-level error."""


class CapabilityError(SimulatorError):
    """A call needs a capability the simulator does not declare."""


CAPABILITY_CALLS = {
    "snapshot_restore": ("snapshot_many", "restore_many", "release_many"),
    "reference_bot": ("reference_actions",),
    "json_frames": ("encode_json",),
    "describe": ("describe",),
}


class Backend:
    """Base class: the section 5.1 call set. Optional calls raise CapabilityError unless overridden."""

    kind = "?"
    schema_json: str = ""
    n_envs: int = 0
    _schema: Schema | None = None

    @property
    def schema(self) -> Schema:
        if self._schema is None:
            self._schema = Schema.from_json(self.schema_json)
        return self._schema

    def reset_many(self, env_ids, seeds, settings_json: str) -> None:
        raise NotImplementedError

    def step_many(self, env_ids, actions, done, status, scores, scalars) -> None:
        raise NotImplementedError

    def encode_into(self, env_ids, bufs) -> None:
        raise NotImplementedError

    def encode_frames(self, env_ids) -> bytes:
        raise NotImplementedError

    def last_error(self, env_id: int) -> str | None:
        raise NotImplementedError

    def step_encode(self, env_ids, actions, done, status, scores, scalars, bufs) -> None:
        """step_many then encode_into for the same envs; one round trip where the transport allows it."""
        self.step_many(env_ids, actions, done, status, scores, scalars)
        self.encode_into(env_ids, bufs)

    def _missing(self, call: str):
        raise CapabilityError(f"{self.kind} backend for {self.schema.game!r} does not provide {call}")

    def encode_json(self, env_ids) -> str:
        self._missing("encode_json (capability json_frames)")

    def snapshot_many(self, env_ids, handles) -> None:
        self._missing("snapshot_many (capability snapshot_restore)")

    def restore_many(self, env_ids, handles) -> None:
        self._missing("restore_many (capability snapshot_restore)")

    def release_many(self, handles) -> None:
        self._missing("release_many (capability snapshot_restore)")

    def reference_actions(self, env_ids, out) -> None:
        self._missing("reference_actions (capability reference_bot)")

    def describe(self, env_id: int) -> str:
        self._missing("describe (capability describe)")

    def close(self) -> None:
        pass


# ---- Python module (PyO3) ----------------------------------------------------------------------

class ModuleBackend(Backend):
    """`module.Simulator(n_envs, options_json)`; its methods are bound directly, so calls cost nothing extra."""

    kind = "pyo3"

    def __init__(self, module, n_envs: int, options: dict | None = None):
        if isinstance(module, str):
            module = import_simulator_module(module)
        if not hasattr(module, "Simulator"):
            raise SimulatorError(f"module {module.__name__!r} has no `Simulator` class (protocol section 5.1)")
        self.module = module
        self.n_envs = int(n_envs)
        try:
            self.sim = module.Simulator(self.n_envs, json.dumps(options or {}))
        except Exception as e:
            raise SimulatorError(f"{module.__name__}.Simulator({self.n_envs}, options) failed: {e}") from e
        self.schema_json = _text(self.sim.schema())
        for name in ("reset_many", "step_many", "encode_into", "encode_frames"):
            if not hasattr(self.sim, name):
                raise SimulatorError(f"{module.__name__}.Simulator has no {name}()")
            setattr(self, name, getattr(self.sim, name))
        for calls in CAPABILITY_CALLS.values():
            for name in calls:
                if hasattr(self.sim, name):
                    setattr(self, name, getattr(self.sim, name))
        self._last_error = self.sim.last_error

    def last_error(self, env_id: int) -> str | None:
        return self._last_error(int(env_id)) or None

    def close(self) -> None:
        sim, self.sim = getattr(self, "sim", None), None
        if sim is not None and hasattr(sim, "close"):
            sim.close()


def import_simulator_module(name: str):
    try:
        return importlib.import_module(name)
    except ImportError as e:
        raise SimulatorError(f"cannot import simulator module {name!r}: {e}") from e


def _text(s) -> str:
    return s.decode("utf-8") if isinstance(s, (bytes, bytearray)) else str(s)


# ---- C library (ctypes) ------------------------------------------------------------------------

class _EntityBuffers(ctypes.Structure):
    _fields_ = [("count", ctypes.c_void_p), ("ids", ctypes.c_void_p), ("fields", ctypes.c_void_p)]


class _Buffers(ctypes.Structure):
    _fields_ = [("to_play", ctypes.c_void_p), ("entities", ctypes.c_void_p), ("action_count", ctypes.c_void_p),
                ("action_type", ctypes.c_void_p), ("action_id", ctypes.c_void_p), ("action_slots", ctypes.c_void_p),
                ("action_fields", ctypes.c_void_p)]


_P, _I32, _I64 = ctypes.c_void_p, ctypes.c_int32, ctypes.c_int64
_C_FUNCS = {   # name: (restype, argtypes, required)
    "aa_schema": (_I64, [_P, _I64], True),
    "aa_new": (_P, [_I32, ctypes.c_char_p], True),
    "aa_free": (None, [_P], True),
    "aa_reset_many": (_I32, [_P, _I32, _P, _P, ctypes.c_char_p], True),
    "aa_step_many": (_I32, [_P, _I32, _P, _P, _P, _P, _P, _P], True),
    "aa_encode_into": (_I32, [_P, _I32, _P, ctypes.POINTER(_Buffers)], True),
    "aa_encode_frames": (_I64, [_P, _I32, _P, _P, _I64], True),
    "aa_last_error": (_I64, [_P, _I32, _P, _I64], True),
    "aa_encode_json": (_I64, [_P, _I32, _P, _P, _I64], False),
    "aa_snapshot_many": (_I32, [_P, _I32, _P, _P], False),
    "aa_restore_many": (_I32, [_P, _I32, _P, _P], False),
    "aa_release_many": (_I32, [_P, _I32, _P], False),
    "aa_reference_actions": (_I32, [_P, _I32, _P, _P], False),
    "aa_describe": (_I64, [_P, _I32, _P, _I64], False),
}
_C_CAPABILITY_FUNCS = {"snapshot_restore": ("aa_snapshot_many", "aa_restore_many", "aa_release_many"),
                       "reference_bot": ("aa_reference_actions",), "json_frames": ("aa_encode_json",),
                       "describe": ("aa_describe",)}


def resolve_library(library: str) -> str:
    """A path to a shared library, or a dotted Python module name whose extension file is the library."""
    p = Path(library).expanduser()
    if p.exists():
        return str(p.resolve())
    if "/" not in library and not library.endswith((".so", ".dylib", ".dll")):
        try:
            spec = importlib.util.find_spec(library)
        except (ImportError, ValueError):
            spec = None
        if spec is not None and spec.origin and os.path.exists(spec.origin):
            return spec.origin
    raise SimulatorError(f"simulator library {library!r} not found (a path, or an importable extension module name)")


def _load_cdll(path: str) -> tuple[ctypes.CDLL, dict]:
    try:
        lib = ctypes.CDLL(path)
    except OSError as e:
        raise SimulatorError(f"cannot load simulator library {path}: {e}") from e
    fns = {}
    for name, (res, args, required) in _C_FUNCS.items():
        try:
            f = getattr(lib, name)
        except AttributeError:
            if required:
                raise SimulatorError(f"{path} does not export {name} (protocol section 5.3)") from None
            continue
        f.restype, f.argtypes = res, args
        fns[name] = f
    return lib, fns


def _c_bytes(fn, args: tuple, cap: int = 1 << 16) -> bytes:
    """Call a `(..., out, cap) -> needed length` function, retrying with a bigger buffer."""
    while True:
        buf = ctypes.create_string_buffer(cap)
        n = fn(*args, buf, cap)
        if n < 0:
            raise SimulatorError(f"{fn.__name__} failed ({n})")
        if n <= cap:
            return ctypes.string_at(buf, n)
        cap = int(n)


def c_schema_json(library: str) -> str:
    _, fns = _load_cdll(resolve_library(library))
    return _c_bytes(fns["aa_schema"], ()).decode("utf-8")


class CLibBackend(Backend):
    """The C interface of section 5.3, loaded with ctypes (which releases the GIL during each call)."""

    kind = "capi"

    def __init__(self, library: str, n_envs: int, options: dict | None = None):
        self.path = resolve_library(library)
        self.lib, self.fns = _load_cdll(self.path)
        self.schema_json = _c_bytes(self.fns["aa_schema"], ()).decode("utf-8")
        for cap, names in _C_CAPABILITY_FUNCS.items():
            missing = [n for n in names if n not in self.fns]
            if self.schema.has(cap) and missing:
                raise SimulatorError(f"{self.path} declares {cap} but does not export {missing}")
        self.n_envs = int(n_envs)
        self.sim = self.fns["aa_new"](self.n_envs, json.dumps(options or {}).encode("utf-8"))
        if not self.sim:
            raise SimulatorError(f"aa_new({self.n_envs}, options) returned NULL ({self.path})")
        self._out = ctypes.create_string_buffer(1 << 16)
        self._buf_cache: tuple | None = None
        self._finalizer = weakref.finalize(self, self.fns["aa_free"], self.sim)

    def _check(self, rc: int, call: str) -> None:
        if rc != 0:
            raise SimulatorError(f"{call} failed ({rc}): {self._error(-1) or 'no message'}")

    def _error(self, env_id: int) -> str:
        return _c_bytes(self.fns["aa_last_error"], (self.sim, env_id), 1024).decode("utf-8", "replace")

    def _out_bytes(self, name: str, *args) -> bytes:
        fn = self.fns[name]
        while True:
            cap = len(self._out)
            n = fn(self.sim, *args, self._out, cap)
            if n < 0:
                raise SimulatorError(f"{name} failed ({n}): {self._error(-1) or 'no message'}")
            if n <= cap:
                return ctypes.string_at(self._out, n)
            self._out = ctypes.create_string_buffer(int(n))

    def reset_many(self, env_ids, seeds, settings_json: str) -> None:
        self._check(self.fns["aa_reset_many"](self.sim, len(env_ids), env_ids.ctypes.data, seeds.ctypes.data,
                                              settings_json.encode("utf-8")), "aa_reset_many")

    def step_many(self, env_ids, actions, done, status, scores, scalars) -> None:
        self._check(self.fns["aa_step_many"](self.sim, len(env_ids), env_ids.ctypes.data, actions.ctypes.data,
                                             done.ctypes.data, status.ctypes.data, scores.ctypes.data,
                                             scalars.ctypes.data), "aa_step_many")

    def _c_buffers(self, bufs: dict) -> _Buffers:
        c = self._buf_cache
        if c is not None and c[0] is bufs and all(bufs[k] is a for k, a in c[1]):
            return c[2]
        types = self.schema.entity_types
        ents = (_EntityBuffers * max(len(types), 1))()
        for i, t in enumerate(types):
            ents[i].count = bufs[f"{t.name}.count"].ctypes.data
            ents[i].ids = bufs[f"{t.name}.ids"].ctypes.data
            ents[i].fields = bufs[f"{t.name}.fields"].ctypes.data
        cb = _Buffers(bufs["to_play"].ctypes.data, ctypes.addressof(ents), bufs["actions.count"].ctypes.data,
                      bufs["actions.type"].ctypes.data, bufs["actions.id"].ctypes.data, bufs["actions.slots"].ctypes.data,
                      bufs["actions.fields"].ctypes.data)
        cb._keep = ents
        self._buf_cache = (bufs, tuple(bufs.items()), cb)
        return cb

    def encode_into(self, env_ids, bufs) -> None:
        self._check(self.fns["aa_encode_into"](self.sim, len(env_ids), env_ids.ctypes.data,
                                               ctypes.byref(self._c_buffers(bufs))), "aa_encode_into")

    def encode_frames(self, env_ids) -> bytes:
        return self._out_bytes("aa_encode_frames", len(env_ids), env_ids.ctypes.data)

    def encode_json(self, env_ids) -> str:
        if "aa_encode_json" not in self.fns:
            return super().encode_json(env_ids)
        return self._out_bytes("aa_encode_json", len(env_ids), env_ids.ctypes.data).decode("utf-8")

    def last_error(self, env_id: int) -> str | None:
        return self._error(int(env_id)) or None

    def snapshot_many(self, env_ids, handles) -> None:
        if "aa_snapshot_many" not in self.fns:
            return super().snapshot_many(env_ids, handles)
        self._check(self.fns["aa_snapshot_many"](self.sim, len(env_ids), env_ids.ctypes.data, handles.ctypes.data),
                    "aa_snapshot_many")

    def restore_many(self, env_ids, handles) -> None:
        if "aa_restore_many" not in self.fns:
            return super().restore_many(env_ids, handles)
        self._check(self.fns["aa_restore_many"](self.sim, len(env_ids), env_ids.ctypes.data, handles.ctypes.data),
                    "aa_restore_many")

    def release_many(self, handles) -> None:
        if "aa_release_many" not in self.fns:
            return super().release_many(handles)
        self._check(self.fns["aa_release_many"](self.sim, len(handles), handles.ctypes.data), "aa_release_many")

    def reference_actions(self, env_ids, out) -> None:
        if "aa_reference_actions" not in self.fns:
            return super().reference_actions(env_ids, out)
        self._check(self.fns["aa_reference_actions"](self.sim, len(env_ids), env_ids.ctypes.data, out.ctypes.data),
                    "aa_reference_actions")

    def describe(self, env_id: int) -> str:
        if "aa_describe" not in self.fns:
            return super().describe(env_id)
        return self._out_bytes("aa_describe", int(env_id)).decode("utf-8")

    def close(self) -> None:
        self._buf_cache = None
        self._finalizer()


# ---- vectorized frame batch decoding -----------------------------------------------------------

class _BatchLayout:
    """Per-schema constants for `decode_batch_into`."""

    def __init__(self, schema: Schema):
        T = len(schema.entity_types)
        self.T = T
        self.header = struct.Struct(f"<IIIII{T}I")     # magic, length, n_entity_types, n_actions, to_play, counts
        self.capacity = np.array([t.capacity for t in schema.entity_types], np.int64)
        S, G, A = schema.max_slots, schema.n_action_fields, schema.max_actions
        self.max_actions = A
        # one segment per array in frame order: (buffer key, float?, elements per entity/action, row size)
        self.segments: list[tuple[str, bool, int, int]] = []
        for t in schema.entity_types:
            self.segments.append((f"{t.name}.ids", False, 1, t.capacity))
            self.segments.append((f"{t.name}.fields", True, t.n_fields, t.capacity * t.n_fields))
        self.segments += [("actions.type", False, 1, A), ("actions.id", False, 1, A),
                          ("actions.slots", False, S, A * S), ("actions.fields", True, G, A * G)]
        self.count_keys = [f"{t.name}.count" for t in schema.entity_types]


_LAYOUTS: dict[str, _BatchLayout] = {}


def decode_batch_into(schema: Schema, data, bufs: dict[str, np.ndarray], offset: int = 0, n_expected: int | None = None) -> int:
    """Decode a frame batch into rows 0..n-1, like `frames.decode_frames_into` but with a handful of NumPy
    gathers per array instead of per-frame Python work. Returns the offset after the batch."""
    from ..frames import MAGIC, FrameError
    lay = _LAYOUTS.get(schema.hash)
    if lay is None:
        lay = _LAYOUTS[schema.hash] = _BatchLayout(schema)
    mv = memoryview(data).cast("B") if memoryview(data).format != "B" else memoryview(data)
    if len(mv) < offset + 4:
        raise FrameError("truncated frame batch")
    (n,) = _U32.unpack_from(mv, offset)
    if n_expected is not None and n != n_expected:
        raise FrameError(f"frame batch holds {n} frames, expected {n_expected}")
    T, hdr = lay.T, lay.header
    heads, pos, end = [], offset + 4, len(mv)
    try:
        for _ in range(n):
            h = hdr.unpack_from(mv, pos)
            heads.append(h)
            if h[1] < hdr.size or h[1] % 4 or pos + h[1] > end:
                raise FrameError(f"frame length {h[1]} out of range or not a multiple of 4")
            pos += h[1]
    except struct.error:
        raise FrameError("truncated frame") from None
    if not n:
        return pos
    H = np.array(heads, np.int64)
    if (H[:, 0] != MAGIC).any():
        raise FrameError(f"bad frame magic {int(H[H[:, 0] != MAGIC][0, 0]):#x}")
    if (H[:, 2] != T).any():
        raise FrameError(f"frame has {int(H[H[:, 2] != T][0, 2])} entity types, schema has {T}")
    counts, na, to_play = H[:, 5:], H[:, 3], H[:, 4]
    if (counts > lay.capacity).any():
        r, t = np.argwhere(counts > lay.capacity)[0]
        raise FrameError(f"{schema.entity_types[t].name}: count {counts[r, t]} exceeds capacity {lay.capacity[t]}")
    if (na > lay.max_actions).any():
        raise FrameError(f"{int(na.max())} actions exceed max_actions {lay.max_actions}")
    lens = np.empty((n, len(lay.segments)), np.int64)
    for j, (_, _, per, _) in enumerate(lay.segments):
        lens[:, j] = (counts[:, j // 2] if j < 2 * T else na) * per
    words = (H[:, 1] // 4)
    if ((5 + T + lens.sum(1)) != words).any():
        raise FrameError("frame length does not match its counts")
    base = offset + 4
    w_i = np.frombuffer(mv, "<i4", (pos - base) // 4, base)
    w_f = w_i.view("<f4")
    starts = np.empty(n, np.int64)
    starts[0] = 0
    np.cumsum(words[:-1], out=starts[1:])
    seg_off = starts[:, None] + (5 + T) + np.cumsum(lens, 1) - lens
    rows = np.arange(n, dtype=np.int64)
    for j, (key, is_float, _, rowsize) in enumerate(lay.segments):
        L = lens[:, j]
        tot = int(L.sum())
        if not tot:
            continue
        excl = np.cumsum(L) - L
        J = np.arange(tot, dtype=np.int64)
        src = np.repeat(seg_off[:, j] - excl, L) + J
        dst = np.repeat(rows * rowsize - excl, L) + J
        a = bufs[key]
        if not a.flags.c_contiguous:
            raise ValueError(f"buffer {key!r} must be C-contiguous")
        a.reshape(-1)[dst] = (w_f if is_float else w_i)[src]
    for t, k in enumerate(lay.count_keys):
        bufs[k][:n] = counts[:, t]
    bufs["actions.count"][:n] = na
    bufs["to_play"][:n] = to_play
    return pos


# ---- out of process (section 6) ----------------------------------------------------------------

OP_SCHEMA, OP_NEW, OP_RESET, OP_STEP, OP_ENCODE, OP_STEP_ENCODE, OP_SNAPSHOT, OP_RESTORE, OP_RELEASE, \
    OP_REFERENCE, OP_LAST_ERROR, OP_DESCRIBE, OP_ENCODE_JSON, OP_CLOSE = range(1, 15)
OP_NAMES = {OP_SCHEMA: "SCHEMA", OP_NEW: "NEW", OP_RESET: "RESET", OP_STEP: "STEP", OP_ENCODE: "ENCODE",
            OP_STEP_ENCODE: "STEP_ENCODE", OP_SNAPSHOT: "SNAPSHOT", OP_RESTORE: "RESTORE", OP_RELEASE: "RELEASE",
            OP_REFERENCE: "REFERENCE", OP_LAST_ERROR: "LAST_ERROR", OP_DESCRIBE: "DESCRIBE",
            OP_ENCODE_JSON: "ENCODE_JSON", OP_CLOSE: "CLOSE"}
_U32 = struct.Struct("<I")
_I32S = struct.Struct("<i")
_HDR = struct.Struct("<II")       # length, opcode (request) or status (response)


class StreamClosed(SimulatorError):
    """The other side closed the connection."""


class Stream:
    """A byte stream carrying section 6 messages: a connected Unix socket, or a pair of pipe file objects."""

    def __init__(self, sock: socket.socket | None = None, rfile=None, wfile=None):
        self.sock, self.rfile, self.wfile = sock, rfile, wfile
        self._buf = bytearray(1 << 16)

    def send(self, data) -> None:
        if self.sock is not None:
            self.sock.sendall(data)
            return
        mv = memoryview(data).cast("B")
        while mv:
            n = self.wfile.write(mv)
            if n is None:
                raise StreamClosed("pipe write would block")
            mv = mv[n:]
        self.wfile.flush()

    def recv_exact(self, n: int) -> memoryview:
        """Read exactly n bytes into an internal buffer; the view is valid until the next read."""
        if len(self._buf) < n:
            self._buf = bytearray(max(n, 2 * len(self._buf)))
        mv = memoryview(self._buf)[:n]
        got = 0
        while got < n:
            k = self.sock.recv_into(mv[got:]) if self.sock is not None else self.rfile.readinto(mv[got:])
            if not k:
                raise StreamClosed("connection closed by the other side")
            got += k
        return mv

    def read_message(self) -> tuple[int, memoryview] | None:
        """(opcode or status, payload view), or None on a clean end of stream before a message."""
        try:
            (length,) = _U32.unpack(self.recv_exact(4))
        except StreamClosed:
            return None
        if length < 4:
            raise SimulatorError(f"bad message length {length}")
        body = self.recv_exact(length)
        (code,) = _U32.unpack_from(body)
        return code, body[4:]

    def write_message(self, code: int, *parts) -> None:
        n = 4 + sum(memoryview(p).nbytes for p in parts)
        self.send(b"".join((_HDR.pack(n, code), *parts)))

    def close(self) -> None:
        for f in (self.sock, self.wfile, self.rfile):
            if f is not None:
                try:
                    f.close()
                except OSError:
                    pass


def _cleanup_process(proc: subprocess.Popen | None, stream: Stream | None, socket_dir: str | None) -> None:
    """Close the stream and stop a simulator process we started. A pipe server exits when its stdin closes;
    a socket server keeps listening for more connections, so it gets SIGTERM straight away."""
    if stream is not None:
        stream.close()
    if proc is not None and proc.poll() is None:
        if proc.stdin is None:                      # started for a socket: no pipe to close
            proc.terminate()
        try:
            proc.wait(timeout=3)
        except subprocess.TimeoutExpired:
            proc.terminate()
            try:
                proc.wait(timeout=3)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait()
    if socket_dir is not None:
        try:
            for f in os.listdir(socket_dir):
                os.unlink(os.path.join(socket_dir, f))
            os.rmdir(socket_dir)
        except OSError:
            pass


def expand_command(command: list[str], *, socket_path: str | None = None, config_path: str | None = None) -> list[str]:
    """Replace `{python}`, `{socket}`, `{config}` and `{config_dir}` in a simulator command."""
    subs = {"{python}": sys.executable, "{socket}": socket_path or "", "{config}": config_path or "",
            "{config_dir}": str(Path(config_path).parent) if config_path else "."}
    out = []
    for arg in command:
        for k, v in subs.items():
            arg = arg.replace(k, v)
        out.append(arg)
    return out


def connect(sim_cfg: SimulatorConfig, config_path: str | None = None) -> tuple[Stream, subprocess.Popen | None, str | None]:
    """Open a section 6 connection as `[simulator]` says. Returns (stream, started process or None, temp dir or None)."""
    kind, cmd, timeout = sim_cfg.kind, sim_cfg.command, float(sim_cfg.connect_timeout)
    if kind == "pipe":
        if not cmd:
            raise SimulatorError("simulator.kind = 'pipe' needs simulator.command")
        argv = expand_command(cmd, config_path=config_path)
        try:
            proc = subprocess.Popen(argv, stdin=subprocess.PIPE, stdout=subprocess.PIPE, bufsize=0)
        except OSError as e:
            raise SimulatorError(f"cannot start simulator command {argv}: {e}") from e
        return Stream(rfile=proc.stdout, wfile=proc.stdin), proc, None
    if kind != "socket":
        raise SimulatorError(f"connect() is for socket and pipe simulators, not {kind!r}")
    path, tmp, proc = sim_cfg.socket, None, None
    if not path and not cmd:
        raise SimulatorError("simulator.kind = 'socket' needs simulator.socket (and/or simulator.command)")
    if not path:
        tmp = tempfile.mkdtemp(prefix="aa-sim-")
        path = os.path.join(tmp, "sim.sock")
    if cmd:
        argv = expand_command(cmd, socket_path=path, config_path=config_path)
        try:
            proc = subprocess.Popen(argv, stdin=subprocess.DEVNULL)
        except OSError as e:
            raise SimulatorError(f"cannot start simulator command {argv}: {e}") from e
    deadline = time.monotonic() + timeout
    while True:
        s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        try:
            s.connect(path)
            return Stream(sock=s), proc, tmp
        except (FileNotFoundError, ConnectionRefusedError) as e:
            s.close()
            if proc is not None and proc.poll() is not None:
                _cleanup_process(None, None, tmp)
                raise SimulatorError(f"simulator command exited with code {proc.returncode} before listening on {path}") from e
            if time.monotonic() > deadline:
                _cleanup_process(proc, None, tmp)
                raise SimulatorError(f"cannot connect to simulator socket {path} within {timeout:g}s: {e}") from e
            time.sleep(0.02)


class ClientBackend(Backend):
    """Section 6 client: every call is one batched request; `step_encode` is one STEP_ENCODE round trip."""

    def __init__(self, stream: Stream, n_envs: int, options: dict | None = None, *, kind: str = "socket",
                 proc: subprocess.Popen | None = None, socket_dir: str | None = None):
        self.kind, self.stream, self.proc = kind, stream, proc
        self._finalizer = weakref.finalize(self, _cleanup_process, proc, stream, socket_dir)
        try:
            self.schema_json = bytes(self._call(OP_SCHEMA)).decode("utf-8")
            self.n_envs = int(n_envs)
            self._call(OP_NEW, _U32.pack(self.n_envs), json.dumps(options or {}).encode("utf-8"))
        except BaseException:
            self._finalizer()
            raise
        self._P, self._K = self.schema.max_players, len(self.schema.outcome_scalars)

    @classmethod
    def open(cls, sim_cfg: SimulatorConfig, n_envs: int, config_path: str | None = None) -> "ClientBackend":
        stream, proc, tmp = connect(sim_cfg, config_path)
        return cls(stream, n_envs, sim_cfg.options, kind=sim_cfg.kind, proc=proc, socket_dir=tmp)

    def _call(self, op: int, *parts) -> memoryview:
        if not self._finalizer.alive:
            raise SimulatorError("simulator connection is closed")
        try:
            self.stream.write_message(op, *parts)
            msg = self.stream.read_message()
        except (OSError, StreamClosed) as e:
            raise SimulatorError(f"lost connection to the simulator during {OP_NAMES[op]}: {e}{self._exit_note()}") from e
        if msg is None:
            raise SimulatorError(f"simulator closed the connection during {OP_NAMES[op]}{self._exit_note()}")
        status, payload = msg
        if status != 0:
            raise SimulatorError(f"simulator {OP_NAMES[op]} failed: {bytes(payload).decode('utf-8', 'replace')}")
        return payload

    def _exit_note(self) -> str:
        if self.proc is not None and self.proc.poll() is not None:
            return f" (simulator process exited with code {self.proc.returncode})"
        return ""

    def reset_many(self, env_ids, seeds, settings_json: str) -> None:
        self._call(OP_RESET, _U32.pack(len(env_ids)), seeds.astype("<u8", copy=False), env_ids.astype("<i4", copy=False),
                   settings_json.encode("utf-8"))

    def _read_step(self, payload: memoryview, n: int, done, status, scores, scalars) -> int:
        """STEP response: i32 done[n], i32 status[n], f32 scores[n*P], f32 scalars[n*P*K]. Returns its size."""
        P, K = self._P, self._K
        size = 4 * n * (2 + P + P * K)
        if len(payload) < size:
            raise SimulatorError(f"STEP response too short ({len(payload)} bytes for {n} envs)")
        done[:n] = np.frombuffer(payload, "<i4", n, 0)
        status[:n] = np.frombuffer(payload, "<i4", n, 4 * n)
        scores[:n] = np.frombuffer(payload, "<f4", n * P, 8 * n).reshape(n, P)
        if K:
            scalars[:n] = np.frombuffer(payload, "<f4", n * P * K, 4 * n * (2 + P)).reshape(n, P, K)
        return size

    def step_many(self, env_ids, actions, done, status, scores, scalars) -> None:
        n = len(env_ids)
        p = self._call(OP_STEP, _U32.pack(n), env_ids.astype("<i4", copy=False), actions.astype("<i4", copy=False))
        self._read_step(p, n, done, status, scores, scalars)

    def _decode(self, payload, n: int, bufs, offset: int = 0) -> None:
        if n >= 8:          # the vectorized decoder has ~100 us of fixed cost; per frame it is ~6x cheaper
            end = decode_batch_into(self.schema, payload, bufs, offset, n)
        else:
            end = decode_frames_into(self.schema, payload, bufs, offset, range(n))
        if end != len(payload):
            raise SimulatorError(f"frame batch has {len(payload) - end} trailing bytes")

    def step_encode(self, env_ids, actions, done, status, scores, scalars, bufs) -> None:
        n = len(env_ids)
        p = self._call(OP_STEP_ENCODE, _U32.pack(n), env_ids.astype("<i4", copy=False), actions.astype("<i4", copy=False))
        self._decode(p, n, bufs, self._read_step(p, n, done, status, scores, scalars))

    def encode_into(self, env_ids, bufs) -> None:
        n = len(env_ids)
        self._decode(self._call(OP_ENCODE, _U32.pack(n), env_ids.astype("<i4", copy=False)), n, bufs)

    def encode_frames(self, env_ids) -> bytes:
        return bytes(self._call(OP_ENCODE, _U32.pack(len(env_ids)), env_ids.astype("<i4", copy=False)))

    def encode_json(self, env_ids) -> str:
        if not self.schema.has("json_frames"):
            return super().encode_json(env_ids)
        return bytes(self._call(OP_ENCODE_JSON, _U32.pack(len(env_ids)), env_ids.astype("<i4", copy=False))).decode("utf-8")

    def last_error(self, env_id: int) -> str | None:
        return bytes(self._call(OP_LAST_ERROR, _I32S.pack(int(env_id)))).decode("utf-8", "replace") or None

    def snapshot_many(self, env_ids, handles) -> None:
        if not self.schema.has("snapshot_restore"):
            return super().snapshot_many(env_ids, handles)
        n = len(env_ids)
        p = self._call(OP_SNAPSHOT, _U32.pack(n), env_ids.astype("<i4", copy=False))
        (m,) = _U32.unpack_from(p)
        if m != n or len(p) < 4 + 8 * n:
            raise SimulatorError(f"SNAPSHOT returned {m} handles for {n} envs")
        handles[:n] = np.frombuffer(p, "<u8", n, 4)

    def restore_many(self, env_ids, handles) -> None:
        if not self.schema.has("snapshot_restore"):
            return super().restore_many(env_ids, handles)
        self._call(OP_RESTORE, _U32.pack(len(env_ids)), handles.astype("<u8", copy=False),
                   env_ids.astype("<i4", copy=False))

    def release_many(self, handles) -> None:
        if not self.schema.has("snapshot_restore"):
            return super().release_many(handles)
        self._call(OP_RELEASE, _U32.pack(len(handles)), handles.astype("<u8", copy=False))

    def reference_actions(self, env_ids, out) -> None:
        if not self.schema.has("reference_bot"):
            return super().reference_actions(env_ids, out)
        n = len(env_ids)
        out[:n] = np.frombuffer(self._call(OP_REFERENCE, _U32.pack(n), env_ids.astype("<i4", copy=False)), "<i4", n)

    def describe(self, env_id: int) -> str:
        if not self.schema.has("describe"):
            return super().describe(env_id)
        return bytes(self._call(OP_DESCRIBE, _I32S.pack(int(env_id)))).decode("utf-8", "replace")

    def close(self) -> None:
        if self._finalizer.alive:
            try:
                self.stream.write_message(OP_CLOSE)
                self.stream.read_message()
            except (OSError, SimulatorError):
                pass
            self._finalizer()


# ---- JSON frames (P5) --------------------------------------------------------------------------

class JsonFramesBackend(Backend):
    """Reads every frame through `encode_json` + `frames.json_into` (slower; for debugging and new simulators)."""

    def __init__(self, inner: Backend):
        self.inner = inner
        self.kind = f"{inner.kind}+json"
        self.schema_json, self.n_envs, self._schema = inner.schema_json, inner.n_envs, inner.schema
        if not self.schema.has("json_frames"):
            raise CapabilityError(f"simulator.frames = 'json' needs the json_frames capability; {self.schema.game!r} "
                                  f"declares {sorted(self.schema.capabilities)}")
        for name in ("reset_many", "step_many", "encode_frames", "encode_json", "last_error", "snapshot_many",
                     "restore_many", "release_many", "reference_actions", "describe", "close"):
            setattr(self, name, getattr(inner, name))

    def encode_into(self, env_ids, bufs) -> None:
        frames = json.loads(self.inner.encode_json(env_ids))
        if not isinstance(frames, list) or len(frames) != len(env_ids):
            raise SimulatorError(f"encode_json returned {len(frames) if isinstance(frames, list) else type(frames).__name__}"
                                 f" frames for {len(env_ids)} envs")
        for r, f in enumerate(frames):
            json_into(self.schema, f, bufs, r)

    def step_encode(self, env_ids, actions, done, status, scores, scalars, bufs) -> None:
        self.inner.step_many(env_ids, actions, done, status, scores, scalars)
        self.encode_into(env_ids, bufs)


# ---- factory -----------------------------------------------------------------------------------

def open_backend(sim_cfg: SimulatorConfig, n_envs: int, config_path: str | None = None) -> Backend:
    """The backend `[simulator]` describes, with `n_envs` envs, wrapped for JSON frames if `frames = "json"`."""
    if n_envs < 1:
        raise ValueError(f"n_envs must be >= 1, got {n_envs}")
    kind = sim_cfg.kind
    if kind == "pyo3":
        if not sim_cfg.module:
            raise SimulatorError("simulator.kind = 'pyo3' needs simulator.module")
        b: Backend = ModuleBackend(sim_cfg.module, n_envs, sim_cfg.options)
    elif kind == "capi":
        if not sim_cfg.library:
            raise SimulatorError("simulator.kind = 'capi' needs simulator.library")
        b = CLibBackend(sim_cfg.library, n_envs, sim_cfg.options)
    elif kind in ("socket", "pipe"):
        b = ClientBackend.open(sim_cfg, n_envs, config_path)
    else:
        raise SimulatorError(f"unknown simulator.kind {kind!r}")
    if sim_cfg.frames == "json":
        try:
            b = JsonFramesBackend(b)
        except BaseException:
            b.close()
            raise
    return b


def load_schema_json(sim_cfg: SimulatorConfig, config_path: str | None = None) -> str:
    """The simulator's schema without creating envs (module `schema()`, `aa_schema`, or SCHEMA then CLOSE)."""
    kind = sim_cfg.kind
    if kind == "pyo3":
        mod = import_simulator_module(sim_cfg.module or "")
        if hasattr(mod, "schema") and not sim_cfg.options:     # options may change the schema: ask an instance
            return _text(mod.schema())
        b = ModuleBackend(mod, 1, sim_cfg.options)
        try:
            return b.schema_json
        finally:
            b.close()
    if kind == "capi":
        return c_schema_json(sim_cfg.library or "")
    stream, proc, tmp = connect(sim_cfg, config_path)
    try:
        stream.write_message(OP_SCHEMA)
        msg = stream.read_message()
        if msg is None or msg[0] != 0:
            raise SimulatorError(f"SCHEMA failed: {bytes(msg[1]).decode('utf-8', 'replace') if msg else 'connection closed'}")
        text = bytes(msg[1]).decode("utf-8")
        try:
            stream.write_message(OP_CLOSE)
            stream.read_message()
        except (OSError, SimulatorError):
            pass
        return text
    finally:
        _cleanup_process(proc, stream, tmp)
