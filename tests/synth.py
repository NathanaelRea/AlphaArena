"""Random valid frames (protocol version 2) for any schema, written into `allocate_buffers` buffers (tests only).

Every frame respects capacities, name lists, categorical ranges, refs and slot targets, and names a seat
to play (`to_play`, always 0 in single-player schemas), so `frames.validate_row` passes. Options restrict
ids (to leave some names unused) and set fields.
"""
from __future__ import annotations

import json
from pathlib import Path

import numpy as np

from alphaarena.schema import Field, Schema, allocate_buffers

ROOT = Path(__file__).resolve().parents[1]


def tiny_duel_schema() -> dict:
    """The worked example of docs/protocol.md section 3.3."""
    text = ROOT.joinpath("docs/protocol.md").read_text()
    start = text.index('{"protocol_version": 2, "game": "tiny_duel"')
    end = text.index("```", start)
    return json.loads(text[start:end])


def rich_schema() -> dict:
    """Several entity types, name lists, cat/bool/ref/privileged/hint_group fields, multi-slot actions, action names."""
    return {
        "protocol_version": 2, "game": "synthetic", "game_version": "1",
        "capabilities": ["deterministic_seed"],
        "name_lists": {"card": ["strike", "defend", "bash", "anger", "cleave", "zap"],
                       "monster": ["slime", "cultist", "louse"],
                       "status": ["vulnerable", "weak", "strength"],
                       "event": ["take_gold", "take_card", "leave"]},
        "entity_types": [
            {"name": "player", "capacity": 1, "fields": [
                {"name": "hp", "kind": "float", "norm": {"kind": "scale", "scale": 80}},
                {"name": "energy", "kind": "float", "norm": "none"},
                {"name": "in_combat", "kind": "bool"},
                {"name": "act", "kind": "cat", "size": 4},
                {"name": "hp_after_turn", "kind": "float", "hint_group": "previews"},
                {"name": "rng_luck", "kind": "float", "privileged": True}]},
            {"name": "card", "capacity": 12, "names": "card", "fields": [
                {"name": "cost", "kind": "float", "norm": "none"},
                {"name": "zone", "kind": "cat", "size": 3},
                {"name": "upgraded", "kind": "bool"},
                {"name": "copy_of", "kind": "cat", "names": "card"},
                {"name": "damage_preview", "kind": "float", "hint_group": "previews"},
                {"name": "draw_position", "kind": "float", "privileged": True},
                {"name": "next_zone", "kind": "cat", "size": 3, "privileged": True}]},
            {"name": "enemy", "capacity": 4, "names": "monster", "fields": [
                {"name": "hp", "kind": "float", "norm": {"kind": "log1p", "scale": 10}},
                {"name": "intent", "kind": "cat", "size": 5},
                {"name": "intent_damage", "kind": "float"},
                {"name": "next_intent", "kind": "cat", "size": 5, "privileged": True}]},
            {"name": "status", "capacity": 8, "names": "status", "fields": [
                {"name": "amount", "kind": "float"},
                {"name": "owner", "kind": "ref", "target": "enemy"},
                {"name": "secret_owner", "kind": "ref", "target": "enemy", "privileged": True}]},
            {"name": "option", "capacity": 3, "fields": [
                {"name": "gold", "kind": "float", "norm": {"kind": "symlog", "scale": 50}}]}],
        "action_fields": [
            {"name": "damage_dealt", "kind": "float", "hint_group": "previews"},
            {"name": "kills", "kind": "bool", "hint_group": "previews"},
            {"name": "cost_paid", "kind": "cat", "size": 4}],
        "action_types": [
            {"name": "end_turn", "slots": []},
            {"name": "play_card", "slots": [{"name": "card", "target": "card"},
                                            {"name": "target", "target": "enemy", "optional": True}]},
            {"name": "swap", "slots": [{"name": "a", "target": "card"}, {"name": "b", "target": "card"},
                                       {"name": "via", "target": "status", "optional": True}]},
            {"name": "choose_option", "names": "event", "slots": [{"name": "option", "target": "option"}]}],
        "max_actions": 10,
        "outcome": {"scalars": [{"name": "turns"}]},
        "settings": []}


def mp_schema() -> dict:
    """A multiplayer trading game (2 to 4 seats) in the style of docs/protocol.md section 3.4: one `seat` entity
    per seat numbered relative to the actor, hidden hands as privileged fields, the actor's own cards as
    entities, and an offer that another seat answers."""
    return {
        "protocol_version": 2, "game": "synthetic_mp", "game_version": "1",
        "capabilities": ["deterministic_seed"],
        "players": {"min": 2, "max": 4},
        "settings": [{"name": "players", "kind": "int", "min": 2, "max": 4, "default": 3}],
        "name_lists": {"resource": ["grain", "ore", "wool"]},
        "entity_types": [
            {"name": "seat", "capacity": 4, "fields": [
                {"name": "rel", "kind": "cat", "size": 4},
                {"name": "points", "kind": "float", "norm": "none"},
                {"name": "cards_in_hand", "kind": "float", "norm": "none"},
                {"name": "grain", "kind": "float", "privileged": True}]},
            {"name": "card", "capacity": 10, "names": "resource", "fields": [
                {"name": "tradeable", "kind": "bool"}]},
            {"name": "offer", "capacity": 1, "fields": [
                {"name": "give", "kind": "cat", "names": "resource"},
                {"name": "from", "kind": "ref", "target": "seat"}]}],
        "action_fields": [{"name": "points_gained", "kind": "float", "hint_group": "previews"}],
        "action_types": [
            {"name": "end_turn", "slots": []},
            {"name": "offer", "names": "resource", "slots": [{"name": "give", "target": "card"},
                                                             {"name": "to", "target": "seat"}]},
            {"name": "accept", "slots": [{"name": "offer", "target": "offer"}]},
            {"name": "refuse", "slots": []}],
        "max_actions": 12,
        "outcome": {"scalars": [{"name": "points"}]}}


def _field_values(rng: np.random.Generator, f: Field, n: int, counts: dict[str, int]) -> np.ndarray:
    if f.kind == "float":
        return (rng.normal(size=n) * 5.0 + rng.integers(-2, 3, size=n)).astype(np.float32)
    if f.kind == "bool":
        return rng.integers(0, 2, size=n).astype(np.float32)
    if f.kind == "cat":
        return rng.integers(0, f.size, size=n).astype(np.float32)
    c = counts[f.target]
    return rng.integers(-1, c, size=n).astype(np.float32) if c else np.full(n, -1, np.float32)


def fill_random(schema: Schema, bufs: dict[str, np.ndarray], rows, rng: np.random.Generator, *,
                exclude_ids: dict[str, set[int]] | None = None, exclude_action_types: set[int] | None = None,
                min_entities: int = 0, max_count: dict[str, int] | None = None) -> None:
    """Write a random valid frame into each of `rows`.

    exclude_ids: entity type name -> ids never used (to keep some names out of the frames).
    exclude_action_types: action type indices never offered.
    min_entities: lower bound on each type's count (capped by capacity).
    max_count: entity type name -> upper bound on its count (0 keeps a type out of the frames)."""
    exclude_ids = exclude_ids or {}
    exclude_action_types = exclude_action_types or set()
    max_count = max_count or {}
    S = schema.max_slots
    for r in rows:
        bufs["to_play"][r] = int(rng.integers(0, schema.max_players))
        counts = {}
        for t in schema.entity_types:
            hi = min(t.capacity, max_count.get(t.name, t.capacity))
            lo = min(min_entities, hi)
            counts[t.name] = int(rng.integers(lo, hi + 1))
        allowed = [i for i, a in enumerate(schema.action_types) if i not in exclude_action_types]
        feasible = [i for i in allowed if all(counts[s.target] > 0 for s in schema.action_types[i].slots if not s.optional)]
        if not feasible:                    # make one allowed action type feasible
            i = int(rng.choice(allowed))
            for s in schema.action_types[i].slots:
                if counts[s.target] == 0:
                    if max_count.get(s.target, 1) < 1:
                        raise ValueError(f"cannot offer {schema.action_types[i].name}: {s.target} is capped at 0")
                    counts[s.target] = 1
            feasible = [i]
        for t in schema.entity_types:
            c = counts[t.name]
            bufs[f"{t.name}.count"][r] = c
            if t.names is not None:
                ok = np.setdiff1d(np.arange(len(schema.name_lists[t.names])), sorted(exclude_ids.get(t.name, ())))
                bufs[f"{t.name}.ids"][r, :c] = rng.choice(ok, size=c) if c else []
            else:
                bufs[f"{t.name}.ids"][r, :c] = 0
            for j, f in enumerate(t.fields):
                bufs[f"{t.name}.fields"][r, :c, j] = _field_values(rng, f, c, counts)
        na = int(rng.integers(1, schema.max_actions + 1))
        bufs["actions.count"][r] = na
        for i in range(na):
            ti = int(rng.choice(feasible))
            at = schema.action_types[ti]
            bufs["actions.type"][r, i] = ti
            bufs["actions.id"][r, i] = int(rng.integers(0, len(schema.name_lists[at.names]))) if at.names else 0
            slots = np.full(S, -1, np.int32)
            for k, s in enumerate(at.slots):
                c = counts[s.target]
                if c and not (s.optional and rng.random() < 0.3):
                    slots[k] = rng.integers(0, c)
            bufs["actions.slots"][r, i, :S] = slots
            for j, f in enumerate(schema.action_fields):
                bufs["actions.fields"][r, i, j] = _field_values(rng, f, 1, counts)[0]


def random_buffers(schema: Schema, n: int, seed: int = 0, **kw) -> dict[str, np.ndarray]:
    """`n` rows of random valid frames. Entries past each count hold garbage, as real buffers may."""
    rng = np.random.default_rng(seed)
    bufs = allocate_buffers(schema, n)
    for v in bufs.values():         # garbage past the counts: pack_rows must never read it
        if v.dtype == np.float32:
            v[...] = np.nan
        elif v.ndim > 1:
            v[...] = 999_999
    fill_random(schema, bufs, range(n), rng, **kw)
    return bufs


def convert_buffers(old: Schema, ob: dict[str, np.ndarray], new: Schema, rows, rng: np.random.Generator,
                    new_values: bool = True) -> dict[str, np.ndarray]:
    """The same frames under another schema version, matched by name: ids and name-list categoricals are
    remapped by name, action types by name, slots by slot name. Fields the old schema lacks get random
    (nonzero) values when `new_values`, else 0; entity types it lacks get no entities."""
    rows = list(rows)
    nb = allocate_buffers(new, len(rows))
    otypes = {t.name: t for t in old.entity_types}

    def remap_names(vals: np.ndarray, olist: str | None, nlist: str | None) -> np.ndarray:
        if olist is None or nlist is None:
            return vals
        pos = {n: i for i, n in enumerate(new.name_lists[nlist])}
        lut = np.array([pos[n] for n in old.name_lists[olist]], np.int64)
        return lut[vals.astype(np.int64)]

    for i, r in enumerate(rows):
        nb["to_play"][i] = ob["to_play"][r]
        counts = {t.name: int(ob[f"{t.name}.count"][r]) if t.name in otypes else 0 for t in new.entity_types}
        for t in new.entity_types:
            c = counts[t.name]
            nb[f"{t.name}.count"][i] = c
            if not c:
                continue
            ot = otypes[t.name]
            nb[f"{t.name}.ids"][i, :c] = remap_names(ob[f"{t.name}.ids"][r, :c], ot.names, t.names)
            ofields = {f.name: j for j, f in enumerate(ot.fields)}
            for j, f in enumerate(t.fields):
                if f.name in ofields:
                    v = ob[f"{t.name}.fields"][r, :c, ofields[f.name]]
                    of = ot.fields[ofields[f.name]]
                    if f.kind == "cat" and f.names:
                        v = remap_names(v, of.names, f.names).astype(np.float32)
                    nb[f"{t.name}.fields"][i, :c, j] = v
                elif new_values:
                    v = _field_values(rng, f, c, counts)
                    if f.kind == "float":
                        v = np.where(v == 0, 1.5, v)
                    nb[f"{t.name}.fields"][i, :c, j] = v
        na = int(ob["actions.count"][r])
        nb["actions.count"][i] = na
        oaf = {f.name: j for j, f in enumerate(old.action_fields)}
        for a in range(na):
            oat = old.action_types[int(ob["actions.type"][r, a])]
            ti = new.action_type_index(oat.name)
            at = new.action_types[ti]
            nb["actions.type"][i, a] = ti
            nb["actions.id"][i, a] = remap_names(np.array([ob["actions.id"][r, a]]), oat.names, at.names)[0]
            oslot = {s.name: k for k, s in enumerate(oat.slots)}
            sl = np.full(new.max_slots, -1, np.int32)
            for k, s in enumerate(at.slots):
                if s.name in oslot:
                    sl[k] = ob["actions.slots"][r, a, oslot[s.name]]
                elif not s.optional:
                    raise ValueError(f"{at.name}: new required slot {s.name} cannot be filled")
            nb["actions.slots"][i, a] = sl
            for j, f in enumerate(new.action_fields):
                if f.name in oaf:
                    nb["actions.fields"][i, a, j] = ob["actions.fields"][r, a, oaf[f.name]]
                elif new_values:
                    v = _field_values(rng, f, 1, counts)[0]
                    nb["actions.fields"][i, a, j] = 2.5 if (f.kind == "float" and v == 0) else v
    return nb
