"""Balance check for Klondike: win rates of random legal play and of the reference bot, draw 1 and draw 3.

    uv run python games/solitaire/tools/balance.py --seeds 4000 --draw 1 3

Targets (games/solitaire/README.md): random legal play wins near 0%; the reference bot clearly more.
Besides the win rate it reports the decisions per game (all games and wins only), cards on the foundations,
face-down cards turned up, passes through the stock, and how games end.
"""
from __future__ import annotations

import argparse
import json
import time

import numpy as np

import aa_solitaire
from alphaarena.schema import Schema, allocate_buffers

END_REASONS = ("won", "stuck", "idle_limit", "decision_limit")


def play(sim, schema: Schema, seeds: np.ndarray, draw: int, policy: str, rng: np.random.Generator) -> dict:
    """Plays one game per seed to the end. Returns per-game results and outcome scalars."""
    n = len(seeds)
    ids = np.arange(n, dtype=np.int32)
    sim.reset_many(ids, seeds.astype(np.uint64), json.dumps({"draw": draw}))
    bufs = allocate_buffers(schema, n)
    K, P = len(schema.outcome_scalars), schema.max_players
    result = np.zeros(n, np.int8)  # 1 win, 0 loss, -1 error
    scalars = np.zeros((n, K), np.float32)
    live = ids.copy()
    while len(live):
        m = len(live)
        if policy == "random":
            sim.encode_into(live, bufs)
            actions = (rng.random(m) * bufs["actions.count"][:m]).astype(np.int32)
        else:
            actions = np.empty(m, np.int32)
            sim.reference_actions(live, actions)
        d, st = np.zeros(m, np.uint8), np.zeros(m, np.int8)
        sc, sl = np.zeros((m, P), np.float32), np.zeros((m, P, K), np.float32)
        sim.step_many(live, actions, d, st, sc, sl)
        fin = d.astype(bool)
        result[live[fin]] = np.where(st[fin] < 0, -1, sc[fin, 0].astype(np.int8))  # single-player: seat 0
        scalars[live[fin]] = sl[fin, 0]
        live = live[~fin]
    if (result < 0).any():
        bad = int(np.flatnonzero(result < 0)[0])
        raise RuntimeError(f"seed {seeds[bad]}: {sim.last_error(bad)}")
    return {"result": result, **{name: scalars[:, k] for k, name in enumerate(schema.outcome_scalars)}}


def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--seeds", type=int, default=4000, help="games per (policy, draw)")
    ap.add_argument("--first-seed", type=int, default=0)
    ap.add_argument("--draw", type=int, nargs="+", default=[1, 3])
    ap.add_argument("--policy", nargs="+", default=["random", "reference"], choices=["random", "reference"])
    ap.add_argument("--threads", type=int, default=1)
    ap.add_argument("--json", action="store_true", help="print the table as JSON")
    a = ap.parse_args()

    schema = Schema.from_json(aa_solitaire.schema())
    sim = aa_solitaire.Simulator(a.seeds, json.dumps({"threads": a.threads}))
    seeds = np.arange(a.first_seed, a.first_seed + a.seeds, dtype=np.uint64)
    rows = []
    for policy in a.policy:
        for draw in a.draw:
            t0 = time.perf_counter()
            r = play(sim, schema, seeds, draw, policy, np.random.default_rng(draw))
            dt = time.perf_counter() - t0
            win = r["result"] == 1
            ends = np.bincount(r["end_reason"].astype(int), minlength=len(END_REASONS))
            rows.append({
                "policy": policy, "draw": draw, "games": a.seeds,
                "win_rate": float(win.mean()),
                "win_rate_se": float(np.sqrt(win.mean() * (1 - win.mean()) / a.seeds)),
                "decisions": float(r["moves"].mean()),
                "decisions_on_win": float(r["moves"][win].mean()) if win.any() else 0.0,
                "longest_win": int(r["moves"][win].max()) if win.any() else 0,
                "foundation_cards": float(r["foundation_cards"].mean()),
                "revealed": float(r["revealed"].mean()),
                "passes": float(r["passes"].mean()),
                "ends": dict(zip(END_REASONS, ends.tolist())),
                "steps_per_s": float(r["moves"].sum() / dt),
            })
    if a.json:
        print(json.dumps(rows, indent=1))
        return
    print(f"{'policy':10} {'draw':>4} {'win%':>12} {'decisions':>9} {'on win':>6} {'longest':>7} {'found.':>6} "
          f"{'turned':>6} {'passes':>6}  ends: won/stuck/idle limit/decision limit")
    for r in rows:
        print(f"{r['policy']:10} {r['draw']:>4} {100 * r['win_rate']:5.1f}% ±{100 * r['win_rate_se']:4.1f} "
              f"{r['decisions']:9.1f} {r['decisions_on_win']:6.1f} {r['longest_win']:7d} {r['foundation_cards']:6.1f} "
              f"{r['revealed']:6.1f} {r['passes']:6.2f}  {'/'.join(str(v) for v in r['ends'].values())}")


if __name__ == "__main__":
    main()
