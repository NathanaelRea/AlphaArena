"""Talking to simulators. `make_sim(cfg, n_envs)` returns a `VecSim`, the only simulator API the rest of
AlphaArena uses; backends (PyO3 module, C library, socket/pipe client, JSON frames) live in backend.py."""
from __future__ import annotations

from ..config import Config
from ..schema import Schema
from .backend import CapabilityError, SimulatorError, load_schema_json, open_backend
from .vec import (SettingsError, StepResult, VecSim, players_of, random_actions, sample_settings,
                  sample_settings_batch, validate_settings)

__all__ = ["CapabilityError", "SettingsError", "SimulatorError", "StepResult", "VecSim", "load_schema", "make_sim",
           "players_of", "random_actions", "sample_settings", "sample_settings_batch", "validate_settings"]


def make_sim(cfg: Config, n_envs: int, scratch: int = 0) -> VecSim:
    """Load the simulator `cfg.simulator` describes with `n_envs` game envs and `scratch` spare envs after
    them (`sim.scratch_ids`, for restoring snapshots into: lookahead hints, `hints.scratch_envs(cfg, n_envs)`)."""
    if n_envs < 1 or scratch < 0:
        raise ValueError(f"make_sim needs n_envs >= 1 and scratch >= 0, got {n_envs} and {scratch}")
    b = open_backend(cfg.simulator, n_envs + scratch, config_path=cfg.path)
    try:
        return VecSim(b, scratch=scratch)
    except BaseException:
        b.close()
        raise


def load_schema(cfg: Config) -> Schema:
    """The simulator's validated schema, without creating envs where the binding allows it."""
    return Schema.from_json(load_schema_json(cfg.simulator, config_path=cfg.path))
