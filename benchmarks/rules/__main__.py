"""Screen a rule change for seat balance and confirm one frozen choice."""

import argparse
import hashlib
import json
import re
import tomllib
from pathlib import Path

from benchmarks.league_history.native import Native, NativeError
from benchmarks.rules import compare, index, metrics, scalar, screen, verdict


def markdown(report):
    def interval(stats):
        lo, hi = stats["ci95"]
        return "—" if lo is None else f"[{lo:+.3f}, {hi:+.3f}]"

    lines = [
        f"# {report['game']} · {report['rule']}",
        "",
        f"Every seat plays `{report['player']}`. Control `{report['base']}`, frozen choice `{report['winner']}`, recommendation `{report['recommendation']}` ({report['verdict']}).",
        "",
    ]
    for stage in ("screening", "confirmation"):
        panel = report[stage]
        lines.extend(
            [
                f"## {stage.title()}",
                "",
                "Validation seeds "
                + str(panel["first_seed"])
                + "–"
                + str(panel["last_seed"])
                + ". Scores list seats from zero.",
                "",
                "| Setting | Scores | Seat 0 advantage | Seat 0 change (95% CI) | Gap reduction | Wins in seat 0 | Shared outcomes | Mean steps |",
                "|---|---|---:|---:|---:|---:|---:|---:|",
            ]
        )
        for name, arm in panel["arms"].items():
            scores = ", ".join(f"{x:.3f}" for x in arm["seat_scores"])
            change = gap = "—"
            if "paired" in arm:
                p = arm["paired"]
                s = p["first_score_change"]
                change = f"{s['mean']:+.3f} {interval(s)}"
                gap = f"{p['absolute_gap_reduction']:+.3f}"
            lines.append(
                f"| {name} | {scores} | {arm['first_advantage']:+.3f} | {change} | {gap} | {arm['first_wins']} | {arm['shared_outcomes']} | {arm['mean_steps']:.1f} |"
            )
        lines.append("")
    winner = report["confirmation"]["arms"][report["winner"]]
    if "paired" in winner:
        p = winner["paired"]
        lines.extend(
            [
                f"Confirmation intervals for directional gain {interval(p['directional_gain'])} and overshoot margin {interval(p['overshoot_margin'])}. Both lower limits must exceed zero to recommend a change.",
                "",
            ]
        )
    if any(
        arm["assistance_mismatches"] for arm in report["screening"]["arms"].values()
    ):
        lines.append(
            "Evaluation features differ from training. See report.json for assistance mismatches."
        )
    lines.append(
        "Only the fixed policy was tested. Changes in strategy after retraining and effects on other seats require separate checks."
    )
    return "\n".join(lines) + "\n"


def experiment(args):
    cfg = tomllib.loads(args.config.read_text())
    settings = cfg.get("settings", {}).get("eval", {})
    if args.rule in {"players", "probe"} or settings.get("probe") == "test":
        raise ValueError(
            "choose a scalar game rule, excluding players and solver probes"
        )
    if not re.fullmatch(r"[A-Za-z_][A-Za-z_0-9]*", args.rule):
        raise ValueError("invalid rule key")
    values = [args.base, *args.variants]
    if len(set(map(scalar, values))) != len(values):
        raise ValueError("control and candidates must be distinct")
    seeds = cfg["seeds"]
    start = seeds["eval_start"] + args.offset
    if (
        args.games < 4
        or args.games % 2
        or args.offset < 0
        or args.offset + args.games > seeds["eval_count"]
        or seeds.get("eval_file")
        or start + args.games > min(seeds["test_start"], seeds["train_start"])
    ):
        raise ValueError(
            "need an even panel of at least four games within contiguous validation seeds"
        )
    half = args.games // 2
    if args.config.stem in ("chess", "skirmish") and (start % 2 or half % 2):
        raise ValueError(
            "chess and skirmish require an even offset and games divisible by four"
        )
    out = args.out
    player = args.player
    if player not in ("random", "reference"):
        path = Path(player)
        if path.is_dir():
            path = path / "checkpoints/latest.aa"
        player = str(path)
    out.mkdir(parents=True, exist_ok=False)
    native = Native(cwd=Path.cwd())
    report = {
        "config": str(args.config),
        "rule": args.rule,
        "base": args.base,
        "player": player,
        "games": args.games,
        "variants": args.variants,
    }
    if player not in ("random", "reference"):
        # Use one immutable copy even when training is still publishing latest.aa.
        snapshot = out / "player.aa"
        data = Path(player).read_bytes()
        snapshot.write_bytes(data)
        report["checkpoint_sha256"] = hashlib.sha256(data).hexdigest()
        del data
        player = str(snapshot)

    def evaluate(stage, panel, value, n):
        raw = out / f"{stage}-{n}.json"
        native.run(
            [
                "eval",
                str(args.config),
                "--player",
                player,
                "--opponent",
                player,
                "--seat",
                "0",
                "--seeds",
                str(len(panel)),
                "--settings",
                f"{args.rule}={value}",
                "--set",
                f"seeds.eval_start={panel.start}",
                "--set",
                f"seeds.eval_count={len(panel)}",
                "--set",
                "hints.lookahead.enabled=false",
                "--json",
                str(raw),
            ]
        )
        result = json.loads(raw.read_text())
        for key in ("game", "schema_hash", "version"):
            if report.setdefault(key, result.get(key)) != result.get(key):
                raise ValueError(f"unexpected change to {key}")
        size = 2 if report["game"] in ("chess", "skirmish") else 1
        if panel.start % size or len(panel) % size:
            raise ValueError(
                "chess and skirmish require an even offset and games divisible by four"
            )
        report["block_size"] = size
        rows = index(result, panel, player, args.rule, value)
        if report.setdefault("players", rows[0]["players"]) != rows[0]["players"]:
            raise ValueError("number of seats changed")
        arm = metrics(rows, size)
        arm["raw"] = raw.name
        arm["assistance_mismatches"] = result.get("assistance_mismatches", [])
        return rows, arm

    for phase, stage in enumerate(("screening", "confirmation")):
        panel = range(start + phase * half, start + (phase + 1) * half)
        control, stats = evaluate(stage, panel, args.base, 0)
        direction = report.setdefault(
            "direction", 1 if stats["first_advantage"] >= 0 else -1
        )
        arms = {args.base: stats}
        options = args.variants if phase == 0 else [report["winner"]]
        for n, value in enumerate(options, 1):
            if value == args.base:
                continue
            rows, arm = evaluate(stage, panel, value, n)
            arm["paired"] = compare(
                control, rows, report["block_size"], args.rule, direction
            )
            arms[value] = arm
        report[stage] = {
            "first_seed": panel.start,
            "last_seed": panel.stop - 1,
            "arms": arms,
        }
        if phase == 0:
            report["winner"] = screen(args.base, arms)
            (out / "selection.json").write_text(
                json.dumps(report, indent=2, allow_nan=False) + "\n"
            )

    comparison = report["confirmation"]["arms"][report["winner"]].get("paired")
    report["verdict"] = verdict(comparison)
    report["recommendation"] = (
        report["winner"] if report["verdict"] == "confirmed_closer" else args.base
    )
    (out / "report.json").write_text(
        json.dumps(report, indent=2, allow_nan=False) + "\n"
    )
    (out / "report.md").write_text(markdown(report))
    return report


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("config", type=Path)
    parser.add_argument("--rule", required=True)
    parser.add_argument("--base", required=True)
    parser.add_argument("--variants", nargs="+", required=True)
    parser.add_argument("--games", type=int, default=256)
    parser.add_argument("--offset", type=int, default=0)
    parser.add_argument("--player", default="reference")
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args()
    try:
        print(markdown(experiment(args)))
    except (NativeError, ValueError, OSError) as error:
        parser.error(str(error))


if __name__ == "__main__":
    main()
