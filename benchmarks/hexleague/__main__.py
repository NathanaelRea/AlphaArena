"""Play every ordering in a five-player Hextrade league and compare matched substitutions."""

import argparse
import csv as csv_reader
import json
import tomllib
from pathlib import Path

from benchmarks.league_history.native import Native, NativeError
from benchmarks.matchups import tables
from optimizer.store import digest, read, write

from . import ROSTER, cycles, markdown, summarize, validate


def model(path):
    summary = read(path / "summary.json")
    run = read(path / "run.json")
    ckpt = path / "checkpoints/latest.aa"
    if (
        run["game"] != "hextrade"
        or summary["stop_reason"] != "total_env_steps"
        or any(summary["totals"][k] for k in ("errors", "truncated", "skipped"))
    ):
        raise ValueError(f"need clean completed Hextrade training for {path}")
    return {
        "path": str(ckpt),
        "digest": digest(ckpt),
        "seed": run["config"]["train"]["seed"],
        "version": summary["version"],
        "steps": summary["env_steps"],
        "schema": run["schema_hash"],
        "reference": run["config"]["selfplay"]["reference"],
    }


def play(out, order, specs, seeds, config, artifacts):
    folder = out / "".join(order)
    names = [specs[p]["path"] for p in order]
    plan = {
        "players": [specs[p] for p in order],
        "start": seeds.start,
        "count": len(seeds),
        "artifacts": artifacts,
    }
    stamp = folder / "receipt.json"
    csv = folder / "games.csv"
    report = folder / "league.json"
    n = len(order)
    if stamp.exists():
        if read(stamp) != {
            "plan": plan,
            "games": digest(csv),
            "report": digest(report),
        }:
            raise ValueError(f"changed run {folder}")
    else:
        Native().run(
            [
                "league",
                str(config),
                "--players",
                *names,
                "--games",
                str(len(seeds) * n),
                "--anchor",
                "mean",
                "--bootstrap",
                "0",
                "--out",
                str(folder),
                "--set",
                f"settings.eval.players={n}",
                "--set",
                f"seeds.eval_start={seeds.start}",
                "--set",
                f"seeds.eval_count={len(seeds)}",
                "--set",
                "hints.lookahead.enabled=false",
                "--set",
                "plan.diagnostic_true_deal=false",
            ]
        )
    data = read(report)
    if (
        data["game"] != "hextrade"
        or data["seats"] != n
        or data["games"] != len(seeds) * n
        or data["settings"] != {"players": n}
        or [p["spec"] for p in data["players"]] != names
    ):
        raise ValueError("incorrect league setup")
    labels = {}
    for p, info in zip(order, data["players"], strict=True):
        labels[info["label"]] = p
        if p == "R":
            if info["player"] != "reference":
                raise ValueError("reference changed")
        elif (
            info["version"] != specs[p]["version"]
            or info["player"] != "model"
            or not info["greedy"]
            or not info["ema"]
            or info["checkpoint"] != specs[p]["path"]
            or digest(info["checkpoint"]) != specs[p]["digest"]
        ):
            raise ValueError(f"unexpected model {p}")
    with csv.open(newline="") as stream:
        if any(
            json.loads(row["settings"]) != data["settings"] or int(row["steps"]) <= 0
            for row in csv_reader.DictReader(stream)
        ):
            raise ValueError("unexpected settings or empty game")
    result = {
        tuple(labels[p] for p in row): panel
        for row, panel in tables(data, csv, seeds).items()
    }
    for panel in result.values():
        for scores in panel.values():
            if abs(sum(scores) - 1) > 1e-6:
                raise ValueError("seat scores must share one point")
    if not stamp.exists():
        write(stamp, {"plan": plan, "games": digest(csv), "report": digest(report)})
    return result


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--peers", type=Path, nargs=3, required=True)
    p.add_argument("--challenger", type=Path)
    p.add_argument("--out", type=Path, required=True)
    p.add_argument("--start", type=int, default=8000)
    p.add_argument("--boards", type=int, default=192)
    args = p.parse_args()
    try:
        config = Path("configs/hextrade.toml")
        cfg = tomllib.loads(config.read_text())
        seeds = range(args.start, args.start + args.boards)
        if (
            args.boards < 2
            or args.start < 0
            or seeds.stop > min(cfg["seeds"]["train_start"], cfg["seeds"]["test_start"])
        ):
            raise ValueError("need at least two non-test validation boards")
        models = [model(path) for path in args.peers]
        if args.challenger:
            models.append(model(args.challenger))
        if (
            len({m["seed"] for m in models}) != len(models)
            or len({m["schema"] for m in models}) != 1
            or max(m["steps"] for m in models) > 1.1 * min(m["steps"] for m in models)
        ):
            raise ValueError(
                "expected independent training seeds, common schema and comparable step counts"
            )
        specs = dict(zip(("A", "B", "C", "D")[: len(models)], models, strict=True))
        specs["R"] = {"path": "reference"}
        artifacts = {
            "config": digest(config),
            "library": digest(cfg["simulator"]["library"]),
            "engine": digest("target/release/alphaarena"),
        }
        roster = ROSTER if args.challenger else ROSTER[:-1]
        board = {}
        for order in cycles(roster):
            print("".join(order), flush=True)
            board.update(play(args.out, order, specs, seeds, config, artifacts))
        validate(board, seeds, roster)
        if args.challenger:
            result = summarize(board, seeds) | {
                "players": specs,
                "start": seeds.start,
                "artifacts": artifacts,
            }
            write(args.out / "report.json", result)
            (args.out / "report.md").write_text(markdown(result))
        else:
            print("Peer games ready. Add --challenger to complete the league.")
    except (OSError, NativeError, ValueError, KeyError) as error:
        p.error(str(error))


if __name__ == "__main__":
    main()
