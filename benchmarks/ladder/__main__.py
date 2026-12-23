"""Evaluate a checkpoint across a ladder of opponents or rule settings."""

import argparse
import json
import shlex
import subprocess
import tomllib
from pathlib import Path

from benchmarks.audit import check
from benchmarks.ladder import LEVELS, compare
from benchmarks.ladder.curve import archive, curve_svg


def command(args, level, side, point):
    suffix = f"-v{point['version']}" if side == "player" and "version" in point else ""
    output = args.out / f"{level.name}-{side}{suffix}.json"
    cmd = [
        "./alphaarena",
        "eval",
        f"configs/{args.game}.toml",
        "--player",
        point["checkpoint"] if side == "player" else args.baseline,
        "--seeds",
        str(args.games),
        "--json",
        str(output),
    ]
    if args.record_actions:
        cmd.append("--record-actions")
    if args.offset:
        cmd.extend(
            [
                "--set",
                f"seeds.eval_start={args.start}",
                "--set",
                f"seeds.eval_count={args.games}",
            ]
        )
    if level.players > 1:
        cmd.extend(["--opponent", "reference"])
    for override in level.overrides:
        cmd.extend(["--set", override])
    if args.sample and side == "player":
        cmd.append("--sample")
    return cmd, output


def markdown(report):
    lines = [
        f"# {report['game']} strength ladder",
        "",
        (
            f"Player `{report['player']}` ({'sampled' if report['sample'] else 'default play'}), "
            f"baseline `{report['baseline']}`. Validation seeds {report['first']}–{report['last']}."
        ),
        "",
    ]
    if "curve" in report:
        lines.extend(
            [
                "![Score by training time and environment steps](curve.svg)",
                "",
                "| Update | Seconds | Environment steps | Level | Player score | Baseline | Difference |",
                "|---:|---:|---:|---|---:|---:|---:|",
            ]
        )
        for point in report["curve"]:
            for level in point["levels"]:
                score = level["score"]
                lines.append(
                    f"| {point['version']} | {point['elapsed_s']:.2f} | {point['env_steps']:,} | {level['level']} | {score['mean_a']:.3f} | {score['mean_b']:.3f} | {score['diff']:+.3f} |"
                )
        lines.extend(["", "## Last checkpoint by seat", ""])
    lines.extend(
        [
            "| Level | Seat | Games | Player score | Baseline | Difference | Paired 95% CI |",
            "|---|---|---:|---:|---:|---:|---:|",
        ]
    )
    for row in report["levels"]:
        groups = {"All": row["score"]}
        if row["players"] > 1:
            groups.update(row["by_seat"])
        for seat, stats in groups.items():
            lo, hi = stats["ci95"]
            ci = "—" if lo is None else f"[{lo:+.3f}, {hi:+.3f}]"
            games = row["games"] if seat == "All" else stats["n"]
            lines.append(
                f"| {row['level']} | {seat} | {games} | {stats['mean_a']:.3f} | "
                f"{stats['mean_b']:.3f} | {stats['diff']:+.3f} | {ci} |"
            )
    lines.extend(
        [
            "",
            (
                "Intervals reflect evaluation seeds only. Chess and Skirmish totals use paired openings. "
                "An em dash marks a single sample or constant differences."
            ),
            "",
        ]
    )
    if any(
        level["assistance_mismatches"]
        for point in report.get("curve", [report])
        for level in point["levels"]
    ):
        lines.append(
            "Warning: evaluation assistance differs from training. See report.json for details."
        )
    for point in report.get("curve", [report]):
        for level in point["levels"]:
            for side, stats in level["outcomes"].items():
                if stats["review"]:
                    version = f" v{point['version']}" if "version" in point else ""
                    lines.append(
                        f"Review {level['level']}{version} {side} with {stats['wins']}/{stats['games']} wins. "
                        "Verify difficulty and opponent strength, then repeat on fresh seeds."
                    )
    return "\n".join(lines)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("game", choices=LEVELS)
    parser.add_argument(
        "--player", required=True, help="checkpoint, run directory or eval player"
    )
    parser.add_argument(
        "--offset", type=int, default=0, help="skip this many validation seeds"
    )
    parser.add_argument(
        "--record-actions", action="store_true", help="include action traces for replay"
    )
    parser.add_argument("--baseline", default="reference")
    parser.add_argument(
        "--games", type=int, default=120, help="validation games per side per level"
    )
    parser.add_argument(
        "--level", action="append", help="select one level (repeatable)"
    )
    parser.add_argument(
        "--sample", action="store_true", help="sample candidate moves only"
    )
    parser.add_argument("--out", required=True, type=Path, help="new report directory")
    parser.add_argument("--plan", action="store_true", help="only print eval commands")
    parser.add_argument(
        "--curve", action="store_true", help="evaluate archived run checkpoints"
    )
    parser.add_argument(
        "--points", type=int, help="cap curve checkpoints, including first and last"
    )
    args = parser.parse_args()
    if args.points is not None and not args.curve:
        parser.error("--points requires --curve")
    levels = LEVELS[args.game]
    names = {level.name for level in levels}
    if args.level and (
        set(args.level) - names or len(set(args.level)) != len(args.level)
    ):
        parser.error(f"select distinct levels from {', '.join(sorted(names))}")
    selected = [
        l for l in levels if (l.name in args.level if args.level else not l.optional)
    ]
    with Path(f"configs/{args.game}.toml").open("rb") as f:
        seeds = tomllib.load(f)["seeds"]
    start = args.start = seeds["eval_start"] + args.offset
    if (
        args.offset < 0
        or args.offset + args.games > seeds["eval_count"]
        or seeds.get("eval_file")
    ):
        parser.error("choose a contiguous range inside the validation pool")
    if args.game in ("chess", "skirmish") and start % 2:
        parser.error("use complete pairs starting on an even seed")
    if not 1 <= args.games <= seeds["eval_count"] or any(
        args.games % l.players for l in selected
    ):
        parser.error(
            f"choose 1–{seeds['eval_count']} games with complete seat rotations"
        )
    if start + args.games > min(seeds["test_start"], seeds["train_start"]):
        parser.error("validation seeds overlap reserved seeds")
    try:
        points = (
            archive(Path(args.player), args.points)
            if args.curve
            else [{"checkpoint": args.player, "levels": []}]
        )
    except (ValueError, OSError) as error:
        parser.error(str(error))
    if not args.plan:
        args.out.mkdir(parents=True, exist_ok=False)
    report = {
        "game": args.game,
        "player": args.player,
        "baseline": args.baseline,
        "sample": args.sample,
        "first": start,
        "last": start + args.games - 1,
        "levels": [],
        "versions": {},
    }
    for level in selected:
        results = {}
        commands = {}
        for point in points:
            for side in ("player", "baseline"):
                if side == "baseline" and side in commands:
                    continue
                cmd, output = command(args, level, side, point)
                commands[side] = cmd
                if args.plan:
                    print(shlex.join(cmd))
                    continue
                subprocess.run(cmd, check=True)
                result = json.loads(output.read_text())
                version = result.get("version")
                if args.curve and side == "player":
                    if version != point["version"]:
                        parser.error("checkpoint version changed during evaluation")
                elif report["versions"].setdefault(side, version) != version:
                    parser.error(f"{side} checkpoint changed during evaluation")
                results[side] = result
            if args.plan:
                continue
            row = compare(
                level,
                results["player"],
                results["baseline"],
                range(start, start + args.games),
                paired_openings=args.game in ("chess", "skirmish"),
            )
            mismatches = {
                side: result["assistance_mismatches"]
                for side, result in results.items()
                if result.get("assistance_mismatches")
            }
            row["outcomes"] = {side: check(data) for side, data in results.items()}
            point["levels"].append(
                dict(row, commands=commands.copy(), assistance_mismatches=mismatches)
            )
    if args.plan:
        return
    report["levels"] = points[-1]["levels"]
    if args.curve:
        report["versions"]["player"] = points[-1]["version"]
        report["curve"] = points
        (args.out / "curve.svg").write_text(curve_svg(points))
    (args.out / "report.json").write_text(
        json.dumps(report, indent=2, allow_nan=False) + "\n"
    )
    (args.out / "report.md").write_text(markdown(report))
    print(markdown(report))


if __name__ == "__main__":
    main()
