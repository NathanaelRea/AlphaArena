"""Planning over sampled worlds (docs/planning.md).

A `Planner` searches from the current decision point of one simulator env and restores that env before
it returns. It never plays out the true hidden state: every search starts from worlds drawn with the
`sample_hidden` capability (docs/protocol.md section 5.4), which the acting seat cannot tell from the
real game. A simulator without that capability is refused, except for the `diagnose` call.

Three planners share one budget (worlds, simulator steps, seconds), one continuation policy (the
scripted reference bot, uniform random play, or a checkpoint's greedy policy) and the same two adapters,
`act` for playing and `teach` for labelling:

- `rollout`: every legal action is continued on the same sampled worlds with the same continuation
  randomness, so actions are compared in pairs. The choice is made on the selection worlds; `teach`
  then scores it against a baseline on separate holdout worlds.
- `mcts`: information-set search. Statistics are kept per `observation_key` of the seat to play and
  shared across worlds; `plan.worlds` worlds are sampled and visited in turn, each iteration follows
  policy priors and values down the tree and finishes with one continuation rollout.
- `beam`: in each world, keeps the `beam_width` best lines of the planning seat's next decisions by
  `heuristic_value`, with terminal scores and proofs taking precedence.

`plan.sim_steps` is a hard cap on the simulator steps of one decision for every planner. A search
that reaches it stops stepping and values the states it is in with an estimate; the actions being
compared get equal shares of the steps, and a cap too small to look at every action once gives no
result (the player then falls back to the continuation policy, the teacher abstains).
"""
from std.collections import Dict
from std.math import exp, sqrt
from alphaarena.data import Frame, Json, Outcome, Rng, exists, now
from alphaarena.hints import add_hints, lookahead_on, model_schema
from alphaarena.model import Net, checkpoint_shape, prediction_device
from alphaarena.sim import Sim


def planner_names() -> List[String]:
    return ["rollout", "beam", "mcts"]


def _split(spec: String) -> List[String]:
    """`KIND` or `KIND:CONTINUATION` as [kind, continuation] (continuation "" when left out)."""
    var parts = spec.split(":", 1)
    var out = List[String]()
    out.append(String(parts[0]))
    out.append(String(parts[1]) if len(parts) > 1 else String(""))
    return out^


def is_planner(spec: String) -> Bool:
    """Whether a player spec names a planner: `rollout`, `beam` or `mcts`, optionally followed by
    `:reference`, `:random` or `:CHECKPOINT_OR_RUN_DIR`."""
    var kind = _split(spec)[0].copy()
    for name in planner_names():
        if kind == name:
            return True
    return False


def _has(schema: Json, capability: String) -> Bool:
    var capabilities = schema["capabilities"]
    for i in range(len(capabilities)):
        if capabilities[i].s() == capability:
            return True
    return False


def _best(values: List[Float64], ties: List[Float64], preferred: Int) -> Int:
    """Index of the largest value; equal values go to the larger `ties` entry, then to `preferred`
    (the continuation policy's own move), then to the next index after it. Without this, a search
    that cannot tell actions apart would always play the first one."""
    var n = len(values)
    var best = preferred % n
    for k in range(1, n):
        var i = (preferred + k) % n
        if values[i] > values[best] or (
            values[i] == values[best] and ties[i] > ties[best]
        ):
            best = i
    return best


struct PlanResult(Copyable, Movable):
    """What one search found at one decision point."""

    var action: Int
    """The chosen legal action, or -1 when the planner abstained (no world could be sampled)."""
    var visits: List[Float64]
    """A distribution over the legal actions for teaching (sums to 1; empty when abstained)."""
    var values: List[Float64]
    """Each action's mean score for the acting seat on the selection worlds."""
    var counts: List[Int]
    """Evaluations behind each value."""
    var forced: Bool
    var abstained: Bool
    var worlds: Int
    """Sampled worlds the search used."""
    var evaluations: Int
    """Action evaluations: rollouts, tree iterations or beam lines."""
    var declined: Int
    var sim_steps: Int
    var cutoffs: Int
    """Evaluations that ended in an estimate instead of a final score or a proof."""
    var seconds: Float64
    var holdout: Json

    def __init__(out self, actions: Int):
        self.action = -1
        self.visits = List[Float64]()
        self.values = List[Float64](length=actions, fill=0.0)
        self.counts = List[Int](length=actions, fill=0)
        self.forced = False
        self.abstained = False
        self.worlds = 0
        self.evaluations = 0
        self.declined = 0
        self.sim_steps = 0
        self.cutoffs = 0
        self.seconds = 0
        self.holdout = Json()

    def json(self) -> Json:
        var out = Json.obj()
        out.set("action", Json(self.action))
        var visits = Json.array()
        for value in self.visits:
            visits.push(Json(value))
        out.set("visits", visits)
        var values = Json.array()
        for value in self.values:
            values.push(Json(value))
        out.set("values", values)
        var counts = Json.array()
        for value in self.counts:
            counts.push(Json(value))
        out.set("counts", counts)
        out.set("forced", Json(self.forced))
        out.set("abstained", Json(self.abstained))
        out.set("holdout", self.holdout)
        var cost = Json.obj()
        cost.set("worlds", Json(self.worlds))
        cost.set("evaluations", Json(self.evaluations))
        cost.set("declined", Json(self.declined))
        cost.set("sim_steps", Json(self.sim_steps))
        cost.set("cutoffs", Json(self.cutoffs))
        cost.set("seconds", Json(self.seconds))
        out.set("cost", cost)
        return out^


struct Node(Copyable, Movable):
    """Search statistics of one information set: what its seat knows, not one hidden world."""

    var seat: Int
    var prior: List[Float64]
    var visits: List[Int]
    var total: List[Float64]

    def __init__(out self, seat: Int, prior: List[Float64]):
        self.seat = seat
        self.prior = prior.copy()
        self.visits = List[Int](length=len(prior), fill=0)
        self.total = List[Float64](length=len(prior), fill=0.0)


struct Planner(Movable):
    var kind: String
    var continuation: String
    """`reference`, `random` or `checkpoint`."""
    var checkpoint: String
    var net: Optional[Net]
    var cfg: Json
    var rng: Rng
    """Draws world and continuation seeds. A caller may set it per game, as it does for a player."""

    # Limits (config table `plan`).
    var worlds: Int
    var holdout_worlds: Int
    var depth: Int
    var seconds: Float64
    var sim_steps: Int
    var beam_width: Int
    var c_puct: Float64
    var leaf: String
    var proof_every: Int
    var max_steps: Int
    var diagnostic: Bool

    # What the simulator offers.
    var players: Int
    var can_prove: Bool
    var can_estimate: Bool
    var has_state_key: Bool

    # Search state of the decision in progress.
    var nodes: Dict[Int, Node]
    var steps: Int
    var cutoffs: Int
    var declined: Int
    var started: Float64
    var step_limit: Int
    var stop_at: Int
    var unbounded: Bool
    var patient: Bool
    var preferred: Int

    # Cumulative cost.
    var decisions: Int
    var forced: Int
    var fallbacks: Int
    var total_worlds: Int
    var total_declined: Int
    var total_steps: Int
    var total_holdout_steps: Int
    var total_seconds: Float64

    def __init__(
        out self, spec: String, schema: Json, cfg: Json, device: String = ""
    ) raises:
        var parts = _split(spec)
        self.kind = parts[0].copy()
        if not is_planner(spec):
            raise Error(
                String("unknown planner ", self.kind, " (rollout, beam, mcts)")
            )
        self.cfg = cfg.copy()
        self.rng = Rng(0)
        self.net = None
        self.checkpoint = ""
        self.worlds = cfg.path("plan.worlds").i(8)
        self.holdout_worlds = cfg.path("plan.holdout_worlds").i(0)
        self.depth = cfg.path("plan.depth").i(0)
        self.seconds = cfg.path("plan.seconds").f(0)
        self.sim_steps = cfg.path("plan.sim_steps").i(0)
        self.beam_width = cfg.path("plan.beam_width").i(4)
        self.c_puct = cfg.path("plan.c_puct").f(1.5)
        self.leaf = cfg.path("plan.leaf").s("rollout")
        self.proof_every = cfg.path("plan.proof_every").i(8)
        self.max_steps = cfg.path("eval.max_steps").i(10000)
        self.diagnostic = cfg.path("plan.diagnostic_true_deal").b(False)
        if (
            self.worlds < 1
            or self.holdout_worlds < 0
            or self.depth < 0
            or self.seconds < 0
            or self.sim_steps < 0
            or self.beam_width < 1
            or self.c_puct < 0
            or self.proof_every < 0
        ):
            raise Error(
                "plan.worlds and plan.beam_width must be positive and the other"
                " plan limits nonnegative"
            )
        if self.leaf != "rollout" and self.leaf != "value":
            raise Error("plan.leaf must be rollout or value")
        self.players = schema.path("players.max").i(1)
        self.can_prove = _has(schema, "terminal_proof")
        self.can_estimate = _has(schema, "heuristic_value")
        self.has_state_key = _has(schema, "state_key")
        self.nodes = Dict[Int, Node]()
        self.steps = 0
        self.cutoffs = 0
        self.declined = 0
        self.started = 0
        self.step_limit = 0
        self.stop_at = 0
        self.unbounded = False
        self.patient = False
        self.preferred = 0
        self.decisions = 0
        self.forced = 0
        self.fallbacks = 0
        self.total_worlds = 0
        self.total_declined = 0
        self.total_steps = 0
        self.total_holdout_steps = 0
        self.total_seconds = 0

        # Each planner is restricted to games that support what it needs.
        var game = schema["game"].s()
        if not _has(schema, "snapshot_restore"):
            raise Error(
                String(
                    "planner ",
                    self.kind,
                    " needs the snapshot_restore capability, which ",
                    game,
                    " lacks",
                )
            )
        if not _has(schema, "sample_hidden") and not self.diagnostic:
            raise Error(
                String(
                    "planner ",
                    self.kind,
                    " refuses ",
                    game,
                    ": without the sample_hidden capability every rollout would"
                    " replay the true hidden state. Set"
                    " plan.diagnostic_true_deal=true for a diagnostic that"
                    " cannot play or teach",
                )
            )
        if self.kind == "mcts" and not _has(schema, "observation_key"):
            raise Error(
                String("planner mcts needs the observation_key capability, which ", game, " lacks")
            )
        if self.kind == "beam" and not self.can_estimate:
            raise Error(
                String("planner beam needs the heuristic_value capability, which ", game, " lacks")
            )
        if self.leaf == "value" and not self.can_estimate:
            raise Error(
                String("plan.leaf=value needs the heuristic_value capability, which ", game, " lacks")
            )

        self.continuation = parts[1].copy()
        if self.continuation == "":
            self.continuation = (
                "reference" if _has(schema, "reference_bot") else "random"
            )
        if self.continuation == "reference":
            if not _has(schema, "reference_bot"):
                raise Error(
                    "the reference continuation needs the reference_bot capability"
                )
        elif self.continuation != "random":
            # Tie breaking and fallback run before sampling, on the real observation.
            if lookahead_on(cfg):
                raise Error("fair checkpoint planning excludes exact-snapshot lookahead")
            if cfg.path("history.enabled").b(False):
                raise Error(
                    "a checkpoint continuation cannot follow history.enabled"
                    " inside sampled worlds; use :reference or :random"
                )
            var path = self.continuation.copy()
            if exists(String(path, "/checkpoints/latest.aa")):
                path = String(path, "/checkpoints/latest.aa")
            var net = Net(
                model_schema(schema, cfg),
                checkpoint_shape(path, cfg),
                prediction_device(
                    device if device else cfg.path("eval.device").s("auto")
                ),
            )
            var metadata = net.load(path, cfg.path("eval.use_ema").b(True))
            if metadata["game"].s(game) != game:
                raise Error("checkpoint was trained for a different game")
            self.checkpoint = path
            self.continuation = "checkpoint"
            self.net = net^

    # ---- reports ---------------------------------------------------------------------------------

    def describe(self) -> Json:
        var out = Json.obj()
        out.set("player", Json(self.kind))
        out.set("continuation", Json(self.continuation))
        if self.checkpoint != "":
            out.set("checkpoint", Json(self.checkpoint))
        var limits = Json.obj()
        limits.set("worlds", Json(self.worlds))
        limits.set("holdout_worlds", Json(self.holdout_worlds))
        limits.set("depth", Json(self.depth))
        limits.set("seconds", Json(self.seconds))
        limits.set("sim_steps", Json(self.sim_steps))
        if self.kind == "beam":
            limits.set("beam_width", Json(self.beam_width))
        if self.kind == "mcts":
            limits.set("c_puct", Json(self.c_puct))
            limits.set("leaf", Json(self.leaf))
        out.set("limits", limits)
        out.set("fair", Json(not self.diagnostic))
        out.set("plan", self.stats())
        return out^

    def stats(self) -> Json:
        """Cumulative cost of every decision so far."""
        var out = Json.obj()
        out.set("decisions", Json(self.decisions))
        out.set("forced", Json(self.forced))
        out.set("fallbacks", Json(self.fallbacks))
        out.set("worlds", Json(self.total_worlds))
        out.set("declined", Json(self.total_declined))
        out.set("sim_steps", Json(self.total_steps))
        out.set("holdout_sim_steps", Json(self.total_holdout_steps))
        out.set("seconds", Json(self.total_seconds))
        var searched = Float64(max(self.decisions - self.forced, 1))
        out.set("sim_steps_per_search", Json(Float64(self.total_steps) / searched))
        out.set("ms_per_search", Json(1000.0 * self.total_seconds / searched))
        return out^

    # ---- adapters --------------------------------------------------------------------------------

    def act(mut self, mut sim: Sim, env: Int) raises -> Int:
        """Player adapter: the action to play. `env` is left exactly as it was. When no world can be
        sampled the continuation policy, which sees only the acting seat's frame, chooses."""
        self._fair("play")
        var result = self.plan(sim, env, False)
        if result.abstained:
            self.fallbacks += 1
            var rng = self.rng.copy()
            var action = self._policy(sim, env, rng)
            self.rng = rng.copy()
            return action
        return result.action

    def teach(mut self, mut sim: Sim, env: Int) raises -> Json:
        """Teacher adapter: the same search as `act`, reported as a label (`PlanResult.json`): the
        action, the visit distribution, each action's value, the holdout check and the cost."""
        self._fair("teach")
        return self.plan(sim, env, True).json()

    def diagnose(mut self, mut sim: Sim, env: Int) raises -> Json:
        """Diagnostic only: the search run on the true hidden state instead of sampled worlds
        (`plan.diagnostic_true_deal`). It measures what hidden knowledge is worth; it is never a
        player or a teacher."""
        if not self.diagnostic:
            raise Error("diagnose needs plan.diagnostic_true_deal=true")
        var out = self.plan(sim, env, True).json()
        out.set("diagnostic", Json(String("true hidden state: not a fair estimate")))
        return out^

    def _fair(self, use: String) raises:
        if self.diagnostic:
            raise Error(
                String(
                    "plan.diagnostic_true_deal replays the true hidden state and"
                    " cannot ",
                    use,
                    "; call diagnose",
                )
            )

    def plan(mut self, mut sim: Sim, env: Int, holdout: Bool) raises -> PlanResult:
        """One search at the current decision point of `env`, restored before returning."""
        self.started = now()
        self.steps = 0
        self.cutoffs = 0
        self.declined = 0
        self.step_limit = self.sim_steps
        self.stop_at = 0
        self.unbounded = False
        self.patient = False
        self.nodes = Dict[Int, Node]()
        var frame = sim.frame(env)
        var n = len(frame.action_type)
        if n == 0:
            raise Error("no legal actions")
        var seat = frame.to_play
        var result = PlanResult(n)
        self.decisions += 1
        if n == 1:
            # A forced action costs nothing and teaches nothing.
            result.action = 0
            result.forced = True
            result.visits.append(1.0)
            self.forced += 1
            return result^
        # Ties go to the continuation policy's own move, which it picks from the acting seat's frame.
        var tie = self.rng.copy()
        self.preferred = self._policy(sim, env, tie)
        self.rng = tie.copy()
        if self.preferred < 0 or self.preferred >= n:
            self.preferred = 0
        var root = sim.snapshot(env)
        try:
            if self.kind == "rollout":
                self._rollouts(sim, env, root, n, seat, result)
            elif self.kind == "mcts":
                self._mcts(sim, env, root, n, seat, result)
            else:
                self._beam(sim, env, root, n, seat, result)
            result.sim_steps = self.steps
            result.cutoffs = self.cutoffs
            result.declined = self.declined
            result.abstained = result.worlds == 0
            if result.abstained:
                result.visits.clear()
            elif holdout and self.holdout_worlds > 0:
                result.holdout = self._holdout(sim, env, root, n, seat, result)
        finally:
            sim.restore(env, root)
            sim.release(root)
        result.seconds = now() - self.started
        self.total_worlds += result.worlds
        self.total_declined += result.declined
        self.total_steps += result.sim_steps
        self.total_seconds += result.seconds
        return result^

    # ---- shared pieces ---------------------------------------------------------------------------

    def _left(self) -> Int:
        """Simulator steps this decision may still take under `plan.sim_steps`."""
        if self.unbounded or self.step_limit <= 0:
            return 1 << 40
        return max(0, self.step_limit - self.steps)

    def _late(self) -> Bool:
        """`plan.seconds` have passed."""
        return (
            not self.unbounded
            and not self.patient
            and self.seconds > 0
            and now() - self.started >= self.seconds
        )

    def _out(self) -> Bool:
        """The evaluation in progress must stop stepping: its share of the step cap is used, or
        the time is up. It then ends with an estimate (a fair truncation: every seat is valued from
        what the seat to play knows, and paired actions get equal shares)."""
        if self.unbounded:
            return False
        if self.stop_at > 0 and self.steps >= self.stop_at:
            return True
        return self._left() == 0 or self._late()

    def _world(mut self, mut sim: Sim, env: Int, root: Int, n: Int) raises -> Bool:
        """Puts a newly sampled world into `env`. False when the simulator declined: there is then
        no world, and the true state is not used in its place."""
        sim.restore(env, root)
        if self.diagnostic:
            return True
        if not sim.sample(env, Int(self.rng.next() >> 1)):
            self.declined += 1
            return False
        if len(sim.frame(env).action_type) != n:
            raise Error("a sampled world changed the acting seat's legal actions")
        return True

    def _step(mut self, mut sim: Sim, env: Int, action: Int) raises -> Outcome:
        if self._left() == 0:
            raise Error("planner bug: a step past plan.sim_steps")
        var outcome = sim.step(env, action)
        self.steps += 1
        if outcome.status < 0:
            raise Error(
                String("simulator error while planning: ", outcome.error)
            )
        return outcome^

    def _logits(mut self, mut sim: Sim, env: Int) raises -> List[Float64]:
        """The checkpoint's policy logits for the seat to play, from that seat's frame."""
        var frame = sim.frame(env)
        add_hints(sim, env, frame, self.cfg)
        var prediction = self.net.value().predict(frame)
        ref logits = prediction[0]
        var out = List[Float64]()
        for i in range(len(logits)):
            out.append(Float64(logits[i]))
        return out^

    def _policy(mut self, mut sim: Sim, env: Int, mut rng: Rng) raises -> Int:
        """The continuation policy's action for the seat to play. Every seat is played this way,
        each from its own frame."""
        if self.continuation == "reference":
            return sim.reference(env)
        if self.continuation == "random":
            return rng.rand(len(sim.frame(env).action_type))
        var logits = self._logits(sim, env)
        var best = 0
        for i in range(1, len(logits)):
            if logits[i] > logits[best]:
                best = i
        return best

    def _priors(mut self, mut sim: Sim, env: Int, n: Int) raises -> List[Float64]:
        """Public-policy priors over the legal actions of the seat to play: the checkpoint's
        policy, half the weight on the reference bot's move, or uniform."""
        var prior = List[Float64](length=n, fill=1.0 / Float64(n))
        if self.continuation == "reference":
            var choice = sim.reference(env)
            if choice >= 0 and choice < n and n > 1:
                for i in range(n):
                    prior[i] = 0.5 / Float64(n - 1)
                prior[choice] = 0.5
        elif self.continuation == "checkpoint":
            var logits = self._logits(sim, env)
            if len(logits) == n:
                var top = logits[0]
                for value in logits:
                    top = max(top, value)
                var total = 0.0
                for i in range(n):
                    prior[i] = exp(logits[i] - top)
                    total += prior[i]
                for i in range(n):
                    prior[i] /= total
        return prior^

    def _scores(self, outcome: Outcome) -> List[Float64]:
        var out = List[Float64]()
        for seat in range(self.players):
            out.append(
                Float64(outcome.scores[seat]) if seat < len(outcome.scores) else 0.0
            )
        return out^

    def _proved(mut self, mut sim: Sim, env: Int) raises -> List[Float64]:
        """Per-seat scores when the simulator proves the result, otherwise an empty list."""
        var out = List[Float64]()
        if not self.can_prove:
            return out^
        var proof = sim.proof(env)
        for value in proof:
            out.append(Float64(value))
        return out^

    def _estimate(mut self, mut sim: Sim, env: Int) raises -> List[Float64]:
        """Per-seat value of a state the search stops at: a proof, the simulator's heuristic, or
        an even share when it has neither. All use only what the seat to play there knows."""
        var proved = self._proved(sim, env)
        if len(proved) > 0:
            return proved^
        self.cutoffs += 1
        var out = List[Float64]()
        if self.can_estimate:
            var values = sim.heuristic(env)
            for seat in range(self.players):
                out.append(Float64(values[seat]) if seat < len(values) else 0.0)
            return out^
        for _ in range(self.players):
            out.append(1.0 / Float64(self.players) if self.players > 1 else 0.5)
        return out^

    def _rollout(
        mut self, mut sim: Sim, env: Int, first: Outcome, mut rng: Rng
    ) raises -> List[Float64]:
        """Plays `env` on with the continuation policy and returns per-seat scores: the final
        result, a proof met on the way, or an estimate after `plan.depth` decisions."""
        var outcome = first.copy()
        var played = 0
        while not outcome.done:
            if (
                (self.depth > 0 and played >= self.depth)
                or played >= self.max_steps
                or self._out()
            ):
                return self._estimate(sim, env)
            if self.proof_every > 0 and played % self.proof_every == 0:
                var proved = self._proved(sim, env)
                if len(proved) > 0:
                    return proved^
            outcome = self._step(sim, env, self._policy(sim, env, rng))
            played += 1
        return self._scores(outcome)

    def _pair(
        mut self,
        mut sim: Sim,
        env: Int,
        world: Int,
        actions: List[Int],
        seat: Int,
        seed: Int,
    ) raises -> List[Float64]:
        """The acting seat's score for each of `actions` in one world, each continued with the
        same continuation randomness so the only difference is the action. Under a step cap the
        actions share what is left equally; the caller makes sure each can take its first step."""
        var row = List[Float64]()
        for i in range(len(actions)):
            sim.restore(env, world)
            var rng = Rng(seed)
            self.stop_at = 0
            if not self.unbounded and self.step_limit > 0:
                self.stop_at = self.steps + self._left() // (len(actions) - i)
            var outcome = self._step(sim, env, actions[i])
            row.append(self._rollout(sim, env, outcome, rng)[seat])
        self.stop_at = 0
        return row^

    # ---- rollout: paired continuations on shared worlds ------------------------------------------

    def _rollouts(
        mut self,
        mut sim: Sim,
        env: Int,
        root: Int,
        n: Int,
        seat: Int,
        mut result: PlanResult,
    ) raises:
        var actions = List[Int]()
        for a in range(n):
            actions.append(a)
        var totals = List[Float64](length=n, fill=0.0)
        var wins = List[Float64](length=n, fill=0.0)
        for w in range(self.worlds):
            # Every world is played for all actions or not at all, so a world starts only while
            # each action can still take its step.
            if self._left() < n or (w > 0 and self._late()):
                break
            if not self._world(sim, env, root, n):
                continue
            var world = sim.snapshot(env)
            var row: List[Float64]
            try:
                row = self._pair(
                    sim, env, world, actions, seat, Int(self.rng.next() >> 1)
                )
            finally:
                sim.release(world)
            result.evaluations += n
            var top = row[0]
            for value in row:
                top = max(top, value)
            var share = 0
            for value in row:
                share += Int(value == top)
            for a in range(n):
                totals[a] += row[a]
                if row[a] == top:
                    wins[a] += 1.0 / Float64(share)
            result.worlds += 1
        if result.worlds == 0:
            return
        for a in range(n):
            result.values[a] = totals[a] / Float64(result.worlds)
            result.counts[a] = result.worlds
            # The share of worlds in which the action was (jointly) best.
            result.visits.append(wins[a] / Float64(result.worlds))
        result.action = _best(result.values, wins, self.preferred)

    def _holdout(
        mut self,
        mut sim: Sim,
        env: Int,
        root: Int,
        n: Int,
        seat: Int,
        result: PlanResult,
    ) raises -> Json:
        """Scores the chosen action against a baseline on worlds the selection never saw, so the
        estimate is not flattered by having picked the best of several noisy means. The baseline is
        the continuation policy's own move, or the runner-up when the two agree."""
        var before = self.steps
        # The holdout is a check, not part of the search: it runs outside the search budget and its
        # cost is reported on its own.
        self.unbounded = True
        var baseline = self.preferred
        if baseline == result.action:
            var rest = result.values.copy()
            rest[result.action] = -1.0
            baseline = _best(rest, rest, (result.action + 1) % n)
        var pair: List[Int] = [result.action, baseline]
        var chosen = 0.0
        var other = 0.0
        var better = 0
        var worse = 0
        var worlds = 0
        for _ in range(self.holdout_worlds):
            if not self._world(sim, env, root, n):
                continue
            var world = sim.snapshot(env)
            var row: List[Float64]
            try:
                row = self._pair(
                    sim, env, world, pair, seat, Int(self.rng.next() >> 1)
                )
            finally:
                sim.release(world)
            chosen += row[0]
            other += row[1]
            better += Int(row[0] > row[1])
            worse += Int(row[0] < row[1])
            worlds += 1
        var spent = self.steps - before
        self.steps = before
        self.unbounded = False
        self.total_holdout_steps += spent
        var out = Json.obj()
        out.set("worlds", Json(worlds))
        out.set("action", Json(result.action))
        out.set("baseline", Json(baseline))
        out.set("sim_steps", Json(spent))
        if worlds > 0:
            out.set("value", Json(chosen / Float64(worlds)))
            out.set("baseline_value", Json(other / Float64(worlds)))
            out.set("difference", Json((chosen - other) / Float64(worlds)))
        out.set("better", Json(better))
        out.set("worse", Json(worse))
        return out^

    # ---- mcts: information-set search ------------------------------------------------------------

    def _select(self, node: Node) -> Int:
        """PUCT: the action with the best value plus a prior-weighted exploration bonus."""
        var visits = 0
        var total = 0.0
        for a in range(len(node.visits)):
            visits += node.visits[a]
            total += node.total[a]
        var mean = total / Float64(visits) if visits > 0 else 0.5
        var best = 0
        var highest = -1.0e300
        for a in range(len(node.visits)):
            var value = mean
            if node.visits[a] > 0:
                value = node.total[a] / Float64(node.visits[a])
            var score = value + self.c_puct * node.prior[a] * sqrt(
                Float64(visits + 1)
            ) / Float64(1 + node.visits[a])
            if score > highest:
                highest = score
                best = a
        return best

    def _mcts(
        mut self,
        mut sim: Sim,
        env: Int,
        root: Int,
        n: Int,
        seat: Int,
        mut result: PlanResult,
    ) raises:
        # The root is one information set by construction: every sampled world shows the same frame.
        self.nodes[0] = Node(seat, self._priors(sim, env, n))
        # `plan.worlds` worlds are sampled, each when first needed, and visited in turn: about one
        # evaluation per legal action per world, the same as the rollout planner.
        var worlds = List[Int](length=self.worlds, fill=0)
        var tried = List[Bool](length=n, fill=False)
        var first_prior = self._priors(sim, env, n)
        try:
            var limited = self.step_limit > 0 or self.seconds > 0
            for iteration in range(self.worlds * n):
                # Under a limit every root action is looked at once before any is looked at twice,
                # and those first looks share the steps that are left equally.
                var untried = 0
                if limited:
                    for a in range(n):
                        untried += Int(not tried[a])
                if self._left() == 0 or self._left() < untried:
                    break
                if untried == 0 and iteration > 0 and self._late():
                    break
                self.stop_at = 0
                if untried > 0 and self.step_limit > 0:
                    self.stop_at = self.steps + self._left() // untried
                var slot = iteration % self.worlds
                if worlds[slot] < 0:
                    continue
                if worlds[slot] == 0:
                    if not self._world(sim, env, root, n):
                        worlds[slot] = -1
                        continue
                    worlds[slot] = sim.snapshot(env)
                    result.worlds += 1
                else:
                    sim.restore(env, worlds[slot])
                result.evaluations += 1
                var keys = List[Int]()
                var taken = List[Int]()
                var states = List[UInt64]()
                var value: List[Float64]
                var key = 0
                var rng = Rng(Int(self.rng.next() >> 1))
                while True:
                    if len(keys) > 0 and self._out():
                        # The cap fell inside the tree: value this state without another step.
                        value = self._estimate(sim, env)
                        break
                    var action = self._select(self.nodes[key])
                    if untried > 0 and len(keys) == 0:
                        action = -1
                        for a in range(n):
                            if not tried[a] and (
                                action < 0 or first_prior[a] > first_prior[action]
                            ):
                                action = a
                    if len(keys) == 0:
                        tried[action] = True
                    keys.append(key)
                    taken.append(action)
                    var outcome = self._step(sim, env, action)
                    if outcome.done:
                        # A terminal score is exact for every seat.
                        value = self._scores(outcome)
                        break
                    var proved = self._proved(sim, env)
                    if len(proved) > 0:
                        value = proved^
                        break
                    if self.has_state_key:
                        # A state met twice on one path is a loop: stop descending and evaluate it.
                        var state = sim.state_key(env)
                        var repeated = False
                        for earlier in states:
                            if earlier == state:
                                repeated = True
                        if repeated:
                            value = self._evaluate(sim, env, outcome, rng)
                            break
                        states.append(state)
                    # Seats change along the path: each node belongs to the seat to play there and
                    # is keyed by what that seat knows, so worlds it cannot tell apart share
                    # statistics.
                    key = Int(sim.observation_key(env) >> 1) + 1
                    var frame = sim.frame(env)
                    var count = len(frame.action_type)
                    if key not in self.nodes:
                        self.nodes[key] = Node(
                            frame.to_play, self._priors(sim, env, count)
                        )
                        value = self._evaluate(sim, env, outcome, rng)
                        break
                    if len(self.nodes[key].visits) != count or len(keys) >= 64:
                        value = self._evaluate(sim, env, outcome, rng)
                        break
                for i in range(len(keys)):
                    var owner = self.nodes[keys[i]].seat
                    self.nodes[keys[i]].visits[taken[i]] += 1
                    self.nodes[keys[i]].total[taken[i]] += value[owner]
        finally:
            self.stop_at = 0
            for handle in worlds:
                if handle > 0:
                    sim.release(handle)
        if result.worlds == 0:
            return
        var top = self.nodes[0].copy()
        var visits = 0
        for a in range(n):
            visits += top.visits[a]
        var skipped = False
        for a in range(n):
            skipped = skipped or top.visits[a] == 0
        if visits == 0 or (skipped and (self.step_limit > 0 or self.seconds > 0)):
            # A limit too small to look at every action once: choosing among only the actions
            # that happened to be tried would be unfair, so there is no result.
            result.worlds = 0
            return
        var counts = List[Float64]()
        for a in range(n):
            result.counts[a] = top.visits[a]
            if top.visits[a] > 0:
                result.values[a] = top.total[a] / Float64(top.visits[a])
            result.visits.append(Float64(top.visits[a]) / Float64(visits))
            counts.append(Float64(top.visits[a]))
        result.action = _best(counts, result.values, self.preferred)

    def _evaluate(
        mut self, mut sim: Sim, env: Int, outcome: Outcome, mut rng: Rng
    ) raises -> List[Float64]:
        """A leaf's per-seat value: a continuation rollout, or with `plan.leaf = "value"` the
        simulator's estimate alone."""
        if self.leaf == "value":
            return self._estimate(sim, env)
        return self._rollout(sim, env, outcome, rng)

    # ---- beam: the best lines by heuristic value -------------------------------------------------

    def _beam(
        mut self,
        mut sim: Sim,
        env: Int,
        root: Int,
        n: Int,
        seat: Int,
        mut result: PlanResult,
    ) raises:
        var levels = self.depth if self.depth > 0 else 4
        var totals = List[Float64](length=n, fill=0.0)
        var wins = List[Float64](length=n, fill=0.0)
        for w in range(self.worlds):
            if self._left() < n or (w > 0 and self._late()):
                break
            if not self._world(sim, env, root, n):
                continue
            var rng = Rng(Int(self.rng.next() >> 1))
            var complete = 0
            # A line: a saved state (0 once the game is decided), the root action it began with,
            # and its score for the planning seat.
            var handles = List[Int]()
            var firsts = List[Int]()
            var scores = List[Float64]()
            handles.append(sim.snapshot(env))
            firsts.append(-1)
            scores.append(0.0)
            var value = List[Float64](length=n, fill=0.0)
            try:
                for level in range(levels):
                    var cut = False
                    # The first look at every action is finished even when the time is already up
                    # (never past the step cap), so a time limit alone cannot leave nothing.
                    self.patient = level == 0 and result.worlds == 0
                    var next_handles = List[Int]()
                    var next_firsts = List[Int]()
                    var next_scores = List[Float64]()
                    var seen = List[UInt64]()
                    var reached = List[Bool](length=n, fill=False)
                    var open = False
                    try:
                        for line in range(len(handles)):
                            if cut:
                                break
                            if handles[line] == 0:
                                next_handles.append(0)
                                next_firsts.append(firsts[line])
                                next_scores.append(scores[line])
                                continue
                            open = True
                            sim.restore(env, handles[line])
                            var count = len(sim.frame(env).action_type)
                            for a in range(count):
                                # Under a cap a level is expanded whole or dropped, so no line
                                # is judged on a shorter look than its rivals.
                                if self._out():
                                    cut = True
                                    break
                                if a > 0:
                                    sim.restore(env, handles[line])
                                var outcome = self._step(sim, env, a)
                                # Other seats answer with the continuation policy until the
                                # planning seat is asked again.
                                var others = 0
                                while (
                                    not outcome.done
                                    and sim.frame(env).to_play != seat
                                    and others < self.max_steps
                                ):
                                    if self._out():
                                        cut = True
                                        break
                                    outcome = self._step(
                                        sim, env, self._policy(sim, env, rng)
                                    )
                                    others += 1
                                if cut:
                                    break
                                var first = firsts[line] if firsts[line] >= 0 else a
                                if outcome.done:
                                    next_handles.append(0)
                                    next_scores.append(self._scores(outcome)[seat])
                                else:
                                    var proved = self._proved(sim, env)
                                    if len(proved) > 0:
                                        next_handles.append(0)
                                        next_scores.append(proved[seat])
                                    else:
                                        if self.has_state_key:
                                            # Two lines that reach the same state are one line.
                                            # (Lines from different root actions stay apart, so
                                            # each action keeps a value of its own.)
                                            var state = sim.state_key(env) ^ (
                                                UInt64(first + 1) * UInt64(0x9E3779B97F4A7C15)
                                            )
                                            var repeated = False
                                            for earlier in seen:
                                                if earlier == state:
                                                    repeated = True
                                            if repeated:
                                                continue
                                            seen.append(state)
                                        next_scores.append(
                                            self._estimate(sim, env)[seat]
                                        )
                                        next_handles.append(sim.snapshot(env))
                                next_firsts.append(first)
                    finally:
                        for handle in handles:
                            if handle != 0:
                                sim.release(handle)
                        handles.clear()
                    if cut:
                        for handle in next_handles:
                            if handle != 0:
                                sim.release(handle)
                        break
                    if not open:
                        break
                    complete += 1
                    result.evaluations += len(next_scores)
                    # A root action is worth its best line at the deepest level it reached.
                    for i in range(len(next_firsts)):
                        var first = next_firsts[i]
                        if not reached[first] or next_scores[i] > value[first]:
                            value[first] = next_scores[i]
                            reached[first] = True
                    # Keep the best `beam_width` lines; release the rest.
                    firsts.clear()
                    scores.clear()
                    var kept = List[Bool](length=len(next_scores), fill=False)
                    for _ in range(min(self.beam_width, len(next_scores))):
                        var pick = -1
                        for i in range(len(next_scores)):
                            if not kept[i] and (
                                pick < 0 or next_scores[i] > next_scores[pick]
                            ):
                                pick = i
                        kept[pick] = True
                    for i in range(len(next_scores)):
                        if kept[i]:
                            handles.append(next_handles[i])
                            firsts.append(next_firsts[i])
                            scores.append(next_scores[i])
                        elif next_handles[i] != 0:
                            sim.release(next_handles[i])
            finally:
                self.patient = False
                for handle in handles:
                    if handle != 0:
                        sim.release(handle)
            if complete == 0:
                # The cap fell before every action was looked at once: this world decides nothing.
                continue
            var top = value[0]
            for v in value:
                top = max(top, v)
            var share = 0
            for v in value:
                share += Int(v == top)
            for a in range(n):
                totals[a] += value[a]
                if value[a] == top:
                    wins[a] += 1.0 / Float64(share)
            result.worlds += 1
        if result.worlds == 0:
            return
        for a in range(n):
            result.values[a] = totals[a] / Float64(result.worlds)
            result.counts[a] = result.worlds
            result.visits.append(wins[a] / Float64(result.worlds))
        result.action = _best(result.values, wins, self.preferred)
