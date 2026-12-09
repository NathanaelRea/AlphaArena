"""Hints computed by AlphaArena itself (PRD H2): the hook that actors, the learner and evaluation share.

A hint provider adds extra action fields to every frame. Three places must agree on them, so all three get
the provider from `make_hint_provider(cfg, schema)`:

- the input spec: `InputSpec.build(schema, cfg, extra_action_fields=hint_fields(provider))` (learner, actors,
  evaluation, checkpoints: the fields become named inputs `actions.la_*`);
- actors and evaluation: before each inference, `extra = compute_hints(provider, sim, env_ids, bufs, rows)`
  and `pack_rows(spec, bufs, rows, extra)`, so the hints travel with the packed frames to the learner (in
  multiplayer games a network runs on the rows of the seats it plays, so `rows` is any subset of the buffer);
- the learner never calls `compute` (it trains on the packed frames), it only needs `fields`.

The one provider so far is generic lookahead (`[hints.lookahead]`, H2, `lookahead.LookaheadHints`). It
restores snapshots into spare envs of the same simulator, so whoever creates the simulator for a provider
asks for them: `make_sim(cfg, n_envs, scratch=scratch_envs(cfg, n_envs))`. Its cost counters (`stats()`)
turn into per-decision figures with `cost_summary`.
"""
from __future__ import annotations

from typing import TYPE_CHECKING, Protocol, runtime_checkable

import numpy as np

from ..schema import Field, Schema
from .lookahead import GROUP, STAT_KEYS, LookaheadError, LookaheadHints, default_scratch_envs

if TYPE_CHECKING:
    from ..config import Config
    from ..sim import VecSim

__all__ = ["HintProvider", "LookaheadError", "LookaheadHints", "compute_hints", "cost_summary", "hint_fields",
           "make_hint_provider", "scratch_envs"]


@runtime_checkable
class HintProvider(Protocol):
    """Computes extra action fields for frames of a running simulator.

    `fields`: the extra action fields, in column order. Names start with `la_` and each field has
    `hint_group = "lookahead"` (so `[hints] disable_groups = ["lookahead"]` switches them all off), kind
    float, bool or cat (checked by `InputSpec.build`).

    `compute(sim, env_ids, bufs, rows)`: hints for the current decision point of each env in `env_ids`, whose
    frame is row `rows[i]` of `bufs`. Returns float32 `[len(env_ids), max_actions, L]` with L = len(fields);
    entry `[i, a, j]` is field j of env_ids[i]'s legal action a (entries past the action count are ignored).
    It may use `sim.snapshot / restore / release`, the spare envs `sim.scratch_ids` and its own buffers, but
    must leave every game env in the state it found it and must not write to `bufs`. In multiplayer games the frame is the acting seat's
    (`bufs["to_play"][rows[i]]`), and a continuation that plays other seats' moves must say how in its config.

    `stats()`: cost counters for reports and metrics, e.g. `{"hint_seconds": ..., "hint_frames": ...,
    "hint_sim_steps": ...}` (cumulative; callers take differences)."""

    fields: list[Field]

    def compute(self, sim: "VecSim", env_ids: np.ndarray, bufs: dict[str, np.ndarray], rows: np.ndarray) -> np.ndarray: ...

    def stats(self) -> dict: ...


def _lookahead_on(cfg: "Config") -> bool:
    """Lookahead hints are switched on and their group is not disabled."""
    return bool(cfg.hints.lookahead.enabled) and GROUP not in cfg.hints.disable_groups


def make_hint_provider(cfg: "Config", schema: Schema) -> HintProvider | None:
    """The hint provider the config asks for, or None: lookahead hints (H2) when `[hints.lookahead] enabled`
    and `"lookahead"` is not in `[hints] disable_groups` (then they are not computed at all). Raises
    `LookaheadError` (a ValueError) when the config does not fit the schema."""
    if not _lookahead_on(cfg):
        return None
    return LookaheadHints(cfg.hints.lookahead, schema)


def scratch_envs(cfg: "Config", n_envs: int) -> int:
    """Spare simulator envs the config's hint provider needs next to `n_envs` game envs (0 without one):
    `make_sim(cfg, n_envs, scratch=scratch_envs(cfg, n_envs))`."""
    if not _lookahead_on(cfg):
        return 0
    return default_scratch_envs(cfg.hints.lookahead, n_envs)


def cost_summary(stats: dict, before: dict | None = None) -> dict:
    """Per-decision cost from a provider's `stats()` (the difference to `before` when given): milliseconds,
    lookaheads and simulator steps per decision (every frame passed to `compute`), and the counts."""
    d = {k: stats.get(k, 0) - (before or {}).get(k, 0) for k in STAT_KEYS}
    n = max(d["hint_decisions"], 1)
    return {"decisions": int(d["hint_decisions"]), "frames": int(d["hint_frames"]), "skipped": int(d["hint_skipped"]),
            "lookaheads": int(d["hint_lookaheads"]), "sim_steps": int(d["hint_sim_steps"]),
            "errors": int(d["hint_errors"]), "seconds": round(float(d["hint_seconds"]), 4),
            "ms_per_decision": round(1000.0 * d["hint_seconds"] / n, 4),
            "lookaheads_per_decision": round(d["hint_lookaheads"] / n, 3),
            "sim_steps_per_decision": round(d["hint_sim_steps"] / n, 3),
            "sim_steps_per_lookahead": round(d["hint_sim_steps"] / max(d["hint_lookaheads"], 1), 3)}


def hint_fields(provider: HintProvider | None) -> list[Field]:
    """The extra action fields for `InputSpec.build(..., extra_action_fields=...)` ([] without a provider)."""
    return list(provider.fields) if provider is not None else []


def compute_hints(provider: HintProvider | None, sim: "VecSim", env_ids: np.ndarray,
                  bufs: dict[str, np.ndarray], rows: np.ndarray | None = None) -> np.ndarray | None:
    """`provider.compute(...)` checked for shape and dtype; None without a provider (what `pack_rows` takes).
    `rows[i]` is the buffer row of env_ids[i]'s frame (default: row i)."""
    if provider is None:
        return None
    rows = np.arange(len(env_ids)) if rows is None else np.asarray(rows, np.int64)
    if len(rows) != len(env_ids):
        raise ValueError(f"{len(rows)} rows for {len(env_ids)} env ids")
    out = provider.compute(sim, np.asarray(env_ids, np.int32), bufs, rows)
    want = (len(env_ids), sim.schema.max_actions, len(provider.fields))
    if not isinstance(out, np.ndarray) or out.shape != want:
        raise ValueError(f"hint provider returned shape {getattr(out, 'shape', None)}, expected {want}")
    return np.ascontiguousarray(out, dtype=np.float32)
