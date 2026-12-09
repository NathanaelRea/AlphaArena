"""`alphaarena bench CONFIG [--envs N] [--seconds S]`: simulator throughput with random legal actions, and
AlphaArena's own overhead per step next to the time spent inside the simulator (PRD section 6, throughput).

The loop is what an actor does without a model: choose a random legal action for every env (vectorized),
`step_observe` all envs, reset the finished ones with new seeds and copy their first frames into place.
Time is split into: `simulator` (inside the backend calls, including IPC for out-of-process simulators),
`framework` (VecSim's own work around those calls: input checks, results, error lookup, stats) and
`driver` (this loop: action choice, row copies after resets).

`--hints` also computes the config's lookahead hints (`[hints.lookahead]`, switched on for the run) for every
frame before each step, as an actor would, and reports their cost per decision (`hints`: milliseconds,
lookaheads and simulator steps in scratch envs) next to the plain step.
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


def run_bench(sim: VecSim, seconds: float = 5.0, seed: int = 0, settings_spec: dict | None = None,
              provider=None) -> dict:
    """Throughput of random play on `sim`; with a hint `provider` (hints/), also its cost per decision."""
    from ..hints import compute_hints, cost_summary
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

    t_hints = [0.0, 0.0, 0.0]          # seconds in hint calls, and the game-env API / simulator time inside them

    def loop(deadline: float | None, iters: int | None) -> int:
        nonlocal bufs
        it = 0
        while (deadline is None or time.perf_counter() < deadline) and (iters is None or it < iters):
            if provider is not None:
                th, a0, s0 = time.perf_counter(), sim.stats["api_seconds"], sim.stats["sim_seconds"]
                compute_hints(provider, sim, ids, bufs)
                t_hints[0] += time.perf_counter() - th
                t_hints[1] += sim.stats["api_seconds"] - a0          # snapshots of the game envs
                t_hints[2] += sim.stats["sim_seconds"] - s0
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
    h0 = provider.stats() if provider is not None else None
    t_hints[:] = [0.0, 0.0, 0.0]
    t0 = time.perf_counter()
    iters = loop(t0 + seconds, None)
    wall = time.perf_counter() - t0
    d = {k: sim.stats[k] - st0[k] for k in st0}
    d["api_seconds"] -= t_hints[1]
    d["sim_seconds"] -= t_hints[2]
    steps = max(int(d["steps"]), 1)
    us = lambda x: round(1e6 * x / steps, 3)  # noqa: E731
    framework = d["api_seconds"] - d["sim_seconds"]
    hints = None
    if provider is not None:
        hints = cost_summary(provider.stats(), h0)
        hints["fields"] = [f.name for f in provider.fields]
        hints["scratch_envs"] = len(sim.scratch_ids)
        hints["share_of_wall"] = round(t_hints[0] / wall, 4) if wall else 0.0
    out = {
        "game": schema.game, "schema_hash": schema.hash, "backend": sim.kind, "envs": N,
        "seconds": round(wall, 3), "iterations": iters, "env_steps": int(d["steps"]),
        "steps_per_second": round(d["steps"] / wall, 1), "games_finished": int(d["games"]),
        "games_per_second": round(d["games"] / wall, 2), "errors": int(d["errors"]),
        "mean_game_steps": round(d["steps"] / max(d["games"], 1), 2),
        "us_per_env_step": {"total": us(wall), "simulator": us(d["sim_seconds"]), "framework": us(framework),
                            "driver": us(wall - t_hints[0] - d["api_seconds"]),
                            **({"hints": us(t_hints[0])} if provider is not None else {})},
        "us_per_step_call": {"total": round(1e6 * wall / max(iters, 1), 2),
                             "framework": round(1e6 * framework / max(d["step_calls"] + d["reset_calls"]
                                                                       + d["observe_calls"], 1), 2)},
        "framework_share": round(framework / wall, 4) if wall else 0.0,
        "calls": {"step": int(d["step_calls"]), "reset": int(d["reset_calls"]), "observe": int(d["observe_calls"])},
    }
    if hints is not None:
        out["hints"] = hints
    return out


def main(argv: list[str]) -> int:
    from ..cli import add_config_args, load_config_args
    ap = argparse.ArgumentParser(prog="alphaarena bench", description=__doc__.split("\n\n")[0])
    add_config_args(ap)
    ap.add_argument("--envs", type=int, default=64, help="envs stepped together (default 64)")
    ap.add_argument("--seconds", type=float, default=5.0, help="how long to measure (default 5)")
    ap.add_argument("--seed", type=int, default=0, help="first game seed (default 0)")
    ap.add_argument("--json", metavar="OUT", help="write the JSON result here too")
    ap.add_argument("--hints", action="store_true",
                    help="also compute the config's [hints.lookahead] hints (switched on) every step and report their cost")
    args = ap.parse_args(argv)
    cfg = load_config_args(args)
    provider = None
    if args.hints:
        from ..hints import LookaheadError, make_hint_provider, scratch_envs
        cfg = cfg.with_overrides({"hints.lookahead.enabled": True,
                                  "hints.disable_groups": [g for g in cfg.hints.disable_groups if g != "lookahead"]})
    try:
        sim = make_sim(cfg, args.envs, scratch=scratch_envs(cfg, args.envs) if args.hints else 0)
    except (SimulatorError, SchemaError, json.JSONDecodeError) as e:
        print(f"alphaarena bench: cannot load the simulator: {type(e).__name__}: {e}", file=sys.stderr)
        return 1
    try:
        if args.hints:
            try:
                provider = make_hint_provider(cfg, sim.schema)
            except LookaheadError as e:
                print(f"alphaarena bench: {e}", file=sys.stderr)
                return 1
        out = run_bench(sim, args.seconds, args.seed, cfg.settings.get("train"), provider)
    finally:
        sim.close()
    text = json.dumps(out, indent=1)
    print(text)
    if args.json:
        with open(args.json, "w") as f:
            f.write(text + "\n")
    return 0
