from .batch import Batch
from std.math import isfinite
from std.collections import Dict
from alphaarena.data import Args, Json, Outcome, Rng, now, write_text
from alphaarena.schema import schema_hash
from alphaarena.frames import (
    decode_frame,
    encode_frame,
    frame_from_json,
    validate_frame,
    max_slots,
)
from alphaarena.sim import Sim
from alphaarena.hints import LookaheadHints, cost_summary
from .server import serve


def game_settings(spec: Json, mut rng: Rng) -> Json:
    var result = Json.obj()
    for key in spec.keys():
        var value = spec[key]
        if value.kind() == "array":
            if len(value) > 0:
                result.set(key, value[rng.rand(len(value))])
        else:
            result.set(key, value)
    return result^


def write_optional(path: String, value: Json) raises:
    if path == "-":
        print(value.dump())
    elif path != "":
        write_text(path, value.dump() + "\n")


def check_outcome(outcome: Outcome, players: Int) raises:
    if outcome.status != 0:
        raise Error(String("Unexpected game error: ", outcome.error))
    var sum = Float32(0)
    var winner = Float32(0)
    for seat in range(len(outcome.scores)):
        var score = outcome.scores[seat]
        if (
            not isfinite(score)
            or score < 0
            or score > 1
            or ((seat >= players or not outcome.done) and score != 0)
        ):
            raise Error("Invalid outcome score")
        if score > 0:
            if winner != 0 and abs(score - winner) > 0.00001:
                raise Error("Outcome winners have unequal scores")
            winner = score
        sum += score
    if sum != 0 and abs(sum - 1) > 0.00001:
        raise Error("Outcome scores must sum to zero or one")
    var width = len(outcome.scalars) // len(outcome.scores)
    for i in range(len(outcome.scalars)):
        var value = outcome.scalars[i]
        if not isfinite(value) or (
            (not outcome.done or i >= players * width) and value != 0
        ):
            raise Error("Invalid outcome scalar")


def same_outcome(a: Outcome, b: Outcome) -> Bool:
    return (
        a.done == b.done
        and a.status == b.status
        and a.scores == b.scores
        and a.scalars == b.scalars
        and a.error == b.error
    )


def frame_bytes(mut sim: Sim, env: Int) raises -> List[UInt8]:
    var data = List[UInt8]()
    encode_frame(sim.schema, sim.binary_frame(env), data)
    return data^


struct Distribution(Copyable, Movable):
    var bins: Dict[Int, Int]

    def __init__(out self):
        self.bins = Dict[Int, Int]()

    def add(mut self, value: Int):
        self.bins[value] = self.bins.get(value, 0) + 1

    def histogram(self) raises -> Json:
        var result = Json.obj()
        for key in self.bins.keys():
            result.set(String(key), Json(self.bins[key]))
        return result^


struct CheckCounts(Copyable, Movable):
    var frames: Int
    var json_frames: Int
    var replay_games: Int
    var replay_steps: Int
    var snapshots: Int
    var snapshot_steps: Int
    var snapshot_seconds: Float64
    var actions: Distribution
    var sizes: Distribution
    var lengths: Distribution

    def __init__(out self):
        self.frames = 0
        self.json_frames = 0
        self.replay_games = 0
        self.replay_steps = 0
        self.snapshots = 0
        self.snapshot_steps = 0
        self.snapshot_seconds = 0
        self.actions = Distribution()
        self.sizes = Distribution()
        self.lengths = Distribution()

    def profile(self) raises -> Json:
        var result = Json.obj()
        result.set("actions", self.actions.histogram())
        result.set("frame_bytes", self.sizes.histogram())
        result.set("episode_steps", self.lengths.histogram())
        result.set("snapshot_count", Json(self.snapshots))
        result.set(
            "snapshot_seconds",
            Json(self.snapshot_seconds) if self.snapshots else Json(),
        )
        return result^


def game_players(schema: Json, settings: Json) -> Int:
    if settings.has("players"):
        return settings["players"].i()
    var declared = schema["settings"]
    for i in range(len(declared)):
        if declared[i]["name"].s() == "players":
            return declared[i]["default"].i()
    return schema.path("players.max").i(1)


struct ScoreGroups(Movable):
    var counts: Dict[Int, Int]
    var sums: Dict[Int, List[Float64]]

    def __init__(out self):
        self.counts = Dict[Int, Int]()
        self.sums = Dict[Int, List[Float64]]()

    def add(mut self, outcome: Outcome, players: Int, hero: Int = 0) raises:
        if players not in self.sums:
            self.sums[players] = List[Float64](length=players, fill=0)
            self.counts[players] = 0
        self.counts[players] += 1
        for seat in range(players):
            self.sums[players][seat] += Float64(
                outcome.scores[(seat + hero) % players]
            )

    def means(self, hero_only: Bool = False) raises -> Json:
        var result = Json.obj()
        for players in self.counts.keys():
            var count = self.counts[players]
            if hero_only:
                var score = Json.obj()
                score.set("games", Json(count))
                score.set("mean", Json(self.sums[players][0] / Float64(count)))
                score.set("fair_share", Json(1.0 / Float64(players)))
                result.set(String(players), score)
            else:
                var scores = Json.array()
                for total in self.sums[players]:
                    scores.push(Json(total / Float64(count)))
                result.set(String(players), scores)
        return result^


def check_game(
    mut sim: Sim,
    env: Int,
    seed: Int,
    settings: Json,
    mut rng: Rng,
    max_steps: Int,
    snapshot: Bool,
    bot_seat: Int,
    mut counts: CheckCounts,
) raises -> Outcome:
    var players = game_players(sim.schema, settings)
    sim.reset(env, seed, settings)
    var frames = List[List[UInt8]]()
    var actions = List[Int]()
    var outcomes = List[Outcome]()
    var handle = -1
    for step in range(max_steps):
        var frame = sim.observe(env)
        validate_frame(sim.schema, frame, False, players)
        counts.frames += 1
        var binary = List[UInt8]()
        encode_frame(sim.schema, frame, binary)
        counts.actions.add(len(frame.action_type))
        counts.sizes.add(len(binary))
        if frame_bytes(sim, env) != binary:
            raise Error("binary frames: observations differ")
        if sim.has("json_frames"):
            var encoded = List[UInt8]()
            encode_frame(
                sim.schema,
                frame_from_json(sim.schema, sim.encode_json(env)),
                encoded,
            )
            if encoded != binary:
                raise Error("json_frames: JSON and binary frames differ")
            counts.json_frames += 1
        if snapshot and step == 2:
            var before_snapshot = now()
            handle = sim.snapshot(env)
            counts.snapshot_seconds += now() - before_snapshot
        if sim.has("describe") and step == 0 and sim.describe(env) == "":
            raise Error("describe returned empty text")
        var action = rng.rand(len(frame.action_type))
        if sim.has("reference_bot"):
            var reference = sim.reference(env)
            if reference < 0 or reference >= len(frame.action_type):
                raise Error("Reference bot selected an illegal action")
            if bot_seat == -2 or bot_seat == frame.to_play:
                action = reference
        var outcome = sim.step(env, action)
        check_outcome(outcome, players)
        frames.append(binary^)
        actions.append(action)
        outcomes.append(outcome.copy())
        if outcome.done:
            counts.lengths.add(step + 1)
            validate_frame(sim.schema, sim.binary_frame(env), True, players)
            if sim.has("deterministic_seed"):
                sim.reset(env, seed, settings)
                for i in range(len(actions)):
                    if frame_bytes(sim, env) != frames[i] or not same_outcome(
                        sim.step(env, actions[i]), outcomes[i]
                    ):
                        raise Error("determinism: replay diverged")
                    counts.replay_steps += 1
                counts.replay_games += 1
            if handle >= 0:
                var target = (env + 1) % sim.n_envs
                for _ in range(2):
                    sim.restore(target, handle)
                    for i in range(2, len(actions)):
                        if frame_bytes(sim, target) != frames[
                            i
                        ] or not same_outcome(
                            sim.step(target, actions[i]), outcomes[i]
                        ):
                            sim.release(handle)
                            raise Error("snapshot: continuation diverged")
                        counts.snapshot_steps += 1
                    target = env
                sim.release(handle)
                counts.snapshots += 1
            return outcome^
    if handle >= 0:
        sim.release(handle)
    raise Error(String("Game exceeded ", max_steps, " steps"))


def check(args: Args, cfg: Json) raises -> Int:
    var games = atol(args.get("--games", "200"))
    var envs = atol(args.get("--envs", "0"))
    if envs == 0:
        envs = min(max(1, games), 16)
    var max_steps = atol(args.get("--max-steps", "0"))
    if max_steps == 0:
        max_steps = cfg.path("eval.max_steps").i(1000)
    var snapshot_tests = atol(args.get("--snapshot-tests", "32"))
    var seed = atol(args.get("--seed", "0"))
    if games <= 0 or max_steps <= 0 or snapshot_tests < 0:
        raise Error(
            "Check needs positive game and step counts and a nonnegative"
            " snapshot count"
        )
    var sim = Sim(cfg, envs)
    var rng = Rng(seed)
    var failures = Json.array()
    var games_finished = 0
    var reference_finished = 0
    var wins = Float64(0)
    var random_wins = Float64(0)
    var versus_wins = Float64(0)
    var versus_finished = 0
    var random_scores = ScoreGroups()
    var self_scores = ScoreGroups()
    var versus_scores = ScoreGroups()
    var random_counts = CheckCounts()
    var bot_counts = CheckCounts()
    var versus_counts = CheckCounts()
    var reference_games = min(games, 100) if sim.has("reference_bot") else 0
    var versus_games = (
        reference_games if sim.schema.path("players.max").i(1) > 1 else 0
    )
    for i in range(games + reference_games + versus_games):
        var settings = game_settings(cfg.path("settings.train"), rng)
        var players = max(1, game_players(sim.schema, settings))
        try:
            if i < games:
                var outcome = check_game(
                    sim,
                    i % envs,
                    seed + i,
                    settings,
                    rng,
                    max_steps,
                    i < snapshot_tests and sim.has("snapshot_restore"),
                    -1,
                    random_counts,
                )
                games_finished += 1
                random_wins += Float64(outcome.scores[0])
                random_scores.add(outcome, players)
            elif i < games + reference_games:
                var outcome = check_game(
                    sim,
                    i % envs,
                    seed + i,
                    settings,
                    rng,
                    max_steps,
                    False,
                    -2,
                    bot_counts,
                )
                reference_finished += 1
                wins += Float64(outcome.scores[0])
                self_scores.add(outcome, players)
            else:
                var hero = (i - games - reference_games) % players
                var outcome = check_game(
                    sim,
                    i % envs,
                    seed + i,
                    settings,
                    rng,
                    max_steps,
                    False,
                    hero,
                    versus_counts,
                )
                versus_finished += 1
                versus_wins += Float64(outcome.scores[hero])
                versus_scores.add(outcome, players, hero)
        except error:
            failures.push(Json(String("seed ", seed + i, " ", error)))
            if len(failures) >= 50:
                break
    var error_path = String("ok")
    try:
        var settings = game_settings(cfg.path("settings.train"), rng)
        sim.reset(0, seed, settings)
        if envs > 1:
            sim.reset(1, seed, settings)
        var error = sim.step(0, -1)
        if not error.done or error.status != -1 or error.error == "":
            raise Error(
                "Invalid action did not end its game with status -1 and an"
                " error message"
            )
        if envs > 1 and len(sim.binary_frame(1).action_type) == 0:
            raise Error("Invalid action affected another environment")
    except error:
        error_path = String(error)
        failures.push(Json(error_path))
    var output = Json.obj()
    output.set("ok", Json(len(failures) == 0))
    output.set("error_path", Json(error_path))
    output.set("game", sim.schema["game"])
    output.set("schema_hash", Json(schema_hash(sim.schema)))
    output.set("games", Json(games))
    var random_play = Json.obj()
    random_play.set("finished", Json(games_finished))
    random_play.set("steps", Json(random_counts.frames))
    random_play.set("frames_validated", Json(random_counts.frames))
    random_play.set("binary_parity_frames", Json(random_counts.frames))
    random_play.set("json_parity_frames", Json(random_counts.json_frames))
    random_play.set(
        "win_rate", Json(random_wins / Float64(max(1, games_finished)))
    )
    random_play.set("errors", Json(games - games_finished))
    random_play.set(
        "mean_steps", Json(Float64(random_counts.frames) / Float64(games))
    )
    if versus_games > 0:
        random_play.set("mean_scores", random_scores.means())
    else:
        random_play.set("wins", Json(Int(random_wins)))
        random_play.set("losses", Json(games_finished - Int(random_wins)))
    output.set("random_play", random_play)
    output.set("random_profile", random_counts.profile())
    if reference_games:
        output.set("reference_profile", bot_counts.profile())
    if versus_games:
        output.set("versus_profile", versus_counts.profile())
    if sim.has("deterministic_seed"):
        var determinism = Json.obj()
        determinism.set("games", Json(random_counts.replay_games))
        determinism.set("steps", Json(random_counts.replay_steps))
        output.set("determinism", determinism)
    else:
        output.set(
            "determinism",
            Json(String("skipped: no deterministic_seed capability")),
        )
    if sim.has("snapshot_restore"):
        var snapshot = Json.obj()
        snapshot.set("tests", Json(random_counts.snapshots))
        snapshot.set("steps", Json(random_counts.snapshot_steps))
        output.set("snapshot", snapshot)
    else:
        output.set(
            "snapshot", Json(String("skipped: no snapshot_restore capability"))
        )
    output.set("backend", Json(sim.backend))
    var players = sim.schema["players"]
    if players.kind() == "null":
        players = Json.parse('{"min":1,"max":1}')
    output.set("players", players)
    if sim.has("reference_bot"):
        var reference = Json.obj()
        reference.set("games", Json(reference_finished))
        reference.set("unfinished", Json(reference_games - reference_finished))
        reference.set(
            "win_rate", Json(wins / Float64(max(1, reference_finished)))
        )
        if versus_games > 0:
            var self_play = reference.copy()
            self_play.set("mean_scores", self_scores.means())
            var versus = Json.obj()
            versus.set("games", Json(versus_finished))
            versus.set("unfinished", Json(versus_games - versus_finished))
            versus.set("score", versus_scores.means(True))
            versus.set(
                "win_rate", Json(versus_wins / Float64(max(1, versus_finished)))
            )
            reference.set("self_play", self_play)
            reference.set("vs_random", versus)
        output.set("reference_bot", reference)
    output.set("n_failures", Json(len(failures)))
    output.set("failures", failures)
    print(output.dump())
    if args.get("--json") != "-":
        write_optional(args.get("--json"), output)
    return Int(len(failures) > 0)


def bench(args: Args, var cfg: Json) raises -> Int:
    var envs = atol(args.get("--envs", "64"))
    var seconds = atof(args.get("--seconds", "5.0"))
    if not isfinite(seconds) or seconds <= 0:
        raise Error("Benchmark duration must be finite and positive")
    var seed = atol(args.get("--seed", "0"))
    var hints = args.has("--hints")
    if hints:
        var hint_cfg = cfg["hints"]
        var lookahead = hint_cfg["lookahead"]
        lookahead.set("enabled", Json(True))
        hint_cfg.set("lookahead", lookahead)
        var disabled = Json.array()
        var prior_disabled = hint_cfg["disable_groups"]
        for i in range(len(prior_disabled)):
            if prior_disabled[i].s() != "lookahead":
                disabled.push(prior_disabled[i])
        hint_cfg.set("disable_groups", disabled)
        cfg.set("hints", hint_cfg)
    var sim = Sim(cfg, envs)
    var provider: Optional[LookaheadHints] = None
    if hints:
        provider = LookaheadHints(cfg, sim.schema)
    var rng = Rng(seed)
    var spec = cfg.path("settings.train")
    var batch = Batch(sim, envs)
    var reset_ids = List[Int32](capacity=envs)
    var reset_seeds = List[UInt64](capacity=envs)
    var sampled_settings = False
    for key in spec.keys():
        sampled_settings |= spec[key].kind() == "array"
    if sampled_settings:
        for env in range(envs):
            sim.reset(env, seed + env, game_settings(spec, rng))
    else:
        for env in range(envs):
            reset_seeds.append(UInt64(seed + env))
        batch.reset(sim, batch.ids, reset_seeds, spec)
    seed += envs
    var steps = 0
    var games = 0
    var errors = 0
    var iterations = 0
    var reset_calls = 0
    var api_seconds = Float64(0)
    var hint_backend_seconds = Float64(0)
    sim.timing = True
    var hints_time = Float64(0)
    var start = now()
    while now() - start < seconds:
        var sample_start = now()
        batch.observe(sim)
        api_seconds += now() - sample_start
        for row in range(envs):
            if provider:
                sample_start = now()
                var before = sim.backend_seconds
                var frame = batch.frame(row)
                provider.value().add(sim, Int(batch.ids[row]), frame)
                hints_time += now() - sample_start
                hint_backend_seconds += sim.backend_seconds - before
            batch.actions[row] = Int32(
                rng.rand(Int(batch.frames.action_count[row]))
            )
        sample_start = now()
        batch.step(sim)
        api_seconds += now() - sample_start
        steps += envs
        reset_ids.clear()
        reset_seeds.clear()
        for row in range(envs):
            if batch.outcomes.done[row] != 0:
                games += 1
                errors += Int(batch.outcomes.status[row] == -1)
                if sampled_settings:
                    var settings = game_settings(spec, rng)
                    sample_start = now()
                    sim.reset(Int(batch.ids[row]), seed, settings)
                    api_seconds += now() - sample_start
                    reset_calls += 1
                else:
                    reset_ids.append(batch.ids[row])
                    reset_seeds.append(UInt64(seed))
                seed += 1
        if len(reset_ids) > 0:
            sample_start = now()
            batch.reset(sim, reset_ids, reset_seeds, spec)
            api_seconds += now() - sample_start
            reset_calls += 1 if sim.native else len(reset_ids)
        iterations += 1
    var wall = max(now() - start, 0.000000001)
    var simulator = max(0.0, sim.backend_seconds - hint_backend_seconds)
    var framework = max(0.0, api_seconds - simulator)
    var us = Json.obj()
    var denominator = Float64(max(1, steps))
    us.set("total", Json(1000000.0 * wall / denominator))
    us.set("simulator", Json(1000000.0 * simulator / denominator))
    us.set("framework", Json(1000000.0 * framework / denominator))
    us.set(
        "driver",
        Json(
            1000000.0 * max(0.0, wall - api_seconds - hints_time) / denominator
        ),
    )
    if hints:
        us.set("hints", Json(1000000.0 * hints_time / denominator))
    var output = Json.obj()
    output.set("game", sim.schema["game"])
    output.set("schema_hash", Json(schema_hash(sim.schema)))
    output.set("backend", Json(sim.backend))
    output.set("envs", Json(envs))
    output.set("seconds", Json(wall))
    output.set("iterations", Json(iterations))
    output.set("env_steps", Json(steps))
    output.set("steps_per_second", Json(Float64(steps) / wall))
    output.set("games_finished", Json(games))
    output.set("games_per_second", Json(Float64(games) / wall))
    output.set("errors", Json(errors))
    output.set("mean_game_steps", Json(Float64(steps) / Float64(max(1, games))))
    output.set("us_per_env_step", us)
    var call_time = Json.obj()
    var step_calls = iterations if sim.native else steps
    var observe_calls = (
        iterations if sim.native and not sim.json_frames else steps
    )
    call_time.set("total", Json(1000000.0 * wall / Float64(max(1, step_calls))))
    call_time.set(
        "framework",
        Json(
            1000000.0
            * framework
            / Float64(max(1, step_calls + observe_calls + reset_calls))
        ),
    )
    output.set("us_per_step_call", call_time)
    output.set("framework_share", Json(framework / wall))
    var calls = Json.obj()
    calls.set("step", Json(step_calls))
    calls.set("reset", Json(reset_calls))
    calls.set("observe", Json(observe_calls))
    output.set("calls", calls)
    if provider:
        var costs = cost_summary(provider.value().stats(), Json())
        costs.set("share_of_wall", Json(hints_time / wall))
        output.set("hints", costs)
    print(output.dump())
    if args.get("--json") != "-":
        write_optional(args.get("--json"), output)
    return 0


def sim_command(command: String, args: Args, cfg: Json) raises -> Int:
    if command == "check":
        return check(args, cfg)
    if command == "bench":
        return bench(args, cfg.copy())
    if command == "serve":
        var socket = args.get("--socket")
        var stdio = args.has("--stdio")
        if stdio == (socket != ""):
            raise Error("Specify exactly one of --stdio or --socket PATH")
        serve(cfg, socket, stdio, args.has("--once"))
        return 0
    if command == "schema":
        var sim = Sim(cfg, 1)
        var raw = args.get("--raw")
        if raw == "-":
            print(sim.raw_schema)
        elif raw != "":
            write_text(raw, sim.raw_schema)
        if args.get("--json") != "-":
            print_schema(sim.schema)
        write_optional(args.get("--json"), schema_info(sim.schema))
        return 0
    raise Error(String("Unknown simulator command ", command))


def field_names(items: Json) -> Json:
    var result = Json.array()
    for i in range(len(items)):
        var item = items[i]
        result.push(Json(item["name"].s(item.s())))
    return result^


def schema_info(schema: Json) raises -> Json:
    var result = Json.obj()
    for key in [
        "game",
        "game_version",
        "protocol_version",
        "capabilities",
        "max_actions",
    ]:
        result.set(key, schema[key])
    result.set("hash", Json(schema_hash(schema)))
    result.set(
        "players",
        schema["players"] if schema.has("players") else Json.parse(
            '{"min":1,"max":1}'
        ),
    )
    var entities = Json.obj()
    var entity_types = schema["entity_types"]
    for i in range(len(entity_types)):
        var spec = entity_types[i]
        var summary = Json.obj()
        summary.set("capacity", spec["capacity"])
        summary.set("names", spec["names"])
        summary.set("fields", field_names(spec["fields"]))
        entities.set(spec["name"].s(), summary)
    result.set("entity_types", entities)
    var actions = Json.obj()
    var action_types = schema["action_types"]
    for i in range(len(action_types)):
        var spec = action_types[i]
        var summary = Json.obj()
        summary.set("slots", field_names(spec["slots"]))
        summary.set("names", spec["names"])
        actions.set(spec["name"].s(), summary)
    result.set("action_types", actions)
    var name_lists = Json.obj()
    for key in schema["name_lists"].keys():
        name_lists.set(key, Json(len(schema["name_lists"][key])))
    result.set("name_lists", name_lists)
    var settings = Json.obj()
    var setting_specs = schema["settings"]
    for i in range(len(setting_specs)):
        var spec = setting_specs[i]
        var summary = Json.obj()
        summary.set("kind", spec["kind"])
        summary.set("default", spec["default"])
        settings.set(spec["name"].s(), summary)
    result.set("settings", settings)
    result.set("action_fields", field_names(schema["action_fields"]))
    result.set("outcome_scalars", field_names(schema.path("outcome.scalars")))
    return result^


def labels(items: Json) -> String:
    var names = List[String]()
    for i in range(len(items)):
        names.append(items[i].s())
    return String(", ").join(names)


def print_schema(schema: Json) raises:
    var info = schema_info(schema)
    print(
        schema["game"].s(),
        schema["game_version"].s(),
        String("(protocol ", schema["protocol_version"].i(), ")"),
    )
    print("hash         ", info["hash"].s())
    print("capabilities ", labels(info["capabilities"]))
    print("entity types")
    var types = schema["entity_types"]
    for i in range(len(types)):
        var spec = types[i]
        print(
            String(
                "  ",
                spec["name"].s(),
                " x",
                spec["capacity"].i(),
                "  ",
                labels(field_names(spec["fields"])),
            )
        )
    print(
        String(
            "action types (max ",
            schema["max_actions"].i(),
            " actions, ",
            max_slots(schema),
            " slots)",
        )
    )
    var actions = schema["action_types"]
    for i in range(len(actions)):
        var action = actions[i]
        print(
            String(
                "  ",
                action["name"].s(),
                "(",
                labels(field_names(action["slots"])),
                ")",
            )
        )
    print("action fields  ", labels(info["action_fields"]))
    print("outcome scalars", labels(info["outcome_scalars"]))
