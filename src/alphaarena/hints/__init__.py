"""Hints computed by AlphaArena itself (PRD H2): the hook that actors, the learner and evaluation share.

A hint provider adds extra action fields to every frame. Three places must agree on them, so all three get
the provider from `make_hint_provider(cfg, schema)`:

- the input spec: `InputSpec.build(schema, cfg, extra_action_fields=hint_fields(provider))` (learner, actors,
  evaluation, checkpoints: the fields become named inputs `actions.la_*`);
- actors and evaluation: before each inference, `extra = compute_hints(provider, sim, env_ids, bufs, rows)`
  and `pack_rows(spec, bufs, rows, extra)`, so the hints travel with the packed frames to the learner (in
  multiplayer games a network runs on the rows of the seats it plays, so `rows` is any subset of the buffer);
- the learner never calls `compute` (it trains on the packed frames), it only needs `fields`.

Generic lookahead hints (`[hints.lookahead]`, H2) are a later milestone: until they exist
`make_hint_provider` returns None when they are off and refuses to start when they are switched on.
"""
from __future__ import annotations

from typing import TYPE_CHECKING, Protocol, runtime_checkable

import numpy as np

from ..schema import Field, Schema

if TYPE_CHECKING:
    from ..config import Config
    from ..sim import VecSim

__all__ = ["HintProvider", "hint_fields", "make_hint_provider", "compute_hints"]


@runtime_checkable
class HintProvider(Protocol):
    """Computes extra action fields for frames of a running simulator.

    `fields`: the extra action fields, in column order. Names start with `la_` and each field has
    `hint_group = "lookahead"` (so `[hints] disable_groups = ["lookahead"]` switches them all off), kind
    float, bool or cat (checked by `InputSpec.build`).

    `compute(sim, env_ids, bufs, rows)`: hints for the current decision point of each env in `env_ids`, whose
    frame is row `rows[i]` of `bufs`. Returns float32 `[len(env_ids), max_actions, L]` with L = len(fields);
    entry `[i, a, j]` is field j of env_ids[i]'s legal action a (entries past the action count are ignored).
    It may use `sim.snapshot / restore / release` and its own scratch buffers, but must leave every env in
    the state it found it and must not write to `bufs`. In multiplayer games the frame is the acting seat's
    (`bufs["to_play"][rows[i]]`), and a continuation that plays other seats' moves must say how in its config.

    `stats()`: cost counters for reports and metrics, e.g. `{"hint_seconds": ..., "hint_frames": ...,
    "hint_sim_steps": ...}` (cumulative; callers take differences)."""

    fields: list[Field]

    def compute(self, sim: "VecSim", env_ids: np.ndarray, bufs: dict[str, np.ndarray], rows: np.ndarray) -> np.ndarray: ...

    def stats(self) -> dict: ...


def make_hint_provider(cfg: "Config", schema: Schema) -> HintProvider | None:
    """The hint provider the config asks for, or None. Lookahead hints (H2) are not implemented yet."""
    la = cfg.hints.lookahead
    if la.enabled:
        raise NotImplementedError("[hints.lookahead] enabled = true: generic lookahead hints (H2) are not "
                                  "implemented yet (milestone M5); switch them off")
    return None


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
