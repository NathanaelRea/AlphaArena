"""Grouped calls must preserve per-game trajectories, outcomes and errors."""
from std.testing import assert_equal, assert_true
from alphaarena.config import defaults, load_config, override_config
from alphaarena.data import Json, Rng, Frame, mkdir, read_text
from alphaarena.frames import encode_frame
from alphaarena.sim import Sim
from alphaarena.train.actor import Worker
from alphaarena.train.rollout import Batch

comptime OUT = "target/tests/batch-games"


def small(extra: List[String]) -> List[String]:
    """`extra` and a model small enough for a test."""
    var result = extra.copy()
    for item in [
        "model.d_model=16",
        "model.n_heads=2",
        "model.n_layers=1",
        "model.head_hidden=16",
        "train.envs_per_actor=6",
        "train.actor_threads=2",
        "history.enabled=true",
    ]:
        result.append(item)
    return result^


def with_item(items: List[String], item: String) -> List[String]:
    var result = items.copy()
    result.append(item)
    return result^


def frame_bytes(schema: Json, frame: Frame) -> List[UInt8]:
    var data = List[UInt8]()
    encode_frame(schema, frame, data)
    return data^


def fixture(log: String) -> String:
    return String(
        'simulator.command=["python3","tests/batch_games_sim.py","',
        OUT,
        "/",
        log,
        '"]',
    )


def rejected(message: String, error: String) raises:
    assert_true(message in error, error)


def compare_calls(cfg: Json, label: String) raises:
    """Grouped resets, frames and steps against one call per game, on random play with an
    invalid action and games that finish and restart."""
    var envs = 6
    var one = Sim(cfg, envs)
    var many = Sim(cfg, envs)
    var schema = one.schema.copy()
    var settings = Json.obj()
    var rng = Rng(7)
    var ids: List[Int] = [4, 0, 5, 2, 1, 3]
    var seeds = List[Int]()
    for env in ids:
        seeds.append(900 + env)
        one.reset(env, 900 + env, settings)
    many.reset_many(ids, seeds, settings)
    var finished = 0
    var failed = 0
    for turn in range(120):
        var frames = many.frames(ids)
        assert_equal(len(frames), envs)
        var actions = List[Int]()
        for i in range(envs):
            var expected = one.frame(ids[i])
            assert_true(
                frame_bytes(schema, expected) == frame_bytes(schema, frames[i]),
                String(label, ": frame differs at turn ", turn),
            )
            var legal = len(expected.action_id)
            if not legal or (turn == 3 and i == 1):
                actions.append(-1)
            else:
                actions.append(rng.rand(legal))
        var outcomes = many.step_many(ids, actions)
        assert_equal(len(outcomes), envs)
        var again = List[Int]()
        var fresh = List[Int]()
        for i in range(envs):
            var expected = one.step(ids[i], actions[i])
            ref actual = outcomes[i]
            assert_equal(expected.done, actual.done)
            assert_equal(expected.status, actual.status)
            assert_equal(expected.error, actual.error)
            assert_true(
                expected.scores == actual.scores
                and expected.scalars == actual.scalars,
                String(label, ": outcome differs at turn ", turn),
            )
            if expected.done:
                finished += Int(expected.status == 0)
                failed += Int(expected.status == -1)
                if expected.status == -1:
                    assert_true(actual.error != "")
                again.append(ids[i])
                fresh.append(2000 + turn * envs + i)
                one.reset(ids[i], 2000 + turn * envs + i, settings)
        many.reset_many(again, fresh, settings)
    assert_true(
        finished > 0 and failed > 0,
        String(label, ": expected finished and failed games"),
    )
    # A call is rejected whole when its arguments are wrong.
    var error = String()
    try:
        _ = many.step_many([0, 1, 0], [0, 0, 0])
    except e:
        error = String(e)
    rejected("repeated", error)
    try:
        _ = many.frames([0, envs])
    except e:
        error = String(e)
    rejected("out of range", error)
    try:
        many.reset_many([0, 1], [5], settings)
    except e:
        error = String(e)
    rejected("must match", error)
    assert_equal(len(many.frames(List[Int]())), 0)
    assert_equal(len(many.step_many(List[Int](), List[Int]())), 0)


def with_grouping(cfg: Json, on: Bool) -> Json:
    var result = cfg.copy()
    var train = result["train"]
    train.set("batch_games", Json(on))
    result.set("train", train)
    return result^


def same_batch(schema: Json, a: Batch, b: Batch, label: String) raises:
    assert_equal(a.steps, b.steps, String(label, ": steps"))
    assert_equal(a.env_steps, b.env_steps, String(label, ": env steps"))
    assert_equal(a.games, b.games, String(label, ": games"))
    assert_equal(a.truncated, b.truncated, String(label, ": truncated"))
    assert_equal(
        a.bootstrapped, b.bootstrapped, String(label, ": bootstrapped")
    )
    assert_equal(a.errors, b.errors, String(label, ": errors"))
    assert_equal(a.discarded, b.discarded, String(label, ": discarded"))
    assert_equal(a.next_seed, b.next_seed, String(label, ": next seed"))
    assert_true(a.messages == b.messages, String(label, ": messages"))
    assert_equal(
        len(a.trajectories),
        len(b.trajectories),
        String(label, ": trajectories"),
    )
    for i in range(len(a.trajectories)):
        ref x = a.trajectories[i]
        ref y = b.trajectories[i]
        var at = String(label, ": trajectory ", i, " seed ", x.seed)
        assert_equal(x.seed, y.seed, at)
        assert_equal(x.seat, y.seat, at)
        assert_equal(x.players, y.players, at)
        assert_equal(x.opponents, y.opponents, at)
        assert_equal(x.settings.dump(), y.settings.dump(), at)
        assert_equal(x.score, y.score, at)
        assert_true(x.scalars == y.scalars, at)
        assert_equal(x.truncated, y.truncated, at)
        assert_equal(x.bootstrap, y.bootstrap, at)
        assert_equal(len(x.steps), len(y.steps), at)
        for j in range(len(x.steps)):
            ref s = x.steps[j]
            ref t = y.steps[j]
            assert_equal(s.action, t.action, at)
            assert_equal(s.logp, t.logp, at)
            assert_equal(s.value, t.value, at)
            assert_equal(s.version, t.version, at)
            assert_true(
                frame_bytes(schema, s.frame) == frame_bytes(schema, t.frame),
                String(at, " step ", j, " frame"),
            )


def attempt(mut worker: Worker, job: Json, mut error: String) -> Batch:
    try:
        error = ""
        return worker.collect(job)
    except e:
        error = String(e)
        return Batch()


def compare_jobs(
    serial_cfg: Json,
    grouped_cfg: Json,
    name: String,
    target: Int,
    grouped: Bool,
) raises -> Batch:
    """Two jobs in a row, one game at a time and with train.batch_games, from the same weights.
    Returns the first grouped batch."""
    var serial = Worker(with_grouping(serial_cfg, False))
    var batched = Worker(with_grouping(grouped_cfg, True))
    var path = String(OUT, "/", name, ".aa")
    var meta = Json.obj()
    meta.set("version", Json(0))
    serial.policy.save(path, meta)
    var first = Batch()
    for round in range(2):
        var job = Json.parse('{"version":0,"snapshot":"","stride":3}')
        job.set("weights", Json(path))
        job.set("start", Json(1000 + 5000 * round))
        job.set("target", Json(target))
        var expected_error = String()
        var actual_error = String()
        var expected = attempt(serial, job, expected_error)
        var actual = attempt(batched, job, actual_error)
        assert_equal(batched.grouped(), grouped, String(name, ": grouping"))
        assert_true(not serial.grouped(), String(name, ": off by default"))
        assert_equal(expected_error, actual_error, String(name, ": error"))
        same_batch(
            serial.schema, expected, actual, String(name, " job ", round)
        )
        if round == 0:
            first = actual^
    return first^


def calls(log: String, op: Int, mut largest: Int) raises -> Int:
    """How many requests with `op` the fixture simulator logged, and their largest group.
    """
    var count = 0
    largest = 0
    for line in read_text(String(OUT, "/", log)).split("\n"):
        var parts = line.split(" ")
        if len(parts) == 2 and Int(String(parts[0])) == op:
            count += 1
            largest = max(largest, Int(String(parts[1])))
    return count


def test_calls() raises:
    compare_calls(
        Json.parse('{"simulator":{"kind":"mojo","module":"toy"}}'), "toy"
    )
    compare_calls(
        Json.parse(
            '{"simulator":{"kind":"capi","library":"target/release/libaa_deckbuilder.so"}}'
        ),
        "library",
    )
    compare_calls(
        Json.parse(
            '{"simulator":{"kind":"capi","library":"target/release/libaa_deckbuilder.so","frames":"json"}}'
        ),
        "library with JSON frames",
    )
    compare_calls(
        Json.parse(
            '{"simulator":{"kind":"pipe","command":["target/release/deckbuilder-server","--stdio"]}}'
        ),
        "pipe",
    )
    var cfg = override_config(
        defaults(), ["simulator.kind=pipe", fixture("calls.log")]
    )
    compare_calls(cfg, "fixture")


def test_toy() raises:
    var cfg = load_config("configs/toy.toml", small([]))
    var batch = compare_jobs(cfg, cfg, "toy", 160, True)
    assert_true(batch.games > 8 and batch.steps >= 160)
    # Games that start in one round with different settings reset in separate groups.
    var levels = List[String]()
    for t in batch.trajectories:
        if t.settings.dump() not in levels:
            levels.append(t.settings.dump())
    assert_true(len(levels) > 1, "expected several sampled settings")


def test_truncation() raises:
    var bootstrap = override_config(
        defaults(),
        small(
            [
                "simulator.module=toy",
                "train.max_game_steps=2",
                "train.truncation=bootstrap",
            ]
        ),
    )
    var kept = compare_jobs(bootstrap, bootstrap, "bootstrap", 40, True)
    assert_true(kept.bootstrapped > 0 and kept.truncated == 0)
    var some = override_config(
        defaults(), small(["simulator.module=toy", "train.max_game_steps=7"])
    )
    var mixed = compare_jobs(some, some, "discard", 120, True)
    assert_true(mixed.truncated > 0 and mixed.games > 0 and mixed.discarded > 0)
    # Every game cut: both ways stop with the same error.
    var all = override_config(
        defaults(), small(["simulator.module=toy", "train.max_game_steps=2"])
    )
    var worker = Worker(with_grouping(all, True))
    var meta = Json.obj()
    meta.set("version", Json(0))
    worker.policy.save(String(OUT, "/stopped.aa"), meta)
    var job = Json.parse(
        '{"version":0,"snapshot":"","start":1000,"target":24,"stride":1}'
    )
    job.set("weights", Json(String(OUT, "/stopped.aa")))
    var error = String()
    _ = attempt(worker, job, error)
    assert_true("too many discarded games" in error, error)
    _ = compare_jobs(all, all, "stopped", 24, True)


def test_paired_actors() raises:
    """Each half must agree with its own serial job, even across uneven quotas."""
    var cfg = load_config(
        "configs/deckbuilder.toml",
        small(["train.actor_device=cpu", "train.batch_games=true"]),
    )
    var paired = Worker(cfg, paired=True)
    var one = Worker(cfg)
    var path = String(OUT, "/paired.aa")
    var job = Json.parse('{"version":0,"snapshot":"","stride":4}')
    one.policy.save(path, job)
    job.set("weights", Json(path))
    for target in [32, 160, 301]:
        var start = 1000 + target * 50
        job.set("target", Json(target))
        job.set("start", Json(start))
        var both = paired.collect_jobs(job, target - 1)
        assert_equal(len(both), 2)
        for i in range(2):
            job.set("target", Json(target - i))
            job.set("start", Json(start + i))
            var expected = one.collect(job)
            same_batch(one.schema, expected, both[i], String("actor ", i))


def test_library() raises:
    var library = load_config("configs/deckbuilder.toml", small([]))
    var batch = compare_jobs(library, library, "library", 300, True)
    assert_true(batch.games > 0)
    var json = load_config(
        "configs/deckbuilder.toml", small(["simulator.frames=json"])
    )
    _ = compare_jobs(json, json, "library-json", 200, True)
    # The pipe server of the same game gives the library's games.
    var pipe = load_config(
        "configs/deckbuilder.toml",
        small(
            [
                "simulator.kind=pipe",
                'simulator.command=["target/release/deckbuilder-server","--stdio"]',
            ]
        ),
    )
    var piped = compare_jobs(library, pipe, "pipe", 300, True)
    assert_equal(piped.games, batch.games)


def test_pipe_groups() raises:
    """Over a pipe each round sends one RESET per settings value, one ENCODE and one STEP, and a
    failed game is dropped with its message while the others go on."""
    var base = small(["simulator.kind=pipe", "settings.train.level=[0,1]"])
    var serial = override_config(
        defaults(), with_item(base, fixture("serial.log"))
    )
    var grouped = override_config(
        defaults(), with_item(base, fixture("grouped.log"))
    )
    var batch = compare_jobs(serial, grouped, "fixture", 150, True)
    assert_true(batch.errors > 0 and batch.games > 0)
    assert_equal(len(batch.messages), batch.errors)
    assert_true("fixture failure for seed" in batch.messages[0])
    var most = 0
    var steps = calls("grouped.log", 4, most)
    assert_true(most == 6, "steps were not grouped")
    var frames = calls("grouped.log", 5, most)
    assert_true(most == 6, "frames were not grouped")
    assert_equal(steps, frames)
    var resets = calls("grouped.log", 3, most)
    assert_true(most > 1, "resets were not grouped")
    var single = calls("serial.log", 4, most)
    assert_equal(most, 1)
    assert_true(steps * 3 < single, "grouping saved too few calls")
    assert_true(resets < calls("serial.log", 3, most))
    # A truncated game is read once more for its bootstrap value, in a call of its own.
    var cut = with_item(
        with_item(base, "train.max_game_steps=4"), "train.truncation=bootstrap"
    )
    var cut_serial = override_config(
        defaults(), with_item(cut, fixture("cut-serial.log"))
    )
    var cut_grouped = override_config(
        defaults(), with_item(cut, fixture("cut-grouped.log"))
    )
    var kept = compare_jobs(cut_serial, cut_grouped, "fixture-cut", 100, True)
    assert_true(kept.bootstrapped > 0)


def test_reset_overlap() raises:
    # Delayed observations change the order in which games finish. Repeat
    # each schedule on separate connections and compare every trajectory.
    for delay in [1, 4, 100]:
        var options = small(
            [
                "simulator.kind=pipe",
                "settings.train.level=[0,1]",
                String("train.reset_overlap=", delay),
                fixture(String("scheduled-", delay, ".log")),
            ]
        )
        var cfg = with_grouping(override_config(defaults(), options), True)
        var first = Worker(cfg)
        var second = Worker(cfg)
        var path = String(OUT, "/delayed.aa")
        var meta = Json.obj()
        meta.set("version", Json(0))
        first.policy.save(path, meta)
        var job = Json.parse(
            '{"version":0,"snapshot":"","start":1000,"target":200,"stride":1}'
        )
        job.set("weights", Json(path))
        for _ in range(2):
            var a = first.collect(job)
            var b = second.collect(job)
            same_batch(first.schema, a, b, "reset overlap")
            assert_true(a.steps >= 200 and a.games > 0 and a.errors > 0)
            assert_equal(a.next_seed - job["start"].i(), a.games + a.errors)
            job.set("start", Json(a.next_seed))


def test_fallback() raises:
    """Lookahead and delayed multiplayer resets keep one call per game."""
    var hints = override_config(
        load_config("configs/toy.toml", List[String]()),
        small(["hints.lookahead.enabled=true"]),
    )
    var hinted = compare_jobs(hints, hints, "hints", 80, False)
    assert_true(hinted.games > 0 and hinted.hints.kind() == "object")
    var market = load_config("configs/toy_mp.toml", small([]))
    var delayed = override_config(market, ["train.reset_overlap=1"])
    _ = compare_jobs(delayed, delayed, "delayed-multiplayer", 120, False)


def test_multiplayer() raises:
    # A mix of scripted and current seats makes the last reset depend on
    # which earlier environments need a policy decision in that round.
    for name in ["toy_mp", "arena", "hextrade"]:
        var cfg = load_config(
            String("configs/", name, ".toml"),
            small(
                [
                    "history.enabled=false",
                    "selfplay.current=0.2",
                    "selfplay.reference=0.4",
                    "selfplay.random=0.4",
                    "selfplay.snapshot=0.0",
                ]
            ),
        )
        var shared = compare_jobs(cfg, cfg, name, 101, True)
        assert_true(shared.games > 0)


def main() raises:
    mkdir(OUT)
    test_calls()
    test_toy()
    test_truncation()
    test_paired_actors()
    test_library()
    test_pipe_groups()
    test_reset_overlap()
    test_fallback()
    test_multiplayer()
    print("Grouped game checks passed")
