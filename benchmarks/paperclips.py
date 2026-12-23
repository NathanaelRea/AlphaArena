#!/usr/bin/env python3
"""Rank Universal Paperclips policies by simulated time on the same seeds.

Run from the repository root after building AlphaArena:
    python benchmarks/paperclips.py --player reference --player ppo=runs/model --games 128
"""

import argparse
import json
import math
import statistics
import subprocess
import sys
import tempfile
import time
import tomllib
import urllib.request
from datetime import UTC, datetime
from pathlib import Path
from typing import Any

if __package__:
    from .lib import paired_interval
else:
    from lib import paired_interval


LEADERS = Path(__file__).with_name("paperclips_leaders.json")
LEADERBOARD_API = "https://www.speedrun.com/api/v1/leaderboards/46w334q1/category/jdz8wx6d?embed=players"
RULES_API = "https://www.speedrun.com/api/v1/games/upc/categories"


def snapshot(board, day):
    """Keep the real-time podium and the fastest IGT across the full board."""
    if (board["game"], board["category"], board["timing"]) != (
        "46w334q1",
        "jdz8wx6d",
        "realtime",
    ):
        raise ValueError(
            "expected the real-time Universal Paperclips Any% Patch 2 board"
        )
    players = {
        p["id"]: p["names"]["international"]
        for p in board["players"]["data"]
        if p.get("id")
    }
    records: list[dict[str, Any]] = []
    for item in board["runs"]:
        run = item["run"]
        if run["status"]["status"] != "verified":
            continue
        runner = run["players"][0]
        times = run["times"]
        real, igt = times["realtime_t"], times.get("ingame_t")
        if not math.isfinite(real) or real <= 0:
            raise ValueError("invalid real time for verified run")
        records.append(
            {
                "place": item["place"],
                "runner": runner["name"]
                if runner["rel"] == "guest"
                else players[runner["id"]],
                "url": run["weblink"],
                "realtime_s": real,
                # The API reports zero seconds for missing in-game times.
                "igt_s": igt if igt and math.isfinite(igt) and igt > 0 else None,
            }
        )
    if not records:
        raise ValueError("no verified speedruns returned")
    records.sort(key=lambda r: r["realtime_s"])
    return {
        "as_of_utc": day,
        "category": "Any% Patch 2",
        "url": board["weblink"],
        "api": LEADERBOARD_API,
        "rules": RULES_API,
        "verified_runs": len(records),
        "podium": records[:3],
        "best_igt": min(
            (r for r in records if r["igt_s"]), key=lambda r: r["igt_s"], default=None
        ),
    }


def refresh_leaders():
    with urllib.request.urlopen(LEADERBOARD_API, timeout=15) as response:
        leaders = snapshot(
            json.load(response)["data"], datetime.now(UTC).date().isoformat()
        )
    LEADERS.write_text(json.dumps(leaders, indent=2, ensure_ascii=False) + "\n")


def compare_humans(report, leaders, goal=4500):
    if report["settings"].get("finish") != "exploration":
        return
    report["goal_s"] = goal
    report["speedrun_com"] = leaders
    for row in report["ranking"]:
        row["goal_finishes"] = sum(
            g["win"] and g["scalars"]["elapsed"] <= goal for g in row["games"]
        )
        fastest = min(
            (g for g in row["games"] if g["win"]),
            key=lambda g: g["scalars"]["elapsed"],
            default=None,
        )
        if fastest is None:
            row["fastest"] = None
            continue
        elapsed = fastest["scalars"]["elapsed"]
        result = {"seed": fastest["seed"], "simulated_s": elapsed}
        result["delta_vs_goal_s"] = elapsed - goal
        for key, human in [
            ("leader", leaders["podium"][0]),
            ("best", leaders["best_igt"]),
        ]:
            target = human and human["igt_s"]
            result[f"delta_vs_{key}_igt_s"] = elapsed - target if target else None
            result[f"ratio_vs_{key}_igt"] = elapsed / target if target else None
        row["fastest"] = result


def human_markdown(report):
    board = report["speedrun_com"]

    def clock(value):
        if value is None:
            return "—"
        minutes, centis = divmod(round(value * 100), 6000)
        hours, minutes = divmod(minutes, 60)
        return f"{hours}:{minutes:02d}:{centis // 100:02d}" + (
            f".{centis % 100:02d}" if centis % 100 else ""
        )

    def runner(record):
        label = record["runner"].replace("|", "&#124;").replace("]", "&#93;")
        return f"[{label}]({record['url']})"

    lines = [
        "",
        f"## [Speedrun.com {board['category']}]({board['url']}) · {board['as_of_utc']} UTC",
        "",
        (
            f"The board ranks real time from first input to 100% space exploration. "
            f"We compare recorded in-game time (IGT) with the simulator clock. "
            f"[Category rules]({board['rules']}) prohibit automation, so simulated runs are ineligible."
        ),
        "",
        "| Runner | Real time | Recorded IGT |",
        "|---|---:|---:|",
    ]
    for r in board["podium"]:
        lines.append(
            f"| {runner(r)} | {clock(r['realtime_s'])} | {clock(r['igt_s'])} |"
        )
    best = board["best_igt"]
    lines.extend(
        [
            "",
            f"Fastest recorded IGT among [the {board['verified_runs']} listed runs]({board['api']}) was {clock(best['igt_s'])} by {runner(best)}."
            if best
            else "No listed run has recorded IGT.",
        ]
    )
    lines.extend(
        [
            "",
            "Ratios divide simulated time by recorded IGT. Values below 1 mean less time.",
            "",
            f"| Policy | Simulated best | Seed | vs leader IGT | vs fastest IGT | vs {clock(report['goal_s'])} goal | At goal |",
            "|---|---:|---:|---:|---:|---:|---:|",
        ]
    )

    def gap(run, key):
        delta = run[f"delta_vs_{key}_igt_s"]
        ratio = run[f"ratio_vs_{key}_igt"]
        return f"{delta:+,.2f} s ({ratio:.3f}×)" if delta is not None else "—"

    for policy in report["ranking"]:
        run = policy["fastest"]
        detail = (
            f"{clock(run['simulated_s'])} | {run['seed']} | {gap(run, 'leader')} | {gap(run, 'best')} | {run['delta_vs_goal_s']:+,.2f} s"
            if run
            else "DNF | — | — | — | —"
        )
        lines.append(f"| `{policy['name']}` | {detail} | {policy['goal_finishes']} |")
    return lines


def seed_plan(config, split, games):
    seeds = config["seeds"]
    prefix = "test" if split == "test" else "eval"
    if prefix == "eval" and seeds.get("eval_file"):
        raise ValueError("Universal Paperclips requires contiguous validation seeds")
    start = seeds[f"{prefix}_start"]
    limit = seeds[f"{prefix}_count"]
    count = limit if games is None else games
    if not 1 <= count <= limit:
        raise ValueError(f"--games must be within 1..{limit} for {split}")
    # Numeric --seeds always selects validation in AlphaArena. Keep the
    # explicit test split and reduce its count for smaller test panels.
    flags = ["--seeds", split, "--set", f"seeds.{prefix}_count={count}"]
    return range(start, start + count), flags


def validate(data, seeds, split):
    if data["game"] != "paperclips" or data["seed_split"] != split:
        raise ValueError("wrong game or split")
    if data["errors"] or data["games"] != len(seeds):
        raise ValueError("evaluation errors or incomplete panel")
    by_seed = {}
    for row in data["games_detail"]:
        seed = row["seed"]
        if type(seed) is not int or seed not in seeds or seed in by_seed:
            raise ValueError(f"unexpected or duplicate seed {seed}")
        if row["error"] is not None or row["settings"] != data["settings"]:
            raise ValueError(f"evaluation error or settings mismatch on seed {seed}")
        values = row["scalars"]
        elapsed, deadline = values["elapsed"], values["deadline"]
        if (
            type(row["win"]) is not bool
            or not all(
                type(x) in (float, int) and math.isfinite(x)
                for x in (elapsed, deadline)
            )
            or deadline <= 0
            or not 0 <= elapsed <= deadline
        ):
            raise ValueError(f"invalid outcome on seed {seed}")
        by_seed[seed] = row
    if len(by_seed) != len(seeds):
        raise ValueError("missing seed results")
    return [by_seed[seed] for seed in seeds]


def rank(results, seeds, split):
    """Use seed order, never the order in which parallel games finished."""
    if not results or not seeds:
        raise ValueError("at least one policy and one seed are required")
    baseline = next(
        (k for k, v in results.items() if v["player"] == "reference"),
        next(iter(results)),
    )
    contract = None
    rows: list[dict[str, Any]] = []
    times = {}
    for name, data in results.items():
        games = validate(data, seeds, split)
        deadlines = [g["scalars"]["deadline"] for g in games]
        current = (data["schema_hash"], data["settings"], deadlines)
        if contract is not None and contract != current:
            raise ValueError(f"{name} has a different schema, settings or deadlines")
        contract = current
        times[name] = [
            g["scalars"]["elapsed"] if g["win"] else d for g, d in zip(games, deadlines)
        ]
        successes = sorted(g["scalars"]["elapsed"] for g in games if g["win"])
        n = len(successes)
        rows.append(
            {
                "name": name,
                "player": data["player"],
                "finishes": n,
                "finish_rate": n / len(seeds),
                "mean_capped_s": statistics.fmean(times[name]),
                "median_finish_s": statistics.median(successes) if n else None,
                "p90_finish_s": successes[math.ceil(0.9 * n) - 1] if n else None,
                "wall_s": data["wall_s"],
                "parameters": data.get("parameters"),
                "checkpoint": data.get("checkpoint"),
                "version": data.get("version"),
                "greedy": data.get("greedy"),
                "ema": data.get("ema"),
                "games": [
                    {"seed": g["seed"], "win": g["win"], "scalars": g["scalars"]}
                    for g in games
                ],
            }
        )
    assert contract is not None
    for row in rows:
        pair = paired_interval(times[row["name"]], times[baseline])
        row["delta_s"] = pair["diff"]
        row["delta_ci95_s"] = pair["ci95"]
    return {
        "game": "paperclips",
        "schema_hash": contract[0],
        "settings": contract[1],
        "split": split,
        "first_seed": seeds[0],
        "games": len(seeds),
        "baseline": baseline,
        "ranking": sorted(rows, key=lambda r: (r["mean_capped_s"], -r["finishes"])),
    }


def markdown(report):
    def fmt(x):
        return "—" if x is None else f"{x:,.2f}"

    n, start = report["games"], report["first_seed"]
    settings = report["settings"]
    repeat = (
        f" Key repeat {settings['repeat_hz']} Hz." if "repeat_hz" in settings else ""
    )
    lines = [
        "# Universal Paperclips completion times",
        "",
        (
            f"Finish at {settings.get('finish', 'default')} with {settings.get('combat', 'default')} combat. "
            f"Deadline {settings.get('deadline', report['ranking'][0]['games'][0]['scalars']['deadline']):,} seconds.{repeat}"
        ),
        "",
        (
            f"{report['split'].capitalize()} seeds {start}–{start + n - 1}. "
            "Lower mean simulated time wins. Unfinished games cost the full deadline. "
            "Finish rate breaks ties. Median and nearest-rank p90 cover finishes only."
        ),
        "",
        (
            f"Δ is the paired mean difference from `{report['baseline']}` with a 95% t interval. "
            "Negative means faster. Wall time covers the whole evaluation and does not affect rank."
        ),
        "",
        "| Policy | Mean (s) | Finished | Median (s) | p90 (s) | Δ (s) [95% CI] | Wall (s) |",
        "|---|---:|---:|---:|---:|---:|---:|",
    ]
    for r in report["ranking"]:
        lo, hi = r["delta_ci95_s"]
        interval = f" [{fmt(lo)}, {fmt(hi)}]" if lo is not None else ""
        lines.append(
            f"| `{r['name']}` | {fmt(r['mean_capped_s'])} | {r['finishes']}/{n} ({r['finish_rate']:.1%}) "
            f"| {fmt(r['median_finish_s'])} | {fmt(r['p90_finish_s'])} "
            f"| {fmt(r['delta_s'])}{interval} | {fmt(r['wall_s'])} |"
        )
    if "speedrun_com" in report:
        lines.extend(human_markdown(report))
    return "\n".join(lines) + "\n"


def chart_panel(report):
    # Only the best split and aggregate metrics are needed for the chart.
    panel = {**report, "ranking": []}
    for row in report["ranking"]:
        fastest = min(
            (g["scalars"] for g in row["games"] if g["win"]),
            key=lambda s: s["elapsed"],
            default=None,
        )
        panel["ranking"].append(
            {
                "name": row["name"],
                "finishes": row["finishes"],
                "mean_capped_s": row["mean_capped_s"],
                "best": fastest,
            }
        )
    return panel


def html_report(report, *additional):
    panel = chart_panel(report)
    panel["additional"] = [chart_panel(other) for other in additional]
    template = Path(__file__).with_name("paperclips_report.html").read_text()
    payload = json.dumps(panel, allow_nan=False).replace("<", r"\u003c")
    return template.replace("__PANEL__", payload)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out-html", type=Path, help="Interactive comparison chart")
    parser.add_argument(
        "--html-panel",
        type=Path,
        action="append",
        default=[],
        help="Display another saved JSON report as a separate view in --out-html",
    )
    parser.add_argument("--config", type=Path, default=Path("configs/paperclips.toml"))
    parser.add_argument("--alphaarena", default="./alphaarena")
    parser.add_argument(
        "--player",
        action="append",
        metavar="[NAME=]PLAYER",
        help="Repeat for each policy",
    )
    parser.add_argument("--settings", action="append", default=[], metavar="KEY=VALUE")
    parser.add_argument("--seeds", choices=["test", "held-out"], default="test")
    parser.add_argument(
        "--games", type=int, help="Use a prefix of the selected seed split"
    )
    parser.add_argument("--out-json", type=Path)
    parser.add_argument("--out-md", type=Path)
    parser.add_argument(
        "--refresh-leaders",
        action="store_true",
        help="Refresh the local Speedrun.com snapshot for 100%% exploration (default uses bundled data offline)",
    )
    parser.add_argument(
        "--goal-seconds",
        type=int,
        default=4500,
        help="Target exploration time (default 4500 seconds)",
    )
    args = parser.parse_args()
    if args.goal_seconds <= 0:
        parser.error("goal must be positive")
    try:
        if args.html_panel and not args.out_html:
            raise ValueError("--html-panel requires --out-html")
        panels = [json.loads(path.read_text()) for path in args.html_panel]
        seeds, flags = seed_plan(
            tomllib.loads(args.config.read_text()), args.seeds, args.games
        )
        players = {}
        for spec in args.player or ["random", "reference"]:
            name, sep, player = spec.partition("=")
            if (
                not name
                or name in players
                or any(c in name for c in "|`\r\n")
                or (sep and not player)
            ):
                raise ValueError(f"invalid or duplicate player {spec!r}")
            players[name] = player if sep else name
        for setting in args.settings:
            flags.extend(["--settings", setting])
        results = {}
        with tempfile.TemporaryDirectory() as tmp:
            for i, (name, player) in enumerate(players.items()):
                path = Path(tmp) / f"{i}.json"
                cmd = [
                    args.alphaarena,
                    "eval",
                    args.config,
                    "--player",
                    player,
                    *flags,
                    "--quiet",
                    "--json",
                    path,
                ]
                start = time.monotonic()
                subprocess.run(cmd, check=True, stdout=sys.stderr)
                wall_s = time.monotonic() - start
                results[name] = dict(
                    json.loads(path.read_text()), player=player, wall_s=wall_s
                )
        report = rank(results, seeds, "test" if args.seeds == "test" else "validation")
        if report["settings"].get("finish") == "exploration":
            if args.refresh_leaders:
                refresh_leaders()
            compare_humans(report, json.loads(LEADERS.read_text()), args.goal_seconds)
        text = markdown(report)
        for path, body in [
            (args.out_json, json.dumps(report, indent=2, allow_nan=False) + "\n"),
            (args.out_md, text),
            (args.out_html, html_report(report, *panels) if args.out_html else ""),
        ]:
            if path:
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text(body)
        print(text, end="")
    except (
        ValueError,
        TypeError,
        KeyError,
        OSError,
        subprocess.CalledProcessError,
    ) as exc:
        parser.error(str(exc))


if __name__ == "__main__":
    main()
