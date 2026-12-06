# Adapted from AlphaDefect (https://github.com/hmty-CHEN/AlphaDefect-Public, MIT, (c) 2026 Qiyue Chen), python/sts2rl/model.py at 51b6ccb.
"""Checkpoints with weights matched by input name (PRD M3) and the schema check (M4).

A checkpoint stores the state dict, the input spec (every input's name, kind, norm, targets), the label
layout of every input-indexed parameter (`PolicyValueNet.param_layout`), the schema hash and the model
shape, plus `extra` from the caller (optimizer state, EMA weights, version, counters).

Loading (`load_into`) compares the checkpoint's inputs with the current ones:
- added fields, names (e.g. new cards), action fields (e.g. new hints), action types, slots and entity types
  start with zero weights (AlphaDefect's `zero_new_vocab`, generalized), so on frames that do not use them
  the loaded network gives the same outputs as before, and training learns to use them;
- removed ones are dropped; both are listed in the returned `LoadReport`, as are changed norms;
- anything else (a field whose kind, name list, ref target or privileged flag changed, a categorical size
  changed when not tied to a name list, a slot target changed, an entity or action type whose name list
  changed) raises `SchemaMismatch` listing every conflict.

By convention `extra["ema"]` is a state dict of the same network (it is remapped like the weights) and
`extra["optimizer"]` an optimizer state dict (returned only if the parameter layout is unchanged).
"""
from __future__ import annotations

import dataclasses
import os
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any

import torch

from .inputs import InputSpec
from .net import PolicyValueNet

FORMAT = "alphaarena.checkpoint"
FORMAT_VERSION = 1
CATEGORIES = ("entity_types", "fields", "action_types", "slots", "action_fields", "name_lists", "names")


class SchemaMismatch(ValueError):
    """The checkpoint's inputs differ from the current ones in more than added or removed names (M4)."""

    def __init__(self, conflicts: list[str], old_hash: str = "", new_hash: str = ""):
        self.conflicts = list(conflicts)
        head = f"checkpoint (schema {old_hash[:12]}) does not fit the current schema ({new_hash[:12]}): " \
               f"{len(self.conflicts)} conflict(s) beyond added or removed names"
        super().__init__(head + "\n  - " + "\n  - ".join(self.conflicts))


class CheckpointError(ValueError):
    """The file is not a checkpoint, or the network's shape differs from the checkpoint's."""


# ---- comparing input specs ----------------------------------------------------------------------

@dataclass
class SpecDiff:
    added: dict[str, list[str]]
    removed: dict[str, list[str]]
    norm_changed: list[str]
    conflicts: list[str]

    @property
    def unchanged(self) -> bool:
        return not any(self.added.values()) and not any(self.removed.values()) and not self.norm_changed


def _norm_str(n) -> str:
    return n.kind if n.kind == "none" else f"{n.kind}({n.scale:g})"


def diff_specs(old: InputSpec, new: InputSpec) -> SpecDiff:
    added: dict[str, list[str]] = {c: [] for c in CATEGORIES}
    removed: dict[str, list[str]] = {c: [] for c in CATEGORIES}
    norms: list[str] = []
    conflicts: list[str] = []

    def compare(cat: str, o: dict, n: dict, check=None):
        added[cat] += [k for k in n if k not in o]
        removed[cat] += [k for k in o if k not in n]
        if check is not None:
            for k in n:
                if k in o:
                    check(k, o[k], n[k])

    def check_field(k, a, b):
        sa, sb = a.signature(), b.signature()
        props = ("kind", "privileged") if sa["kind"] != sb["kind"] else ("names", "target", "size", "privileged")
        for prop in props:
            if sa[prop] != sb[prop]:
                what = {"kind": "kind", "names": "name list", "target": "ref target", "size": "categorical size",
                        "privileged": "privileged flag"}[prop]
                conflicts.append(f"field {k}: {what} changed from {sa[prop]!r} to {sb[prop]!r}")
        if a.is_float_like and b.is_float_like and a.norm != b.norm:
            norms.append(f"{k}: {_norm_str(a.norm)} -> {_norm_str(b.norm)}")

    def check_entity(k, a, b):
        if a.names != b.names:
            conflicts.append(f"entity type {a.name}: id name list changed from {a.names!r} to {b.names!r}")

    def check_action(k, a, b):
        if a.names != b.names:
            conflicts.append(f"action type {a.name}: id name list changed from {a.names!r} to {b.names!r}")

    def check_slot(k, a, b):
        if a.target != b.target:
            conflicts.append(f"{k}: slot target changed from {a.target!r} to {b.target!r}")

    compare("entity_types", {e.name: e for e in old.entities}, {e.name: e for e in new.entities}, check_entity)
    compare("fields", {f.key: f for e in old.entities for f in e.fields},
            {f.key: f for e in new.entities for f in e.fields}, check_field)
    compare("action_types", {a.name: a for a in old.action_types}, {a.name: a for a in new.action_types}, check_action)
    compare("slots", {s.key: s for s in old.slots}, {s.key: s for s in new.slots}, check_slot)
    compare("action_fields", {f.key: f for f in old.action_fields}, {f.key: f for f in new.action_fields}, check_field)
    compare("name_lists", dict.fromkeys(old.name_lists), dict.fromkeys(new.name_lists))
    for ln in [x for x in new.name_lists if x in old.name_lists]:
        o, n = set(old.name_lists[ln]), set(new.name_lists[ln])
        added["names"] += [f"name:{ln}:{x}" for x in new.name_lists[ln] if x not in o]
        removed["names"] += [f"name:{ln}:{x}" for x in old.name_lists[ln] if x not in n]
    dropped = set(new.dropped)
    removed["fields"] = [k + (" (dropped by config)" if k in dropped else "") for k in removed["fields"]]
    removed["action_fields"] = [k + (" (dropped by config)" if k in dropped else "") for k in removed["action_fields"]]
    return SpecDiff(added, removed, sorted(norms), conflicts)


# ---- remapping weights by name ------------------------------------------------------------------

def _int_keys(layout: dict) -> dict[str, dict[int, list[str]]]:
    return {k: {int(a): list(v) for a, v in axes.items()} for k, axes in layout.items()}


def _remap_tensor(name: str, old: torch.Tensor, ol: dict[int, list[str]], cur: torch.Tensor,
                  nl: dict[int, list[str]]) -> torch.Tensor:
    if old.ndim != cur.ndim:
        raise CheckpointError(f"{name}: checkpoint has {old.ndim} dims, network has {cur.ndim}")
    idx_new, idx_old = [], []
    for ax in range(cur.ndim):
        if ax in nl or ax in ol:
            if ax not in nl or ax not in ol:
                raise CheckpointError(f"{name}: axis {ax} is indexed by name in only one of checkpoint and network")
            if len(ol[ax]) != old.shape[ax] or len(nl[ax]) != cur.shape[ax]:
                raise CheckpointError(f"{name}: axis {ax} labels do not match the tensor shape")
            pos = {lab: i for i, lab in enumerate(ol[ax])}
            pairs = [(i, pos[lab]) for i, lab in enumerate(nl[ax]) if lab in pos]
            idx_new.append(torch.tensor([p[0] for p in pairs], dtype=torch.long))
            idx_old.append(torch.tensor([p[1] for p in pairs], dtype=torch.long))
        else:
            if old.shape[ax] != cur.shape[ax]:
                raise CheckpointError(f"{name}: shape {tuple(old.shape)} in the checkpoint, {tuple(cur.shape)} in the network")
            idx_new.append(torch.arange(cur.shape[ax]))
            idx_old.append(torch.arange(cur.shape[ax]))
    out = torch.zeros_like(cur)
    if all(len(i) for i in idx_new):
        gn = torch.meshgrid(*idx_new, indexing="ij")
        go = torch.meshgrid(*idx_old, indexing="ij")
        out[gn] = old.to(cur.dtype)[go].to(cur.device)
    return out


def remap_state(state: dict[str, torch.Tensor], old_layout: dict, net: PolicyValueNet
                ) -> tuple[dict[str, torch.Tensor], list[str], list[str]]:
    """Checkpoint state dict -> a state dict for `net`, matching input-indexed axes by label.
    Returns (state, parameters initialized for new inputs, checkpoint parameters with no place in `net`)."""
    cur = net.state_dict()
    nlay, olay = net.param_layout(), _int_keys(old_layout)
    out: dict[str, torch.Tensor] = {}
    new_params: list[str] = []
    for name, t in cur.items():
        if name not in state:
            how = net.new_param_init(name)
            if how is None:
                raise CheckpointError(f"checkpoint has no parameter {name!r}: it was saved from a different network")
            out[name] = torch.zeros_like(t) if how == "zero" else t.detach().clone()
            new_params.append(name)
            continue
        old = state[name]
        ol, nl = olay.get(name, {}), nlay.get(name, {})
        if ol == nl and tuple(old.shape) == tuple(t.shape):
            out[name] = old.detach().to(device=t.device, dtype=t.dtype).clone()
        else:
            out[name] = _remap_tensor(name, old.detach(), ol, t, nl)
    dropped = [k for k in state if k not in cur]
    return out, new_params, dropped


# ---- save / load --------------------------------------------------------------------------------

def _layout_signature(net: PolicyValueNet) -> dict:
    return {"param_names": [n for n, _ in net.named_parameters()],
            "param_shapes": {n: list(p.shape) for n, p in net.named_parameters()},
            "layout": net.param_layout()}


def save_checkpoint(path: str | Path, net: PolicyValueNet, spec: InputSpec, extra: dict | None = None) -> None:
    """Write a checkpoint (atomically: a temporary file, then rename)."""
    if net.spec.to_dict() != spec.to_dict():
        raise ValueError("save_checkpoint: the network was built from a different input spec")
    ckpt = {"format": FORMAT, "format_version": FORMAT_VERSION,
            "schema_hash": spec.schema_hash, "game": spec.game,
            "spec": spec.to_dict(), "input_names": spec.input_names(),
            **_layout_signature(net),
            "model_config": dataclasses.asdict(net.cfg), "model_shape": net.shape_config(),
            "torch_version": str(torch.__version__),
            "state_dict": {k: v.detach().cpu() for k, v in net.state_dict().items()},
            "extra": dict(extra or {})}
    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    tmp = path.with_name(path.name + ".tmp")
    torch.save(ckpt, tmp)
    os.replace(tmp, path)


def read_checkpoint(path: str | Path, map_location: str | torch.device = "cpu", trusted: bool = False) -> dict:
    """Load a checkpoint dict. `trusted=True` allows arbitrary pickled objects in `extra` (weights_only=False)."""
    try:
        ckpt = torch.load(path, map_location=map_location, weights_only=not trusted)
    except Exception as ex:
        if trusted:
            raise
        raise CheckpointError(f"{path}: cannot load with weights_only=True ({type(ex).__name__}: {str(ex)[:200]}); "
                              "pass trusted=True for checkpoints whose `extra` holds other objects") from ex
    if not isinstance(ckpt, dict) or ckpt.get("format") != FORMAT:
        raise CheckpointError(f"{path}: not an AlphaArena checkpoint")
    if ckpt.get("format_version", 0) > FORMAT_VERSION:
        raise CheckpointError(f"{path}: checkpoint format {ckpt['format_version']} is newer than this AlphaArena ({FORMAT_VERSION})")
    return ckpt


@dataclass
class LoadReport:
    schema_hash_old: str
    schema_hash_new: str
    added: dict[str, list[str]]
    removed: dict[str, list[str]]
    norm_changed: list[str]
    new_params: list[str]                   # parameters that start fresh (zero, or a new table behind a zero projection)
    dropped_params: list[str]               # checkpoint parameters with no place in the network
    layout_unchanged: bool                  # same parameters, shapes and labels: optimizer state is reusable
    optimizer: dict | None = None           # extra["optimizer"] when layout_unchanged, else None
    optimizer_reset: bool = False           # the checkpoint had optimizer state that could not be reused
    ema: dict[str, torch.Tensor] | None = None   # extra["ema"], remapped like the weights
    extra: dict[str, Any] = field(default_factory=dict)    # the rest of extra (version, counters, ...)

    @property
    def schema_changed(self) -> bool:
        return self.schema_hash_old != self.schema_hash_new

    def to_dict(self) -> dict:
        """JSON-friendly (no tensors)."""
        return {"schema_hash_old": self.schema_hash_old, "schema_hash_new": self.schema_hash_new,
                "added": {k: v for k, v in self.added.items() if v}, "removed": {k: v for k, v in self.removed.items() if v},
                "norm_changed": self.norm_changed, "new_params": self.new_params, "dropped_params": self.dropped_params,
                "layout_unchanged": self.layout_unchanged, "optimizer_reset": self.optimizer_reset,
                "ema": self.ema is not None}

    def summary(self, limit: int = 12) -> str:
        def items(xs):
            return ", ".join(xs[:limit]) + (f" (+{len(xs) - limit} more)" if len(xs) > limit else "")
        lines = [f"checkpoint schema {self.schema_hash_old[:12]} -> current {self.schema_hash_new[:12]}"
                 + ("" if self.schema_changed else " (same)")]
        for title, d in (("added (zero weights)", self.added), ("removed (dropped)", self.removed)):
            for cat, xs in d.items():
                if xs:
                    lines.append(f"  {title} {cat}: {items(xs)}")
        if self.norm_changed:
            lines.append(f"  norm changed: {items(self.norm_changed)}")
        if self.dropped_params:
            lines.append(f"  parameters dropped: {items(self.dropped_params)}")
        if self.optimizer_reset:
            lines.append("  optimizer state reset (parameter layout changed)")
        return "\n".join(lines)


def load_into(net: PolicyValueNet, spec: InputSpec, ckpt: dict | str | Path, *, trusted: bool = False) -> LoadReport:
    """Load a checkpoint into `net` (built from `spec`), matching weights by input name. Raises
    `SchemaMismatch` (M4) or `CheckpointError`; returns what was added, removed and reset (M3)."""
    if not isinstance(ckpt, dict):
        ckpt = read_checkpoint(ckpt, trusted=trusted)
    elif ckpt.get("format") != FORMAT:
        raise CheckpointError("not an AlphaArena checkpoint")
    if net.spec.to_dict() != spec.to_dict():
        raise ValueError("load_into: the network was built from a different input spec")
    old_spec = InputSpec.from_dict(ckpt["spec"])
    diff = diff_specs(old_spec, spec)
    if diff.conflicts:
        raise SchemaMismatch(diff.conflicts, old_spec.schema_hash, spec.schema_hash)
    shape, cur = ckpt.get("model_shape", {}), net.shape_config()
    bad = [f"{k}: {shape[k]} in the checkpoint, {cur[k]} in the network" for k in cur if k in shape and shape[k] != cur[k]]
    if bad:
        raise CheckpointError("model shape differs from the checkpoint's:\n  - " + "\n  - ".join(bad))
    state, new_params, dropped = remap_state(ckpt["state_dict"], ckpt["layout"], net)
    net.load_state_dict(state)
    sig = _layout_signature(net)
    unchanged = (not new_params and not dropped and ckpt.get("param_names") == sig["param_names"]
                 and ckpt.get("param_shapes") == sig["param_shapes"] and _int_keys(ckpt["layout"]) == sig["layout"])
    extra = dict(ckpt.get("extra") or {})
    ema = extra.pop("ema", None)
    if ema is not None:
        ema = remap_state(ema, ckpt["layout"], net)[0]
    opt = extra.pop("optimizer", None)
    return LoadReport(schema_hash_old=old_spec.schema_hash, schema_hash_new=spec.schema_hash,
                      added=diff.added, removed=diff.removed, norm_changed=diff.norm_changed,
                      new_params=new_params, dropped_params=dropped, layout_unchanged=unchanged,
                      optimizer=opt if unchanged else None, optimizer_reset=opt is not None and not unchanged,
                      ema=ema, extra=extra)
