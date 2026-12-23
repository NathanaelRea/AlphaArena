"""Compare second-round label sources at equal learner updates on a third board split."""

import argparse
import json
import random
import subprocess
import time
from pathlib import Path

from optimizer.discovery import SimulatorClient
from optimizer.runner import BINARY
from optimizer.store import digest, read, write

from .correct import collect
from .layouts import representatives
from .learning import summarize
from .regret import evaluate

ARMS = ("duplicate", "student", "diverse", "mixed")
BOTS = ("greedy", "reply", "tactical")
SEEDS = range(9600, 9616)


def sample(pool, n, seed):
    if not pool or n < 1:
        raise ValueError("missing correction pool")
    rng = random.Random(seed)
    ordered = list(pool)
    result = []
    while len(result) < n:
        rng.shuffle(ordered)
        result.extend(ordered[: n - len(result)])
    return result


def freeze(path, data):
    if path.exists() and read(path) != data:
        raise ValueError(f"experiment changed at {path}")
    write(path, data)


def dataset(out, source, extra, count, seed):
    files = [source, *extra]
    blocks = []
    headers = []
    for i, path in enumerate(files):
        with path.open() as stream:
            headers.append(json.loads(next(stream)))
            lines = list(stream)
        if i == 0:
            if len(lines) != count:
                raise ValueError("wrong primary dataset length")
            blocks.extend(lines)
        else:
            blocks.extend(
                sample(
                    lines, count // len(extra) + int(i <= count % len(extra)), seed + i
                )
            )
    if len(blocks) != 2 * count or any(
        h["split"] != "train"
        or h["input_hash"] != headers[0]["input_hash"]
        or h["oracle"]["holdout_sha256"] != headers[0]["oracle"]["holdout_sha256"]
        for h in headers
    ):
        raise ValueError("mixed splits or incorrect training budget")
    header = headers[0] | {
        "sources": [
            {
                "file": str(p),
                "sha256": digest(p),
                "cost": h["cost"],
                "oracle": h["oracle"],
            }
            for p, h in zip(files, headers, strict=True)
        ]
    }
    with out.open("w") as stream:
        print(json.dumps(header), file=stream)
        stream.writelines(blocks)


def clone(config, out, data, seed):
    checkpoint = out / "checkpoints/latest.aa"
    manifest = {"data": digest(data), "seed": seed, "config": digest(config)}
    receipt = out / "verified.json"
    if not receipt.exists():
        if out.exists():
            raise ValueError(f"incomplete training in {out}")
        subprocess.run(
            [
                BINARY,
                "clone",
                config,
                "--data",
                data,
                "--run-dir",
                out,
                "--epochs",
                "12",
                "--set",
                f"train.seed={seed}",
                "--set",
                f"distill.seed={seed}",
                "--set",
                "train.ema_decay=0.95",
                "--set",
                "distill.pretrain_minibatch=256",
            ],
            check=True,
        )
    epochs = [
        json.loads(line) for line in (out / "clone.jsonl").read_text().splitlines()
    ]
    if len(epochs) != 12 or any(e["skipped"] for e in epochs):
        raise ValueError("incomplete cloning")
    freeze(receipt, manifest | {"model": digest(checkpoint)})
    return checkpoint


def experiment(cfg, out, solver):
    freeze(
        out / "plan.json",
        {
            "config": digest(cfg),
            "solver": digest(solver),
            "binary": digest(BINARY),
            "seeds": list(SEEDS),
            "arms": list(ARMS),
            "bots": list(BOTS),
        },
    )
    with SimulatorClient([str(BINARY), "serve", str(cfg), "--stdio"]) as client:
        seeds = representatives(client, 10000, 90000)
    random.Random(40123).shuffle(seeds)
    panel = out / "held.json"
    freeze(panel, seeds[1200:1800])

    def create(target, config, teacher="reference"):
        if not (target / "summary.json").exists():
            collect(config, target, solver, 12288, panel, str(teacher))
        return target / "corrected.jsonl"

    configs = {}
    libraries = {}
    for bot in BOTS:
        config = out / f"{bot}.toml"
        text = cfg.read_text().replace('bot = "tactical"', f'bot = "{bot}"')
        if text.count(f'bot = "{bot}"') != 2:
            raise ValueError("need tactical bot in train and evaluation settings")
        config.write_text(text)
        configs[bot] = config
        libraries[bot] = create(out / bot, config)
    primary = libraries["tactical"]
    count = read(out / "tactical/summary.json")["labels"]
    for seed in SEEDS:
        folder = out / str(seed)
        student = clone(cfg, folder / "teacher", primary, seed)
        own = create(folder / "student-labels", cfg, student)
        sources = {
            "duplicate": [primary],
            "student": [own],
            "diverse": [libraries["greedy"], libraries["reply"]],
            "mixed": [own, libraries["greedy"], libraries["reply"]],
        }
        for i in range(len(ARMS)):
            name = ARMS[(seed + i) % len(ARMS)]
            training = folder / f"{name}.jsonl"
            dataset(training, primary, sources[name], count, seed)
            model = clone(cfg, folder / name, training, seed)
            for bot in BOTS:
                report = folder / name / bot
                if not (report / "report.json").exists():
                    evaluate(configs[bot], model, report, solver, 0, 1200, panel)
            print("completed", seed, name, time.time(), flush=True)
    paths = {
        f"{a}-{b}": [out / str(s) / a / b for s in SEEDS] for a in ARMS for b in BOTS
    }
    pairs = [(f"duplicate-{b}", f"{a}-{b}") for a in ARMS[1:] for b in BOTS]
    write(out / "comparison.json", summarize(paths, pairs))


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("config", type=Path)
    p.add_argument("--out", type=Path, required=True)
    p.add_argument(
        "--solver", type=Path, default=Path("target/release/examples/regret")
    )
    a = p.parse_args()
    experiment(a.config, a.out, a.solver)


if __name__ == "__main__":
    main()
