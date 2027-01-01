# Adapted from AlphaDefect (https://github.com/hmty-CHEN/AlphaDefect-Public, MIT, (c) 2026 Qiyue Chen), python/sts2rl/train.py at 51b6ccb.
"""Clipped PPO, with behavior values and log probabilities held fixed for all epochs."""
from std.math import exp, log, sqrt, isfinite, expm1, log1p, cos, pi
from std.sys import num_logical_cores, has_accelerator, simd_width_of
from .gpu_loss import device_loss
from max.algorithm import parallelize
from alphaarena.data import Json, Rng, now
from alphaarena.model import Net, FramePointer, frame_pointer
from alphaarena.model.tape import Vec, zeros, add_into
from alphaarena.teacher.distill import Distiller
from .throttle import TrainingPacer
from .rollout import Step, Batch, Reward, gae, log_probs


def learner_threads(tc: Json, net: Net) -> Int:
    """Threads for the gradient of one minibatch: `train.learner_threads`, or every logical core
    when it is 0. With a GPU model they handle the remaining host portions of each batch.

    The threads come from the Mojo runtime's pool, which a process copied by a bare `fork` (without
    exec) does not have: such a process must train with `train.learner_threads = 1`."""
    var n = tc["learner_threads"].i()
    return n if n > 0 else max(1, num_logical_cores())


def gradient_buffers(net: Net, threads: Int) -> List[List[Vec]]:
    var buffers = List[List[Vec]]()
    # A serial CPU pass writes directly to net.grads. Device batches still
    # need one buffer for host gradients when the caller requests one thread.
    if threads < 2 and not net.gpu:
        return buffers^
    # With both ends of the model on the device, the host only stages
    # logit and value derivatives. Preserve the worker count without
    # allocating and summing a full parameter arena per worker.
    var all_device = (
        net.gpu
        and not net.gpu.value().host_value
        and net.gpu.value().embedding.stride > 0
    )
    for _ in range(threads):
        var g = List[Vec]()
        for i in range(0 if all_device else len(net.grads)):
            g.append(zeros(len(net.grads[i])))
        buffers.append(g^)
    return buffers^


def parallel_minibatch(
    mut net: Net,
    batch: Batch,
    indices: List[Tuple[Int, Int]],
    start: Int,
    size: Int,
    clip: Float64,
    entropy: Float64,
    value_coef: Float64,
    value_scale: Float64,
    mut local: List[List[Vec]],
    mut acc: Array[Float64, 5],
    mut clock: Array[Float64, 6],
) raises -> Bool:
    """The PPO gradient of one minibatch, summed into `net.grads` by `len(local)` threads.

    Worker `w` takes samples `start + w`, `start + w + workers`, ... into its own buffers, which
    are then added in worker order, so the result does not depend on thread scheduling. Returns
    False, like the serial loop, when a sample's loss is not finite.
    """
    var workers = min(len(local), size)
    var sums = List[Float64](length=5 * workers, fill=0)
    var spent = List[Float64](length=2 * workers, fill=0)
    var failed = List[Bool](length=workers, fill=False)
    var errors = List[String](length=workers, fill=String())

    def work(w: Int) {
        ref net,
        ref batch,
        ref indices,
        mut local,
        mut sums,
        mut spent,
        mut failed,
        mut errors,
        var start,
        var size,
        var workers,
        var clip,
        var entropy,
        var value_coef,
        var value_scale,
    }:
        ref grads = local[w]
        for i in range(len(grads)):
            var g = grads[i].unsafe_ptr()
            for k in range(len(grads[i])):
                g[unsafe_offset=k] = 0
        var totals = Array[Float64, 5](fill=0)
        var forward_time = Float64(0)
        var backward_time = Float64(0)
        var j = start + w
        try:
            while j < start + size:
                var pair = indices[j]
                ref step = batch.trajectories[pair[0]].steps[pair[1]]
                var tick = now()
                var forward = net.forward_cpu(step.frame, True)
                var out = forward.outputs()
                var mid = now()
                var loss = objective(
                    step,
                    out[0],
                    Float64(out[1]),
                    clip,
                    entropy,
                    value_coef,
                    size,
                    value_scale,
                )
                if (
                    not isfinite(loss.policy)
                    or not isfinite(loss.value)
                    or not isfinite(loss.kl)
                ):
                    failed[w] = True
                    return
                net.propagate_into(forward^, loss.d_logits, loss.d_value, grads)
                forward_time += mid - tick
                backward_time += now() - mid
                totals[0] += loss.policy
                totals[1] += loss.value
                totals[2] += loss.entropy
                totals[3] += loss.kl
                totals[4] += loss.clipped
                j += workers
            spent[2 * w] = forward_time
            spent[2 * w + 1] = backward_time
            for k in range(5):
                sums[5 * w + k] = totals[k]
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
    var count = len(net.grads)

    def reduce(i: Int) {mut net, ref local, var workers}:
        var n = len(net.grads[i])
        var dst = net.grads[i].unsafe_ptr()
        for w in range(workers):
            var src = local[w][i].unsafe_ptr()
            add_into(dst, src, n)

    var merged = now()
    parallelize(reduce, count, min(count, len(local)))
    clock[2] += now() - merged
    for w in range(workers):
        for k in range(5):
            acc[k] += sums[5 * w + k]
        clock[0] += spent[2 * w]
        clock[1] += spent[2 * w + 1]
    return True


struct DeviceTiming:
    """Host and device portions of the PPO backward pass, per update."""
    var batches: Int
    var tokens: Int
    var rows: Int
    var loss: Float64
    var head: Float64
    var device: Float64
    var embed: Float64
    var slowest: Float64

    def __init__(out self):
        self.batches = 0
        self.tokens = 0
        self.rows = 0
        self.loss = 0
        self.head = 0
        self.device = 0
        self.embed = 0
        self.slowest = 0


def device_minibatch(
    mut net: Net,
    batch: Batch,
    indices: List[Tuple[Int, Int]],
    start: Int,
    size: Int,
    clip: Float64,
    entropy: Float64,
    value_coef: Float64,
    value_scale: Float64,
    mut local: List[List[Vec]],
    mut acc: Array[Float64, 5],
    mut clock: Array[Float64, 6],
    mut phases: DeviceTiming,
    resident: Bool,
) raises -> Bool:
    """The PPO gradient of one minibatch with the network on a GPU, summed into `net.grads`.

    The samples go to the device in order, as many at a time as fit its memory. Sample `i` of
    a device batch adds the gradients of its CPU part to buffer `i % len(local)`; the buffers
    are added in order and the device's gradients last, so the result depends only on the
    thread count. Returns False when a sample's loss is not finite."""
    if len(local) > 0 and len(local[0]) > 0:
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
    net.zero_device_grads()
    var frames = List[FramePointer]()
    for j in range(start, start + size):
        var pair = indices[j]
        frames.append(
            frame_pointer(batch.trajectories[pair[0]].steps[pair[1]].frame)
        )
    var first = 0
    var pacer = TrainingPacer()
    while first < size:
        var end = net.batch_end(frames, first)
        var part = List[FramePointer]()
        for j in range(first, end):
            part.append(frames[j])
        var tick = now()
        var staged = net.forward_batch(part, True, len(local), resident)
        var mid = now()
        clock[0] += mid - tick
        # Sample cumulative times around this call to exclude imitation.
        # With device loss, waits can include the preceding batch's backward.
        var head = net.gpu.value().seconds[4]
        var device = net.gpu.value().seconds[5]
        var embed = net.gpu.value().seconds[6]
        if resident:
            comptime if has_accelerator():
                ref stats = net.params[net.value_norm].value
                if not device_loss(
                    net.gpu.value(),
                    net.gpu_value.value(),
                    batch,
                    indices,
                    start + first,
                    size,
                    stats[0],
                    stats[1],
                    clip,
                    entropy,
                    value_coef,
                    value_scale,
                    acc,
                    end < size,
                ):
                    return False
                phases.loss += max(
                    Float64(0),
                    now()
                    - mid
                    - (net.gpu.value().seconds[5] - device)
                    - (net.gpu.value().seconds[4] - head),
                )
            else:
                raise Error("GPU loss needs a device build")
        else:
            var d_logits = List[List[Float32]]()
            var d_values = List[Float32]()
            for j in range(first, end):
                var pair = indices[start + j]
                ref step = batch.trajectories[pair[0]].steps[pair[1]]
                var loss = objective(
                    step,
                    staged.logits[j - first],
                    Float64(staged.values[j - first]),
                    clip,
                    entropy,
                    value_coef,
                    size,
                    value_scale,
                )
                if (
                    not isfinite(loss.policy)
                    or not isfinite(loss.value)
                    or not isfinite(loss.kl)
                ):
                    return False
                acc[0] += loss.policy
                acc[1] += loss.value
                acc[2] += loss.entropy
                acc[3] += loss.kl
                acc[4] += loss.clipped
                d_logits.append(loss.d_logits.copy())
                d_values.append(loss.d_value)
            phases.loss += now() - mid
            net.backward_batch(staged, d_logits, d_values, local)
        clock[1] += now() - mid
        var elapsed = net.gpu.value().seconds[5] - device
        phases.batches += 1
        phases.tokens += net.gpu.value().tokens
        phases.rows += net.gpu.value().trunk_rows
        phases.head += net.gpu.value().seconds[4] - head
        phases.device += elapsed
        phases.embed += net.gpu.value().seconds[6] - embed
        phases.slowest = max(phases.slowest, elapsed)
        first = end
        pacer.pace(tick)
    if len(local) > 0 and len(local[0]) > 0:
        var nw = len(local)
        var np = len(net.grads)

        def merge_param(i: Int) {mut net, ref local, var nw}:
            var n = len(net.grads[i])
            var dst = net.grads[i].unsafe_ptr()
            for w in range(nw):
                add_into(dst, local[w][i].unsafe_ptr(), n)

        if nw > 1:
            parallelize(merge_param, np, min(np, nw))
        else:
            for i in range(np):
                merge_param(i)
    # With the device optimizer the device's gradients stay there for `Net.update`.
    if not net.device_optimizer:
        net.add_device_grads()
    return True


def entropy_coef_at(tc: Json, update: Int) -> Float64:
    """Entropy bonus for `update`: entropy_coef until entropy_decay_start, then
    entropy_schedule (linear, cosine or exponential) down to entropy_coef_final at entropy_decay_end.
    """
    var first = tc["entropy_coef"].f()
    var start = tc["entropy_decay_start"].i()
    var end = tc["entropy_decay_end"].i()
    if update <= start or not end:
        return first
    var last = tc["entropy_coef_final"].f()
    if update >= end:
        return last
    var progress = Float64(update - start) / Float64(end - start)
    var schedule = tc["entropy_schedule"].s("linear")
    if schedule == "cosine":
        return last + (first - last) * 0.5 * (1 + cos(pi * progress))
    if schedule == "exponential" and first > 0 and last > 0:
        return first * exp(progress * log(last / first))
    return first + (last - first) * progress


def normalize_values(
    mut net: Net, batch: Batch, indices: List[Tuple[Int, Int]], mut stats: Json
) -> Float64:
    """Value normalization (`train.value_norm`): move the value head's target statistics 10% of
    the way to this batch's (all the way on the first update) and return the new standard
    deviation."""
    var n = Float64(max(1, len(indices)))
    var total = Float64(0)
    var squares = Float64(0)
    for pair in indices:
        var t = batch.trajectories[pair[0]].steps[pair[1]].target
        total += t
        squares += t * t
    var old = net.value_stats()
    var rate = Float64(1) if old[2] == 0 else Float64(0.1)
    var mean = (1 - rate) * old[0] + rate * total / n
    var second = (1 - rate) * (old[1] * old[1] + old[0] * old[0]) + rate * (
        squares / n
    )
    var std = sqrt(max(second - mean * mean, Float64(0.0025)))
    net.renormalize_value(mean, std)
    stats.set("value_norm_mean", Json(mean))
    stats.set("value_norm_std", Json(std))
    return std


@fieldwise_init
struct Loss(Copyable, Movable):
    var policy: Float64
    var value: Float64
    var entropy: Float64
    var kl: Float64
    var clipped: Float64
    var d_logits: List[Float32]
    var d_value: Float32


def objective(
    step: Step,
    logits: List[Float32],
    value: Float64,
    clip: Float64,
    entropy_coef: Float64,
    value_coef: Float64,
    size: Int,
    value_scale: Float64 = 1,
) raises -> Loss:
    """The clipped PPO loss of one step and its gradients with respect to the logits and the
    value. The value error is measured in units of `value_scale` (train.value_norm)."""
    var lp = log_probs(logits)
    var d = lp[step.action] - step.logp
    var a = step.advantage
    var low = d < log1p(-clip)
    var high = d > log1p(clip)
    # Only the constant branch of min(r*A, clip(r)*A) has a zero derivative.
    var flat = (a > 0 and high) or (a < 0 and low)
    var pi = Float64(0)
    if a != 0:
        pi = -a * ((1 + clip if high else 1 - clip) if flat else exp(d))
    var entropy = Float64(0)
    for q in lp:
        entropy -= exp(q) * q
    var grad = List[Float32]()
    for i in range(len(lp)):
        var p = exp(lp[i])
        var g = entropy_coef * p * (lp[i] + entropy)
        if not flat:
            g += pi * (Float64(i == step.action) - p)
        grad.append(Float32(g / Float64(size)))
    var diff = (value - step.target) / value_scale
    return Loss(
        pi,
        diff * diff,
        entropy,
        expm1(d) - d,
        Float64(low or high),
        grad^,
        Float32(2 * value_coef * diff / (value_scale * Float64(size))),
    )


def prepare(
    mut batch: Batch, reward: Reward, version: Int, tc: Json, mut stats: Json
) raises -> List[Tuple[Int, Int]]:
    var indices = List[Tuple[Int, Int]]()
    var gamma = tc["gamma"].f()
    var segment = tc["segment_steps"].i()
    var lag_limit = tc["max_staleness"].i()
    var cuts = 0
    var dropped = 0
    var lag_total = 0
    var sum_adv = Float64(0)
    var sum_ret = Float64(0)
    var sum_reward = Float64(0)
    var ended = 0
    var bootstrapped = 0
    var episode_steps = 0
    for t in range(len(batch.trajectories)):
        ref traj = batch.trajectories[t]
        var discounts = reward.discounts(traj, gamma)
        reward.apply(traj, gamma, discounts)
        gae(
            traj.steps,
            gamma,
            tc["gae_lambda"].f(),
            segment,
            traj.bootstrap if traj.truncated else 0,
            discounts,
        )
        if traj.truncated:
            bootstrapped += 1
        episode_steps += len(traj.steps)
        if segment > 0 and len(traj.steps) > 0:
            cuts += (len(traj.steps) - 1) // segment
        var before = len(indices)
        for j in range(len(traj.steps)):
            ref s = traj.steps[j]
            sum_reward += s.reward
            var lag = version - s.version
            if lag >= 0 and lag <= lag_limit:
                sum_adv += s.advantage
                sum_ret += s.target
                lag_total += lag
                indices.append((t, j))
        if len(traj.steps):
            ended += 1
            dropped += Int(len(indices) == before)
    var n = Float64(max(1, len(indices)))
    var mean = sum_adv / n
    var adv_var = Float64(0)
    var ret_var = Float64(0)
    for pair in indices:
        ref s = batch.trajectories[pair[0]].steps[pair[1]]
        adv_var += (s.advantage - mean) ** 2
        ret_var += (s.target - sum_ret / n) ** 2
    var sigma = sqrt(adv_var / n)
    for pair in indices:
        ref s = batch.trajectories[pair[0]].steps[pair[1]]
        s.advantage = (s.advantage - mean) / (sigma + 1e-8)
    stats.set("adv_std", Json(sigma))
    stats.set("value_mean", Json((sum_ret - sum_adv) / n))
    stats.set("return_mean", Json(sum_ret / n))
    stats.set("reward_per_traj", Json(sum_reward / Float64(max(1, ended))))
    stats.set(
        "explained_variance",
        Json(1 - adv_var / ret_var) if ret_var > 1e-12 else Json(),
    )
    stats.set("steps", Json(batch.steps))
    stats.set("segments", Json(cuts))
    stats.set("dropped_games", Json(dropped))
    stats.set("fresh_steps", Json(len(indices)))
    stats.set("stale_steps", Json(batch.steps - len(indices)))
    stats.set("lag_mean", Json(Float64(lag_total) / n))
    stats.set("bootstrapped_trajectories", Json(bootstrapped))
    stats.set(
        "episode_steps_mean",
        Json(
            Float64(episode_steps)
            / Float64(max(1, len(batch.trajectories)))
        ),
    )
    return indices^


def update(
    mut net: Net,
    mut batch: Batch,
    reward: Reward,
    version: Int,
    tc: Json,
    mut rng: Rng,
    mut stats: Json,
) raises:
    var distiller = Distiller()
    update(net, batch, reward, version, tc, rng, stats, distiller)


def update(
    mut net: Net,
    mut batch: Batch,
    reward: Reward,
    version: Int,
    tc: Json,
    mut rng: Rng,
    mut stats: Json,
    mut distiller: Distiller,
) raises:
    var timing = Json.obj()
    update_timed(net, batch, reward, version, tc, rng, stats, distiller, timing)


def update_timed(
    mut net: Net,
    mut batch: Batch,
    reward: Reward,
    version: Int,
    tc: Json,
    mut rng: Rng,
    mut stats: Json,
    mut distiller: Distiller,
    mut timing: Json,
) raises:
    """`update_steps`. With `train.gpu_optimizer` the device holds part of the optimizer while
    it runs; the host holds the whole network again when this returns or raises.
    """
    try:
        update_steps(
            net, batch, reward, version, tc, rng, stats, distiller, timing
        )
    except error:
        net.end_device_optimizer()
        raise error


def update_steps(
    mut net: Net,
    mut batch: Batch,
    reward: Reward,
    version: Int,
    tc: Json,
    mut rng: Rng,
    mut stats: Json,
    mut distiller: Distiller,
    mut timing: Json,
) raises:
    """PPO, plus an imitation minibatch per PPO minibatch while `distiller` is active.

    Demonstrations stay outside `batch`, so they never enter PPO ratios or advantages.
    `timing` receives where the update's wall time went; `stats` holds no timings, so two
    equal updates report equal `stats`.
    """
    var imitate = distiller.active(version)
    distiller.begin()
    # Measurement only: thread-seconds in the forward pass and in the loss and backward pass
    # (on a GPU, wall seconds of the batched passes, their CPU parts included),
    # then wall seconds merging thread gradients, in the whole gradient of the minibatches, in
    # the optimizer step and in the imitation minibatches.
    var clock = Array[Float64, 6](fill=0)
    var began = now()
    var indices = prepare(batch, reward, version, tc, stats)
    var prepared = now()
    var value_scale = Float64(1)
    if tc["value_norm"].b() and len(indices):
        value_scale = normalize_values(net, batch, indices, stats)
    var entropy = entropy_coef_at(tc, version + 1)
    var clip = tc["clip"].f()
    var value_coef = tc["value_coef"].f()
    var minibatch = tc["minibatch"].i()
    var epochs = tc["epochs"].i()
    var stop = tc["target_kl"].f()
    var totals = Array[Float64, 6](fill=0)
    var count = 0
    var skipped = 0
    var complete = 0
    var device = Bool(net.gpu)
    var threads = learner_threads(tc, net)
    var local = gradient_buffers(net, threads)
    var phases = DeviceTiming()
    var resident = (
        device
        and tc["gpu_loss"].b()
        and not net.gpu.value().host_value
        and net.gpu.value().embedding.stride > 0
    )
    # Opt in: Adam and the weight average of the device's parameters run on the device,
    # including hybrid PPO + distillation (imitation runs batched on the GPU as well).
    var moved = now()
    var on_device = (
        device
        and tc["gpu_optimizer"].b()
        and len(indices) > 0
        and net.begin_device_optimizer()
    )
    var moving = now() - moved
    var fast_resident = on_device and resident and not imitate
    if fast_resident:
        net.zero_grad()
    for epoch in range(epochs):
        if not len(indices):
            break
        for i in range(len(indices) - 1, 0, -1):
            var j = rng.rand(i + 1)
            var temp = indices[i]
            indices[i] = indices[j]
            indices[j] = temp
        var epoch_kl = Float64(0)
        var batches = 0
        for start in range(0, len(indices), minibatch):
            var size = min(len(indices) - start, minibatch)
            var sized = now()
            if fast_resident:
                net.zero_host_grads()
            else:
                net.zero_grad()
            var acc = Array[Float64, 5](fill=0)
            var good = True
            if device:
                good = device_minibatch(
                    net,
                    batch,
                    indices,
                    start,
                    size,
                    clip,
                    entropy,
                    value_coef,
                    value_scale,
                    local,
                    acc,
                    clock,
                    phases,
                    resident,
                )
            elif len(local) > 1:
                good = parallel_minibatch(
                    net,
                    batch,
                    indices,
                    start,
                    size,
                    clip,
                    entropy,
                    value_coef,
                    value_scale,
                    local,
                    acc,
                    clock,
                )
            # A one-thread device minibatch has already run above.
            for j in range(
                start, start + size if not device and len(local) < 2 else start
            ):
                var pair = indices[j]
                ref step = batch.trajectories[pair[0]].steps[pair[1]]
                var tick = now()
                var forward = net.forward(step.frame, True)
                var out = forward.outputs()
                var mid = now()
                clock[0] += mid - tick
                var loss = objective(
                    step,
                    out[0],
                    Float64(out[1]),
                    clip,
                    entropy,
                    value_coef,
                    size,
                    value_scale,
                )
                if (
                    not isfinite(loss.policy)
                    or not isfinite(loss.value)
                    or not isfinite(loss.kl)
                ):
                    good = False
                    break
                net.propagate(forward^, loss.d_logits, loss.d_value)
                clock[1] += now() - mid
                acc[0] += loss.policy
                acc[1] += loss.value
                acc[2] += loss.entropy
                acc[3] += loss.kl
                acc[4] += loss.clipped
            var summed = now()
            clock[3] += summed - sized
            if good and imitate:
                good = distiller.accumulate_batched(
                    net, version, epoch, start // minibatch, local, threads
                )
            var stepping = now()
            clock[5] += stepping - summed
            var norm = (
                net.update_device_resident(tc["lr"].f(), tc["max_grad_norm"].f())
                if fast_resident
                else net.update(tc["lr"].f(), tc["max_grad_norm"].f(), threads)
            ) if good else Float64(-1)
            clock[4] += now() - stepping
            if norm < 0 or not isfinite(norm):
                skipped += 1
                continue
            for j in range(5):
                totals[j] += acc[j] / Float64(size)
            totals[5] += norm
            epoch_kl += acc[3] / Float64(size)
            count += 1
            batches += 1
        complete += 1
        if stop > 0 and batches and epoch_kl > 1.5 * stop * Float64(batches):
            break
    var keys: List[String] = [
        "loss_pi",
        "loss_v",
        "entropy",
        "approx_kl",
        "clip_frac",
        "grad_norm",
    ]
    for j in range(6):
        stats.set(keys[j], Json(totals[j] / Float64(max(1, count))))
    stats.set("minibatches", Json(count))
    stats.set("skipped", Json(skipped))
    stats.set("epochs", Json(complete))
    stats.set("early_stop", Json(complete < epochs))
    stats.set("entropy_coef", Json(entropy))
    stats.set("lr", tc["lr"])
    if imitate:
        distiller.report(version, stats)
    var trained = now()
    net.update_ema_device(
        min(tc["ema_decay"].f(), Float64(version + 2) / Float64(version + 11))
    )
    var averaged = now()
    net.end_device_optimizer()
    timing.set("gpu_optimizer", Json(on_device))
    if on_device:
        timing.set("optimizer_sync", Json(moving + now() - averaged))
    timing.set("threads", Json(max(1, len(local))))
    timing.set("device", Json(device))
    if device:
        timing.set("gpu_loss", Json(resident))
        timing.set("bf16", Json(net.gpu.value().bf16))
        timing.set("gpu_embeddings", Json(net.gpu.value().embedding.stride > 0))
        timing.set("gpu_value", Json(not net.gpu.value().host_value))
        timing.set("device_batches", Json(phases.batches))
        timing.set("input_tokens", Json(phases.tokens))
        timing.set("trunk_rows", Json(phases.rows))
        timing.set("loss_s", Json(phases.loss))
        timing.set("head_backward_s", Json(phases.head))
        timing.set("device_backward_s", Json(phases.device))
        timing.set("embed_backward_s", Json(phases.embed))
        timing.set("max_device_backward_s", Json(phases.slowest))
    timing.set("prepare", Json(prepared - began))
    timing.set("gradient", Json(clock[3]))
    timing.set("merge", Json(clock[2]))
    timing.set("optimizer", Json(clock[4]))
    timing.set("imitation", Json(clock[5]))
    timing.set("ema", Json(averaged - trained))
    timing.set("forward_thread_s", Json(clock[0]))
    timing.set("backward_thread_s", Json(clock[1]))
