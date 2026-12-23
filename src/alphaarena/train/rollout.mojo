# Adapted from AlphaDefect (https://github.com/hmty-CHEN/AlphaDefect-Public, MIT, (c) 2026 Qiyue Chen), python/sts2rl/train.py at 51b6ccb.
"""One trajectory per learning seat. Its consecutive states can span other seats' turns."""
from std.math import exp, log, isfinite
from alphaarena.data import Json, Frame, Rng
from alphaarena.schema import find_name


@fieldwise_init
struct Step(Copyable, Movable):
    var frame: Frame
    var action: Int
    var logp: Float64
    var value: Float64
    var version: Int
    var reward: Float64
    var advantage: Float64
    var target: Float64


struct Trajectory(Copyable, Movable):
    var steps: List[Step]
    var score: Float64
    var scalars: List[Float32]
    var seat: Int
    var players: Int
    var opponents: Int
    var seed: Int
    var settings: Json
    # Cut at train.max_game_steps and kept (train.truncation = "bootstrap"): no outcome
    # reward, and GAE bootstraps from `bootstrap`, the value after the last step.
    var truncated: Bool
    var bootstrap: Float64

    def __init__(out self, seat: Int, players: Int, seed: Int, settings: Json):
        self.truncated = False
        self.bootstrap = 0
        self.steps = []
        self.score = 0
        self.scalars = []
        self.seat = seat
        self.players = players
        self.opponents = 0
        self.seed = seed
        self.settings = settings.copy()


struct Batch(Copyable, Movable):
    var trajectories: List[Trajectory]
    var steps: Int
    var env_steps: Int
    var games: Int
    var truncated: Int
    var bootstrapped: Int
    var errors: Int
    var discarded: Int
    var messages: List[String]
    var next_seed: Int
    var hints: Json
    var timing: List[Float64]
    """Where the actors' wall time went, summed over actors: the whole job, loading weights,
    the simulator (reset, frame, step, reference bot), lookahead hints and model inference; then
    the slowest actor's whole job. Measurement only."""

    def __init__(out self):
        self.trajectories = []
        self.steps = 0
        self.env_steps = 0
        self.games = 0
        self.truncated = 0
        self.bootstrapped = 0
        self.errors = 0
        self.discarded = 0
        self.messages = []
        self.next_seed = 0
        self.hints = Json.obj()
        self.timing = List[Float64](length=6, fill=0)

    def add(mut self, var other: Self):
        for i in range(5):
            self.timing[i] += other.timing[i]
        self.timing[5] = max(self.timing[5], other.timing[5])
        self.steps += other.steps
        self.env_steps += other.env_steps
        self.games += other.games
        self.truncated += other.truncated
        self.bootstrapped += other.bootstrapped
        self.errors += other.errors
        self.discarded += other.discarded
        self.next_seed = max(self.next_seed, other.next_seed)
        for key in other.hints.keys():
            if key == "hint_seconds":
                self.hints.set(
                    key, Json(self.hints[key].f() + other.hints[key].f())
                )
            else:
                self.hints.set(
                    key, Json(self.hints[key].i() + other.hints[key].i())
                )
        for message in other.messages:
            self.messages.append(message.copy())
        other.trajectories.reverse()
        while len(other.trajectories):
            self.trajectories.append(other.trajectories.pop())


def log_probs(logits: List[Float32]) raises -> List[Float64]:
    if len(logits) == 0:
        raise Error("no legal actions")
    var peak = logits[0]
    for x in logits:
        if not isfinite(x):
            raise Error("non-finite action logit")
        peak = max(peak, x)
    var lp = List[Float64]()
    var z = Float64(0)
    for x in logits:
        var centered = Float64(x) - Float64(peak)
        z += exp(centered)
        lp.append(centered)
    var normalizer = log(z)
    for i in range(len(lp)):
        lp[i] -= normalizer
    return lp^


def sample(logp: List[Float64], mut rng: Rng) -> Int:
    var remaining = rng.uniform()
    for i in range(len(logp)):
        remaining -= exp(logp[i])
        if remaining < 0:
            return i
    return len(logp) - 1


@fieldwise_init
struct FieldTerm(Copyable, Movable):
    var entity: Int
    var width: Int
    var column: Int
    var weight: Float64
    var delta: Bool

    def total(self, frame: Frame) -> Float64:
        var total = Float64(0)
        for i in range(len(frame.entities[self.entity].ids)):
            total += Float64(
                frame.entities[self.entity].fields[i * self.width + self.column]
            )
        return total


struct Reward(Copyable, Movable):
    var win: Float64
    var loss: Float64
    var win_only: Bool
    var scalar_weights: List[Float64]
    var fields: List[FieldTerm]
    var duration_column: Int

    def __init__(out self, schema: Json, cfg: Json) raises:
        var rc = cfg["reward"]
        self.duration_column = -1
        var field = cfg.path("train.duration_field").s()
        if field:
            if schema.path("players.max").i(1) != 1:
                raise Error(
                    "train.duration_field requires a single-player game"
                )
            self.duration_column = find_name(schema["action_fields"], field)
            if (
                schema["action_fields"][self.duration_column]["kind"].s()
                != "float"
            ):
                raise Error(
                    "train.duration_field must name a float action field"
                )
        self.win = rc["win"].f(1)
        self.loss = rc["loss"].f()
        self.win_only = rc["win_only"].b()
        var scalars = schema.path("outcome.scalars")
        self.scalar_weights = List[Float64](length=len(scalars), fill=0)
        self.fields = []
        var terms = rc["shaping"]
        for i in range(len(terms)):
            var t = terms[i]
            var w = t["weight"].f()
            if t.has("scalar"):
                self.scalar_weights[find_name(scalars, t["scalar"].s())] += w
                continue
            var key = t["field"].s()
            var parts = key.split(".")
            if len(parts) != 2:
                raise Error("shaping expects type.field")
            var ti = find_name(schema["entity_types"], String(parts[0]))
            var fields = schema["entity_types"][ti]["fields"]
            var col = find_name(fields, String(parts[1]))
            var kind = fields[col]["kind"].s()
            if kind != "float" and kind != "bool":
                raise Error("reward field must be float or bool")
            self.fields.append(
                FieldTerm(
                    ti,
                    len(fields),
                    col,
                    w,
                    t["kind"].s("delta") != "value",
                )
            )

    def outcome(self, score: Float64) -> Float64:
        """Outcome reward for a game score; reward.win_only counts only full wins (score >= 1).
        """
        if self.win_only:
            return self.win if score >= 1 else self.loss
        return self.loss + (self.win - self.loss) * score

    def discounts(
        self, traj: Trajectory, gamma: Float64
    ) raises -> List[Float64]:
        var result = List[Float64]()
        if self.duration_column >= 0:
            for step in traj.steps:
                # History and lookahead can append columns to each raw action.
                var width = len(step.frame.action_fields) // len(
                    step.frame.action_id
                )
                var offset = step.action * width + self.duration_column
                var elapsed = Float64(step.frame.action_fields[offset])
                if not isfinite(elapsed) or elapsed < 0:
                    raise Error(
                        "action duration must be finite and nonnegative"
                    )
                result.append(
                    1.0 if elapsed == 0 or gamma == 1 else gamma**elapsed
                )
        return result^

    def apply(
        self,
        mut traj: Trajectory,
        gamma: Float64,
        discounts: List[Float64] = [],
    ) raises:
        if len(traj.scalars) != len(self.scalar_weights):
            raise Error("trajectory outcome does not match schema")
        var terminal = self.outcome(traj.score)
        for j in range(len(traj.scalars)):
            terminal += self.scalar_weights[j] * Float64(traj.scalars[j])
        if traj.truncated:
            # A cut game has no outcome; the bootstrap value stands in for its future.
            terminal = 0
        if len(discounts):
            # The outcome arrives at the end of the last commitment.
            terminal *= discounts[len(discounts) - 1]
        for i in range(len(traj.steps)):
            traj.steps[i].reward = terminal if i + 1 == len(traj.steps) else 0
        for term in self.fields:
            var after = Float64(0)
            if traj.truncated and len(traj.steps):
                # Unknown next state: assume the potential did not change (no telescoping bias).
                after = term.total(traj.steps[len(traj.steps) - 1].frame)
            for i in range(len(traj.steps) - 1, -1, -1):
                var before = term.total(traj.steps[i].frame)
                traj.steps[i].reward += term.weight * (
                    (discounts[i] if len(discounts) else gamma) * after
                    - before if term.delta else after
                )
                after = before


def gae(
    mut steps: List[Step],
    gamma: Float64,
    lam: Float64,
    segment: Int,
    bootstrap: Float64 = 0,
    discounts: List[Float64] = [],
):
    """A segment boundary resets the trace, keeping the next seat value for TD.
    """
    var next_value = bootstrap
    var trace = Float64(0)
    for i in range(len(steps) - 1, -1, -1):
        if segment > 0 and (i + 1) % segment == 0:
            trace = 0
        var value = steps[i].value
        var discount = discounts[i] if len(discounts) else gamma
        trace = (
            steps[i].reward
            + discount * next_value
            - value
            + discount * lam * trace
        )
        steps[i].advantage = trace
        steps[i].target = value + trace
        next_value = value
