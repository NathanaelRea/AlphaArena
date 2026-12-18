"""Demonstration files (issue #6): one JSON header line, then one JSON record per labeled decision.

Frames are stored exactly as the student model sees them (simulator frame plus enabled hints), so the header
pins both the simulator schema hash and the model input hash. Records keep the full ragged legal-action list
and the acting seat. In the `public` channel every privileged entity field is zero. Records come from
training seeds only: a seed below `seeds.train_start` or inside the reserved test range is rejected.
"""
from std.math import isfinite
from alphaarena.data import Json, Frame, now, read_text, write_text, exists
from alphaarena.frames import frame_to_json, frame_from_json, validate_frame
from alphaarena.schema import schema_hash
from alphaarena.hints import model_schema
from alphaarena.eval.play import parent_dir
from alphaarena.data import mkdir

comptime FORMAT = "alphaarena-demonstrations"
comptime VERSION = 1


struct Demo(Copyable, Movable):
    var seed: Int
    var step: Int
    var seat: Int
    var players: Int
    var frame: Frame
    var action: Int
    var policy: List[Float64]
    var value: Float64
    var has_value: Bool
    var teacher: String
    var observation: String
    var student_state: Bool
    var weight: Float64
    var seconds: Float64
    var sim_steps: Int
    var selection: Json

    def __init__(out self):
        self.seed = 0
        self.step = 0
        self.seat = 0
        self.players = 1
        self.frame = Frame()
        self.action = -1
        self.policy = []
        self.value = 0
        self.has_value = False
        self.teacher = ""
        self.observation = "public"
        self.student_state = False
        self.weight = 1
        self.seconds = 0
        self.sim_steps = 0
        self.selection = Json()

    def labeled(self) -> Bool:
        return self.action >= 0


struct Dataset(Movable):
    var header: Json
    var demos: List[Demo]

    def __init__(out self, var header: Json):
        self.header = header^
        self.demos = []

    def labeled(self) -> Int:
        var count = 0
        for demo in self.demos:
            count += Int(demo.labeled())
        return count


def action_key(schema: Json, frame: Frame, index: Int) -> String:
    """A stable identity for one legal action: type name, id and target slots.
    """
    var slots = len(frame.action_slots) // max(1, len(frame.action_id))
    var key = String(
        schema["action_types"][frame.action_type[index]]["name"].s(),
        ":",
        frame.action_id[index],
    )
    for j in range(slots):
        key += String(":", frame.action_slots[index * slots + j])
    return key^


def public_frame(schema: Json, frame: Frame) -> Frame:
    """Zero every privileged entity field so the frame can enter a public channel.
    """
    var out = frame.copy()
    var types = schema["entity_types"]
    for i in range(len(types)):
        var fields = types[i]["fields"]
        var width = len(fields)
        for column in range(width):
            if fields[column]["privileged"].b():
                for row in range(len(out.entities[i].ids)):
                    out.entities[i].fields[row * width + column] = 0
    return out^


def _check_public(schema: Json, frame: Frame) raises:
    var types = schema["entity_types"]
    for i in range(len(types)):
        var fields = types[i]["fields"]
        var width = len(fields)
        for column in range(width):
            if not fields[column]["privileged"].b():
                continue
            for row in range(len(frame.entities[i].ids)):
                if frame.entities[i].fields[row * width + column] != 0:
                    raise Error(
                        String(
                            "privileged field ",
                            types[i]["name"].s(),
                            ".",
                            fields[column]["name"].s(),
                            " in a public demonstration channel",
                        )
                    )


def new_header(
    cfg: Json, schema: Json, source: String, teacher: Json
) raises -> Json:
    var header = Json.obj()
    header.set("format", Json(FORMAT))
    header.set("version", Json(VERSION))
    header.set("game", schema["game"])
    header.set("schema_hash", Json(schema_hash(schema)))
    header.set("input_hash", Json(schema_hash(model_schema(schema, cfg))))
    header.set("channel", Json("public"))
    header.set("split", Json("train"))
    header.set("source", Json(source))
    header.set("teacher", teacher)
    header.set("train_start", cfg.path("seeds.train_start"))
    header.set("created", Json(now()))
    return header^


def demo_json(schema: Json, demo: Demo) -> Json:
    var out = Json.obj()
    out.set("seed", Json(demo.seed))
    out.set("step", Json(demo.step))
    out.set("seat", Json(demo.seat))
    out.set("players", Json(demo.players))
    out.set("frame", frame_to_json(schema, demo.frame))
    out.set("teacher", Json(demo.teacher))
    out.set("observation", Json(demo.observation))
    out.set("student_state", Json(demo.student_state))
    out.set("weight", Json(demo.weight))
    var target = Json.obj()
    target.set("action", Json(demo.action) if demo.labeled() else Json())
    target.set(
        "action_key",
        Json(
            action_key(schema, demo.frame, demo.action)
        ) if demo.labeled() else Json(),
    )
    if len(demo.policy):
        var policy = Json.array()
        for p in demo.policy:
            policy.push(Json(p))
        target.set("policy", policy)
    else:
        target.set("policy", Json())
    out.set("target", target)
    out.set("value", Json(demo.value) if demo.has_value else Json())
    var cost = Json.obj()
    cost.set("seconds", Json(demo.seconds))
    cost.set("sim_steps", Json(demo.sim_steps))
    out.set("cost", cost)
    out.set("selection", demo.selection)
    return out^


def write_dataset(path: String, inputs: Json, dataset: Dataset) raises:
    """Write a dataset. `inputs` is the student model schema the frames follow.
    """
    var text = dataset.header.dump() + "\n"
    for demo in dataset.demos:
        text += demo_json(inputs, demo).dump() + "\n"
    mkdir(parent_dir(path))
    write_text(path, text)


def check_training_seed(cfg: Json, seed: Int) raises:
    var seeds = cfg["seeds"]
    var first_test = seeds["test_start"].i()
    if seed < seeds["train_start"].i():
        raise Error(
            String(
                "demonstration seed ",
                seed,
                " overlaps evaluation seeds; collect only on training seeds",
            )
        )
    if seed >= first_test and seed - first_test < seeds["test_count"].i():
        raise Error(
            String("demonstration seed ", seed, " overlaps reserved test seeds")
        )


def parse_demo(
    cfg: Json, inputs: Json, value: Json, information: String
) raises -> Demo:
    var demo = Demo()
    demo.seed = value["seed"].i(-1)
    check_training_seed(cfg, demo.seed)
    demo.step = value["step"].i()
    demo.seat = value["seat"].i(-1)
    demo.players = value["players"].i(1)
    demo.frame = frame_from_json(inputs, value["frame"])
    validate_frame(inputs, demo.frame, False, demo.players)
    if demo.seat != demo.frame.to_play:
        raise Error("demonstration seat does not match the acting seat")
    _check_public(inputs, demo.frame)
    demo.teacher = value["teacher"].s()
    demo.observation = value["observation"].s("public")
    if demo.observation != "public" and demo.observation != "privileged":
        raise Error("unknown teacher observation " + demo.observation)
    if information == "public" and demo.observation != "public":
        raise Error(
            "privileged teacher label in a public-information demonstration set"
        )
    demo.student_state = value["student_state"].b()
    demo.weight = value["weight"].f(1)
    if not isfinite(demo.weight) or demo.weight <= 0:
        raise Error("demonstration weight must be positive")
    var n = len(demo.frame.action_id)
    var target = value["target"]
    if target["action"].kind() != "null":
        demo.action = target["action"].i(-1)
        if demo.action < 0 or demo.action >= n:
            raise Error("demonstration target is not a legal action")
        if target["action_key"].kind() != "null" and target[
            "action_key"
        ].s() != action_key(inputs, demo.frame, demo.action):
            raise Error("demonstration target does not match its action key")
    var policy = target["policy"]
    if policy.kind() != "null":
        if len(policy) != n:
            raise Error(
                "demonstration distribution does not cover the legal actions"
            )
        var total = Float64(0)
        for i in range(n):
            var p = policy[i].f(-1)
            if not isfinite(p) or p < 0:
                raise Error("demonstration distribution has an illegal value")
            total += p
            demo.policy.append(p)
        if abs(total - 1) > 1e-4:
            raise Error("demonstration distribution does not sum to one")
        if demo.action < 0:
            raise Error("a demonstration distribution needs a chosen action")
        if demo.policy[demo.action] <= 0:
            raise Error("demonstration action has zero teacher probability")
    if value["value"].kind() != "null":
        demo.value = value["value"].f()
        demo.has_value = isfinite(demo.value)
        if not demo.has_value:
            raise Error("non-finite demonstration value")
    demo.seconds = value.path("cost.seconds").f()
    demo.sim_steps = value.path("cost.sim_steps").i()
    demo.selection = value["selection"]
    return demo^


def read_dataset(path: String, cfg: Json, schema: Json) raises -> Dataset:
    """Read and validate a demonstration file against the student's config and simulator schema.
    """
    var lines = read_text(path).split("\n")
    if not len(lines) or not lines[0]:
        raise Error("empty demonstration file " + path)
    var header = Json.parse(String(lines[0]))
    if header["format"].s() != FORMAT or header["version"].i() != VERSION:
        raise Error("unsupported demonstration format in " + path)
    if header["game"].s() != schema["game"].s():
        raise Error("demonstrations are for a different game")
    if header["schema_hash"].s() != schema_hash(schema):
        raise Error("demonstrations use an incompatible simulator schema")
    var inputs = model_schema(schema, cfg)
    if header["input_hash"].s() != schema_hash(inputs):
        raise Error(
            "demonstrations use incompatible model inputs (hint settings"
            " differ)"
        )
    if header["channel"].s() != "public":
        raise Error("only public demonstration channels can train a student")
    if header["split"].s() != "train":
        raise Error("demonstrations must come from the training split")
    var dataset = Dataset(header^)
    var information = cfg.path("teacher.information").s("any")
    for i in range(1, len(lines)):
        if not lines[i].strip():
            continue
        try:
            dataset.demos.append(
                parse_demo(
                    cfg, inputs, Json.parse(String(lines[i])), information
                )
            )
        except error:
            raise Error(String(path, ":", i + 1, ": ", error))
    return dataset^


def read_datasets(paths: Json, cfg: Json, schema: Json) raises -> List[Demo]:
    var demos = List[Demo]()
    var base = cfg["_config_path"].s()
    for i in range(len(paths)):
        var path = paths[i].s()
        if not exists(path) and base and not path.startswith("/"):
            path = String(parent_dir(base), "/", path)
        var dataset = read_dataset(path, cfg, schema)
        for demo in dataset.demos:
            demos.append(demo.copy())
    return demos^
