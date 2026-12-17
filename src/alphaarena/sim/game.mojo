from alphaarena.data import Frame, Entities


@fieldwise_init
struct Action(Copyable, Movable):
    var kind: Int
    var id: Int
    var first: Int
    var second: Int
    var value: Int
    var target: Int


def append_entity(mut entity: Entities, id: Int, values: List[Int]):
    entity.ids.append(id)
    for value in values:
        entity.fields.append(Float32(value))


def append_actions(mut frame: Frame, actions: List[Action]):
    for action in actions:
        frame.action_type.append(action.kind)
        frame.action_id.append(action.id)
        frame.action_slots.append(action.first)
        frame.action_slots.append(action.second)
        frame.action_fields.append(Float32(action.value))
