"""Assistance and PPO recipe manifests (#13, #14).

`assistance_manifest` separates what a player was given beyond the raw public observation:
observation drops, derived hints, the native public history, privileged critic fields, reward
shaping, teacher data, inference-time search and logit adjustments, and simulator settings such as
proof-based termination. `assistance_mismatches` flags train/eval differences. `recipe_manifest`
lists every PPO reward and exploration knob with its control value and whether it changed.
"""
from alphaarena.data import Json
from .history import history_on, HISTORY_GROUP

comptime LOOKAHEAD_GROUP = "lookahead"


def _lookahead_on(cfg: Json) -> Bool:
    # Same rule as alphaarena.hints.lookahead_on, without importing the hints package.
    return cfg.path("hints.lookahead.enabled").b() and not cfg.path(
        "hints.disable_groups"
    ).contains(LOOKAHEAD_GROUP)


comptime RECIPE_KNOBS = (
    "train.gamma train.duration_field train.gae_lambda train.segment_steps train.total_updates"
    " train.steps_per_update train.max_game_steps train.truncation"
    " train.entropy_coef train.entropy_coef_final train.entropy_decay_start"
    " train.entropy_decay_end train.entropy_schedule reward.win reward.loss"
    " reward.win_only reward.shaping history.enabled history.length"
    " history.repeat_field model.privileged_critic hints.disable_groups"
    " settings.train"
)


def _groups(schema: Json) -> List[String]:
    """Hint groups that the simulator declares on its own fields."""
    var groups = List[String]()
    var types = schema["entity_types"]
    for i in range(len(types) + 1):
        var fields = (
            types[i]["fields"] if i < len(types) else schema["action_fields"]
        )
        for j in range(len(fields)):
            var g = fields[j]["hint_group"].s()
            if g and g not in groups:
                groups.append(g)
    return groups^


def _strings(items: List[String]) -> Json:
    var out = Json.array()
    for item in items:
        out.push(Json(item))
    return out^


def assistance_manifest(cfg: Json, schema: Json) -> Json:
    """`schema` is the raw simulator schema. Every group has `enabled` and its details.
    """
    var out = Json.obj()
    var disabled = cfg.path("hints.disable_groups")

    var observation = Json.obj()
    var dropped = List[String]()
    var overrides = cfg.path("model.fields")
    for key in overrides.keys():
        if overrides[key]["drop"].b():
            dropped.append(key)
    observation.set("enabled", Json(True))
    observation.set("dropped_fields", _strings(dropped))
    out.set("observation", observation)

    var hints = Json.obj()
    var active = List[String]()
    for g in _groups(schema):
        if not disabled.contains(g):
            active.append(g)
    var lookahead = _lookahead_on(cfg)
    if lookahead:
        active.append(LOOKAHEAD_GROUP)
    hints.set("enabled", Json(len(active) > 0))
    hints.set("groups", _strings(active))
    var off = List[String]()
    for i in range(len(disabled)):
        if disabled[i].s() != HISTORY_GROUP:
            off.append(disabled[i].s())
    hints.set("disabled", _strings(off))
    hints.set("lookahead", Json(lookahead))
    out.set("hints", hints)

    var history = Json.obj()
    history.set("enabled", Json(history_on(cfg)))
    history.set("group", Json(HISTORY_GROUP))
    history.set("length", cfg.path("history.length"))
    history.set("repeat_field", cfg.path("history.repeat_field"))
    out.set("history", history)

    var critic = Json.obj()
    var private = List[String]()
    var types = schema["entity_types"]
    for i in range(len(types)):
        var fields = types[i]["fields"]
        for j in range(len(fields)):
            if fields[j]["privileged"].b():
                private.append(
                    String(types[i]["name"].s(), ".", fields[j]["name"].s())
                )
    var keep = cfg.path("model.privileged_critic").b(True)
    critic.set("enabled", Json(keep and len(private) > 0))
    critic.set("privileged_fields", _strings(private))
    critic.set("policy_sees_private", Json(False))
    out.set("critic", critic)

    var shaping = Json.obj()
    var terms = cfg.path("reward.shaping")
    shaping.set("enabled", Json(len(terms) > 0))
    shaping.set("terms", terms)
    shaping.set("win_only", cfg.path("reward.win_only"))
    out.set("shaping", shaping)

    var teacher = Json.obj()
    var tcfg = cfg["teacher"]
    teacher.set(
        "enabled",
        Json(
            tcfg.kind() == "object"
            and (
                cfg.path("distill.weight").f() > 0
                or cfg.path("distill.weight_final").f() > 0
                or cfg.path("distill.pretrain_epochs").i() > 0
            )
        ),
    )
    teacher.set("config", tcfg)
    teacher.set("distill", cfg["distill"])
    out.set("teacher", teacher)

    var search = Json.obj()
    # The plan table contains limits even during direct policy training.
    # Only an actual planner player enables search, in eval/commands.mojo.
    search.set("enabled", Json(False))
    search.set("config", cfg["plan"])
    out.set("search", search)

    var inference = Json.obj()
    var penalty = cfg.path("eval.repeat_penalty").f()
    inference.set("enabled", Json(penalty != 0))
    inference.set("repeat_penalty", Json(penalty))
    inference.set("greedy", cfg.path("eval.greedy"))
    inference.set("use_ema", cfg.path("eval.use_ema"))
    out.set("inference", inference)

    # Proof-based termination and similar rules are simulator settings, reported apart from
    # repeat penalties, which only change how the policy picks among its logits.
    var environment = Json.obj()
    environment.set("enabled", Json(True))
    environment.set("train", cfg.path("settings.train"))
    environment.set("eval", cfg.path("settings.eval"))
    out.set("environment", environment)
    return out^


def assistance_mismatches(
    train_cfg: Json, eval_cfg: Json, schema: Json
) -> Json:
    """Human-readable train/eval differences in assistance, empty when they agree.
    """
    var out = Json.array()
    var train = assistance_manifest(train_cfg, schema)
    var eval = assistance_manifest(eval_cfg, schema)
    for group in ["observation", "hints", "history", "critic"]:
        if train[group].dump() != eval[group].dump():
            out.push(
                Json(
                    String(
                        group,
                        " inputs differ: train ",
                        train[group].dump(),
                        ", eval ",
                        eval[group].dump(),
                    )
                )
            )
    var ts = train_cfg.path("settings.train")
    var es = eval_cfg.path("settings.eval")
    var keys = ts.keys()
    for key in es.keys():
        if key not in keys:
            keys.append(key)
    for key in keys:
        if ts.has(key) and es.has(key) and ts[key].dump() == es[key].dump():
            continue
        if ts.has(key) and es.has(key) and ts[key].kind() == "array":
            # Evaluating a subset of the sampled training values is not a mismatch.
            var subset = True
            var values = es[key]
            if values.kind() != "array":
                var one = Json.array()
                one.push(values)
                values = one^
            for i in range(len(values)):
                var found = False
                for j in range(len(ts[key])):
                    found = found or ts[key][j].dump() == values[i].dump()
                subset = subset and found
            if subset:
                continue
        out.push(
            Json(
                String(
                    "settings.",
                    key,
                    " differs: train ",
                    ts[key].dump() if ts.has(key) else String("default"),
                    ", eval ",
                    es[key].dump() if es.has(key) else String("default"),
                )
            )
        )
    var penalty = eval_cfg.path("eval.repeat_penalty").f()
    if penalty != train_cfg.path("eval.repeat_penalty").f() and penalty != 0:
        out.push(
            Json(
                String(
                    "inference-only: eval.repeat_penalty=",
                    penalty,
                    " was not part of training",
                )
            )
        )
    return out^


def recipe_manifest(cfg: Json, control: Json) -> Json:
    """Each PPO reward/exploration knob: value, control value, changed. Plus the changed and
    unchanged key lists, so a report can show the controls that were held fixed.
    """
    var out = Json.obj()
    var knobs = Json.obj()
    var changed = List[String]()
    var unchanged = List[String]()
    for name in RECIPE_KNOBS.split(" "):
        var key = String(name)
        var value = cfg.path(key)
        var base = control.path(key)
        var entry = Json.obj()
        entry.set("value", value)
        entry.set("control", base)
        var differs = value.dump() != base.dump()
        entry.set("changed", Json(differs))
        knobs.set(key, entry)
        if differs:
            changed.append(key)
        else:
            unchanged.append(key)
    out.set("knobs", knobs)
    out.set("changed", _strings(changed))
    out.set("unchanged", _strings(unchanged))
    return out^
