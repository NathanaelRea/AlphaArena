"""Default and validated `teacher` and `distill` config sections (issues #6, #19 and #20).

This module only depends on `alphaarena.data`, so `alphaarena.config` can merge it without a cycle.
"""
from alphaarena.data import Json


def teacher_defaults() raises -> Json:
    return Json.parse(
        """
{
 "budget_seconds": 0.0,
 "candidate_games": 16,
 "games": 100,
 "information": "any",
 "label_budget": 256,
 "local_states": 32,
 "max_query_ms": 0.0,
 "min_gain": 0.0,
 "planner_policy": "reference",
 "planner_rollouts": 4,
 "select": "uniform",
 "seed": 0,
 "temperature": 1.0
}
"""
    )


def distill_defaults() raises -> Json:
    return Json.parse(
        """
{
 "data": [],
 "decay_updates": 0,
 "labels_per_minibatch": 64,
 "pretrain_epochs": 0,
 "pretrain_lr": 0.0,
 "pretrain_minibatch": 256,
 "seed": 0,
 "targets": "soft",
 "value_coef": 0.0,
 "weight": 0.0,
 "weight_final": 0.0
}
"""
    )


def _nonnegative(cfg: Json, key: String) raises:
    var value = cfg.path(key)
    if (value.kind() != "int" and value.kind() != "float") or value.f() < 0:
        raise Error(key + " must be a nonnegative number")


def validate_teacher_config(cfg: Json) raises:
    for (
        key
    ) in "teacher.budget_seconds teacher.max_query_ms teacher.min_gain teacher.games teacher.local_states teacher.label_budget teacher.candidate_games teacher.planner_rollouts distill.weight distill.weight_final distill.decay_updates distill.pretrain_epochs distill.pretrain_lr distill.value_coef".split(
        " "
    ):
        _nonnegative(cfg, String(key))
    for key in "teacher.temperature".split(" "):
        if cfg.path(String(key)).f() <= 0:
            raise Error(String(key) + " must be positive")
    for key in "distill.labels_per_minibatch distill.pretrain_minibatch".split(
        " "
    ):
        if cfg.path(String(key)).i() < 1:
            raise Error(String(key) + " must be a positive integer")
    var information = cfg.path("teacher.information").s()
    if information != "any" and information != "public":
        raise Error("teacher.information must be any or public")
    var targets = cfg.path("distill.targets").s()
    if targets != "soft" and targets != "hard":
        raise Error("distill.targets must be soft or hard")
    var policy = cfg.path("teacher.planner_policy").s()
    if policy != "reference" and policy != "random":
        raise Error("teacher.planner_policy must be reference or random")
    var strategy = cfg.path("teacher.select").s()
    if (
        strategy != "uniform"
        and strategy != "uncertainty"
        and strategy != "margin"
        and strategy != "mistakes"
        and strategy != "corrections"
        and strategy != "critical"
    ):
        raise Error(
            "teacher.select must be uniform, uncertainty, corrections, margin, mistakes or"
            " critical"
        )
    var data = cfg.path("distill.data")
    if data.kind() != "array":
        raise Error("distill.data must be an array of demonstration files")
    for i in range(len(data)):
        if data[i].kind() != "string":
            raise Error("distill.data must contain only strings")
    if cfg.path("distill.weight").f() > 0 and not len(data):
        raise Error("distill.weight needs distill.data demonstration files")
