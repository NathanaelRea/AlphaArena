"""The protocol's Python interface (docs/protocol.md section 5.1) around a game written in Python, so a game
module (`toy`, `toy_mp`) supplies only its rules. Loaded like a compiled module:
`[simulator] kind = "pyo3", module = "alphaarena.sim.toy"` finds the module's `schema()` and `Simulator`.

A game subclasses `PySimulator` and defines:

- `NAME`, `schema_dict(capabilities) -> dict` (static), `FAULTS` (its own fault names, below);
- `new_game(seed, settings) -> game`: settings are the parsed reset JSON (`check_settings` validates them);
- `apply(game, a)`: play legal action `a` (an index into `game.acts`); an exception ends only that game (P7);
- `outcome(game, scores, scalars)`: write the final per-seat scores `[P]` and scalars `[P, K]` (zeroed before);
- `encode_rows(rows, bufs)`: write the frames of `(row, game)` pairs of unfinished games;
- `reference(game) -> int`, `describe_game(game) -> str`.

Game objects carry `rng` (the whole RNG state as an int, so snapshots copy it for free), `done`, `status`
(0, or -1 after an error), `acts` (the legal actions, empty once done) and `copy()`.

Options (JSON): `{"capabilities": [...]}` declares only some capabilities; `{"fault": ...}` breaks the
simulator on purpose so tests can show `alphaarena check` catches it. Every game has "nondeterministic"
(reset seeds drift), "json_mismatch" (JSON frames differ from binary) and "snapshot" (restore keeps the
target env's RNG); games add their own.
"""
from __future__ import annotations

import json

import numpy as np

from ..frames import encode_frames as _encode_frames
from ..frames import frame_to_json
from ..schema import Schema, allocate_buffers

ALL_CAPABILITIES = ("deterministic_seed", "snapshot_restore", "reference_bot", "json_frames", "describe")
COMMON_FAULTS = ("nondeterministic", "json_mismatch", "snapshot")
_MASK = (1 << 64) - 1


def rand(g, n: int) -> int:
    """A uniform integer in [0, n) from the game's splitmix64 state `g.rng`."""
    s = (g.rng + 0x9E3779B97F4A7C15) & _MASK
    g.rng = s
    z = ((s ^ (s >> 30)) * 0xBF58476D1CE4E5B9) & _MASK
    z = ((z ^ (z >> 27)) * 0x94D049BB133111EB) & _MASK
    return (z ^ (z >> 31)) % n


class PySimulator:
    """The section 5.1 interface. Game-level errors end the game with status -1 (P7); misuse raises."""

    NAME = "pysim"
    FAULTS: tuple[str, ...] = ()

    @staticmethod
    def schema_dict(capabilities=ALL_CAPABILITIES) -> dict:
        raise NotImplementedError

    def __init__(self, n_envs: int, options: str = "{}"):
        opts = json.loads(options or "{}")
        unknown = set(opts) - {"capabilities", "fault"}
        if unknown:
            raise ValueError(f"{self.NAME}: unknown options {sorted(unknown)}")
        caps = tuple(opts.get("capabilities", ALL_CAPABILITIES))
        if any(c not in ALL_CAPABILITIES for c in caps):
            raise ValueError(f"{self.NAME}: unknown capabilities in {caps}")
        faults = COMMON_FAULTS + self.FAULTS
        self.fault = opts.get("fault")
        if self.fault is not None and self.fault not in faults:
            raise ValueError(f"{self.NAME}: unknown fault {self.fault!r}; known: {faults}")
        self.n_envs = int(n_envs)
        self._schema_json = json.dumps(self.schema_dict(caps))
        self._schema = Schema.from_json(self._schema_json)
        self.games: list = [None] * self.n_envs
        self.errors: list[str | None] = [None] * self.n_envs
        self._snaps: dict[int, object] = {}
        self._next_handle = 1
        self._resets = 0
        self._scratch = allocate_buffers(self._schema, self.n_envs)

    # ---- hooks (see the module docstring) ----
    def check_settings(self, settings: dict) -> dict:
        if settings:
            raise ValueError(f"{self.NAME}: unknown settings {sorted(settings)}")
        return settings

    def new_game(self, seed: int, settings: dict):
        raise NotImplementedError

    def apply(self, g, a: int) -> None:
        raise NotImplementedError

    def outcome(self, g, scores: np.ndarray, scalars: np.ndarray) -> None:
        raise NotImplementedError

    def encode_rows(self, rows: list, bufs: dict) -> None:
        raise NotImplementedError

    def reference(self, g) -> int:
        raise NotImplementedError

    def describe_game(self, g) -> str:
        raise NotImplementedError

    # ---- argument checks ----
    def _ids(self, env_ids) -> list[int]:
        if not isinstance(env_ids, np.ndarray) or env_ids.dtype != np.int32 or env_ids.ndim != 1:
            raise TypeError("env_ids must be a 1-D int32 numpy array")
        ids = env_ids.tolist()
        for e in ids:
            if not 0 <= e < self.n_envs:
                raise ValueError(f"env id {e} out of range [0, {self.n_envs})")
        return ids

    @staticmethod
    def _arr(a, dtype, shape: tuple, name: str) -> np.ndarray:
        if not isinstance(a, np.ndarray) or a.dtype != dtype or a.shape != shape or not a.flags.c_contiguous:
            raise TypeError(f"{name} must be a C-contiguous {np.dtype(dtype).name} array of shape {shape}")
        return a

    def _env(self, env_id: int) -> int:
        if not 0 <= env_id < self.n_envs:
            raise ValueError(f"env id {env_id} out of range [0, {self.n_envs})")
        return env_id

    def _fail(self, e: int, msg: str) -> None:
        self.errors[e] = msg
        g = self.games[e]
        if g is not None:
            g.done, g.status, g.acts = True, -1, []

    # ---- calls ----
    def schema(self) -> str:
        return self._schema_json

    def reset_many(self, env_ids, seeds, settings: str = "{}") -> None:
        ids = self._ids(env_ids)
        seeds = self._arr(seeds, np.uint64, (len(ids),), "seeds").tolist()
        s = self.check_settings(json.loads(settings or "{}"))
        for e, seed in zip(ids, seeds):
            if self.fault == "nondeterministic":
                self._resets += 1
                seed ^= self._resets
            self.games[e] = self.new_game(seed & _MASK, s)
            self.errors[e] = None

    def step_many(self, env_ids, actions, done, status, scores, scalars) -> None:
        ids = self._ids(env_ids)
        n, sc = len(ids), self._schema
        P, K = sc.max_players, len(sc.outcome_scalars)
        acts = self._arr(actions, np.int32, (n,), "actions").tolist()
        self._arr(done, np.uint8, (n,), "done")
        self._arr(status, np.int8, (n,), "status")
        self._arr(scores, np.float32, (n, P), "scores")
        self._arr(scalars, np.float32, (n, P, K), "scalars")
        for r, (e, a) in enumerate(zip(ids, acts)):
            g = self.games[e]
            scores[r] = 0.0
            scalars[r] = 0.0
            if g is None:
                self.errors[e] = "step before reset"
                done[r], status[r] = 1, -1
                continue
            if g.done:
                self._fail(e, "step on a finished game")
            elif not 0 <= a < len(g.acts):
                self._fail(e, f"invalid action {a} ({len(g.acts)} legal)")
            else:
                try:
                    self.apply(g, a)
                except Exception as ex:  # a rules bug ends this game only (P7)
                    self._fail(e, f"{type(ex).__name__}: {ex}")
            done[r], status[r] = g.done, g.status
            if g.done and g.status == 0:
                self.outcome(g, scores[r], scalars[r])

    def encode_into(self, env_ids, buffers) -> None:
        ids = self._ids(env_ids)
        b = buffers
        live = []
        for r, e in enumerate(ids):
            g = self.games[e]
            if g is None or g.done:
                b["to_play"][r] = 0
                for t in self._schema.entity_types:
                    b[f"{t.name}.count"][r] = 0
                b["actions.count"][r] = 0
            else:
                live.append((r, g))
        if live:
            self.encode_rows(live, b)

    def encode_frames(self, env_ids) -> bytes:
        n = len(self._ids(env_ids))
        self.encode_into(env_ids, self._scratch)
        return _encode_frames(self._schema, self._scratch, range(n))

    def encode_json(self, env_ids) -> str:
        n = len(self._ids(env_ids))
        self.encode_into(env_ids, self._scratch)
        frames = [frame_to_json(self._schema, self._scratch, r) for r in range(n)]
        if self.fault == "json_mismatch":
            first = self._schema.entity_types[0].name
            for f in frames:
                for row in f["entities"][first]["fields"][:1]:
                    row[0] += 1.0
        return json.dumps(frames)

    def last_error(self, env_id: int) -> str | None:
        return self.errors[self._env(env_id)]

    def snapshot_many(self, env_ids, handles) -> None:
        ids = self._ids(env_ids)
        self._arr(handles, np.uint64, (len(ids),), "handles")
        for r, e in enumerate(ids):
            g = self.games[e]
            if g is None:
                raise ValueError(f"snapshot of env {e} before reset")
            self._snaps[self._next_handle] = g.copy()
            handles[r] = self._next_handle
            self._next_handle += 1

    def restore_many(self, env_ids, handles) -> None:
        ids = self._ids(env_ids)
        hs = self._arr(handles, np.uint64, (len(ids),), "handles").tolist()
        for e, h in zip(ids, hs):
            if h not in self._snaps:
                raise ValueError(f"unknown snapshot handle {h}")
            g = self._snaps[h].copy()
            if self.fault == "snapshot" and self.games[e] is not None:
                g.rng = self.games[e].rng
            self.games[e] = g
            self.errors[e] = None

    def release_many(self, handles) -> None:
        if not isinstance(handles, np.ndarray) or handles.dtype != np.uint64:
            raise TypeError("handles must be a uint64 numpy array")
        for h in handles.tolist():
            if self._snaps.pop(h, None) is None:
                raise ValueError(f"unknown snapshot handle {h}")

    def reference_actions(self, env_ids, out) -> None:
        ids = self._ids(env_ids)
        self._arr(out, np.int32, (len(ids),), "out")
        for r, e in enumerate(ids):
            g = self.games[e]
            out[r] = self.reference(g) if g is not None and not g.done else 0

    def describe(self, env_id: int) -> str:
        g = self.games[self._env(env_id)]
        if g is None:
            return "(not started)"
        if g.status == -1:
            return f"error: {self.errors[env_id]}"
        return self.describe_game(g)
