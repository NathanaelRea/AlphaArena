from std.math import log
from std.collections import Dict
from std.sys import num_logical_cores
from max.algorithm import parallelize
from alphaarena.data import (
    Frame,
    Outcome,
    Json,
    Rng,
    now,
    read_text,
    write_text,
    mkdir,
    exists,
)
from alphaarena.sim import Sim, Resets
from alphaarena.sim.outcomes import check_outcome
from alphaarena.model import (
    Net,
    FramePointer,
    frame_pointer,
    checkpoint_shape,
    prediction_device,
)
from alphaarena.hints import LookaheadHints, lookahead_on, model_schema
from alphaarena.plan import Planner, is_planner
from alphaarena.features import (
    HistoryTracker,
    assistance_mismatches,
    history_on,
)
from .intervention import Intervention
from .forest import Forest
from .statistics import Samples, wilson


def parent_dir(path: String) -> String:
    var parts = path.split("/")
    if len(parts) < 2:
        return "."
    var answer = String(parts[0])
    for i in range(1, len(parts) - 1):
        answer += String("/", parts[i])
    if not answer:
        return "/"
    return answer


def write_output(path: String, text: String) raises:
    mkdir(parent_dir(path))
    write_text(path, text)


def capability(schema: Json, name: String) -> Bool:
    var capabilities = schema["capabilities"]
    for i in range(len(capabilities)):
        if capabilities[i].s() == name:
            return True
    return False


def sample_settings(spec: Json, seed: Int) raises -> Json:
    var rng = Rng(seed ^ 0x5EEDE7A1)
    var out = Json.obj()
    for key in spec.keys():
        var value = spec[key]
        if value.kind() == "array":
            if not len(value):
                raise Error(String("empty settings choices for ", key))
            value = value[rng.rand(len(value))]
        out.set(key, value)
    return out^


def setting_overrides(cfg: Json, values: List[String]) raises -> Json:
    var result = cfg.path("settings.eval")
    if result.kind() != "object":
        result = Json.obj()
    for arg in values:
        var parts = arg.split("=", 1)
        if len(parts) != 2:
            raise Error("settings require KEY=VALUE")
        var value: Json
        try:
            value = Json.parse(String(parts[1]))
        except:
            value = Json(String(parts[1]))
        result.set(String(parts[0]), value)
    return result^


def players_of(schema: Json, settings: Json) raises -> Int:
    var rules = schema["settings"]
    var minimum = schema.path("players.min").i(1)
    var maximum = schema.path("players.max").i(1)
    var players = minimum
    for i in range(len(rules)):
        if rules[i]["name"].s() == "players":
            players = rules[i]["default"].i(minimum)
    players = settings["players"].i(players)
    if players < minimum or players > maximum:
        raise Error(String("invalid player count ", players))
    return players


def load_seed_file(path: String) raises -> List[Int]:
    var source = read_text(path)
    var out = List[Int]()
    var array: Json
    try:
        array = Json.parse(source)
    except:
        for line in source.split():
            out.append(Int(String(line)))
        return out^
    if array.kind() == "object":
        array = array["seeds"]
    if array.kind() != "array":
        # A one-line seed file is also a JSON integer.
        if array.kind() == "int":
            out.append(array.i())
            return out^
        raise Error(
            "seed file requires an array or whitespace-separated integers"
        )
    for i in range(len(array)):
        if array[i].kind() != "int":
            raise Error("seed file contains a noninteger seed")
        out.append(array[i].i())
    return out^


def seed_split(spec: String) -> String:
    if spec == "test":
        return "test"
    if spec == "" or spec == "held-out":
        return "validation"
    try:
        _ = Int(spec)
        return "validation"
    except:
        return "custom"


def seed_range(start: Int, count: Int) -> List[Int]:
    var seeds = List[Int]()
    for i in range(count):
        seeds.append(start + i)
    return seeds^


def check_non_test_seeds(cfg: Json, seeds: List[Int]) raises:
    var config = cfg["seeds"]
    var first_test = config["test_start"].i()
    var test_count = config["test_count"].i()
    var train_start = config["train_start"].i()
    for seed in seeds:
        if seed >= train_start:
            raise Error("evaluation seeds overlap the training range")
        if seed >= first_test and seed - first_test < test_count:
            raise Error("evaluation seeds overlap the reserved test seed range")


def seeds_arg(
    cfg: Json, spec: String, config_path: String = ""
) raises -> List[Int]:
    var config = cfg["seeds"]
    var start = config["eval_start"].i()
    var count = config["eval_count"].i()
    var train_start = config["train_start"].i()
    var first_test = config["test_start"].i()
    var test_count = config["test_count"].i()
    if test_count < 0 or (
        test_count > 0 and first_test + test_count > train_start
    ):
        raise Error("invalid reserved test seed range")
    var path = config["eval_file"].s()
    var pool = seed_range(start, count)
    if path:
        var relative_to = config_path if config_path else cfg[
            "_config_path"
        ].s()
        if not exists(path) and relative_to and not path.startswith("/"):
            path = String(parent_dir(relative_to), "/", path)
        pool = load_seed_file(path)
    check_non_test_seeds(cfg, pool)
    var split = seed_split(spec)
    if split == "test":
        if not test_count:
            raise Error("reserved test seeds are disabled")
        return seed_range(first_test, test_count)
    if split == "custom":
        var custom = load_seed_file(spec)
        check_non_test_seeds(cfg, custom)
        return custom^
    if spec and spec != "held-out":
        var requested = Int(spec)
        if requested < 0:
            raise Error("requested held-out seed count must be nonnegative")
        if not path:
            pool = seed_range(start, requested)
            check_non_test_seeds(cfg, pool)
        elif requested < len(pool):
            var limited = List[Int](pool[:requested])
            pool = limited^
    return pool^


struct Player(Movable):
    var name: String
    var intervention: Json
    var forced: Int
    var net: Optional[Net]
    var forest: Optional[Forest]
    var cfg: Json
    var greedy: Bool
    var use_ema: Bool
    var checkpoint: String
    var temperature: Float64
    var repeat_penalty: Float64
    var repeat_column: Int
    var hints: Optional[LookaheadHints]
    var metadata: Json
    var rng: Rng
    # A search player (`rollout`, `beam`, `mcts`, optionally `:CONTINUATION`); see docs/planning.md.
    var planner: Optional[Planner]
    var latency_ms: List[Float64]
    var latency_batch: Int
    # Native public history per environment (history.enabled).
    var history: HistoryTracker
    # Train/eval assistance differences against the checkpoint's training config.
    var mismatches: Json

    def __init__(
        out self,
        name: String,
        schema: Json,
        cfg: Json,
        sample: Bool = False,
        raw: Bool = False,
        temperature: Float64 = 1.0,
        device: String = "",
        batched: Bool = False,
    ) raises:
        self.intervention = Json()
        self.forced = -1
        self.name = name
        self.net = None
        self.forest = None
        self.cfg = cfg.copy()
        self.greedy = not sample and cfg.path("eval.greedy").b(True)
        self.use_ema = not raw and cfg.path("eval.use_ema").b(True)
        self.checkpoint = ""
        self.temperature = temperature
        self.repeat_penalty = cfg.path("eval.repeat_penalty").f()
        self.repeat_column = -1
        self.hints = None
        if self.repeat_penalty != 0:
            var fields = schema["action_fields"]
            for j in range(len(fields)):
                if (
                    fields[j]["name"].s() == "repeats"
                    and not fields[j]["privileged"].b()
                ):
                    self.repeat_column = j
        self.metadata = Json.obj()
        self.rng = Rng(0)
        self.latency_ms = List[Float64]()
        self.latency_batch = 1
        self.history = HistoryTracker(cfg, schema)
        self.mismatches = Json.array()
        self.planner = None
        if name == "reference" and not capability(schema, "reference_bot"):
            raise Error("simulator has no reference bot")
        if is_planner(name):
            self.planner = Planner(name, schema, cfg, device)
        elif name.startswith("forest:"):
            if not self.greedy and temperature != 1.0:
                raise Error("forest sampling uses unscaled vote fractions")
            self.checkpoint = String(name.split(":", 1)[1])
            self.forest = Forest(self.checkpoint, schema)
        elif name != "random" and name != "reference":
            var path = String(name)
            if exists(String(name, "/checkpoints/latest.aa")):
                path = String(name, "/checkpoints/latest.aa")
            var requested = device if device else cfg.path("eval.device").s(
                "auto"
            )
            var net = Net(
                model_schema(schema, cfg),
                checkpoint_shape(path, cfg),
                requested if batched else prediction_device(requested),
            )
            self.metadata = net.load(path, self.use_ema)
            if lookahead_on(cfg):
                self.hints = LookaheadHints(cfg, schema)
            if (
                self.metadata["game"].s(schema["game"].s())
                != schema["game"].s()
            ):
                raise Error("checkpoint was trained for a different game")
            self.checkpoint = path
            self.net = net^
            if self.metadata["config"].kind() == "object":
                self.mismatches = assistance_mismatches(
                    self.metadata["config"], cfg, schema
                )
            if temperature <= 0.0:
                raise Error("temperature must be positive")

    def describe(self) -> Json:
        if self.planner:
            return self.planner.value().describe()
        var out = Json.obj()
        if self.net:
            out.set("player", Json("model"))
            out.set("checkpoint", Json(self.checkpoint))
            out.set("greedy", Json(self.greedy))
            out.set("version", self.metadata["version"])
            out.set("ema", Json(self.use_ema))
            out.set("assistance_mismatches", self.mismatches)
            out.set(
                "temperature",
                Json(self.temperature) if not self.greedy else Json(),
            )
        else:
            out.set("player", Json(self.name))
        return out^

    def parameters(self) -> Json:
        """Scalar weight count of a model player, or null for built-in players."""
        if not self.net:
            return Json()
        var total = 0
        ref params = self.net.value().params
        for i in range(len(params)):
            total += len(params[i].value)
        return Json(total)

    def timed_act(mut self, mut sim: Sim, env: Int) raises -> Int:
        """Run act, including any search it performs, and record its latency.
        """
        var start = now()
        var action = self.act(sim, env)
        self.latency_ms.append((now() - start) * 1000.0)
        return action

    def latency(self) -> Json:
        """Decision latency and largest inference batch. A GPU decision pays the
        full latency of its batch, without dividing by the number of games.
        """
        var out = Json.obj()
        var count = len(self.latency_ms)
        out.set("latency_batch", Json(self.latency_batch))
        out.set("latency_samples", Json(count))
        if not count:
            out.set("latency_ms", Json())
            out.set("p95_ms", Json())
            return out^
        var sorted = self.latency_ms.copy()
        sort(sorted)
        var total = 0.0
        for value in sorted:
            total += value
        var rank = (95 * count + 99) // 100
        out.set("latency_ms", Json(total / Float64(count)))
        out.set("p95_ms", Json(sorted[max(rank, 1) - 1]))
        return out^

    def act(mut self, mut sim: Sim, env: Int) raises -> Int:
        if self.planner:
            self.planner.value().rng = self.rng.copy()
            var planned = self.planner.value().act(sim, env)
            self.rng = self.planner.value().rng.copy()
            return planned
        if self.name == "reference":
            return sim.reference(env)
        var frame = sim.frame(env)
        if not len(frame.action_id):
            raise Error("no legal actions")
        if self.name == "random":
            return self.rng.rand(len(frame.action_id))
        if self.forest:
            if self.forced >= 0:
                return self.forced
            var votes = self.forest.value().policy(frame)
            var winner = 0
            var remaining = Float64(1) if self.greedy else self.rng.uniform()
            for k in range(len(votes)):
                if votes[k] > votes[winner]:
                    winner = k
                remaining -= votes[k]
                if not self.greedy and remaining < 0:
                    return k
            return winner
        self.inputs(sim, env, frame)
        var logits = [Float32(0)] if len(
            frame.action_id
        ) == 1 else self.net.value().predict_policy(frame)
        return self.choose(env, frame, logits)

    def choose(
        mut self, env: Int, frame: Frame, logits: List[Float32]
    ) raises -> Int:
        var penalty = self.repeat_penalty
        var width = len(frame.action_fields) // len(frame.action_id)
        var column = self.repeat_column
        if self.history.enabled() and self.history.spec.repeats:
            column = width - 1  # aa_repeats, the native history's count
        if penalty != 0.0 and column < 0:
            raise Error(
                "eval.repeat_penalty needs a public repeats action field"
            )
        var result = self.rank(frame, logits, width, column)
        var best = result[0]
        # Close greedy decisions can flip when a GPU reduction rounds
        # differently. Recheck these logits using the CPU's accumulation order.
        if (
            self.greedy
            and self.forced < 0
            and self.net.value().gpu
            and result[1] <= 1e-6
        ):
            var cpu = self.net.value().predict_policy(frame)
            best = self.rank(frame, cpu, width, column)[0]
        if self.forced >= 0:
            best = self.forced
        self.history.record(env, frame, best)
        return best

    def rank(
        mut self, frame: Frame, logits: List[Float32], width: Int, column: Int
    ) -> Tuple[Int, Float64]:
        var penalty = self.repeat_penalty
        var best = 0
        var highest = -1.0e300
        var second = highest
        for i in range(len(logits)):
            var value = Float64(logits[i])
            if column >= 0 and penalty != 0.0:
                value -= penalty * Float64(
                    frame.action_fields[i * width + column]
                )
            if not self.greedy:
                value = value / self.temperature - log(
                    -log(max(1e-15, self.rng.uniform()))
                )
            if value > highest:
                best = i
                second = highest
                highest = value
            elif value > second:
                second = value
        return (best, (highest - second) / max(1.0, abs(highest)))

    def inputs(mut self, mut sim: Sim, env: Int, mut frame: Frame) raises:
        """Turn a raw frame of `env` into this model's input: lookahead hints, then the
        native history of the current game (`sim.generation` marks game boundaries).
        """
        if self.hints:
            self.hints.value().add(sim, env, frame)
        if self.history.enabled():
            self.history.sync(env, sim.generation(env), 1)
            self.history.augment(env, frame)


def default_opponent(schema: Json) -> String:
    return "reference" if capability(schema, "reference_bot") else "random"


struct EvalGame(Copyable, Movable):
    var seed: Int
    var settings: Json
    var count: Int
    var seat: Int
    var steps: Int
    var rng: Rng
    var opponent_rng: Rng
    var actions: Json
    var outcome: Outcome
    var record_actions: Bool
    var intervention: Intervention

    def __init__(
        out self,
        schema: Json,
        player: Player,
        seed: Int,
        settings: Json,
        requested_seat: Int,
        record_actions: Bool,
    ) raises:
        self.count = players_of(schema, settings)
        self.seat = requested_seat if requested_seat >= 0 else seed % self.count
        if self.seat < 0 or self.seat >= self.count:
            raise Error(
                String(
                    "invalid seat ", self.seat, " for ", self.count, " players"
                )
            )
        if (
            player.cfg.path("eval.repeat_penalty").f() != 0.0
            and not history_on(player.cfg)
            and schema["game"].s() == "klondike"
            and settings["memory"].i() != 1
        ):
            raise Error(
                "eval.repeat_penalty requires settings.eval.memory=1 for"
                " Solitaire"
            )
        self.seed = seed
        self.settings = settings.copy()
        self.steps = 0
        self.rng = Rng(seed)
        self.opponent_rng = Rng(seed ^ 0x75EA9)
        self.actions = Json.array()
        self.outcome = Outcome()
        self.intervention = Intervention(player.intervention, seed)
        self.record_actions = record_actions

    def finished(self, max_steps: Int) -> Bool:
        return self.outcome.done or self.steps >= max_steps

    def advance(
        mut self,
        mut sim: Sim,
        env: Int,
        mut player: Player,
        mut opponent: Optional[Player],
    ) raises:
        var action: Int
        if self.count == 1 or sim.frame(env).to_play == self.seat:
            player.rng = self.rng.copy()
            if player.intervention.kind() == "object":
                player.forced = self.intervention.override(sim, env, self.steps)
            action = player.timed_act(sim, env)
            if player.forced >= 0:
                action = player.forced
                player.forced = -1
            self.rng = player.rng.copy()
        else:
            action = self.opponent_action(sim, env, opponent.value())
        var outcome = sim.step(env, action)
        self.accept(sim.schema, action, outcome^)

    def opponent_action(
        mut self, mut sim: Sim, env: Int, mut opponent: Player
    ) raises -> Int:
        opponent.rng = self.opponent_rng.copy()
        var action = opponent.act(sim, env)
        self.opponent_rng = opponent.rng.copy()
        return action

    def accept(
        mut self, schema: Json, action: Int, var outcome: Outcome
    ) raises:
        if self.record_actions:
            self.actions.push(Json(action))
        self.outcome = outcome^
        if self.outcome.done and schema.path("outcome.scoring").s() == "shared":
            check_outcome(self.outcome, self.count, True)
        self.steps += 1

    def result(
        self, schema: Json, opponent: Optional[Player], max_steps: Int
    ) -> Json:
        var score = 0.0
        var result = -1
        var scores = Json.array()
        var scalars = Json.obj()
        var error = String()
        if not self.outcome.done:
            error = String("cut off after ", max_steps, " steps")
        elif self.outcome.status < 0:
            error = (
                self.outcome.error if self.outcome.error else "unknown simulator error"
            )
        else:
            score = Float64(self.outcome.scores[self.seat])
            result = Int(score >= 1.0)
            for j in range(self.count):
                scores.push(Json(Float64(self.outcome.scores[j])))
            var names = schema.path("outcome.scalars")
            for j in range(len(names)):
                var index = self.seat * len(names) + j
                if index < len(self.outcome.scalars):
                    scalars.set(
                        names[j]["name"].s(),
                        Json(Float64(self.outcome.scalars[index])),
                    )
        var row = Json.obj()
        if self.intervention.moves:
            row.set("intervention", self.intervention.report())
        if schema.path("outcome.scoring").s() == "shared":
            row.set("shared", Json(True))
        row.set("seed", Json(self.seed))
        row.set("settings", self.settings)
        row.set("win", Json(result == 1))
        row.set("result", Json(result))
        row.set("steps", Json(self.steps))
        row.set("scalars", scalars)
        row.set("error", Json(error) if error else Json())
        row.set("seat", Json(self.seat))
        row.set("players", Json(self.count))
        row.set(
            "opponent",
            Json(opponent.value().name) if self.count > 1 else Json(""),
        )
        row.set("score", Json(score))
        row.set("scores", scores)
        if self.record_actions:
            row.set("actions", self.actions)
        return row^


@fieldwise_init
struct Decision(Movable):
    var row: Int
    var source: Int
    var frame: Frame
    var forced: Int
    var seconds: Float64
    var inference: Float64
    var logits: List[Float32]
    var error: String


def predict_round(
    mut player: Player,
    mut turns: List[Decision],
    queries: List[Int],
    threads: Int,
) raises:
    """Only read-only model calls run in parallel."""
    ref net = player.net.value()
    if net.gpu:
        # Keep the owning frames in turns until all the sub-batches finish.
        var frames = List[FramePointer](capacity=len(queries))
        for i in range(len(queries)):
            frames.append(frame_pointer(turns[queries[i]].frame))
        var first = 0
        while first < len(queries):
            var start = now()
            var end = net.batch_end(frames, first, policy_only=True)
            var part = List[FramePointer](frames[first:end])
            var batch = net.forward_batch(
                part, False, threads, policy_only=True
            )
            var elapsed = now() - start
            player.latency_batch = max(player.latency_batch, end - first)
            for i in range(first, end):
                turns[queries[i]].logits = batch.logits[i - first].copy()
                turns[queries[i]].inference = elapsed
            first = end
        return

    def work(i: Int) {ref net, ref queries, mut turns}:
        ref turn = turns[queries[i]]
        var start = now()
        try:
            turn.logits = net.predict_policy(turn.frame)
        except error:
            turn.error = String(error)
        turn.inference = now() - start

    if len(queries) > 1 and threads > 1:
        parallelize(work, len(queries), min(len(queries), threads))
    elif len(queries):
        for i in range(len(queries)):
            work(i)


def advance_round(
    mut sim: Sim,
    mut player: Player,
    mut opponent: Optional[Player],
    mut games: List[EvalGame],
    indices: List[Int],
    max_steps: Int,
    threads: Int,
) raises:
    """Read, decide and step in environment order, with one call per simulator operation.
    """
    var ids = List[Int](capacity=len(games))
    for env in range(len(games)):
        if indices[env] >= 0 and not games[env].finished(max_steps):
            ids.append(env)
    if not len(ids):
        return
    # Fast path for single-player reference evaluation without interventions:
    # skip frame encoding/decoding completely and batch reference + step calls.
    if (
        player.name == "reference"
        and games[ids[0]].count == 1
        and player.intervention.kind() != "object"
    ):
        var started = now()
        var chosen = sim.references(ids)
        var per_env_ms = (now() - started) * 1000.0 / Float64(len(ids))
        for _ in range(len(ids)):
            player.latency_ms.append(per_env_ms)
        var outcomes = sim.step_many(ids, chosen)
        outcomes.reverse()
        for row in range(len(ids)):
            games[ids[row]].accept(sim.schema, chosen[row], outcomes.pop())
        return
    var started = now()
    var frames = sim.frames(ids)
    var frame_seconds = (now() - started) / Float64(len(ids))
    var actions = List[Int](length=len(ids), fill=0)
    var refs = List[Int]()
    var ref_rows = List[Int]()
    var ref_is_player = List[Bool]()
    var turns = List[Decision](capacity=len(ids))
    var queries = List[Int](capacity=len(ids))
    var seen = Dict[List[Int], Int]()
    frames.reverse()
    for row in range(len(ids)):
        var env = ids[row]
        ref game = games[env]
        var frame = frames.pop()
        if game.count > 1 and frame.to_play != game.seat:
            ref other = opponent.value()
            if other.name == "reference":
                refs.append(env)
                ref_rows.append(row)
                ref_is_player.append(False)
            elif other.name == "random":
                if not len(frame.action_id):
                    raise Error("no legal actions")
                actions[row] = game.opponent_rng.rand(len(frame.action_id))
            else:
                actions[row] = game.opponent_action(sim, env, other)
            continue
        var start = now()
        var forced = -1
        if player.intervention.kind() == "object":
            forced = game.intervention.override(sim, env, game.steps)
        if player.name == "reference":
            if forced >= 0:
                actions[row] = forced
                player.latency_ms.append((frame_seconds + (now() - start)) * 1000)
            else:
                refs.append(env)
                ref_rows.append(row)
                ref_is_player.append(True)
            continue
        if not len(frame.action_id):
            raise Error("no legal actions")
        if player.name == "random":
            var act = forced if forced >= 0 else game.rng.rand(len(frame.action_id))
            actions[row] = act
            player.latency_ms.append((frame_seconds + (now() - start)) * 1000)
            continue
        if player.forest:
            if forced >= 0:
                actions[row] = forced
            else:
                var votes = player.forest.value().policy(frame)
                var winner = 0
                var remaining = Float64(1) if player.greedy else game.rng.uniform()
                var picked = -1
                for k in range(len(votes)):
                    if votes[k] > votes[winner]:
                        winner = k
                    remaining -= votes[k]
                    if not player.greedy and remaining < 0:
                        picked = k
                        break
                actions[row] = picked if picked >= 0 else winner
            player.latency_ms.append((frame_seconds + (now() - start)) * 1000)
            continue
        player.inputs(sim, env, frame)
        var source = len(turns)
        var logits = List[Float32]()
        if len(frame.action_id) == 1:
            # Still consume the usual sampling draw and update history.
            logits.append(0)
        else:
            ref net = player.net.value()
            if net.d <= 64 and net.group_type < 0 and len(ids) >= 4:
                var key = net.policy_key(frame)
                source = seen.get(key, len(turns))
                if source == len(turns):
                    seen[key^] = source
            if source == len(turns):
                queries.append(source)
        var elapsed = frame_seconds + (now() - start)
        turns.append(
            Decision(
                row,
                source,
                frame^,
                forced,
                elapsed,
                0,
                logits^,
                String(),
            )
        )
    if len(refs):
        var ref_start = now()
        var chosen = sim.references(refs)
        var ref_ms = (now() - ref_start) * 1000.0 / Float64(len(refs))
        for i in range(len(refs)):
            actions[ref_rows[i]] = chosen[i]
            if ref_is_player[i]:
                player.latency_ms.append(frame_seconds * 1000.0 + ref_ms)
    if len(queries):
        predict_round(player, turns, queries, threads)
    for i in range(len(turns)):
        ref turn = turns[i]
        if turn.error:
            raise Error(turn.error)
        var env = ids[turn.row]
        player.rng = games[env].rng.copy()
        player.forced = turn.forced
        var start = now()
        ref prediction = turns[turn.source]
        actions[turn.row] = player.choose(env, turn.frame, prediction.logits)
        player.latency_ms.append(
            (turn.seconds + prediction.inference + (now() - start)) * 1000
        )
        player.forced = -1
        games[env].rng = player.rng.copy()
    var outcomes = sim.step_many(ids, actions)
    outcomes.reverse()
    for row in range(len(ids)):
        games[ids[row]].accept(sim.schema, actions[row], outcomes.pop())


def play_one(
    mut sim: Sim,
    mut player: Player,
    mut opponent: Optional[Player],
    seed: Int,
    settings: Json,
    requested_seat: Int,
    max_steps: Int,
    env: Int = 0,
    record_actions: Bool = False,
) raises -> Json:
    var game = EvalGame(
        sim.schema, player, seed, settings, requested_seat, record_actions
    )
    sim.reset(env, seed, settings)
    while not game.finished(max_steps):
        game.advance(sim, env, player, opponent)
    return game.result(sim.schema, opponent, max_steps)


def play_many(
    mut sim: Sim,
    mut player: Player,
    mut opponent: Optional[Player],
    seeds: List[Int],
    settings: Json,
    seat: Int,
    max_steps: Int,
    record_actions: Bool = False,
    max_threads: Int = 0,
) raises -> List[Json]:
    var selected = List[Json](capacity=len(seeds))
    for seed in seeds:
        selected.append(sample_settings(settings, seed))
    return play_schedule(
        sim,
        player,
        opponent,
        seeds,
        selected,
        List[Int](length=len(seeds), fill=seat),
        max_steps,
        record_actions,
        max_threads,
    )


def play_schedule(
    mut sim: Sim,
    mut player: Player,
    mut opponent: Optional[Player],
    seeds: List[Int],
    settings: List[Json],
    seats: List[Int],
    max_steps: Int,
    record_actions: Bool = False,
    max_threads: Int = 0,
) raises -> List[Json]:
    """Run preselected seats and settings, including schedules supplied by a recorded opponent.
    """
    if len(settings) != len(seeds) or len(seats) != len(seeds):
        raise Error("expected one seat and settings object per evaluation seed")
    var games = List[EvalGame]()
    var indices = List[Int]()
    var result = List[Json](length=len(seeds), fill=Json())
    var next = min(sim.n_envs, len(seeds))
    var resets = Resets()
    for i in range(next):
        games.append(
            EvalGame(
                sim.schema,
                player,
                seeds[i],
                settings[i],
                seats[i],
                record_actions,
            )
        )
        resets.add(i, seeds[i], settings[i])
        indices.append(i)
    var remaining = len(seeds)
    var concurrent = (
        (
            Bool(player.net)
            or Bool(player.forest)
            or player.name == "reference"
            or player.name == "random"
        )
        and not player.planner
        and len(games) > 1
    )
    var threads = max_threads if max_threads > 0 else num_logical_cores()
    while remaining:
        resets.apply(sim)
        if concurrent:
            advance_round(
                sim, player, opponent, games, indices, max_steps, threads
            )
        for env in range(len(games)):
            var i = indices[env]
            if i < 0:
                continue
            if not concurrent and not games[env].finished(max_steps):
                games[env].advance(sim, env, player, opponent)
            if games[env].finished(max_steps):
                result[i] = games[env].result(sim.schema, opponent, max_steps)
                remaining -= 1
                indices[env] = -1
                if next < len(seeds):
                    games[env] = EvalGame(
                        sim.schema,
                        player,
                        seeds[next],
                        settings[next],
                        seats[next],
                        record_actions,
                    )
                    resets.add(env, seeds[next], settings[next])
                    indices[env] = next
                    next += 1
    return result^


def interval(lo: Float64, hi: Float64) -> Json:
    var result = Json.array()
    result.push(Json(lo))
    result.push(Json(hi))
    return result^


def rates(rows: List[Json]) -> Json:
    var wins = 0
    var score = Samples()
    for row in rows:
        wins += Int(row["win"].b())
        score.add(row["score"].f())
    var result = Json.obj()
    result.set("games", Json(len(rows)))
    result.set("wins", Json(wins))
    result.set(
        "win_rate",
        Json(Float64(wins) / Float64(len(rows))) if len(rows) else Json(),
    )
    result.set("score", Json(score.mean) if len(rows) else Json())
    return result^


def summarize(rows: List[Json]) -> Json:
    var result = rates(rows)
    var ci = wilson(result["wins"].i(), len(rows))
    result.set("ci95", interval(ci[0], ci[1]))
    var scores = Samples()
    var steps = Samples()
    var fair = Samples()
    var sums = Dict[String, Samples]()
    var by_settings = Dict[String, List[Json]]()
    var by_seat = Dict[String, List[Json]]()
    var multi = False
    for row in rows:
        scores.add(row["score"].f())
        var players = row["players"].i(1)
        fair.add(1.0 / Float64(players))
        multi = multi or players > 1
        var round_settings = row["settings"]
        var setting_key = String()
        for key in round_settings.keys():
            if setting_key:
                setting_key += ","
            var val = round_settings[key]
            setting_key += String(key, "=", val.s(val.dump()))
        var seat_key = String("seat ", row["seat"].i(), " of ", players)
        if setting_key not in by_settings:
            by_settings[setting_key] = List[Json]()
        if seat_key not in by_seat:
            by_seat[seat_key] = List[Json]()
        try:
            by_settings[setting_key].append(row.copy())
            by_seat[seat_key].append(row.copy())
        except:
            pass
        if row["result"].i() >= 0:
            steps.add(row["steps"].f())
            var values = row["scalars"]
            for key in values.keys():
                if key not in sums:
                    sums[key] = Samples()
                try:
                    sums[key].add(values[key].f())
                except:
                    pass
    var scalar_means = Json.obj()
    for entry in sums.items():
        scalar_means.set(entry.key, Json(entry.value.mean))
    var score_ci = scores.interval()
    var missing = Json.array()
    missing.push(Json())
    missing.push(Json())
    result.set(
        "score_ci95",
        interval(score_ci[0], score_ci[1]) if len(rows) else missing.copy(),
    )
    result.set("fair_share", Json(fair.mean) if len(rows) and not rows[0]["shared"].b() else Json())
    result.set("errors", Json(len(rows) - steps.count))
    result.set("mean_steps", Json(steps.mean) if steps.count else Json())
    result.set("scalars", scalar_means)
    if len(by_settings) > 1:
        var groups = Json.obj()
        for entry in by_settings.items():
            groups.set(entry.key, rates(entry.value))
        result.set("by_settings", groups)
    if multi:
        var groups = Json.obj()
        for entry in by_seat.items():
            groups.set(entry.key, rates(entry.value))
        result.set("by_seat", groups)
    return result^


def csv_escape(value: String) -> String:
    return String('"', value.replace('"', '""'), '"')


def write_csv(path: String, rows: List[Json], schema: Json) raises:
    var text = String(
        "seed,settings,seat,players,opponent,win,result,score,steps"
    )
    var count = schema.path("players.max").i(1)
    var scalars = schema.path("outcome.scalars")
    for i in range(count):
        text += String(",score_", i)
    for i in range(len(scalars)):
        text += String(",", csv_escape(scalars[i]["name"].s()))
    text += ",error\n"
    for row in rows:
        text += String(
            row["seed"].i(),
            ",",
            csv_escape(row["settings"].dump()),
            ",",
            row["seat"].i(),
            ",",
            row["players"].i(),
            ",",
            csv_escape(row["opponent"].s()),
            ",",
            Int(row["win"].b()),
            ",",
            row["result"].i(),
            ",",
            row["score"].f(),
            ",",
            row["steps"].i(),
        )
        var scores = row["scores"]
        for i in range(count):
            text += String(",")
            if i < len(scores):
                text += scores[i].dump()
        for i in range(len(scalars)):
            text += String(",", row["scalars"][scalars[i]["name"].s()].f())
        text += String(",", csv_escape(row["error"].s()), "\n")
    write_output(path, text)


def read_csv(path: String) raises -> List[Json]:
    var records = List[List[String]]()
    var fields = List[String]()
    var field = String()
    var quoted = False
    var source = read_text(path)
    var chars = source.as_bytes()
    var i = 0
    while i < len(chars):
        var byte = chars[i]
        if byte == 34:
            if quoted and i + 1 < len(chars) and chars[i + 1] == 34:
                field += '"'
                i += 1
            else:
                quoted = not quoted
        elif not quoted and (byte == 44 or byte == 10):
            fields.append(field^)
            field = String()
            if byte == 10:
                records.append(fields^)
                fields = List[String]()
        elif quoted or byte != 13:
            field += source[byte = i : i + 1]
        i += 1
    if quoted:
        raise Error("unterminated CSV field")
    if len(fields) or field:
        fields.append(field^)
        records.append(fields^)
    var out = List[Json]()
    if not len(records):
        return out^
    ref names = records[0]
    for j in range(1, len(records)):
        ref columns = records[j]
        if len(columns) != len(names):
            raise Error("results CSV has inconsistent column counts")
        var row = Json.obj()
        var scores = Json.array()
        var scalars = Json.obj()
        for k in range(len(names)):
            var name = names[k]
            var value = columns[k]
            if name == "settings":
                row.set(name, Json.parse(value) if value else Json.obj())
            elif name == "opponent" or name == "error":
                row.set(name, Json(value))
            elif name == "win":
                row.set(name, Json(value == "1"))
            elif (
                name == "seed"
                or name == "seat"
                or name == "players"
                or name == "result"
                or name == "steps"
            ):
                row.set(name, Json(Int(value)))
            elif name == "score":
                row.set(name, Json(Float64(value)))
            elif name.startswith("score_"):
                if value:
                    scores.push(Json(Float64(value)))
            elif value:
                scalars.set(name, Json(Float64(value)))
        row.set("scores", scores)
        row.set("scalars", scalars)
        out.append(row^)
    return out^
