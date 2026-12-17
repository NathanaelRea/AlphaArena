# Adapted from AlphaDefect (https://github.com/hmty-CHEN/AlphaDefect-Public, MIT, (c) 2026 Qiyue Chen), python/sts2rl/actor.py at 51b6ccb.
"""Collect complete, versioned games. An invalid game contributes no steps."""
from std.math import isfinite
from alphaarena.data import Json, Rng
from alphaarena.sim import Sim
from alphaarena.model import Net
from alphaarena.hints import LookaheadHints, model_schema, lookahead_on
from alphaarena.eval.play import players_of, sample_settings
from .rollout import Batch, Trajectory, Step, log_probs, sample

comptime CURRENT = 0
comptime SNAPSHOT = 1
comptime REFERENCE = 2


def assign_seats(
    players: Int, sp: Json, mut rng: Rng, snapshots: Bool
) -> List[Int]:
    var seats = List[Int](length=players, fill=CURRENT)
    var lead = rng.rand(players)
    var current = sp["current"].f()
    var past = sp["snapshot"].f() if snapshots else Float64(0)
    var total = current + past + sp["reference"].f()
    for i in range(players):
        if i != lead and total > 0:
            var r = rng.uniform() * total
            if r >= current:
                seats[i] = SNAPSHOT if r < current + past else REFERENCE
    return seats^


struct Game(Movable):
    var seats: List[Int]
    var trajectories: List[Trajectory]
    var count: Int
    var rng: Rng
    var active: Bool

    def __init__(out self):
        self.seats = []
        self.trajectories = []
        self.count = 0
        self.rng = Rng(0)
        self.active = False

    def start(
        mut self,
        mut sim: Sim,
        env: Int,
        seed: Int,
        cfg: Json,
        have_snapshot: Bool,
    ) raises:
        var settings = sample_settings(cfg.path("settings.train"), seed)
        var players = players_of(sim.schema, settings)
        sim.reset(env, seed, settings)
        self.rng = Rng(seed ^ cfg.path("train.seed").i() ^ 0xAE318)
        self.seats = assign_seats(
            players, cfg["selfplay"], self.rng, have_snapshot
        )
        self.trajectories = []
        for s in range(players):
            var traj = Trajectory(s, players, seed, settings)
            for i in range(players):
                if i != s:
                    traj.opponents |= 1 << self.seats[i]
            self.trajectories.append(traj^)
        self.count = 0
        self.active = True


struct Worker(Movable):
    var cfg: Json
    var sim: Sim
    var schema: Json
    var policy: Net
    var past: Optional[Net]
    var hints: Optional[LookaheadHints]

    def __init__(out self, cfg: Json) raises:
        self.cfg = cfg.copy()
        self.sim = Sim(cfg, cfg.path("train.envs_per_actor").i())
        self.schema = model_schema(self.sim.schema, cfg)
        self.policy = Net(
            self.schema, cfg, cfg.path("train.actor_device").s("auto")
        )
        self.past = None
        self.hints = None

    def advance(
        mut self,
        env: Int,
        mut game: Game,
        version: Int,
        limit: Int,
        mut batch: Batch,
    ) raises -> Int:
        var frame = self.sim.frame(env)
        var seat = frame.to_play
        if seat < 0 or seat >= len(game.seats):
            raise Error("invalid seat in training frame")
        var kind = game.seats[seat]
        var action: Int
        var count = 0
        if kind == REFERENCE:
            action = self.sim.reference(env)
        else:
            if self.hints:
                self.hints.value().add(self.sim, env, frame)
            var output = self.policy.predict(
                frame
            ) if kind == CURRENT else self.past.value().predict(frame)
            var lp = log_probs(output[0])
            action = sample(lp, game.rng)
            if kind == CURRENT:
                if not isfinite(output[1]):
                    raise Error("non-finite behavior value")
                game.trajectories[seat].steps.append(
                    Step(
                        frame^,
                        action,
                        lp[action],
                        Float64(output[1]),
                        version,
                        0,
                        0,
                        0,
                    )
                )
                count = 1
        var outcome = self.sim.step(env, action)
        batch.env_steps += 1
        game.count += 1
        if outcome.status < 0 or (
            not outcome.done and limit > 0 and game.count >= limit
        ):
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
                count -= len(traj.steps)
        elif outcome.done:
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
        return count

    def collect(mut self, job: Json) raises -> Batch:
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
        var seed = job["start"].i()
        var target = job["target"].i()
        var stride = job["stride"].i()
        var limit = self.cfg.path("train.max_game_steps").i()
        if target <= 0 or stride <= 0:
            raise Error("invalid actor job")
        var batch = Batch()
        if lookahead_on(self.cfg):
            self.hints = LookaheadHints(self.cfg, self.sim.schema)
        # Stop starting games as soon as enough decisions are in flight.
        var width = min(self.sim.n_envs, max(1, target // 16))
        var games = List[Game]()
        for _ in range(width):
            games.append(Game())
        var live = 0
        var collected = 0
        while live or collected < target:
            for env in range(width):
                ref game = games[env]
                if not game.active:
                    if collected >= target:
                        continue
                    game.start(self.sim, env, seed, self.cfg, Bool(snapshot))
                    batch.next_seed = seed + 1
                    seed += stride
                    live += 1
                collected += self.advance(env, game, version, limit, batch)
                if not game.active:
                    live -= 1
                if batch.errors + batch.truncated >= max(32, batch.games * 4):
                    raise Error(
                        "too many discarded games, check simulator and"
                        " train.max_game_steps"
                    )
        if self.hints:
            batch.hints = self.hints.value().stats()
        return batch^
