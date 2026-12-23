"""Demonstration collection on training games and label selection at a fixed budget (issues #6 and #19).

`collect_teacher` lets the teacher play every seat and labels each of its decisions. `collect_student`
plays the student (sampling, as in training) and asks the teacher about a budgeted subset of the
student's own states. Selection is Poisson sampling in game order: candidate i is labeled with
probability `min(1, remaining_budget * s_i / remaining_score_mass)`, where `s_i` comes from the strategy:

- `uniform`: 1 for every decision with two or more legal actions.
- `corrections`: query by entropy and imitate only changes to the greedy move. All queries count.
- `uncertainty`: the student's normalized policy entropy.
- `margin`: one minus the gap between the student's two most likely actions.
- `mistakes`: the posterior rate at which the teacher disagreed with the student's greedy action,
  (disagreements + 1) / (queries + 2), over earlier labels for the same student action type, so recurring mistakes receive more labels.
- `critical`: 1 where the game marks a decision with a public `critical` entity or action field.

Forced moves are never labeled. Every candidate, labeled or not, is written to the selection log with its
score, probability and the reason for any abstention.
"""
from std.math import log, exp
from alphaarena.data import (
    Json,
    Frame,
    Rng,
    now,
    mkdir,
    append_text,
    write_text,
)
from alphaarena.sim import Sim
from alphaarena.hints import add_hints, model_schema, scratch_envs
from alphaarena.eval.play import (
    Player,
    sample_settings,
    players_of,
    parent_dir,
)
from .contract import Teacher, Label, InputView, argmax, has_capability
from .dataset import (
    Demo,
    Dataset,
    new_header,
    public_frame,
    check_training_seed,
)

comptime STRATEGIES = "uniform uncertainty corrections margin mistakes critical"


def open_sim(cfg: Json) raises -> Sim:
    return Sim(cfg, 1 + scratch_envs(cfg, 1))


def training_seeds(cfg: Json, offset: Int, count: Int) raises -> List[Int]:
    """Seeds for demonstration games, taken from the training split above PPO's own stream.
    """
    var first = cfg.path("seeds.train_start").i() + 50000000 + offset
    var seeds = List[Int]()
    for i in range(count):
        check_training_seed(cfg, first + i)
        seeds.append(first + i)
    return seeds^


def player_policy(
    mut player: Player, mut view: InputView, mut sim: Sim, env: Int
) raises -> List[Float64]:
    """The student's action distribution at `env` on its own inputs, for selection scores.
    """
    var n = len(sim.frame(env).action_id)
    if player.forest:
        return player.forest.value().policy(sim.frame(env))
    if not player.net:
        if player.name == "reference":
            var q = List[Float64](length=n, fill=0.0)
            q[sim.reference(env)] = 1
            return q^
        return List[Float64](length=n, fill=1.0 / Float64(n))
    var frame = view.input(sim, env)
    var logits = player.net.value().predict(frame)[0].copy()
    var peak = Float64(logits[0])
    for x in logits:
        peak = max(peak, Float64(x))
    var p = List[Float64]()
    var z = Float64(0)
    for x in logits:
        p.append(exp(Float64(x) - peak))
        z += p[len(p) - 1]
    for i in range(n):
        p[i] /= z
    return p^


def critical_marker(schema: Json, frame: Frame) -> Int:
    """1 or 0 where the game provides a public `critical` field, -1 when it provides none.
    """
    var found = False
    var fields = schema["action_fields"]
    var width = len(fields)
    for j in range(width):
        if (
            fields[j]["name"].s() == "critical"
            and not fields[j]["privileged"].b()
        ):
            found = True
            for row in range(len(frame.action_id)):
                if frame.action_fields[row * width + j] != 0:
                    return 1
    var types = schema["entity_types"]
    for i in range(len(types)):
        var columns = types[i]["fields"]
        for j in range(len(columns)):
            if (
                columns[j]["name"].s() == "critical"
                and not columns[j]["privileged"].b()
            ):
                found = True
                for row in range(len(frame.entities[i].ids)):
                    if frame.entities[i].fields[row * len(columns) + j] != 0:
                        return 1
    return 0 if found else -1


def strategy_score(
    strategy: String, policy: List[Float64], critical: Int
) raises -> Float64:
    var n = len(policy)
    if n < 2:
        return 0
    if strategy == "uniform" or strategy == "mistakes":
        return 1
    if strategy == "uncertainty" or strategy == "corrections":
        var h = Float64(0)
        for p in policy:
            if p > 0:
                h -= p * log(p)
        return h / log(Float64(n))
    if strategy == "margin":
        var first = Float64(0)
        var second = Float64(0)
        for p in policy:
            if p > first:
                second = first
                first = p
            elif p > second:
                second = p
        return 1 - (first - second)
    if strategy == "critical":
        if critical < 0:
            raise Error(
                "the game marks no critical decisions (a public field named"
                " critical)"
            )
        return Float64(critical)
    raise Error("unknown selection strategy " + strategy)


def _demo(
    cfg: Json,
    mut sim: Sim,
    mut view: InputView,
    env: Int,
    seed: Int,
    step: Int,
    players: Int,
    teacher: Teacher,
    label: Label,
    student_state: Bool,
) raises -> Demo:
    var frame = view.input(sim, env)
    var demo = Demo()
    demo.seed = seed
    demo.step = step
    demo.seat = frame.to_play
    demo.players = players
    demo.frame = public_frame(model_schema(sim.schema, cfg), frame)
    demo.action = label.action
    demo.policy = label.policy.copy()
    demo.value = label.value
    demo.has_value = label.has_value
    demo.teacher = teacher.spec.copy()
    demo.observation = teacher.observation.copy()
    demo.student_state = student_state
    demo.seconds = label.seconds
    demo.sim_steps = label.sim_steps
    return demo^


def collect_teacher(
    cfg: Json,
    mut sim: Sim,
    mut teacher: Teacher,
    games: Int,
    labels: Int,
    budget: Float64 = 0,
    unit: String = "steps",
) raises -> Dataset:
    """Teacher-state demonstrations: the teacher plays every seat of `games` training games.

    Stops after `labels` labels when `labels > 0`, and before starting a game once the spent cost
    (simulator steps including planner rollouts, or wall seconds) reaches `budget` when `budget > 0`.
    The header's `cost` covers every simulator step.
    """
    var dataset = Dataset(
        new_header(cfg, sim.schema, "teacher", teacher.provenance)
    )
    var view = InputView(cfg, sim.schema)
    var fallbacks = 0
    var start = now()
    var steps = 0
    var played = 0
    var limit = cfg.path("eval.max_steps").i(10000)
    var spec = cfg.path("settings.train")
    for seed in training_seeds(cfg, 0, games):
        if labels > 0 and dataset.labeled() >= labels:
            break
        if budget > 0:
            var spent = (
                Float64(steps + teacher.sim_steps) if unit
                == "steps" else now() - start
            )
            if spent >= budget:
                break
        var settings = sample_settings(spec, seed)
        var players = players_of(sim.schema, settings)
        sim.reset(0, seed, settings)
        var step = 0
        var done = False
        while not done and step < limit:
            if labels > 0 and dataset.labeled() >= labels:
                break
            if (
                budget > 0
                and unit == "steps"
                and Float64(steps + teacher.sim_steps) >= budget
            ):
                break
            var raw = sim.frame(0)
            var label = teacher.label(sim, 0)
            var action = label.action
            if label.abstained():
                # The teacher declined (for example, no hidden world could be sampled): keep playing
                # without a label.
                fallbacks += 1
                action = sim.reference(0) if has_capability(
                    sim.schema, "reference_bot"
                ) else teacher.rng.rand(len(raw.action_id))
            else:
                dataset.demos.append(
                    _demo(
                        cfg,
                        sim,
                        view,
                        0,
                        seed,
                        step,
                        players,
                        teacher,
                        label,
                        False,
                    )
                )
            view.record(sim, 0, raw, action)
            teacher.record(sim, 0, raw, action)
            var outcome = sim.step(0, action)
            steps += 1
            step += 1
            done = outcome.done or outcome.status < 0
        played += 1
    var cost = teacher.cost()
    cost.set("games", Json(played))
    cost.set("fallback_actions", Json(fallbacks))
    cost.set("play_steps", Json(steps))
    cost.set("total_steps", Json(steps + teacher.sim_steps))
    cost.set("wall_seconds", Json(now() - start))
    dataset.header.set("cost", cost)
    return dataset^


@fieldwise_init
struct Candidate(Copyable, Movable):
    var game: Int
    var step: Int
    var score: Float64
    var key: String
    var best: Int
    var forced: Bool


def collect_student(
    cfg: Json,
    mut sim: Sim,
    mut student: Player,
    mut teacher: Teacher,
    strategy: String,
    games: Int,
    budget: Int,
    log_path: String,
    seed_offset: Int = 1000000,
) raises -> Dataset:
    """Label `budget` of the student's own decisions on training games, chosen by `strategy`.
    """
    if (" " + strategy + " ") not in (" " + STRATEGIES + " "):
        raise Error("unknown selection strategy " + strategy)
    var start = now()
    var limit = cfg.path("eval.max_steps").i(10000)
    var spec = cfg.path("settings.train")
    var seeds = training_seeds(cfg, seed_offset, games)
    # Pass 1: play the student and score its decisions.
    var histories = List[List[Int]]()
    var candidates = List[Candidate]()
    var steps = 0
    var own = InputView(student.cfg, sim.schema)
    for g in range(len(seeds)):
        var settings = sample_settings(spec, seeds[g])
        sim.reset(0, seeds[g], settings)
        var rng = Rng(seeds[g] ^ 0x57D5)
        var actions = List[Int]()
        var done = False
        while not done and len(actions) < limit:
            var frame = sim.frame(0)
            var policy = player_policy(student, own, sim, 0)
            var marker = critical_marker(sim.schema, frame)
            var best = argmax(policy)
            candidates.append(
                Candidate(
                    g,
                    len(actions),
                    strategy_score(strategy, policy, marker),
                    String(
                        sim.schema["action_types"][frame.action_type[best]][
                            "name"
                        ].s()
                    ),
                    best,
                    len(policy) < 2,
                )
            )
            var u = rng.uniform()
            var action = len(policy) - 1
            for i in range(len(policy)):
                u -= policy[i]
                if u < 0:
                    action = i
                    break
            actions.append(action)
            own.record(sim, 0, frame, action)
            var outcome = sim.step(0, action)
            steps += 1
            done = outcome.done or outcome.status < 0
        histories.append(actions^)
    # Pass 2: replay each game and sample labels sequentially.
    var mass = Float64(0)
    var remaining_by_key = Dict[String, Int]()
    var queries = Dict[String, Int]()
    var disagreements = Dict[String, Int]()
    for c in candidates:
        mass += c.score
        if c.score > 0:
            remaining_by_key[c.key] = remaining_by_key.get(c.key, 0) + 1
    var rng = Rng(cfg.path("teacher.seed").i() ^ 0x5E1EC7)
    var dataset = Dataset(
        new_header(cfg, sim.schema, "student", teacher.provenance)
    )
    dataset.header.set("selection", Json(strategy))
    dataset.header.set("label_budget", Json(budget))
    var log = String()
    var used = 0
    var index = 0
    var abstained = 0
    var disagreed = 0
    var view = InputView(cfg, sim.schema)
    for g in range(len(seeds)):
        var settings = sample_settings(spec, seeds[g])
        var players = players_of(sim.schema, settings)
        sim.reset(0, seeds[g], settings)
        for t in range(len(histories[g])):
            ref c = candidates[index]
            index += 1
            var score = c.score
            if strategy == "mistakes" and score > 0:
                score = Float64(disagreements.get(c.key, 0) + 1) / Float64(
                    queries.get(c.key, 0) + 2
                )
            var row = Json.obj()
            row.set("strategy", Json(strategy))
            row.set("seed", Json(seeds[g]))
            row.set("step", Json(t))
            row.set("score", Json(score))
            var p = Float64(0)
            var reason = String()
            if c.score <= 0:
                reason = "forced move" if c.forced else "zero selection score"
            elif used >= budget:
                reason = "budget exhausted"
            else:
                var total = mass
                if strategy == "mistakes":
                    total = 0
                    for entry in remaining_by_key.items():
                        total += (
                            Float64(entry.value)
                            * Float64(disagreements.get(entry.key, 0) + 1)
                            / Float64(queries.get(entry.key, 0) + 2)
                        )
                p = min(
                    Float64(1),
                    Float64(budget - used) * score / max(total, 1e-12),
                )
                if rng.uniform() >= p:
                    reason = "not sampled"
            row.set("probability", Json(p))
            if not reason:
                var label = teacher.label(sim, 0)
                if label.abstained():
                    reason = "teacher abstained"
                else:
                    var demo = _demo(
                        cfg,
                        sim,
                        view,
                        0,
                        seeds[g],
                        t,
                        players,
                        teacher,
                        label,
                        True,
                    )
                    var sel = Json.obj()
                    sel.set("strategy", Json(strategy))
                    sel.set("probability", Json(p))
                    sel.set("score", Json(score))
                    demo.selection = sel^
                    demo.weight = 1 / p
                    var differs = label.action != c.best
                    queries[c.key] = queries.get(c.key, 0) + 1
                    if differs:
                        disagreements[c.key] = disagreements.get(c.key, 0) + 1
                        disagreed += 1
                    row.set("teacher_action", Json(label.action))
                    row.set("student_action", Json(c.best))
                    row.set("disagree", Json(differs))
                    if differs or strategy != "corrections":
                        dataset.demos.append(demo^)
                    else:
                        reason = "teacher agrees"
                    used += 1
            row.set("selected", Json(not reason))
            row.set("abstention", Json(reason) if reason else Json())
            abstained += Int(Bool(reason))
            log += row.dump() + "\n"
            if c.score > 0:
                mass -= c.score
                remaining_by_key[c.key] = remaining_by_key.get(c.key, 1) - 1
            var raw = sim.frame(0)
            view.record(sim, 0, raw, histories[g][t])
            teacher.record(sim, 0, raw, histories[g][t])
            _ = sim.step(0, histories[g][t])
            steps += 1
    if log_path:
        mkdir(parent_dir(log_path))
        write_text(log_path, log)
    var cost = teacher.cost()
    cost.set("games", Json(len(seeds)))
    cost.set("play_steps", Json(steps))
    cost.set("total_steps", Json(steps + teacher.sim_steps))
    cost.set("wall_seconds", Json(now() - start))
    dataset.header.set("cost", cost)
    dataset.header.set("candidates", Json(len(candidates)))
    dataset.header.set("abstentions", Json(abstained))
    dataset.header.set("disagreements", Json(disagreed))
    return dataset^
