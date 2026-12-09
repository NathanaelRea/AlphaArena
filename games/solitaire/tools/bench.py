"""Throughput of Klondike in-process: step_many + encode_into on a batch of envs.

    uv run python games/solitaire/tools/bench.py --envs 256 --seconds 3 [--threads 1] [--draw 3]

Actions are random legal ones (picked with NumPy from `actions.count`); finished games are reset.
"""
from __future__ import annotations

import argparse
import json
import time

import numpy as np

import aa_solitaire
from alphaarena.schema import Schema, allocate_buffers


def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--envs", type=int, default=256)
    ap.add_argument("--seconds", type=float, default=3.0)
    ap.add_argument("--threads", type=int, default=1)
    ap.add_argument("--policy", choices=["random", "reference"], default="random")
    ap.add_argument("--draw", type=int, default=1)
    a = ap.parse_args()

    schema = Schema.from_json(aa_solitaire.schema())
    n, K, P = a.envs, len(schema.outcome_scalars), schema.max_players
    sim = aa_solitaire.Simulator(n, json.dumps({"threads": a.threads}))
    ids = np.arange(n, dtype=np.int32)
    settings = json.dumps({"draw": a.draw})
    sim.reset_many(ids, np.arange(n, dtype=np.uint64), settings)
    bufs = allocate_buffers(schema, n)
    rng = np.random.default_rng(0)
    done, status = np.zeros(n, np.uint8), np.zeros(n, np.int8)
    scores, scalars = np.zeros((n, P), np.float32), np.zeros((n, P, K), np.float32)
    ref = np.zeros(n, np.int32)
    next_seed, steps, games = n, 0, 0
    t_sim = 0.0
    t0 = time.perf_counter()
    while time.perf_counter() - t0 < a.seconds:
        t = time.perf_counter()
        sim.encode_into(ids, bufs)
        t_sim += time.perf_counter() - t
        if a.policy == "random":
            actions = (rng.random(n) * bufs["actions.count"]).astype(np.int32)
        else:
            sim.reference_actions(ids, ref)
            actions = ref
        t = time.perf_counter()
        sim.step_many(ids, actions, done, status, scores, scalars)
        t_sim += time.perf_counter() - t
        steps += n
        fin = np.flatnonzero(done)
        if len(fin):
            games += len(fin)
            sim.reset_many(ids[fin], np.arange(next_seed, next_seed + len(fin), dtype=np.uint64), settings)
            next_seed += len(fin)
    wall = time.perf_counter() - t0
    print(f"{a.envs} envs, {a.threads} thread(s), draw {a.draw}, {a.policy} actions: {steps / wall:,.0f} env-steps/s end to end, "
          f"{steps / t_sim:,.0f} env-steps/s in step_many + encode_into ({1e6 * t_sim / steps:.2f} us/step), "
          f"{games} games finished")


if __name__ == "__main__":
    main()
