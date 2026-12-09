# Adapted from AlphaDefect (https://github.com/hmty-CHEN/AlphaDefect-Public, MIT, (c) 2026 Qiyue Chen), python/sts2env/protocol.py at 51b6ccb.
"""Frame codecs (protocol P2 binary, P5 JSON) and frame validation.

A *row* is one env's frame inside the buffers from `schema.allocate_buffers`. The binary codec reads
frames with `np.frombuffer` views (no copy); `decode_frame_into` copies those views into buffers.
Layout: docs/protocol.md section 3.
"""
from __future__ import annotations

import struct

import numpy as np

from .schema import Schema

MAGIC = 0x31464141  # bytes b"AAF1" read as little-endian u32
_U32 = struct.Struct("<I")
_HDR = struct.Struct("<IIIII")  # magic, byte_length, n_entity_types, n_actions, to_play


class FrameError(ValueError):
    """A frame is malformed or does not match the schema."""


# ---- binary (P2) ------------------------------------------------------------------------------

def encode_frame(schema: Schema, bufs: dict[str, np.ndarray], row: int) -> bytes:
    S, G = schema.max_slots, schema.n_action_fields
    na = int(bufs["actions.count"][row])
    counts = [int(bufs[f"{t.name}.count"][row]) for t in schema.entity_types]
    parts = [b"", np.asarray(counts, "<u4").tobytes()]
    for t, c in zip(schema.entity_types, counts):
        parts.append(np.ascontiguousarray(bufs[f"{t.name}.ids"][row, :c], "<i4").tobytes())
        parts.append(np.ascontiguousarray(bufs[f"{t.name}.fields"][row, :c, :t.n_fields], "<f4").tobytes())
    parts.append(np.ascontiguousarray(bufs["actions.type"][row, :na], "<i4").tobytes())
    parts.append(np.ascontiguousarray(bufs["actions.id"][row, :na], "<i4").tobytes())
    parts.append(np.ascontiguousarray(bufs["actions.slots"][row, :na, :S], "<i4").tobytes())
    parts.append(np.ascontiguousarray(bufs["actions.fields"][row, :na, :G], "<f4").tobytes())
    body_len = sum(len(p) for p in parts)
    parts[0] = _HDR.pack(MAGIC, _HDR.size + body_len, len(schema.entity_types), na, int(bufs["to_play"][row]))
    return b"".join(parts)


def encode_frames(schema: Schema, bufs: dict[str, np.ndarray], rows) -> bytes:
    rows = list(rows)
    return _U32.pack(len(rows)) + b"".join(encode_frame(schema, bufs, r) for r in rows)


def empty_frame(schema: Schema) -> bytes:
    """The frame sent for a game that is done (no entities, no actions)."""
    n = len(schema.entity_types)
    return _HDR.pack(MAGIC, _HDR.size + 4 * n, n, 0, 0) + bytes(4 * n)


def frame_views(schema: Schema, data, offset: int = 0) -> tuple[dict[str, np.ndarray], int]:
    """Zero-copy views of one binary frame starting at `offset`. Returns (views, offset after the frame).

    View keys match the buffer keys without the row axis: `"{type}.ids"` int32[count],
    `"{type}.fields"` float32[count, F], `"actions.type"` etc., plus `"{type}.count"`/`"actions.count"`/`"to_play"` ints.
    """
    mv = memoryview(data)
    if len(mv) - offset < _HDR.size:
        raise FrameError("truncated frame header")
    magic, length, n_types, na, to_play = _HDR.unpack_from(mv, offset)
    if magic != MAGIC:
        raise FrameError(f"bad frame magic {magic:#x} (expected {MAGIC:#x})")
    if n_types != len(schema.entity_types):
        raise FrameError(f"frame has {n_types} entity types, schema has {len(schema.entity_types)}")
    end = offset + length
    if end > len(mv) or length % 4:
        raise FrameError("frame length out of range or not a multiple of 4")
    pos = offset + _HDR.size
    counts = np.frombuffer(mv, "<u4", n_types, pos)
    pos += 4 * n_types
    out: dict[str, np.ndarray] = {"to_play": to_play}

    def take(dtype, n, shape):
        nonlocal pos
        if pos + 4 * n > end:
            raise FrameError("frame body shorter than its counts say")
        a = np.frombuffer(mv, dtype, n, pos).reshape(shape)
        pos += 4 * n
        return a

    for t, c in zip(schema.entity_types, counts.tolist()):
        if c > t.capacity:
            raise FrameError(f"{t.name}: count {c} exceeds capacity {t.capacity}")
        out[f"{t.name}.count"] = c
        out[f"{t.name}.ids"] = take("<i4", c, (c,))
        out[f"{t.name}.fields"] = take("<f4", c * t.n_fields, (c, t.n_fields))
    if na > schema.max_actions:
        raise FrameError(f"{na} actions exceed max_actions {schema.max_actions}")
    S, G = schema.max_slots, schema.n_action_fields
    out["actions.count"] = na
    out["actions.type"] = take("<i4", na, (na,))
    out["actions.id"] = take("<i4", na, (na,))
    out["actions.slots"] = take("<i4", na * S, (na, S))
    out["actions.fields"] = take("<f4", na * G, (na, G))
    if pos != end:
        raise FrameError(f"frame length {length} does not match its contents ({pos - offset} bytes)")
    return out, end


def decode_frame_into(schema: Schema, data, offset: int, bufs: dict[str, np.ndarray], row: int) -> int:
    """Copy one binary frame into `bufs[...][row]`. Returns the offset after the frame."""
    v, end = frame_views(schema, data, offset)
    _views_into(schema, v, bufs, row)
    return end


def decode_frames_into(schema: Schema, data, bufs: dict[str, np.ndarray], offset: int = 0, rows=None) -> int:
    """Decode a frame batch (u32 n_frames, then frames) into rows 0..n-1 (or `rows`). Returns the end offset."""
    (n,) = _U32.unpack_from(memoryview(data), offset)
    offset += 4
    rows = range(n) if rows is None else list(rows)
    if len(rows) != n:
        raise FrameError(f"frame batch holds {n} frames, expected {len(rows)}")
    for r in rows:
        offset = decode_frame_into(schema, data, offset, bufs, r)
    return offset


def _views_into(schema: Schema, v: dict, bufs: dict[str, np.ndarray], row: int) -> None:
    bufs["to_play"][row] = v["to_play"]
    for t in schema.entity_types:
        c = v[f"{t.name}.count"]
        bufs[f"{t.name}.count"][row] = c
        bufs[f"{t.name}.ids"][row, :c] = v[f"{t.name}.ids"]
        bufs[f"{t.name}.fields"][row, :c] = v[f"{t.name}.fields"]
    na = v["actions.count"]
    bufs["actions.count"][row] = na
    for k in ("type", "id", "slots", "fields"):
        bufs[f"actions.{k}"][row, :na] = v[f"actions.{k}"]


# ---- JSON (P5) --------------------------------------------------------------------------------

def frame_to_json(schema: Schema, bufs: dict[str, np.ndarray], row: int) -> dict:
    S, G = schema.max_slots, schema.n_action_fields
    ents = {}
    for t in schema.entity_types:
        c = int(bufs[f"{t.name}.count"][row])
        ents[t.name] = {"ids": bufs[f"{t.name}.ids"][row, :c].tolist(),
                        "fields": bufs[f"{t.name}.fields"][row, :c, :t.n_fields].tolist()}
    na = int(bufs["actions.count"][row])
    acts = []
    for a in range(na):
        acts.append({"type": schema.action_types[int(bufs["actions.type"][row, a])].name,
                     "id": int(bufs["actions.id"][row, a]),
                     "slots": bufs["actions.slots"][row, a, :S].tolist(),
                     "fields": bufs["actions.fields"][row, a, :G].tolist()})
    return {"to_play": int(bufs["to_play"][row]), "entities": ents, "actions": acts}


def json_into(schema: Schema, obj: dict, bufs: dict[str, np.ndarray], row: int) -> None:
    """Write a JSON frame (dict) into `bufs[...][row]`. Missing entity types mean count 0; missing `to_play` means 0."""
    S, G = schema.max_slots, schema.n_action_fields
    bufs["to_play"][row] = int(obj.get("to_play", 0))
    ents = obj.get("entities", {})
    unknown = set(ents) - {t.name for t in schema.entity_types}
    if unknown:
        raise FrameError(f"JSON frame has unknown entity types {sorted(unknown)}")
    for t in schema.entity_types:
        e = ents.get(t.name, {"ids": [], "fields": []})
        ids, fields = e.get("ids", []), e.get("fields", [])
        c = len(ids)
        if c > t.capacity:
            raise FrameError(f"{t.name}: count {c} exceeds capacity {t.capacity}")
        if len(fields) != c:
            raise FrameError(f"{t.name}: {c} ids but {len(fields)} field rows")
        bufs[f"{t.name}.count"][row] = c
        if c:
            bufs[f"{t.name}.ids"][row, :c] = np.asarray(ids, np.int32)
            f = np.asarray(fields, np.float32).reshape(c, -1)
            if f.shape[1] != t.n_fields:
                raise FrameError(f"{t.name}: rows have {f.shape[1]} fields, schema has {t.n_fields}")
            bufs[f"{t.name}.fields"][row, :c] = f
    acts = obj.get("actions", [])
    if len(acts) > schema.max_actions:
        raise FrameError(f"{len(acts)} actions exceed max_actions {schema.max_actions}")
    bufs["actions.count"][row] = len(acts)
    tindex = {a.name: i for i, a in enumerate(schema.action_types)}
    for i, a in enumerate(acts):
        ty = a["type"]
        if isinstance(ty, str):
            if ty not in tindex:
                raise FrameError(f"unknown action type {ty!r}")
            ty = tindex[ty]
        bufs["actions.type"][row, i] = ty
        bufs["actions.id"][row, i] = int(a.get("id", 0))
        slots = list(a.get("slots", []))
        slots += [-1] * (S - len(slots))
        if len(slots) != S:
            raise FrameError(f"action {i}: {len(slots)} slots, schema allows {S}")
        bufs["actions.slots"][row, i, :S] = slots
        fl = a.get("fields", [0.0] * G)
        if len(fl) != G:
            raise FrameError(f"action {i}: {len(fl)} fields, schema has {G}")
        bufs["actions.fields"][row, i, :G] = np.asarray(fl, np.float32)


# ---- validation -------------------------------------------------------------------------------

def validate_row(schema: Schema, bufs: dict[str, np.ndarray], row: int, done: bool = False) -> list[str]:
    """Every way the frame in `row` breaks the schema (empty list = valid). Used by tests and `check` commands."""
    errs: list[str] = []
    tp = int(bufs["to_play"][row])
    if done and tp != 0:
        errs.append(f"finished game has to_play {tp}, must be 0")
    elif not 0 <= tp < schema.max_players:
        errs.append(f"to_play {tp} outside [0, {schema.max_players})")
    counts = {}
    for t in schema.entity_types:
        c = int(bufs[f"{t.name}.count"][row])
        counts[t.name] = c
        if not 0 <= c <= t.capacity:
            errs.append(f"{t.name}: count {c} outside [0, {t.capacity}]")
    for t in schema.entity_types:
        c = min(max(counts[t.name], 0), t.capacity)
        ids = bufs[f"{t.name}.ids"][row, :c]
        n_names = len(schema.name_lists[t.names]) if t.names else 1
        bad = np.flatnonzero((ids < 0) | (ids >= n_names))
        if bad.size:
            errs.append(f"{t.name}: ids {ids[bad][:5].tolist()} outside [0, {n_names})")
        f = bufs[f"{t.name}.fields"][row, :c]
        if c and not np.isfinite(f).all():
            errs.append(f"{t.name}: non-finite field values")
        for j, fd in enumerate(t.fields):
            col = f[:, j] if c else f[:0, 0]
            if fd.kind == "bool" and not np.isin(col, (0.0, 1.0)).all():
                errs.append(f"{t.name}.{fd.name}: bool field not 0/1")
            elif fd.kind == "cat" and ((col != np.rint(col)) | (col < 0) | (col >= fd.size)).any():
                errs.append(f"{t.name}.{fd.name}: categorical value outside [0, {fd.size})")
            elif fd.kind == "ref" and ((col != np.rint(col)) | (col < -1) | (col >= counts[fd.target])).any():
                errs.append(f"{t.name}.{fd.name}: ref outside [-1, {counts[fd.target]})")
    na = int(bufs["actions.count"][row])
    if done:
        if na != 0:
            errs.append("finished game has actions")
        return errs
    if not 1 <= na <= schema.max_actions:
        errs.append(f"actions: count {na} outside [1, {schema.max_actions}]")
        return errs
    S = schema.max_slots
    for i in range(na):
        ti = int(bufs["actions.type"][row, i])
        if not 0 <= ti < len(schema.action_types):
            errs.append(f"action {i}: type {ti} out of range")
            continue
        at = schema.action_types[ti]
        aid = int(bufs["actions.id"][row, i])
        n_names = len(schema.name_lists[at.names]) if at.names else 1
        if not 0 <= aid < n_names:
            errs.append(f"action {i} ({at.name}): id {aid} outside [0, {n_names})")
        sl = bufs["actions.slots"][row, i, :S]
        for k in range(S):
            v = int(sl[k])
            if k >= len(at.slots):
                if v != -1:
                    errs.append(f"action {i} ({at.name}): unused slot {k} is {v}, must be -1")
                continue
            s = at.slots[k]
            if v == -1 and s.optional:
                continue
            if not 0 <= v < counts[s.target]:
                errs.append(f"action {i} ({at.name}): slot {s.name} = {v} outside [0, {counts[s.target]})")
        if not np.isfinite(bufs["actions.fields"][row, i]).all():
            errs.append(f"action {i} ({at.name}): non-finite fields")
    return errs
