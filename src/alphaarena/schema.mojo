"""Protocol v1 schema invariants and canonical identity."""
from std.collections import Set
from alphaarena.data import Json


def schema_hash(schema: Json) -> String:
    if not schema.has("hash"):
        return schema.sha256()
    var canonical = Json.obj()
    for key in schema.keys():
        if key != "hash":
            canonical.set(key, schema[key])
    return canonical.sha256()


def find_name(items: Json, name: String) raises -> Int:
    for i in range(len(items)):
        if items[i]["name"].s(items[i].s()) == name:
            return i
    raise Error("unknown schema name " + name)


def _check_name(name: String) raises:
    if not name:
        raise Error("missing schema name")
    var start = True
    for byte in name.as_bytes():
        var c = Int(byte)
        if not (97 <= c <= 122 or (not start and (48 <= c <= 57 or c == 95))):
            raise Error("invalid schema name " + name)
        start = False


def _names(items: Json, group: String) raises -> List[String]:
    if items.kind() != "null" and items.kind() != "array":
        raise Error(group + " must be an array")
    var names = List[String]()
    for i in range(len(items)):
        var name = items[i]["name"].s(items[i].s())
        _check_name(name)
        if name in names:
            raise Error("duplicate " + group + " name " + name)
        names.append(name^)
    return names^


def _fields(
    items: Json, types: List[String], vocab: Json, actions: Bool
) raises:
    _ = _names(items, "field")
    for i in range(len(items)):
        var field = items[i]
        var kind = field["kind"].s()
        var names = field["names"]
        if kind == "cat":
            if names.kind() != "null":
                if not vocab.has(names.s()):
                    raise Error("unknown category vocabulary")
            elif field["size"].i() < 1:
                raise Error("categorical field requires size or names")
        elif names.kind() != "null":
            raise Error("only categorical fields take names")
        if kind == "ref":
            if field["target"].s() not in types:
                raise Error("unknown reference target")
        elif field["target"].kind() != "null":
            raise Error("only reference fields take a target")
        if actions and (kind == "ref" or field["privileged"].b()):
            raise Error(
                "privileged fields and references are invalid on actions"
            )
        var norm = field["norm"]
        if kind == "cat" or kind == "ref":
            if norm.kind() != "null":
                raise Error("categories and references cannot have norms")
        elif kind != "float" and kind != "bool":
            raise Error("invalid field kind " + kind)
        var transform = norm.s(norm["kind"].s("none"))
        if (
            transform != "none"
            and transform != "scale"
            and transform != "log1p"
            and transform != "symlog"
        ):
            raise Error("invalid field norm " + transform)
        if norm["scale"].f(1) <= 0:
            raise Error("norm scale must be positive")


def validate_schema(schema: Json) raises:
    if schema["protocol_version"].i() != 1 or not schema["game"].s():
        raise Error("expected protocol_version 1 and a game name")
    var caps = schema["capabilities"]
    for i in range(len(caps)):
        var cap = caps[i].s()
        if (
            cap != "deterministic_seed"
            and cap != "snapshot_restore"
            and cap != "reference_bot"
            and cap != "json_frames"
            and cap != "describe"
            and cap != "sample_hidden"
            and cap != "state_key"
            and cap != "observation_key"
            and cap != "terminal_proof"
            and cap != "heuristic_value"
        ):
            raise Error("unknown capability " + cap)
    var vocab = schema["name_lists"]
    for name in vocab.keys():
        _check_name(name)
        var names = vocab[name]
        if names.kind() != "array" or len(names) == 0:
            raise Error("empty name list " + name)
        var seen = Set[String]()
        for i in range(len(names)):
            var value = names[i].s()
            if not value or value in seen:
                raise Error("empty or duplicate value in " + name)
            seen.add(value^)
    var entities = schema["entity_types"]
    var actions = schema["action_types"]
    var types = _names(entities, "entity type")
    _ = _names(actions, "action type")
    if len(types) < 1 or len(actions) < 1 or schema["max_actions"].i() < 1:
        raise Error("need entities, actions and positive max_actions")
    if "actions" in types:
        raise Error("actions is a reserved entity name")
    for i in range(len(types) + len(actions)):
        var item = entities[i] if i < len(types) else actions[i - len(types)]
        if item["names"].kind() != "null" and not vocab.has(item["names"].s()):
            raise Error("unknown name list")
        if i < len(types):
            if item["capacity"].i() < 1:
                raise Error("entity capacity must be positive")
            _fields(item["fields"], types, vocab, False)
        else:
            var slots = item["slots"]
            _ = _names(slots, "slot")
            for j in range(len(slots)):
                if slots[j]["target"].s() not in types:
                    raise Error("unknown slot target")
    _fields(schema["action_fields"], types, vocab, True)
    _ = _names(schema.path("outcome.scalars"), "outcome scalar")
    var scoring = schema.path("outcome.scoring").s("split")
    if scoring != "split" and scoring != "shared":
        raise Error("unknown outcome scoring")
    var settings = schema["settings"]
    var keys = _names(settings, "setting")
    var players = schema["players"]
    var lo = players["min"].i() if schema.has("players") else 1
    var hi = players["max"].i() if schema.has("players") else 1
    if lo < 1 or hi < lo or (lo != hi and "players" not in keys):
        raise Error("invalid player range or missing players setting")
    for i in range(len(settings)):
        var s = settings[i]
        var v = s["default"]
        var kind = s["kind"].s()
        if s["name"].s() == "players" and (
            hi == 1 or kind != "int" or s["min"].i() != lo or s["max"].i() != hi
        ):
            raise Error("players setting must match the declared range")
        if not s.has("default"):
            raise Error("missing setting default")
        if kind == "cat":
            var found = False
            for j in range(len(s["values"])):
                found |= v.dump() == s["values"][j].dump()
            if not found:
                raise Error("unknown categorical default")
        elif kind == "int" or kind == "float":
            if v.kind() != "int" and not (
                kind == "float" and v.kind() == "float"
            ):
                raise Error("expected numeric setting default")
            if v.f() < s["min"].f(v.f()) or v.f() > s["max"].f(v.f()):
                raise Error("setting default outside allowed range")
        else:
            raise Error("invalid setting kind " + kind)
