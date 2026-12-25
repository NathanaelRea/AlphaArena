"""Time GPU PPO updates on reproducible CPU rollouts. The same trajectories
are reused for every update to isolate learner throughput. The timer excludes
time spent collecting games and does not measure playing strength.

Build against each checkout from its root after building libaa_io.a.
Run each binary with a fresh output directory and compare the *.aa files.

    uv run mojo build -O3 -I src -Xlinker target/release/libaa_io.a \\
        benchmarks/speed/fp32_replay.mojo -o runs/fp32-replay
    mkdir -p runs/replay-a1
    runs/fp32-replay runs/replay-a1

Output fields are config, model width, minibatch size, decisions,
zero-based replay index, PPO milliseconds, gradient norm, skipped
minibatches and the first parameter value.
"""
from std.sys import argv
from alphaarena.config import load_config
from alphaarena.data import Json, Rng, now
from alphaarena.model import Net
from alphaarena.train.actor import Worker
from alphaarena.train.learner import update_timed
from alphaarena.train.rollout import Reward
from alphaarena.teacher.distill import Distiller


def test(path: String, d: Int, size: Int, target: Int, reps: Int) raises:
    var cfg = load_config(
        path,
        [
            String("train.device=gpu"),
            String("train.actor_device=cpu"),
            String("train.learner_threads=1"),
            String("model.d_model=", d),
            String("model.head_hidden=", 2 * d),
            String("train.minibatch=", size),
            String("train.epochs=2"),
            String("train.gpu_optimizer=true"),
            String("train.gpu_loss=true"),
            String("model.gpu_embeddings=true"),
            String("model.gpu_value=true"),
        ],
    )
    var w = Worker(cfg)
    var job = Json.obj()
    job.set("version", Json(0))
    var ref_path = String(argv()[1], "/init.aa")
    w.policy.save(ref_path, job)
    job.set("weights", Json(ref_path))
    job.set("start", Json(1000))
    job.set("target", Json(target))
    job.set("stride", Json(1))
    var batch = w.collect(job)
    var net = Net(w.schema, cfg, "gpu")
    var reward = Reward(w.schema, cfg)
    var rng = Rng(990)
    var distiller = Distiller()
    for i in range(reps):
        var copy = batch.copy()
        var timing = Json.obj()
        var stats = Json.obj()
        var start = now()
        update_timed(
            net, copy, reward, 0, cfg["train"], rng, stats, distiller, timing
        )
        print(
            path,
            d,
            size,
            batch.steps,
            i,
            (now() - start) * 1e3,
            stats["grad_norm"].f(),
            stats["skipped"].i(),
            net.params[0].value[0],
        )

    net.save(
        String(
            argv()[1], "/", d, "-", size, "-", target, "-", batch.steps, ".aa"
        ),
        Json.obj(),
    )


def main() raises:
    if len(argv()) != 2:
        raise Error("Provide a directory for the replay checkpoints")
    var reps = 48
    var path = String("configs/toy.toml")
    test(path, 32, 256, 1024, reps)
    test(path, 64, 512, 2048, reps)
    test(path, 128, 1024, 2048, reps)
    test(String("configs/toy_mp.toml"), 64, 512, 3072, reps)
