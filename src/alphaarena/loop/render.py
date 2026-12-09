"""Readable game states and actions from the schema alone (PRD L3), so replays work for any simulator.

A frame here is the protocol's JSON frame (`frames.frame_to_json`, protocol section 7): `to_play`, for each
entity type its `ids` and `fields` rows, and the legal actions with `type`, `id`, `slots` and `fields`.
Everything game-specific in the rendering comes from the schema:

- an entity is labelled by its type and index in the frame, plus its name when the type has a name list
  (`card[2] strike`; a type with capacity 1 is just `player`);
- a field shows its value by kind: floats compact (`hp 12`, `ratio 0.25`), bools `yes` / `no`, categorical
  fields the name from their name list (else the number), ref fields the label of the entity they point at
  (`-` for none); privileged fields (hidden from the policy, seen by the value head) are marked `*`;
- an action is its type, the name of its id when the type has a name list, the entities its slots point at,
  and its nonzero schema action fields: `play: card=card[0] strike, target=enemy[1] goblin (damage 4)`.

`named_frame` gives the same as JSON (for report.json), `state_text` the entities as text and `action_text`
one action. A simulator with the `describe` capability also has its own text; the report shows both.
"""
from __future__ import annotations

from typing import Any

from ..schema import EntityType, Field, Schema


def _num(x: float) -> str:
    x = float(x)
    if x.is_integer() and abs(x) < 1e15:
        return str(int(x))
    return f"{x:.4g}"


def _label(t: EntityType, frame: dict, i: int, name_lists: dict) -> str:
    ids = frame["entities"].get(t.name, {}).get("ids", [])
    base = t.name if t.capacity == 1 else f"{t.name}[{i}]"
    if t.names is not None and 0 <= i < len(ids):
        lst = name_lists.get(t.names, ())
        k = int(ids[i])
        if 0 <= k < len(lst):
            return f"{base} {lst[k]}"
    return base


def entity_label(schema: Schema, frame: dict, tname: str, i: int) -> str:
    """`enemy[1] goblin`: the entity's type, index in the frame and name (when its type has a name list)."""
    return _label(schema.entity(tname), frame, int(i), schema.name_lists)


def _value(schema: Schema, f: Field, v: float, frame: dict) -> Any:
    """A field's value for JSON: number, bool, name (categorical with a name list) or entity label (ref)."""
    if f.kind == "bool":
        return bool(v)
    if f.kind == "cat":
        k = int(v)
        if f.names is not None:
            lst = schema.name_lists.get(f.names, ())
            return lst[k] if 0 <= k < len(lst) else k
        return k
    if f.kind == "ref":
        k = int(v)
        if k < 0:
            return None
        t = schema.entity(f.target)
        n = len(frame["entities"].get(t.name, {}).get("ids", []))
        return _label(t, frame, k, schema.name_lists) if k < n else f"{t.name}[{k}]?"
    x = float(v)
    return int(x) if x.is_integer() and abs(x) < 1e15 else x


def _show(v: Any) -> str:
    if v is None:
        return "-"
    if isinstance(v, bool):
        return "yes" if v else "no"
    if isinstance(v, (int, float)):
        return _num(v)
    return str(v)


def _action(schema: Schema, frame: dict, a: int) -> dict:
    act = frame["actions"][a]
    at = schema.action_types[schema.action_type_index(act["type"])]
    name = None
    if at.names is not None:
        lst = schema.name_lists.get(at.names, ())
        k = int(act.get("id", 0))
        name = lst[k] if 0 <= k < len(lst) else str(k)
    slots: dict[str, str | None] = {}
    raw = act.get("slots", [])
    for j, s in enumerate(at.slots):
        k = int(raw[j]) if j < len(raw) else -1
        t = schema.entity(s.target)
        n = len(frame["entities"].get(t.name, {}).get("ids", []))
        slots[s.name] = None if k < 0 else (_label(t, frame, k, schema.name_lists) if k < n else f"{t.name}[{k}]?")
    fields = {f.name: _value(schema, f, v, frame) for f, v in zip(schema.action_fields, act.get("fields", []))}
    text = at.name + (f" {name}" if name is not None else "")
    if slots:
        text += ": " + ", ".join(f"{k}={_show(v)}" for k, v in slots.items())
    shown = [f"{k} {_show(v)}" for k, v in fields.items() if v not in (0, 0.0, False, None)]
    if shown:
        text += " (" + ", ".join(shown) + ")"
    return {"index": a, "type": at.name, "name": name, "slots": slots, "fields": fields, "text": text}


def action_text(schema: Schema, frame: dict, a: int) -> str:
    """One legal action of a frame as text (module docstring)."""
    return _action(schema, frame, int(a))["text"]


def named_frame(schema: Schema, frame: dict) -> dict:
    """The frame with names: `entities` {type: [{"label", "name", "fields": {field: value}}]}, `privileged` (the
    privileged fields shown, "type.field"), `actions` [{"index", "type", "name", "slots", "fields", "text"}]."""
    ents: dict[str, list[dict]] = {}
    priv: list[str] = []
    for t in schema.entity_types:
        e = frame["entities"].get(t.name, {"ids": [], "fields": []})
        rows = []
        for i, vals in enumerate(e.get("fields", [])):
            label = _label(t, frame, i, schema.name_lists)
            name = label.split(" ", 1)[1] if " " in label else None
            rows.append({"label": label, "name": name,
                         "fields": {f.name: _value(schema, f, v, frame) for f, v in zip(t.fields, vals)}})
        if rows:
            ents[t.name] = rows
            priv += [f"{t.name}.{f.name}" for f in t.fields if f.privileged]
    return {"to_play": int(frame.get("to_play", 0)), "entities": ents, "privileged": priv,
            "actions": [_action(schema, frame, a) for a in range(len(frame.get("actions", [])))]}


def state_text(schema: Schema, frame: dict) -> str:
    """The frame's entities as text, one line each: `enemy[0] slime: hp 12, intent 5, next_intent* 7`."""
    nf = named_frame(schema, frame)
    lines = []
    if schema.multiplayer:
        lines.append(f"seat {nf['to_play']} to play (frame from its perspective)")
    priv = set(nf["privileged"])
    for tname, rows in nf["entities"].items():
        for r in rows:
            parts = [f"{k}{'*' if f'{tname}.{k}' in priv else ''} {_show(v)}" for k, v in r["fields"].items()]
            lines.append(f"{r['label']}: " + ", ".join(parts) if parts else r["label"])
    if priv:
        lines.append("(* privileged: seen by the value head, hidden from the policy)")
    return "\n".join(lines)
