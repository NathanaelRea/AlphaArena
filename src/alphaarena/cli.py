"""`alphaarena <command> ...`: each command lives in its own module and is imported only when run.

A command is a function `main(argv: list[str]) -> int`. Commands that take a game config use
`add_config_args(parser)` (positional CONFIG plus repeatable `--set key=value` dotted overrides) and
`load_config_args(args)`.
"""
from __future__ import annotations

import argparse
import importlib
import json
import sys
from typing import Any

# name: (module, function, one-line help)
COMMANDS: dict[str, tuple[str, str, str]] = {
    "schema": ("alphaarena.sim.check", "schema_main", "validate a simulator's schema; print its hash and a summary"),
    "check": ("alphaarena.sim.check", "main", "play random games and check frames, seats, outcomes, encodings, determinism, snapshots"),
    "serve": ("alphaarena.sim.server", "main", "run a simulator as a socket or stdin/stdout server (protocol section 6)"),
    "bench": ("alphaarena.sim.bench", "main", "simulator steps per second and AlphaArena's overhead per step"),
    "check-gpu": ("alphaarena.model.device", "main", "check that PyTorch sees the GPU (ROCm or CUDA) and what works on it"),
    "train": ("alphaarena.train.run", "main", "train with PPO (actors + learner)"),
    "actor": ("alphaarena.train.bridge", "actor_main", "run remote actors that feed a learner on another machine"),
    "eval": ("alphaarena.eval.play", "main", "play a checkpoint (or a baseline) on fixed seeds; per-seed CSV"),
    "compare": ("alphaarena.eval.compare", "main", "paired comparison of two checkpoints or configs (SPRT)"),
    "sweep": ("alphaarena.eval.sweep", "main", "short trainings over a grid or random sample of settings"),
    "league": ("alphaarena.eval.league", "main", "round-robin tables of checkpoints and baselines, with Elo ratings"),
    "plateau": ("alphaarena.loop.plateau", "main", "detect whether training has stopped improving"),
    "report": ("alphaarena.loop.report", "main", "rank a checkpoint's likely mistakes, with readable replays"),
    "trial": ("alphaarena.loop.trial", "main", "branch training with and without a hint and compare"),
}
ALIASES = {"check-determinism": "check"}


def _usage() -> str:
    w = max(len(c) for c in COMMANDS)
    lines = ["usage: alphaarena <command> [args...]", "", "commands:"]
    lines += [f"  {c:<{w}}  {h}" for c, (_, _, h) in COMMANDS.items()]
    lines += ["", "Run `alphaarena <command> --help` for a command's arguments."]
    return "\n".join(lines)


def run_command(name: str, module: str, func: str, argv: list[str]) -> int:
    try:
        mod = importlib.import_module(module)
    except ModuleNotFoundError as e:
        # only the command's own module (or a package above it) missing means "not written yet";
        # a missing dependency inside an existing module is a real error.
        if e.name and (module == e.name or module.startswith(e.name + ".")):
            print(f"alphaarena {name}: not implemented yet ({module} is missing)", file=sys.stderr)
            return 2
        raise
    fn = getattr(mod, func, None)
    if fn is None:
        print(f"alphaarena {name}: not implemented yet ({module}.{func} is missing)", file=sys.stderr)
        return 2
    rc = fn(argv)
    return int(rc or 0)


def main(argv: list[str] | None = None) -> int:
    argv = sys.argv[1:] if argv is None else list(argv)
    if not argv or argv[0] in ("-h", "--help", "help"):
        print(_usage())
        return 0 if argv else 2
    name = ALIASES.get(argv[0], argv[0])
    if name not in COMMANDS:
        print(f"alphaarena: unknown command {argv[0]!r}\n\n{_usage()}", file=sys.stderr)
        return 2
    module, func, _ = COMMANDS[name]
    return run_command(name, module, func, argv[1:])


# ---- helpers for commands --------------------------------------------------------------------

def parse_value(text: str) -> Any:
    """`--set` values: JSON if it parses (numbers, true/false, lists, quoted strings), else the raw string."""
    try:
        return json.loads(text)
    except json.JSONDecodeError:
        return text


def parse_overrides(items: list[str] | None) -> dict[str, Any]:
    out = {}
    for it in items or []:
        key, sep, val = it.partition("=")
        if not sep or not key:
            raise SystemExit(f"--set expects key=value, got {it!r}")
        out[key.strip()] = parse_value(val)
    return out


def add_config_args(parser: argparse.ArgumentParser) -> None:
    parser.add_argument("config", metavar="CONFIG", help="game config (TOML)")
    parser.add_argument("--set", dest="overrides", action="append", default=[], metavar="KEY=VALUE",
                        help="override a config key, e.g. --set train.lr=1e-4 --set simulator.frames=json (repeatable)")


def load_config_args(args: argparse.Namespace):
    from .config import ConfigError, load
    try:
        return load(args.config, parse_overrides(args.overrides))
    except (OSError, ConfigError) as e:
        raise SystemExit(f"cannot load config {args.config}: {e}")


if __name__ == "__main__":
    sys.exit(main())
