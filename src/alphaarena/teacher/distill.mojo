"""Behavior cloning and the decaying imitation term used alongside PPO (issue #20).

The imitation loss is the forward KL divergence KL(teacher || student) over the frame's legal actions,
which equals cross-entropy minus the teacher's entropy. Its logit gradient is `p - q`. Hard labels use a
one-hot `q`. Demonstrations never enter the PPO batch, so they cannot change behavior log probabilities,
advantages or clipping ratios: the imitation gradient is added to the same minibatch before one optimizer
step. With `distill.weight = 0` the learner is bit-for-bit identical to plain PPO.
"""
from std.math import exp, log, isfinite
from std.sys import has_accelerator, num_logical_cores, simd_width_of
from max.algorithm import parallelize
from alphaarena.data import Json, Rng, now, exists, mkdir, append_text
from alphaarena.model import Net, FramePointer, frame_pointer
from alphaarena.model.gpu import (
    GpuEngine,
    FP,
    FM,
    IP,
    BLOCK,
    grid,
    gid,
    H_LOSS,
    F_LOSS,
    F_LOGITS,
    F_DLOG,
    I_ASTART,
    I_ACOUNT,
    limit_device_memory,
)
from alphaarena.model.gpu_value import GpuValue, V_OUT, V_DOUT
from alphaarena.model.tape import Vec, zeros, add_into
from alphaarena.schema import schema_hash
from alphaarena.hints import model_schema
from .dataset import Demo, read_datasets


def k_imitation(
    io: FM,
    logits: FP,
    values: FP,
    dlog: FM,
    dvalue: FM,
    starts: IP,
    counts: IP,
    frames: Int32,
    size: Float64,
    weight: Float64,
    value_coef: Float64,
    shift: Float32,
    scale: Float32,
):
    """Hard-target KL(teacher || student) + optional value MSE on device logits and values."""
    var i = gid()
    if i >= frames:
        return
    var row = io.unsafe_bitcast[Float64]().unsafe_offset(i * 5)
    var action = Int32(row[unsafe_offset=0])
    var has_val = row[unsafe_offset=1]
    var target_val = row[unsafe_offset=2]
    var start = starts[unsafe_offset=i]
    var end = start + counts[unsafe_offset=i]
    var peak = Float64(logits[unsafe_offset=start])
    var finite = True
    for j in range(start, end):
        var v = logits[unsafe_offset=j]
        finite = finite and isfinite(v)
        peak = max(peak, Float64(v))
    var z: Float64 = 0
    for j in range(start, end):
        z += exp(Float64(logits[unsafe_offset=j]) - peak)
    var lse = peak + log(z)
    var best = start
    var best_lp = Float64(logits[unsafe_offset=start]) - lse
    for j in range(start, end):
        var lp = Float64(logits[unsafe_offset=j]) - lse
        if lp > best_lp:
            best_lp = lp
            best = j
        var q: Float64 = 1 if j == start + action else 0
        dlog[unsafe_offset=j] = Float32(weight * (exp(lp) - q) / size)
    var loss = -(Float64(logits[unsafe_offset=start + action]) - lse)
    var value_loss: Float64 = 0
    var dv = Float32(0)
    if has_val != 0 and value_coef > 0:
        var diff = Float64(shift + scale * values[unsafe_offset=i]) - target_val
        value_loss = diff * diff
        dv = Float32(2 * weight * value_coef * diff / size) * scale
    dvalue[unsafe_offset=i] = dv
    row[unsafe_offset=0] = loss
    row[unsafe_offset=1] = value_loss
    row[unsafe_offset=2] = Float64(best == start + action)
    row[unsafe_offset=3] = 0
    row[unsafe_offset=4] = Float64(1) if finite else Float64(-1)


def device_imitation_loss(
    mut engine: GpuEngine,
    head: GpuValue,
    demos: List[Demo],
    order: List[Int],
    begin: Int,
    size: Int,
    weight: Float64,
    value_coef: Float64,
    shift: Float32,
    scale: Float32,
    mut loss: Float64,
    mut value_loss: Float64,
    mut agree: Int,
) raises -> Bool:
    var n = engine.frames
    var io = engine.host(H_LOSS).unsafe_bitcast[Float64]()
    for i in range(n):
        ref demo = demos[order[begin + i]]
        var actions = engine.action_at[i + 1] - engine.action_at[i]
        if (
            actions != len(demo.frame.action_id)
            or demo.action < 0
            or demo.action >= actions
        ):
            engine.ctx.synchronize()
            raise Error("demonstration does not match the student's action list")
        io[unsafe_offset=i * 5] = Float64(demo.action)
        io[unsafe_offset=i * 5 + 1] = Float64(1) if (
            demo.has_value and value_coef > 0
        ) else Float64(0)
        io[unsafe_offset=i * 5 + 2] = demo.value
        io[unsafe_offset=i * 5 + 3] = 0
        io[unsafe_offset=i * 5 + 4] = 0
    engine.upload(H_LOSS, F_LOSS, 10 * n)
    engine.ctx.enqueue_function[k_imitation](
        engine.fbuf[F_LOSS],
        engine.fbuf[F_LOGITS],
        head.fbuf[V_OUT],
        engine.fbuf[F_DLOG],
        head.fbuf[V_DOUT],
        engine.index(I_ASTART, n),
        engine.index(I_ACOUNT, n),
        Int32(n),
        Float64(size),
        weight,
        value_coef,
        shift,
        scale,
        grid_dim=grid(n),
        block_dim=BLOCK,
    )
    engine.download(F_LOSS, H_LOSS, 10 * n)
    head.backward(engine, True)
    engine.backward(True)
    for i in range(n):
        if io[unsafe_offset=i * 5 + 4] < 0:
            raise Error("non-finite action logit")
        var l = io[unsafe_offset=i * 5]
        var vl = io[unsafe_offset=i * 5 + 1]
        if not isfinite(l) or not isfinite(vl):
            return False
        loss += l
        value_loss += vl
        agree += Int(io[unsafe_offset=i * 5 + 2] > 0.5)
    return True


def _zero_local(mut local: List[List[Vec]]):
    if not len(local) or not len(local[0]):
        return
    comptime W = simd_width_of[DType.float32]()
    var nw = len(local)

    def zero_worker(w: Int) {mut local}:
        for i in range(len(local[w])):
            var g = local[w][i].unsafe_ptr()
            var n = len(local[w][i])
            var k = 0
            while k + W <= n:
                g.unsafe_store(k, SIMD[DType.float32, W](0))
                k += W
            while k < n:
                g[unsafe_offset=k] = 0
                k += 1

    if nw > 1:
        parallelize(zero_worker, nw, nw)
    else:
        zero_worker(0)


def _merge_local(mut net: Net, local: List[List[Vec]], workers: Int):
    if not len(local) or not len(local[0]):
        return
    var np = len(net.grads)

    def merge_param(i: Int) {mut net, ref local, var workers}:
        var n = len(net.grads[i])
        var dst = net.grads[i].unsafe_ptr()
        for w in range(workers):
            add_into(dst, local[w][i].unsafe_ptr(), n)

    if workers > 1:
        parallelize(merge_param, np, min(np, workers))
    else:
        for i in range(np):
            merge_param(i)


def imitation_batch(
    mut net: Net,
    demos: List[Demo],
    order: List[Int],
    start: Int,
    count: Int,
    soft: Bool,
    weight: Float64,
    value_coef: Float64,
    mut local: List[List[Vec]],
    threads: Int,
    zero_device: Bool,
    mut loss: Float64,
    mut value_loss: Float64,
    mut agree: Int,
) raises -> Bool:
    """Compute and accumulate imitation gradients over `order[start : start + count]`.
    Uses batched GPU execution when `net.gpu` is present, or parallel CPU workers otherwise."""
    if count <= 0:
        return True
    if net.gpu:
        comptime if has_accelerator():
            _zero_local(local)
            if zero_device:
                net.zero_device_grads()
            var all_hard = True
            if soft:
                for k in range(start, start + count):
                    if len(demos[order[k]].policy):
                        all_hard = False
                        break
            var resident = (
                all_hard
                and not net.gpu.value().host_value
                and net.gpu.value().embedding.stride > 0
            )
            var frames = List[FramePointer](capacity=count)
            for k in range(start, start + count):
                frames.append(frame_pointer(demos[order[k]].frame))
            var first = 0
            var workers = max(1, len(local))
            while first < count:
                var end = net.batch_end(frames, first)
                var part = List[FramePointer](capacity=end - first)
                for j in range(first, end):
                    part.append(frames[j])
                var staged = net.forward_batch(part, True, workers, resident)
                if resident:
                    ref stats = net.params[net.value_norm].value
                    if not device_imitation_loss(
                        net.gpu.value(),
                        net.gpu_value.value(),
                        demos,
                        order,
                        start + first,
                        count,
                        weight,
                        value_coef,
                        stats[0],
                        stats[1],
                        loss,
                        value_loss,
                        agree,
                    ):
                        return False
                else:
                    var d_logits = List[List[Float32]](capacity=end - first)
                    var d_values = List[Float32](capacity=end - first)
                    for j in range(first, end):
                        ref demo = demos[order[start + j]]
                        var term = imitation_objective(
                            demo,
                            staged.logits[j - first],
                            Float64(staged.values[j - first]),
                            soft,
                            weight,
                            value_coef,
                            count,
                        )
                        if not isfinite(term.loss) or not isfinite(
                            term.value_loss
                        ):
                            return False
                        loss += term.loss
                        value_loss += term.value_loss
                        agree += Int(term.agree)
                        d_values.append(term.d_value)
                        d_logits.append(term.d_logits.copy())
                    net.backward_batch(staged, d_logits, d_values, local)
                first = end
            _merge_local(net, local, len(local))
            if not net.device_optimizer:
                net.add_device_grads()
            return True
    if threads > 1 and count > 1 and len(local) >= 2:
        var workers = min(len(local), count)
        var sums = List[Float64](length=3 * workers, fill=0)
        var failed = List[Bool](length=workers, fill=False)
        var errors = List[String](length=workers, fill=String())
        comptime W = simd_width_of[DType.float32]()

        def work(w: Int) {
            ref net,
            ref demos,
            ref order,
            mut local,
            mut sums,
            mut failed,
            mut errors,
            var start,
            var count,
            var workers,
            var soft,
            var weight,
            var value_coef,
        }:
            ref grads = local[w]
            for i in range(len(grads)):
                var g = grads[i].unsafe_ptr()
                var n = len(grads[i])
                var k = 0
                while k + W <= n:
                    g.unsafe_store(k, SIMD[DType.float32, W](0))
                    k += W
                while k < n:
                    g[unsafe_offset=k] = 0
                    k += 1
            var l_sum = Float64(0)
            var v_sum = Float64(0)
            var a_sum = 0
            var j = start + w
            try:
                while j < start + count:
                    ref demo = demos[order[j]]
                    var forward = net.forward_cpu(demo.frame, True)
                    var out = forward.outputs()
                    var term = imitation_objective(
                        demo,
                        out[0],
                        Float64(out[1]),
                        soft,
                        weight,
                        value_coef,
                        count,
                    )
                    if not isfinite(term.loss) or not isfinite(term.value_loss):
                        failed[w] = True
                        return
                    net.propagate_into(
                        forward^, term.d_logits, term.d_value, grads
                    )
                    l_sum += term.loss
                    v_sum += term.value_loss
                    a_sum += Int(term.agree)
                    j += workers
                sums[3 * w] = l_sum
                sums[3 * w + 1] = v_sum
                sums[3 * w + 2] = Float64(a_sum)
            except error:
                errors[w] = String(error)
                failed[w] = True

        parallelize(work, workers, workers)
        for w in range(workers):
            if errors[w]:
                raise Error(errors[w])
        for w in range(workers):
            if failed[w]:
                return False
        _merge_local(net, local, workers)
        for w in range(workers):
            loss += sums[3 * w]
            value_loss += sums[3 * w + 1]
            agree += Int(sums[3 * w + 2])
        return True
    for k in range(start, start + count):
        ref demo = demos[order[k]]
        var forward = net.forward(demo.frame, True)
        var out = forward.outputs()
        var term = imitation_objective(
            demo, out[0], Float64(out[1]), soft, weight, value_coef, count
        )
        if not isfinite(term.loss) or not isfinite(term.value_loss):
            return False
        net.propagate(forward^, term.d_logits, term.d_value)
        loss += term.loss
        value_loss += term.value_loss
        agree += Int(term.agree)
    return True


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
        var empty = List[List[Vec]]()
        if net.gpu:
            var all_device = (
                not net.gpu.value().host_value
                and net.gpu.value().embedding.stride > 0
            )
            var g = List[Vec]()
            for i in range(0 if all_device else len(net.grads)):
                g.append(zeros(len(net.grads[i])))
            empty.append(g^)
        return self.accumulate_batched(net, version, epoch, batch, empty, 1)

    def accumulate_batched(
        mut self,
        mut net: Net,
        version: Int,
        epoch: Int,
        batch: Int,
        mut local: List[List[Vec]],
        threads: Int,
    ) raises -> Bool:
        """Add one imitation minibatch's gradient to `net` using batched GPU or parallel CPU
        workers. Reuses `local` gradient buffers. When `net.device_optimizer` is active, device
        gradients accumulate directly onto the PPO gradients already on the GPU."""
        var w = self.weight(version)
        var rng = Rng(
            (self.seed * 1000003)
            ^ (version * 7919)
            ^ (epoch * 104729)
            ^ (batch * 15485863)
            ^ 0xD15711
        )
        var chosen = List[Int](capacity=self.per_batch)
        for _ in range(self.per_batch):
            chosen.append(rng.rand(len(self.demos)))
        var loss = Float64(0)
        var value_loss = Float64(0)
        var agree = 0
        if not imitation_batch(
            net,
            self.demos,
            chosen,
            0,
            self.per_batch,
            self.soft,
            w,
            self.value_coef,
            local,
            threads,
            not net.device_optimizer,
            loss,
            value_loss,
            agree,
        ):
            return False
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
    var tc = cfg["train"]
    limit_device_memory(tc["device_memory_mb"].i(2048), replace=False)
    var net = Net(inputs, cfg, tc["device"].s("cpu"))
    var use_device_opt = Bool(net.gpu) and tc["gpu_optimizer"].b()
    net.size_learner(use_device_opt)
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
    var req_threads = tc["learner_threads"].i()
    var threads = req_threads if req_threads > 0 else max(1, num_logical_cores())
    var local = List[List[Vec]]()
    if threads >= 2 or net.gpu:
        var all_device = (
            net.gpu
            and not net.gpu.value().host_value
            and net.gpu.value().embedding.stride > 0
        )
        for _ in range(threads):
            var g = List[Vec]()
            for i in range(0 if all_device else len(net.grads)):
                g.append(zeros(len(net.grads[i])))
            local.append(g^)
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
        if use_device_opt:
            _ = net.begin_device_optimizer()
        for first in range(0, len(order), size):
            var count = min(size, len(order) - first)
            net.zero_grad()
            var batch_loss = Float64(0)
            var batch_value = Float64(0)
            var batch_agree = 0
            var good = imitation_batch(
                net,
                demos,
                order,
                first,
                count,
                soft,
                1,
                value_coef,
                local,
                threads,
                True,
                batch_loss,
                batch_value,
                batch_agree,
            )
            var norm = net.update(lr, clip, threads) if good else Float64(-1)
            if norm < 0:
                net.zero_grad()
                net.zero_device_grads()
                skipped += 1
                continue
            total += batch_loss
            agree += batch_agree
            net.update_ema_device(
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
