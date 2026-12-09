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


def make_sim(cfg: Config, n_envs: int) -> VecSim:
    """Load the simulator `cfg.simulator` describes with `n_envs` envs."""
    return VecSim(open_backend(cfg.simulator, n_envs, config_path=cfg.path))


def load_schema(cfg: Config) -> Schema:
    """The simulator's validated schema, without creating envs where the binding allows it."""
    return Schema.from_json(load_schema_json(cfg.simulator, config_path=cfg.path))
