"""Equal-cost comparison of PPO, behavior cloning, hybrid and selective supervision (issue #20).

Every arm starts from the same checkpoint and spends the same total cost, teacher generation included:

- `ppo`: the whole budget on PPO.
- `clone`: the whole budget on teacher-state demonstrations, then `distill.pretrain_epochs` epochs of
  supervised training (`seconds`: half on generation, the rest on epochs until time runs out).
- `hybrid`: `share` of the budget on teacher-state demonstrations, the rest on PPO with the imitation term.
- `selective`: `teacher.label_budget` teacher labels on the student's own states from
  `teacher.candidate_games` games, chosen by `teacher.select`; the rest of the budget on PPO with the
  imitation term.

Costs are simulator steps (`unit = "steps"`: demonstration games, planner rollouts and PPO environment
steps; gradient compute is reported but not charged) or wall seconds (`unit = "seconds"`). PPO stops at
an update boundary, so arms match to within about one update; `cost.total` is the actual spend. Each final
student plays alone (greedy, no teacher) on validation seeds that no arm trained on, paired against the
PPO arm. Agreement with the teacher on those games is reported separately and never charged. `state.json`
records finished arms so a rerun resumes at the first unfinished arm.
"""
from std.math import ceil
from alphaarena.data import Json, now, exists, read_text, mkdir
from alphaarena.config import override_config
from alphaarena.schema import schema_hash
from alphaarena.model import Net, prediction_device
from alphaarena.hints import model_schema
from alphaarena.train import train
from alphaarena.eval.play import (
    Player,
    play_many,
    seeds_arg,
    summarize,
    write_output,
    players_of,
    sample_settings,
    default_opponent,
)
from alphaarena.eval.background import atomic_text
from .contract import Teacher, checkpoint_metadata, checkpoint_path
from .dataset import write_dataset
from .distill import clone
from .select import open_sim, collect_teacher, collect_student
from .advantage import Paired

comptime ARMS = "ppo clone hybrid selective"


def fresh_start(cfg: Json, schema: Json, path: String) raises:
    """Write an untrained model at version 0 so every arm shares one initialization.
    """
    if exists(path):
        return
    var net = Net(model_schema(schema, cfg), cfg, prediction_device(cfg.path("train.device").s()))
    var metadata = Json.obj()
    metadata.set("game", schema["game"])
    metadata.set("schema_hash", Json(schema_hash(schema)))
    metadata.set("config", cfg)
    metadata.set("version", Json(0))
    net.save(path, metadata)


def ppo_controls(
    cfg: Json, unit: String, remaining: Float64, version: Int, prior_steps: Int
) raises -> Json:
    var controls = List[String]()
    controls.append("eval.background=false")
    if unit == "steps":
        # PPO stops at the first update boundary past the target, so aim half an update early:
        # the spend then lands within half an update of `remaining` on average. Actual spend is reported.
        var per = max(1, cfg.path("train.steps_per_update").i())
        var updates = max(1, Int(ceil(remaining / Float64(per))))
        var target = max(Float64(1), remaining - Float64(per) / 2)
        controls.append(String("train.total_env_steps=", prior_steps + Int(target)))
        controls.append(String("train.total_updates=", version + updates))
        controls.append("train.time_limit_minutes=0.0")
    else:
        controls.append("train.total_updates=0")
        controls.append("train.total_env_steps=0")
        controls.append(String("train.time_limit_minutes=", remaining / 60))
    return override_config(cfg, controls)


def _spent(header: Json, unit: String) -> Float64:
    if unit == "steps":
        return header.path("cost.total_steps").f()
    return header.path("cost.wall_seconds").f()


def teacher_agreement(
    cfg: Json, path: String, teacher_spec: String, seeds: List[Int], games: Int
) raises -> Json:
    """Fraction of the student's evaluated decisions that match the teacher's top choice.
    """
    var sim = open_sim(cfg)
    var student = Player(path, sim.schema, cfg)
    var teacher = Teacher(teacher_spec, sim.schema, cfg)
    var max_steps = cfg.path("eval.max_steps").i(10000)
    var same = 0
    var total = 0
    for i in range(min(games, len(seeds))):
        var settings = sample_settings(cfg.path("settings.eval"), seeds[i])
        var count = players_of(sim.schema, settings)
        var seat = seeds[i] % count
        var opponent = Player(default_opponent(sim.schema), sim.schema, cfg)
        sim.reset(0, seeds[i], settings)
        for _ in range(max_steps):
            var raw = sim.frame(0)
            var action: Int
            if count == 1 or raw.to_play == seat:
                action = student.act(sim, 0)
                var choice = teacher.label(sim, 0).action
                if choice >= 0:
                    same += Int(choice == action)
                    total += 1
            else:
                action = opponent.act(sim, 0)
            teacher.record(sim, 0, raw, action)
            if sim.step(0, action).done:
                break
    var out = Json.obj()
    out.set("decisions", Json(total))
    out.set(
        "agreement", Json(Float64(same) / Float64(total)) if total else Json()
    )
    return out^


def run_arm(
    arm: String,
    cfg: Json,
    teacher_spec: String,
    start: String,
    out_dir: String,
    unit: String,
    budget: Float64,
    share: Float64,
) raises -> Json:
    var sim = open_sim(cfg)
    var inputs = model_schema(sim.schema, cfg)
    var directory = String(out_dir, "/", arm)
    mkdir(directory)
    var result = Json.obj()
    result.set("arm", Json(arm))
    var generation = Float64(0)
    var labels = 0
    var data_path = String(directory, "/demos.jsonl")
    var tc = cfg["teacher"]
    if arm == "clone" or arm == "hybrid":
        var teacher = Teacher(teacher_spec, sim.schema, cfg)
        var target = (
            budget if arm == "clone" and unit == "steps" else budget * share
        )
        var data = collect_teacher(cfg, sim, teacher, 1000000, 0, target, unit)
        generation = _spent(data.header, unit)
        labels = data.labeled()
        write_dataset(data_path, inputs, data)
        result.set("generation", data.header["cost"])
    elif arm == "selective":
        var teacher = Teacher(teacher_spec, sim.schema, cfg)
        var student = Player(start, sim.schema, cfg, sample=True)
        var data = collect_student(
            cfg,
            sim,
            student,
            teacher,
            tc["select"].s(),
            tc["candidate_games"].i(),
            tc["label_budget"].i(),
            String(directory, "/selection.jsonl"),
        )
        generation = _spent(data.header, unit)
        labels = data.labeled()
        write_dataset(data_path, inputs, data)
        result.set("generation", data.header["cost"])
    result.set("labels", Json(labels))
    var data_list = Json.array()
    data_list.push(Json(data_path))
    var checkpoint = start.copy()
    var training = Float64(0)
    if arm == "clone":
        var ccfg = cfg.copy()
        var dc = ccfg["distill"]
        dc.set("data", data_list)
        if dc["pretrain_epochs"].i() < 1:
            # Unset epochs: 4 when charging steps, otherwise until the time budget is spent.
            dc.set("pretrain_epochs", Json(4 if unit == "steps" else 1000000))
        ccfg.set("distill", dc)
        var summary = clone(
            ccfg,
            sim.schema,
            directory + "/run",
            start,
            budget - generation if unit == "seconds" else Float64(0),
        )
        checkpoint = summary["checkpoint"].s()
        training = summary["seconds"].f() if unit == "seconds" else 0
        result.set("clone", summary)
    else:
        var tcfg = cfg.copy()
        if arm != "ppo":
            var dc = tcfg["distill"]
            dc.set("data", data_list)
            if dc["weight"].f() <= 0:
                dc.set("weight", Json(1.0))
            tcfg.set("distill", dc)
        var remaining = budget - generation
        if remaining > 0:
            var parent = checkpoint_metadata(checkpoint_path(start))
            var prior_steps = parent.path("counters.env_steps").i()
            var tick = now()
            var summary = train(
                ppo_controls(tcfg, unit, remaining, parent["version"].i(), prior_steps),
                directory + "/run",
                start,
            )
            checkpoint = String(directory, "/run/checkpoints/latest.aa")
            training = (
                (summary["env_steps"].f() - Float64(prior_steps)) if unit == "steps" else now() - tick
            )
            result.set("train", summary)
        else:
            result.set(
                "train", Json("skipped: generation used the whole budget")
            )
    result.set("checkpoint", Json(checkpoint))
    var cost = Json.obj()
    cost.set("unit", Json(unit))
    cost.set("generation", Json(generation))
    cost.set("training", Json(training))
    cost.set("total", Json(generation + training))
    cost.set("budget", Json(budget))
    result.set("cost", cost)
    return result^


def distill_compare(
    cfg: Json,
    teacher_spec: String,
    start_checkpoint: String,
    out_dir: String,
    unit: String,
    budget: Float64,
    arms: List[String],
    share: Float64 = 0.5,
    eval_games: Int = 0,
    agreement_games: Int = 8,
) raises -> Json:
    if unit != "steps" and unit != "seconds":
        raise Error("cost unit must be steps or seconds")
    if budget <= 0 or share <= 0 or share >= 1:
        raise Error("need a positive budget and a teacher share in (0, 1)")
    for arm in arms:
        if (" " + arm + " ") not in (" " + ARMS + " "):
            raise Error("unknown arm " + arm)
    mkdir(out_dir)
    var state_path = out_dir + "/state.json"
    var identity = Json.obj()
    identity.set("teacher", Json(teacher_spec))
    identity.set("start", Json(start_checkpoint))
    identity.set("unit", Json(unit))
    identity.set("budget", Json(budget))
    identity.set("share", Json(share))
    var state = Json.obj()
    if exists(state_path):
        state = Json.parse(read_text(state_path))
        if state["identity"].dump() != identity.dump():
            raise Error("comparison directory holds a different experiment")
    else:
        state.set("identity", identity)
        state.set("arms", Json.obj())
    var sim = open_sim(cfg)
    var start = start_checkpoint.copy()
    if not start:
        start = out_dir + "/start.aa"
        fresh_start(cfg, sim.schema, start)
    var done = state["arms"]
    for arm in arms:
        if done.has(arm):
            continue
        done.set(
            arm,
            run_arm(
                arm, cfg, teacher_spec, start, out_dir, unit, budget, share
            ),
        )
        state.set("arms", done)
        atomic_text(state_path, state.dump())
    var seeds = seeds_arg(
        cfg, String(eval_games) if eval_games > 0 else String("held-out")
    )
    var settings = cfg.path("settings.eval")
    var max_steps = cfg.path("eval.max_steps").i(10000)
    var scores = Dict[String, List[Float64]]()
    var results = Json.obj()
    for arm in arms:
        var info = done[arm]
        var player = Player(info["checkpoint"].s(), sim.schema, cfg)
        var opponent = (
            Optional[Player](
                Player(default_opponent(sim.schema), sim.schema, cfg)
            ) if sim.schema.path("players.max").i(1)
            > 1 else None
        )
        var rows = play_many(
            sim, player, opponent, seeds, settings, -1, max_steps
        )
        var arm_scores = List[Float64]()
        for row in rows:
            arm_scores.append(row["score"].f())
        scores[arm] = arm_scores^
        var entry = info.copy()
        entry.set("student_only", summarize(rows))
        entry.set(
            "teacher_agreement",
            teacher_agreement(
                cfg,
                info["checkpoint"].s(),
                teacher_spec,
                seeds,
                agreement_games,
            ),
        )
        results.set(arm, entry)
    if "ppo" in arms:
        for arm in arms:
            if arm == "ppo":
                continue
            var diff = Paired()
            for i in range(len(seeds)):
                diff.add(scores[arm][i] - scores["ppo"][i])
            var entry = results[arm]
            entry.set("vs_ppo", diff.json())
            results.set(arm, entry)
    var summary = Json.obj()
    summary.set("identity", identity)
    summary.set("eval_seeds", Json(len(seeds)))
    summary.set("split", Json("validation"))
    summary.set("arms", results)
    write_output(out_dir + "/summary.json", summary.dump())
    return summary^
