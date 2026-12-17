"""Teacher advantage on paired validation games and teacher ranking (issue #19).

For each candidate teacher this measures, on the same validation seeds, seats and settings:

- the full-game gain: teacher score minus student score per paired game, with a 95% interval;
- local disagreement outcomes: at student states where the teacher's choice differs from the student's,
  the score after the teacher's action minus the score after the student's action, both continued by the
  student from the same exact snapshot (needs `snapshot_restore`);
- the cost: queries, milliseconds per query and simulator steps.

Teachers that break the declared information constraint (`teacher.information`), exceed the latency limit
(`teacher.max_query_ms`) or whose projected labeling cost exceeds `teacher.budget_seconds` are skipped
before the paired games finish. A teacher whose mean gain does not exceed `teacher.min_gain` is weak.
Evaluation never writes demonstrations.
"""
from std.math import sqrt
from alphaarena.data import Json, Rng, now, mkdir, write_text
from alphaarena.sim import Sim
from alphaarena.eval.play import (
    Player,
    play_one,
    sample_settings,
    players_of,
    default_opponent,
    capability,
    seeds_arg,
    write_output,
)
from .contract import Teacher
from .select import open_sim, collect_student, STRATEGIES
from .dataset import write_dataset
from alphaarena.hints import model_schema


struct Paired(Copyable, Movable):
    var values: List[Float64]

    def __init__(out self):
        self.values = []

    def add(mut self, x: Float64):
        self.values.append(x)

    def json(self) -> Json:
        var out = Json.obj()
        var n = len(self.values)
        out.set("n", Json(n))
        if not n:
            out.set("mean", Json())
            out.set("ci95", Json())
            return out^
        var mean = Float64(0)
        for x in self.values:
            mean += x
        mean /= Float64(n)
        var ss = Float64(0)
        for x in self.values:
            ss += (x - mean) ** 2
        var se = sqrt(ss / Float64(n - 1) / Float64(n)) if n > 1 else Float64(1)
        out.set("mean", Json(mean))
        out.set("se", Json(se))
        var ci = Json.array()
        ci.push(Json(mean - 1.96 * se))
        ci.push(Json(mean + 1.96 * se))
        out.set("ci95", ci)
        return out^


def _opponent(
    schema: Json, cfg: Json, settings: Json
) raises -> Optional[Player]:
    if players_of(schema, settings) > 1:
        return Optional[Player](Player(default_opponent(schema), schema, cfg))
    return None


def teacher_game(
    mut sim: Sim,
    mut teacher: Teacher,
    mut opponent: Optional[Player],
    seed: Int,
    settings: Json,
    max_steps: Int,
) raises -> Float64:
    """Play one game with the teacher's top choice at the evaluated seat (seed % players).
    """
    var count = players_of(sim.schema, settings)
    var seat = seed % count
    sim.reset(0, seed, settings)
    var rng = Rng(seed ^ 0x75EA9)
    var steps = 0
    while steps < max_steps:
        var raw = sim.frame(0)
        var to_play = raw.to_play
        var action: Int
        if count == 1 or to_play == seat:
            action = teacher.label(sim, 0).action
            if action < 0:
                # An abstaining teacher forfeits the decision to a uniform random choice.
                action = teacher.rng.rand(len(raw.action_id))
        else:
            opponent.value().rng = rng.copy()
            action = opponent.value().act(sim, 0)
            rng = opponent.value().rng.copy()
        teacher.record(sim, 0, raw, action)
        var outcome = sim.step(0, action)
        steps += 1
        if outcome.done:
            return Float64(outcome.scores[seat]) if outcome.status >= 0 else 0
    return 0


def _continue(
    mut sim: Sim,
    mut student: Player,
    mut opponent: Optional[Player],
    seat: Int,
    count: Int,
    first: Int,
    rng: Rng,
    max_steps: Int,
    mut steps: Int,
) raises -> Float64:
    var outcome = sim.step(0, first)
    steps += 1
    var local = rng.copy()
    var taken = 0
    while not outcome.done and taken < max_steps:
        var action: Int
        if count == 1 or sim.frame(0).to_play == seat:
            action = student.act(sim, 0)
        else:
            opponent.value().rng = local.copy()
            action = opponent.value().act(sim, 0)
            local = opponent.value().rng.copy()
        outcome = sim.step(0, action)
        steps += 1
        taken += 1
    return (
        Float64(outcome.scores[seat]) if outcome.done
        and outcome.status >= 0 else 0
    )


def local_disagreements(
    cfg: Json,
    mut sim: Sim,
    mut student: Player,
    mut teacher: Teacher,
    seeds: List[Int],
    states: Int,
) raises -> Json:
    """Branch at up to `states` student decisions where the teacher disagrees.
    """
    var out = Json.obj()
    if not capability(sim.schema, "snapshot_restore"):
        out.set("status", Json("unsupported"))
        out.set("reason", Json("the simulator cannot restore exact snapshots"))
        return out^
    var max_steps = cfg.path("eval.max_steps").i(10000)
    var gain = Paired()
    var queried = 0
    var disagreements = 0
    var steps = 0
    for seed in seeds:
        if len(gain.values) >= states:
            break
        var settings = sample_settings(cfg.path("settings.eval"), seed)
        var count = players_of(sim.schema, settings)
        var seat = seed % count
        var opponent = _opponent(sim.schema, cfg, settings)
        sim.reset(0, seed, settings)
        var rng = Rng(seed ^ 0x75EA9)
        var taken = 0
        while taken < max_steps:
            var frame = sim.frame(0)
            var action: Int
            if count == 1 or frame.to_play == seat:
                action = student.act(sim, 0)
                if len(frame.action_id) > 1 and len(gain.values) < states:
                    var choice = teacher.label(sim, 0).action
                    queried += 1
                    if choice >= 0 and choice != action:
                        disagreements += 1
                        var root = sim.snapshot(0)
                        var memory = student.history.snapshot(0)
                        var with_teacher = _continue(
                            sim,
                            student,
                            opponent,
                            seat,
                            count,
                            choice,
                            rng,
                            max_steps,
                            steps,
                        )
                        sim.restore(0, root)
                        student.history.restore(0, memory)
                        var with_student = _continue(
                            sim,
                            student,
                            opponent,
                            seat,
                            count,
                            action,
                            rng,
                            max_steps,
                            steps,
                        )
                        sim.restore(0, root)
                        student.history.restore(0, memory)
                        sim.release(root)
                        gain.add(with_teacher - with_student)
            else:
                opponent.value().rng = rng.copy()
                action = opponent.value().act(sim, 0)
                rng = opponent.value().rng.copy()
            teacher.record(sim, 0, frame, action)
            var outcome = sim.step(0, action)
            steps += 1
            taken += 1
            if outcome.done:
                break
    out = gain.json()
    out.set("status", Json("measured"))
    out.set("queries", Json(queried))
    out.set("disagreements", Json(disagreements))
    out.set(
        "disagreement_rate",
        Json(Float64(disagreements) / Float64(queried)) if queried else Json(),
    )
    out.set("sim_steps", Json(steps))
    return out^


def _tier(status: String) -> Int:
    if status == "strong":
        return 0
    if status == "uncertain":
        return 1
    if status == "weak":
        return 2
    return 3


def measure_teacher(
    cfg: Json,
    mut sim: Sim,
    student_spec: String,
    spec: String,
    seeds: List[Int],
) raises -> Json:
    var entry = Json.obj()
    entry.set("teacher", Json(spec))
    var teacher: Teacher
    try:
        teacher = Teacher(spec, sim.schema, cfg)
    except error:
        entry.set("status", Json("skipped"))
        entry.set("reason", Json(String(error)))
        return entry^
    entry.set("observation", Json(teacher.observation))
    entry.set("provenance", teacher.provenance)
    if not teacher.allowed(cfg):
        entry.set("status", Json("skipped"))
        entry.set(
            "reason",
            Json("privileged teacher violates teacher.information = public"),
        )
        return entry^
    var tc = cfg["teacher"]
    var max_steps = cfg.path("eval.max_steps").i(10000)
    var student = Player(student_spec, sim.schema, cfg)
    var gain = Paired()
    var teacher_scores = Paired()
    var student_scores = Paired()
    var reason = String()
    for i in range(len(seeds)):
        var seed = seeds[i]
        var settings = sample_settings(cfg.path("settings.eval"), seed)
        var opponent = _opponent(sim.schema, cfg, settings)
        var t = teacher_game(sim, teacher, opponent, seed, settings, max_steps)
        var opponent_b = _opponent(sim.schema, cfg, settings)
        var row = play_one(
            sim, student, opponent_b, seed, settings, -1, max_steps
        )
        var s = row["score"].f()
        teacher_scores.add(t)
        student_scores.add(s)
        gain.add(t - s)
        var ms = 1000 * teacher.seconds / Float64(max(1, teacher.queries))
        if tc["max_query_ms"].f() > 0 and ms > tc["max_query_ms"].f():
            reason = String(
                "unaffordable: ",
                ms,
                " ms per query exceeds teacher.max_query_ms",
            )
        var projected = tc["label_budget"].f() * ms / 1000
        if (
            tc["budget_seconds"].f() > 0
            and projected > tc["budget_seconds"].f()
        ):
            reason = String(
                "unaffordable: ",
                projected,
                (
                    " s for teacher.label_budget labels exceeds"
                    " teacher.budget_seconds"
                ),
            )
        if reason:
            break
    entry.set("full_game_gain", gain.json())
    entry.set("teacher_score", teacher_scores.json()["mean"])
    entry.set("student_score", student_scores.json()["mean"])
    var cost = teacher.cost()
    if reason:
        entry.set("status", Json("unaffordable"))
        entry.set("reason", Json(reason))
        entry.set("cost", cost)
        return entry^
    entry.set(
        "local",
        local_disagreements(
            cfg, sim, student, teacher, seeds, tc["local_states"].i()
        ),
    )
    entry.set("cost", teacher.cost())
    var summary = gain.json()
    var mean = summary["mean"].f()
    var low = summary["ci95"][0].f(mean)
    var floor = tc["min_gain"].f()
    var status = String("strong")
    if mean <= floor:
        status = "weak"
        reason = String(
            "mean full-game gain ", mean, " does not exceed teacher.min_gain"
        )
    elif low <= floor:
        status = "uncertain"
        reason = "the 95% interval includes teacher.min_gain"
    else:
        reason = "the 95% interval lies above teacher.min_gain"
    entry.set("status", Json(status))
    entry.set("reason", Json(reason))
    return entry^


def rank_teachers(
    cfg: Json, student: String, teachers: List[String], seeds: List[Int]
) raises -> Json:
    """Measure each teacher on the same seeds and order them by tier, lower gain bound and cost.
    """
    var sim = open_sim(cfg)
    var entries = List[Json]()
    for spec in teachers:
        entries.append(measure_teacher(cfg, sim, student, spec, seeds))
    # Insertion sort: tier, then lower 95% bound (descending), then ms per query (ascending).
    for i in range(1, len(entries)):
        var j = i
        while j > 0 and _before(entries[j], entries[j - 1]):
            var temp = entries[j].copy()
            entries[j] = entries[j - 1].copy()
            entries[j - 1] = temp^
            j -= 1
    var ranking = Json.array()
    for i in range(len(entries)):
        var entry = entries[i].copy()
        entry.set("rank", Json(i + 1))
        ranking.push(entry)
    return ranking^


def _before(a: Json, b: Json) -> Bool:
    var ta = _tier(a["status"].s())
    var tb = _tier(b["status"].s())
    if ta != tb:
        return ta < tb
    var la = a.path("full_game_gain.ci95")[0].f(-1e300)
    var lb = b.path("full_game_gain.ci95")[0].f(-1e300)
    if la != lb:
        return la > lb
    return a.path("cost.ms_per_query").f(1e300) < b.path("cost.ms_per_query").f(
        1e300
    )


def teacher_trial(
    cfg: Json, student: String, teachers: List[String], out_dir: String
) raises -> Json:
    """Optimizer entry point: rank teachers on validation seeds and recommend one or none.

    Writes `out_dir/teachers.json` and returns the same document: `ranking`, `decision` (`use` when the
    top teacher's 95% interval clears `teacher.min_gain`, `try` when only its mean does, else `skip`),
    `recommended` (a teacher spec or null), `reason` and the total evaluation `cost` to charge.
    """
    var seeds = seeds_arg(cfg, String(cfg.path("teacher.games").i()))
    var start = now()
    var ranking = rank_teachers(cfg, student, teachers, seeds)
    var result = Json.obj()
    result.set("student", Json(student))
    result.set("seeds", Json(len(seeds)))
    result.set("split", Json("validation"))
    result.set("ranking", ranking)
    var decision = String("skip")
    var recommended = Json()
    var reason = String("no teacher beats the student by teacher.min_gain")
    if len(ranking):
        var top = ranking[0]
        var status = top["status"].s()
        if status == "strong" or status == "uncertain":
            # An uncertain gain is worth a confirmation trial, not adoption on its own.
            decision = "use" if status == "strong" else "try"
            recommended = top["teacher"]
            reason = String(top["teacher"].s(), ": ", top["reason"].s())
    result.set("decision", Json(decision))
    result.set("recommended", recommended)
    result.set("reason", Json(reason))
    var cost = Json.obj()
    var queries = 0
    var steps = 0
    for i in range(len(ranking)):
        queries += ranking[i].path("cost.queries").i()
        steps += (
            ranking[i].path("cost.sim_steps").i()
            + ranking[i].path("local.sim_steps").i()
        )
    cost.set("seconds", Json(now() - start))
    cost.set("teacher_queries", Json(queries))
    cost.set("sim_steps", Json(steps))
    result.set("cost", cost)
    if out_dir:
        write_output(out_dir + "/teachers.json", result.dump())
    return result^


def compare_selection(
    cfg: Json,
    student: String,
    teacher_spec: String,
    strategies: List[String],
    budget: Int,
    games: Int,
    out_dir: String,
) raises -> Json:
    """Run each selection strategy on the same student games with the same label budget.
    """
    var sim = open_sim(cfg)
    var inputs = model_schema(sim.schema, cfg)
    var rows = Json.array()
    for strategy in strategies:
        var row = Json.obj()
        row.set("strategy", Json(strategy))
        var player = Player(student, sim.schema, cfg)
        var teacher = Teacher(teacher_spec, sim.schema, cfg)
        try:
            var data = collect_student(
                cfg,
                sim,
                player,
                teacher,
                strategy,
                games,
                budget,
                String(
                    out_dir, "/", strategy, ".selection.jsonl"
                ) if out_dir else String(),
            )
            var labels = data.labeled()
            var disagree = data.header["disagreements"].i()
            var probability = Float64(0)
            for demo in data.demos:
                probability += demo.selection["probability"].f()
            if out_dir:
                write_dataset(
                    String(out_dir, "/", strategy, ".jsonl"), inputs, data
                )
            row.set("labels", Json(labels))
            row.set("budget", Json(budget))
            row.set("candidates", data.header["candidates"])
            row.set("abstentions", data.header["abstentions"])
            row.set(
                "mean_probability",
                Json(probability / Float64(labels)) if labels else Json(),
            )
            row.set("disagreements", Json(disagree))
            row.set(
                "disagreement_rate",
                Json(Float64(disagree) / Float64(labels)) if labels else Json(),
            )
            row.set("cost", data.header["cost"])
            row.set("status", Json("ran"))
        except error:
            row.set("status", Json("skipped"))
            row.set("reason", Json(String(error)))
        rows.push(row)
    var result = Json.obj()
    result.set("teacher", Json(teacher_spec))
    result.set("student", Json(student))
    result.set("label_budget", Json(budget))
    result.set("games", Json(games))
    result.set("strategies", rows)
    if out_dir:
        write_output(out_dir + "/selection.json", result.dump())
    return result^
