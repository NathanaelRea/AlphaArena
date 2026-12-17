"""Evaluate a checkpoint and compare its moves with sampled-deal search.

    cargo build --release -p aa-solitaire --bin solitaire-search
    uv run python games/solitaire/tools/search.py CHECKPOINT --device cuda --draw 1 --play-search

Whole games use the checkpoint. At sampled decisions, each candidate gets the same
compatible hidden deals. Independent holdout worlds compare the selected move and
the checkpoint move. The replay also compares these two moves on the actual deal,
with reference-bot continuation after either move. These are local counterfactuals.
With --play-search, the search policy also plays complete games on the checkpoint's deals.
"""
from __future__ import annotations

import argparse
import json
import subprocess
from pathlib import Path

from alphaarena.cli import parse_overrides
from alphaarena.config import load
from alphaarena.eval.play import Player, heldout_seeds, load_player, play, summarize, wilson


class TracePlayer(Player):
    def __init__(self, player):
        self.player = player
        self.seeds = {}
        self.actions = {}

    def bind(self, sim, cfg):
        if sim.schema.game != "klondike":
            raise ValueError("search diagnostics require Klondike solitaire")
        self.player.bind(sim, cfg)

    def start(self, env_ids, seeds):
        self.player.start(env_ids, seeds)
        for env, seed in zip(env_ids.tolist(), seeds.tolist(), strict=True):
            self.seeds[env] = seed
            self.actions[seed] = []

    def act(self, env_ids, bufs, rows):
        actions = self.player.act(env_ids, bufs, rows)
        for env, action in zip(env_ids.tolist(), actions.tolist(), strict=True):
            self.actions[self.seeds[env]].append(action)
        return actions


def summarize_roots(reports):
    roots = [root for report in reports for root in report["roots"]]
    changed = [root for root in roots if root["model_action"] != root["search_action"]]
    return {
        "positions": len(roots),
        "different_actions": len(changed),
        "holdout_pairs": sum(len(report["roots"]) * report["holdout_worlds"] for report in reports),
        "holdout_wins": {which: sum(root[f"holdout_{which}_wins"] for root in roots)
                         for which in ("model", "search")},
        "holdout_wins_only": {which: sum(root[f"holdout_only_{which}"] for root in roots)
                              for which in ("model", "search")},
        "actual_deal_wins": {which: sum(root[f"actual_{which}_win"] for root in roots)
                             for which in ("model", "search")},
        "actual_deal_wins_only": {
            which: sum(root[f"actual_{which}_win"] and not root[f"actual_{other}_win"] for root in changed)
            for which, other in (("model", "search"), ("search", "model"))
        },
    }


def summarize_search_games(reports):
    wins = sum(report["search_game"]["win"] for report in reports)
    search_only = sum(report["search_game"]["win"] and not report["model_win"] for report in reports)
    checkpoint_only = sum(report["model_win"] and not report["search_game"]["win"] for report in reports)
    games = len(reports)
    return {
        "games": games, "wins": wins, "win_rate": wins / games, "ci95": wilson(wins, games),
        "search_only_wins": search_only, "checkpoint_only_wins": checkpoint_only,
        "win_rate_difference": (search_only - checkpoint_only) / games,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("checkpoint")
    parser.add_argument("--config", default="configs/solitaire.toml")
    parser.add_argument("--set", action="append", metavar="KEY=VALUE", help="override checkpoint inputs or eval settings")
    parser.add_argument("--binary", default="target/release/solitaire-search")
    parser.add_argument("--device")
    parser.add_argument("--draw", type=int, choices=[1, 2, 3], default=1)
    parser.add_argument("--seed-start", type=int, help="first validation deal")
    parser.add_argument("--games", type=int, default=32)
    parser.add_argument("--envs", type=int)
    parser.add_argument("--stride", type=int, default=10, help="analyze every Nth decision with multiple actions")
    parser.add_argument("--worlds", type=int, default=16)
    parser.add_argument("--holdout-worlds", type=int, default=32)
    parser.add_argument("--search-seed", type=int, default=8472359)
    parser.add_argument("--play-search", action="store_true", help="also play complete games with search")
    parser.add_argument("--skip-counterfactuals", action="store_true", help="skip local rollouts and still audit dead positions")
    parser.add_argument("--details", type=Path, help="write per-game and per-position results in JSON Lines format")
    args = parser.parse_args()
    if min(args.games, args.stride, args.worlds, args.holdout_worlds, 1 if args.envs is None else args.envs) < 1:
        parser.error("counts and stride must be positive")
    if not Path(args.binary).is_file():
        parser.error("build solitaire-search or point --binary at an existing build")

    cfg = load(args.config, parse_overrides(args.set))
    if cfg.hints.lookahead.enabled:
        parser.error("exact snapshots would expose hidden cards to the checkpoint")
    if args.seed_start is not None and cfg.seeds.eval_file:
        parser.error("--seed-start conflicts with seeds.eval_file")
    if not 0 <= args.search_seed <= 2**64 - args.games or max(args.worlds, args.holdout_worlds) > 10000:
        parser.error("search seeds must fit u64 and world counts must be at most 10000")
    if args.seed_start is not None:
        cfg = cfg.with_overrides({"seeds.eval_start": args.seed_start})
    seeds = heldout_seeds(cfg, args.games)
    if not seeds or len(set(seeds)) != len(seeds):
        parser.error("expected distinct validation seeds")
    player = TracePlayer(load_player(cfg, args.checkpoint, device=args.device, greedy=True))
    settings = {**cfg.settings.get("eval", {}), "draw": args.draw, "dead_position_detection": 0}
    game_results = play(cfg, player, seeds, settings, envs=args.envs)
    if failures := [result.error for result in game_results if result.error]:
        raise RuntimeError(f"checkpoint evaluation failed: {failures[0]}")
    requests = [
        {"seed": seed, "draw": args.draw, "actions": player.actions[seed], "stride": args.stride,
         "worlds": args.worlds, "holdout_worlds": args.holdout_worlds, "search_seed": args.search_seed + i,
         "play_search": args.play_search, "skip_counterfactuals": args.skip_counterfactuals,
         "online_search_seed": args.search_seed}
        for i, seed in enumerate(seeds)
    ]
    completed = subprocess.run(
        [str(Path(args.binary).resolve())], input="".join(json.dumps(row) + "\n" for row in requests),
        text=True, stdout=subprocess.PIPE, check=True,
    )
    reports = [json.loads(line) for line in completed.stdout.splitlines()]
    for result, report in zip(game_results, reports, strict=True):
        if "error" in report:
            raise RuntimeError(f"replay seed {result.seed}: {report['error']}")
        if result.seed != report["seed"] or result.steps != report["steps"] or result.win != report["model_win"]:
            raise RuntimeError(f"replay outcome mismatch on seed {result.seed}")
    if args.details:
        args.details.write_text("".join(json.dumps(report) + "\n" for report in reports))
    idle = [r for r in reports if r["end_reason"] == 2]
    summary = {
        "first_seed": seeds[0], "last_seed": seeds[-1], "search_seed": args.search_seed,
        "proof": {"dead": sum(r["dead_proven"] for r in reports), "idle": len(idle),
                  "dead_of_idle": sum(r["dead_proven"] for r in idle),
                  "steps": sum(r["steps"] for r in reports),
                  "steps_saved": sum(r["steps_saved"] for r in reports)},
        "checkpoint": player.player.describe(), "draw": args.draw,
        "worlds": args.worlds, "holdout_worlds": args.holdout_worlds, "stride": args.stride,
        "checkpoint_results": summarize(game_results),
    }
    if not args.skip_counterfactuals:
        summary["counterfactuals"] = summarize_roots(reports)
    if args.play_search:
        summary["search_results"] = summarize_search_games(reports)
    print(json.dumps(summary, indent=2))


if __name__ == "__main__":
    main()
