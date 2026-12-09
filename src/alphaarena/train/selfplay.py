"""Multiplayer self-play (PRD S1, S2): who plays each seat of a training game, and the snapshot pool.

One network plays every seat (S1). For each training game the actor assigns every seat a **kind**
(`assign_seats`): one seat, chosen uniformly, is always the current policy; every other seat is the current
policy, a past snapshot or the simulator's reference bot, drawn with the weights of `[selfplay]` (`current`,
`snapshot`, `reference`). All snapshot seats of a game play the same snapshot: the actor's active one, which
it draws uniformly from the pool again whenever new weights arrive (games in progress keep theirs), so each
step runs only a few networks (one batch each) however large the pool, and over many updates and actors
every snapshot gets played.
Only seats of the current policy produce training data; the others are part of the environment. A
single-player game has one seat, so it is always the current policy and the pool is never used.

The pool (S2). The learner keeps the weights of every `snapshot_every`-th version, starting with version 0,
and at most `pool_size` of them (the oldest is dropped): `SnapshotPool` writes each one to
`run_dir/pool/vNNNNNN.pt` (the weights file format) and lists the pool's versions in every weights file it
publishes. Actors load the listed snapshots they do not have yet (`PoolNets`) and keep a dropped one only
while a running game still uses it. A checkpoint stores the pool, so a resumed run keeps its opponents.
"""
from __future__ import annotations

import os
from pathlib import Path
from typing import Callable

import numpy as np
import torch

from ..config import SelfplayConfig
from ..schema import Schema

CURRENT, SNAPSHOT, REFERENCE = 0, 1, 2
KINDS = ("current", "snapshot", "reference")


def pool_enabled(cfg: SelfplayConfig, schema: Schema) -> bool:
    """Whether training keeps a snapshot pool: a multiplayer game and a positive snapshot weight."""
    return schema.multiplayer and cfg.snapshot > 0


def check_selfplay(cfg: SelfplayConfig, schema: Schema) -> None:
    """Refuse a reference-bot weight for a simulator without one (before any process starts)."""
    if schema.multiplayer and cfg.reference > 0 and not schema.has("reference_bot"):
        raise ValueError(f"selfplay.reference = {cfg.reference} but {schema.game!r} has no reference bot "
                         "(capability reference_bot); set it to 0")


def assign_seats(players: int, cfg: SelfplayConfig, rng: np.random.Generator, have_snapshots: bool = True) -> np.ndarray:
    """int8 [players]: the kind of each seat (CURRENT, SNAPSHOT, REFERENCE). One seat, chosen uniformly, is
    CURRENT; every other seat is drawn with weights (current, snapshot, reference). Without snapshots in the
    pool a snapshot draw plays the current policy."""
    kinds = np.zeros(players, np.int8)
    if players <= 1:
        return kinds
    w = np.array([cfg.current, cfg.snapshot if have_snapshots else 0.0, cfg.reference], np.float64)
    if w.sum() <= 0:
        return kinds
    lead = int(rng.integers(players))
    others = np.array([s for s in range(players) if s != lead])
    kinds[others] = rng.choice(3, size=len(others), p=w / w.sum())
    return kinds


# ---- learner side --------------------------------------------------------------------------------

def pool_path(pool_dir: str | os.PathLike, version: int) -> Path:
    return Path(pool_dir) / f"v{int(version):06d}.pt"


class SnapshotPool:
    """The learner's snapshot pool: versions (oldest first) and their weights, mirrored as files in `dir`."""

    def __init__(self, pool_dir: str | os.PathLike, size: int, every: int):
        self.dir, self.size, self.every = Path(pool_dir), int(size), int(every)
        self.states: dict[int, dict[str, torch.Tensor]] = {}

    @property
    def versions(self) -> list[int]:
        return sorted(self.states)

    def due(self, version: int) -> bool:
        return version % self.every == 0 and version not in self.states

    def add(self, version: int, state: dict[str, torch.Tensor]) -> None:
        """Keep `state` as the snapshot of `version` (written to its file first); drop the oldest beyond `size`."""
        from .actor import publish_weights
        self.dir.mkdir(parents=True, exist_ok=True)
        st = {k: v.detach().cpu().clone() for k, v in state.items()}
        publish_weights(pool_path(self.dir, version), version, st)
        self.states[int(version)] = st
        while len(self.states) > self.size:
            old = min(self.states)
            del self.states[old]
            try:
                pool_path(self.dir, old).unlink()
            except OSError:
                pass

    def state_dict(self) -> dict[int, dict[str, torch.Tensor]]:
        """For checkpoints: version -> weights."""
        return dict(self.states)

    def load(self, states: dict, remap: Callable[[dict], dict] | None = None) -> None:
        """Restore from a checkpoint (`remap` adapts each state to the current network, as for the EMA)."""
        for v, st in sorted((int(k), s) for k, s in (states or {}).items()):
            self.add(v, remap(st) if remap is not None else st)


# ---- actor side ----------------------------------------------------------------------------------

class PoolNets:
    """An actor's copies of the snapshot networks. `sync(versions)` loads the listed snapshots it lacks from
    `pool_dir` (a file not there yet is retried on the next sync); `rotate(rng)` draws the active snapshot
    (uniform over the pool) and `pick()` returns it for a new game; a snapshot dropped from the pool stays
    loaded while `in_use` still names it."""

    def __init__(self, make_net: Callable[[], torch.nn.Module], pool_dir: str | os.PathLike):
        self.make_net, self.dir = make_net, Path(pool_dir)
        self.nets: dict[int, torch.nn.Module] = {}
        self.pool: list[int] = []
        self.active = -1
        self.loads = 0

    def sync(self, versions, in_use=()) -> None:
        from .actor import read_weights
        want = [int(v) for v in versions or []]
        for v in want:
            if v in self.nets:
                continue
            try:
                blob = read_weights(pool_path(self.dir, v))
            except Exception:
                continue
            net = self.make_net()
            net.load_state_dict(blob["state"])
            self.nets[v] = net.eval()
            self.loads += 1
        self.pool = [v for v in want if v in self.nets]
        if self.active not in self.pool:
            self.active = self.pool[-1] if self.pool else -1
        self.collect(in_use)

    def collect(self, in_use=()) -> None:
        """Drop networks that are neither in the pool nor used by a running game."""
        keep = set(self.pool) | {int(v) for v in in_use}
        for v in [v for v in self.nets if v not in keep]:
            del self.nets[v]

    def rotate(self, rng: np.random.Generator) -> int:
        """Draw the active snapshot uniformly from the pool (-1 when the pool is empty)."""
        self.active = int(self.pool[int(rng.integers(len(self.pool)))]) if self.pool else -1
        return self.active

    def pick(self) -> int:
        """The snapshot version for a new game: the active one (-1 when the pool is empty)."""
        return self.active if self.active in self.pool else -1
