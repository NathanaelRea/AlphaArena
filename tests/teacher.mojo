"""Teacher contract, demonstration files, label selection, teacher ranking and distillation checks."""
from std.ffi import external_call
from std.math import exp, log, isfinite
from alphaarena.config import load_config, override_config
from alphaarena.data import (
    Json,
    Rng,
    Frame,
    mkdir,
    read_text,
    write_text,
    exists,
)
from alphaarena.frames import frame_to_json
from alphaarena.hints import model_schema
from alphaarena.model import Net
from alphaarena.sim import Sim
from alphaarena.eval.play import Player
from alphaarena.train.learner import update
from alphaarena.train.rollout import Step, Batch, Trajectory, Reward, log_probs
from alphaarena.teacher.contract import Teacher, softmax
from alphaarena.teacher.dataset import (
    Demo,
    Dataset,
    read_dataset,
    write_dataset,
    demo_json,
    new_header,
)
from alphaarena.teacher.distill import (
    Distiller,
    imitation_objective,
    weight_at,
    clone,
)
from alphaarena.teacher.select import (
    open_sim,
    collect_teacher,
    collect_student,
    strategy_score,
)
from alphaarena.teacher.advantage import rank_teachers, teacher_trial
from alphaarena.teacher.experiment import fresh_start

comptime TMP = "target/tests/teacher-tmp"


def close(
    actual: Float64, expected: Float64, label: String, tolerance: Float64 = 1e-8
) raises:
    if not isfinite(actual) or abs(actual - expected) > tolerance:
        raise Error(String(label, " expected ", expected, " got ", actual))


def expect_error(label: String, text: String, fragment: String) raises:
    if fragment not in text:
        raise Error(
            String(
                label,
                ": expected an error with '",
                fragment,
                "', got '",
                text,
                "'",
            )
        )


def toy(extra: List[String] = []) raises -> Json:
    var overrides: List[String] = ["eval.max_steps=200", "teacher.games=12"]
    for item in extra:
        overrides.append(item.copy())
    return load_config("configs/toy.toml", overrides)


def rewrite(
    path: String, target: String, line: Int, key: String, value: Json
) raises:
    """Copy a demonstration file with one JSON key replaced on one line (0 = header).
    """
    var lines = read_text(path).split("\n")
    var text = String()
    for i in range(len(lines)):
        if not lines[i]:
            continue
        var row = Json.parse(String(lines[i]))
        if i == line:
            var parts = key.split(".")
            if len(parts) == 1:
                row.set(key, value)
            else:
                var inner = row[String(parts[0])]
                inner.set(String(parts[1]), value)
                row.set(String(parts[0]), inner)
        text += row.dump() + "\n"
    write_text(target, text)


def rejected(path: String, cfg: Json, schema: Json) -> String:
    try:
        _ = read_dataset(path, cfg, schema)
    except error:
        return String(error)
    return "accepted"


def test_contract_and_dataset() raises:
    var cfg = toy()
    var sim = open_sim(cfg)
    var inputs = model_schema(sim.schema, cfg)
    # Reference, random, checkpoint, ensemble and planner teachers answer the same query.
    fresh_start(cfg, sim.schema, TMP + "/start.aa")
    var specs: List[String] = [
        "reference",
        "random",
        TMP + "/start.aa",
        "ensemble:reference+" + TMP + "/start.aa",
        "planner:2",
        "mcts:random",
        "beam:reference",
        "rollout:" + TMP + "/start.aa",
    ]
    sim.reset(0, 100003, cfg.path("settings.eval"))
    var n = len(sim.frame(0).action_id)
    for spec in specs:
        var teacher = Teacher(spec, sim.schema, cfg)
        var label = teacher.label(sim, 0)
        if label.action < 0 or label.action >= n or len(label.policy) != n:
            raise Error("teacher " + spec + " returned an illegal label")
        var total = Float64(0)
        for p in label.policy:
            total += p
        close(total, 1, "teacher distribution sums to one", 1e-9)
        if (
            teacher.queries != 1
            or teacher.cost()["ms_per_query"].kind() == "null"
        ):
            raise Error("teacher cost must count the query")
        if len(sim.frame(0).action_id) != n:
            raise Error("a teacher query must not change the game state")
    # Hidden information: the toy has a privileged field, so the reference bot is privileged.
    if Teacher("reference", sim.schema, cfg).observation != "privileged":
        raise Error("reference bot in a hidden-information game is privileged")
    if Teacher(TMP + "/start.aa", sim.schema, cfg).observation != "public":
        raise Error("a checkpoint teacher sees the public observation")
    var planner = Teacher("planner:1", sim.schema, cfg)
    if planner.provenance["worlds"].i() != 1 or planner.observation != "public":
        raise Error(
            "a sampled-world planner records its worlds and sees only public"
            " state"
        )
    # Without sample_hidden the planner refuses instead of searching the true hidden state.
    var blind = sim.schema.copy()
    var caps = Json.array()
    for i in range(len(sim.schema["capabilities"])):
        if sim.schema["capabilities"][i].s() != "sample_hidden":
            caps.push(sim.schema["capabilities"][i])
    blind.set("capabilities", caps)
    var refused = String()
    try:
        _ = Teacher("planner", blind, cfg)
    except error:
        refused = String(error)
    expect_error("planner", refused, "sample_hidden")
    var recorded = String()
    try:
        _ = Teacher("recorded:x.jsonl", sim.schema, cfg)
    except error:
        recorded = String(error)
    expect_error("recorded teacher", recorded, "cannot answer new queries")
    # Round trip.
    var teacher = Teacher("reference", sim.schema, cfg)
    var data = collect_teacher(cfg, sim, teacher, 3, 0)
    if data.labeled() < 3 or data.header.path("cost.games").i() != 3:
        raise Error("teacher collection must label every decision of each game")
    var path = TMP + "/demos.jsonl"
    write_dataset(path, inputs, data)
    var back = read_dataset(path, cfg, sim.schema)
    if len(back.demos) != len(data.demos):
        raise Error("round trip changed the record count")
    for i in range(len(back.demos)):
        if (
            demo_json(inputs, back.demos[i]).dump()
            != demo_json(inputs, data.demos[i]).dump()
        ):
            raise Error("round trip changed a record")
        if back.demos[i].seed < cfg.path("seeds.train_start").i():
            raise Error("demonstrations must come from training seeds")
    # The public channel never holds privileged values.
    var privileged_written = False
    var types = inputs["entity_types"]
    for demo in back.demos:
        for i in range(len(types)):
            var fields = types[i]["fields"]
            for c in range(len(fields)):
                if fields[c]["privileged"].b():
                    for r in range(len(demo.frame.entities[i].ids)):
                        privileged_written = (
                            privileged_written
                            or demo.frame.entities[i].fields[
                                r * len(fields) + c
                            ]
                            != 0
                        )
    if privileged_written:
        raise Error("privileged fields leaked into a public demonstration")
    # Rejections.
    var bad = TMP + "/bad.jsonl"
    rewrite(path, bad, 0, "schema_hash", Json("0"))
    expect_error(
        "schema",
        rejected(bad, cfg, sim.schema),
        "incompatible simulator schema",
    )
    rewrite(path, bad, 0, "version", Json(2))
    expect_error(
        "version",
        rejected(bad, cfg, sim.schema),
        "unsupported demonstration format",
    )
    var hinted = toy(["hints.lookahead.enabled=true"])
    expect_error(
        "inputs",
        rejected(path, hinted, sim.schema),
        "incompatible model inputs",
    )
    rewrite(path, bad, 1, "seed", Json(5))
    expect_error(
        "eval seeds",
        rejected(bad, cfg, sim.schema),
        "overlaps evaluation seeds",
    )
    var reserved = toy(
        [
            "seeds.test_start=100000000",
            "seeds.test_count=100000000",
            "seeds.train_start=100000",
        ]
    )
    rewrite(path, bad, 1, "seed", Json(150000000))
    expect_error(
        "test seeds",
        rejected(bad, reserved, sim.schema),
        "overlaps reserved test seeds",
    )
    var row = Json.parse(String(read_text(path).split("\n")[1]))
    var target = row["target"]
    target.set("action", Json(len(back.demos[0].frame.action_id)))
    rewrite(path, bad, 1, "target", target)
    expect_error(
        "illegal action", rejected(bad, cfg, sim.schema), "not a legal action"
    )
    target = row["target"]
    var short = Json.array()
    short.push(Json(1.0))
    target.set("policy", short)
    rewrite(path, bad, 1, "target", target)
    if len(back.demos[0].frame.action_id) != 1:
        expect_error(
            "ragged",
            rejected(bad, cfg, sim.schema),
            "does not cover the legal actions",
        )
    target = row["target"]
    target.set("action_key", Json("nope:0"))
    rewrite(path, bad, 1, "target", target)
    expect_error(
        "identity",
        rejected(bad, cfg, sim.schema),
        "does not match its action key",
    )
    # A nonzero privileged value in the public channel.
    var frame = row["frame"]
    var entities = frame["entities"]
    var leaked = False
    for i in range(len(types)):
        var fields = types[i]["fields"]
        for c in range(len(fields)):
            var name = types[i]["name"].s()
            if (
                fields[c]["privileged"].b()
                and len(entities[name]["ids"])
                and not leaked
            ):
                var entity = entities[name]
                var rows = entity["fields"]
                var first = rows[0]
                first.put(c, Json(Float64(3)))
                rows.put(0, first)
                entity.set("fields", rows)
                entities.set(name, entity)
                leaked = True
    if not leaked:
        raise Error("expected a privileged toy field in the first frame")
    frame.set("entities", entities)
    rewrite(path, bad, 1, "frame", frame)
    expect_error(
        "privileged",
        rejected(bad, cfg, sim.schema),
        "public demonstration channel",
    )
    rewrite(path, bad, 1, "seat", Json(1))
    expect_error("seat", rejected(bad, cfg, sim.schema), "acting seat")
    var public = toy(["teacher.information=public"])
    expect_error(
        "information",
        rejected(path, public, sim.schema),
        "privileged teacher label",
    )
    print("teacher contract and demonstration files: ok")


def test_multiplayer_seats() raises:
    var cfg = load_config("configs/toy_mp.toml", ["eval.max_steps=300"])
    var sim = open_sim(cfg)
    var teacher = Teacher("reference", sim.schema, cfg)
    var data = collect_teacher(cfg, sim, teacher, 2, 0)
    var path = TMP + "/mp.jsonl"
    write_dataset(path, model_schema(sim.schema, cfg), data)
    var back = read_dataset(path, cfg, sim.schema)
    var seats = List[Int]()
    for demo in back.demos:
        if demo.seat != demo.frame.to_play or demo.players < 2:
            raise Error("multiplayer demonstrations keep the acting seat")
        if demo.seat not in seats:
            seats.append(demo.seat)
    if len(seats) < 2:
        raise Error("multiplayer collection must label several seats")
    print("multiplayer acting seats: ok")


def test_selection() raises:
    var cfg = toy()
    var sim = open_sim(cfg)
    close(strategy_score("uniform", [0.5, 0.5], -1), 1, "uniform")
    close(strategy_score("uniform", [1.0], -1), 0, "forced move")
    close(strategy_score("uncertainty", [0.5, 0.5], -1), 1, "max entropy")
    close(strategy_score("margin", [0.9, 0.1], -1), 0.2, "margin", 1e-12)
    var unsupported = String()
    try:
        _ = strategy_score("critical", [0.5, 0.5], -1)
    except error:
        unsupported = String(error)
    expect_error("critical", unsupported, "marks no critical decisions")
    var counts = List[Int]()
    for strategy in ["uniform", "uncertainty", "margin", "mistakes"]:
        var student = Player("random", sim.schema, cfg, sample=True)
        var teacher = Teacher("reference", sim.schema, cfg)
        var log_path = String(TMP, "/", strategy, ".log")
        var data = collect_student(
            cfg, sim, student, teacher, strategy, 4, 10, log_path
        )
        if data.labeled() > 10 or teacher.queries != data.labeled():
            raise Error("selection must respect the label budget")
        var lines = read_text(log_path).split("\n")
        var logged = 0
        var selected = 0
        for line in lines:
            if not line:
                continue
            var row = Json.parse(String(line))
            logged += 1
            var p = row["probability"].f()
            if p < 0 or p > 1:
                raise Error("selection probability outside [0, 1]")
            if row["selected"].b():
                selected += 1
                if p <= 0:
                    raise Error("a selected state needs a positive probability")
            elif not row["abstention"].s():
                raise Error("every unselected state logs an abstention reason")
        if (
            logged != data.header["candidates"].i()
            or selected != data.labeled()
        ):
            raise Error("selection log must cover every candidate")
        for demo in data.demos:
            if (
                not demo.student_state
                or demo.selection["strategy"].s() != strategy
            ):
                raise Error("student-state labels record their selection")
        counts.append(data.header["candidates"].i())
    # Every strategy sees the same student games.
    for c in counts:
        if c != counts[0]:
            raise Error(
                "strategies must be compared on identical student games"
            )
    print("label selection: ok")


def test_ranking() raises:
    var cfg = toy(["teacher.local_states=4"])
    var seeds = List[Int]()
    for i in range(12):
        seeds.append(i)
    var ranking = rank_teachers(cfg, "random", ["random", "reference"], seeds)
    if ranking[0]["teacher"].s() != "reference" or ranking[0]["rank"].i() != 1:
        raise Error("the reference bot must outrank a random teacher")
    if ranking[0].path("full_game_gain.n").i() != 12:
        raise Error("full-game gain uses every paired seed")
    if ranking[0].path("local.status").s() != "measured":
        raise Error("local disagreement outcomes need snapshots on the toy")
    if ranking[1]["status"].s() == "strong":
        raise Error(
            "a random teacher cannot be strong against a random student"
        )
    var slow = toy(["teacher.max_query_ms=0.000000001"])
    var skipped = rank_teachers(slow, "random", ["reference"], seeds)
    if skipped[0]["status"].s() != "unaffordable":
        raise Error("a teacher over the latency limit is skipped")
    var public = toy(["teacher.information=public"])
    var hidden = rank_teachers(public, "random", ["reference"], seeds)
    if hidden[0]["status"].s() != "skipped":
        raise Error("a privileged teacher is skipped under public information")
    var trial = teacher_trial(
        toy(["teacher.games=8", "teacher.local_states=2"]),
        "random",
        ["reference", "recorded:x"],
        TMP + "/trial",
    )
    if (
        trial["decision"].s() != "use"
        or trial["recommended"].s() != "reference"
    ):
        raise Error("teacher trial should recommend the reference bot")
    if not exists(TMP + "/trial/teachers.json"):
        raise Error("teacher trial writes teachers.json")
    var weak = teacher_trial(
        toy(["teacher.games=8", "teacher.min_gain=2"]),
        "random",
        ["reference"],
        "",
    )
    if weak["decision"].s() != "skip":
        raise Error("a teacher below the minimum worthwhile gain is skipped")
    print("teacher ranking: ok")


def demos(cfg: Json, sim: Sim, count: Int) raises -> List[Demo]:
    var mutable = open_sim(cfg)
    var teacher = Teacher("reference", mutable.schema, cfg)
    var data = collect_teacher(cfg, mutable, teacher, 4, count)
    return data.demos.copy()


def test_imitation_objective() raises:
    var cfg = toy()
    var sim = open_sim(cfg)
    var demo = Demo()
    demo.frame.action_type = [0, 0, 0]
    demo.frame.action_id = [0, 0, 0]
    demo.action = 1
    demo.policy = [0.2, 0.7, 0.1]
    demo.value = 0.4
    demo.has_value = True
    var logits: List[Float32] = [Float32(0.3), -0.2, 0.9]
    var lp = log_probs(logits)
    # Forward KL(teacher || student).
    var kl = Float64(0)
    for i in range(3):
        kl += demo.policy[i] * (log(demo.policy[i]) - lp[i])
    var term = imitation_objective(demo, logits, 0.1, True, 0.5, 0.3, 2)
    close(term.loss, kl, "loss is KL(teacher || student)")
    for i in range(3):
        var hi = logits.copy()
        var lo = logits.copy()
        hi[i] += 0.001
        lo[i] -= 0.001
        var p = imitation_objective(demo, hi, 0.1, True, 0.5, 0.3, 2).loss
        var m = imitation_objective(demo, lo, 0.1, True, 0.5, 0.3, 2).loss
        close(
            Float64(term.d_logits[i]),
            0.5 * (p - m) / 0.002 / 2,
            "imitation gradient",
            1e-5,
        )
    close(
        Float64(term.d_value),
        2 * 0.5 * 0.3 * (0.1 - 0.4) / 2,
        "value gradient",
        1e-7,
    )
    var hard = imitation_objective(demo, logits, 0.1, False, 1, 0, 1)
    close(hard.loss, -lp[1], "hard label is cross-entropy")
    close(Float64(hard.d_value), 0, "zero value coefficient")
    # Ragged legal sets: the gradient covers exactly the frame's legal actions.
    var bad = String()
    try:
        _ = imitation_objective(demo, [Float32(0), 0], 0, True, 1, 0, 1)
    except error:
        bad = String(error)
    expect_error("mask", bad, "does not match")
    close(
        weight_at(
            toy(
                [
                    "distill.weight=1",
                    "distill.weight_final=0.2",
                    "distill.decay_updates=4",
                    'distill.data=["x"]',
                ]
            ),
            2,
        ),
        0.6,
        "linear decay",
        1e-12,
    )
    print("imitation objective: ok")


def make_batch(cfg: Json, mut net: Net, mut sim: Sim) raises -> Batch:
    var batch = Batch()
    var traj = Trajectory(0, 1, 100001, Json())
    sim.reset(0, 100001, cfg.path("settings.eval"))
    var rng = Rng(3)
    for _ in range(12):
        var frame = sim.frame(0)
        var out = net.predict(frame)
        var lp = log_probs(out[0])
        var action = rng.rand(len(lp))
        traj.steps.append(
            Step(frame^, action, lp[action], Float64(out[1]), 4, 0, 0, 0)
        )
        var outcome = sim.step(0, action)
        if outcome.done:
            traj.score = Float64(outcome.scores[0])
            break
    for _ in range(len(sim.schema.path("outcome.scalars"))):
        traj.scalars.append(0)
    batch.steps = len(traj.steps)
    batch.trajectories.append(traj^)
    return batch^


def same_params(a: Net, b: Net) -> Bool:
    for i in range(len(a.params)):
        for j in range(len(a.params[i].value)):
            if a.params[i].value[j] != b.params[i].value[j]:
                return False
    return True


def test_hybrid_update() raises:
    var base = toy(["train.minibatch=4", "train.epochs=2"])
    var sim = open_sim(base)
    var inputs = model_schema(sim.schema, base)
    var teacher = Teacher("reference", sim.schema, base)
    var data = collect_teacher(base, sim, teacher, 3, 40)
    # One missing label must be skipped, not trained on.
    var missing = data.demos[0].copy()
    missing.action = -1
    missing.policy = []
    data.demos.append(missing^)
    var path = TMP + "/hybrid.jsonl"
    write_dataset(path, inputs, data)
    var reward = Reward(sim.schema, base)
    var tc = base["train"]
    # Exact baseline at zero weight, even with demonstrations loaded.
    var zero = toy(
        [
            'distill.data=["' + path + '"]',
            "distill.weight=1",
            "distill.weight_final=0",
            "distill.decay_updates=2",
            "distill.labels_per_minibatch=8",
        ]
    )
    var a = Net(inputs, base, "cpu")
    var b = Net(inputs, base, "cpu")
    var batch_a = make_batch(base, a, sim)
    var batch_b = batch_a.copy()
    var stats_a = Json.obj()
    var stats_b = Json.obj()
    var rng_a = Rng(9)
    var rng_b = Rng(9)
    var off = Distiller(zero, sim.schema)
    if len(off.demos) != len(data.demos) - 1 or off.active(4):
        raise Error("decayed distiller loads labels but is inactive")
    update(a, batch_a, reward, 4, tc, rng_a, stats_a)
    update(b, batch_b, reward, 4, tc, rng_b, stats_b, off)
    if (
        not same_params(a, b)
        or stats_a.dump() != stats_b.dump()
        or rng_a.state != rng_b.state
    ):
        raise Error("zero imitation weight must match PPO exactly")
    # Positive weight: same PPO ratios, extra imitation gradient.
    var on_cfg = toy(
        [
            'distill.data=["' + path + '"]',
            "distill.weight=2",
            "distill.labels_per_minibatch=8",
        ]
    )
    var on = Distiller(on_cfg, sim.schema)
    var c = Net(inputs, base, "cpu")
    var batch_c = make_batch(base, c, sim)
    var logp = List[Float64]()
    for s in batch_c.trajectories[0].steps:
        logp.append(s.logp)
    var stats_c = Json.obj()
    var rng_c = Rng(9)
    update(c, batch_c, reward, 4, tc, rng_c, stats_c, on)
    if same_params(a, c):
        raise Error("the imitation term must change the update")
    if (
        stats_c["fresh_steps"].i() != stats_a["fresh_steps"].i()
        or batch_c.steps != batch_a.steps
        or len(batch_c.trajectories) != 1
    ):
        raise Error("demonstrations must stay out of the PPO batch")
    for i in range(len(logp)):
        if batch_c.trajectories[0].steps[i].logp != logp[i]:
            raise Error("behavior log probabilities must stay fixed")
    if (
        stats_c["imitation_weight"].f() != 2
        or not isfinite(stats_c["loss_imitation"].f())
        or stats_c["imitation_labels"].i() < 8
    ):
        raise Error("hybrid updates report the imitation term")
    if rng_c.state != rng_a.state:
        raise Error("imitation sampling must not consume the PPO stream")
    # Resume: the imitation sample depends only on (seed, version, epoch, minibatch).
    var d = Net(inputs, base, "cpu")
    var batch_d = make_batch(base, d, sim)
    var again = Distiller(on_cfg, sim.schema)
    var stats_d = Json.obj()
    var rng_d = Rng(9)
    update(d, batch_d, reward, 4, tc, rng_d, stats_d, again)
    if not same_params(c, d):
        raise Error("a resumed learner must repeat the imitation sample")
    print("hybrid PPO update: ok")


def test_clone_resume() raises:
    var cfg = toy()
    var sim = open_sim(cfg)
    var teacher = Teacher("reference", sim.schema, cfg)
    var data = collect_teacher(cfg, sim, teacher, 4, 60)
    var path = TMP + "/clone.jsonl"
    write_dataset(path, model_schema(sim.schema, cfg), data)
    var two = toy(
        [
            'distill.data=["' + path + '"]',
            "distill.pretrain_epochs=2",
            "distill.pretrain_minibatch=16",
            "train.lr=0.01",
        ]
    )
    var one = toy(
        [
            'distill.data=["' + path + '"]',
            "distill.pretrain_epochs=1",
            "distill.pretrain_minibatch=16",
            "train.lr=0.01",
        ]
    )
    _ = clone(two, sim.schema, TMP + "/clone-direct", TMP + "/start.aa")
    _ = clone(one, sim.schema, TMP + "/clone-resumed", TMP + "/start.aa")
    var resumed = clone(
        two, sim.schema, TMP + "/clone-resumed", TMP + "/start.aa"
    )
    if resumed["epoch"].i() != 2:
        raise Error("clone resumes at the next epoch")
    var a = Net(model_schema(sim.schema, cfg), cfg, "cpu")
    var b = Net(model_schema(sim.schema, cfg), cfg, "cpu")
    var meta = a.load(TMP + "/clone-direct/checkpoints/latest.aa", False)
    _ = b.load(TMP + "/clone-resumed/checkpoints/latest.aa", False)
    if not same_params(a, b):
        raise Error("an interrupted clone must match an uninterrupted one")
    if meta.path("pretrain.epochs").i() != 2 or meta["version"].i() != 0:
        raise Error("clone checkpoints record pretraining at version 0")
    # Cloning a deterministic teacher raises agreement above chance.
    var lines = read_text(TMP + "/clone-direct/clone.jsonl").split("\n")
    if Json.parse(String(lines[1]))["teacher_agreement"].f() <= 0.5:
        raise Error("cloning should agree with the reference bot")
    print("behavior cloning and resume: ok")


def main() raises:
    # Start from an empty scratch directory so reruns never resume earlier output.
    var clear = String("rm -rf ", TMP)
    if (
        external_call["system", Int32](clear.as_c_string_span().ptr())
        != 0
    ):
        raise Error("cannot clear " + TMP)
    mkdir(TMP)
    test_contract_and_dataset()
    test_multiplayer_seats()
    test_selection()
    test_ranking()
    test_imitation_objective()
    test_hybrid_update()
    test_clone_resume()
    print("Teacher and distillation checks passed")
