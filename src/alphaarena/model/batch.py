# Adapted from AlphaDefect (https://github.com/hmty-CHEN/AlphaDefect-Public, MIT, (c) 2026 Qiyue Chen), python/sts2rl/features.py at 51b6ccb.
"""Frame buffer rows -> packed batches for the network (PRD M1).

Two stages, both vectorized NumPy (no Python loop over steps or entities):

1. `pack_rows` copies decision points (steps) out of frame buffers into a `PackedFrames`: a ragged store
   where every entity type's ids and raw fields, and all actions, are concatenated across steps with
   per-step offsets. Nothing is padded. Each step keeps its acting seat (`to_play`), so trajectories can be
   split by seat in multiplayer games; the network itself ignores it, as frames are already encoded from
   the actor's perspective. Buffers get overwritten every step, so actors pack right away; `concat` and
   `select` build learner minibatches.
2. `to_batch` turns packed frames into torch tensors for `PolicyValueNet`: the input columns the spec
   keeps, global token indices for refs and action slots, per-step segment ids, and the attention layout.

Tokens. Every entity is one token, and every step adds one learned step token. Tokens are laid out by
type: all entities of type 0 (in step order), then type 1, ..., then the step tokens. An entity's global
token index is `ent_base[t] + ent_off[t][step] + i`.

Attention layout (as in AlphaDefect). Everything except the attention itself (embeddings, layer norms,
projections, feed-forward) runs on the packed tokens. Attention needs each step's tokens side by side:
- "grouped": steps are bucketed by token count into a few groups (chosen to minimise padded work) and
  padded only to the longest step of their group, never to the longest step of the batch.
- "padded": one group (pad everything to the longest step); the simplest, plain-PyTorch reference path.
- "nested": no padding; jagged nested tensors (`torch.nested`, varlen SDPA kernels).
"""
from __future__ import annotations

import os
import warnings
from dataclasses import dataclass, field, fields as dc_fields
from typing import Sequence

import numpy as np
import torch

from ..schema import Schema
from .inputs import InputSpec

ATTENTION_LAYOUTS = ("grouped", "padded", "nested")
MAX_GROUPS = 4          # most attention groups per batch
_WARNED: list = []
MIN_GROUPED = 64        # smaller batches (actor inference) use one group: extra kernel launches cost more than padding


def nested_supported(device: torch.device | str) -> bool:
    """Jagged (varlen) SDPA: CUDA only. CPU has no kernel for it, and on ROCm (torch 2.10, aotriton) the
    varlen efficient-attention kernel with autograd hits GPU memory access faults (seen on gfx1201), which
    kill the process. AA_ALLOW_ROCM_NESTED=1 lets you try it on ROCm anyway."""
    dev = torch.device(device)
    if dev.type != "cuda":
        return False
    return torch.version.hip is None or os.environ.get("AA_ALLOW_ROCM_NESTED") == "1"


# ---- packed frames ------------------------------------------------------------------------------

@dataclass
class PackedFrames:
    """Many decision points, ragged. Entity arrays are per entity type, in schema order."""
    ent_ids: list[np.ndarray]           # [N_t] int32
    ent_fields: list[np.ndarray]        # [N_t, F_t] float32, raw values of every schema field
    ent_off: list[np.ndarray]           # [n_steps + 1] int64
    act_type: np.ndarray                # [N_a] int32
    act_id: np.ndarray                  # [N_a] int32
    act_slots: np.ndarray               # [N_a, S] int32, per-type local entity indices (-1 = empty)
    act_fields: np.ndarray              # [N_a, G + L] float32: schema action fields, then extra fields
    act_off: np.ndarray                 # [n_steps + 1] int64
    to_play: np.ndarray | None = None   # [n_steps] int32: the seat that acts at each step (zeros if not given)

    def __post_init__(self) -> None:
        if self.to_play is None:
            self.to_play = np.zeros(self.n_steps, np.int32)

    @property
    def n_steps(self) -> int:
        return len(self.act_off) - 1

    def __len__(self) -> int:
        return self.n_steps

    def entity_counts(self) -> np.ndarray:
        """[n_steps, n_types] entities per step and type."""
        if not self.ent_off:
            return np.zeros((self.n_steps, 0), np.int64)
        return np.stack([np.diff(o) for o in self.ent_off], 1)

    def action_counts(self) -> np.ndarray:
        return np.diff(self.act_off)

    @property
    def nbytes(self) -> int:
        return sum(a.nbytes for f in dc_fields(self) for a in _arrays(getattr(self, f.name)))

    def equals(self, other: "PackedFrames") -> bool:
        for f in dc_fields(self):
            a, b = _arrays(getattr(self, f.name)), _arrays(getattr(other, f.name))
            if len(a) != len(b) or any(x.shape != y.shape or not np.array_equal(x, y) for x, y in zip(a, b)):
                return False
        return True


def _arrays(v) -> list[np.ndarray]:
    return list(v) if isinstance(v, list) else [v]


@dataclass(frozen=True)
class _Layout:
    types: tuple[tuple[str, int, int], ...]   # (name, capacity, n_fields)
    max_actions: int
    S: int
    G: int
    L: int


def _layout(spec_or_schema: InputSpec | Schema) -> _Layout:
    if isinstance(spec_or_schema, InputSpec):
        s = spec_or_schema
        return _Layout(tuple((e.name, e.capacity, e.n_raw) for e in s.entities), s.max_actions, s.max_slots,
                       s.n_schema_action_fields, s.n_extra_action_fields)
    s = spec_or_schema
    return _Layout(tuple((t.name, t.capacity, t.n_fields) for t in s.entity_types), s.max_actions, s.max_slots,
                   s.n_action_fields, -1)


def _ragged_index(counts: np.ndarray, base: np.ndarray, stride: int) -> tuple[np.ndarray, np.ndarray]:
    """Flat indices of the first counts[i] entries of rows base[i] (row length `stride`), and offsets."""
    c = counts.astype(np.int64)
    off = np.zeros(len(c) + 1, np.int64)
    np.cumsum(c, out=off[1:])
    within = np.arange(off[-1], dtype=np.int64) - np.repeat(off[:-1], c)
    return np.repeat(base.astype(np.int64) * stride, c) + within, off


def pack_rows(spec_or_schema: InputSpec | Schema, bufs: dict[str, np.ndarray], rows,
              extra_action_fields: np.ndarray | None = None) -> PackedFrames:
    """Copy frames out of buffer rows `rows` (any order) into a PackedFrames, step i = rows[i].

    `extra_action_fields`: [len(rows), max_actions, L] float, row i holding the extra fields (such as
    lookahead hints) of rows[i]'s actions. Required when the spec declares extra action fields."""
    lay = _layout(spec_or_schema)
    rows = np.asarray(rows, np.int64).reshape(-1)
    n = len(rows)
    ent_ids, ent_fields, ent_off = [], [], []
    for name, cap, F in lay.types:
        c = np.clip(bufs[f"{name}.count"][rows], 0, cap)
        flat, off = _ragged_index(c, rows, cap)
        ent_ids.append(bufs[f"{name}.ids"].reshape(-1)[flat])
        ent_fields.append(bufs[f"{name}.fields"].reshape(-1, F)[flat] if F else np.zeros((len(flat), 0), np.float32))
        ent_off.append(off)
    A, S, G = lay.max_actions, lay.S, lay.G
    na = np.clip(bufs["actions.count"][rows], 0, A)
    flat, act_off = _ragged_index(na, rows, A)
    act_type = bufs["actions.type"].reshape(-1)[flat]
    act_id = bufs["actions.id"].reshape(-1)[flat]
    act_slots = bufs["actions.slots"].reshape(-1, S)[flat] if S else np.zeros((len(flat), 0), np.int32)
    af = bufs["actions.fields"].reshape(-1, G)[flat] if G else np.zeros((len(flat), 0), np.float32)
    L = lay.L
    if extra_action_fields is not None:
        ex = np.asarray(extra_action_fields, np.float32)
        if ex.ndim != 3 or ex.shape[0] != n or ex.shape[1] < A or (L >= 0 and ex.shape[2] != L):
            raise ValueError(f"extra_action_fields has shape {ex.shape}, expected [{n}, {A}, {L if L >= 0 else 'L'}]")
        if ex.shape[1] != A:
            ex = np.ascontiguousarray(ex[:, :A])
        eflat, _ = _ragged_index(na, np.arange(n), A)
        af = np.concatenate([af, ex.reshape(-1, ex.shape[2])[eflat]], 1)
    elif L > 0:
        raise ValueError(f"the input spec has {L} extra action fields; pass extra_action_fields")
    return PackedFrames(ent_ids, ent_fields, ent_off, act_type, act_id, act_slots,
                        np.ascontiguousarray(af, np.float32), act_off, bufs["to_play"][rows].astype(np.int32))


def _cat_off(offs: list[np.ndarray]) -> np.ndarray:
    out, base = [np.zeros(1, np.int64)], 0
    for o in offs:
        out.append(o[1:] + base)
        base += int(o[-1])
    return np.concatenate(out)


def concat(parts: Sequence[PackedFrames]) -> PackedFrames:
    """Steps of all parts, in order."""
    parts = list(parts)
    if not parts:
        raise ValueError("concat needs at least one PackedFrames")
    if len(parts) == 1:
        return parts[0]
    nt = len(parts[0].ent_ids)
    return PackedFrames(
        [np.concatenate([p.ent_ids[t] for p in parts]) for t in range(nt)],
        [np.concatenate([p.ent_fields[t] for p in parts]) for t in range(nt)],
        [_cat_off([p.ent_off[t] for p in parts]) for t in range(nt)],
        np.concatenate([p.act_type for p in parts]), np.concatenate([p.act_id for p in parts]),
        np.concatenate([p.act_slots for p in parts]), np.concatenate([p.act_fields for p in parts]),
        _cat_off([p.act_off for p in parts]), np.concatenate([p.to_play for p in parts]))


def _take(off: np.ndarray, idx: np.ndarray) -> tuple[np.ndarray, np.ndarray]:
    lens = off[idx + 1] - off[idx]
    new_off = np.zeros(len(idx) + 1, np.int64)
    np.cumsum(lens, out=new_off[1:])
    within = np.arange(new_off[-1], dtype=np.int64) - np.repeat(new_off[:-1], lens)
    return np.repeat(off[idx], lens) + within, new_off


def select(packed: PackedFrames, step_indices) -> PackedFrames:
    """The given steps (any order, repeats allowed), e.g. a learner minibatch."""
    idx = np.asarray(step_indices, np.int64).reshape(-1)
    ids, flds, offs = [], [], []
    for t in range(len(packed.ent_ids)):
        g, o = _take(packed.ent_off[t], idx)
        ids.append(packed.ent_ids[t][g])
        flds.append(packed.ent_fields[t][g])
        offs.append(o)
    g, o = _take(packed.act_off, idx)
    return PackedFrames(ids, flds, offs, packed.act_type[g], packed.act_id[g], packed.act_slots[g],
                        packed.act_fields[g], o, packed.to_play[idx])


# ---- batches for the network --------------------------------------------------------------------

@dataclass
class EntityBatch:
    """One entity type's inputs. `local` indices are rows of this type; `global` indices are tokens."""
    name_row: torch.Tensor                  # [N] long: row of the entity name table (0 = no name list)
    x_float: torch.Tensor                   # [N, n_float] raw values (normalized in the network)
    x_cat: torch.Tensor                     # [N, n_cat] long
    ref_src: list[torch.Tensor]             # per ref field: global token index of entities whose ref is set
    ref_dst: list[torch.Tensor]             # per ref field: global token index of the entity it points at
    p_float: torch.Tensor                   # privileged [N, n_pf]
    p_cat: torch.Tensor                     # privileged [N, n_pc] long
    p_ref_src: list[torch.Tensor]           # privileged refs: local row of the source
    p_ref_dst: list[torch.Tensor]           # privileged refs: global token index of the target
    step: torch.Tensor                      # [N] long step of each entity
    inv_count: torch.Tensor                 # [n_steps] 1 / max(1, entities of this type in the step)
    n: int


@dataclass
class Batch:
    n_steps: int
    n_tokens: int                           # T = entities + steps
    ent_base: list[int]                     # first token of each entity type
    ent: list[EntityBatch]
    tok_step: torch.Tensor                  # [T] long
    tok_inv_count: torch.Tensor             # [n_steps] 1 / tokens per step
    attention: str                          # grouped | padded | nested
    groups: list[tuple[torch.Tensor, torch.Tensor | None]]   # (gather [B, L] token index, key mask [B, 1, 1, L] or None)
    group_src: torch.Tensor | None          # [T] row of the concatenated group outputs holding each token
    nested_order: torch.Tensor | None       # [T] tokens in step-major order
    nested_pos: torch.Tensor | None         # [T] step-major position of each token
    nested_offsets: torch.Tensor | None     # [n_steps + 1]
    nested_minmax: tuple[int, int]
    act_type: torch.Tensor                  # [N_a] long
    act_name_row: torch.Tensor              # [N_a] long: row of the action name table (0 = no name list)
    act_float: torch.Tensor                 # [N_a, n_float]
    act_cat: torch.Tensor                   # [N_a, n_cat] long
    slot_act: list[torch.Tensor]            # per spec slot: actions whose slot is set
    slot_tgt: list[torch.Tensor]            # per spec slot: global token index it points at
    act_step: torch.Tensor                  # [N_a] long
    act_off: torch.Tensor                   # [n_steps + 1] long
    n_actions: int
    stats: dict = field(default_factory=dict)   # host-side numbers (tokens, padded tokens, groups)

    def to(self, device: torch.device | str, non_blocking: bool = True) -> "Batch":
        """Move to `device` with one host-to-device copy per dtype (the batch holds dozens of small tensors)."""
        device = torch.device(device)
        leaves: list[torch.Tensor] = []
        _map_tensors(self, lambda t: leaves.append(t) or t)
        if all(t.device == device for t in leaves):
            return self
        moved: dict[int, torch.Tensor] = {}
        by_dtype: dict[torch.dtype, list[int]] = {}
        for i, t in enumerate(leaves):
            by_dtype.setdefault(t.dtype, []).append(i)
        for dt, ids in by_dtype.items():
            flat = torch.cat([leaves[i].reshape(-1) for i in ids]).to(device, non_blocking=non_blocking)
            for i, part in zip(ids, flat.split([leaves[i].numel() for i in ids])):
                moved[i] = part.view(leaves[i].shape)
        it = iter(range(len(leaves)))
        return _map_tensors(self, lambda t: moved[next(it)])


def _map_tensors(v, fn):
    """Apply fn to every tensor in a Batch / EntityBatch / list / tuple, in a fixed order; rebuild."""
    if isinstance(v, torch.Tensor):
        return fn(v)
    if isinstance(v, list):
        return [_map_tensors(x, fn) for x in v]
    if isinstance(v, tuple):
        return tuple(_map_tensors(x, fn) for x in v)
    if isinstance(v, (Batch, EntityBatch)):
        return type(v)(**{f.name: _map_tensors(getattr(v, f.name), fn) for f in dc_fields(v)})
    return v


def _bucket_steps(lens: np.ndarray, max_groups: int, min_grouped: int) -> list[np.ndarray]:
    """Split steps into at most `max_groups` groups by token count, minimising padded attention work
    (sum over groups of steps x L_max x (L_max + 32)) plus a small cost per extra group."""
    n = len(lens)
    if n == 0:
        return []
    u, inv, cnt = np.unique(lens, return_inverse=True, return_counts=True)
    K = min(max_groups, len(u))
    if n < min_grouped or K <= 1:
        return [np.arange(n)]
    U = len(u)
    w = u.astype(np.float64) * (u + 32.0)
    cs = np.concatenate([[0], np.cumsum(cnt)]).astype(np.float64)
    i, j = np.arange(U)[:, None], np.arange(U)[None, :]
    C = np.where(i <= j, (cs[1:][None, :] - cs[:-1][:, None]) * w[None, :], np.inf)   # cost of one group = uniques i..j
    best = [C[0]]
    arg = [np.zeros(U, np.int64)]
    for _ in range(1, K):
        prev = np.concatenate([[np.inf], best[-1][:-1]])       # best for uniques 0..i-1
        tot = prev[:, None] + C                                  # start the last group at i
        a = np.argmin(tot, 0)
        best.append(tot[a, np.arange(U)])
        arg.append(a)
    overhead = 0.03 * best[0][-1]
    k = int(np.argmin([best[k][-1] + overhead * k for k in range(K)]))
    bucket_of_u = np.empty(U, np.int64)
    end = U - 1
    for g in range(k, -1, -1):
        start = int(arg[g][end]) if g > 0 else 0
        bucket_of_u[start:end + 1] = g
        end = start - 1
    b = bucket_of_u[inv]
    return [np.flatnonzero(b == g) for g in range(k + 1)]


def to_batch(spec: InputSpec, packed: PackedFrames, device: torch.device | str = "cpu", *,
             attention: str = "grouped", max_groups: int = MAX_GROUPS, min_grouped: int = MIN_GROUPED) -> Batch:
    """Tensors for `PolicyValueNet.forward`. `attention` picks the layout (module docstring); the network
    uses whatever layout the batch carries."""
    if attention not in ATTENTION_LAYOUTS:
        raise ValueError(f"attention layout {attention!r} not in {ATTENTION_LAYOUTS}")
    if attention == "nested" and not nested_supported(device):
        if torch.device(device).type == "cuda" and not _WARNED:
            _WARNED.append(True)
            warnings.warn("nested (varlen) attention faults the GPU on ROCm; using the grouped layout "
                          "(set AA_ALLOW_ROCM_NESTED=1 to try anyway; `alphaarena check-gpu` probes it safely)")
        attention = "grouped"
    if len(packed.ent_ids) != len(spec.entities):
        raise ValueError(f"packed frames have {len(packed.ent_ids)} entity types, spec has {len(spec.entities)}")
    n = packed.n_steps
    counts = packed.entity_counts()                                   # [n, n_types]
    N = [len(x) for x in packed.ent_ids]
    ent_base = np.concatenate([[0], np.cumsum(N)]).astype(np.int64)
    T_ent = int(ent_base[-1])
    T = T_ent + n
    ent_step = [np.repeat(np.arange(n, dtype=np.int64), counts[:, t]) for t in range(len(N))]

    def glob(t: int, step: np.ndarray, local: np.ndarray) -> np.ndarray:
        return ent_base[t] + packed.ent_off[t][step] + local

    def tt(a: np.ndarray, dtype=None) -> torch.Tensor:      # CPU tensors here; moved to `device` in one go at the end
        a = np.asarray(a)
        if dtype is not None:
            a = a.astype(dtype, copy=False)
        elif a.dtype.kind in "iu":
            a = a.astype(np.int64, copy=False)
        return torch.from_numpy(np.ascontiguousarray(a))

    ft = np.float32
    name_base = spec.entity_name_base()
    ents: list[EntityBatch] = []
    for t, e in enumerate(spec.entities):
        raw, ids, st = packed.ent_fields[t], packed.ent_ids[t], ent_step[t]
        if e.names is not None:
            name_row = name_base[e.names] + np.clip(ids, 0, len(spec.name_lists[e.names]) - 1).astype(np.int64)
        else:
            name_row = np.zeros(len(ids), np.int64)

        def cats(fs):
            cols = [f.column for f in fs]
            v = np.rint(raw[:, cols]).astype(np.int64) if cols else np.zeros((len(raw), 0), np.int64)
            return np.clip(v, 0, np.array([f.size - 1 for f in fs], np.int64)) if cols else v

        def refs(fs, local_src: bool):
            src, dst = [], []
            for f in fs:
                u = spec.entity_index(f.target)
                r = np.rint(raw[:, f.column]).astype(np.int64)
                ok = (r >= 0) & (r < counts[st, u])
                loc = np.flatnonzero(ok)
                src.append(tt(loc if local_src else ent_base[t] + loc))
                dst.append(tt(glob(u, st[ok], r[ok])))
            return src, dst

        rs, rd = refs(e.ref_fields, False)
        ps, pd = refs(e.priv_ref_fields, True)
        ents.append(EntityBatch(
            name_row=tt(name_row), x_float=tt(raw[:, [f.column for f in e.float_fields]], ft), x_cat=tt(cats(e.cat_fields)),
            ref_src=rs, ref_dst=rd,
            p_float=tt(raw[:, [f.column for f in e.priv_float_fields]], ft), p_cat=tt(cats(e.priv_cat_fields)),
            p_ref_src=ps, p_ref_dst=pd, step=tt(st),
            inv_count=tt((1.0 / np.maximum(counts[:, t], 1)).astype(np.float32)), n=N[t]))

    # tokens: step of each token, rank within its step (step token first, then entities by type)
    lens = 1 + counts.sum(1)
    tok_step = np.concatenate(ent_step + [np.arange(n, dtype=np.int64)])
    before = np.concatenate([np.zeros((n, 1), np.int64), np.cumsum(counts, 1)[:, :-1]], 1) if len(N) else np.zeros((n, 0), np.int64)
    rank = np.concatenate([1 + before[ent_step[t], t] + (np.arange(N[t]) - packed.ent_off[t][ent_step[t]])
                           for t in range(len(N))] + [np.zeros(n, np.int64)])
    sm_off = np.concatenate([[0], np.cumsum(lens)]).astype(np.int64)
    sm_pos = sm_off[tok_step] + rank                                  # position in step-major order
    sm_order = np.empty(T, np.int64)
    sm_order[sm_pos] = np.arange(T)

    groups: list = []
    group_src = nested_order = nested_pos = nested_offsets = None
    padded = 0
    if attention == "nested":
        nested_order, nested_pos, nested_offsets = tt(sm_order), tt(sm_pos), tt(sm_off)
        padded = T
    else:
        buckets = _bucket_steps(lens, max_groups if attention == "grouped" else 1, min_grouped if attention == "grouped" else 0)
        src = np.empty(T, np.int64)
        base = 0
        for steps in buckets:
            Lg = int(lens[steps].max())
            j = np.arange(Lg)
            valid = j[None, :] < lens[steps][:, None]
            gather = sm_order[np.minimum(sm_off[steps][:, None] + j[None, :], T - 1)]
            gather = np.where(valid, gather, 0)
            flat = np.flatnonzero(valid.ravel())
            src[gather.ravel()[flat]] = base + flat
            base += valid.size
            padded += valid.size
            groups.append((tt(gather), None if valid.all() else tt(valid[:, None, None, :])))
        group_src = tt(src)

    # actions
    na = packed.action_counts()
    n_at = len(spec.action_types)
    act_step = np.repeat(np.arange(n, dtype=np.int64), na)
    atype = np.clip(packed.act_type.astype(np.int64), 0, n_at - 1)
    abase = spec.action_name_base()
    type_base = np.array([abase[a.names] if a.names else 0 for a in spec.action_types], np.int64)
    type_len = np.array([len(spec.name_lists[a.names]) if a.names else 1 for a in spec.action_types], np.int64)
    act_name_row = np.where(type_base[atype] > 0,
                            type_base[atype] + np.clip(packed.act_id.astype(np.int64), 0, type_len[atype] - 1), 0)
    araw = packed.act_fields
    af_cols = [f.column for f in spec.action_float_fields]
    ac = spec.action_cat_fields
    acat = np.rint(araw[:, [f.column for f in ac]]).astype(np.int64) if ac else np.zeros((len(araw), 0), np.int64)
    if ac:
        acat = np.clip(acat, 0, np.array([f.size - 1 for f in ac], np.int64))
    slot_act, slot_tgt = [], []
    at_index = {a.name: a.index for a in spec.action_types}
    for s in spec.slots:
        u = spec.entity_index(s.target)
        at = at_index[s.action_type]
        v = packed.act_slots[:, s.index].astype(np.int64) if packed.act_slots.shape[1] > s.index else np.full(len(atype), -1)
        ok = (atype == at) & (v >= 0) & (v < counts[act_step, u])
        slot_act.append(tt(np.flatnonzero(ok)))
        slot_tgt.append(tt(glob(u, act_step[ok], v[ok])))

    batch = Batch(
        n_steps=n, n_tokens=T, ent_base=[int(x) for x in ent_base[:-1]], ent=ents, tok_step=tt(tok_step),
        tok_inv_count=tt((1.0 / lens).astype(np.float32)), attention=attention, groups=groups, group_src=group_src,
        nested_order=nested_order, nested_pos=nested_pos, nested_offsets=nested_offsets,
        nested_minmax=(int(lens.min(initial=1)), int(lens.max(initial=1))),
        act_type=tt(atype), act_name_row=tt(act_name_row), act_float=tt(araw[:, af_cols], ft), act_cat=tt(acat),
        slot_act=slot_act, slot_tgt=slot_tgt, act_step=tt(act_step), act_off=tt(packed.act_off.astype(np.int64)),
        n_actions=int(len(atype)),
        stats={"steps": n, "tokens": T, "padded_tokens": int(padded), "groups": len(groups), "actions": int(len(atype))})
    return batch.to(device)


def make_batch(spec: InputSpec, bufs: dict[str, np.ndarray], rows, extra_action_fields: np.ndarray | None = None,
               device: torch.device | str = "cpu", **kw) -> tuple[PackedFrames, Batch]:
    """`pack_rows` then `to_batch`: what an actor does for one inference call. Returns both (actors keep the
    packed frames for the learner)."""
    packed = pack_rows(spec, bufs, rows, extra_action_fields)
    return packed, to_batch(spec, packed, device, **kw)
