# Adapted from AlphaDefect (https://github.com/hmty-CHEN/AlphaDefect-Public, MIT, (c) 2026 Qiyue Chen), python/sts2rl/actor.py at 51b6ccb.
"""Collect complete, versioned games. An invalid game contributes no steps."""
from std.math import isfinite
from std.sys import num_logical_cores
from max.algorithm import parallelize
from alphaarena.data import Json, Rng, Frame, Outcome, now
from alphaarena.sim import Sim
from alphaarena.sim.outcomes import check_outcome
from alphaarena.model import Net, FramePointer, frame_pointer
from alphaarena.model.gpu import limit_device_memory
from alphaarena.hints import LookaheadHints, model_schema, lookahead_on
from alphaarena.features.history import HistorySpec, GameHistory
from alphaarena.eval.play import players_of, sample_settings
from .rollout import Batch, Trajectory, Step, log_probs, sample

comptime CURRENT = 0
comptime SNAPSHOT = 1
comptime REFERENCE = 2
comptime RANDOM = 3
comptime FROZEN = 4


struct Table(Copyable, Movable):
    """How a job fills its tables: the opponent weights, the settings to sample and its one checkpoint opponent.
    """

    var mix: Json
    var settings: Json
    var past: Int
    """SNAPSHOT or FROZEN, or -1 when the job has no checkpoint opponent."""
    var tag: Int
    """The checkpoint opponent's pool slot plus one, above the kind bits of `Trajectory.opponents`."""

    def __init__(out self, cfg: Json, job: Json):
        self.mix = job["mix"] if job.has("mix") else cfg["selfplay"]
        self.settings = cfg.path("settings.train")
        if self.settings.kind() != "object":
            self.settings = Json.obj()
        var stage = job["settings"]
        for key in stage.keys():
            self.settings.set(key, stage[key])
        self.past = -1
        self.tag = 0
        if job["snapshot"].s():
            self.past = job.path("opponent.kind").i(SNAPSHOT)
            self.tag = (job.path("opponent.slot").i(-1) + 1) << 8


def assign_seats(
    players: Int, mix: Json, mut rng: Rng, past: Int
) -> List[Int]:
    """One seat, chosen uniformly, is the current policy. Every other seat draws a kind. The weights of
    snapshots and frozen checkpoints both go to the job's one checkpoint opponent.
    """
    var seats = List[Int](length=players, fill=CURRENT)
    var lead = rng.rand(players)
    var weights = List[Float64](length=5, fill=0.0)
    weights[CURRENT] = mix["current"].f()
    weights[REFERENCE] = mix["reference"].f()
    weights[RANDOM] = mix["random"].f()
    if past >= 0:
        weights[past] = mix["snapshot"].f() + mix["frozen"].f()
    var total = Float64(0)
    for w in weights:
        total += w
    for i in range(players):
        if i != lead and total > 0:
            var r = rng.uniform() * total
            for kind in range(5):
                if weights[kind] > 0:
                    seats[i] = kind
                    if r < weights[kind]:
                        break
                    r -= weights[kind]
    return seats^


struct Game(Movable):
    var seats: List[Int]
    var trajectories: List[Trajectory]
    var count: Int
    var rng: Rng
    var active: Bool
    var history: GameHistory

    def __init__(out self):
        self.seats = []
        self.trajectories = []
        self.count = 0
        self.rng = Rng(0)
        self.active = False
        self.history = GameHistory()

    def start(
        mut self,
        mut sim: Sim,
        env: Int,
        seed: Int,
        cfg: Json,
        table: Table,
    ) raises:
        var settings = self.prepare(sim.schema, seed, cfg, table)
        sim.reset(env, seed, settings)

    def prepare(
        mut self, schema: Json, seed: Int, cfg: Json, table: Table
    ) raises -> Json:
        """Everything `start` does except the simulator reset, which the caller owes with the
        returned settings."""
        var settings = sample_settings(table.settings, seed)
        var players = players_of(schema, settings)
        self.rng = Rng(seed ^ cfg.path("train.seed").i() ^ 0xAE318)
        self.seats = assign_seats(players, table.mix, self.rng, table.past)
        self.trajectories = []
        for s in range(players):
            var traj = Trajectory(s, players, seed, settings)
            for i in range(players):
                if i != s:
                    traj.opponents |= 1 << self.seats[i]
                    if self.seats[i] == table.past:
                        traj.opponents |= table.tag
            self.trajectories.append(traj^)
        self.count = 0
        self.active = True
        self.history = GameHistory(cfg.path("history.length").i(8), players)
        return settings^


struct Reset(Movable):
    """The games of one round that start with the same settings, for one grouped reset.
    """

    var settings: Json
    var text: String
    var ids: List[Int]
    var seeds: List[Int]

    def __init__(out self, settings: Json, text: String):
        self.settings = settings.copy()
        self.text = text.copy()
        self.ids = []
        self.seeds = []


struct Worker(Movable):
    var cfg: Json
    var sim: Sim
    var schema: Json
    var policy: Net
    var past: Optional[Net]
    var hints: Optional[LookaheadHints]
    var history: HistorySpec
    var t_sim: Float64
    var t_hints: Float64
    """Seconds of the current job spent in the simulator and in lookahead hints (metrics only)."""

    def __init__(out self, cfg: Json) raises:
        self.t_sim = 0
        self.t_hints = 0
        self.cfg = cfg.copy()
        self.sim = Sim(cfg, cfg.path("train.envs_per_actor").i())
        self.schema = model_schema(self.sim.schema, cfg)
        limit_device_memory(cfg.path("train.actor_device_memory_mb").i(512))
        self.policy = Net(
            self.schema, cfg, cfg.path("train.actor_device").s("auto")
        )
        self.past = None
        self.hints = None
        self.history = HistorySpec(cfg, self.sim.schema)

    def bootstrap_cut(mut self, env: Int, mut game: Game, mut batch: Batch) raises:
        """train.truncation = "bootstrap": keep a game cut at train.max_game_steps.

        The seat to act next is valued on the frame where the game was cut. Other seats
        bootstrap from their last decision's value.
        """
        var cut = self.sim.frame(env)
        var width = len(self.schema.path("outcome.scalars"))
        for i in range(len(game.seats)):
            if game.seats[i] != CURRENT or not len(game.trajectories[i].steps):
                continue
            ref t = game.trajectories[i]
            t.truncated = True
            t.score = 0
            t.scalars = List[Float32](length=width, fill=0)
            t.bootstrap = t.steps[len(t.steps) - 1].value
            if cut.to_play == i and len(cut.action_type):
                var input = cut.copy()
                if self.hints:
                    self.hints.value().add(self.sim, env, input)
                game.history.augment(self.history, input)
                var value = Float64(self.policy.predict(input)[1])
                if isfinite(value):
                    t.bootstrap = value
            batch.steps += len(t.steps)
        game.trajectories.reverse()
        for i in range(len(game.seats)):
            var t = game.trajectories.pop()
            if game.seats[i] == CURRENT and len(t.steps):
                batch.trajectories.append(t^)
        batch.bootstrapped += 1
        game.active = False

    def observe(mut self, env: Int, mut game: Game) raises -> Frame:
        """The frame of the seat to play in `env`, with the hints and history a network seat
        sees added."""
        var tick = now()
        var frame = self.sim.frame(env)
        self.t_sim += now() - tick
        var seat = frame.to_play
        if seat < 0 or seat >= len(game.seats):
            raise Error("invalid seat in training frame")
        var kind = game.seats[seat]
        if kind != REFERENCE and kind != RANDOM:
            if self.hints:
                tick = now()
                self.hints.value().add(self.sim, env, frame)
                self.t_hints += now() - tick
            game.history.augment(self.history, frame)
        return frame^

    def infer_device(
        mut self,
        frames: List[Frame],
        queries: List[Int],
        games: List[Game],
        threads: Int,
        mut logits: List[List[Float32]],
        mut values: List[Float32],
    ) raises:
        """`infer` with the networks on a GPU: the frames of each network go to the device
        together, as many at a time as fit its memory."""
        var n = len(queries)
        logits = List[List[Float32]](length=n, fill=List[Float32]())
        values = List[Float32](length=n, fill=0)
        for current in [True, False]:
            var pointers = List[FramePointer]()
            var slots = List[Int]()
            for i in range(n):
                ref frame = frames[queries[i]]
                if (games[queries[i]].seats[frame.to_play] == CURRENT) == current:
                    pointers.append(frame_pointer(frame))
                    slots.append(i)
            var first = 0
            while first < len(pointers):
                var end = (
                    self.policy.batch_end(pointers, first) if current else self.past.value().batch_end(
                        pointers, first
                    )
                )
                var part = List[FramePointer]()
                for j in range(first, end):
                    part.append(pointers[j])
                var staged = (
                    self.policy.forward_batch(part, False, threads) if current else self.past.value().forward_batch(
                        part, False, threads
                    )
                )
                for j in range(first, end):
                    logits[slots[j]] = staged.logits[j - first].copy()
                    values[slots[j]] = staged.values[j - first]
                first = end

    def infer(
        self,
        frames: List[Frame],
        queries: List[Int],
        games: List[Game],
        threads: Int,
        mut logits: List[List[Float32]],
        mut values: List[Float32],
    ) raises:
        """Network outputs for the frames of the envs in `queries`, with the current policy or
        the job's checkpoint opponent, on up to `threads` threads. The forward pass only reads
        the weights, so the outputs are the same as one at a time."""
        var n = len(queries)
        logits = List[List[Float32]](length=n, fill=List[Float32]())
        values = List[Float32](length=n, fill=0)
        if n == 0:
            return
        var errors = List[String](length=n, fill=String())

        def work(i: Int) {
            ref self,
            ref frames,
            ref queries,
            ref games,
            mut logits,
            mut values,
            mut errors,
        }:
            ref frame = frames[queries[i]]
            var current = games[queries[i]].seats[frame.to_play] == CURRENT
            try:
                var forward = self.policy.forward_cpu(
                    frame, False
                ) if current else self.past.value().forward_cpu(frame, False)
                var out = forward.outputs()
                logits[i] = out[0].copy()
                values[i] = out[1]
            except error:
                errors[i] = String(error)

        if threads > 1 and n > 1:
            parallelize(work, n, min(n, threads))
        else:
            for i in range(n):
                work(i)
        for error in errors:
            if error:
                raise Error(error)

    def advance(
        mut self,
        env: Int,
        mut game: Game,
        var frame: Frame,
        logits: List[Float32],
        value: Float32,
        version: Int,
        limit: Int,
        mut batch: Batch,
    ) raises -> Int:
        """Play the decision of `frame` (from `observe`) in `env`. A network seat's choice is
        sampled from `logits`, and `value` is the current policy's estimate."""
        var seat = frame.to_play
        var count = Int(game.seats[seat] == CURRENT)
        var action = self.choose(env, game, frame^, logits, value, version)
        var tick = now()
        var outcome = self.sim.step(env, action)
        self.t_sim += now() - tick
        return count - self.settle(env, game, seat, outcome, limit, batch)

    def choose(
        mut self,
        env: Int,
        mut game: Game,
        var frame: Frame,
        logits: List[Float32],
        value: Float32,
        version: Int,
    ) raises -> Int:
        """The action the seat to play in `frame` takes, entered in the game's history. The
        current policy's decision becomes a step of its trajectory."""
        var seat = frame.to_play
        var kind = game.seats[seat]
        var action: Int
        if kind == REFERENCE:
            var asked = now()
            action = self.sim.reference(env)
            self.t_sim += now() - asked
            game.history.record(self.history, frame, action)
        elif kind == RANDOM:
            if not len(frame.action_id):
                raise Error("no legal actions")
            action = game.rng.rand(len(frame.action_id))
            game.history.record(self.history, frame, action)
        else:
            var lp = log_probs(logits)
            action = sample(lp, game.rng)
            game.history.record(self.history, frame, action)
            if kind == CURRENT:
                if not isfinite(value):
                    raise Error("non-finite behavior value")
                game.trajectories[seat].steps.append(
                    Step(
                        frame^,
                        action,
                        lp[action],
                        Float64(value),
                        version,
                        0,
                        0,
                        0,
                    )
                )
        return action

    def settle(
        mut self,
        env: Int,
        mut game: Game,
        seat: Int,
        outcome: Outcome,
        limit: Int,
        mut batch: Batch,
    ) raises -> Int:
        """Account for the step `seat` just took in `env`: a finished game hands over its
        trajectories, a failed or cut one is dropped or bootstrapped. Returns the recorded
        decisions a dropped game takes back."""
        var dropped = 0
        batch.env_steps += 1
        game.count += 1
        var cut = not outcome.done and limit > 0 and game.count >= limit
        if (
            cut
            and outcome.status >= 0
            and self.cfg.path("train.truncation").s() == "bootstrap"
        ):
            self.bootstrap_cut(env, game, batch)
        elif outcome.status < 0 or cut:
            if outcome.status < 0:
                batch.errors += 1
                batch.messages.append(
                    String(
                        "seed ",
                        game.trajectories[seat].seed,
                        ": ",
                        outcome.error,
                    )
                )
            else:
                batch.truncated += 1
            batch.discarded += game.count
            game.active = False
            for traj in game.trajectories:
                dropped += len(traj.steps)
        elif outcome.done:
            if self.schema.path("outcome.scoring").s() == "shared":
                check_outcome(outcome, len(game.seats), True)
            var width = len(self.schema.path("outcome.scalars"))
            for i in range(len(game.seats)):
                if game.seats[i] == CURRENT:
                    ref t = game.trajectories[i]
                    t.score = Float64(outcome.scores[i])
                    for k in range(width):
                        t.scalars.append(outcome.scalars[i * width + k])
                    batch.steps += len(t.steps)
            game.trajectories.reverse()
            for i in range(len(game.seats)):
                var t = game.trajectories.pop()
                if game.seats[i] == CURRENT:
                    batch.trajectories.append(t^)
            batch.games += 1
            game.active = False
        return dropped

    def grouped(self) -> Bool:
        """train.batch_games: one simulator call resets, reads or steps every live game of a
        round. It covers single-player games without lookahead hints, where every decision is the
        current policy's and no game needs a simulator call of its own between the shared ones.
        Other jobs go one game at a time."""
        return (
            self.cfg.path("train.batch_games").b()
            and not self.hints
            and self.sim.schema.path("players.max").i(1) == 1
        )

    def discard_check(self, batch: Batch) raises:
        if batch.errors + batch.truncated >= max(32, batch.games * 4):
            raise Error(
                "too many discarded games, check simulator and"
                " train.max_game_steps"
            )

    def threads(self) -> Int:
        """Inference threads: `train.actor_threads`, or an even share of the logical cores among
        `train.n_actors` actors when it is 0. With a model on a GPU they run each frame's
        embeddings and value head."""
        var n = self.cfg.path("train.actor_threads").i()
        if n > 0:
            return n
        return max(1, num_logical_cores() // max(1, self.cfg.path("train.n_actors").i()))

    def collect(mut self, job: Json) raises -> Batch:
        var began = now()
        self.t_sim = 0
        self.t_hints = 0
        var t_infer = Float64(0)
        var version = job["version"].i()
        var metadata = self.policy.load(job["weights"].s(), False)
        if metadata["version"].i(-1) != version:
            raise Error("actor received the wrong policy version")
        var snapshot = job["snapshot"].s()
        if snapshot:
            if not self.past:
                self.past = Net(
                    self.schema,
                    self.cfg,
                    self.cfg.path("train.actor_device").s(),
                )
            _ = self.past.value().load(snapshot, False)
        var loaded = now()
        var seed = job["start"].i()
        var target = job["target"].i()
        var stride = job["stride"].i()
        var limit = self.cfg.path("train.max_game_steps").i()
        if target <= 0 or stride <= 0:
            raise Error("invalid actor job")
        var batch = Batch()
        var table = Table(self.cfg, job)
        if lookahead_on(self.cfg):
            self.hints = LookaheadHints(self.cfg, self.sim.schema)
        # Stop starting games as soon as enough decisions are in flight.
        var width = min(self.sim.n_envs, max(1, target // 16))
        var games = List[Game]()
        for _ in range(width):
            games.append(Game())
        var live = 0
        var collected = 0
        var threads = self.threads()
        var grouped = self.grouped()
        var delay = self.cfg.path("train.reset_overlap").i() if grouped else 0
        var pending = List[Int](length=width, fill=0)
        var turn = 0
        var logits = List[List[Float32]]()
        var values = List[Float32]()
        while live or collected < target:
            # Each round every live env makes one decision. Games start and frames are read in
            # env order, the network seats' forward passes run together, then each env samples
            # and steps in order. A game starts only while the decisions recorded so far, counting
            # those this round will add before its env, are short of the target.
            var frames = List[Frame]()
            var queries = List[Int]()
            var projected = collected
            if grouped:
                # The same round with one simulator call per kind. Every seat is the current
                # policy, so which games start is known before any frame is read: the new games
                # reset together, the live ones are read together, and after the forward passes
                # every game samples its action and they all step together.
                # With a pipelined RESET a simulator can start a new
                # game while the other games take their next decisions.
                # Fixed turn numbers keep scheduling independent of timing.
                var resets = List[Reset]()
                var wait = delay if live else 0
                var earliest = turn + wait
                for env in range(width):
                    ref game = games[env]
                    if not game.active:
                        if projected >= target:
                            continue
                        var settings = game.prepare(
                            self.sim.schema, seed, self.cfg, table
                        )
                        var text = settings.dump()
                        var group = 0
                        while (
                            group < len(resets) and resets[group].text != text
                        ):
                            group += 1
                        if group == len(resets):
                            resets.append(Reset(settings, text))
                        resets[group].ids.append(env)
                        resets[group].seeds.append(seed)
                        batch.next_seed = seed + 1
                        seed += stride
                        live += 1
                        pending[env] = turn + wait
                    if pending[env] <= turn:
                        queries.append(env)
                    else:
                        earliest = min(earliest, pending[env])
                    # Reserve one decision even for the games still resetting.
                    projected += 1
                var tick = now()
                for i in range(len(resets)):
                    ref reset = resets[i]
                    self.sim.reset_many(reset.ids, reset.seeds, reset.settings)
                if not len(queries):
                    self.t_sim += now() - tick
                    turn = earliest
                    continue
                turn += 1
                var observed = self.sim.frames(queries)
                self.t_sim += now() - tick
                observed.reverse()
                var seats = List[Int]()
                for env in range(width):
                    if len(seats) == len(queries) or queries[len(seats)] != env:
                        frames.append(Frame())
                        continue
                    var frame = observed.pop()
                    if frame.to_play < 0 or frame.to_play >= len(
                        games[env].seats
                    ):
                        raise Error("invalid seat in training frame")
                    games[env].history.augment(self.history, frame)
                    seats.append(frame.to_play)
                    frames.append(frame^)
                var asked = now()
                if self.policy.gpu:
                    self.infer_device(
                        frames, queries, games, threads, logits, values
                    )
                else:
                    self.infer(frames, queries, games, threads, logits, values)
                t_infer += now() - asked
                var actions = List[Int]()
                for i in range(len(queries)):
                    var env = queries[i]
                    actions.append(
                        self.choose(
                            env,
                            games[env],
                            frames[env].copy(),
                            logits[i],
                            values[i],
                            version,
                        )
                    )
                    collected += 1
                tick = now()
                var outcomes = self.sim.step_many(queries, actions)
                self.t_sim += now() - tick
                for i in range(len(queries)):
                    var env = queries[i]
                    collected -= self.settle(
                        env, games[env], seats[i], outcomes[i], limit, batch
                    )
                    if not games[env].active:
                        live -= 1
                    self.discard_check(batch)
                continue
            for env in range(width):
                ref game = games[env]
                if not game.active:
                    if projected >= target:
                        frames.append(Frame())
                        continue
                    var tick = now()
                    game.start(self.sim, env, seed, self.cfg, table)
                    self.t_sim += now() - tick
                    batch.next_seed = seed + 1
                    seed += stride
                    live += 1
                var frame = self.observe(env, game)
                var kind = game.seats[frame.to_play]
                if kind != REFERENCE and kind != RANDOM:
                    queries.append(env)
                    projected += Int(kind == CURRENT)
                frames.append(frame^)
            var asked = now()
            if self.policy.gpu:
                self.infer_device(frames, queries, games, threads, logits, values)
            else:
                self.infer(frames, queries, games, threads, logits, values)
            t_infer += now() - asked
            var query = 0
            for env in range(width):
                ref game = games[env]
                if not game.active:
                    continue
                var kind = game.seats[frames[env].to_play]
                var network = kind != REFERENCE and kind != RANDOM
                var scores = logits[query].copy() if network else List[Float32]()
                var value = values[query] if network else Float32(0)
                query += Int(network)
                collected += self.advance(
                    env,
                    game,
                    frames[env].copy(),
                    scores,
                    value,
                    version,
                    limit,
                    batch,
                )
                if not game.active:
                    live -= 1
                self.discard_check(batch)
        if self.hints:
            batch.hints = self.hints.value().stats()
        var total = now() - began
        batch.timing = [
            total, loaded - began, self.t_sim, self.t_hints, t_infer, total
        ]
        return batch^
