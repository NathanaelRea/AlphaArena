# Adapted from AlphaDefect (https://github.com/hmty-CHEN/AlphaDefect-Public, MIT, (c) 2026 Qiyue Chen), python/sts2env/protocol.py at 51b6ccb.
from std.memory import bitcast
from std.math import isfinite
from alphaarena.data import Frame, Entities, Json

comptime MAGIC = UInt32(0x31464141)


def put_word(mut data: List[UInt8], value: UInt32):
    for i in range(4):
        data.append(UInt8(value >> UInt32(8 * i)))


def word(data: List[UInt8], mut offset: Int) raises -> UInt32:
    if offset < 0 or offset > len(data) - 4:
        raise Error("Truncated protocol word")
    var result = UInt32(0)
    for i in range(4):
        result |= UInt32(data[offset + i]) << UInt32(8 * i)
    offset += 4
    return result


def put_long(mut data: List[UInt8], value: UInt64):
    put_word(data, UInt32(value))
    put_word(data, UInt32(value >> 32))


def long_word(data: List[UInt8], mut offset: Int) raises -> UInt64:
    var low = UInt64(word(data, offset))
    return low | (UInt64(word(data, offset)) << 32)


def text_bytes(value: String) -> List[UInt8]:
    var data = List[UInt8]()
    for byte in value.as_bytes():
        data.append(byte)
    return data^


def bytes_text(data: List[UInt8], start: Int = 0) -> String:
    return String(
        from_utf8_lossy=Span(
            unsafe_ptr=data.unsafe_ptr().unsafe_offset(start),
            length=len(data) - start,
        )
    )


def empty_frame(schema: Json) -> Frame:
    var frame = Frame()
    for _ in range(len(schema["entity_types"])):
        frame.entities.append(Entities())
    return frame^


def encode_frame(schema: Json, frame: Frame, mut data: List[UInt8]):
    var words = (
        5
        + len(frame.entities)
        + len(frame.action_type)
        + len(frame.action_id)
        + len(frame.action_slots)
        + len(frame.action_fields)
    )
    for entity in frame.entities:
        words += len(entity.ids) + len(entity.fields)
    put_word(data, MAGIC)
    put_word(data, UInt32(words * 4))
    put_word(data, UInt32(len(frame.entities)))
    put_word(data, UInt32(len(frame.action_type)))
    put_word(data, UInt32(frame.to_play))
    for entity in frame.entities:
        put_word(data, UInt32(len(entity.ids)))
    for entity in frame.entities:
        for id in entity.ids:
            put_word(data, UInt32(id))
        for value in entity.fields:
            put_word(data, bitcast[DType.uint32](value))
    for kind in frame.action_type:
        put_word(data, UInt32(kind))
    for id in frame.action_id:
        put_word(data, UInt32(id))
    for slot in frame.action_slots:
        put_word(data, UInt32(slot))
    for value in frame.action_fields:
        put_word(data, bitcast[DType.uint32](value))


def max_slots(schema: Json) -> Int:
    var result = 0
    var types = schema["action_types"]
    for i in range(len(types)):
        result = max(result, len(types[i]["slots"]))
    return result


def decode_frame(
    schema: Json, data: List[UInt8], mut offset: Int
) raises -> Frame:
    var start = offset
    if word(data, offset) != MAGIC:
        raise Error("Invalid frame magic")
    var length = Int(word(data, offset))
    var types = schema["entity_types"]
    var type_count = Int(word(data, offset))
    var action_count = Int(word(data, offset))
    var frame = Frame()
    frame.to_play = Int(word(data, offset))
    if (
        length < 20 + 4 * type_count
        or length % 4 != 0
        or length > len(data) - start
        or type_count != len(types)
    ):
        raise Error("Invalid frame length or entity count")
    if action_count > schema["max_actions"].i():
        raise Error("Frame exceeds action capacity")
    var counts = List[Int]()
    var slots = max_slots(schema)
    var fields = len(schema["action_fields"])
    var words = 5 + type_count + action_count * (2 + slots + fields)
    for i in range(type_count):
        var count = Int(word(data, offset))
        if count > types[i]["capacity"].i():
            raise Error("Frame exceeds entity capacity")
        counts.append(count)
        words += count * (1 + len(types[i]["fields"]))
    if words != length // 4:
        raise Error("Frame length does not match its counts")
    for i in range(type_count):
        var entity = Entities()
        for _ in range(counts[i]):
            entity.ids.append(Int(Int32(word(data, offset))))
        for _ in range(counts[i] * len(types[i]["fields"])):
            entity.fields.append(bitcast[DType.float32](word(data, offset)))
        frame.entities.append(entity^)
    for _ in range(action_count):
        frame.action_type.append(Int(Int32(word(data, offset))))
    for _ in range(action_count):
        frame.action_id.append(Int(Int32(word(data, offset))))
    for _ in range(action_count * slots):
        frame.action_slots.append(Int(Int32(word(data, offset))))
    for _ in range(action_count * fields):
        frame.action_fields.append(bitcast[DType.float32](word(data, offset)))
    return frame^


def frame_to_json(schema: Json, frame: Frame) -> Json:
    var result = Json.obj()
    result.set("to_play", Json(frame.to_play))
    var entities = Json.obj()
    var types = schema["entity_types"]
    for i in range(len(types)):
        var entry = Json.obj()
        var ids = Json.array()
        var rows = Json.array()
        var width = len(types[i]["fields"])
        ref entity = frame.entities[i]
        for row in range(len(entity.ids)):
            ids.push(Json(entity.ids[row]))
            var fields = Json.array()
            for column in range(width):
                fields.push(Json(Float64(entity.fields[row * width + column])))
            rows.push(fields)
        entry.set("ids", ids)
        entry.set("fields", rows)
        entities.set(types[i]["name"].s(), entry)
    result.set("entities", entities)
    var actions = Json.array()
    var slots = max_slots(schema)
    var width = len(schema["action_fields"])
    var kinds = schema["action_types"]
    for row in range(len(frame.action_type)):
        var action = Json.obj()
        action.set("type", kinds[frame.action_type[row]]["name"])
        action.set("id", Json(frame.action_id[row]))
        var slot_values = Json.array()
        var field_values = Json.array()
        for column in range(slots):
            slot_values.push(Json(frame.action_slots[row * slots + column]))
        for column in range(width):
            field_values.push(
                Json(Float64(frame.action_fields[row * width + column]))
            )
        action.set("slots", slot_values)
        action.set("fields", field_values)
        actions.push(action)
    result.set("actions", actions)
    return result^


def frame_from_json(schema: Json, value: Json) raises -> Frame:
    var frame = Frame()
    frame.to_play = value["to_play"].i()
    var types = schema["entity_types"]
    var entities = value["entities"]
    for key in entities.keys():
        var found = False
        for i in range(len(types)):
            found |= types[i]["name"].s() == key
        if not found:
            raise Error(String("Unknown frame entity ", key))
    for i in range(len(types)):
        var spec = types[i]
        var entry = entities[spec["name"].s()]
        var ids = entry["ids"]
        var rows = entry["fields"]
        var width = len(spec["fields"])
        if len(ids) != len(rows) or len(ids) > spec["capacity"].i():
            raise Error("Invalid JSON frame entity count")
        var entity = Entities()
        for row in range(len(ids)):
            entity.ids.append(ids[row].i())
            var fields = rows[row]
            if len(fields) != width:
                raise Error("Invalid JSON frame entity field count")
            for column in range(width):
                entity.fields.append(Float32(fields[column].f()))
        frame.entities.append(entity^)
    var actions = value["actions"]
    var kinds = schema["action_types"]
    var slots = max_slots(schema)
    var width = len(schema["action_fields"])
    if len(actions) > schema["max_actions"].i():
        raise Error("Invalid JSON frame action count")
    for row in range(len(actions)):
        var action = actions[row]
        var kind = action["type"].i(-1)
        if action["type"].kind() == "string":
            for i in range(len(kinds)):
                if kinds[i]["name"].s() == action["type"].s():
                    kind = i
        if kind < 0 or kind >= len(kinds):
            raise Error("Invalid JSON frame action type")
        frame.action_type.append(kind)
        frame.action_id.append(action["id"].i())
        var fields = action["fields"]
        if len(action["slots"]) > slots or (
            action.has("fields") and len(fields) != width
        ):
            raise Error("Invalid JSON frame action slot or field count")
        for column in range(slots):
            frame.action_slots.append(action["slots"][column].i(-1))
        for column in range(width):
            frame.action_fields.append(Float32(fields[column].f()))
    return frame^


def entity_count(schema: Json, frame: Frame, name: String) -> Int:
    var types = schema["entity_types"]
    for i in range(len(types)):
        if types[i]["name"].s() == name:
            return len(frame.entities[i].ids)
    return 0


def validate_frame(schema: Json, frame: Frame, done: Bool, players: Int) raises:
    if (
        frame.to_play < 0
        or frame.to_play >= players
        or (done and frame.to_play != 0)
    ):
        raise Error(String("Invalid to_play ", frame.to_play))
    var types = schema["entity_types"]
    var names = schema["name_lists"]
    if len(frame.entities) != len(types):
        raise Error("Invalid number of frame entity types")
    for i in range(len(types)):
        var spec = types[i]
        var fields = spec["fields"]
        ref entity = frame.entities[i]
        var count = len(entity.ids)
        if (
            count > spec["capacity"].i()
            or len(entity.fields) != count * len(fields)
            or (done and count != 0)
        ):
            raise Error(String("Invalid count for entity ", spec["name"].s()))
        var id_count = len(names[spec["names"].s()]) if spec.has("names") else 1
        for row in range(count):
            if entity.ids[row] < 0 or entity.ids[row] >= id_count:
                raise Error(String("Invalid ID for entity ", spec["name"].s()))
            for column in range(len(fields)):
                var value = entity.fields[row * len(fields) + column]
                var field = fields[column]
                var kind = field["kind"].s()
                var valid = isfinite(value)
                if valid and kind == "bool":
                    valid = value == 0 or value == 1
                elif valid and kind == "cat":
                    var categories = len(
                        names[field["names"].s()]
                    ) if field.has("names") else field["size"].i()
                    valid = (
                        value >= 0
                        and value < Float32(categories)
                        and value == Float32(Int(value))
                    )
                elif valid and kind == "ref":
                    valid = (
                        value >= -1
                        and value
                        < Float32(
                            entity_count(schema, frame, field["target"].s())
                        )
                        and value == Float32(Int(value))
                    )
                if not valid:
                    raise Error(
                        String(
                            "Invalid ", spec["name"].s(), ".", field["name"].s()
                        )
                    )
    var count = len(frame.action_type)
    var kinds = schema["action_types"]
    var slots = max_slots(schema)
    var fields = len(schema["action_fields"])
    if (
        (done and count != 0)
        or (not done and count == 0)
        or count > schema["max_actions"].i()
        or len(frame.action_id) != count
        or len(frame.action_slots) != count * slots
        or len(frame.action_fields) != count * fields
    ):
        raise Error("Invalid frame action count or shape")
    for row in range(count):
        var kind = frame.action_type[row]
        if kind < 0 or kind >= len(kinds):
            raise Error("Invalid frame action type")
        var spec = kinds[kind]
        var id_count = len(names[spec["names"].s()]) if spec.has("names") else 1
        if frame.action_id[row] < 0 or frame.action_id[row] >= id_count:
            raise Error("Invalid frame action ID")
        var slot_specs = spec["slots"]
        for column in range(slots):
            var value = frame.action_slots[row * slots + column]
            var slot = slot_specs[column]
            if value == -1 and (
                column >= len(slot_specs) or slot["optional"].b()
            ):
                continue
            if (
                column >= len(slot_specs)
                or value < 0
                or value >= entity_count(schema, frame, slot["target"].s())
            ):
                raise Error("Invalid frame action slot")
    for value in frame.action_fields:
        if not isfinite(value):
            raise Error("Non-finite action field")


def encode_frames(schema: Json, frames: List[Frame]) -> List[UInt8]:
    var data = List[UInt8]()
    put_word(data, UInt32(len(frames)))
    for frame in frames:
        encode_frame(schema, frame, data)
    return data^


def decode_frames(
    schema: Json, data: List[UInt8], expected: Int = -1
) raises -> List[Frame]:
    var offset = 0
    var count = Int(word(data, offset))
    if count > (len(data) - offset) // 20 or (
        expected >= 0 and count != expected
    ):
        raise Error("Invalid frame batch count")
    var frames = List[Frame]()
    for _ in range(count):
        frames.append(decode_frame(schema, data, offset))
    if offset != len(data):
        raise Error("Trailing bytes in frame batch")
    return frames^
