"""Model speed: forward and forward+backward milliseconds per frame for a game's network.

    make target/release/model-speed
    target/release/model-speed configs/connect_four.toml [KEY=VALUE ...]

It collects 256 frames by random play (seeds 100000 and up), builds the config's network on
the CPU and times `predict` and `forward` + `propagate` over them (4 passes). The last number is a
checksum of the values, so two builds can be compared for numerical agreement.
"""
from std.sys import argv
from alphaarena.data import Json, Frame, Rng, now
from alphaarena.config import load_config
from alphaarena.sim import Sim
from alphaarena.model import Net
from alphaarena.hints import model_schema


def main() raises:
    var args = argv()
    var path = String(args[1])
    var overrides = List[String]()
    for i in range(2, len(args)):
        overrides.append(String(args[i]))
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
    print("params", count, "frames", len(frames), "mean tokens", Float64(tokens) / Float64(len(frames)), "mean actions", Float64(actions) / Float64(len(frames)))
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
    print("fwd+bwd ms/frame", (t1 - t0) * 1000 / Float64(reps * len(frames)), acc)
