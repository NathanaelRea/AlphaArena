from alphaarena.data import Frame, Json


def entity_label(
    schema: Json, frame: Frame, entity_type: Int, index: Int
) -> String:
    var spec = schema["entity_types"][entity_type]
    var label = String(spec["name"].s(), "[", index, "]")
    if index < 0 or index >= len(frame.entities[entity_type].ids):
        return String(label, "?")
    var names = schema["name_lists"][spec["names"].s()]
    var id = frame.entities[entity_type].ids[index]
    if id >= 0 and id < len(names):
        label += String(" ", names[id].s())
    return label


def field_value(
    schema: Json, frame: Frame, field: Json, value: Float32
) -> Json:
    var kind = field["kind"].s()
    if kind == "bool":
        return Json(value != 0.0)
    if kind == "cat":
        var names = schema["name_lists"][field["names"].s()]
        var index = Int(value)
        if index >= 0 and index < len(names):
            return names[index]
        return Json(index)
    if kind == "ref":
        var index = Int(value)
        if index < 0:
            return Json()
        var entities = schema["entity_types"]
        for i in range(len(entities)):
            if entities[i]["name"].s() == field["target"].s():
                return Json(entity_label(schema, frame, i, index))
    return Json(Float64(value))


def named_action(schema: Json, frame: Frame, action: Int) -> Json:
    var out = Json.obj()
    var spec = schema["action_types"][frame.action_type[action]]
    var kind = spec["name"].s()
    var text = String(kind)
    var names = schema["name_lists"][spec["names"].s()]
    var id = frame.action_id[action]
    if len(names):
        var name = names[id].s(String(id))
        out.set("name", Json(name))
        text += String(" ", name)
    var slots = spec["slots"]
    var entities = schema["entity_types"]
    var slot_width = len(frame.action_slots) // len(frame.action_id)
    var slot_values = Json.obj()
    for i in range(len(slots)):
        var target = slots[i]["target"].s()
        var index = frame.action_slots[action * slot_width + i]
        var slot = slots[i]["name"].s()
        var value = Json()
        if index >= 0:
            for j in range(len(entities)):
                if entities[j]["name"].s() == target:
                    value = Json(entity_label(schema, frame, j, index))
                    break
        slot_values.set(slot, value)
        text += String(" ", slot, "=", value.s("-"))
    var fields = schema["action_fields"]
    var field_width = len(frame.action_fields) // len(frame.action_id)
    var field_values = Json.obj()
    for i in range(min(field_width, len(fields))):
        var field = fields[i]
        var number = frame.action_fields[action * field_width + i]
        var value = field_value(schema, frame, field, number)
        field_values.set(field["name"].s(), value)
        if number != 0.0 and value.kind() != "null":
            text += String(" ", field["name"].s(), "=", value.s(value.dump()))
    out.set("index", Json(action))
    out.set("type", Json(kind))
    out.set("slots", slot_values)
    out.set("fields", field_values)
    out.set("text", Json(text))
    return out^


def named_frame(schema: Json, frame: Frame) -> Json:
    var entities = Json.obj()
    var privileged = Json.array()
    var specs = schema["entity_types"]
    for i in range(len(specs)):
        ref data = frame.entities[i]
        if not len(data.ids):
            continue
        var spec = specs[i]
        var name = spec["name"].s()
        var fields = spec["fields"]
        var rows = Json.array()
        for j in range(len(data.ids)):
            var values = Json.obj()
            for k in range(len(fields)):
                var field = fields[k]
                values.set(
                    field["name"].s(),
                    field_value(
                        schema, frame, field, data.fields[j * len(fields) + k]
                    ),
                )
                if j == 0 and field["privileged"].b():
                    privileged.push(Json(String(name, ".", field["name"].s())))
            var row = Json.obj()
            row.set("label", Json(entity_label(schema, frame, i, j)))
            row.set("fields", values)
            rows.push(row)
        entities.set(name, rows)
    var actions = Json.array()
    for i in range(len(frame.action_id)):
        actions.push(named_action(schema, frame, i))
    var out = Json.obj()
    out.set("entities", entities)
    out.set("privileged", privileged)
    out.set("actions", actions)
    out.set("to_play", Json(frame.to_play))
    return out^
