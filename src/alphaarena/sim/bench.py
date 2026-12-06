"""`alphaarena bench CONFIG [--envs N] [--seconds S]`: simulator throughput with random legal actions, and
AlphaArena's own overhead per step next to the time spent inside the simulator (PRD section 6, throughput).

The loop is what an actor does without a model: choose a random legal action for every env (vectorized),
`step_observe` all envs, reset the finished ones with new seeds and copy their first frames into place.
Time is split into: `simulator` (inside the backend calls, including IPC for out-of-process simulators),
`framework` (VecSim's own work around those calls: input checks, results, error lookup, stats) and
`driver` (this loop: action choice, row copies after resets).
"""
from __future__ import annotations

import argparse
import json
import sys
import time

import numpy as np

from ..schema import SchemaError, allocate_buffers
from . import make_sim
from .backend import SimulatorError
from .vec import VecSim, random_actions, sample_settings, validate_settings


def run_bench(sim: VecSim, seconds: float = 5.0, seed: int = 0, settings_spec: dict | None = None) -> dict:
    rng = np.random.default_rng(seed)
    N, ids, schema = sim.n_envs, sim.all_ids, sim.schema
    scratch = allocate_buffers(schema, N)
    next_seed = [int(seed)]

    def reset(envs: np.ndarray) -> None:
        k = envs.size
        s = np.arange(next_seed[0], next_seed[0] + k, dtype=np.uint64)
        next_seed[0] += k
        st = [validate_settings(schema, sample_settings(settings_spec, rng)) for _ in range(k)] if settings_spec else None
        sim.reset(envs, s, st)

    reset(ids)
    bufs = sim.observe(ids)

    def loop(deadline: float | None, iters: int | None) -> int:
        nonlocal bufs
        it = 0
        while (deadline is None or time.perf_counter() < deadline) and (iters is None or it < iters):
            res, bufs = sim.step_observe(ids, random_actions(bufs, N, rng))
            if res.done.any():
                d = ids[res.done]
                reset(d)
                sim.observe(d, scratch)
                k = d.size
                for key, a in bufs.items():
                    a[d] = scratch[key][:k]
            it += 1
        return it

    loop(None, 3)                                            # warm-up
    st0 = dict(sim.stats)
    t0 = time.perf_counter()
    iters = loop(t0 + seconds, None)
    wall = time.perf_counter() - t0
    d = {k: sim.stats[k] - st0[k] for k in st0}
    steps = max(int(d["steps"]), 1)
    us = lambda x: round(1e6 * x / steps, 3)  # noqa: E731
    framework = d["api_seconds"] - d["sim_seconds"]
    return {
        "game": schema.game, "schema_hash": schema.hash, "backend": sim.kind, "envs": N,
        "seconds": round(wall, 3), "iterations": iters, "env_steps": int(d["steps"]),
        "steps_per_second": round(d["steps"] / wall, 1), "games_finished": int(d["games"]),
        "games_per_second": round(d["games"] / wall, 2), "errors": int(d["errors"]),
        "mean_game_steps": round(d["steps"] / max(d["games"], 1), 2),
        "us_per_env_step": {"total": us(wall), "simulator": us(d["sim_seconds"]), "framework": us(framework),
                            "driver": us(wall - d["api_seconds"])},
        "us_per_step_call": {"total": round(1e6 * wall / max(iters, 1), 2),
                             "framework": round(1e6 * framework / max(d["step_calls"] + d["reset_calls"]
                                                                       + d["observe_calls"], 1), 2)},
        "framework_share": round(framework / wall, 4) if wall else 0.0,
        "calls": {"step": int(d["step_calls"]), "reset": int(d["reset_calls"]), "observe": int(d["observe_calls"])},
    }


def main(argv: list[str]) -> int:
    from ..cli import add_config_args, load_config_args
    ap = argparse.ArgumentParser(prog="alphaarena bench", description=__doc__.split("\n\n")[0])
    add_config_args(ap)
    ap.add_argument("--envs", type=int, default=64, help="envs stepped together (default 64)")
    ap.add_argument("--seconds", type=float, default=5.0, help="how long to measure (default 5)")
    ap.add_argument("--seed", type=int, default=0, help="first game seed (default 0)")
    ap.add_argument("--json", metavar="OUT", help="write the JSON result here too")
    args = ap.parse_args(argv)
    cfg = load_config_args(args)
    try:
        sim = make_sim(cfg, args.envs)
    except (SimulatorError, SchemaError, json.JSONDecodeError) as e:
        print(f"alphaarena bench: cannot load the simulator: {type(e).__name__}: {e}", file=sys.stderr)
        return 1
    try:
        out = run_bench(sim, args.seconds, args.seed, cfg.settings.get("train"))
    finally:
        sim.close()
    text = json.dumps(out, indent=1)
    print(text)
    if args.json:
        with open(args.json, "w") as f:
            f.write(text + "\n")
    return 0
