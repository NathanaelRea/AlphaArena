"""`train.gpu_optimizer`: PPO updates with Adam and the weight average on the device against the
same updates with the optimizer on the host and against a network on the CPU, then checkpoints,
resuming, skipped steps and the memory check. Needs a GPU; prints a note without one."""
from std.math import exp, isfinite
from std.sys import has_accelerator
from alphaarena.data import Json, Rng
from alphaarena.model import Net, PARITY_SCHEMA, parity_frames
from alphaarena.model.checkpoint import temp_checkpoint, remove_temp
from alphaarena.model.gpu import device_memory_limit
from alphaarena.teacher.distill import Distiller
from alphaarena.train.learner import update_timed
from alphaarena.train.rollout import Step, Batch, Trajectory, Reward, log_probs

comptime TRAIN = '"gamma":0.9,"gae_lambda":0.95,"max_staleness":9,"clip":0.2,"lr":0.001,"max_grad_norm":0.5,"minibatch":5,"epochs":2,"value_coef":0.5,"entropy_coef":0.01,"ema_decay":0.9,"learner_threads":2,"value_norm":true'


def make_batch(mut net: Net, counts: List[Int], seed: Int) raises -> Batch:
    """One trajectory over `parity_frames(counts)`, with the behavior policy of `net`.
    """
    var frames = parity_frames(counts)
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


def train(
    mut net: Net, batch: Batch, version: Int, tc: Json, expect: Bool
) raises -> Json:
    var schema = Json.parse(PARITY_SCHEMA)
    var reward = Reward(schema, Json())
    var rng = Rng(11 + version)
    var stats = Json.obj()
    var timing = Json.obj()
    var distiller = Distiller()
    var copy = batch.copy()
    update_timed(net, copy, reward, version, tc, rng, stats, distiller, timing)
    if timing["gpu_optimizer"].b() != expect:
        raise Error("train.gpu_optimizer was not honored")
    if net.device_optimizer:
        raise Error("the host must hold the network after an update")
    return stats^


def gap(a: Net, b: Net) raises -> Float64:
    """The largest difference between two networks' weights, moments and moving averages.
    """
    if a.step_count != b.step_count:
        raise Error(
            String("optimizer steps differ: ", a.step_count, " ", b.step_count)
        )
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


def check(label: String, value: Float64, limit: Float64) raises:
    print(label, value)
    if not value <= limit:
        raise Error(String(label, " ", value, " exceeds ", limit))


def test_updates(shape: String, budget: Int) raises:
    var schema = Json.parse(PARITY_SCHEMA)
    var cfg = Json.parse('{"model":' + shape + "}")
    var host_tc = Json.parse("{" + TRAIN + "}")
    var device_tc = Json.parse("{" + TRAIN + ',"gpu_optimizer":true}')
    var cpu = Net(schema, cfg, "cpu")
    var host = Net(schema, cfg, "gpu")
    var device = Net(schema, cfg, "gpu")
    if budget:
        host.gpu.value().capacity = budget
        device.gpu.value().capacity = budget
    var counts: List[Int] = [2, 33, 1, 13, 5, 2, 20, 5, 12, 40, 3, 9, 16]
    var batch = make_batch(cpu, counts, 3)
    for version in range(5, 8):
        var want = train(cpu, batch, version, host_tc, False)
        var plain = train(host, batch, version, host_tc, False)
        var got = train(device, batch, version, device_tc, True)
        if (
            got["minibatches"].i() != plain["minibatches"].i()
            or got["minibatches"].i() != want["minibatches"].i()
            or got["minibatches"].i() < 3
            or got["skipped"].i() != 0
        ):
            raise Error("device optimizer changed the minibatch count")
        check(
            "  grad norm, device against host optimizer:",
            abs(got["grad_norm"].f() - plain["grad_norm"].f()),
            0.00001,
        )
        check(
            "  grad norm, device optimizer against CPU:",
            abs(got["grad_norm"].f() - want["grad_norm"].f()),
            0.0002,
        )
        check(
            "  state, device against host optimizer:",
            gap(device, host),
            0.00002,
        )
        check(
            "  state, device optimizer against CPU:", gap(device, cpu), 0.0005
        )
    # The CPU's predictions from the synchronized host weights follow the device's training.
    var frames = parity_frames(counts)
    var worst = Float64(0)
    for i in range(len(frames)):
        var a = device.predict(frames[i])
        var b = cpu.predict(frames[i])
        worst = max(worst, Float64(abs(a[1] - b[1])))
        for k in range(len(a[0])):
            worst = max(worst, Float64(abs(a[0][k] - b[0][k])))
    check("  outputs after training, against CPU:", worst, 0.002)

    # Checkpoint and resume: a reloaded network continues bit for bit.
    var path = temp_checkpoint("/tmp/alphaarena-gpu-optimizer.aa")
    device.save(path, Json.obj())
    var resumed = Net(schema, cfg, "gpu")
    if budget:
        resumed.gpu.value().capacity = budget
    _ = resumed.load(path, False)
    check("  state after save and load:", gap(device, resumed), 0)
    _ = train(device, batch, 8, device_tc, True)
    _ = train(resumed, batch, 8, device_tc, True)
    check("  state after resuming:", gap(device, resumed), 0)
    # The moving average is what evaluation loads.
    var shadow = Net(schema, cfg, "cpu")
    _ = shadow.load(path, True)
    _ = resumed.load(path, False)
    var drift = Float64(0)
    for i in range(len(shadow.params)):
        for j in range(len(shadow.params[i].value)):
            drift = max(
                drift,
                Float64(abs(shadow.params[i].value[j] - resumed.ema[i][j])),
            )
    check("  moving average in the checkpoint:", drift, 0)

    # A checkpoint written while the device holds the optimizer is complete.
    _ = device.begin_device_optimizer()
    device.save(path, Json.obj())
    if device.device_optimizer:
        raise Error("save must bring the optimizer back to the host")
    _ = resumed.load(path, False)
    check("  state saved from the device:", gap(device, resumed), 0)
    remove_temp(path)

    # Skipped steps: a nonfinite gradient on the host or on the device changes nothing.
    var owned = -1
    var other = -1
    _ = device.begin_device_optimizer()
    for i in range(len(device.params)):
        if device.optimizer.value().owned[i]:
            owned = i
        else:
            other = i
    for target in [other, owned]:
        _ = device.begin_device_optimizer()
        device.zero_grad()
        device.zero_device_grads()
        device.grads[target][0] = exp(Float32(1000))
        if device.update(0.001, 1) != -1:
            raise Error("nonfinite gradient must skip the device optimizer")
        device.end_device_optimizer()
        check("  state after a skipped step:", gap(device, resumed), 0)
    # Host gradients of device parameters reach the device step.
    device.zero_grad()
    device.zero_device_grads()
    device.grads[owned][0] = 0.25
    device.grads[other][0] = -0.5
    resumed.zero_grad()
    resumed.zero_device_grads()
    resumed.grads[owned][0] = 0.25
    resumed.grads[other][0] = -0.5
    _ = device.begin_device_optimizer()
    var device_norm = device.update(0.001, 0.1)
    device.end_device_optimizer()
    var host_norm = resumed.update(0.001, 0.1)
    check("  norm of host gradients:", abs(device_norm - host_norm), 0.000001)
    check("  state after host gradients:", gap(device, resumed), 0.000001)
    var after = parity_frames([6])
    var staged_device = device.predict(after[0])
    var staged_host = resumed.predict(after[0])
    check(
        "  value after host gradients:",
        Float64(abs(staged_device[1] - staged_host[1])),
        0.00001,
    )


def test_memory() raises:
    """The optimizer refuses to start when it would not fit the process's cap.
    """
    var schema = Json.parse(PARITY_SCHEMA)
    var cfg = Json.parse(
        '{"model":{"d_model":16,"n_heads":2,"n_layers":1,"head_hidden":8}}'
    )
    var net = Net(schema, cfg, "gpu")
    net.gpu.value().capacity = device_memory_limit() // 4
    var refused = False
    try:
        _ = net.begin_device_optimizer()
    except error:
        refused = "train.device_memory_mb" in String(error)
    if not refused or net.device_optimizer or net.optimizer:
        raise Error("an optimizer over the memory cap must be refused")
    net.gpu.value().capacity = device_memory_limit() // 10
    if not net.begin_device_optimizer():
        raise Error("the optimizer must start within the memory cap")
    net.end_device_optimizer()
    var cpu = Net(schema, cfg, "cpu")
    if cpu.begin_device_optimizer():
        raise Error("a CPU network has no device optimizer")


def main() raises:
    comptime if has_accelerator():
        for shape in [
            '{"d_model":64,"n_heads":4,"n_layers":2,"head_hidden":128}',
            '{"d_model":20,"n_heads":2,"n_layers":1,"head_hidden":12,"cat_dim":4,"name_dim":5}',
            '{"d_model":32,"n_heads":4,"n_layers":1,"head_hidden":32,"gpu_value":true}',
        ]:
            for budget in [0, 400000]:
                print("shape", shape, "budget", budget)
                test_updates(shape, budget)
        test_memory()
        print("GPU optimizer checks passed")
    else:
        print("GPU optimizer checks skipped: CPU-only build")
