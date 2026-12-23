"""Compare two release binaries on the shipped games with fixed work and action replay.

Run from the checkout with python3 -m benchmarks.speed.suite --baseline PATH [--gpu].
Each JSON line describes one training pair or a set of held-out evaluations. GPU
training compares GPU learners. GPU evaluation uses the original CPU evaluator
as its baseline. Both evaluators always read the original CPU checkpoint.
"""
import argparse
import json
import sys
import tempfile
from pathlib import Path

from .checkpoint_hash import read
from .profile import Lock, run


def invoke(args, cmd):
    code, output, wall = run(list(map(str, cmd)), args.lock, args.timeout)
    if code:
        raise RuntimeError(f"{cmd[0]} {cmd[1]} {cmd[2]} exited {code}\n{output[-1000:]}")
    return wall


def train(args, binary, config, directory, device, grouped):
    settings = [
        "eval.background=false", "train.time_limit_minutes=0", "train.total_updates=2",
        "train.steps_per_update=512", "train.epochs=2", "train.minibatch=512",
        "train.n_actors=1", "train.actor_threads=8", "train.learner_threads=8",
        "train.envs_per_actor=2" if config.stem == "catanatron" else "train.envs_per_actor=8",
        "train.actor_device=cpu", f"train.device={device}", f"train.batch_games={str(grouped).lower()}",
    ]
    cmd = [binary, "train", config, "--run-dir", directory]
    for setting in settings:
        cmd.extend(["--set", setting])
    wall = invoke(args, cmd)
    metrics = [json.loads(line) for line in (directory / "metrics.jsonl").read_text().splitlines()]
    if len(metrics) != 2 or any(m["skipped"] or m["errors"] for m in metrics):
        raise ValueError(f"invalid training run for {config}")
    if any(m["ppo_timing"]["device"] != (device == "gpu") for m in metrics):
        raise ValueError(f"expected {device} learner for {config}")
    digest, _ = read(directory / "checkpoints/latest.aa")
    return dict(wall_s=wall, elapsed_s=metrics[-1]["elapsed_s"], ppo_s=sum(m["t_ppo"] for m in metrics),
                env_steps=metrics[-1]["env_steps"], digest=digest)


def evaluate(args, binary, config, checkpoint, device, draw):
    # Keep long simulators bounded. All variants of one case use the same validation seeds.
    seeds = args.eval_seeds or {
        "catanatron": 16, "chess": 64, "checkers": 64, "othello": 96, "solitaire": 128,
        "hextrade": 128, "deckbuilder": 500, "toy": 200, "toy_mp": 300,
        "tic_tac_toe": 300, "kuhn_poker": 400, "blackjack": 400,
    }.get(config.stem, 256)
    result = checkpoint.parent / "evaluation.json"
    cmd = [binary, "eval", config, "--player", checkpoint, "--device", device,
           "--envs", min(seeds, args.eval_envs), "--seeds", seeds,
           "--record-actions", "--quiet", "--json", result]
    if device == "gpu" and args.gpu_embeddings:
        cmd.extend(["--set", "model.gpu_embeddings=true"])
    if draw:
        cmd.extend(["--settings", f"draw={draw}"])
    wall = invoke(args, cmd)
    summary = json.loads(result.read_text())
    rows = summary["games_detail"]
    if summary["errors"] or len(rows) != seeds or any(len(r["actions"]) != r["steps"] for r in rows):
        raise ValueError(f"incomplete evaluation for {config}")
    return dict(wall_s=wall, elapsed_s=summary["elapsed_s"], games=seeds,
                decisions=summary["latency_samples"], batch=summary["latency_batch"]), rows


def compare(args, config, tmp, rep):
    for device in (["cpu", "gpu"] if args.gpu else ["cpu"]):
        models = [("before", args.baseline), ("after", args.candidate)]
        if rep % 2:
            models.reverse()
        stats = {name: train(args, binary, config, tmp / f"{name}-{device}", device,
                             grouped=name == "after") for name, binary in models}
        match = all(stats["before"][key] == stats["after"][key] for key in ("digest", "env_steps"))
        yield dict(game=config.stem, phase="train", device=device, match=match, **stats)

    for draw in ([1, 3] if config.stem == "solitaire" else [None]):
        game = f"solitaire_draw{draw}" if draw else config.stem
        variants = [("before", args.baseline, "cpu"), ("cpu", args.candidate, "cpu")]
        if args.gpu:
            variants.append(("gpu", args.candidate, "gpu"))
        offset = rep % len(variants)
        results = {name: evaluate(args, binary, config, tmp / "before-cpu", device, draw)
                   for name, binary, device in variants[offset:] + variants[:offset]}
        before, reference = results.pop("before")
        for device, (after, rows) in results.items():
            differences = sum(a != b for a, b in zip(reference, rows, strict=True))
            yield dict(game=game, phase="eval", device=device, match=differences == 0,
                       different_games=differences, before=before, after=after)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--baseline", required=True)
    parser.add_argument("--candidate", default="target/release/alphaarena")
    parser.add_argument("--gpu", action="store_true")
    parser.add_argument("--gpu-embeddings", action="store_true", help="Stage embeddings on device in GPU evaluation")
    parser.add_argument("--eval-envs", type=int, default=128, help="Maximum concurrent games for evaluation")
    parser.add_argument("--eval-seeds", type=int, help="Override the validation count for each game")
    parser.add_argument("--games", nargs="+", help="Config names, defaults to all of configs/")
    parser.add_argument("--repeats", type=int, default=1)
    parser.add_argument("--lock", default="")
    parser.add_argument("--timeout", type=float, default=180)
    args = parser.parse_args()
    if args.repeats < 1 or args.eval_envs < 1 or (args.eval_seeds is not None and args.eval_seeds < 1):
        parser.error("repeats, envs and seed counts must be positive")
    if args.gpu_embeddings and not args.gpu:
        parser.error("--gpu-embeddings requires --gpu")
    if args.gpu and (args.eval_envs == 1 or args.eval_seeds == 1):
        parser.error("GPU evaluation needs multiple games and environments")
    args.lock = Lock(args.lock, 0)
    games = args.games or sorted(p.stem for p in Path("configs").glob("*.toml"))
    success = True
    for game in games:
        config = Path("configs") / f"{game}.toml"
        if game == "leduc_poker":
            # Both binaries use the same adapter. Keep the one-time CFR solve out of the first trial.
            invoke(args, [args.candidate, "eval", config, "--player", "reference",
                          "--opponent", "reference", "--seeds", 2, "--quiet"])
        for rep in range(args.repeats):
            with tempfile.TemporaryDirectory(prefix="aa-speed-") as directory:
                for row in compare(args, config, Path(directory), rep):
                    success &= row["match"]
                    print(json.dumps(dict(rep=rep, **row)), flush=True)
    return 0 if success else 1


if __name__ == "__main__":
    sys.exit(main())
