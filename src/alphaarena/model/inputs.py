"""The model's named inputs, decided from the schema and the config (PRD C2, H1, H2, M3).

`InputSpec.build(schema, cfg, extra_action_fields)` lists, per entity type, the fields the network reads
(fields whose `hint_group` is switched off in `[hints] disable_groups`, or marked `drop` in
`[model.fields]`, are left out), each field's input transform (the schema's `norm`, overridden by
`[model.fields]`), categorical sizes, ref targets and privileged flags; the action types with their slots;
and the action fields (the schema's, then the extra ones such as lookahead hints `la_*`).

Every learnable input has a stable string name that checkpoints store, so weights can be matched by name
when the schema changes (M3):

    entity type          entity_type:card
    entity field         card.cost
    action type          action_type:play_card
    action slot          slot:play_card.target
    action field         actions.damage_dealt          (extra fields too: actions.la_delta_player_hp)
    name (id) in a list  name:card:strike
    categorical value    card.zone=2, card.upgrade_of=strike (fields with a name list use the name)
"""
from __future__ import annotations

import re
from dataclasses import dataclass, field
from typing import Any, Iterable, Sequence

from ..config import Config, ConfigError, FieldOverride
from ..schema import NAME_RE, NORM_KINDS, Field, Norm, Schema

ACTIONS = "actions"
NONE_LABEL = "<none>"
# Config overrides for these keys are ignored when the field is absent (lookahead hints may be switched off).
_OPTIONAL_OVERRIDE = re.compile(r"^actions\.la_")


# ---- inputs -------------------------------------------------------------------------------------

@dataclass(frozen=True)
class FieldInput:
    """One field the network reads."""
    key: str                        # "card.cost" or "actions.damage_dealt"
    owner: str                      # entity type name, or "actions"
    name: str
    column: int                     # column in the raw field array (PackedFrames keeps every schema field)
    kind: str                       # float | bool | cat | ref
    norm: Norm = Norm()
    size: int = 0                   # cat: number of values
    names: str | None = None        # cat: name list the value indexes into
    target: str | None = None       # ref: entity type it points at
    privileged: bool = False        # value head only
    hint_group: str | None = None
    extra: bool = False             # an action field supplied outside the schema (lookahead hints)

    @property
    def is_float_like(self) -> bool:
        return self.kind in ("float", "bool")

    def signature(self) -> dict:
        """What must stay equal for a checkpoint to load this field (M4)."""
        return {"kind": self.kind, "names": self.names, "target": self.target,
                "size": self.size if self.kind == "cat" and self.names is None else None,
                "privileged": self.privileged}

    def value_labels(self, name_lists: dict[str, tuple[str, ...]]) -> list[str]:
        """Row labels of this categorical field's embedding table."""
        vals = name_lists[self.names] if self.names else [str(k) for k in range(self.size)]
        return [f"{self.key}={v}" for v in vals]

    def to_dict(self) -> dict:
        return {"key": self.key, "owner": self.owner, "name": self.name, "column": self.column, "kind": self.kind,
                "norm": self.norm.to_json(), "size": self.size, "names": self.names, "target": self.target,
                "privileged": self.privileged, "hint_group": self.hint_group, "extra": self.extra}

    @classmethod
    def from_dict(cls, d: dict) -> "FieldInput":
        d = dict(d)
        d["norm"] = Norm(d["norm"]["kind"], float(d["norm"]["scale"]))
        return cls(**d)


def _select(fields: Iterable[FieldInput], kinds: tuple[str, ...], privileged: bool) -> tuple[FieldInput, ...]:
    return tuple(f for f in fields if f.kind in kinds and f.privileged == privileged)


@dataclass(frozen=True)
class EntityInput:
    name: str
    index: int                      # position in schema.entity_types
    capacity: int
    names: str | None               # name list the entity id indexes into
    n_raw: int                      # number of schema fields (columns of the raw field array)
    fields: tuple[FieldInput, ...]  # the fields the network reads, schema order

    @property
    def key(self) -> str:
        return f"entity_type:{self.name}"

    @property
    def float_fields(self) -> tuple[FieldInput, ...]:
        return _select(self.fields, ("float", "bool"), False)

    @property
    def cat_fields(self) -> tuple[FieldInput, ...]:
        return _select(self.fields, ("cat",), False)

    @property
    def ref_fields(self) -> tuple[FieldInput, ...]:
        return _select(self.fields, ("ref",), False)

    @property
    def priv_float_fields(self) -> tuple[FieldInput, ...]:
        return _select(self.fields, ("float", "bool"), True)

    @property
    def priv_cat_fields(self) -> tuple[FieldInput, ...]:
        return _select(self.fields, ("cat",), True)

    @property
    def priv_ref_fields(self) -> tuple[FieldInput, ...]:
        return _select(self.fields, ("ref",), True)

    @property
    def has_privileged(self) -> bool:
        return any(f.privileged for f in self.fields)

    def to_dict(self) -> dict:
        return {"name": self.name, "index": self.index, "capacity": self.capacity, "names": self.names,
                "n_raw": self.n_raw, "fields": [f.to_dict() for f in self.fields]}

    @classmethod
    def from_dict(cls, d: dict) -> "EntityInput":
        return cls(d["name"], d["index"], d["capacity"], d["names"], d["n_raw"],
                   tuple(FieldInput.from_dict(f) for f in d["fields"]))


@dataclass(frozen=True)
class SlotInput:
    action_type: str
    name: str
    index: int                      # slot position within the action's slot array
    target: str                     # entity type
    optional: bool

    @property
    def key(self) -> str:
        return f"slot:{self.action_type}.{self.name}"

    def to_dict(self) -> dict:
        return {"action_type": self.action_type, "name": self.name, "index": self.index, "target": self.target,
                "optional": self.optional}


@dataclass(frozen=True)
class ActionTypeInput:
    name: str
    index: int                      # position in schema.action_types (the frame's action type value)
    names: str | None               # name list the action id indexes into
    slots: tuple[SlotInput, ...]

    @property
    def key(self) -> str:
        return f"action_type:{self.name}"

    def to_dict(self) -> dict:
        return {"name": self.name, "index": self.index, "names": self.names, "slots": [s.to_dict() for s in self.slots]}

    @classmethod
    def from_dict(cls, d: dict) -> "ActionTypeInput":
        return cls(d["name"], d["index"], d["names"], tuple(SlotInput(**s) for s in d["slots"]))


# ---- the spec -----------------------------------------------------------------------------------

@dataclass(frozen=True)
class InputSpec:
    schema_hash: str
    game: str
    name_lists: dict[str, tuple[str, ...]]
    entities: tuple[EntityInput, ...]
    action_types: tuple[ActionTypeInput, ...]
    action_fields: tuple[FieldInput, ...]   # read by the network: kept schema action fields, then extra fields
    n_schema_action_fields: int             # G: schema action fields (raw columns 0..G-1)
    n_extra_action_fields: int              # L: extra action fields (raw columns G..G+L-1)
    max_actions: int
    max_slots: int
    dropped: tuple[str, ...] = ()           # field keys left out by the config (hint groups, `drop`)
    extra_fields: tuple[Field, ...] = field(default=(), compare=False)

    # ---- building ---------------------------------------------------------------------------
    @classmethod
    def build(cls, schema: Schema, cfg: Config | None = None,
              extra_action_fields: Sequence[Field] = ()) -> "InputSpec":
        cfg = cfg or Config()
        disabled = set(cfg.hints.disable_groups)
        overrides: dict[str, FieldOverride] = dict(cfg.model.fields)
        extra = tuple(extra_action_fields)
        _check_extra(schema, extra)

        known = {f"{t.name}.{f.name}" for t in schema.entity_types for f in t.fields}
        known |= {f"{ACTIONS}.{f.name}" for f in (*schema.action_fields, *extra)}
        unknown = sorted(k for k in overrides if k not in known and not _OPTIONAL_OVERRIDE.match(k))
        if unknown:
            raise ConfigError(f"model.fields: no such field(s) {unknown}; keys are \"type.field\" or \"actions.field\"")

        dropped: list[str] = []

        def make(owner: str, f: Field, column: int, is_extra: bool = False) -> FieldInput | None:
            key = f"{owner}.{f.name}"
            ov = overrides.get(key)
            if (f.hint_group is not None and f.hint_group in disabled) or (ov is not None and ov.drop):
                dropped.append(key)
                return None
            return FieldInput(key=key, owner=owner, name=f.name, column=column, kind=f.kind,
                              norm=_norm(key, f, ov), size=f.size, names=f.names, target=f.target,
                              privileged=f.privileged, hint_group=f.hint_group, extra=is_extra)

        entities = []
        for ti, t in enumerate(schema.entity_types):
            fl = tuple(x for j, f in enumerate(t.fields) if (x := make(t.name, f, j)) is not None)
            entities.append(EntityInput(t.name, ti, t.capacity, t.names, t.n_fields, fl))
        G = schema.n_action_fields
        afl = [x for j, f in enumerate(schema.action_fields) if (x := make(ACTIONS, f, j)) is not None]
        afl += [x for j, f in enumerate(extra) if (x := make(ACTIONS, f, G + j, True)) is not None]
        ats = tuple(ActionTypeInput(a.name, ai, a.names,
                                    tuple(SlotInput(a.name, s.name, k, s.target, s.optional) for k, s in enumerate(a.slots)))
                    for ai, a in enumerate(schema.action_types))
        return cls(schema_hash=schema.hash, game=schema.game, name_lists=dict(schema.name_lists),
                   entities=tuple(entities), action_types=ats, action_fields=tuple(afl),
                   n_schema_action_fields=G, n_extra_action_fields=len(extra), max_actions=schema.max_actions,
                   max_slots=schema.max_slots, dropped=tuple(dropped), extra_fields=extra)

    # ---- lookups ----------------------------------------------------------------------------
    @property
    def n_entity_types(self) -> int:
        return len(self.entities)

    @property
    def n_raw_action_fields(self) -> int:
        return self.n_schema_action_fields + self.n_extra_action_fields

    def entity(self, name: str) -> EntityInput:
        for e in self.entities:
            if e.name == name:
                return e
        raise KeyError(f"no entity type {name!r}")

    def entity_index(self, name: str) -> int:
        return self.entity(name).index

    @property
    def action_float_fields(self) -> tuple[FieldInput, ...]:
        return _select(self.action_fields, ("float", "bool"), False)

    @property
    def action_cat_fields(self) -> tuple[FieldInput, ...]:
        return _select(self.action_fields, ("cat",), False)

    @property
    def slots(self) -> tuple[SlotInput, ...]:
        """Every (action type, slot), in schema order; the network has one projection per slot."""
        return tuple(s for a in self.action_types for s in a.slots)

    def _lists(self, owners: Iterable[str | None]) -> list[str]:
        out: list[str] = []
        for n in owners:
            if n is not None and n not in out:
                out.append(n)
        return out

    @property
    def entity_name_lists(self) -> list[str]:
        """Name lists used for entity ids, in order of first use. They share one embedding table."""
        return self._lists(e.names for e in self.entities)

    @property
    def action_name_lists(self) -> list[str]:
        return self._lists(a.names for a in self.action_types)

    def _name_rows(self, lists: list[str]) -> tuple[list[str], dict[str, int]]:
        labels, base = [NONE_LABEL], {}
        for ln in lists:
            base[ln] = len(labels)
            labels += [f"name:{ln}:{n}" for n in self.name_lists[ln]]
        return labels, base

    def entity_name_labels(self) -> list[str]:
        """Rows of the entity name table: row 0 is `<none>` (types without a name list), then each list's names."""
        return self._name_rows(self.entity_name_lists)[0]

    def entity_name_base(self) -> dict[str, int]:
        return self._name_rows(self.entity_name_lists)[1]

    def action_name_labels(self) -> list[str]:
        return self._name_rows(self.action_name_lists)[0]

    def action_name_base(self) -> dict[str, int]:
        return self._name_rows(self.action_name_lists)[1]

    def input_names(self) -> list[str]:
        """Every learnable input's stable name (see the module docstring)."""
        out = [e.key for e in self.entities]
        for e in self.entities:
            out += [f.key for f in e.fields]
        out += [a.key for a in self.action_types] + [s.key for s in self.slots]
        out += [f.key for f in self.action_fields]
        lists = self.entity_name_lists + [n for n in self.action_name_lists if n not in self.entity_name_lists]
        lists += [f.names for f in self.categorical_fields() if f.names and f.names not in lists]
        for ln in dict.fromkeys(lists):
            out += [f"name:{ln}:{n}" for n in self.name_lists[ln]]
        for f in self.categorical_fields():
            if f.names is None:
                out += f.value_labels(self.name_lists)
        return out

    def categorical_fields(self) -> list[FieldInput]:
        return [f for e in self.entities for f in e.fields if f.kind == "cat"] + list(self.action_cat_fields)

    def all_fields(self) -> list[FieldInput]:
        return [f for e in self.entities for f in e.fields] + list(self.action_fields)

    # ---- serialization ----------------------------------------------------------------------
    def to_dict(self) -> dict[str, Any]:
        return {"schema_hash": self.schema_hash, "game": self.game,
                "name_lists": {k: list(v) for k, v in self.name_lists.items()},
                "entities": [e.to_dict() for e in self.entities],
                "action_types": [a.to_dict() for a in self.action_types],
                "action_fields": [f.to_dict() for f in self.action_fields],
                "n_schema_action_fields": self.n_schema_action_fields,
                "n_extra_action_fields": self.n_extra_action_fields,
                "max_actions": self.max_actions, "max_slots": self.max_slots, "dropped": list(self.dropped)}

    @classmethod
    def from_dict(cls, d: dict) -> "InputSpec":
        return cls(schema_hash=d["schema_hash"], game=d["game"],
                   name_lists={k: tuple(v) for k, v in d["name_lists"].items()},
                   entities=tuple(EntityInput.from_dict(e) for e in d["entities"]),
                   action_types=tuple(ActionTypeInput.from_dict(a) for a in d["action_types"]),
                   action_fields=tuple(FieldInput.from_dict(f) for f in d["action_fields"]),
                   n_schema_action_fields=d["n_schema_action_fields"], n_extra_action_fields=d["n_extra_action_fields"],
                   max_actions=d["max_actions"], max_slots=d["max_slots"], dropped=tuple(d.get("dropped", ())))

    def summary(self) -> str:
        lines = [f"inputs for {self.game} (schema {self.schema_hash[:12]})"]
        for e in self.entities:
            kinds = ", ".join(f"{f.name}:{f.kind}{'*' if f.privileged else ''}" for f in e.fields)
            lines.append(f"  {e.name} (cap {e.capacity}{', names ' + e.names if e.names else ''}): {kinds}")
        lines.append("  actions: " + ", ".join(f"{a.name}({', '.join(s.name for s in a.slots)})" for a in self.action_types))
        lines.append("  action fields: " + ", ".join(f.name for f in self.action_fields))
        if self.dropped:
            lines.append("  dropped by config: " + ", ".join(self.dropped))
        return "\n".join(lines)


# ---- helpers ------------------------------------------------------------------------------------

def _norm(key: str, f: Field, ov: FieldOverride | None) -> Norm:
    if ov is None or (ov.norm is None and ov.scale is None):
        return f.norm
    if f.kind in ("cat", "ref"):
        raise ConfigError(f"model.fields.{key}: {f.kind} fields take no norm")
    if ov.norm is not None:
        kind = ov.norm
        scale = ov.scale if ov.scale is not None else (f.norm.scale if kind == f.norm.kind else 1.0)
    else:
        kind = f.norm.kind if f.norm.kind != "none" else "scale"
        scale = ov.scale
    if kind not in NORM_KINDS:
        raise ConfigError(f"model.fields.{key}: norm {kind!r} not in {NORM_KINDS}")
    if not scale or scale <= 0:
        raise ConfigError(f"model.fields.{key}: scale must be > 0")
    return Norm(kind, float(scale))


def _check_extra(schema: Schema, extra: tuple[Field, ...]) -> None:
    seen = {f.name for f in schema.action_fields}
    for f in extra:
        if not isinstance(f, Field):
            raise TypeError(f"extra action fields must be schema.Field, got {type(f).__name__}")
        if not NAME_RE.match(f.name):
            raise ValueError(f"extra action field name {f.name!r} must match {NAME_RE.pattern}")
        if f.name in seen:
            raise ValueError(f"extra action field {f.name!r} clashes with another action field")
        if f.kind not in ("float", "bool", "cat"):
            raise ValueError(f"extra action field {f.name!r}: kind {f.kind!r} must be float, bool or cat")
        if f.privileged:
            raise ValueError(f"extra action field {f.name!r} cannot be privileged")
        if f.kind == "cat" and f.size < 1:
            raise ValueError(f"extra action field {f.name!r}: categorical fields need size >= 1")
        if f.names is not None and f.names not in schema.name_lists:
            raise ValueError(f"extra action field {f.name!r}: unknown name list {f.names!r}")
        seen.add(f.name)
