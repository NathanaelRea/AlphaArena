"""Assistance groups (#14): native public history, hidden-state invariance, independent
ablations, manifests and train/eval mismatch flags, on the toy simulators."""
from alphaarena.data import Frame, Json
from alphaarena.config import defaults, override_config
from alphaarena.frames import frame_to_json
from alphaarena.sim import Sim
from alphaarena.model import Net
from alphaarena.hints import model_schema
from alphaarena.features import (
    HISTORY_ENTITY,
    REPEAT_FIELD,
    GameHistory,
    HistorySpec,
    HistoryTracker,
    assistance_manifest,
    assistance_mismatches,
)

comptime SMALL = [
    "model.d_model=16",
    "model.n_heads=2",
    "model.n_layers=1",
    "model.head_hidden=16",
]


def config(module: String, extra: List[String]) raises -> Json:
    var items: List[String] = ["simulator.module=" + module]
    for s in materialize[SMALL]():
        items.append(String(s))
    for s in extra:
        items.append(s.copy())
    return override_config(defaults(), items)


def perturb_private(schema: Json, frame: Frame) -> Frame:
    var out = frame.copy()
    var types = schema["entity_types"]
    for t in range(len(types)):
        var fields = types[t]["fields"]
        var width = len(fields)
        for row in range(len(out.entities[t].ids)):
            for col in range(width):
                if (
                    fields[col]["privileged"].b()
                    and fields[col]["kind"].s() == "float"
                ):
                    out.entities[t].fields[row * width + col] += 3
    return out^


def test_hidden_state_invariance() raises:
    var cfg = config("toy_mp", ["history.enabled=true"])
    var sim = Sim(cfg, 1)
    var spec = HistorySpec(cfg, sim.schema)
    var net = Net(model_schema(sim.schema, cfg), cfg, "cpu")
    var settings = Json.parse('{"players":3}')
    var checked = 0
    for seed in range(5):
        sim.reset(0, seed, settings)
        var history = GameHistory(spec.length, 3)
        for _ in range(12):
            var frame = sim.frame(0)
            if not len(frame.action_type):
                break
            var hidden = perturb_private(sim.schema, frame)
            if spec.public_key(frame) != spec.public_key(hidden):
                raise Error("public key depends on privileged fields")
            var a = frame.copy()
            var b = hidden.copy()
            history.augment(spec, a)
            history.augment(spec, b)
            var pa = net.predict(a)
            var pb = net.predict(b)
            for i in range(len(pa[0])):
                if pa[0][i] != pb[0][i]:
                    raise Error("policy logits depend on hidden state")
            if pa[1] != pb[1]:
                checked += 1  # the critic may use privileged fields
            history.record(spec, frame, 0)
            if sim.step(0, 0).done:
                break
    if checked == 0:
        raise Error("critic never saw the privileged fields")
    # A public change does change the key.
    sim.reset(0, 1, settings)
    var frame = sim.frame(0)
    var changed = frame.copy()
    changed.to_play = (frame.to_play + 1) % 3
    if spec.public_key(frame) == spec.public_key(changed):
        raise Error("public key ignores public values")


def test_bounded_history() raises:
    var cfg = config("toy", ["history.enabled=true", "history.length=3"])
    var sim = Sim(cfg, 1)
    var spec = HistorySpec(cfg, sim.schema)
    var inputs = model_schema(sim.schema, cfg)
    var types = inputs["entity_types"]
    if types[len(types) - 1]["name"].s() != HISTORY_ENTITY:
        raise Error("history entity must come last")
    var fields = inputs["action_fields"]
    if fields[len(fields) - 1]["name"].s() != REPEAT_FIELD:
        raise Error("repeat field must come last")
    sim.reset(0, 5, Json.obj())
    var history = GameHistory(spec.length, 1)
    var frame = sim.frame(0)
    for _ in range(5):
        history.record(spec, frame, 0)
    if history.entries(0) != 3:
        raise Error("history must be bounded by history.length")
    var input = frame.copy()
    history.augment(spec, input)
    ref entity = input.entities[len(input.entities) - 1]
    if len(entity.ids) != 3 or entity.fields[0] != 1 or entity.fields[4] != 2:
        raise Error("history must list newest first with ages 1, 2, 3")
    if entity.fields[2] != 1 or entity.fields[3] != 1:
        raise Error("same_key and revisit expected for a repeated observation")
    var width = len(input.action_fields) // len(input.action_type)
    if input.action_fields[width - 1] != 3:
        raise Error("aa_repeats must count the repeated action")
    if len(input.action_type) > 1 and input.action_fields[2 * width - 1] != 0:
        raise Error("aa_repeats must be zero for an untaken action")
    # Snapshot and restore are copies.
    var saved = history.copy()
    history.reset(1)
    if history.entries(0) != 0:
        raise Error("reset must clear the history")
    history = saved^
    if history.entries(0) != 3:
        raise Error("restore must bring the history back")


def test_tracker_boundaries_and_determinism() raises:
    var cfg = config("toy_mp", ["history.enabled=true"])
    var texts = List[String]()
    for _ in range(2):
        var sim = Sim(cfg, 2)
        var tracker = HistoryTracker(cfg, sim.schema)
        var inputs = model_schema(sim.schema, cfg)
        var text = String()
        for game in range(2):
            sim.reset(1, 40 + game, Json.parse('{"players":2}'))
            tracker.sync(1, sim.generation(1), 2)
            if tracker.games[1].entries(0) + tracker.games[1].entries(1) != 0:
                raise Error("history must reset at a game boundary")
            for _ in range(8):
                var frame = sim.frame(1)
                if not len(frame.action_type):
                    break
                var input = frame.copy()
                tracker.sync(1, sim.generation(1), 2)
                tracker.augment(1, input)
                text += frame_to_json(inputs, input).dump()
                var action = len(frame.action_type) - 1
                tracker.record(1, frame, action)
                if sim.step(1, action).done:
                    break
        texts.append(text^)
    if texts[0] != texts[1]:
        raise Error("history inputs must be deterministic for a seed")


def test_ablations() raises:
    var base = config("toy_mp", ["history.enabled=true"])
    var sim = Sim(base, 1)
    var reference = assistance_manifest(base, sim.schema)
    var arms: List[List[String]] = [
        ['hints.disable_groups=["public_history"]'],
        ["model.privileged_critic=false"],
        [
            "hints.lookahead.enabled=true",
            'hints.lookahead.action_types=["pass"]',
            'hints.lookahead.fields=["hold.count"]',
        ],
        ['reward.shaping=[{"field":"seat.points","weight":0.1}]'],
        ["eval.repeat_penalty=2"],
        ["model.fields.seat.stolen.drop=true"],
    ]
    var groups: List[String] = [
        "history",
        "critic",
        "hints",
        "shaping",
        "inference",
        "observation",
    ]
    for i in range(len(arms)):
        var items: List[String] = ["history.enabled=true"]
        for s in arms[i]:
            items.append(s.copy())
        var cfg = config("toy_mp", items)
        var manifest = assistance_manifest(cfg, sim.schema)
        for key in reference.keys():
            var same = manifest[key].dump() == reference[key].dump()
            if same == (key == groups[i]):
                raise Error(
                    String("ablation ", groups[i], " changed group ", key)
                )
        _ = Net(model_schema(sim.schema, cfg), cfg, "cpu")
    var off = config("toy_mp", ["model.privileged_critic=false"])
    var net = Net(model_schema(sim.schema, off), off, "cpu")
    for owner in net.entities:
        if owner.private_bias >= 0:
            raise Error("privileged_critic=false must drop critic fields")
    var dropped = config(
        "toy_mp",
        ["history.enabled=true", 'hints.disable_groups=["public_history"]'],
    )
    var types = model_schema(sim.schema, dropped)["entity_types"]
    for i in range(len(types)):
        if types[i]["name"].s() == HISTORY_ENTITY:
            raise Error("disabled history must not reach the model schema")


def test_mismatches() raises:
    var train = config(
        "toy_mp", ["history.enabled=true", "settings.train.players=[2,3]"]
    )
    var sim = Sim(train, 1)
    var same = config(
        "toy_mp", ["history.enabled=true", "settings.eval.players=3"]
    )
    if len(assistance_mismatches(train, same, sim.schema)) != 0:
        raise Error(
            "an evaluated subset must not be a mismatch: "
            + assistance_mismatches(train, same, sim.schema).dump()
        )
    var other = config(
        "toy_mp", ["settings.eval.players=4", "eval.repeat_penalty=1"]
    )
    var flags = assistance_mismatches(train, other, sim.schema)
    var text = flags.dump()
    if (
        "history inputs differ" not in text
        or "settings.players" not in text
        or "repeat_penalty" not in text
    ):
        raise Error("missing mismatch flags: " + text)


def main() raises:
    test_hidden_state_invariance()
    test_bounded_history()
    test_tracker_boundaries_and_determinism()
    test_ablations()
    test_mismatches()
    print("Assistance, history and ablation checks passed")
