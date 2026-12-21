"""OpenSpiel games as AlphaArena simulators (docs/openspiel.md)."""

from .games import SPECS, load
from .sim import CallError, Sim

__all__ = ["SPECS", "load", "Sim", "CallError"]
