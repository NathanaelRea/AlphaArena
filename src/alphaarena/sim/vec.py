"""VecSim: one simulator instance with its frame buffers. The only simulator API the rest of AlphaArena uses.

    sim = make_sim(cfg, n_envs=64)               # alphaarena.sim.make_sim
    sim.reset(sim.all_ids, seeds, settings)      # settings: one dict for all, or one dict per env
    bufs = sim.observe(sim.all_ids)              # row i of every buffer = env_ids[i]
    res, bufs = sim.step_observe(ids, actions)   # res.done, res.result, res.scalars, res.errors

Inputs are coerced to the protocol dtypes; env ids are range-checked. Game-level errors (P7) come back
as `result == -1` with the simulator's message in `StepResult.errors`, and are counted in `stats`.
Calls that need a capability the schema does not declare raise `CapabilityError`.
"""
from __future__ import annotations

import json
import time
from collections import deque
from dataclasses import dataclass, field
from typing import Any, Mapping, Sequence

import numpy as np

from ..schema import Schema, allocate_buffers, buffer_spec
from .backend import Backend, CapabilityError, SimulatorError


class SettingsError(ValueError):
    """Settings do not match the schema's `settings` list."""


@dataclass
class StepResult:
    done: np.ndarray                        # bool[n]: the game ended (win, loss or error)
    result: np.ndarray                      # int8[n]: 1 win, 0 loss or still running, -1 error
    scalars: np.ndarray                     # float32[n, K]: outcome scalars (schema order), 0 while running
    errors: list[tuple[int, str]] = field(default_factory=list)   # (env_id, message) for result == -1


# ---- settings ----------------------------------------------------------------------------------

def validate_settings(schema: Schema, settings: Mapping[str, Any] | None) -> dict:
    """Check names, kinds and ranges against `schema.settings`; returns a JSON-ready copy. Missing = default."""
    out: dict[str, Any] = {}
    known = {s.name: s for s in schema.settings}
    for name, v in (settings or {}).items():
        s = known.get(name)
        if s is None:
            raise SettingsError(f"unknown setting {name!r}; {schema.game!r} has {sorted(known) or 'no settings'}")
        if isinstance(v, np.generic):
            v = v.item()
        if s.kind == "cat":
            if v not in s.values:
                raise SettingsError(f"setting {name!r} = {v!r} is not one of {list(s.values)}")
        elif s.kind == "int":
            if isinstance(v, float) and v.is_integer():
                v = int(v)
            if not isinstance(v, int) or isinstance(v, bool):
                raise SettingsError(f"setting {name!r} must be an int, got {v!r}")
        else:
            if not isinstance(v, (int, float)) or isinstance(v, bool) or not np.isfinite(v):
                raise SettingsError(f"setting {name!r} must be a finite number, got {v!r}")
            v = float(v)
        if s.kind != "cat" and ((s.min is not None and v < s.min) or (s.max is not None and v > s.max)):
            raise SettingsError(f"setting {name!r} = {v!r} outside [{s.min}, {s.max}]")
        out[name] = v
    return out


def sample_settings(spec: Mapping[str, Any] | None, rng: np.random.Generator) -> dict:
    """One game's settings from a spec such as `cfg.settings["train"]`: each value is fixed, or a list to
    sample from uniformly. `{"difficulty": [0, 1, 2], "character": "ironclad"}` -> `{"difficulty": 1, ...}`."""
    out = {}
    for k, v in (spec or {}).items():
        if isinstance(v, (list, tuple)):
            if not v:
                raise SettingsError(f"setting {k!r}: empty list to sample from")
            v = v[int(rng.integers(len(v)))]
        out[k] = v
    return out


def sample_settings_batch(spec: Mapping[str, Any] | None, rng: np.random.Generator, n: int) -> list[dict]:
    return [sample_settings(spec, rng) for _ in range(n)]


def random_actions(bufs: dict[str, np.ndarray], n: int, rng: np.random.Generator) -> np.ndarray:
    """A uniformly random legal action index for rows 0..n-1 (0 for rows without actions)."""
    return (rng.random(n) * bufs["actions.count"][:n]).astype(np.int32)


# ---- VecSim ------------------------------------------------------------------------------------

_STAT_KEYS = ("steps", "step_calls", "resets", "reset_calls", "observe_calls", "games", "wins", "losses", "errors",
              "sim_seconds", "api_seconds")


class VecSim:
    """`n_envs` games in one simulator instance. Row i of the buffers a call fills belongs to `env_ids[i]`."""

    def __init__(self, backend: Backend):
        self.backend = backend
        self.schema: Schema = backend.schema
        self.n_envs: int = int(backend.n_envs)
        self.kind: str = backend.kind
        self.bufs: dict[str, np.ndarray] = allocate_buffers(self.schema, self.n_envs)
        self.all_ids = np.arange(self.n_envs, dtype=np.int32)
        self.n_scalars = len(self.schema.outcome_scalars)
        self._done = np.zeros(self.n_envs, np.uint8)
        self._result = np.zeros(self.n_envs, np.int8)
        self._scalars = np.zeros((self.n_envs, self.n_scalars), np.float32)
        self._spec = {k: (dt, shape) for k, dt, shape in buffer_spec(self.schema)}
        self.stats: dict[str, float] = dict.fromkeys(_STAT_KEYS, 0)
        self.stats["sim_seconds"] = self.stats["api_seconds"] = 0.0
        self.recent_errors: deque[tuple[int, str]] = deque(maxlen=100)
        self.closed = False

    # ---- input checks ----
    def _ids(self, env_ids, unique: bool = True) -> np.ndarray:
        if self.closed:
            raise SimulatorError("VecSim is closed")
        ids = np.ascontiguousarray(env_ids, dtype=np.int32)
        if ids.ndim != 1:
            raise ValueError(f"env_ids must be 1-D, got shape {ids.shape}")
        if ids.size:
            try:
                c = np.bincount(ids, minlength=self.n_envs)
            except ValueError:
                raise ValueError(f"env ids must be in [0, {self.n_envs}); got {ids.min()}") from None
            if c.size > self.n_envs:
                raise ValueError(f"env ids must be in [0, {self.n_envs}); got {ids.max()}")
            if unique and c.max() > 1:
                raise ValueError(f"env ids repeat in one call: {np.flatnonzero(c > 1)[:10].tolist()}")
        return ids

    def _arg(self, a, dtype, n: int, name: str) -> np.ndarray:
        a = np.ascontiguousarray(a, dtype=dtype)
        if a.shape != (n,):
            raise ValueError(f"{name} must have shape ({n},), got {a.shape}")
        return a

    def _check_bufs(self, bufs: dict[str, np.ndarray], n: int) -> dict[str, np.ndarray]:
        if bufs is self.bufs:
            return bufs
        for k, (dt, shape) in self._spec.items():
            a = bufs.get(k)
            if a is None:
                raise ValueError(f"buffers lack {k!r} (use schema.allocate_buffers)")
            if a.dtype != dt or a.shape[1:] != shape or not a.flags.c_contiguous or a.shape[0] < n:
                raise ValueError(f"buffer {k!r} must be C-contiguous {dt} with shape (>= {n}, *{shape}), "
                                 f"got {a.dtype} {a.shape}")
        return bufs

    def _need(self, capability: str, call: str) -> None:
        if not self.schema.has(capability):
            raise CapabilityError(f"{call} needs the {capability!r} capability; {self.schema.game!r} declares "
                                  f"{sorted(self.schema.capabilities) or 'none'}")

    def _timed(self, t_api: float, t_sim: float) -> None:
        now = time.perf_counter()
        self.stats["api_seconds"] += now - t_api
        self.stats["sim_seconds"] += t_sim

    # ---- calls ----
    def reset(self, env_ids, seeds, settings: Mapping[str, Any] | Sequence[Mapping[str, Any]] | None = None) -> None:
        """New games in `env_ids` with `seeds`. `settings` is one dict for all envs or a list with one per env;
        envs with identical settings are reset in one call."""
        t0 = time.perf_counter()
        ids = self._ids(env_ids)
        n = ids.size
        seeds = np.ascontiguousarray(seeds, dtype=np.uint64)
        if seeds.ndim == 0:
            seeds = np.full(n, seeds, np.uint64)
        if seeds.shape != (n,):
            raise ValueError(f"seeds must have shape ({n},), got {seeds.shape}")
        if n == 0:
            return
        if settings is None or isinstance(settings, Mapping):
            groups = {json.dumps(validate_settings(self.schema, settings), sort_keys=True): None}
        else:
            if len(settings) != n:
                raise ValueError(f"{len(settings)} settings for {n} envs")
            groups: dict[str, Any] = {}
            for i, s in enumerate(settings):
                groups.setdefault(json.dumps(validate_settings(self.schema, s), sort_keys=True), []).append(i)
        t_sim = 0.0
        for text, rows in groups.items():
            gi, gs = (ids, seeds) if rows is None else (ids[rows], seeds[rows])
            t1 = time.perf_counter()
            self.backend.reset_many(gi, gs, text)
            t_sim += time.perf_counter() - t1
        self.stats["resets"] += n
        self.stats["reset_calls"] += len(groups)
        self._timed(t0, t_sim)

    def step(self, env_ids, actions) -> StepResult:
        """Apply `actions[i]` (an index into env_ids[i]'s legal actions) and advance to the next decision."""
        t0 = time.perf_counter()
        ids = self._ids(env_ids)
        n = ids.size
        acts = self._arg(actions, np.int32, n, "actions")
        done, result, scalars = self._done[:n], self._result[:n], self._scalars[:n]
        t1 = time.perf_counter()
        if n:
            self.backend.step_many(ids, acts, done, result, scalars)
        t_sim = time.perf_counter() - t1
        res = self._result_of(ids, done, result, scalars)
        self._timed(t0, t_sim)
        return res

    def observe(self, env_ids, bufs: dict[str, np.ndarray] | None = None) -> dict[str, np.ndarray]:
        """Write the current frame of env_ids[i] into row i of `bufs` (default `self.bufs`) and return them."""
        t0 = time.perf_counter()
        ids = self._ids(env_ids, unique=False)
        bufs = self._check_bufs(self.bufs if bufs is None else bufs, ids.size)
        t1 = time.perf_counter()
        if ids.size:
            self.backend.encode_into(ids, bufs)
        t_sim = time.perf_counter() - t1
        self.stats["observe_calls"] += 1
        self._timed(t0, t_sim)
        return bufs

    def step_observe(self, env_ids, actions, bufs: dict[str, np.ndarray] | None = None) -> tuple[StepResult, dict]:
        """`step` then `observe` for the same envs (one round trip for out-of-process simulators).
        Finished games get empty frames."""
        t0 = time.perf_counter()
        ids = self._ids(env_ids)
        n = ids.size
        acts = self._arg(actions, np.int32, n, "actions")
        bufs = self._check_bufs(self.bufs if bufs is None else bufs, n)
        done, result, scalars = self._done[:n], self._result[:n], self._scalars[:n]
        t1 = time.perf_counter()
        if n:
            self.backend.step_encode(ids, acts, done, result, scalars, bufs)
        t_sim = time.perf_counter() - t1
        res = self._result_of(ids, done, result, scalars)
        self.stats["observe_calls"] += 1
        self._timed(t0, t_sim)
        return res, bufs

    def _result_of(self, ids, done, result, scalars) -> StepResult:
        res = StepResult(done.astype(bool), result.copy(), scalars.copy())
        err = result == -1
        if err.any():
            res.done |= err
            for e in ids[err].tolist():
                msg = self.backend.last_error(e) or "unknown error"
                res.errors.append((e, msg))
                self.recent_errors.append((e, msg))
        nd = int(res.done.sum())
        if nd:
            st = self.stats
            st["games"] += nd
            st["wins"] += int(((result == 1) & res.done).sum())
            st["losses"] += int(((result == 0) & res.done).sum())
            st["errors"] += len(res.errors)
        self.stats["steps"] += ids.size
        self.stats["step_calls"] += 1
        return res

    # ---- optional capabilities ----
    def snapshot(self, env_ids) -> np.ndarray:
        """Save each env's full state; returns uint64 handles (restorable into any env until released)."""
        self._need("snapshot_restore", "snapshot")
        t0 = time.perf_counter()
        ids = self._ids(env_ids, unique=False)
        handles = np.zeros(ids.size, np.uint64)
        if ids.size:
            self.backend.snapshot_many(ids, handles)
        self._timed(t0, time.perf_counter() - t0)
        return handles

    def restore(self, env_ids, handles) -> None:
        self._need("snapshot_restore", "restore")
        t0 = time.perf_counter()
        ids = self._ids(env_ids)
        hs = self._arg(handles, np.uint64, ids.size, "handles")
        if ids.size:
            self.backend.restore_many(ids, hs)
        self._timed(t0, time.perf_counter() - t0)

    def release(self, handles) -> None:
        self._need("snapshot_restore", "release")
        if self.closed:
            raise SimulatorError("VecSim is closed")
        hs = np.ascontiguousarray(handles, dtype=np.uint64).reshape(-1)
        if hs.size:
            self.backend.release_many(hs)

    def reference_actions(self, env_ids) -> np.ndarray:
        """The simulator's scripted bot's choice (an action index) for each env."""
        self._need("reference_bot", "reference_actions")
        ids = self._ids(env_ids, unique=False)
        out = np.zeros(ids.size, np.int32)
        if ids.size:
            self.backend.reference_actions(ids, out)
        return out

    def describe(self, env_id: int) -> str:
        self._need("describe", "describe")
        self._ids([env_id])
        return self.backend.describe(int(env_id))

    def encode_frames(self, env_ids) -> bytes:
        """The binary frame batch (protocol section 3.1) for these envs, straight from the simulator."""
        ids = self._ids(env_ids, unique=False)
        return self.backend.encode_frames(ids)

    def encode_json(self, env_ids) -> list[dict]:
        """The JSON frames (protocol section 7) for these envs, parsed."""
        self._need("json_frames", "encode_json")
        ids = self._ids(env_ids, unique=False)
        return json.loads(self.backend.encode_json(ids))

    def last_error(self, env_id: int) -> str | None:
        self._ids([env_id])
        return self.backend.last_error(int(env_id))

    # ---- lifetime ----
    def close(self) -> None:
        if not self.closed:
            self.closed = True
            self.backend.close()

    def __enter__(self) -> "VecSim":
        return self

    def __exit__(self, *exc) -> None:
        self.close()

    def __repr__(self) -> str:
        return f"VecSim({self.schema.game!r}, kind={self.kind!r}, n_envs={self.n_envs}, schema={self.schema.hash[:12]})"
