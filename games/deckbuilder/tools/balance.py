"""Balance check for the example game: win rates of random legal play and of the reference bot.

    uv run python games/deckbuilder/tools/balance.py --seeds 4000 --ascension 0 2 5

Targets (docs: games/deckbuilder/README.md): random play wins under ~5% at ascension 0; the reference
bot wins roughly 20-50% at ascension 0 and less at higher ascension.
"""
from __future__ import annotations

import argparse
import json
import time

import numpy as np

import aa_deckbuilder
from alphaarena.schema import Schema, allocate_buffers


def play(sim, schema: Schema, seeds: np.ndarray, ascension: int, policy: str, rng: np.random.Generator) -> dict:
    """Plays one game per seed to the end. Returns per-game results and outcome scalars."""
    n = len(seeds)
    ids = np.arange(n, dtype=np.int32)
    sim.reset_many(ids, seeds.astype(np.uint64), json.dumps({"ascension": ascension}))
    bufs = allocate_buffers(schema, n)
    K, P = len(schema.outcome_scalars), schema.max_players
    result = np.zeros(n, np.int8)  # 1 win, 0 loss, -1 error
    scalars = np.zeros((n, K), np.float32)
    live = ids.copy()
    while len(live):
        m = len(live)
        if policy == "random":
            sim.encode_into(live, bufs)
            counts = bufs["actions.count"][:m]
            actions = (rng.random(m) * counts).astype(np.int32)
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
    ap.add_argument("--seeds", type=int, default=4000, help="games per (policy, ascension)")
    ap.add_argument("--first-seed", type=int, default=0)
    ap.add_argument("--ascension", type=int, nargs="+", default=[0, 2, 5])
    ap.add_argument("--policy", nargs="+", default=["random", "reference"], choices=["random", "reference"])
    ap.add_argument("--threads", type=int, default=1)
    ap.add_argument("--json", action="store_true", help="print the table as JSON")
    a = ap.parse_args()

    schema = Schema.from_json(aa_deckbuilder.schema())
    sim = aa_deckbuilder.Simulator(a.seeds, json.dumps({"threads": a.threads}))
    seeds = np.arange(a.first_seed, a.first_seed + a.seeds, dtype=np.uint64)
    rows = []
    for policy in a.policy:
        for asc in a.ascension:
            t0 = time.perf_counter()
            r = play(sim, schema, seeds, asc, policy, np.random.default_rng(asc))
            dt = time.perf_counter() - t0
            win = r["result"] == 1
            floors = np.bincount(r["floor"].astype(int), minlength=10)
            rows.append({
                "policy": policy, "ascension": asc, "games": a.seeds,
                "win_rate": float(win.mean()),
                "win_rate_se": float(np.sqrt(win.mean() * (1 - win.mean()) / a.seeds)),
                "decisions": float(r["decisions"].mean()),
                "fights_won": float(r["fights_won"].mean()),
                "elites_won": float(r["elites_won"].mean()),
                "hp_left_on_win": float(r["hp_left"][win].mean()) if win.any() else 0.0,
                "games_ending_on_floor": floors.tolist(),
                "steps_per_s": float(r["decisions"].sum() / dt),
            })
    if a.json:
        print(json.dumps(rows, indent=1))
        return
    print(f"{'policy':10} {'asc':>3} {'win%':>7} {'decisions':>9} {'fights':>6} {'elites':>6} {'hp@win':>6}  "
          f"games ending on floor 0..9 (9 = won)")
    for r in rows:
        print(f"{r['policy']:10} {r['ascension']:>3} {100 * r['win_rate']:6.1f}% {r['decisions']:9.1f} "
              f"{r['fights_won']:6.2f} {r['elites_won']:6.2f} {r['hp_left_on_win']:6.1f}  {r['games_ending_on_floor']}")


if __name__ == "__main__":
    main()
