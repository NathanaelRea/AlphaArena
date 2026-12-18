# Adapted from AlphaDefect (https://github.com/hmty-CHEN/AlphaDefect-Public, MIT, (c) 2026 Qiyue Chen), python/sts2rl/train.py at 51b6ccb.
"""Clipped PPO, with behavior values and log probabilities held fixed for all epochs."""
from std.math import exp, log, sqrt, isfinite, expm1, log1p, cos, pi
from alphaarena.data import Json, Rng
from alphaarena.model import Net
from alphaarena.teacher.distill import Distiller
from .rollout import Step, Batch, Reward, gae, log_probs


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
) raises -> Loss:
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
    var diff = value - step.target
    return Loss(
        pi,
        diff * diff,
        entropy,
        expm1(d) - d,
        Float64(low or high),
        grad^,
        Float32(2 * value_coef * diff / Float64(size)),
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
        reward.apply(traj, gamma)
        gae(
            traj.steps,
            gamma,
            tc["gae_lambda"].f(),
            segment,
            traj.bootstrap if traj.truncated else 0,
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
    """PPO, plus an imitation minibatch per PPO minibatch while `distiller` is active.

    Demonstrations stay outside `batch`, so they never enter PPO ratios or advantages.
    """
    var imitate = distiller.active(version)
    distiller.begin()
    var indices = prepare(batch, reward, version, tc, stats)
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
            net.zero_grad()
            var acc = Array[Float64, 5](fill=0)
            var good = True
            for j in range(start, start + size):
                var pair = indices[j]
                ref step = batch.trajectories[pair[0]].steps[pair[1]]
                var forward = net.forward(step.frame, True)
                var out = forward.outputs()
                var loss = objective(
                    step,
                    out[0],
                    Float64(out[1]),
                    clip,
                    entropy,
                    value_coef,
                    size,
                )
                if (
                    not isfinite(loss.policy)
                    or not isfinite(loss.value)
                    or not isfinite(loss.kl)
                ):
                    good = False
                    break
                net.propagate(forward^, loss.d_logits, loss.d_value)
                acc[0] += loss.policy
                acc[1] += loss.value
                acc[2] += loss.entropy
                acc[3] += loss.kl
                acc[4] += loss.clipped
            if good and imitate:
                good = distiller.accumulate(
                    net, version, epoch, start // minibatch
                )
            var norm = net.update(
                tc["lr"].f(), tc["max_grad_norm"].f()
            ) if good else Float64(-1)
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
    net.update_ema(
        min(tc["ema_decay"].f(), Float64(version + 2) / Float64(version + 11))
    )
