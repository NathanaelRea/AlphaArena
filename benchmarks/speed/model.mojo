"""Model speed: forward and forward+backward milliseconds per frame for a game's network.

    uv run aa model-speed
    target/release/model-speed configs/connect_four.toml [KEY=VALUE ...]

It collects 256 frames by random play (seeds 100000 and up), builds the config's network on
the CPU and times `predict` and `forward` + `propagate` over them (4 passes). The last number is a
checksum of the values, so two builds can be compared for numerical agreement.

With `--gpu [THREADS]` (or `--gpu-trace [THREADS]`, which also times each group of device
kernels by synchronizing after it) it also times the batched device path (`Net.forward_batch`,
`Net.backward_batch`) over the same frames repeated to 1024, and prints where the time goes.
"""
from std.sys import argv
from alphaarena.data import Json, Frame, Rng, now
from alphaarena.config import load_config
from alphaarena.sim import Sim
from alphaarena.model import Net, FramePointer, frame_pointer
from alphaarena.model.gpu import PHASES, STAGES
from alphaarena.model.tape import Vec, zeros
from alphaarena.hints import model_schema


def main() raises:
    var args = argv()
    var path = String(args[1])
    var overrides = List[String]()
    var gpu = False
    var trace = False
    var threads = 16
    var i = 2
    while i < len(args):
        if String(args[i]) == "--gpu" or String(args[i]) == "--gpu-trace":
            gpu = True
            trace = String(args[i]) == "--gpu-trace"
            if i + 1 < len(args) and "=" not in String(args[i + 1]):
                threads = Int(String(args[i + 1]))
                i += 1
        else:
            overrides.append(String(args[i]))
        i += 1
    var cfg = load_config(path, overrides)
    var sim = Sim(cfg, 1)
    var inputs = model_schema(sim.schema, cfg)
    var frames = List[Frame]()
    var rng = Rng(7)
    var seed = 100000
    while len(frames) < 256:
        sim.reset(0, seed, Json.obj())
        seed += 1
        var steps = 0
        while steps < 400 and len(frames) < 256:
            var f = sim.frame(0)
            if len(f.action_type) == 0:
                break
            frames.append(f.copy())
            var out = sim.step(0, rng.rand(len(f.action_type)))
            steps += 1
            if out.done:
                break
    var net = Net(inputs, cfg, "cpu")
    var count = 0
    for i in range(len(net.params)):
        count += len(net.params[i].value)
    var tokens = 0
    var actions = 0
    for f in frames:
        for e in f.entities:
            tokens += len(e.ids)
        actions += len(f.action_type)
    print(
        "params",
        count,
        "frames",
        len(frames),
        "mean tokens",
        Float64(tokens) / Float64(len(frames)),
        "mean actions",
        Float64(actions) / Float64(len(frames)),
    )
    var reps = 4
    var t0 = now()
    var acc: Float32 = 0
    for _ in range(reps):
        for f in frames:
            var p = net.predict(f)
            acc += p[1]
    var t1 = now()
    print("predict ms/frame", (t1 - t0) * 1000 / Float64(reps * len(frames)))
    t0 = now()
    for _ in range(reps):
        for f in frames:
            var fw = net.forward(f, True)
            var o = fw.outputs()
            var g = List[Float32](length=len(o[0]), fill=0.01)
            net.propagate(fw^, g, 0.1)
    t1 = now()
    print(
        "fwd+bwd ms/frame", (t1 - t0) * 1000 / Float64(reps * len(frames)), acc
    )
    if not gpu:
        return
    var device = Net(inputs, cfg, "gpu")
    device.gpu.value().trace = trace
    var pointers = List[FramePointer]()
    for k in range(1024):
        pointers.append(frame_pointer(frames[k % len(frames)]))
    var buffers = List[List[Vec]]()
    for _ in range(threads):
        var g = List[Vec]()
        for k in range(len(device.grads)):
            g.append(zeros(len(device.grads[k])))
        buffers.append(g^)
    var batches = 0
    for pass_ in range(3):
        if pass_ == 1:
            for k in range(len(device.gpu.value().seconds)):
                device.gpu.value().seconds[k] = 0
            for k in range(len(device.gpu.value().detail)):
                device.gpu.value().detail[k] = 0
            t0 = now()
        var start = 0
        while start < len(pointers):
            var end = device.batch_end(pointers, start)
            var part = List[FramePointer]()
            for k in range(start, end):
                part.append(pointers[k])
            var staged = device.forward_batch(part, True, threads)
            var d_logits = List[List[Float32]]()
            var d_values = List[Float32]()
            for k in range(len(part)):
                d_logits.append(
                    List[Float32](length=len(staged.logits[k]), fill=0.01)
                )
                d_values.append(0.1)
            device.backward_batch(staged, d_logits, d_values, buffers)
            start = end
            batches += 1
    t1 = now()
    print(
        "gpu fwd+bwd us/frame",
        (t1 - t0) * 1e6 / Float64(2 * len(pointers)),
        "threads",
        threads,
    )
    print(
        "frames per device batch", Float64(3 * len(pointers)) / Float64(batches)
    )
    var names = materialize[PHASES]()
    for k in range(7):
        print(
            "  ",
            names[k],
            device.gpu.value().seconds[k] * 1e6 / Float64(2 * len(pointers)),
        )
    if trace:
        var stages = materialize[STAGES]()
        for k in range(len(stages)):
            print(
                "     ",
                stages[k],
                device.gpu.value().detail[k] * 1e6 / Float64(2 * len(pointers)),
            )
