"""VecSim: one simulator instance with its frame buffers. The only simulator API the rest of AlphaArena uses.

    sim = make_sim(cfg, n_envs=64)               # alphaarena.sim.make_sim
    sim.reset(sim.all_ids, seeds, settings)      # settings: one dict for all, or one dict per env
    bufs = sim.observe(sim.all_ids)              # row i of every buffer = env_ids[i]; bufs["to_play"][i] acts next
    res, bufs = sim.step_observe(ids, actions)   # res.done, res.status, res.scores, res.scalars, res.errors

Multiplayer games (protocol P8): every frame belongs to the seat `bufs["to_play"][i]` and is encoded from its
perspective; `step` applies that seat's action. `sim.players[env]` is the number of seats of the game in
that env (from the `players` setting), `sim.max_players` the width of `StepResult.scores`. A single-player
game is the case of one seat: `to_play` is 0 and `res.win` is its win/loss.

Inputs are coerced to the protocol dtypes; env ids are range-checked. Game-level errors (P7) come back
as `status == -1` (and `done`) with the simulator's message in `StepResult.errors`, and are counted in
`stats`. Calls that need a capability the schema does not declare raise `CapabilityError`.

Scratch envs: `make_sim(cfg, n_envs, scratch=k)` creates the simulator with `n_envs + k` envs. The game envs
are still `0 .. n_envs-1` (`n_envs`, `all_ids`, `players`, `bufs` describe only them); the spare envs
`scratch_ids` (`n_envs .. n_envs+k-1`) are for restoring snapshots into, such as lookahead hints (hints/).
Every call accepts both kinds of env id. Calls made only on scratch envs are counted in `scratch_stats`, not
`stats`, and their errors stay out of `recent_errors`, so lookahead does not change game statistics.
"""
from __future__ import annotations

import json
import time
from collections import deque
from dataclasses import dataclass, field
from typing import Any, Mapping, Sequence

import numpy as np

from ..schema import PLAYERS_SETTING, Schema, allocate_buffers, buffer_spec
from .backend import Backend, CapabilityError, SimulatorError


class SettingsError(ValueError):
    """Settings do not match the schema's `settings` list."""


@dataclass
class StepResult:
    """The outcome of one `step` call; row i belongs to env_ids[i]. P = schema.max_players, K = outcome scalars."""
    done: np.ndarray                        # bool[n]: the game ended (normally or with an error)
    status: np.ndarray                      # int8[n]: 0 ok, -1 game-level error (P7): discard the whole game
    scores: np.ndarray                      # float32[n, P]: per seat, when the game ended normally: 1 win, 0 loss,
                                            #   a share for a tie; 0 for seats past the game's seat count and while running
    scalars: np.ndarray                     # float32[n, P, K]: per seat outcome scalars (schema order), 0 while running
    errors: list[tuple[int, str]] = field(default_factory=list)   # (env_id, message) for status == -1

    @property
    def error(self) -> np.ndarray:
        """bool[n]: the game ended with a game-level error (status -1)."""
        return self.status == -1

    @property
    def finished(self) -> np.ndarray:
        """bool[n]: the game ended normally, so its scores and scalars count."""
        return self.done & (self.status == 0)

    @property
    def win(self) -> np.ndarray:
        """bool[n]: seat 0 won a game that ended normally (score 1). For single-player games: won."""
        return self.finished & (self.scores[:, 0] >= 1.0)


# ---- settings ----------------------------------------------------------------------------------

def validate_settings(schema: Schema, settings: Mapping[str, Any] | None) -> dict:
    """Check names, kinds and ranges against `schema.settings`; returns a JSON-ready copy. Missing = default.

    `players` (the number of seats) is checked against the schema's `players` range. A game with a fixed seat
    count need not declare the setting: `players` equal to that count is accepted and left out of the copy."""
    out: dict[str, Any] = {}
    known = {s.name: s for s in schema.settings}
    for name, v in (settings or {}).items():
        if isinstance(v, np.generic):
            v = v.item()
        s = known.get(name)
        if s is None and name == PLAYERS_SETTING:
            if isinstance(v, float) and v.is_integer():
                v = int(v)
            if v != schema.min_players or v != schema.max_players or isinstance(v, bool):
                lo, hi = schema.min_players, schema.max_players
                raise SettingsError(f"setting {name!r} = {v!r}: {schema.game!r} is for "
                                    + (f"{lo} player(s)" if lo == hi else f"{lo} to {hi} players"))
            continue
        if s is None:
            raise SettingsError(f"unknown setting {name!r}; {schema.game!r} has {sorted(known) or 'no settings'}")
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


def players_of(schema: Schema, settings: Mapping[str, Any] | None) -> int:
    """The number of seats a game reset with these (validated) settings has."""
    v = (settings or {}).get(PLAYERS_SETTING)
    if v is None:
        s = next((s for s in schema.settings if s.name == PLAYERS_SETTING), None)
        v = s.default if s is not None else schema.min_players
    return int(v)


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
              "sim_seconds", "api_seconds")     # wins / losses: single-player games only


class VecSim:
    """`n_envs` games in one simulator instance, plus `n_scratch` spare envs (`scratch_ids`) after them.
    Row i of the buffers a call fills belongs to `env_ids[i]`."""

    def __init__(self, backend: Backend, scratch: int = 0):
        self.backend = backend
        self.schema: Schema = backend.schema
        self.n_total: int = int(backend.n_envs)             # envs in the simulator: game envs, then scratch envs
        self.n_scratch: int = int(scratch)
        if not 0 <= self.n_scratch < self.n_total:
            raise ValueError(f"scratch = {scratch} leaves no game envs in a simulator with {self.n_total} envs")
        self.n_envs: int = self.n_total - self.n_scratch     # game envs
        self.kind: str = backend.kind
        self.bufs: dict[str, np.ndarray] = allocate_buffers(self.schema, self.n_envs)
        self.all_ids = np.arange(self.n_envs, dtype=np.int32)
        self.scratch_ids = np.arange(self.n_envs, self.n_total, dtype=np.int32)
        self.n_scalars = len(self.schema.outcome_scalars)
        self.max_players = self.schema.max_players          # P: seats in the largest game; width of StepResult.scores
        self._players = np.zeros(self.n_total, np.int32)    # seats of the game in each env (0 before its first reset)
        self.players = self._players[:self.n_envs]          # the game envs' (a view)
        P, K = self.max_players, self.n_scalars
        self._done = np.zeros(self.n_total, np.uint8)
        self._status = np.zeros(self.n_total, np.int8)
        self._scores = np.zeros((self.n_total, P), np.float32)
        self._scalars = np.zeros((self.n_total, P, K), np.float32)
        self._spec = {k: (dt, shape) for k, dt, shape in buffer_spec(self.schema)}
        self.stats: dict[str, float] = dict.fromkeys(_STAT_KEYS, 0)
        self.stats["sim_seconds"] = self.stats["api_seconds"] = 0.0
        self.scratch_stats: dict[str, float] = dict.fromkeys(_STAT_KEYS, 0)     # calls on scratch envs only
        self.scratch_stats["sim_seconds"] = self.scratch_stats["api_seconds"] = 0.0
        self.recent_errors: deque[tuple[int, str]] = deque(maxlen=100)
        self._snap_players: dict[int, int] = {}            # multiplayer: snapshot handle -> seats of its game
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
                c = np.bincount(ids, minlength=self.n_total)
            except ValueError:
                raise ValueError(f"env ids must be in [0, {self.n_total}); got {ids.min()}") from None
            if c.size > self.n_total:
                raise ValueError(f"env ids must be in [0, {self.n_total}); got {ids.max()}")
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
            if n > self.n_envs:
                raise ValueError(f"{n} rows do not fit sim.bufs ({self.n_envs} rows); pass buffers for scratch envs")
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

    def _scratch_only(self, ids: np.ndarray) -> bool:
        """A call on scratch envs only: counted in `scratch_stats`."""
        return self.n_scratch > 0 and ids.size > 0 and int(ids.min()) >= self.n_envs

    def _timed(self, t_api: float, t_sim: float, ids: np.ndarray | None = None) -> None:
        now = time.perf_counter()
        st = self.scratch_stats if ids is not None and self._scratch_only(ids) else self.stats
        st["api_seconds"] += now - t_api
        st["sim_seconds"] += t_sim

    # ---- calls ----
    def reset(self, env_ids, seeds, settings: Mapping[str, Any] | Sequence[Mapping[str, Any]] | None = None) -> None:
        """New games in `env_ids` with `seeds`. `settings` is one dict for all envs or a list with one per env;
        envs with identical settings are reset in one call. Records each env's seat count in `players`."""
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
            self._players[gi] = players_of(self.schema, json.loads(text))
        st = self.scratch_stats if self._scratch_only(ids) else self.stats
        st["resets"] += n
        st["reset_calls"] += len(groups)
        self._timed(t0, t_sim, ids)

    def step(self, env_ids, actions) -> StepResult:
        """Apply `actions[i]` (an index into env_ids[i]'s legal actions, chosen by the seat to play) and advance
        to the next decision point, which may belong to another seat."""
        t0 = time.perf_counter()
        ids = self._ids(env_ids)
        n = ids.size
        acts = self._arg(actions, np.int32, n, "actions")
        out = self._outputs(n)
        t1 = time.perf_counter()
        if n:
            self.backend.step_many(ids, acts, *out)
        t_sim = time.perf_counter() - t1
        res = self._result_of(ids, *out)
        self._timed(t0, t_sim, ids)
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
        (self.scratch_stats if self._scratch_only(ids) else self.stats)["observe_calls"] += 1
        self._timed(t0, t_sim, ids)
        return bufs

    def step_observe(self, env_ids, actions, bufs: dict[str, np.ndarray] | None = None) -> tuple[StepResult, dict]:
        """`step` then `observe` for the same envs (one round trip for out-of-process simulators).
        Finished games get empty frames."""
        t0 = time.perf_counter()
        ids = self._ids(env_ids)
        n = ids.size
        acts = self._arg(actions, np.int32, n, "actions")
        bufs = self._check_bufs(self.bufs if bufs is None else bufs, n)
        out = self._outputs(n)
        t1 = time.perf_counter()
        if n:
            self.backend.step_encode(ids, acts, *out, bufs)
        t_sim = time.perf_counter() - t1
        res = self._result_of(ids, *out)
        (self.scratch_stats if self._scratch_only(ids) else self.stats)["observe_calls"] += 1
        self._timed(t0, t_sim, ids)
        return res, bufs

    def _outputs(self, n: int) -> tuple[np.ndarray, ...]:
        """The step output arrays for n envs (done, status, scores, scalars), zeroed: simulators write every row."""
        out = self._done[:n], self._status[:n], self._scores[:n], self._scalars[:n]
        for a in out:
            a.fill(0)
        return out

    def _result_of(self, ids, done, status, scores, scalars) -> StepResult:
        res = StepResult(done.astype(bool), status.copy(), scores.copy(), scalars.copy())
        err = status == -1
        game = ids < self.n_envs                            # rows of game envs (the rest are scratch envs)
        if err.any():
            res.done |= err
            for e, g in zip(ids[err].tolist(), game[err].tolist()):
                msg = self.backend.last_error(e) or "unknown error"
                res.errors.append((e, msg))
                if g:
                    self.recent_errors.append((e, msg))
        self._count(self.stats, res, game)
        if self.n_scratch:
            self._count(self.scratch_stats, res, ~game)
        (self.scratch_stats if self._scratch_only(ids) else self.stats)["step_calls"] += 1
        return res

    def _count(self, st: dict, res: StepResult, rows: np.ndarray) -> None:
        nd = int(res.done[rows].sum())
        if nd:
            st["games"] += nd
            if not self.schema.multiplayer:
                win = int(res.win[rows].sum())
                st["wins"] += win
                st["losses"] += int(res.finished[rows].sum()) - win
            st["errors"] += int(res.error[rows].sum())
        st["steps"] += int(rows.sum())

    # ---- optional capabilities ----
    def snapshot(self, env_ids) -> np.ndarray:
        """Save each env's full state; returns uint64 handles (restorable into any env until released)."""
        self._need("snapshot_restore", "snapshot")
        t0 = time.perf_counter()
        ids = self._ids(env_ids, unique=False)
        handles = np.zeros(ids.size, np.uint64)
        if ids.size:
            self.backend.snapshot_many(ids, handles)
            if self.schema.multiplayer:
                self._snap_players.update(zip(handles.tolist(), self._players[ids].tolist()))
        self._timed(t0, time.perf_counter() - t0, ids)
        return handles

    def restore(self, env_ids, handles) -> None:
        """Put saved states into envs (any env, not only the one saved); `players` follows the saved game."""
        self._need("snapshot_restore", "restore")
        t0 = time.perf_counter()
        ids = self._ids(env_ids)
        hs = self._arg(handles, np.uint64, ids.size, "handles")
        if ids.size:
            self.backend.restore_many(ids, hs)
            if self.schema.multiplayer:
                self._players[ids] = [self._snap_players.get(h, p) for h, p in zip(hs.tolist(), self._players[ids].tolist())]
        self._timed(t0, time.perf_counter() - t0, ids)

    def release(self, handles) -> None:
        self._need("snapshot_restore", "release")
        if self.closed:
            raise SimulatorError("VecSim is closed")
        hs = np.ascontiguousarray(handles, dtype=np.uint64).reshape(-1)
        if hs.size:
            self.backend.release_many(hs)
            for h in hs.tolist() if self._snap_players else ():
                self._snap_players.pop(h, None)

    def reference_actions(self, env_ids) -> np.ndarray:
        """The simulator's scripted bot's choice (an action index) for each env, for the seat that is to play."""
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
        sc = f", scratch={self.n_scratch}" if self.n_scratch else ""
        return f"VecSim({self.schema.game!r}, kind={self.kind!r}, n_envs={self.n_envs}{sc}, schema={self.schema.hash[:12]})"
