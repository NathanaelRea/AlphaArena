"""Clipped PPO loss for a packed batch of device logits and values.

One thread per frame handles its (variable-length) legal actions in order.
Keep the host objective's double precision, including value normalization.
Only the five statistics per decision come back for the existing ordered
minibatch reduction. Derivatives feed the two heads directly.
"""
from std.math import exp, expm1, isfinite, log, log1p
from alphaarena.data import now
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
)
from alphaarena.model.gpu_value import GpuValue, V_OUT, V_DOUT
from .rollout import Batch


def k_ppo(
    io: FM,
    logits: FP,
    values: FP,
    dlog: FM,
    dvalue: FM,
    starts: IP,
    counts: IP,
    frames: Int32,
    size: Float64,
    shift: Float32,
    scale: Float32,
    clip: Float64,
    low_bound: Float64,
    high_bound: Float64,
    entropy_coef: Float64,
    value_coef: Float64,
    value_scale: Float64,
):
    var i = gid()
    if i >= frames:
        return
    var row = io.unsafe_bitcast[Float64]().unsafe_offset(i * 5)
    var action = Int32(row[unsafe_offset=0])
    var logp = row[unsafe_offset=1]
    var advantage = row[unsafe_offset=2]
    var target = row[unsafe_offset=3]
    var start = starts[unsafe_offset=i]
    var end = start + counts[unsafe_offset=i]
    var peak = logits[unsafe_offset=start]
    var finite = True
    for j in range(start, end):
        var v = logits[unsafe_offset=j]
        finite = finite and isfinite(v)
        peak = max(peak, v)
    var z: Float64 = 0
    for j in range(start, end):
        z += exp(Float64(logits[unsafe_offset=j]) - Float64(peak))
    var norm = log(z)
    var delta = (
        Float64(logits[unsafe_offset=start + action])
        - Float64(peak)
        - norm
        - logp
    )
    var low = delta < low_bound
    var high = delta > high_bound
    var flat = (advantage > 0 and high) or (advantage < 0 and low)
    var policy: Float64 = 0
    if advantage != 0:
        policy = -advantage * (
            (1 + clip if high else 1 - clip) if flat else exp(delta)
        )
    var entropy: Float64 = 0
    for j in range(start, end):
        var q = Float64(logits[unsafe_offset=j]) - Float64(peak) - norm
        entropy -= exp(q) * q
    for j in range(start, end):
        var q = Float64(logits[unsafe_offset=j]) - Float64(peak) - norm
        var p = exp(q)
        var g = entropy_coef * p * (q + entropy)
        if not flat:
            g += policy * (Float64(j == start + action) - p)
        dlog[unsafe_offset=j] = Float32(g / size)
    var diff = (
        Float64(shift + scale * values[unsafe_offset=i]) - target
    ) / value_scale
    dvalue[unsafe_offset=i] = (
        Float32(2 * value_coef * diff / (value_scale * size)) * scale
    )
    row[unsafe_offset=0] = policy
    row[unsafe_offset=1] = diff * diff
    row[unsafe_offset=2] = entropy
    row[unsafe_offset=3] = expm1(delta) - delta
    row[unsafe_offset=4] = Float64(low or high) if finite else Float64(-1)


def device_loss(
    mut engine: GpuEngine,
    head: GpuValue,
    batch: Batch,
    indices: List[Tuple[Int, Int]],
    begin: Int,
    size: Int,
    shift: Float32,
    scale: Float32,
    clip: Float64,
    entropy: Float64,
    value_coef: Float64,
    value_scale: Float64,
    mut acc: Array[Float64, 5],
    more_batches: Bool,
) raises -> Bool:
    var n = engine.frames
    var io = engine.host(H_LOSS).unsafe_bitcast[Float64]()
    for i in range(n):
        var pair = indices[begin + i]
        ref step = batch.trajectories[pair[0]].steps[pair[1]]
        if (
            step.action < 0
            or step.action >= engine.action_at[i + 1] - engine.action_at[i]
        ):
            engine.ctx.synchronize()
            raise Error("invalid action in device PPO batch")
        io[unsafe_offset=i * 5] = Float64(step.action)
        io[unsafe_offset=i * 5 + 1] = step.logp
        io[unsafe_offset=i * 5 + 2] = step.advantage
        io[unsafe_offset=i * 5 + 3] = step.target
    engine.upload(H_LOSS, F_LOSS, 10 * n)
    engine.ctx.enqueue_function[k_ppo](
        engine.fbuf[F_LOSS],
        engine.fbuf[F_LOGITS],
        head.fbuf[V_OUT],
        engine.fbuf[F_DLOG],
        head.fbuf[V_DOUT],
        engine.index(I_ASTART, n),
        engine.index(I_ACOUNT, n),
        Int32(n),
        Float64(size),
        shift,
        scale,
        clip,
        log1p(-clip),
        log1p(clip),
        entropy,
        value_coef,
        value_scale,
        grid_dim=grid(n),
        block_dim=BLOCK,
    )
    engine.download(F_LOSS, H_LOSS, 10 * n)
    # The loss copy is the last use of host staging memory. When another
    # batch follows, release the CPU to stage it during this backward pass.
    # Net.stage waits before the next batch overwrites device buffers.
    if more_batches:
        var wait_start = now()
        engine.ctx.synchronize()
        engine.seconds[5] += now() - wait_start
    var h = now()
    head.backward(engine, True)
    var b = now()
    engine.seconds[4] += b - h
    if more_batches:
        engine.enqueue_backward(True)
    else:
        engine.backward(True)
    engine.seconds[5] += now() - b
    for i in range(n):
        if io[unsafe_offset=i * 5 + 4] < 0:
            engine.ctx.synchronize()
            raise Error("non-finite action logit")
        for j in range(5):
            var value = io[unsafe_offset=i * 5 + j]
            if not isfinite(value):
                engine.ctx.synchronize()
                return False
            acc[j] += value
    return True
