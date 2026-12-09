"""Schema parsing, validation and hashing (protocol P1), and buffer layout for frames (P2, P3, P8).

The schema is the single source of truth for everything game-specific: entity types and their
fields, name lists, action types and the entities each action points at, outcome scalars,
rule-changing settings and capabilities. See docs/protocol.md.
"""
from __future__ import annotations

import hashlib
import json
import re
from dataclasses import dataclass, field
from typing import Any

import numpy as np

PROTOCOL_VERSION = 1
NAME_RE = re.compile(r"^[a-z][a-z0-9_]*$")
FIELD_KINDS = ("float", "bool", "cat", "ref")
NORM_KINDS = ("none", "scale", "log1p", "symlog")
KNOWN_CAPABILITIES = ("snapshot_restore", "deterministic_seed", "reference_bot", "json_frames", "describe")
SETTING_KINDS = ("int", "float", "cat")
RESERVED_TYPE_NAMES = ("actions",)
PLAYERS_SETTING = "players"   # the setting that picks the number of seats in a multiplayer game


class SchemaError(ValueError):
    """The schema is malformed or inconsistent."""


@dataclass(frozen=True)
class Norm:
    kind: str = "none"
    scale: float = 1.0

    def to_json(self) -> dict:
        return {"kind": self.kind, "scale": self.scale}


@dataclass(frozen=True)
class Field:
    name: str
    kind: str                       # float | bool | cat | ref
    size: int = 0                   # cat: number of categories (from `size` or len(name list))
    names: str | None = None        # cat: name list the value indexes into
    target: str | None = None       # ref: entity type the value indexes into (-1 = none)
    privileged: bool = False        # hidden information: only the value head may see it
    hint_group: str | None = None
    norm: Norm = Norm()
    description: str = ""

    @property
    def is_float_like(self) -> bool:
        return self.kind in ("float", "bool")

    def signature(self) -> dict:
        """What must stay equal for a checkpoint to load this field (M4)."""
        return {"kind": self.kind, "names": self.names, "target": self.target,
                "size": self.size if self.kind == "cat" and self.names is None else None}


@dataclass(frozen=True)
class EntityType:
    name: str
    capacity: int
    names: str | None               # name list the entity id indexes into; None = ids are always 0
    fields: tuple[Field, ...]
    description: str = ""

    @property
    def n_fields(self) -> int:
        return len(self.fields)

    def field_index(self, name: str) -> int:
        for i, f in enumerate(self.fields):
            if f.name == name:
                return i
        raise KeyError(f"entity type {self.name!r} has no field {name!r}")


@dataclass(frozen=True)
class Slot:
    name: str
    target: str                     # entity type the slot points at (index within that type)
    optional: bool = False          # optional slots may be -1


@dataclass(frozen=True)
class ActionType:
    name: str
    slots: tuple[Slot, ...]
    names: str | None = None        # name list the action id indexes into; None = ids are always 0
    description: str = ""


@dataclass(frozen=True)
class Setting:
    name: str
    kind: str                       # int | float | cat
    default: Any
    min: float | None = None
    max: float | None = None
    values: tuple[str, ...] = ()    # cat: allowed values


@dataclass(frozen=True)
class Schema:
    protocol_version: int
    game: str
    game_version: str
    capabilities: frozenset[str]
    name_lists: dict[str, tuple[str, ...]]
    entity_types: tuple[EntityType, ...]
    action_fields: tuple[Field, ...]
    action_types: tuple[ActionType, ...]
    max_actions: int
    outcome_scalars: tuple[str, ...]
    settings: tuple[Setting, ...]
    min_players: int = 1
    max_players: int = 1
    raw: dict = field(repr=False, compare=False, default_factory=dict)
    hash: str = ""

    # ---- lookups -------------------------------------------------------------------------
    @property
    def max_slots(self) -> int:
        return max((len(a.slots) for a in self.action_types), default=0)

    @property
    def n_action_fields(self) -> int:
        return len(self.action_fields)

    @property
    def multiplayer(self) -> bool:
        return self.max_players > 1

    def has(self, capability: str) -> bool:
        return capability in self.capabilities

    def entity(self, name: str) -> EntityType:
        for t in self.entity_types:
            if t.name == name:
                return t
        raise KeyError(f"schema has no entity type {name!r}")

    def entity_index(self, name: str) -> int:
        for i, t in enumerate(self.entity_types):
            if t.name == name:
                return i
        raise KeyError(f"schema has no entity type {name!r}")

    def action_type_index(self, name: str) -> int:
        for i, a in enumerate(self.action_types):
            if a.name == name:
                return i
        raise KeyError(f"schema has no action type {name!r}")

    def action_field_index(self, name: str) -> int:
        for i, f in enumerate(self.action_fields):
            if f.name == name:
                return i
        raise KeyError(f"schema has no action field {name!r}")

    def resolve_field(self, path: str) -> tuple[int, int]:
        """`"player.hp"` -> (entity type index, field index)."""
        t, _, f = path.partition(".")
        ti = self.entity_index(t)
        return ti, self.entity_types[ti].field_index(f)

    def to_json(self) -> str:
        return json.dumps(self.raw, sort_keys=True, separators=(",", ":"))

    # ---- parsing -------------------------------------------------------------------------
    @classmethod
    def from_json(cls, text: str | bytes | dict) -> "Schema":
        obj = json.loads(text) if isinstance(text, (str, bytes)) else text
        return _parse(obj)


def schema_hash(obj: dict) -> str:
    """sha256 over the canonical JSON (sorted keys, no whitespace, UTF-8) with any top-level "hash" key removed."""
    obj = {k: v for k, v in obj.items() if k != "hash"}
    canon = json.dumps(obj, sort_keys=True, separators=(",", ":"), ensure_ascii=False)
    return hashlib.sha256(canon.encode("utf-8")).hexdigest()


def _need(obj: dict, key: str, where: str):
    if key not in obj:
        raise SchemaError(f"{where}: missing required key {key!r}")
    return obj[key]


def _check_name(name: Any, where: str) -> str:
    if not isinstance(name, str) or not NAME_RE.match(name):
        raise SchemaError(f"{where}: name {name!r} must match {NAME_RE.pattern}")
    return name


def _parse_norm(obj: Any, kind: str, where: str) -> Norm:
    if obj is None:
        return Norm("symlog") if kind == "float" else Norm("none")
    if isinstance(obj, str):
        obj = {"kind": obj}
    k = obj.get("kind", "none")
    if k not in NORM_KINDS:
        raise SchemaError(f"{where}: norm kind {k!r} not in {NORM_KINDS}")
    scale = float(obj.get("scale", 1.0))
    if scale <= 0:
        raise SchemaError(f"{where}: norm scale must be > 0")
    return Norm(k, scale)


def _parse_field(obj: dict, where: str, name_lists: dict, type_names: set[str]) -> Field:
    name = _check_name(_need(obj, "name", where), where)
    where = f"{where} field {name!r}"
    kind = _need(obj, "kind", where)
    if kind not in FIELD_KINDS:
        raise SchemaError(f"{where}: kind {kind!r} not in {FIELD_KINDS}")
    names, target, size = obj.get("names"), obj.get("target"), int(obj.get("size", 0))
    if kind == "cat":
        if names is not None:
            if names not in name_lists:
                raise SchemaError(f"{where}: unknown name list {names!r}")
            size = len(name_lists[names])
        elif size < 1:
            raise SchemaError(f"{where}: categorical field needs `size` >= 1 or `names`")
    elif names is not None:
        raise SchemaError(f"{where}: only categorical fields take `names`")
    if kind == "ref":
        if target not in type_names:
            raise SchemaError(f"{where}: ref target {target!r} is not an entity type")
    elif target is not None:
        raise SchemaError(f"{where}: only ref fields take `target`")
    if kind in ("cat", "ref") and obj.get("norm") is not None:
        raise SchemaError(f"{where}: {kind} fields take no `norm`")
    return Field(name=name, kind=kind, size=size if kind == "cat" else 0, names=names, target=target,
                 privileged=bool(obj.get("privileged", False)), hint_group=obj.get("hint_group"),
                 norm=_parse_norm(obj.get("norm"), kind, where), description=obj.get("description", ""))


def _parse(obj: dict) -> Schema:
    if not isinstance(obj, dict):
        raise SchemaError("schema must be a JSON object")
    pv = _need(obj, "protocol_version", "schema")
    if pv != PROTOCOL_VERSION:
        raise SchemaError(f"schema: protocol_version {pv} is not supported (this AlphaArena speaks {PROTOCOL_VERSION})")
    caps = obj.get("capabilities", [])
    unknown = [c for c in caps if c not in KNOWN_CAPABILITIES]
    if unknown:
        raise SchemaError(f"schema: unknown capabilities {unknown}; known: {KNOWN_CAPABILITIES}")

    name_lists: dict[str, tuple[str, ...]] = {}
    for ln, lst in obj.get("name_lists", {}).items():
        _check_name(ln, "name_lists")
        if not isinstance(lst, list) or not lst or not all(isinstance(s, str) and s for s in lst):
            raise SchemaError(f"name list {ln!r} must be a non-empty list of non-empty strings")
        if len(set(lst)) != len(lst):
            dup = sorted({s for s in lst if lst.count(s) > 1})
            raise SchemaError(f"name list {ln!r} has duplicates: {dup[:10]}")
        name_lists[ln] = tuple(lst)

    raw_types = _need(obj, "entity_types", "schema")
    if not raw_types:
        raise SchemaError("schema: at least one entity type is required")
    type_names = [_check_name(_need(t, "name", "entity type"), "entity type") for t in raw_types]
    if len(set(type_names)) != len(type_names):
        raise SchemaError(f"schema: duplicate entity type names {type_names}")
    for n in type_names:
        if n in RESERVED_TYPE_NAMES:
            raise SchemaError(f"schema: entity type name {n!r} is reserved")
    tset = set(type_names)

    entity_types = []
    for t in raw_types:
        where = f"entity type {t['name']!r}"
        cap = int(_need(t, "capacity", where))
        if cap < 1:
            raise SchemaError(f"{where}: capacity must be >= 1")
        names = t.get("names")
        if names is not None and names not in name_lists:
            raise SchemaError(f"{where}: unknown name list {names!r}")
        fields = tuple(_parse_field(f, where, name_lists, tset) for f in t.get("fields", []))
        fn = [f.name for f in fields]
        if len(set(fn)) != len(fn):
            raise SchemaError(f"{where}: duplicate field names")
        entity_types.append(EntityType(t["name"], cap, names, fields, t.get("description", "")))

    action_fields = tuple(_parse_field(f, "action_fields", name_lists, tset) for f in obj.get("action_fields", []))
    afn = [f.name for f in action_fields]
    if len(set(afn)) != len(afn):
        raise SchemaError("action_fields: duplicate field names")
    if any(f.kind == "ref" for f in action_fields):
        raise SchemaError("action_fields: ref fields are not allowed (use action slots)")
    if any(f.privileged for f in action_fields):
        raise SchemaError("action_fields: privileged action fields are not allowed")

    raw_actions = _need(obj, "action_types", "schema")
    if not raw_actions:
        raise SchemaError("schema: at least one action type is required")
    action_types = []
    for a in raw_actions:
        an = _check_name(_need(a, "name", "action type"), "action type")
        where = f"action type {an!r}"
        names = a.get("names")
        if names is not None and names not in name_lists:
            raise SchemaError(f"{where}: unknown name list {names!r}")
        slots = []
        for s in a.get("slots", []):
            sn = _check_name(_need(s, "name", where), where)
            tgt = _need(s, "target", f"{where} slot {sn!r}")
            if tgt not in tset:
                raise SchemaError(f"{where} slot {sn!r}: target {tgt!r} is not an entity type")
            slots.append(Slot(sn, tgt, bool(s.get("optional", False))))
        if len({s.name for s in slots}) != len(slots):
            raise SchemaError(f"{where}: duplicate slot names")
        action_types.append(ActionType(an, tuple(slots), names, a.get("description", "")))
    if len({a.name for a in action_types}) != len(action_types):
        raise SchemaError("schema: duplicate action type names")

    max_actions = int(_need(obj, "max_actions", "schema"))
    if max_actions < 1:
        raise SchemaError("schema: max_actions must be >= 1")

    outcome = obj.get("outcome", {}) or {}
    scal = tuple(_check_name(s["name"] if isinstance(s, dict) else s, "outcome scalars") for s in outcome.get("scalars", []))
    if len(set(scal)) != len(scal):
        raise SchemaError("outcome: duplicate scalar names")

    settings = []
    for s in obj.get("settings", []):
        sn = _check_name(_need(s, "name", "setting"), "setting")
        kind = _need(s, "kind", f"setting {sn!r}")
        if kind not in SETTING_KINDS:
            raise SchemaError(f"setting {sn!r}: kind {kind!r} not in {SETTING_KINDS}")
        values = tuple(s.get("values", ()))
        if kind == "cat" and not values:
            raise SchemaError(f"setting {sn!r}: categorical settings need `values`")
        default = _need(s, "default", f"setting {sn!r}")
        lo, hi = s.get("min"), s.get("max")
        if kind == "cat":
            if default not in values:
                raise SchemaError(f"setting {sn!r}: default {default!r} not in values {list(values)}")
        elif (lo is not None and default < lo) or (hi is not None and default > hi):
            raise SchemaError(f"setting {sn!r}: default {default} outside [{lo}, {hi}]")
        settings.append(Setting(sn, kind, default, lo, hi, values))

    players = obj.get("players") or {"min": 1, "max": 1}
    try:
        pmin, pmax = int(players["min"]), int(players["max"])
    except (KeyError, TypeError, ValueError):
        raise SchemaError("players: needs integer `min` and `max`") from None
    if not 1 <= pmin <= pmax:
        raise SchemaError(f"players: need 1 <= min <= max, got min {pmin}, max {pmax}")
    ps = [s for s in settings if s.name == PLAYERS_SETTING]
    if pmax == 1 and ps:
        raise SchemaError(f"setting {PLAYERS_SETTING!r} is reserved for multiplayer games (declare `players`)")
    if pmin < pmax and not ps:
        raise SchemaError(f"players: min {pmin} < max {pmax} needs an int setting {PLAYERS_SETTING!r} choosing the seat count")
    if ps:
        p = ps[0]
        if p.kind != "int" or p.min != pmin or p.max != pmax or not pmin <= int(p.default) <= pmax:
            raise SchemaError(f"setting {PLAYERS_SETTING!r} must be kind int with min {pmin}, max {pmax} and a default in range")

    return Schema(protocol_version=pv, game=str(_need(obj, "game", "schema")), game_version=str(obj.get("game_version", "")),
                  capabilities=frozenset(caps), name_lists=name_lists, entity_types=tuple(entity_types),
                  action_fields=action_fields, action_types=tuple(action_types), max_actions=max_actions,
                  outcome_scalars=scal, settings=tuple(settings), min_players=pmin, max_players=pmax,
                  raw=obj, hash=schema_hash(obj))


# ---- frame buffers (P3 encode_into) ------------------------------------------------------------

def buffer_spec(schema: Schema) -> list[tuple[str, np.dtype, tuple[int, ...]]]:
    """(key, dtype, per-row shape) for every array `encode_into` writes. Row i belongs to env_ids[i]."""
    spec: list[tuple[str, np.dtype, tuple[int, ...]]] = [("to_play", np.dtype(np.int32), ())]
    for t in schema.entity_types:
        spec.append((f"{t.name}.count", np.dtype(np.int32), ()))
        spec.append((f"{t.name}.ids", np.dtype(np.int32), (t.capacity,)))
        spec.append((f"{t.name}.fields", np.dtype(np.float32), (t.capacity, t.n_fields)))
    A, S, G = schema.max_actions, schema.max_slots, schema.n_action_fields
    spec.append(("actions.count", np.dtype(np.int32), ()))
    spec.append(("actions.type", np.dtype(np.int32), (A,)))
    spec.append(("actions.id", np.dtype(np.int32), (A,)))
    spec.append(("actions.slots", np.dtype(np.int32), (A, S)))
    spec.append(("actions.fields", np.dtype(np.float32), (A, G)))
    return spec


def allocate_buffers(schema: Schema, n: int) -> dict[str, np.ndarray]:
    """Zeroed, C-contiguous buffers for `n` rows, keyed as in docs/protocol.md section 4."""
    return {k: np.zeros((n, *shape), dtype=dt) for k, dt, shape in buffer_spec(schema)}
