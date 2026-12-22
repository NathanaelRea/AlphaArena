"""Behavior cloning and the decaying imitation term used alongside PPO (issue #20).

The imitation loss is the forward KL divergence KL(teacher || student) over the frame's legal actions,
which equals cross-entropy minus the teacher's entropy. Its logit gradient is `p - q`. Hard labels use a
one-hot `q`. Demonstrations never enter the PPO batch, so they cannot change behavior log probabilities,
advantages or clipping ratios: the imitation gradient is added to the same minibatch before one optimizer
step. With `distill.weight = 0` the learner is bit-for-bit identical to plain PPO.
"""
from std.math import exp, log, isfinite
from alphaarena.data import Json, Rng, now, exists, mkdir, append_text
from alphaarena.model import Net, prediction_device
from alphaarena.schema import schema_hash
from alphaarena.hints import model_schema
from .dataset import Demo, read_datasets


def log_softmax(logits: List[Float32]) raises -> List[Float64]:
    if not len(logits):
        raise Error("no legal actions")
    var peak = Float64(logits[0])
    for x in logits:
        if not isfinite(x):
            raise Error("non-finite action logit")
        peak = max(peak, Float64(x))
    var z = Float64(0)
    for x in logits:
        z += exp(Float64(x) - peak)
    var out = List[Float64]()
    var shift = peak + log(z)
    for x in logits:
        out.append(Float64(x) - shift)
    return out^


def target_of(demo: Demo, soft: Bool, n: Int) raises -> List[Float64]:
    if n != len(demo.frame.action_id) or demo.action < 0:
        raise Error("demonstration does not match the student's action list")
    if soft and len(demo.policy):
        return demo.policy.copy()
    var q = List[Float64](length=n, fill=0.0)
    q[demo.action] = 1
    return q^


@fieldwise_init
struct Imitation(Copyable, Movable):
    var loss: Float64
    var agree: Bool
    var value_loss: Float64
    var d_logits: List[Float32]
    var d_value: Float32


def imitation_objective(
    demo: Demo,
    logits: List[Float32],
    value: Float64,
    soft: Bool,
    weight: Float64,
    value_coef: Float64,
    size: Int,
) raises -> Imitation:
    """Weighted KL(teacher || student) per sample, averaged over `size` samples, with optional value MSE.
    """
    var lp = log_softmax(logits)
    var q = target_of(demo, soft, len(lp))
    var loss = Float64(0)
    var best = 0
    var grad = List[Float32]()
    for i in range(len(lp)):
        if q[i] > 0:
            loss += q[i] * (log(q[i]) - lp[i])
        if lp[i] > lp[best]:
            best = i
        grad.append(Float32(weight * (exp(lp[i]) - q[i]) / Float64(size)))
    var value_loss = Float64(0)
    var d_value = Float32(0)
    if demo.has_value and value_coef > 0:
        var diff = value - demo.value
        value_loss = diff * diff
        d_value = Float32(2 * weight * value_coef * diff / Float64(size))
    return Imitation(loss, best == demo.action, value_loss, grad^, d_value)


def weight_at(cfg: Json, version: Int) -> Float64:
    """Linear decay from `distill.weight` to `distill.weight_final` over `distill.decay_updates`.
    """
    var dc = cfg["distill"]
    var first = dc["weight"].f()
    var span = dc["decay_updates"].i()
    if span <= 0:
        return first
    var last = dc["weight_final"].f()
    var t = min(Float64(1), Float64(version) / Float64(span))
    return first + (last - first) * t


struct Distiller(Movable):
    """Samples labeled demonstrations into PPO minibatches. Inactive unless the weight is positive.
    """

    var cfg: Json
    var demos: List[Demo]
    var per_batch: Int
    var soft: Bool
    var value_coef: Float64
    var seed: Int
    var sums: Json

    def __init__(out self):
        self.cfg = Json.obj()
        self.demos = []
        self.per_batch = 0
        self.soft = True
        self.value_coef = 0
        self.seed = 0
        self.sums = Json.obj()

    def __init__(out self, cfg: Json, schema: Json) raises:
        self.cfg = cfg.copy()
        self.demos = []
        self.per_batch = cfg.path("distill.labels_per_minibatch").i(64)
        self.soft = cfg.path("distill.targets").s("soft") == "soft"
        self.value_coef = cfg.path("distill.value_coef").f()
        self.seed = cfg.path("distill.seed").i()
        self.sums = Json.obj()
        var dc = cfg["distill"]
        if dc.kind() == "object" and (
            dc["weight"].f() > 0 or dc["weight_final"].f() > 0
        ):
            for demo in read_datasets(dc["data"], cfg, schema):
                if demo.labeled():
                    self.demos.append(demo.copy())
            if not len(self.demos):
                raise Error("distill.data contains no labeled demonstrations")

    def weight(self, version: Int) -> Float64:
        if not len(self.demos):
            return 0
        return weight_at(self.cfg, version)

    def active(self, version: Int) -> Bool:
        return self.weight(version) > 0

    def begin(mut self):
        self.sums = Json.obj()

    def accumulate(
        mut self, mut net: Net, version: Int, epoch: Int, batch: Int
    ) raises -> Bool:
        """Add one imitation minibatch's gradient to `net`. Returns False on a non-finite loss.
        """
        var w = self.weight(version)
        var rng = Rng(
            (self.seed * 1000003)
            ^ (version * 7919)
            ^ (epoch * 104729)
            ^ (batch * 15485863)
            ^ 0xD15711
        )
        var loss = Float64(0)
        var value_loss = Float64(0)
        var agree = 0
        for _ in range(self.per_batch):
            ref demo = self.demos[rng.rand(len(self.demos))]
            var forward = net.forward(demo.frame, True)
            var out = forward.outputs()
            var term = imitation_objective(
                demo,
                out[0],
                Float64(out[1]),
                self.soft,
                w,
                self.value_coef,
                self.per_batch,
            )
            if not isfinite(term.loss) or not isfinite(term.value_loss):
                return False
            net.propagate(forward^, term.d_logits, term.d_value)
            loss += term.loss
            value_loss += term.value_loss
            agree += Int(term.agree)
        var n = Float64(self.per_batch)
        self.sums.set("loss", Json(self.sums["loss"].f() + loss / n))
        self.sums.set("value", Json(self.sums["value"].f() + value_loss / n))
        self.sums.set(
            "agree", Json(self.sums["agree"].f() + Float64(agree) / n)
        )
        self.sums.set("batches", Json(self.sums["batches"].i() + 1))
        return True

    def report(self, version: Int, mut stats: Json):
        var w = self.weight(version)
        stats.set("imitation_weight", Json(w))
        if w <= 0:
            return
        var batches = max(1, self.sums["batches"].i())
        stats.set(
            "loss_imitation", Json(self.sums["loss"].f() / Float64(batches))
        )
        stats.set(
            "teacher_agreement",
            Json(self.sums["agree"].f() / Float64(batches)),
        )
        if self.value_coef > 0:
            stats.set(
                "loss_imitation_value",
                Json(self.sums["value"].f() / Float64(batches)),
            )
        stats.set(
            "imitation_labels", Json(self.sums["batches"].i() * self.per_batch)
        )


def clone(
    cfg: Json,
    schema: Json,
    run_dir: String,
    start: String,
    seconds_limit: Float64 = 0,
) raises -> Json:
    """Supervised pretraining on `distill.data` for `distill.pretrain_epochs` epochs.

    Writes `run_dir/checkpoints/latest.aa` (version 0, so `train --resume run_dir` continues with PPO)
    after every epoch and `run_dir/clone.jsonl` per epoch. An interrupted run resumes at the next epoch.
    `start` optionally names the checkpoint to begin from. With `seconds_limit > 0` no new epoch starts
    once that much pretraining time has been spent.
    """
    var dc = cfg["distill"]
    var epochs = dc["pretrain_epochs"].i()
    if epochs < 1:
        raise Error("cloning needs distill.pretrain_epochs >= 1")
    var demos = List[Demo]()
    for demo in read_datasets(dc["data"], cfg, schema):
        if demo.labeled():
            demos.append(demo.copy())
    if not len(demos):
        raise Error("distill.data contains no labeled demonstrations")
    var inputs = model_schema(schema, cfg)
    var net = Net(
        inputs, cfg, prediction_device(cfg.path("train.device").s())
    )
    var latest = run_dir + "/checkpoints/latest.aa"
    var metadata = Json.obj()
    if exists(latest):
        metadata = net.load(latest, False)
    elif start:
        metadata = net.load(start, False)
        metadata.set("pretrain", Json.obj())
    var done = metadata.path("pretrain.epochs").i()
    metadata.set("game", schema["game"])
    metadata.set("schema_hash", Json(schema_hash(schema)))
    metadata.set("config", cfg)
    if not metadata.has("version"):
        metadata.set("version", Json(0))
    mkdir(run_dir + "/checkpoints")
    var lr = dc["pretrain_lr"].f()
    if lr <= 0:
        lr = cfg.path("train.lr").f()
    var size = dc["pretrain_minibatch"].i()
    var soft = dc["targets"].s() == "soft"
    var value_coef = dc["value_coef"].f()
    var clip = cfg.path("train.max_grad_norm").f()
    var decay = cfg.path("train.ema_decay").f()
    var seconds = metadata.path("pretrain.seconds").f()
    var summary = Json.obj()
    for epoch in range(done, epochs):
        if seconds_limit > 0 and epoch > 0 and seconds >= seconds_limit:
            break
        var tick = now()
        var order = List[Int]()
        for i in range(len(demos)):
            order.append(i)
        var rng = Rng((dc["seed"].i() * 1000003) ^ (epoch * 7919) ^ 0xC10E)
        for i in range(len(order) - 1, 0, -1):
            var j = rng.rand(i + 1)
            var temp = order[i]
            order[i] = order[j]
            order[j] = temp
        var total = Float64(0)
        var agree = 0
        var skipped = 0
        for first in range(0, len(order), size):
            var count = min(size, len(order) - first)
            net.zero_grad()
            var good = True
            var batch_loss = Float64(0)
            var batch_agree = 0
            for k in range(first, first + count):
                ref demo = demos[order[k]]
                var forward = net.forward(demo.frame, True)
                var out = forward.outputs()
                var term = imitation_objective(
                    demo, out[0], Float64(out[1]), soft, 1, value_coef, count
                )
                if not isfinite(term.loss):
                    good = False
                    break
                net.propagate(forward^, term.d_logits, term.d_value)
                batch_loss += term.loss
                batch_agree += Int(term.agree)
            var norm = net.update(lr, clip) if good else Float64(-1)
            if norm < 0:
                net.zero_grad()
                skipped += 1
                continue
            total += batch_loss
            agree += batch_agree
            net.update_ema(
                min(
                    decay,
                    Float64(net.step_count + 1) / Float64(net.step_count + 10),
                )
            )
        seconds += now() - tick
        var pretrain = Json.obj()
        pretrain.set("epochs", Json(epoch + 1))
        pretrain.set("labels", Json(len(demos)))
        pretrain.set("seconds", Json(seconds))
        metadata.set("pretrain", pretrain)
        net.save(latest, metadata)
        summary = Json.obj()
        summary.set("epoch", Json(epoch + 1))
        summary.set("labels", Json(len(demos)))
        summary.set("loss_imitation", Json(total / Float64(len(demos))))
        summary.set(
            "teacher_agreement", Json(Float64(agree) / Float64(len(demos)))
        )
        summary.set("skipped", Json(skipped))
        summary.set("seconds", Json(seconds))
        append_text(run_dir + "/clone.jsonl", summary.dump() + "\n")
    summary.set("run_dir", Json(run_dir))
    summary.set("checkpoint", Json(latest))
    summary.set("epochs", Json(epochs))
    summary.set("seconds", Json(seconds))
    return summary^
