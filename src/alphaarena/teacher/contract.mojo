"""Teacher provider contract (issue #6).

A teacher answers a query about one simulator state with a `Label`: a chosen legal action, an optional
distribution over the ragged legal-action list of that frame, an optional value for the acting seat, and
the cost of the query. Every teacher declares what it observed: `public` (the acting seat's observation) or
`privileged` (hidden state, for example a reference bot or a planner that restores exact snapshots in a
hidden-information game). Specs:

- `reference`: the simulator's reference bot (`reference_bot` capability), a one-hot label.
- `random`: a uniform distribution over legal actions, useful as a weak control.
- `CHECKPOINT` or `RUN_DIR`: a native `.aa` model; its own model and hint settings come from the checkpoint.
- `planner` or `planner:N`: N sampled hidden worlds; every legal action is continued in each world.
  It needs `sample_hidden` and `snapshot_restore`, sees only what the acting seat could know, and abstains
  when the simulator declines every sample. It never continues from the true hidden state.
- `ensemble:A+B+...`: the mean of member distributions; privileged if any member is.

Recorded human demonstrations are read with `alphaarena.teacher.dataset.read_dataset` and cannot be queried.

Inputs respect each model's assistance settings: `InputView` adds that config's lookahead hints and native
public history, so a checkpoint teacher sees what it was trained on and demonstrations hold exactly the
student's inputs. Callers report every step with `Teacher.record` so histories stay in sync.
"""
from std.math import exp, log, isfinite
from alphaarena.data import Json, Frame, Rng, now, exists
from alphaarena.sim import Sim
from alphaarena.plan import Planner, is_planner
from alphaarena.model import Net, prediction_device
from alphaarena.model.checkpoint import Stream
from alphaarena.hints import add_hints, model_schema
from alphaarena.features.history import HistoryTracker
from alphaarena.features import assistance_manifest


struct InputView(Movable):
    """Model inputs for one config: the simulator frame plus its hints and public history.
    """

    var cfg: Json
    var history: HistoryTracker

    def __init__(out self, cfg: Json, schema: Json) raises:
        self.cfg = cfg.copy()
        self.history = HistoryTracker(cfg, schema)

    def input(mut self, mut sim: Sim, env: Int) raises -> Frame:
        var frame = sim.frame(env)
        add_hints(sim, env, frame, self.cfg)
        if self.history.enabled():
            self.history.sync(env, sim.generation(env), 1)
            self.history.augment(env, frame)
        return frame^

    def record(
        mut self, mut sim: Sim, env: Int, frame: Frame, action: Int
    ) raises:
        """Report that `frame.to_play` took `action` in the raw simulator `frame`.
        """
        if self.history.enabled():
            self.history.sync(env, sim.generation(env), 1)
            self.history.record(env, frame, action)


struct Label(Copyable, Movable):
    """One teacher answer. `action == -1` is an abstention and carries no target.
    """

    var action: Int
    var policy: List[Float64]
    var value: Float64
    var has_value: Bool
    var seconds: Float64
    var sim_steps: Int

    def __init__(out self):
        self.action = -1
        self.policy = []
        self.value = 0
        self.has_value = False
        self.seconds = 0
        self.sim_steps = 0

    def abstained(self) -> Bool:
        return self.action < 0


def softmax(
    logits: List[Float64], temperature: Float64
) raises -> List[Float64]:
    if not len(logits):
        raise Error("no legal actions")
    var peak = logits[0]
    for x in logits:
        if not isfinite(x):
            raise Error("non-finite teacher logit")
        peak = max(peak, x)
    var out = List[Float64]()
    var z = Float64(0)
    for x in logits:
        var e = exp((x - peak) / temperature)
        out.append(e)
        z += e
    for i in range(len(out)):
        out[i] /= z
    return out^


def argmax(values: List[Float64]) -> Int:
    var best = 0
    for i in range(1, len(values)):
        if values[i] > values[best]:
            best = i
    return best


def has_privileged_fields(schema: Json) -> Bool:
    var types = schema["entity_types"]
    for i in range(len(types)):
        var fields = types[i]["fields"]
        for j in range(len(fields)):
            if fields[j]["privileged"].b():
                return True
    return False


def checkpoint_path(spec: String) -> String:
    if exists(String(spec, "/checkpoints/latest.aa")):
        return String(spec, "/checkpoints/latest.aa")
    return spec.copy()


def checkpoint_metadata(path: String) raises -> Json:
    """Read a native checkpoint's metadata without building its model."""
    var stream = Stream(path, "rb")
    if stream.get_text() != "AlphaArena Mojo 1":
        raise Error("Unsupported checkpoint format " + path)
    _ = stream.get_text()
    _ = stream.get_text()
    return Json.parse(stream.get_text())


def checkpoint_config(cfg: Json, metadata: Json) -> Json:
    """The student's config with the checkpoint's own model and hint settings.
    """
    var result = cfg.copy()
    var saved = metadata["config"]
    if saved.kind() == "object":
        for key in ["model", "hints", "history"]:
            if saved.has(key):
                result.set(key, saved[key])
    return result^


struct Teacher(Movable):
    var spec: String
    var kind: String
    var observation: String
    var cfg: Json
    var configs: List[Json]
    var views: List[InputView]
    var nets: List[Net]
    var members: List[String]
    var temperature: Float64
    var search: Optional[Planner]
    var rng: Rng
    var queries: Int
    var abstentions: Int
    var seconds: Float64
    var sim_steps: Int
    var provenance: Json

    def __init__(out self, spec: String, schema: Json, cfg: Json) raises:
        self.spec = spec.copy()
        self.cfg = cfg.copy()
        self.configs = []
        self.views = []
        self.nets = []
        self.members = []
        self.temperature = cfg.path("teacher.temperature").f(1)
        self.search = None
        self.rng = Rng(cfg.path("teacher.seed").i() ^ 0x7EAC4E5)
        self.queries = 0
        self.abstentions = 0
        self.seconds = 0
        self.sim_steps = 0
        self.provenance = Json.obj()
        self.provenance.set("spec", Json(spec))
        var hidden = has_privileged_fields(schema)
        var names = List[String]()
        if spec.startswith("ensemble:"):
            self.kind = "ensemble"
            for part in String(spec[byte=9:]).split("+"):
                if part:
                    names.append(String(part))
            if len(names) < 2:
                raise Error("an ensemble teacher needs at least two members")
        elif is_planner(spec) or spec == "planner" or spec.startswith("planner:"):
            self.kind = "planner"
            var name = spec.copy()
            var settings = cfg.copy()
            if not is_planner(spec):
                var worlds = Int(String(spec[byte=8:])) if spec.startswith(
                    "planner:"
                ) else cfg.path("teacher.planner_rollouts").i(4)
                var limits = cfg["plan"]
                limits.set("worlds", Json(worlds))
                settings.set("plan", limits)
                name = "rollout:" + cfg.path("teacher.planner_policy").s("reference")
            var search = Planner(name, schema, settings, cfg.path("eval.device").s("cpu"))
            search.rng = self.rng.copy()
            self.provenance.set("worlds", Json(search.worlds))
            self.provenance.set("continuation", Json(search.continuation))
            self.provenance.set("search", search.describe())
            self.search = search^
        elif spec == "reference" or spec == "random":
            self.kind = spec.copy()
            if spec == "reference" and not has_capability(
                schema, "reference_bot"
            ):
                raise Error("simulator has no reference bot")
        elif spec.startswith("recorded:"):
            raise Error(
                "recorded demonstrations are read with teacher-check and"
                " cannot answer new queries"
            )
        else:
            self.kind = "checkpoint"
        if self.kind == "ensemble":
            for name in names:
                self.members.append(name.copy())
        else:
            self.members.append(spec.copy())
        var privileged = False
        var checkpoints = Json.array()
        for member in self.members:
            if is_planner(member) or member == "planner" or member.startswith("planner:"):
                if self.kind == "ensemble":
                    raise Error("ensembles combine reference and checkpoints")
            elif member == "reference":
                privileged = privileged or hidden
                if member == "reference" and not has_capability(
                    schema, "reference_bot"
                ):
                    raise Error("simulator has no reference bot")
                if self.kind == "ensemble" and member != "reference":
                    raise Error("ensembles combine reference and checkpoints")
            elif member == "random":
                pass
            else:
                var path = checkpoint_path(member)
                if not exists(path):
                    raise Error("teacher checkpoint not found: " + member)
                var metadata = checkpoint_metadata(path)
                if metadata["game"].s(schema["game"].s()) != schema["game"].s():
                    raise Error("teacher checkpoint is for a different game")
                var teacher_cfg = checkpoint_config(cfg, metadata)
                privileged = privileged or teacher_cfg.path("hints.lookahead.enabled").b()
                var net = Net(
                    model_schema(schema, teacher_cfg),
                    teacher_cfg,
                    prediction_device(cfg.path("eval.device").s("cpu")),
                )
                _ = net.load(path, cfg.path("eval.use_ema").b(True))
                self.nets.append(net^)
                self.views.append(InputView(teacher_cfg, schema))
                var assistance = assistance_manifest(teacher_cfg, schema)
                self.configs.append(teacher_cfg^)
                var entry = Json.obj()
                entry.set("path", Json(path))
                entry.set("version", metadata["version"])
                entry.set("assistance", assistance)
                checkpoints.push(entry)
        self.observation = "privileged" if privileged else "public"
        self.provenance.set("kind", Json(self.kind))
        self.provenance.set("observation", Json(self.observation))
        if len(checkpoints):
            self.provenance.set("checkpoints", checkpoints)
            self.provenance.set("temperature", Json(self.temperature))

    def allowed(self, cfg: Json) -> Bool:
        """Whether the declared information constraint admits this teacher."""
        return (
            cfg.path("teacher.information").s("any") != "public"
            or self.observation == "public"
        )

    def cost(self) -> Json:
        var out = Json.obj()
        out.set("queries", Json(self.queries))
        out.set("abstentions", Json(self.abstentions))
        out.set("seconds", Json(self.seconds))
        out.set("sim_steps", Json(self.sim_steps))
        out.set(
            "ms_per_query",
            Json(
                1000 * self.seconds / Float64(self.queries)
            ) if self.queries else Json(),
        )
        return out^

    def _member(
        mut self, mut sim: Sim, env: Int, index: Int, n: Int, mut label: Label
    ) raises -> List[Float64]:
        ref member = self.members[index]
        if member == "random":
            return List[Float64](length=n, fill=1.0 / Float64(n))
        if member == "reference":
            var action = sim.reference(env)
            if action < 0 or action >= n:
                raise Error("reference bot chose an illegal action")
            var policy = List[Float64](length=n, fill=0.0)
            policy[action] = 1
            return policy^
        if is_planner(member) or member == "planner" or member.startswith("planner:"):
            return self._plan(sim, env, n, label)
        var slot = 0
        for i in range(index):
            var other = self.members[i].copy()
            if (
                other != "random"
                and other != "reference"
                and other != "planner"
                and not other.startswith("planner:")
            ):
                slot += 1
        var frame = self.views[slot].input(sim, env)
        var output = self.nets[slot].predict(frame)
        var logits = List[Float64]()
        for x in output[0]:
            logits.append(Float64(x))
        if len(logits) != n:
            raise Error("teacher model returned the wrong number of actions")
        if self.kind != "ensemble":
            label.value = Float64(output[1])
            label.has_value = True
        return softmax(logits, self.temperature)

    def _plan(
        mut self, mut sim: Sim, env: Int, n: Int, mut label: Label
    ) raises -> List[Float64]:
        """Use the same visits and action as online planning, including its tie break."""
        var result = self.search.value().teach(sim, env)
        label.sim_steps = result.path("cost.sim_steps").i() + result.path("holdout.sim_steps").i()
        var policy = List[Float64]()
        if result["abstained"].b():
            return policy^
        label.action = result["action"].i()
        if result["counts"][label.action].i() > 0:
            label.value = result["values"][label.action].f()
            label.has_value = True
        for i in range(n):
            policy.append(result["visits"][i].f())
        return policy^

    def record(
        mut self, mut sim: Sim, env: Int, frame: Frame, action: Int
    ) raises:
        """Report a step taken in `env` (by anyone) so checkpoint teachers keep their public history.
        """
        for i in range(len(self.views)):
            self.views[i].record(sim, env, frame, action)

    def label(mut self, mut sim: Sim, env: Int) raises -> Label:
        """Query the teacher at the current state of `env` without changing it.

        An abstention (`action == -1`) is still charged as a query.
        """
        var start = now()
        var label = Label()
        var n = len(sim.frame(env).action_id)
        if n == 0:
            raise Error("no legal actions")
        var mean = List[Float64](length=n, fill=0.0)
        var abstain = False
        for i in range(len(self.members)):
            var policy = self._member(sim, env, i, n, label)
            if not len(policy):
                abstain = True
                break
            for j in range(n):
                mean[j] += policy[j] / Float64(len(self.members))
        if not abstain:
            label.policy = mean^
            if self.kind != "planner":
                label.action = argmax(label.policy)
        else:
            label.has_value = False
            self.abstentions += 1
        label.seconds = now() - start
        self.queries += 1
        self.seconds += label.seconds
        self.sim_steps += label.sim_steps
        return label^


def has_capability(schema: Json, name: String) -> Bool:
    var caps = schema["capabilities"]
    for i in range(len(caps)):
        if caps[i].s() == name:
            return True
    return False
