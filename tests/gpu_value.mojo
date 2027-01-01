"""`model.gpu_value`: the value head on the device against the CPU's, for outputs, every
gradient, repeatability, batches split by a small device budget, the optimizer step that
follows (on the host and with `train.gpu_optimizer`), and the schemas that keep the head on the
CPU. Needs a GPU; prints a note without one.

    gpu_value            the checks
    gpu_value --speed    also time an STS2-pilot-sized network with the head on and off
"""
from std.math import isfinite
from std.sys import argv, has_accelerator
from alphaarena.data import Frame, Entities, Json, Rng, now
from alphaarena.model import (
    Net,
    FramePointer,
    frame_pointer,
    parity,
    parity_frames,
    PARITY_SCHEMA,
)
from alphaarena.model.gpu import (
    PHASES,
    DeviceContext,
    linear,
    weight_grad,
    segment_floats,
)
from alphaarena.model.tape import Vec, zeros
from alphaarena.teacher.distill import Distiller
from alphaarena.train.learner import update_timed
from alphaarena.train.rollout import Step, Batch, Trajectory, Reward, log_probs

comptime SCHEMA = '{"game":"value","name_lists":{"unit":["one","two"]},"entity_types":[{"name":"unit","names":"unit","fields":[{"name":"hp","kind":"float"},{"name":"color","kind":"cat","size":2},{"name":"friend","kind":"ref","target":"unit"},{"name":"secret","kind":"float","privileged":true},{"name":"flag","kind":"bool","privileged":true},{"name":"cost","kind":"float","norm":{"kind":"scale","scale":4},"privileged":true}]},{"name":"mark","fields":[{"name":"level","kind":"float"}]},{"name":"relic","fields":[{"name":"power","kind":"float"},{"name":"charge","kind":"float","norm":{"kind":"log1p","scale":2},"privileged":true}]}],"action_types":[{"name":"go","names":"unit","slots":[{"name":"target","target":"unit"}]},{"name":"stop"},{"name":"swap","slots":[{"name":"first","target":"unit"},{"name":"second","target":"relic"}]}],"action_fields":[{"name":"cost","kind":"float"}]}'
"""Numeric privileged fields of every normalization on two entity types (one of them often
empty), a type without any, and the public inputs of `PARITY_SCHEMA`."""

comptime PUBLIC_SCHEMA = '{"game":"public","name_lists":{},"entity_types":[{"name":"unit","fields":[{"name":"hp","kind":"float"},{"name":"friend","kind":"ref","target":"unit"}]}],"action_types":[{"name":"go","slots":[{"name":"target","target":"unit"}]}],"action_fields":[]}'

comptime PILOT_SCHEMA = '{"game":"pilot","name_lists":{},"entity_types":[{"name":"record","fields":[{"name":"kind","kind":"cat","size":24},{"name":"owner","kind":"ref","target":"record"},{"name":"a","kind":"float"},{"name":"b","kind":"float"},{"name":"c","kind":"float"},{"name":"d","kind":"float"},{"name":"h0","kind":"float","privileged":true},{"name":"h1","kind":"float","privileged":true}]}],"action_types":[{"name":"play","slots":[{"name":"source","target":"record"},{"name":"target","target":"record"}]}],"action_fields":[{"name":"x","kind":"float"}]}'
"""The STS2 pilot's shape: one record type with public fields and two hidden floats."""

comptime TRAIN = '"gamma":0.9,"gae_lambda":0.95,"max_staleness":9,"clip":0.2,"lr":0.001,"max_grad_norm":0.5,"minibatch":5,"epochs":2,"value_coef":0.5,"entropy_coef":0.01,"ema_decay":0.9,"learner_threads":2,"value_norm":true'


def private_categories(labels: Int = 3) -> String:
    # Two categorical fields on the first type and a third on a type
    # that is absent from some frames. Keep numeric columns after them.
    return String(SCHEMA).replace(
        '"secret","kind":"float"', String('"secret","kind":"cat","size":', labels)
    ).replace(
        '"flag","kind":"bool"', '"flag","kind":"cat","names":"unit"'
    ).replace(
        '"charge","kind":"float","norm":{"kind":"log1p","scale":2}',
        '"charge","kind":"cat","size":4',
    )


def value_frames(counts: List[Int]) -> List[Frame]:
    """Frames for `SCHEMA`, one per entry of `counts` (its number of units)."""
    var frames = List[Frame]()
    for count in counts:
        var frame = Frame()
        var units = Entities()
        var marks = Entities()
        var relics = Entities()
        for i in range(count):
            units.ids.append(i % 2)
            units.fields.append(Float32(i + 1) * 0.5)
            units.fields.append(Float32(i % 2))
            units.fields.append(Float32((i * 3) % (count + 1) - 1))
            units.fields.append(Float32((i * 7) % 5) - 1.5)
            units.fields.append(Float32(i % 2))
            units.fields.append(Float32((i * 5) % 9))
        for i in range(count % 3):
            marks.ids.append(0)
            marks.fields.append(Float32(i) - 0.5)
        for i in range(count % 4):
            relics.ids.append(0)
            relics.fields.append(Float32(i) * 0.25)
            relics.fields.append(Float32(i * 3 + count) - 4)
        frame.entities.append(units^)
        frame.entities.append(marks^)
        frame.entities.append(relics^)
        if count % 7 != 0:
            for i in range(count):
                frame.action_type.append(i % 3)
                frame.action_id.append(i % 2)
                frame.action_slots.append((i * 5) % count if i % 4 != 3 else -1)
                frame.action_slots.append(i % 2 if i % 3 == 2 else -1)
                frame.action_fields.append(Float32(i) * 0.25)
        frames.append(frame^)
    return frames^


def public_frames(counts: List[Int]) -> List[Frame]:
    var frames = List[Frame]()
    for count in counts:
        var frame = Frame()
        var units = Entities()
        for i in range(count):
            units.ids.append(0)
            units.fields.append(Float32(i) * 0.3 - 1)
            units.fields.append(Float32((i * 3) % (count + 1) - 1))
        frame.entities.append(units^)
        for i in range(1 + count % 3):
            frame.action_type.append(0)
            frame.action_id.append(0)
            frame.action_slots.append(i % count)
        frames.append(frame^)
    return frames^


def pilot_frames(count: Int) -> List[Frame]:
    """`count` frames of 30 to 67 records and 2 to 7 actions."""
    var rng = Rng(5)
    var frames = List[Frame]()
    for f in range(count):
        var frame = Frame()
        var records = Entities()
        var n = 30 + (f * 11) % 38
        for _ in range(n):
            records.ids.append(0)
            records.fields.append(Float32(rng.rand(24)))
            records.fields.append(Float32(rng.rand(n + 4) - 4))
            for _ in range(6):
                records.fields.append(Float32(4 * rng.uniform() - 2))
        frame.entities.append(records^)
        for _ in range(2 + f % 6):
            frame.action_type.append(0)
            frame.action_id.append(0)
            frame.action_slots.append(rng.rand(n))
            frame.action_slots.append(rng.rand(n + 2) - 2)
            frame.action_fields.append(Float32(rng.uniform()))
        frames.append(frame^)
    return frames^


def check(label: String, value: Float64, limit: Float64) raises:
    print(label, value)
    if not value <= limit:
        raise Error(String(label, " ", value, " exceeds ", limit))


def expect_head(net: Net, on: Bool) raises:
    """The device value head is on, with the engine leaving the tokens on the device, or off.
    """
    if (
        not net.gpu
        or not net.gpu_value
        or net.gpu_value.value().on() != on
        or net.gpu.value().host_value == on
    ):
        raise Error("model.gpu_value is not in the expected state")


def test_parity(
    name: String,
    schema_text: String,
    shape: String,
    frames: List[Frame],
    on: Bool,
    small_budget: Int = 400000,
) raises:
    """Outputs and gradients against the CPU, repeatability, a small device budget that splits
    the frames into several batches, and the host optimizer step that follows.
    """
    var schema = Json.parse(schema_text)
    var plain = Json.parse('{"model":' + shape + "}")
    var config = Json.parse(
        '{"model":'
        + String(shape[byte = : shape.byte_length() - 1])
        + ',"gpu_value":true}}'
    )
    for budget in [0, small_budget]:
        var cpu = Net(schema, plain, "cpu")
        var gpu = Net(schema, config, "gpu")
        expect_head(gpu, on)
        if budget:
            gpu.gpu.value().capacity = budget
        var result = parity(cpu, gpu, frames, 3)
        print(name, shape, "budget", budget)
        check("  outputs against CPU:", result.output_error, 0.00002)
        check("  gradients against CPU:", result.gradient_error, 0.00002)
        if not result.repeatable:
            raise Error("device value gradients are not repeatable")
        var cpu_norm = cpu.update(0.001, 1)
        var gpu_norm = gpu.update(0.001, 1)
        check("  gradient norm:", abs(cpu_norm - gpu_norm), 0.00002)
        # The device head must pick up the updated weights.
        var after = parity(cpu, gpu, frames, 3)
        check("  outputs after an update:", after.output_error, 0.00002)
        # The plain device path is unchanged by the flag being off.
        if budget == 0:
            var off = Net(schema, plain, "gpu")
            expect_head(off, False)
            var fresh = Net(schema, plain, "cpu")
            var base = parity(fresh, off, frames, 3)
            check("  flag off, outputs:", base.output_error, 0.00002)
            check("  flag off, gradients:", base.gradient_error, 0.00002)


def test_splits(mut net: Net, frames: List[FramePointer]) raises:
    """Compare the planner with a frame-by-frame walk, including short tails."""
    ref engine = net.gpu.value()
    var saved = engine.capacity
    for budget in [1, 600000, 2700000, 5000000, 7000000, 26000000]:
        engine.capacity = budget
        for mode in range(3):
            var policy = mode == 2
            var record = mode == 0
            var start = 0
            while start < len(frames):
                var rows = 0
                var tokens = 0
                var actions = 0
                var probs = 0
                var seen = List[Int]()
                var end = start
                while end < len(frames):
                    ref frame = frames[end][]
                    var n = net.token_group_count(frame, seen)
                    tokens += len(frame.entities[0].ids) + 1
                    actions += len(frame.action_type)
                    rows += n
                    probs += engine.score_floats(n)
                    var count = end - start + 1
                    if end > start and (
                        (not policy and not net.gpu_value.value().fits(
                            budget, count, tokens
                        )) or not engine.fits(
                            count, tokens, actions, probs,
                            actions * net.slots + tokens * (len(engine.plan.links) // 2),
                            rows, policy, record,
                        )
                    ):
                        break
                    end += 1
                if net.batch_end(frames, start, policy, record) != end:
                    raise Error("device batch boundary changed")
                start = end
    engine.capacity = saved


def test_inference(embeddings: Bool) raises:
    """Actor inference may use larger batches and still needs the critic."""
    var config = Json.parse(
        '{"model":{"d_model":64,"n_heads":4,"n_layers":6,"head_hidden":64,"gpu_embeddings":true,"gpu_value":true}}'
    )
    var options = config["model"]
    options.set("gpu_embeddings", Json(embeddings))
    if embeddings:
        options.set("token_group", Json("record.a"))
    config.set("model", options)
    var net = Net(Json.parse(PILOT_SCHEMA), config, "gpu")
    expect_head(net, True)
    if (net.gpu.value().embedding.stride > 0) != embeddings:
        raise Error("unexpected embedding path")
    net.gpu.value().capacity = 7000000
    # Two workers stage the GPU inputs at 64 frames and above. Neither
    # embedding path needs per-frame tapes with a device critic.
    var frames = pilot_frames(65)
    if embeddings:
        for i in range(len(frames)):
            ref records = frames[i].entities[0]
            for j in range(len(records.ids)):
                records.fields[j * 8 + 2] = Float32(j // 2)
    var pointers = List[FramePointer]()
    for i in range(len(frames)):
        pointers.append(frame_pointer(frames[i]))
    test_splits(net, pointers)
    var end = net.batch_end(pointers, 0, record=False)
    if end < 64 or end <= net.batch_end(pointers, 0):
        raise Error("actor inference reserved a full backward tape")
    var inputs = List[FramePointer](pointers[:end])
    var actual = net.forward_batch(inputs, False, 2)
    if len(actual.frames):
        raise Error("device inference retained per-frame tapes")
    if net.batch_end(pointers, 0, policy_only=True) < end:
        raise Error("policy inference used more memory than the actor")
    var policy = net.forward_batch(inputs, False, 2, policy_only=True)
    if policy.logits != actual.logits or len(policy.values) or len(policy.frames):
        raise Error("policy-only inference changed the actor logits or retained a tape")
    var start = 0
    while start < end:
        var stop = min(end, net.batch_end(pointers, start))
        var part = List[FramePointer](pointers[start:stop])
        var expected = net.forward_batch(part, True, 1)
        for i in range(start, stop):
            if (
                actual.logits[i] != expected.logits[i - start]
                or actual.values[i] != expected.values[i - start]
            ):
                raise Error("actor inference changed logits or values")
        start = stop


def test_private_inputs() raises:
    var config = Json.parse(
        '{"model":{"d_model":32,"n_heads":2,"n_layers":1,"head_hidden":32,"gpu_embeddings":true,"gpu_value":true}}'
    )
    var net = Net(Json.parse(private_categories()), config, "gpu")
    expect_head(net, True)
    var frames = value_frames([1, 1])
    frames[0].entities[0].fields[3] = -5
    frames[1].entities[0].fields[3] = 7
    var ptrs = List[FramePointer]()
    for i in range(2):
        ptrs.append(frame_pointer(frames[i]))
    var result = net.forward_batch(ptrs, False, 1)
    var policy = net.forward_batch(ptrs, False, 1, policy_only=True)
    if result.logits[0] != result.logits[1] or policy.logits != result.logits:
        raise Error("private category changed the policy")
    if result.values[0] == result.values[1]:
        raise Error("private category did not reach the critic")
    # Two named labels and four labels on the second type also count
    # against the limit, even if that type is absent from a batch.
    for size in [58, 59]:
        var boundary = Net(Json.parse(private_categories(size)), config, "gpu")
        expect_head(boundary, size == 58)


def make_batch(mut net: Net, counts: List[Int], seed: Int) raises -> Batch:
    """One trajectory over `value_frames(counts)`, with the behavior policy of `net`.
    """
    var frames = value_frames(counts)
    var rng = Rng(seed)
    var traj = Trajectory(0, 2, seed, Json())
    traj.score = 1
    for i in range(len(frames)):
        var out = net.predict(frames[i])
        var logits = out[0].copy()
        var lp = log_probs(logits)
        var action = rng.rand(len(lp))
        traj.steps.append(
            Step(
                frames[i].copy(),
                action,
                lp[action],
                Float64(out[1]),
                5,
                rng.uniform() - 0.5,
                0,
                0,
            )
        )
    var batch = Batch()
    batch.steps = len(traj.steps)
    batch.trajectories.append(traj^)
    return batch^


def train(mut net: Net, batch: Batch, version: Int, tc: Json) raises -> Json:
    var reward = Reward(Json.parse(SCHEMA), Json())
    var rng = Rng(11 + version)
    var stats = Json.obj()
    var timing = Json.obj()
    var distiller = Distiller()
    var copy = batch.copy()
    update_timed(net, copy, reward, version, tc, rng, stats, distiller, timing)
    stats.set("gpu_optimizer", timing["gpu_optimizer"])
    stats.set("gpu_loss", timing["gpu_loss"])
    stats.set("device_batches", timing["device_batches"])
    return stats^


def gap(a: Net, b: Net) raises -> Float64:
    """The largest difference between two networks' weights, moments and moving averages.
    """
    var worst = Float64(0)
    for i in range(len(a.params)):
        for j in range(len(a.params[i].value)):
            for pair in [
                (a.params[i].value[j], b.params[i].value[j]),
                (a.params[i].first[j], b.params[i].first[j]),
                (a.params[i].second[j], b.params[i].second[j]),
                (a.ema[i][j], b.ema[i][j]),
            ]:
                if not isfinite(pair[0]) or not isfinite(pair[1]):
                    raise Error("nonfinite optimizer state")
                worst = max(worst, Float64(abs(pair[0] - pair[1])))
    return worst


def test_training(
    embeddings: Bool = False, split: Bool = False, categories: Bool = False
) raises:
    """PPO updates through the learner (value normalization on): the device value head with
    the optimizer on the host and on the device, against the CPU."""
    var schema = Json.parse(private_categories() if categories else String(SCHEMA))
    var shape = '"d_model":32,"n_heads":4,"n_layers":2,"head_hidden":48'
    shape += (
        ',"cat_dim":16,"gpu_embeddings":true' if embeddings else ',"cat_dim":4'
    )
    var plain = Json.parse('{"model":{' + shape + "}}")
    var config = Json.parse('{"model":{' + shape + ',"gpu_value":true}}')
    var host_tc = Json.parse("{" + TRAIN + "}")
    var device_tc = Json.parse("{" + TRAIN + ',"gpu_optimizer":true}')
    device_tc.set("learner_threads", Json(1))
    device_tc.set("gpu_loss", Json(True))
    var cpu = Net(schema, plain, "cpu")
    var host = Net(schema, config, "gpu")
    var device = Net(schema, config, "gpu")
    expect_head(host, True)
    if (device.gpu.value().embedding.stride > 0) != embeddings:
        raise Error("unexpected embedding path during PPO")
    var counts: List[Int] = [2, 33, 1, 13, 5, 2, 20, 5, 12, 40, 3, 9, 16]
    var batch = make_batch(cpu, counts, 3)
    if split:
        # Exercise reuse of the host staging buffers while the preceding
        # device batch is still backpropagating within a PPO minibatch.
        device.gpu.value().capacity = 180000
    if embeddings:
        # Force ratios below, above and inside the clipping interval in
        # every epoch, with a short final minibatch.
        for i in range(len(counts)):
            batch.trajectories[0].steps[i].logp += Float64(i % 3 - 1) * 0.4
    print("training through the learner")
    for version in range(5, 8):
        var want = train(cpu, batch, version, host_tc)
        var got = train(host, batch, version, host_tc)
        var moved = train(device, batch, version, device_tc)
        if moved["gpu_loss"].b() != embeddings or got["gpu_loss"].b():
            raise Error("unexpected PPO loss placement")
        if split and moved["device_batches"].i() <= moved["minibatches"].i():
            raise Error("resident PPO test did not split a minibatch")
        for key in ["approx_kl", "loss_pi", "loss_v", "entropy", "clip_frac"]:
            check(
                String("  ", key, " against host loss:"),
                abs(moved[key].f() - got[key].f()),
                0.0001,
            )
        if embeddings and moved["clip_frac"].f() < 0.4:
            raise Error("clipped PPO test failed to cover clipping")
        if not moved["gpu_optimizer"].b() or got["gpu_optimizer"].b():
            raise Error("train.gpu_optimizer was not honored")
        if (
            got["minibatches"].i() != want["minibatches"].i()
            or got["skipped"].i() != 0
            or moved["skipped"].i() != 0
        ):
            raise Error("the device value head changed the minibatch count")
        check(
            "  grad norm against CPU:",
            abs(got["grad_norm"].f() - want["grad_norm"].f()),
            0.0002,
        )
        check("  state against CPU:", gap(host, cpu), 0.0005)
        check(
            "  state, device against host optimizer:",
            gap(device, host),
            0.00002,
        )
    var frames = value_frames(counts)
    var worst = Float64(0)
    for i in range(len(frames)):
        var a = device.predict(frames[i])
        var b = cpu.predict(frames[i])
        worst = max(worst, Float64(abs(a[1] - b[1])))
        for k in range(len(a[0])):
            worst = max(worst, Float64(abs(a[0][k] - b[0][k])))
    check("  outputs after training, against CPU:", worst, 0.002)


def speed(on: Bool, frames: List[Frame], threads: Int) raises -> Float64:
    """Microseconds per frame of forward + backward batches, and where the time goes.
    """
    var schema = Json.parse(PILOT_SCHEMA)
    var cfg = Json.parse(
        '{"model":{"d_model":256,"n_heads":4,"n_layers":6,"ff_mult":4,"head_hidden":256,"gpu_value":'
        + ("true" if on else "false")
        + "}}"
    )
    var net = Net(schema, cfg, "gpu")
    expect_head(net, on)
    var pointers = List[FramePointer]()
    for i in range(len(frames)):
        pointers.append(frame_pointer(frames[i]))
    var buffers = List[List[Vec]]()
    for _ in range(threads):
        var g = List[Vec]()
        for i in range(len(net.grads)):
            g.append(zeros(len(net.grads[i])))
        buffers.append(g^)
    var best = Float64(0)
    var batches = 0
    var checksum = Float64(0)
    for attempt in range(4):
        if attempt == 1:
            for k in range(len(net.gpu.value().seconds)):
                net.gpu.value().seconds[k] = 0
            batches = 0
        net.zero_device_grads()
        var started = now()
        var start = 0
        while start < len(frames):
            var end = net.batch_end(pointers, start)
            var part = List[FramePointer]()
            var d_logits = List[List[Float32]]()
            var d_values = List[Float32]()
            for i in range(start, end):
                part.append(pointers[i])
                var count = len(frames[i].action_type)
                var g = List[Float32]()
                for a in range(count):
                    g.append(
                        Float32(2 * ((a + i) % 2) - 1) / Float32(count + i)
                    )
                d_logits.append(g^)
                d_values.append(Float32(0.125) * Float32(1 + i % 3))
            var staged = net.forward_batch(part, True, threads)
            if attempt == 0:
                for v in staged.values:
                    checksum += Float64(v)
            net.backward_batch(staged, d_logits, d_values, buffers)
            batches += 1
            start = end
        net.add_device_grads()
        var elapsed = (now() - started) * 1e6 / Float64(len(frames))
        if attempt > 0 and (best == 0 or elapsed < best):
            best = elapsed
    print(
        "gpu_value",
        on,
        "fwd+bwd us/frame",
        best,
        "frames per batch",
        Float64(3 * len(frames)) / Float64(max(batches, 1)),
        "value checksum",
        checksum,
    )
    var names = materialize[PHASES]()
    for k in range(len(names)):
        print(
            "   ",
            names[k],
            net.gpu.value().seconds[k] * 1e6 / Float64(3 * len(frames)),
        )
    return best


def test_speed() raises:
    var frames = pilot_frames(1024)
    # Parity at the pilot's size first, on fewer frames (the CPU reference is slow).
    var few = List[Frame]()
    for i in range(48):
        few.append(frames[i * 21].copy())
    test_parity(
        "pilot",
        PILOT_SCHEMA,
        '{"d_model":256,"n_heads":4,"n_layers":6,"ff_mult":4,"head_hidden":256}',
        few,
        True,
        24000000,
    )
    for threads in [4, 1]:
        print("threads", threads)
        var off = speed(False, frames, threads)
        var on = speed(True, frames, threads)
        print("  speedup", off / on)


def test_fp32_tiles() raises:
    """Small integer inputs keep the projection and gradient sums exact.
    Cross both tile thresholds with a final partial batch and gradient segment.
    """
    var ctx = DeviceContext(0)
    comptime ROWS = 256
    comptime COLS = 16
    for batch in [65, 2049, 8193]:
        var x = ctx.enqueue_create_buffer[DType.float32](batch * COLS)
        var w = ctx.enqueue_create_buffer[DType.float32](ROWS * COLS)
        var y = ctx.enqueue_create_buffer[DType.float32](batch * ROWS)
        var dw = ctx.enqueue_create_buffer[DType.float32](ROWS * COLS)
        var part = ctx.enqueue_create_buffer[DType.float32](
            segment_floats(batch, ROWS * COLS)
        )
        var hx = ctx.enqueue_create_host_buffer[DType.float32](len(x))
        var hw = ctx.enqueue_create_host_buffer[DType.float32](len(w))
        var hy = ctx.enqueue_create_host_buffer[DType.float32](len(y))
        var hdw = ctx.enqueue_create_host_buffer[DType.float32](len(dw))
        for i in range(len(x)):
            hx.unsafe_ptr()[unsafe_offset=i] = Float32(i % 7 - 3)
        for i in range(len(w)):
            hw.unsafe_ptr()[unsafe_offset=i] = Float32(i % 11 - 5)
        ctx.enqueue_copy(x, hx)
        ctx.enqueue_copy(w, hw)
        dw.enqueue_fill(1.0)
        linear(ctx, y, x, w, w, w, ROWS, COLS, batch, 0)
        weight_grad(ctx, dw, part, y, x, ROWS, COLS, batch)
        ctx.enqueue_copy(hy, y)
        ctx.enqueue_copy(hdw, dw)
        ctx.synchronize()
        for r in range(ROWS):
            for n in [0, batch // 2, batch - 1]:
                var v = hw.unsafe_ptr()[unsafe_offset=r]
                for c in range(COLS):
                    v += (
                        hx.unsafe_ptr()[unsafe_offset=n * COLS + c]
                        * hw.unsafe_ptr()[unsafe_offset=c * ROWS + r]
                    )
                if v != hy.unsafe_ptr()[unsafe_offset=n * ROWS + r]:
                    raise Error("incorrect FP32 projection")
            for c in range(COLS):
                var g: Float32 = 1
                for n in range(batch):
                    g += (
                        hy.unsafe_ptr()[unsafe_offset=n * ROWS + r]
                        * hx.unsafe_ptr()[unsafe_offset=n * COLS + c]
                    )
                if g != hdw.unsafe_ptr()[unsafe_offset=r * COLS + c]:
                    raise Error("incorrect FP32 weight gradient")


def main() raises:
    comptime if has_accelerator():
        var counts: List[Int] = [2, 33, 1, 13, 7, 2, 21, 5, 14, 40, 3, 4, 8]
        for shape in [
            '{"d_model":64,"n_heads":4,"n_layers":2,"head_hidden":128}',
            '{"d_model":20,"n_heads":2,"n_layers":1,"head_hidden":12,"cat_dim":4,"name_dim":5}',
            '{"d_model":6,"n_heads":2,"n_layers":3,"head_hidden":7,"cat_dim":3}',
        ]:
            test_parity("numeric", SCHEMA, shape, value_frames(counts), True)
        var small = '{"d_model":24,"n_heads":2,"n_layers":1,"head_hidden":20,"cat_dim":4}'
        test_private_inputs()
        test_parity(
            "categorical", private_categories(), small, value_frames(counts), True
        )
        test_parity(
            "generic category width", private_categories(),
            '{"d_model":20,"n_heads":2,"n_layers":1,"head_hidden":12,"cat_dim":3,"gpu_embeddings":true}',
            value_frames([1, 3, 0, 4, 17, 9]), True,
        )
        # No privileged field at all: the head still runs on the device.
        test_parity("public", PUBLIC_SCHEMA, small, public_frames(counts), True)
        # A privileged reference field: the head stays on the CPU.
        test_parity(
            "fallback", PARITY_SCHEMA, small, parity_frames(counts), False
        )
        test_fp32_tiles()
        test_inference(False)
        test_inference(True)
        # A multiple of 32 without a specialized normalization kernel.
        test_parity(
            "wide",
            SCHEMA,
            '{"d_model":384,"n_heads":6,"n_layers":1,"ff_mult":1,"head_hidden":32}',
            value_frames([2, 5, 1]),
            True,
            8000000,
        )
        test_training()
        test_training(True)
        test_training(True, True)
        test_training(True, True, True)
        if len(argv()) > 1 and argv()[1] == "--speed":
            test_speed()
        print("Device value head checks passed")
    else:
        print("note: no GPU in this build; device value head checks skipped")
