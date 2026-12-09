"""Balance check for Hextrade: scores by seat for the reference bot and random play, at 3 and 4 seats.

    uv run python games/hextrade/tools/balance.py --games 4000 [--players 3 4] [--threads 8]

Rows (each over --games games, seeds first_seed..):
- `ref_vs_random`: the reference bot in one seat (rotating with the game number), random legal play in
  the others. `seat_score` is the bot's mean score; fair share is 1 / players.
- `ref_vs_ref`: the bot in every seat. `per_seat` is each seat's mean score (seat 0 moves first in
  every round; the setup runs in snake order), so its spread is the first-player advantage.
- `random_vs_random`: random legal play everywhere; how long games run and how often the round cap ends
  them.
For every row: mean decisions per game and per seat, rounds, how often the round cap (not the points
target) ended the game, trades and contracts per seat, and env-steps per second.
"""
from __future__ import annotations

import argparse
import json
import time

import numpy as np

import aa_hextrade
from alphaarena.schema import Schema, allocate_buffers


def play(sim, schema: Schema, seeds: np.ndarray, players: int, bot_seats: np.ndarray,
         rng: np.random.Generator) -> dict:
    """Plays one game per seed to the end. `bot_seats[g, s]` is True where the reference bot plays seat s
    of game g (random legal play elsewhere). Returns scores [n, P], scalars [n, P, K] and steps."""
    n = len(seeds)
    ids = np.arange(n, dtype=np.int32)
    sim.reset_many(ids, seeds.astype(np.uint64), json.dumps({"players": players}))
    bufs = allocate_buffers(schema, n)
    K, P = len(schema.outcome_scalars), schema.max_players
    scores = np.zeros((n, P), np.float32)
    scalars = np.zeros((n, P, K), np.float32)
    ref = np.zeros(n, np.int32)
    live = ids.copy()
    steps = 0
    while len(live):
        m = len(live)
        sim.encode_into(live, bufs)
        seat = bufs["to_play"][:m]
        actions = (rng.random(m) * bufs["actions.count"][:m]).astype(np.int32)
        use_bot = bot_seats[live, seat]
        if use_bot.any():
            sim.reference_actions(live, ref[:m])
            actions = np.where(use_bot, ref[:m], actions).astype(np.int32)
        d, st = np.zeros(m, np.uint8), np.zeros(m, np.int8)
        sc, sl = np.zeros((m, P), np.float32), np.zeros((m, P, K), np.float32)
        sim.step_many(live, actions, d, st, sc, sl)
        steps += m
        if (st < 0).any():
            bad = int(live[np.flatnonzero(st < 0)[0]])
            raise RuntimeError(f"seed {seeds[bad]}: {sim.last_error(bad)}")
        fin = d.astype(bool)
        scores[live[fin]] = sc[fin]
        scalars[live[fin]] = sl[fin]
        live = live[~fin]
    return {"scores": scores, "scalars": scalars, "steps": steps}


def summarize(schema: Schema, r: dict, players: int, target: float) -> dict:
    k = {name: i for i, name in enumerate(schema.outcome_scalars)}
    sl = r["scalars"][:, :players]
    games = len(sl)
    return {
        "games": games,
        "per_seat": np.round(r["scores"][:, :players].mean(0), 4).tolist(),
        "decisions": round(float(sl[:, :, k["decisions"]].sum(1).mean()), 1),
        "decisions_per_seat": round(float(sl[:, :, k["decisions"]].mean()), 1),
        "rounds": round(float(sl[:, 0, k["rounds"]].mean()), 2),
        "capped": round(float((sl[:, :, k["points"]].max(1) < target).mean()), 4),
        "points": round(float(sl[:, :, k["points"]].mean()), 2),
        "trades_per_seat": round(float(sl[:, :, k["trades"]].mean()) / 2, 2),   # each trade counts for both seats
        "contracts_per_seat": round(float(sl[:, :, k["contracts"]].mean()), 2),
        "market_buys_per_seat": round(float(sl[:, :, k["market_buys"]].mean()), 2),
        "produced_per_seat": round(float(sl[:, :, k["produced"]].mean()), 1),
        "posts_per_seat": round(float(sl[:, :, k["posts"]].mean()), 2),
        "workshops_per_seat": round(float(sl[:, :, k["workshops"]].mean()), 2),
    }


def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--games", type=int, default=4000, help="games per row")
    ap.add_argument("--first-seed", type=int, default=0)
    ap.add_argument("--players", type=int, nargs="+", default=[3, 4])
    ap.add_argument("--rows", nargs="+", default=["ref_vs_random", "ref_vs_ref", "random_vs_random"],
                    choices=["ref_vs_random", "ref_vs_ref", "random_vs_random"])
    ap.add_argument("--threads", type=int, default=1)
    ap.add_argument("--json", action="store_true", help="print the table as JSON")
    a = ap.parse_args()

    schema = Schema.from_json(aa_hextrade.schema())
    sim = aa_hextrade.Simulator(a.games, json.dumps({"threads": a.threads}))
    seeds = np.arange(a.first_seed, a.first_seed + a.games, dtype=np.uint64)
    g_idx = np.arange(a.games)
    target_col = [f.name for f in schema.entity("game").fields].index("target")
    out = []
    for players in a.players:
        sim.reset_many(np.zeros(1, np.int32), seeds[:1], json.dumps({"players": players}))
        b = allocate_buffers(schema, 1)
        sim.encode_into(np.zeros(1, np.int32), b)
        target = float(b["game.fields"][0, 0, target_col])
        for row in a.rows:
            bots = np.zeros((a.games, schema.max_players), bool)
            if row == "ref_vs_ref":
                bots[:, :players] = True
            elif row == "ref_vs_random":
                bots[g_idx, g_idx % players] = True
            t0 = time.perf_counter()
            r = play(sim, schema, seeds, players, bots, np.random.default_rng(players))
            dt = time.perf_counter() - t0
            s = {"row": row, "players": players, "fair_share": round(1 / players, 4), **summarize(schema, r, players, target),
                 "steps_per_s": round(r["steps"] / dt)}
            if row == "ref_vs_random":
                bot = r["scores"][g_idx, g_idx % players]
                s["seat_score"] = round(float(bot.mean()), 4)
                s["seat_score_se"] = round(float(bot.std() / np.sqrt(a.games)), 4)
                s["seat_score_by_seat"] = [round(float(bot[g_idx % players == k].mean()), 4) for k in range(players)]
            out.append(s)
    if a.json:
        print(json.dumps(out, indent=1))
        return
    print(f"{'row':17} {'P':>1} {'score':>14} {'per seat':>30} {'dec':>6} {'dec/seat':>8} {'rounds':>6} "
          f"{'capped':>6} {'pts':>5} {'posts':>5} {'shops':>5} {'contr':>5} {'trades':>6} {'market':>6} {'prod':>5} {'steps/s':>8}")
    for s in out:
        score = f"{s['seat_score']:.3f}+-{s['seat_score_se']:.3f}" if "seat_score" in s else "-"
        per = " ".join(f"{x:.3f}" for x in (s["seat_score_by_seat"] if "seat_score" in s else s["per_seat"]))
        print(f"{s['row']:17} {s['players']:>1} {score:>14} {per:>30} {s['decisions']:6.0f} {s['decisions_per_seat']:8.1f} "
              f"{s['rounds']:6.1f} {100 * s['capped']:5.1f}% {s['points']:5.1f} {s['posts_per_seat']:5.2f} "
              f"{s['workshops_per_seat']:5.2f} {s['contracts_per_seat']:5.2f} {s['trades_per_seat']:6.2f} "
              f"{s['market_buys_per_seat']:6.2f} {s['produced_per_seat']:5.1f} {s['steps_per_s']:8d}")
    print("score: the bot seat's mean score (fair share 1/P); per seat: ref_vs_random by the bot's seat, "
          "otherwise each seat's mean score")


if __name__ == "__main__":
    main()
