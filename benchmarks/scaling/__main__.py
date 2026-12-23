"""Compare network sizes at one fixed environment-step or training-time budget."""

import argparse
import math
import statistics
import subprocess
import tempfile
from pathlib import Path

from optimizer.recipes import SIZES, flags
from optimizer.store import checkpoint_info, digest, environment, read, write

BINARY = Path("target/release/alphaarena")
STRIDE = 100_000_000


def arguments(argv=None):
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("config", type=Path)
    p.add_argument("--out", type=Path, required=True)
    p.add_argument(
        "--resume",
        action="store_true",
        help="reuse verified runs and restart interrupted arms",
    )
    p.add_argument("--sizes", default="micro,compact,light")
    p.add_argument("--seeds", default="1,2,3", help="distinct training seeds")
    p.add_argument("--games", type=int, default=120)
    p.add_argument(
        "--every", type=int, default=10, help="save every N updates and at stop"
    )
    limit = p.add_mutually_exclusive_group(required=True)
    limit.add_argument("--steps", type=int)
    limit.add_argument("--seconds", type=float)
    args = p.parse_args(argv)
    args.sizes = args.sizes.split(",")
    try:
        args.seeds = [int(s) for s in args.seeds.split(",")]
    except ValueError:
        p.error("expected comma-separated integer seeds")
    if (
        len(args.sizes) < 2
        or set(args.sizes) - SIZES.keys()
        or len(args.sizes) != len(set(args.sizes))
    ):
        p.error("choose at least two distinct sizes from " + ",".join(SIZES))
    if len(args.seeds) != len(set(args.seeds)) or min(args.seeds) < 0:
        p.error("choose distinct nonnegative training seeds")
    budget = args.steps if args.steps is not None else args.seconds
    if not math.isfinite(budget) or min(budget, args.games, args.every) <= 0:
        p.error("budget, games and checkpoint interval must be positive")
    return args


def validate(result, seeds):
    rows = sorted(result["games_detail"], key=lambda r: r["seed"])
    if (
        result["seed_split"] != "validation"
        or result["errors"]
        or [r["seed"] for r in rows] != list(seeds)
        or any(r["error"] or r["result"] < 0 or not 0 <= r["score"] <= 1 for r in rows)
    ):
        raise ValueError("incomplete or invalid validation panel")
    return [
        (r["seed"], r["seat"], r["players"], r["opponent"], r["settings"]) for r in rows
    ]


def point(info, score, baseline):
    steps, seconds = info["steps"], info["seconds"]
    if steps <= 0 or not math.isfinite(seconds) or seconds <= 0:
        raise ValueError("checkpoint lacks positive training cost counters")
    gain = score - baseline
    return {
        "version": info["version"],
        "steps": steps,
        "seconds": seconds,
        "score": score,
        "gain_per_second": gain / seconds,
        "gain_per_1000_steps": 1000 * gain / steps,
        "steps_per_second": steps / seconds,
    }


def train_settings(args, size, seed, start):
    width, depth, heads = SIZES[size]
    return {
        "model.d_model": width,
        "model.n_layers": depth,
        "model.n_heads": heads,
        "model.head_hidden": 2 * width,
        "train.seed": seed,
        "seeds.train_start": start,
        "train.total_updates": 0,
        "train.total_env_steps": args.steps or 0,
        "train.time_limit_minutes": (args.seconds or 0) / 60,
        "train.checkpoint_every": args.every,
        "train.device": "cpu",
        "train.actor_device": "cpu",
        "train.learner_threads": 1,
        "train.actor_threads": 1,
        "train.n_actors": 1,
        "eval.background": False,
    }


def markdown(report):
    lines = [
        "# Network scaling",
        "",
        f"Validation games per checkpoint {report['games']}. Random score {report['random']:.4f}.",
        "",
        "| Size | Seed | Parameters | Update | Steps | Seconds | Score | Gain/s | Gain/1k steps |",
        "|---|---:|---:|---:|---:|---:|---:|---:|---:|",
    ]
    for run in report["runs"]:
        for row in run["curve"]:
            lines.append(
                f"| {run['size']} | {run['seed']} | {run['parameters']} | {row['version']} | "
                f"{row['steps']} | {row['seconds']:.3f} | {row['score']:.4f} | "
                f"{row['gain_per_second']:.5g} | {row['gain_per_1000_steps']:.5g} |"
            )
    lines += [
        "",
        "## Final checkpoints across training seeds",
        "",
        "| Size | Mean score | Sample SD | Mean gain/s | Mean gain/1k steps |",
        "|---|---:|---:|---:|---:|",
    ]
    for size, stats in report["final"].items():
        sd = stats["score_sd"]
        lines.append(
            f"| {size} | {stats['score']:.4f} | {f'{sd:.4f}' if sd is not None else '—'} | "
            f"{stats['gain_per_second']:.5g} | {stats['gain_per_1000_steps']:.5g} |"
        )
    return "\n".join(lines) + "\n"


def training_receipt(folder, settings):
    run = read(folder / "run.json")
    for key, expected in settings.items():
        section, option = key.split(".")
        if run["config"][section][option] != expected:
            raise ValueError(f"training override mismatch for {key}")
    paths = [
        folder / "summary.json",
        folder / "run.json",
        *sorted((folder / "checkpoints").glob("v*.aa")),
    ]
    return {str(path.relative_to(folder)): digest(path) for path in paths}


def main():
    args = arguments()
    root = args.out
    if args.resume:
        plan = read(root / "plan.json")
    else:
        root.mkdir(parents=True, exist_ok=False)

    def invoke(verb, *extra):
        cmd = [str(BINARY), verb, str(args.config), *map(str, extra)]
        with (root / "commands.log").open("a") as log:
            print(cmd, file=log, flush=True)
            subprocess.run(cmd, check=True, stdout=log, stderr=log)

    if not args.resume:
        invoke(
            "schema",
            "--resolved",
            root / "resolved.json",
            "--json",
            root / "schema.json",
        )
    cfg = read(root / "resolved.json")
    sim = cfg["simulator"]
    spec = {
        "config": str(args.config),
        "config_hash": digest(args.config),
        "engine": digest(BINARY),
        "schema": digest(root / "schema.json"),
        "resolved": digest(root / "resolved.json"),
        "library": digest(sim["library"]) if sim["kind"] == "capi" else None,
        "games": args.games,
        "seeds": args.seeds,
        "sizes": args.sizes,
        "steps": args.steps,
        "seconds": args.seconds,
        "every": args.every,
        "shapes": {size: list(SIZES[size]) for size in args.sizes},
    }
    if args.resume:
        if spec != plan or sim["kind"] != "capi":
            raise ValueError(
                "resume needs identical settings and the original native simulator"
            )
    else:
        write(root / "plan.json", spec)
    s = cfg["seeds"]
    seeds = range(s["eval_start"], s["eval_start"] + args.games)
    if (
        s["eval_file"]
        or args.games > s["eval_count"]
        or seeds.stop > s["train_start"]
        or (s["test_count"] and s["test_start"] + s["test_count"] > s["train_start"])
        or (
            s["test_count"]
            and seeds.start < s["test_start"] + s["test_count"]
            and seeds.stop > s["test_start"]
        )
    ):
        raise ValueError(
            "require contiguous validation seeds disjoint from test and training"
        )
    if cfg["hints"]["lookahead"]["enabled"]:
        raise ValueError("exact-snapshot lookahead is excluded")

    def evaluate(player, path):
        invoke(
            "eval",
            "--player",
            player,
            "--seeds",
            args.games,
            "--json",
            path,
            "--quiet",
            "--device",
            "cpu",
        )
        return read(path)

    random = evaluate("random", root / "random.json")
    panel = validate(random, seeds)
    if args.games % panel[0][2]:
        raise ValueError("choose enough validation games for complete seat rotations")
    report = {
        "config": str(args.config),
        "config_hash": digest(args.config),
        "environment": environment(BINARY),
        "games": args.games,
        "random": random["score"],
        "steps": args.steps,
        "seconds": args.seconds,
        "every": args.every,
        "seeds": args.seeds,
        "sizes": args.sizes,
        "runs": [],
        "final": {},
    }
    for index, seed in enumerate(args.seeds):
        start = s["train_start"] + index * STRIDE
        order = args.sizes if index % 2 == 0 else reversed(args.sizes)
        for size in order:
            folder = root / size / str(seed)
            settings = train_settings(args, size, seed, start)
            receipt = folder / "training.json"
            if receipt.exists():
                if not args.resume or read(receipt) != training_receipt(
                    folder, settings
                ):
                    raise ValueError(f"changed training artifacts in {folder}")
            else:
                if folder.exists():
                    if not args.resume or not (folder / "run.json").exists():
                        raise ValueError(f"unrecognized run folder {folder}")
                    # A partial time-limited run has no comparable wall-clock budget.
                    # Preserve the prior artifacts and restart this arm from scratch.
                    archive = Path(
                        tempfile.mkdtemp(dir=root, prefix=f"interrupted-{size}-{seed}-")
                    )
                    folder.rename(archive / "run")
                invoke("train", "--run-dir", folder, *flags(settings))
            summary = read(folder / "summary.json")
            expected = "total_env_steps" if args.steps else "time_limit"
            if (
                summary["stop_reason"] != expected
                or summary["totals"]["errors"]
                or summary["totals"]["skipped"]
                or summary["next_seed"] > start + STRIDE
            ):
                raise ValueError(
                    f"incomplete training or seed stream overflow in {folder}"
                )
            if not receipt.exists():
                write(receipt, training_receipt(folder, settings))
            curve = []
            for path in sorted(
                (folder / "checkpoints").glob("v*.aa"), key=lambda p: int(p.stem[1:])
            ):
                info = checkpoint_info(path)
                result = evaluate(path, folder / (path.stem + ".json"))
                if validate(result, seeds) != panel:
                    raise ValueError(f"unmatched validation panel for {path}")
                curve.append(point(info, result["score"], random["score"]))
            if not curve or curve[-1]["version"] != summary["version"]:
                raise ValueError(f"missing final checkpoint in {folder}")
            report["runs"].append(
                {
                    "size": size,
                    "seed": seed,
                    "parameters": result["parameters"],
                    "settings": settings,
                    "curve": curve,
                }
            )
    for size in args.sizes:
        ends = [run["curve"][-1] for run in report["runs"] if run["size"] == size]
        report["final"][size] = {
            key: statistics.mean(r[key] for r in ends)
            for key in ("score", "gain_per_second", "gain_per_1000_steps")
        }
        report["final"][size]["score_sd"] = (
            statistics.stdev(r["score"] for r in ends) if len(ends) > 1 else None
        )
    write(root / "report.json", report)
    (root / "report.md").write_text(markdown(report))
    print(root / "report.md")


if __name__ == "__main__":
    main()
