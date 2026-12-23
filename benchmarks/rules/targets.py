"""Compare chosen-action and uniform optimal-action labels on the same positions."""

import argparse
import json
import random
import tomllib
from pathlib import Path

from optimizer.discovery import SimulatorClient
from optimizer.runner import BINARY
from optimizer.store import digest, read, write
from optimizer.validation import paired

from .budget import BOTS, clone, dataset, freeze
from .correct import collect
from .defense import DEFENSES, challenge
from .layouts import representatives

SEEDS = range(9800, 9816)


def experiment(config, out, solver):
    cfg = tomllib.loads(config.read_text())
    if "distill" in cfg or any(
        cfg["settings"][stage]
        != {"bot": "tactical", "scoring": "standard", "opening": "standard"}
        for stage in ("train", "eval")
    ):
        raise ValueError("expected standard tactical config with default distillation")
    freeze(
        out / "plan.json",
        {
            "config": digest(config),
            "library": digest(cfg["simulator"]["library"]),
            "solver": digest(solver),
            "binary": digest(BINARY),
            "seeds": list(SEEDS),
            "defenses": list(DEFENSES),
            "sources": list(BOTS),
        },
    )
    with SimulatorClient([str(BINARY), "serve", str(config), "--stdio"]) as client:
        layouts = representatives(client, 10000, 90000)
    random.Random(40123).shuffle(layouts)
    panel = layouts[1800:]
    held = out / "held.json"
    freeze(held, panel)
    for name in (*BOTS, *DEFENSES):
        text = config.read_text().replace('bot = "tactical"', f'bot = "{name}"')
        bot = out / f"{name}.toml"
        if tomllib.loads(text)["settings"]["train"]["bot"] != name:
            raise ValueError("cannot set bot")
        bot.write_text(text)
        if name in BOTS and not (out / name / "summary.json").exists():
            collect(bot, out / name, solver, 12288, held, all_optimal=True)
    count = read(out / "tactical/summary.json")["labels"]
    source = out / "tactical/corrected.jsonl"
    extra = [out / bot / "corrected.jsonl" for bot in ("greedy", "reply")]
    floors: dict[str, list[list[float]]] = {"hard": [], "soft": []}
    for seed in SEEDS:
        folder = out / str(seed)
        folder.mkdir(exist_ok=True)
        data = folder / "labels.jsonl"
        dataset(data, source, extra, count, seed)
        for mode in ("hard", "soft") if seed % 2 == 0 else ("soft", "hard"):
            training = out / f"{mode}.toml"
            training.write_text(
                config.read_text() + f'\n[distill]\ntargets = "{mode}"\n'
            )
            player = clone(training, folder / mode, data, seed)
            responses = []
            for bot in DEFENSES:
                target = folder / mode / bot
                responses.append(
                    challenge(out / f"{bot}.toml", player, target, solver, held)
                )
            floors[mode].append(list(map(min, zip(*responses, strict=True))))
    comparison = paired(floors["hard"], floors["soft"], 0)
    result = {
        "worst_first_score": {
            k: sum(map(sum, v)) / (len(SEEDS) * len(panel)) for k, v in floors.items()
        },
        "change": comparison,
    }
    write(out / "comparison.json", result)
    print(json.dumps(result))


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("config", type=Path)
    p.add_argument("--out", type=Path, required=True)
    p.add_argument(
        "--solver", type=Path, default=Path("target/release/examples/regret")
    )
    args = p.parse_args()
    experiment(args.config, args.out, args.solver)


if __name__ == "__main__":
    main()
