"""TOML settings, typed defaults and command-line overrides."""
from alphaarena.data import Json, read_text
from alphaarena.teacher.settings import (
    teacher_defaults,
    distill_defaults,
    validate_teacher_config,
)
from alphaarena.curriculum import validate_selfplay


def defaults() raises -> Json:
    var base = Json.parse(
        """
{
 "eval": {
  "background": true,
  "background_device": "cpu",
  "background_nice": 19,
  "background_threads": 2,
  "best_keep": 3,
  "device": "cpu",
  "envs": 64,
  "every": 10,
  "games": 200,
  "greedy": true,
  "max_steps": 10000,
  "opponents": [
   "reference",
   "random"
  ],
  "repeat_penalty": 0.0,
  "use_ema": true
 },
 "history": {
  "enabled": false,
  "length": 8,
  "repeat_field": true
 },
 "hints": {
  "disable_groups": [],
  "lookahead": {
   "action_types": [],
   "enabled": false,
   "entities_removed": [],
   "fields": [],
   "forbid_private_state": false,
   "game_over": true,
   "max_actions": 0,
   "max_other_steps": 200,
   "max_steps": 1,
   "only_when": [],
   "others": "reference",
   "policy": "action_types",
   "scratch_envs": 0,
   "stop_after": []
  }
 },
 "league": {
  "anchor": "auto",
  "bootstrap": 200,
  "games": 30,
  "mixture_power": 1.0,
  "per_run": 0
 },
 "loop": {
  "confident_win": 0.7,
  "log": "hints/decisions.jsonl",
  "lookahead_margin": 0.1,
  "plateau_margin": 0.01,
  "plateau_stop": false,
  "plateau_window": 50,
  "report_games": 50,
  "report_rollouts": 4,
  "report_top": 20,
  "trial_updates": 50,
  "value_drop": 0.25
 },
 "model": {
  "attention": "auto",
  "bf16": false,
  "cat_dim": 16,
  "compile": false,
  "d_model": 128,
  "dropout": 0.0,
  "ff_mult": 2,
  "gpu_embeddings": false,
  "gpu_value": false,
  "fields": {},
  "head_hidden": 256,
  "n_heads": 4,
  "n_layers": 3,
  "name_dim": 0,
  "pool_value": false,
  "token_group": "",
  "privileged_critic": true
 },
 "plan": {
  "beam_width": 4,
  "c_puct": 1.5,
  "depth": 0,
  "diagnostic_true_deal": false,
  "holdout_worlds": 0,
  "leaf": "rollout",
  "proof_every": 8,
  "seconds": 0.0,
  "sim_steps": 0,
  "worlds": 8
 },
 "reward": {
  "loss": 0.0,
  "shaping": [],
  "win": 1.0,
  "win_only": false
 },
 "seeds": {
  "eval_count": 500,
  "eval_file": null,
  "eval_start": 0,
  "test_count": 0,
  "test_start": 90000,
  "train_start": 100000
 },
 "selfplay": {
  "current": 0.8,
  "curriculum": [],
  "frozen": 0.0,
  "frozen_paths": [],
  "pool_size": 8,
  "random": 0.0,
  "reference": 0.0,
  "snapshot": 0.2,
  "snapshot_every": 10,
  "snapshot_power": 1.0,
  "snapshot_sampling": "uniform"
 },
 "settings": {
  "eval": {},
  "train": {}
 },
 "simulator": {
  "command": null,
  "connect_timeout": 30.0,
  "frames": "binary",
  "kind": "mojo",
  "library": null,
  "module": null,
  "options": {},
  "socket": null
 },
 "sprt": {
  "alpha": 0.05,
  "batch": 200,
  "beta": 0.05,
  "delta": 0.03,
  "max_games": 2000
 },
 "sweep": {
  "eval_games": 300,
  "mode": "random",
  "space": {},
  "time_limit_minutes": 0.0,
  "trials": 8,
  "updates": 30
 },
 "train": {
  "actor_device": "auto",
  "actor_device_memory_mb": 512,
  "actor_threads": 0,
  "batch_games": false,
  "pair_actors": false,
  "reset_overlap": 0,
  "bridge": {
   "bind": "0.0.0.0",
   "enabled": false,
   "port": 47800,
   "wait_seconds": 600.0,
   "token_file": null
  },
  "checkpoint_every": 25,
  "clip": 0.2,
  "device": "auto",
  "device_memory_mb": 2048,
  "ema_decay": 0.99,
  "entropy_coef": 0.01,
  "entropy_coef_final": null,
  "entropy_decay_end": null,
  "entropy_decay_start": 1,
  "entropy_schedule": "linear",
  "envs_per_actor": 64,
  "epochs": 2,
  "gae_lambda": 0.95,
  "gamma": 0.997,
  "duration_field": "",
  "gpu_loss": false,
  "gpu_optimizer": false,
  "learner_threads": 0,
  "lr": 0.0003,
  "max_game_steps": 10000,
  "max_grad_norm": 1.0,
  "max_staleness": 2,
  "minibatch": 4096,
  "n_actors": 4,
  "overlap": false,
  "seed": 0,
  "segment_steps": 32,
  "steps_per_update": 16384,
  "target_kl": 0.0,
  "time_limit_minutes": 0.0,
  "total_updates": 0,
  "truncation": "discard",
  "total_env_steps": 0,
  "value_coef": 0.5,
  "value_norm": false
 }
}
"""
    )
    base.set("teacher", teacher_defaults())
    base.set("distill", distill_defaults())
    return base^


def _free(key: String) -> Bool:
    return (
        key == "settings.train"
        or key == "settings.eval"
        or key == "model.fields"
        or key == "simulator.options"
        or key == "sweep.space"
    )


def _merge(base: Json, edits: Json, section: String) raises -> Json:
    if edits.kind() != "object":
        raise Error(section + " must be a table")
    var result = base.copy()
    for key in edits.keys():
        var path = section + "." + key if section else key.copy()
        var default = base[key]
        var value = edits[key]
        if not section and key == "_config_path":
            result.set(key, value)
            continue
        if not base.has(key):
            raise Error("unknown config key " + path)
        if default.kind() == "object" and not _free(path):
            value = _merge(default, value, path)
        if value.kind() != default.kind() and default.kind() != "null":
            if default.kind() != "float" or value.kind() != "int":
                raise Error(path + " must be " + default.kind())
        result.set(key, value)
    return result^


def _set(mut node: Json, keys: List[String], pos: Int, value: Json) raises:
    var key = keys[pos].copy()
    if not key or (pos == 0 and key == "_config_path"):
        raise Error("invalid config key " + ".".join(keys))
    # Field names and sweep variables are literal dotted keys in TOML.
    if pos == 2 and len(keys) >= 4:
        if keys[0] == "model" and keys[1] == "fields":
            key += "." + keys[3]
            var field = node[key] if node.has(key) else Json.obj()
            if len(keys) == 4:
                node.set(key, value)
            else:
                _set(field, keys, 4, value)
                node.set(key, field)
            return
        if keys[0] == "sweep" and keys[1] == "space":
            for i in range(3, len(keys)):
                key += "." + keys[i]
            node.set(key, value)
            return
    var child = value.copy()
    if node.kind() == "array":
        var i = Int(key)
        if i < 0 or i >= len(node):
            raise Error("unknown config index " + key)
        if pos + 1 < len(keys):
            child = node[i]
            _set(child, keys, pos + 1, value)
        node.put(i, child)
    elif node.kind() == "object":
        if pos + 1 < len(keys):
            child = node[key]
            _set(child, keys, pos + 1, value)
        node.set(key, child)
    else:
        raise Error("unknown config key " + ".".join(keys))


def parse_value(text: String) -> Json:
    try:
        return Json.parse(text)
    except:
        return Json(text)


def _check_options(node: Json, names: String) raises:
    if node.kind() != "object":
        raise Error("expected a config table")
    for name in node.keys():
        if (" " + name + " ") not in (" " + names + " "):
            raise Error("unknown config key " + name)


def _number(v: Json, key: String) raises -> Float64:
    if v.kind() != "float" and v.kind() != "int":
        raise Error(key + " must be a finite number")
    return v.f()


def validate_config(cfg: Json) raises:
    for (
        name
    ) in "seeds.eval_file simulator.library simulator.socket simulator.module train.bridge.token_file".split(
        " "
    ):
        var value = cfg.path(String(name))
        if value.kind() != "null" and value.kind() != "string":
            raise Error(String(name) + " must be a string")
    for (
        name
    ) in "simulator.command eval.opponents hints.disable_groups hints.lookahead.fields hints.lookahead.action_types hints.lookahead.entities_removed hints.lookahead.stop_after hints.lookahead.only_when".split(
        " "
    ):
        var items = cfg.path(String(name))
        if items.kind() == "null":
            continue
        if items.kind() != "array":
            raise Error(String(name) + " must be an array")
        for i in range(len(items)):
            if items[i].kind() != "string":
                raise Error(String(name) + " must contain only strings")
    var kind = cfg.path("simulator.kind").s()
    if (
        kind != "mojo"
        and kind != "capi"
        and kind != "socket"
        and kind != "pipe"
    ):
        raise Error("unknown simulator.kind " + kind)
    var fmt = cfg.path("simulator.frames").s()
    if fmt != "binary" and fmt != "json":
        raise Error("simulator.frames must be binary or json")
    var shaping = cfg.path("reward.shaping")
    for i in range(len(shaping)):
        var term = shaping[i]
        _check_options(term, "field scalar weight kind")
        if Bool(term["field"].s()) == Bool(term["scalar"].s()):
            raise Error("reward.shaping requires exactly one field or scalar")
        if term.has("weight"):
            _ = _number(term["weight"], "reward.shaping.weight")
        var shaping_kind = term["kind"].s("delta")
        if (
            shaping_kind != "delta"
            and shaping_kind != "potential"
            and shaping_kind != "value"
        ):
            raise Error("unknown reward shaping kind")
    for key in cfg.path("model.fields").keys():
        var override = cfg.path("model.fields")[key]
        _check_options(override, "norm scale drop")
        if override.has("drop") and override["drop"].kind() != "bool":
            raise Error("model field drop must be boolean")
        if override.has("scale") and _number(override["scale"], "scale") <= 0:
            raise Error("model field scale must be positive")
        if override.has("norm"):
            var norm = override["norm"].s()
            if (
                norm != "scale"
                and norm != "none"
                and norm != "symlog"
                and norm != "log1p"
            ):
                raise Error("invalid model field norm")
    for (
        key
    ) in "train.reset_overlap train.bridge.wait_seconds train.checkpoint_every model.n_layers model.name_dim eval.games eval.background_threads seeds.train_start seeds.eval_start seeds.test_start".split(
        " "
    ):
        if cfg.path(String(key)).f() < 0:
            raise Error(String(key) + " must be nonnegative")
    for (
        key
    ) in "eval.repeat_penalty train.lr train.entropy_coef train.value_coef train.max_grad_norm train.target_kl train.time_limit_minutes train.actor_threads train.learner_threads train.segment_steps train.max_game_steps train.n_actors train.max_staleness train.total_updates train.total_env_steps selfplay.current selfplay.snapshot selfplay.reference seeds.eval_count seeds.test_count".split(
        " "
    ):
        if cfg.path(String(key)).f() < 0:
            raise Error(String(key) + " must be nonnegative")
    for (
        key
    ) in "train.envs_per_actor train.steps_per_update train.minibatch train.epochs train.entropy_decay_start selfplay.snapshot_every selfplay.pool_size eval.envs model.d_model model.n_heads model.ff_mult model.head_hidden".split(
        " "
    ):
        if cfg.path(String(key)).i() < 1:
            raise Error(String(key) + " must be a positive integer")
    for (
        key
    ) in "train.gamma train.gae_lambda train.ema_decay model.dropout".split(
        " "
    ):
        var v = cfg.path(String(key)).f()
        if v < 0 or v > 1:
            raise Error(String(key) + " must be between 0 and 1")
    if (
        cfg.path("model.d_model").i() % cfg.path("model.n_heads").i() != 0
        or cfg.path("model.cat_dim").i() < 1
    ):
        raise Error("invalid model dimensions")
    if cfg.path("model.dropout").f() >= 1:
        raise Error("model.dropout must be less than one")
    validate_selfplay(cfg)
    validate_teacher_config(cfg)
    var tc = cfg["train"]
    var schedule = tc["entropy_schedule"].s()
    if (
        schedule != "linear"
        and schedule != "cosine"
        and schedule != "exponential"
    ):
        raise Error(
            "train.entropy_schedule must be linear, cosine or exponential"
        )
    if (
        schedule == "exponential"
        and tc["entropy_coef_final"].kind() != "null"
        and (tc["entropy_coef_final"].f() <= 0 or tc["entropy_coef"].f() <= 0)
    ):
        raise Error("an exponential entropy schedule needs positive coefficients")
    var truncation = tc["truncation"].s()
    if truncation != "discard" and truncation != "bootstrap":
        raise Error("train.truncation must be discard or bootstrap")
    var history_length = cfg.path("history.length").i()
    if history_length < 1 or history_length > 64:
        raise Error("history.length must be in [1, 64]")
    if tc["clip"].f() < 0 or tc["clip"].f() >= 1:
        raise Error("train.clip must be in [0, 1)")
    if tc["entropy_coef_final"].kind() == "null":
        if (
            tc["entropy_decay_start"].i() != 1
            or tc["entropy_decay_end"].kind() != "null"
        ):
            raise Error("entropy decay requires train.entropy_coef_final")
    else:
        var final = _number(
            tc["entropy_coef_final"], "train.entropy_coef_final"
        )
        if final < 0 or final > tc["entropy_coef"].f():
            raise Error(
                "train.entropy_coef_final must be between 0 and"
                " train.entropy_coef"
            )
        if tc["entropy_decay_end"].i() <= tc["entropy_decay_start"].i():
            raise Error(
                "train.entropy_decay_end must be greater than"
                " train.entropy_decay_start"
            )


def override_config(cfg: Json, overrides: List[String]) raises -> Json:
    var result = cfg.copy()
    for item in overrides:
        var pair = item.split("=", maxsplit=1)
        if len(pair) != 2 or not pair[0]:
            raise Error("--set expects KEY=VALUE")
        var parts = List[String]()
        for part in pair[0].strip().split("."):
            parts.append(String(part))
        _set(result, parts, 0, parse_value(String(pair[1])))
    result = _merge(defaults(), result, "")
    validate_config(result)
    return result^


def load_config(path: String, overrides: List[String]) raises -> Json:
    var cfg = Json.parse(read_text(path), toml=True)
    cfg.set("_config_path", Json(path))
    return override_config(_merge(defaults(), cfg, ""), overrides)
