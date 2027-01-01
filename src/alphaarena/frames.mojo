# Adapted from AlphaDefect (https://github.com/hmty-CHEN/AlphaDefect-Public, MIT, (c) 2026 Qiyue Chen), python/sts2env/protocol.py at 51b6ccb.
from std.memory import bitcast
from std.math import isfinite
from std.sys import simd_width_of
from alphaarena.data import Frame, Entities, Json

comptime MAGIC = UInt32(0x31464141)


@always_inline
def _copy_f32[
    o: Origin[mut=True]
](dst: Pointer[Float32, o], src: Pointer[Float32, _], n: Int):
    comptime W = simd_width_of[DType.float32]()
    var i = 0
    while i + W <= n:
        dst.unsafe_store(i, src.unsafe_load[width=W](i))
        i += W
    while i < n:
        dst[unsafe_offset=i] = src[unsafe_offset=i]
        i += 1


struct FrameLayout(Copyable, Movable):
    """Pre-parsed schema dimensions for fast binary frame decoding."""

    var type_count: Int
    var max_actions: Int
    var slots: Int
    var action_fields: Int
    var capacities: List[Int]
    var field_widths: List[Int]

    def __init__(out self, schema: Json):
        var types = schema["entity_types"]
        self.type_count = len(types)
        self.max_actions = schema["max_actions"].i()
        self.slots = max_slots(schema)
        self.action_fields = len(schema["action_fields"])
        self.capacities = List[Int](capacity=self.type_count)
        self.field_widths = List[Int](capacity=self.type_count)
        for i in range(self.type_count):
            self.capacities.append(types[i]["capacity"].i())
            self.field_widths.append(len(types[i]["fields"]))


def put_word(mut data: List[UInt8], value: UInt32):
    var old = len(data)
    data.resize(unsafe_uninit_length=old + 4)
    data.unsafe_ptr().unsafe_offset(old).unsafe_bitcast[UInt32]().unsafe_store(
        value
    )


def word(data: List[UInt8], mut offset: Int) raises -> UInt32:
    if offset < 0 or offset > len(data) - 4:
        raise Error("Truncated protocol word")
    var result = (
        data.unsafe_ptr()
        .unsafe_offset(offset)
        .unsafe_bitcast[UInt32]()
        .unsafe_load()
    )
    offset += 4
    return result


def put_long(mut data: List[UInt8], value: UInt64):
    var old = len(data)
    data.resize(unsafe_uninit_length=old + 8)
    data.unsafe_ptr().unsafe_offset(old).unsafe_bitcast[UInt64]().unsafe_store(
        value
    )


def long_word(data: List[UInt8], mut offset: Int) raises -> UInt64:
    if offset < 0 or offset > len(data) - 8:
        raise Error("Truncated protocol word")
    var result = (
        data.unsafe_ptr()
        .unsafe_offset(offset)
        .unsafe_bitcast[UInt64]()
        .unsafe_load()
    )
    offset += 8
    return result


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


def frame_encoded_bytes(frame: Frame) -> Int:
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
    return words * 4


def encode_frame(schema: Json, frame: Frame, mut data: List[UInt8]):
    var total_bytes = frame_encoded_bytes(frame)
    var old = len(data)
    data.resize(unsafe_uninit_length=old + total_bytes)
    var dst = data.unsafe_ptr().unsafe_offset(old).unsafe_bitcast[UInt32]()
    dst[unsafe_offset=0] = MAGIC
    dst[unsafe_offset=1] = UInt32(total_bytes)
    dst[unsafe_offset=2] = UInt32(len(frame.entities))
    dst[unsafe_offset=3] = UInt32(len(frame.action_type))
    dst[unsafe_offset=4] = UInt32(frame.to_play)
    var w = 5
    for entity in frame.entities:
        dst[unsafe_offset=w] = UInt32(len(entity.ids))
        w += 1
    for entity in frame.entities:
        var n_ids = len(entity.ids)
        var ids_ptr = entity.ids.unsafe_ptr()
        for j in range(n_ids):
            dst[unsafe_offset=w + j] = UInt32(ids_ptr[unsafe_offset=j])
        w += n_ids
        var n_fields = len(entity.fields)
        if n_fields > 0:
            _copy_f32(
                dst.unsafe_offset(w).unsafe_bitcast[Float32](),
                entity.fields.unsafe_ptr(),
                n_fields,
            )
            w += n_fields
    var n_at = len(frame.action_type)
    var at_ptr = frame.action_type.unsafe_ptr()
    for j in range(n_at):
        dst[unsafe_offset=w + j] = UInt32(at_ptr[unsafe_offset=j])
    w += n_at
    var n_ai = len(frame.action_id)
    var ai_ptr = frame.action_id.unsafe_ptr()
    for j in range(n_ai):
        dst[unsafe_offset=w + j] = UInt32(ai_ptr[unsafe_offset=j])
    w += n_ai
    var n_as = len(frame.action_slots)
    var as_ptr = frame.action_slots.unsafe_ptr()
    for j in range(n_as):
        dst[unsafe_offset=w + j] = UInt32(as_ptr[unsafe_offset=j])
    w += n_as
    var n_af = len(frame.action_fields)
    if n_af > 0:
        _copy_f32(
            dst.unsafe_offset(w).unsafe_bitcast[Float32](),
            frame.action_fields.unsafe_ptr(),
            n_af,
        )


def max_slots(schema: Json) -> Int:
    var result = 0
    var types = schema["action_types"]
    for i in range(len(types)):
        result = max(result, len(types[i]["slots"]))
    return result


def decode_frame_layout(
    layout: FrameLayout, data: List[UInt8], mut offset: Int
) raises -> Frame:
    var start = offset
    if start < 0 or start > len(data) - 20:
        raise Error("Truncated protocol word")
    var src = data.unsafe_ptr().unsafe_offset(start).unsafe_bitcast[UInt32]()
    if src[unsafe_offset=0] != MAGIC:
        raise Error("Invalid frame magic")
    var length = Int(src[unsafe_offset=1])
    var type_count = Int(src[unsafe_offset=2])
    var action_count = Int(src[unsafe_offset=3])
    var frame = Frame()
    frame.to_play = Int(src[unsafe_offset=4])
    if (
        length < 20 + 4 * type_count
        or length % 4 != 0
        or length > len(data) - start
        or type_count != layout.type_count
    ):
        raise Error("Invalid frame length or entity count")
    if action_count > layout.max_actions:
        raise Error("Frame exceeds action capacity")
    var counts = List[Int](unsafe_uninit_length=type_count)
    var slots = layout.slots
    var fields = layout.action_fields
    var words = 5 + type_count + action_count * (2 + slots + fields)
    var w = 5
    for i in range(type_count):
        var count = Int(src[unsafe_offset=w + i])
        if count > layout.capacities[i]:
            raise Error("Frame exceeds entity capacity")
        counts[i] = count
        words += count * (1 + layout.field_widths[i])
    w += type_count
    if words != length // 4:
        raise Error("Frame length does not match its counts")
    frame.entities = List[Entities](capacity=type_count)
    for i in range(type_count):
        var count = counts[i]
        var entity = Entities()
        if count > 0:
            entity.ids = List[Int](unsafe_uninit_length=count)
            var ids_ptr = entity.ids.unsafe_ptr()
            for j in range(count):
                ids_ptr[unsafe_offset=j] = Int(Int32(src[unsafe_offset=w + j]))
            w += count
            var n_fields = count * layout.field_widths[i]
            if n_fields > 0:
                entity.fields = List[Float32](unsafe_uninit_length=n_fields)
                _copy_f32(
                    entity.fields.unsafe_ptr(),
                    src.unsafe_offset(w).unsafe_bitcast[Float32](),
                    n_fields,
                )
                w += n_fields
        frame.entities.append(entity^)
    if action_count > 0:
        frame.action_type = List[Int](unsafe_uninit_length=action_count)
        var at_ptr = frame.action_type.unsafe_ptr()
        for j in range(action_count):
            at_ptr[unsafe_offset=j] = Int(Int32(src[unsafe_offset=w + j]))
        w += action_count
        frame.action_id = List[Int](unsafe_uninit_length=action_count)
        var ai_ptr = frame.action_id.unsafe_ptr()
        for j in range(action_count):
            ai_ptr[unsafe_offset=j] = Int(Int32(src[unsafe_offset=w + j]))
        w += action_count
        var n_slots = action_count * slots
        if n_slots > 0:
            frame.action_slots = List[Int](unsafe_uninit_length=n_slots)
            var as_ptr = frame.action_slots.unsafe_ptr()
            for j in range(n_slots):
                as_ptr[unsafe_offset=j] = Int(Int32(src[unsafe_offset=w + j]))
            w += n_slots
        var n_af = action_count * fields
        if n_af > 0:
            frame.action_fields = List[Float32](unsafe_uninit_length=n_af)
            _copy_f32(
                frame.action_fields.unsafe_ptr(),
                src.unsafe_offset(w).unsafe_bitcast[Float32](),
                n_af,
            )
            w += n_af
    offset = start + length
    return frame^


def decode_frame(
    schema: Json, data: List[UInt8], mut offset: Int
) raises -> Frame:
    return decode_frame_layout(FrameLayout(schema), data, offset)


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
    var total = 4
    for frame in frames:
        total += frame_encoded_bytes(frame)
    var data = List[UInt8](capacity=total)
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
    var layout = FrameLayout(schema)
    var frames = List[Frame](capacity=count)
    for _ in range(count):
        frames.append(decode_frame_layout(layout, data, offset))
    if offset != len(data):
        raise Error("Trailing bytes in frame batch")
    return frames^
