"""Run a seat-balanced round robin and inspect fixed-player matchups."""

import argparse
import json
import tomllib
from pathlib import Path

from benchmarks.league_history.native import Native, NativeError
from benchmarks.matchups import analyze


def markdown(report):
    players = report["players"]
    ids = {p: f"P{i + 1}" for i, p in enumerate(players)}
    pairs = {(p["player"], p["opponent"]): p["relative"] for p in report["pairs"]}

    def fmt(stats, center=0):
        mark = "*" if abs(stats["mean"] - center) > stats["margin"] else ""
        return f"{stats['mean']:.3f}{mark}"

    lines = [
        f"# {report['game']} matchups",
        "",
        f"{report['games']} games · {report['seats']} seats · {report['seeds']} validation seeds · {report['blocks']} independent sampling units assumed.",
        "",
        "An asterisk marks a difference clearing the conservative 95% simultaneous margin across this report. Other patterns are exploratory.",
        "",
        "## Relative performance",
        "",
        "Each cell is the fraction of shared games where the row player outscored the column player, with half credit for ties. With more than two seats, other players also influence this comparison.",
        "",
        "| Player | " + " | ".join(ids.values()) + " |",
        "|---|" + "---:|" * len(players),
    ]
    for a in players:
        cells = [fmt(pairs[a, b], 0.5) if a != b else "—" for b in players]
        lines.append(f"| {ids[a]} `{a}` | " + " | ".join(cells) + " |")
    lines.extend(
        [
            "",
            "## Shared games by outcome",
            "",
            "Counts compare the first listed player to the second. A tie can include two players sharing a loss to a third player.",
            "",
            "| Pair | Games | Higher | Tied | Lower |",
            "|---|---:|---:|---:|---:|",
        ]
    )
    for i, a in enumerate(players):
        for b in players[i + 1 :]:
            p = pairs[a, b]
            lines.append(
                f"| {ids[a]} vs {ids[b]} | {p['games']} | {p['higher']} | {p['tied']} | {p['lower']} |"
            )
    if report["blind_spots"]:
        lines.extend(
            [
                "",
                "## Possible blind spots",
                "",
                "Largest shortfall for each player against a single opponent, relative to the league rating model fitted on the same games. Treat these as leads for fresh evaluation.",
                "",
                "| Player | Opponent | Relative score | Fitted | Gap |",
                "|---|---|---:|---:|---:|",
            ]
        )
        for b in report["blind_spots"]:
            lines.append(
                f"| {ids[b['player']]} | {ids[b['opponent']]} | {b['relative_score']:.3f} | {b['expected']:.3f} | {b['gap']:+.3f} |"
            )
    lines.extend(["", "## Observed cycles", ""])
    if not report["cycles"]:
        lines.append("No three-player cycle appeared in the observed means.")
    for c in report["cycles"]:
        path = c["players"]
        lines.append(
            "- "
            + " → ".join(ids[p] for p in [*path, path[0]])
            + f" · weakest edge {c['weakest_edge']:.3f}"
            + ("*" if c["clears_margin"] else "")
        )
    lines.extend(
        [
            "",
            "## Matched opponent replacements",
            "",
            "Change in the focal player's raw score when the replacement takes the previous opponent's seat. Every other player, seat, setup and seed stays fixed. This tests the policy substitution for this schedule. It cannot explain which mechanic caused the difference.",
            "",
        ]
    )
    if report["swaps"]:
        lines.extend(
            [
                "| Player | Previous | Replacement | Matched table pairs | Score change |",
                "|---|---|---|---:|---:|",
            ]
        )
        for s in report["swaps"]:
            lines.append(
                f"| {ids[s['player']]} | {ids[s['before']]} | {ids[s['after']]} | {s['table_pairs']} | {fmt(s['change'])} |"
            )
    else:
        lines.append(
            "No single-opponent replacements matched. Include more distinct policies than seats."
        )
    lines.extend(
        [
            "",
            "## Seat differences",
            "",
            "Mean raw score in this seat compared with the same players in all other rotations. Rotating the table moves opponents too. These results describe this roster and schedule.",
            "",
            "| Player | Seat | Score | Difference |",
            "|---|---:|---:|---:|",
        ]
    )
    for r in report["by_seat"]:
        lines.append(
            f"| {ids.get(r['player'], 'Roster')} | {r['seat']} | {r['score']['mean']:.3f} | {fmt(r['versus_other_seats'])} |"
        )
    return "\n".join(lines) + "\n"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("config", type=Path)
    parser.add_argument("--players", nargs="+", required=True)
    parser.add_argument(
        "--seeds", type=int, default=24, help="validation seeds per table and rotation"
    )
    parser.add_argument(
        "--offset", type=int, default=0, help="skip this many validation seeds"
    )
    parser.add_argument("--seats", type=int, help="override settings.eval.players")
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument(
        "--set",
        action="append",
        default=[],
        help="planner, evaluation setting or bot override",
    )
    args = parser.parse_args()
    cfg = tomllib.loads(args.config.read_text())
    seats = (
        args.seats
        if args.seats is not None
        else cfg.get("settings", {}).get("eval", {}).get("players", 2)
    )
    if (
        not isinstance(seats, int)
        or seats < 2
        or len(set(args.players)) != len(args.players)
        or len(args.players) < seats
    ):
        parser.error(
            "provide a distinct player for every seat and a fixed seat count >= 2"
        )
    seeds = cfg["seeds"]
    start = seeds["eval_start"] + args.offset
    if (
        seeds.get("eval_file")
        or args.offset < 0
        or not 1 <= args.seeds <= seeds["eval_count"] - args.offset
        or start + args.seeds > min(seeds["test_start"], seeds["train_start"])
    ):
        parser.error(
            "use a contiguous validation seed range inside the config's evaluation split"
        )
    if args.config.stem in ("chess", "skirmish") and (start % 2 or args.seeds % 2):
        parser.error("use complete opening pairs")
    overrides = args.set.copy()
    for item in overrides:
        key, sep, _ = item.partition("=")
        if (
            not sep
            or not key.startswith(("plan.", "settings.eval.", "simulator.options."))
            or key.strip() == "settings.eval.players"
        ):
            parser.error(
                "use --seats for players and --set for plan, settings.eval or simulator.options only"
            )
    if args.seats is not None:
        overrides.append(f"settings.eval.players={seats}")
    overrides.extend(
        [
            "hints.lookahead.enabled=false",
            "plan.diagnostic_true_deal=false",
            f"seeds.eval_start={start}",
            f"seeds.eval_count={args.seeds}",
        ]
    )
    args.out.mkdir(parents=True, exist_ok=False)
    try:
        native = args.out.resolve() / "league"
        league = Native(cwd=Path.cwd()).league(
            str(args.config),
            args.players,
            args.seeds * seats,
            0,
            "auto",
            native,
            sets=overrides,
        )
        if league["seats"] != seats or len(league["players"]) != len(args.players):
            raise ValueError(
                "seat count or roster changed after resolving the config and player paths"
            )
        report = analyze(league, native / "games.csv", range(start, start + args.seeds))
    except (NativeError, ValueError) as e:
        parser.error(str(e))
    report.update(
        settings=league["settings"],
        config=str(args.config),
        overrides=overrides,
        first_seed=start,
        roster=league["players"],
    )
    (args.out / "report.json").write_text(
        json.dumps(report, indent=2, allow_nan=False) + "\n"
    )
    (args.out / "report.md").write_text(markdown(report))
    print(markdown(report))


if __name__ == "__main__":
    main()
