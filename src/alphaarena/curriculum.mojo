"""Opponent mixtures and curriculum stages for multiplayer self-play (`[selfplay]`)."""
from alphaarena.data import Json


def kind_names() -> List[String]:
    """Opponent kinds, in the order of the bits of `Trajectory.opponents`."""
    return ["current", "snapshot", "reference", "random", "frozen"]


def stage_weight(stage: Json, base: Json, name: String) -> Float64:
    """A stage leaves out the weights it keeps from `[selfplay]`."""
    return stage[name].f() if stage.has(name) else base[name].f()


def uses_kind(sp: Json, name: String) -> Bool:
    """Whether the base mixture or any stage gives this kind a positive weight."""
    if sp[name].f() > 0:
        return True
    var stages = sp["curriculum"]
    for i in range(len(stages)):
        if stages[i][name].f() > 0:
            return True
    return False


def checkpoint_key(path: String) -> String:
    """A run directory and its latest checkpoint name the same player."""
    var text = String(path)
    while text.byte_length() > 1 and text.endswith("/"):
        var shorter = String(text[byte = 0 : text.byte_length() - 1])
        text = shorter^
    var tail = String("/checkpoints/latest.aa")
    if text.endswith(tail):
        var run = String(
            text[byte = 0 : text.byte_length() - tail.byte_length()]
        )
        text = run^
    return text^


def _weight(value: Json, key: String) raises:
    if (value.kind() != "float" and value.kind() != "int") or value.f() < 0:
        raise Error(key + " must be a nonnegative number")


def validate_selfplay(cfg: Json) raises:
    var sp = cfg["selfplay"]
    var names = kind_names()
    var total = Float64(0)
    for name in names:
        _weight(sp[name], "selfplay." + name)
        total += sp[name].f()
    if total <= 0:
        raise Error("selfplay weights must have a positive sum")
    _weight(sp["snapshot_power"], "selfplay.snapshot_power")
    _weight(cfg.path("league.mixture_power"), "league.mixture_power")
    var sampling = sp["snapshot_sampling"].s()
    if sampling != "uniform" and sampling != "recent" and sampling != "hard":
        raise Error(
            "selfplay.snapshot_sampling must be uniform, recent or hard"
        )
    var paths = sp["frozen_paths"]
    for i in range(len(paths)):
        if paths[i].kind() != "string" or not paths[i].s():
            raise Error("selfplay.frozen_paths must contain checkpoint paths")
    var stages = sp["curriculum"]
    var previous = -1
    for i in range(len(stages)):
        var stage = stages[i]
        if stage.kind() != "object":
            raise Error("selfplay.curriculum must be a list of tables")
        for key in stage.keys():
            var label = "selfplay.curriculum." + key
            if key == "from" or key == "ramp":
                if stage[key].kind() != "int" or stage[key].i() < 0:
                    raise Error(label + " must be a nonnegative integer")
            elif key == "settings":
                if stage[key].kind() != "object":
                    raise Error(label + " must be a table")
            elif key in names:
                _weight(stage[key], label)
            else:
                raise Error("unknown config key " + label)
        if not stage.has("from") or stage["from"].i() <= previous:
            raise Error(
                "selfplay.curriculum stages need increasing from versions"
            )
        previous = stage["from"].i()
        total = 0
        for name in names:
            total += stage_weight(stage, sp, name)
        if total <= 0:
            raise Error(
                "selfplay.curriculum stage weights must have a positive sum"
            )
    if uses_kind(sp, "frozen") and not len(paths):
        raise Error("selfplay.frozen needs selfplay.frozen_paths")
    # The evaluation panel stays held out: a frozen training opponent cannot also score the run.
    var panel = cfg.path("eval.opponents")
    for i in range(len(panel)):
        for j in range(len(paths)):
            if checkpoint_key(panel[i].s()) == checkpoint_key(paths[j].s()):
                raise Error(
                    "eval.opponents must not contain the selfplay.frozen_paths"
                    " checkpoint " + paths[j].s()
                )


def mix_at(sp: Json, version: Int) -> Json:
    """The stage in force at `version`: its index (-1 before the first), weights and settings."""
    var stages = sp["curriculum"]
    var index = -1
    for i in range(len(stages)):
        if stages[i]["from"].i() <= version:
            index = i
    var mix = Json.obj()
    for name in kind_names():
        var weight = sp[name].f()
        if index >= 0:
            var stage = stages[index]
            weight = stage_weight(stage, sp, name)
            var ramp = stage["ramp"].i()
            var done = version - stage["from"].i()
            if done < ramp:
                var before = sp[name].f()
                if index > 0:
                    before = stage_weight(stages[index - 1], sp, name)
                weight = before + (weight - before) * Float64(done) / Float64(
                    ramp
                )
        mix.set(name, Json(weight))
    var settings = Json.obj()
    if index >= 0 and stages[index].has("settings"):
        settings = stages[index]["settings"]
    var out = Json.obj()
    out.set("stage", Json(index))
    out.set("mix", mix)
    out.set("settings", settings)
    return out^
