# Adapted from AlphaDefect (https://github.com/hmty-CHEN/AlphaDefect-Public, MIT, (c) 2026 Qiyue Chen), python/sts2rl/actor.py at 51b6ccb.
"""Actor processes (PRD T2, S1, S2): many games per process, batched inference, one trajectory per seat.

An actor owns a `VecSim` with `train.envs_per_actor` games and a `PolicyValueNet` on `train.actor_device`.
Every step each game is at a decision point of one seat (`to_play`). The actor sorts the games by who plays
that seat (selfplay.py): the current policy, a past snapshot (one network per snapshot version) or the
simulator's reference bot; packs the frames of each network's games at once (`pack_rows`), runs each
network once on its batch (bf16 autocast when `model.bf16`), samples the actions, asks the simulator for
the reference bot's, and steps every game together. A game that ends is reset at once with the next
training seed, freshly sampled `[settings.train]` and a new assignment of its seats. A single-player game
has one seat, always the current policy, so every game is one batch for the current network.

Only the current policy's decisions are kept: one `PackedFrames` per step (those games' rows, tagged with
the game id and seat), gathered per trajectory piece (one game, one seat, a range of steps) only when it is
sent. Trajectories go to the learner as a `TrajBatch` (rollout.py) with per step the behaviour
log-probability, the value estimate and the policy version that chose the action, and per trajectory the
seat's score and outcome scalars. With `train.segment_steps` > 0 a seat's trajectory is sent in segments
while its game goes on: when a seat makes a decision and has `segment_steps` unsent decisions before it,
those become a cut segment, bootstrapped from this decision (its value and frame), which starts the next
segment; the game's end sends each seat's rest. So every piece has at most `segment_steps` steps, and a step
waits for at most that many of its seat's decisions before it is sent. A seat's first segment in a game is
cut after a random 1 .. `segment_steps` decisions, so games that start together (all of them, at first)
do not cut together: actors send a steady stream of small messages instead of one big one every
`segment_steps` steps, which would sit in the queues to the learner and go stale.
Games that end in a simulator error (P7) or exceed `train.max_game_steps` are discarded (every seat) and
only counted (with the error message); segments already sent of such a game stay with the learner (real
transitions, bootstrapped from the value estimate; the forged ending is never sent), as in AlphaDefect.

Weights: the learner publishes `{"version", "state", "ema", "pool"}` to a file (atomically); the actor
checks the file between steps and loads a new version when there is one, so collection never waits for the
learner. `pool` lists the snapshot versions; their weights are files in `pool/` next to the weights file.
Seeds come in disjoint blocks from a queue the learner (or the bridge) fills.
"""
from __future__ import annotations

import os
import queue
import signal
import sys
import time
import traceback
from collections import deque
from dataclasses import dataclass
from pathlib import Path
from typing import Any, Callable

import numpy as np
import torch

from ..config import Config
from ..hints.lookahead import STAT_KEYS as HINT_STAT_KEYS
from ..model.batch import PackedFrames, concat, pack_rows, select
from ..model.inputs import InputSpec
from ..model.net import PolicyValueNet, sample
from ..schema import allocate_buffers
from ..sim import VecSim, sample_settings
from .rollout import OPP_CURRENT, OPP_REFERENCE, OPP_SNAPSHOT, TrajBatch
from .selfplay import CURRENT, REFERENCE, SNAPSHOT, PoolNets, assign_seats

WEIGHTS_FORMAT = "alphaarena.weights"
FLUSH_SECONDS = 1.0             # send segments and finished games at least this often
MAX_ERROR_MESSAGES = 20         # error messages per message to the learner
_OPP_BIT = np.array([OPP_CURRENT, OPP_SNAPSHOT, OPP_REFERENCE], np.int8)


# ---- weights ------------------------------------------------------------------------------------

def publish_weights(path: str | os.PathLike, version: int, state: dict[str, torch.Tensor],
                    ema: dict[str, torch.Tensor] | None = None, extra: dict | None = None) -> None:
    """Write the weights file actors and evaluators read (atomically: a temporary file, then rename)."""
    blob = {"format": WEIGHTS_FORMAT, "version": int(version),
            "state": {k: v.detach().cpu() for k, v in state.items()},
            "ema": None if ema is None else {k: v.detach().cpu() for k, v in ema.items()}, **(extra or {})}
    tmp = f"{os.fspath(path)}.tmp{os.getpid()}"
    torch.save(blob, tmp)
    os.replace(tmp, path)


def read_weights(path: str | os.PathLike) -> dict:
    blob = torch.load(path, map_location="cpu", weights_only=True, mmap=True)
    if not isinstance(blob, dict) or blob.get("format") != WEIGHTS_FORMAT:
        raise ValueError(f"{path}: not an AlphaArena weights file")
    return blob


class WeightsWatcher:
    """Loads newly published weights into `net` between steps (a stat() per poll; a load only on change).
    `pool` is the snapshot versions listed with the latest weights."""

    def __init__(self, path: str | os.PathLike, net: torch.nn.Module, use_ema: bool = False):
        self.path, self.net, self.use_ema = os.fspath(path), net, use_ema
        self.version = -1
        self.pool: list[int] = []
        self._mtime = None
        self.loads = 0
        self.load_seconds = 0.0

    def poll(self) -> bool:
        """Load the file if it changed; True if a new version was loaded. Never raises for a missing or
        half-replaced file (it is tried again on the next poll)."""
        try:
            st = os.stat(self.path)
            m = (st.st_mtime_ns, st.st_ino, st.st_size)      # each publish is a new file (os.replace)
        except OSError:
            return False
        if m == self._mtime:
            return False
        t0 = time.perf_counter()
        try:
            blob = read_weights(self.path)
        except Exception:
            return False
        self._mtime = m
        v = int(blob["version"])
        self.pool = [int(x) for x in blob.get("pool") or []]
        if v == self.version:
            return False
        state = blob["ema"] if self.use_ema and blob.get("ema") else blob["state"]
        self.net.load_state_dict(state)
        self.version = v
        self.loads += 1
        self.load_seconds += time.perf_counter() - t0
        return True

    def wait(self, stop: Callable[[], bool], timeout: float = 600.0, interval: float = 0.05) -> bool:
        """Block until a first version is loaded (True), `stop()` is true or the timeout passes (False)."""
        t_end = time.time() + timeout
        while not stop() and time.time() < t_end:
            if self.poll() or self.version >= 0:
                return True
            time.sleep(interval)
        return self.version >= 0


# ---- seeds --------------------------------------------------------------------------------------

class SeedSource:
    """Training seeds from blocks `(start, count)` handed out by the learner (disjoint across actors).
    `get_block()` returns the next block (it may block); `take(n)` returns n seeds."""

    def __init__(self, get_block: Callable[[], tuple[int, int]]):
        self.get_block = get_block
        self.blocks: deque[list[int]] = deque()       # [next, end)

    @classmethod
    def from_queue(cls, q, stop: Callable[[], bool] = lambda: False, timeout: float = 600.0) -> "SeedSource":
        def get():
            t_end = time.time() + timeout
            while True:
                try:
                    return q.get(timeout=0.5)
                except queue.Empty:
                    if stop() or time.time() > t_end:
                        raise TimeoutError("no training seeds from the learner")
        return cls(get)

    @classmethod
    def counter(cls, start: int, block: int = 1024) -> "SeedSource":
        """In-process: consecutive blocks from `start` (tests, single-process use)."""
        nxt = [int(start)]

        def get():
            s = nxt[0]
            nxt[0] += block
            return s, block
        return cls(get)

    def take(self, n: int) -> np.ndarray:
        out = np.empty(n, np.uint64)
        i = 0
        while i < n:
            if not self.blocks:
                s, c = self.get_block()
                self.blocks.append([int(s), int(s) + int(c)])
            b = self.blocks[0]
            k = min(n - i, b[1] - b[0])
            out[i:i + k] = np.arange(b[0], b[0] + k, dtype=np.uint64)
            b[0] += k
            i += k
            if b[0] >= b[1]:
                self.blocks.popleft()
        return out


def game_settings(spec: dict | None, salt: int, seed: int) -> dict:
    """The settings of the game with this seed: values fixed in `spec` as given, lists sampled with an RNG
    derived from (salt, seed), so a seed always gets the same settings."""
    if not spec or not any(isinstance(v, (list, tuple)) for v in spec.values()):
        return dict(spec or {})
    return sample_settings(spec, np.random.default_rng((int(salt) & 0xFFFFFFFF, int(seed))))


# ---- the actor's games --------------------------------------------------------------------------

@dataclass
class _Chunk:
    """The current policy's decisions at one step: row j belongs to game gid[j], seat seat[j]."""
    frames: PackedFrames | None
    gid: np.ndarray                         # int64 [m]
    seat: np.ndarray                        # int32 [m]
    action: np.ndarray                      # int32 [m]
    logp: np.ndarray                        # float32 [m]
    value: np.ndarray                       # float32 [m]
    version: int


@dataclass
class _Done:
    """A finished game: each seat of the current policy sends its decisions from step seg_from[s] to the end."""
    gid: int
    start: int                              # step index of the game's first decision
    end: int                                # step index of its last decision (inclusive)
    scores: np.ndarray                      # float32 [players]
    scalars: np.ndarray                     # float32 [players, K]
    seed: int
    settings: dict
    players: int
    kinds: np.ndarray                       # int8 [players]: who played each seat (selfplay.CURRENT, ...)
    seg_from: np.ndarray                    # int64 [players] step of each seat's first unsent decision (or `start`)
    sent: np.ndarray                        # int64 [players] each seat's decisions already sent in segments
    unsent: np.ndarray                      # int64 [players] each seat's decisions not sent yet


@dataclass
class _Cut:
    """A segment cut while its game goes on: one seat's decisions at steps a .. b-1 (`n` of them, the first
    being the seat's decision number `t0`), bootstrapped from its next decision at step b (value `boot`)."""
    gid: int
    seat: int
    a: int
    b: int
    t0: int
    n: int
    boot: float
    seed: int
    settings: dict
    players: int
    opp: int


_EMPTY_I = np.zeros(0, np.int64)


def _opp_bits(kinds: np.ndarray, seat: int) -> int:
    """What played the other seats of a game (rollout.OPP_* bits; 0 when there are none)."""
    others = np.delete(kinds, seat)
    return int(np.bitwise_or.reduce(_OPP_BIT[others])) if len(others) else 0


class ActorCore:
    """The games of one actor, stepped together; usable in-process (tests) or inside `run_actor`.

    `step()` advances every game by one decision. `take()` returns the trajectory pieces ready so far (the
    segments cut since the last call and the rest of every game finished since) as a `TrajBatch`, plus an
    info dict with counters since the previous `take()` (steps, games, segments, errors, discarded games,
    timing, and with a hint provider its cost: the differences of `provider.stats()` under the same names,
    `hint_seconds`, `hint_calls`, `hint_decisions`, `hint_frames`, `hint_skipped`, `hint_lookaheads`,
    `hint_sim_steps`, `hint_rounds`, `hint_errors`). `pool` (multiplayer) holds the snapshot networks."""

    def __init__(self, cfg: Config, sim: VecSim, net: PolicyValueNet, spec: InputSpec, seeds: SeedSource, *,
                 rank: int = 0, device: torch.device | str = "cpu", provider=None, version: int = 0,
                 pool: PoolNets | None = None, sync: list[int] | None = None):
        from ..hints import compute_hints
        self._hints = compute_hints
        self.cfg, self.sim, self.net, self.spec, self.seeds = cfg, sim, net, spec, seeds
        self.rank, self.device, self.provider, self.pool = rank, torch.device(device), provider, pool
        self.version = version
        self.n = sim.n_envs
        self.multiplayer = sim.schema.multiplayer
        self.max_game_steps = int(cfg.train.max_game_steps) or 0
        self.segment_steps = max(0, int(cfg.train.segment_steps))
        self.settings_spec = cfg.settings.get("train", {})
        self.salt = int(cfg.train.seed)
        gseed = (int(cfg.train.seed) * 1_000_003 + 7919 * (rank + 1)) & 0x7FFFFFFF
        self.gen = torch.Generator(device=self.device).manual_seed(gseed)
        self.rng = np.random.default_rng((int(cfg.train.seed) & 0xFFFFFFFF, int(rank) & 0xFFFFFFFF, 0x5E47))
        self.scratch = allocate_buffers(sim.schema, self.n)
        self.chunks: deque[_Chunk] = deque()
        self.first_step = 0                 # step index of chunks[0]
        self.steps = 0                      # steps taken so far (= index of the next chunk)
        self.next_gid = 0
        self.gid = np.zeros(self.n, np.int64)
        self.start = np.zeros(self.n, np.int64)
        P = max(1, int(sim.max_players))
        self.kind = np.zeros((self.n, P), np.int8)
        self.live = np.zeros((self.n, P), bool)              # seats of the current policy in each running game
        self.seat_n = np.zeros((self.n, P), np.int64)        # their decisions so far
        self.sent_n = np.zeros((self.n, P), np.int64)        # ... of which sent in segments
        self.seg_from = np.zeros((self.n, P), np.int64)      # step of each seat's first unsent decision (or game start)
        self.seg_cap = np.zeros((self.n, P), np.int64)       # decisions in each seat's current segment before it is cut
        self.seg_rng = np.random.default_rng((int(cfg.train.seed) & 0xFFFFFFFF, int(rank) & 0xFFFFFFFF, 0x5E6))
        self.snap = np.full(self.n, -1, np.int64)            # snapshot version a game's snapshot seats play
        self.ep_seed = np.zeros(self.n, np.uint64)
        self.ep_settings: list[dict] = [{} for _ in range(self.n)]
        self.done: list[_Done] = []                          # games finished since the last take()
        self.cuts: list[_Cut] = []                           # segments cut since the last take()
        self.pending_steps = 0                               # steps in `done` and `cuts`
        self._hint_prev = dict(provider.stats()) if provider is not None else None   # provider counters at the last take()
        self._zero_info()
        if pool is not None and sync is not None:
            pool.sync(sync)
            pool.rotate(self.rng)
        self._reset(sim.all_ids)
        sim.observe(sim.all_ids)

    def new_weights(self, version: int, pool_versions: list[int] | None = None) -> None:
        """Newly published weights (already loaded into `net`): their version for the next steps, and the
        snapshot pool they list (load new snapshots, draw the active one again)."""
        self.version = int(version)
        if self.pool is not None:
            self.pool.sync(pool_versions or [], self.snap[self.snap >= 0].tolist())
            self.pool.rotate(self.rng)

    def _zero_info(self) -> None:
        self.info: dict[str, Any] = {"steps": 0, "policy_steps": 0, "games": 0, "segments": 0, "errors": 0,
                                     "truncated": 0, "discarded_steps": 0, "error_messages": [], "t_model": 0.0,
                                     "t_sim": 0.0,
                                     "t_pack": 0.0, "t_hints": 0.0, "t_send": 0.0, "t_opponents": 0.0}

    def _reset(self, ids: np.ndarray) -> None:
        seeds = self.seeds.take(len(ids))
        settings = [game_settings(self.settings_spec, self.salt, int(s)) for s in seeds]
        self.sim.reset(ids, seeds, settings)
        self.start[ids] = self.steps
        self.seat_n[ids] = 0
        self.sent_n[ids] = 0
        self.seg_from[ids] = self.steps
        if self.segment_steps:          # a random first segment per seat: games that start together cut apart
            self.seg_cap[ids] = self.seg_rng.integers(1, self.segment_steps + 1, size=self.seg_cap[ids].shape)
        self.ep_seed[ids] = seeds
        self.gid[ids] = self.next_gid + np.arange(len(ids))
        self.next_gid += len(ids)
        for e, st in zip(ids.tolist(), settings):
            self.ep_settings[e] = st
        if self.multiplayer:
            sp = self.cfg.selfplay
            have = self.pool is not None and bool(self.pool.pool)
            for e in ids.tolist():
                p = int(self.sim.players[e])
                k = assign_seats(p, sp, self.rng, have)
                v = self.pool.pick() if have and (k == SNAPSHOT).any() else -1
                if v < 0:
                    k[k == SNAPSHOT] = CURRENT
                self.kind[e] = CURRENT
                self.kind[e, :p] = k
                self.live[e] = False
                self.live[e, :p] = k == CURRENT
                self.snap[e] = v
        else:
            self.live[ids, 0] = True

    def _choose(self, net: PolicyValueNet, rows: np.ndarray, keep: bool):
        """Run `net` on the frames of `rows` (sim.bufs rows = env ids) and sample an action for each.
        Returns (actions, packed frames, log-probs, values); the last three only when `keep`."""
        bufs = self.sim.bufs
        t0 = time.perf_counter()
        extra = self._hints(self.provider, self.sim, rows.astype(np.int32), bufs, rows)
        t1 = time.perf_counter()
        packed = pack_rows(self.spec, bufs, rows, extra)
        batch = net.make_batch(packed, self.device)
        t2 = time.perf_counter()
        logits, value = net(batch)
        choice, logp = sample(logits, batch, generator=self.gen)
        act = choice.to("cpu", torch.int32).numpy()
        if (act < 0).any():
            raise RuntimeError(f"env(s) {rows[act < 0][:5].tolist()} have no legal action at a decision point")
        if not keep:                        # an opponent: its time counts in t_opponents
            return act, None, None, None
        out = act, packed, logp.float().cpu().numpy(), value.float().cpu().numpy()
        inf = self.info
        inf["t_hints"] += t1 - t0
        inf["t_pack"] += t2 - t1
        inf["t_model"] += time.perf_counter() - t2
        return out

    @torch.no_grad()
    def step(self) -> None:
        sim, ids, n = self.sim, self.sim.all_ids, self.n
        bufs = sim.bufs
        inf = self.info
        step = self.steps
        act = np.zeros(n, np.int32)
        if self.multiplayer:
            tp = bufs["to_play"][:n].astype(np.int64)
            k = self.kind[ids, np.clip(tp, 0, self.kind.shape[1] - 1)]
            cur = np.flatnonzero(k == CURRENT)
        else:
            tp = np.zeros(n, np.int64)
            k = None
            cur = ids.astype(np.int64)
        if len(cur):
            a, packed, logp, value = self._choose(self.net, cur, True)
            act[cur] = a
            seat = tp[cur]
            chunk = _Chunk(packed, self.gid[cur], seat.astype(np.int32), a, logp, value, int(self.version))
            self.seat_n[cur, seat] += 1
            if self.segment_steps:
                full = self.seat_n[cur, seat] - 1 - self.sent_n[cur, seat] >= self.seg_cap[cur, seat]
                if full.any():
                    self._cut(cur[full], seat[full], value[full], step)
        else:
            chunk = _Chunk(None, _EMPTY_I, np.zeros(0, np.int32), np.zeros(0, np.int32), np.zeros(0, np.float32),
                           np.zeros(0, np.float32), int(self.version))
        if k is not None and len(cur) < n:
            t0 = time.perf_counter()
            snap = np.flatnonzero(k == SNAPSHOT)
            for v in np.unique(self.snap[snap]).tolist():
                rows = snap[self.snap[snap] == v]
                act[rows] = self._choose(self.pool.nets[v], rows, False)[0]
            ref = np.flatnonzero(k == REFERENCE)
            if len(ref):
                act[ref] = sim.reference_actions(ref.astype(np.int32))
            inf["t_opponents"] += time.perf_counter() - t0
        self.chunks.append(chunk)
        self.steps += 1
        t3 = time.perf_counter()
        res, _ = sim.step_observe(ids, act)
        inf["t_sim"] += time.perf_counter() - t3
        inf["steps"] += n
        inf["policy_steps"] += len(cur)
        length = self.steps - self.start
        err = res.error
        trunc = ~res.done & (length >= self.max_game_steps) if self.max_game_steps > 0 else np.zeros(n, bool)
        ended = res.done | trunc
        if not ended.any():
            return
        msgs = dict(res.errors)
        for e in np.flatnonzero(ended).tolist():
            unsent = self.seat_n[e] - self.sent_n[e]
            if err[e] or trunc[e]:
                inf["errors" if err[e] else "truncated"] += 1
                inf["discarded_steps"] += int(unsent.sum())
                if err[e] and len(inf["error_messages"]) < MAX_ERROR_MESSAGES:
                    inf["error_messages"].append({"rank": self.rank, "seed": int(self.ep_seed[e]),
                                                  "settings": self.ep_settings[e], "step": int(length[e]),
                                                  "message": str(msgs.get(e, "unknown error"))[:500]})
                continue
            p = int(sim.players[e]) if self.multiplayer else 1
            self.done.append(_Done(int(self.gid[e]), int(self.start[e]), step, res.scores[e, :p].copy(),
                                   res.scalars[e, :p].copy(), int(self.ep_seed[e]), self.ep_settings[e], p,
                                   self.kind[e, :p].copy(), self.seg_from[e, :p].copy(), self.sent_n[e, :p].copy(),
                                   unsent[:p].copy()))
            self.pending_steps += int(unsent.sum())
        ids_end = np.flatnonzero(ended).astype(np.int32)
        self._reset(ids_end)
        sim.observe(ids_end, self.scratch)
        kk = len(ids_end)
        for name, a in bufs.items():
            a[ids_end] = self.scratch[name][:kk]
        if self.pool is not None:
            self.pool.collect(self.snap[self.snap >= 0].tolist())
        self._release()

    def _cut(self, envs: np.ndarray, seats: np.ndarray, values: np.ndarray, step: int) -> None:
        """Cut the unsent decisions of these seats before this step's decision (theirs, with these values) into
        segments; this decision starts each seat's next segment."""
        for e, s, v in zip(envs.tolist(), seats.tolist(), values.tolist()):
            k = int(self.seat_n[e, s] - 1 - self.sent_n[e, s])
            p = int(self.sim.players[e]) if self.multiplayer else 1
            self.cuts.append(_Cut(int(self.gid[e]), s, int(self.seg_from[e, s]), step, int(self.sent_n[e, s]), k,
                                  float(v), int(self.ep_seed[e]), self.ep_settings[e], p,
                                  _opp_bits(self.kind[e, :p], s)))
            self.sent_n[e, s] += k
            self.seg_from[e, s] = step
            self.seg_cap[e, s] = self.segment_steps
            self.pending_steps += k

    def _release(self) -> None:
        """Drop step chunks no unsent decision (or bootstrap frame) needs any more."""
        need = int(self.seg_from[self.live].min()) if self.live.any() else self.steps
        for d in self.done:
            need = min(need, int(d.seg_from.min()))
        for c in self.cuts:
            need = min(need, c.a)
        while self.chunks and self.first_step < need:
            self.chunks.popleft()
            self.first_step += 1

    def _empty_frames(self) -> PackedFrames:
        rows = np.zeros(0, np.int64)
        L = self.spec.n_extra_action_fields
        extra = np.zeros((0, self.spec.max_actions, L), np.float32) if L else None
        return pack_rows(self.spec, self.sim.bufs, rows, extra)

    def take(self) -> tuple[TrajBatch | None, dict]:
        """The trajectory pieces ready since the last call (None if there are none) and the counters since
        then: first the segments cut while their games went on (in the order they were cut), then one piece
        per (finished game, seat of the current policy), in game order then seat order."""
        info = self.info
        info["games"] = len(self.done)
        info["segments"] = len(self.cuts)
        info["v_send"] = int(self.version)
        if self._hint_prev is not None:      # the hint provider's cost since the last take() (same names as stats())
            cur = dict(self.provider.stats())
            for k in HINT_STAT_KEYS:
                info[k] = cur.get(k, 0) - self._hint_prev.get(k, 0)
            self._hint_prev = cur
        self._zero_info()
        if not self.done and not self.cuts:
            return None, info
        done, self.done = self.done, []
        cuts, self.cuts = self.cuts, []
        self.pending_steps = 0
        K = len(self.sim.schema.outcome_scalars)
        fin = [(d, s) for d in done for s in np.flatnonzero(d.kinds == CURRENT).tolist()]
        C, T = len(cuts), len(cuts) + len(fin)
        gid = np.array([c.gid for c in cuts] + [d.gid for d, _ in fin], np.int64)
        seat = np.array([c.seat for c in cuts] + [s for _, s in fin], np.int64)
        a = np.array([c.a for c in cuts] + [int(d.seg_from[s]) for d, s in fin], np.int64)
        b = np.array([c.b for c in cuts] + [d.end + 1 for d, _ in fin], np.int64)
        n = np.array([c.n for c in cuts] + [int(d.unsent[s]) for d, s in fin], np.int64)
        score, scalars = np.zeros(T, np.float32), np.zeros((T, K), np.float32)
        for t, (d, s) in enumerate(fin, C):
            score[t], scalars[t] = d.scores[s], d.scalars[s]
        # match every kept row of the step chunks to its piece: key (game, seat), then the piece whose step
        # range [a, b) holds the row's step (pieces of one key never overlap); a cut's bootstrap row is
        # the one of its key at step b
        P = self.kind.shape[1]
        g0 = int(gid.min())
        key = (gid - g0) * P + seat
        has = n > 0
        lo = int(a[has].min()) if has.any() else self.steps
        hi = max(int(b[has].max()) - 1 if has.any() else lo - 1, max((c.b for c in cuts), default=lo - 1))
        span = hi - lo + 2
        by = np.flatnonzero(has)[np.lexsort((a[has], key[has]))]
        ka, kk, kb = key[by] * span + (a[by] - lo), key[by], b[by]
        bb = np.argsort(key[:C] * span + (b[:C] - lo))
        kboot = (key[:C] * span + (b[:C] - lo))[bb]
        chunks = list(self.chunks)          # (a deque is slow to index in the middle)
        parts, t_all, s_all, act, lp, val, ver = [], [], [], [], [], [], []
        bparts, bt = [], []
        for step in range(lo, hi + 1):
            c = chunks[step - self.first_step]
            if c.frames is None or not len(c.gid):
                continue
            kr = (c.gid - g0) * P + c.seat
            cr = kr * span + (step - lo)
            if len(ka):
                pos = np.searchsorted(ka, cr, "right") - 1
                pc = np.maximum(pos, 0)
                hit = (pos >= 0) & (kk[pc] == kr) & (step < kb[pc])
                if hit.any():
                    rows = np.flatnonzero(hit)
                    parts.append(select(c.frames, rows))
                    t_all.append(by[pc[rows]])
                    s_all.append(np.full(len(rows), step, np.int64))
                    act.append(c.action[rows])
                    lp.append(c.logp[rows])
                    val.append(c.value[rows])
                    ver.append(np.full(len(rows), c.version, np.int32))
            if C:
                pos = np.minimum(np.searchsorted(kboot, cr), C - 1)
                hit = kboot[pos] == cr
                if hit.any():
                    rows = np.flatnonzero(hit)
                    bparts.append(select(c.frames, rows))
                    bt.append(bb[pos[rows]])
        cat = np.concatenate
        if parts:
            t_all, s_all = cat(t_all), cat(s_all)
            order = np.lexsort((s_all, t_all))
            frames = select(concat(parts), order)
            ep_len = np.bincount(t_all, minlength=T).astype(np.int32)
            action, logp, value, version = (cat(act)[order].astype(np.int32), cat(lp)[order].astype(np.float32),
                                            cat(val)[order].astype(np.float32), cat(ver)[order])
        else:
            frames = self._empty_frames()
            ep_len = np.zeros(T, np.int32)
            action, version = np.zeros(0, np.int32), np.zeros(0, np.int32)
            logp, value = np.zeros(0, np.float32), np.zeros(0, np.float32)
        next_frames = None
        if C:
            bt = cat(bt) if bt else _EMPTY_I
            if not np.array_equal(np.sort(bt), np.arange(C)):
                raise RuntimeError("actor: a cut segment's bootstrap frame is missing")
            next_frames = select(concat(bparts), np.argsort(bt))
        if not np.array_equal(ep_len, n):
            raise RuntimeError("actor: the steps gathered for a trajectory do not match its decisions")
        batch = TrajBatch(
            frames=frames, ep_len=ep_len, action=action, logp=logp, value=value, version=version,
            score=score, scalars=scalars,
            seed=np.array([c.seed for c in cuts] + [d.seed for d, _ in fin], np.int64),
            settings=[c.settings for c in cuts] + [d.settings for d, _ in fin], seat=seat.astype(np.int32),
            players=np.array([c.players for c in cuts] + [d.players for d, _ in fin], np.int32),
            opp=np.array([c.opp for c in cuts] + [_opp_bits(d.kinds, s) for d, s in fin], np.int8),
            game=gid, rank=np.full(T, self.rank, np.int32),
            t0=np.array([c.t0 for c in cuts] + [int(d.sent[s]) for d, s in fin], np.int32),
            ended=np.arange(T) >= C, boot=np.array([c.boot for c in cuts] + [0.0] * len(fin), np.float32),
            next_frames=next_frames)
        self._release()
        return batch, info


# ---- the actor process --------------------------------------------------------------------------

def _put(q, item, stop: Callable[[], bool]) -> bool:
    """Put with backpressure (blocks while the queue is full) but give up when told to stop."""
    while True:
        try:
            q.put(item, timeout=0.5)
            return True
        except queue.Full:
            if stop():
                return False


def flush_steps(cfg: Config) -> int:
    """Steps (segments and finished games) an actor collects before sending them (a few messages per update)."""
    return int(min(4096, max(64, cfg.train.steps_per_update // 16)))


def actor_threads(n_actors: int, configured: int = 0, cuda: bool = False) -> int:
    """Torch intra-op threads for an actor process: `train.actor_threads` when set (> 0); otherwise 1 when
    the model runs on the GPU, and on the CPU half the CPUs shared among the actors, at most 4 each."""
    if configured > 0:
        return int(configured)
    if cuda:
        return 1
    return max(1, min(4, (os.cpu_count() or 2) // (2 * max(1, n_actors))))


def build_actor(cfg: Config, device: torch.device | str, n_envs: int):
    """(sim, provider, spec, net) for an actor or an evaluator process."""
    from ..hints import hint_fields, make_hint_provider, scratch_envs
    from ..sim import make_sim
    sim = make_sim(cfg, n_envs, scratch=scratch_envs(cfg, n_envs))
    try:
        provider = make_hint_provider(cfg, sim.schema)
        spec = InputSpec.build(sim.schema, cfg, extra_action_fields=hint_fields(provider))
        net = PolicyValueNet(spec, cfg.model).to(device).eval()
    except BaseException:
        sim.close()
        raise
    return sim, provider, spec, net


def make_pool(cfg: Config, spec: InputSpec, device: torch.device | str, weights_path: str | os.PathLike,
              multiplayer: bool) -> PoolNets | None:
    """The actor's snapshot networks (multiplayer games with a snapshot weight), loaded from `pool/` next to
    the weights file."""
    if not multiplayer or cfg.selfplay.snapshot <= 0:
        return None
    return PoolNets(lambda: PolicyValueNet(spec, cfg.model).to(device).eval(), Path(weights_path).parent / "pool")


def run_actor(rank: int, cfg: Config, weights_path: str, out_q, seed_q, stop_event, parent_pid: int | None = None) -> None:
    """Process entry point. Sends ("traj", rank, {"batch": TrajBatch | None, "info": {...}}) messages, or
    ("error", rank, traceback) before exiting on an exception."""
    signal.signal(signal.SIGINT, signal.SIG_IGN)        # the parent handles Ctrl-C and sets stop_event
    parent_pid = parent_pid or os.getppid()

    def stop() -> bool:
        """The learner asked to stop, or is gone (killed without setting the event: then a blocked put to its
        full queue, or a wait for weights or seeds, would otherwise keep this process alive forever)."""
        return stop_event.is_set() or os.getppid() != parent_pid

    sim = None
    try:
        from ..model.device import configure_backend, pick_device
        device = pick_device(cfg.train.actor_device)
        torch.set_num_threads(actor_threads(cfg.train.n_actors, cfg.train.actor_threads, device.type == "cuda"))
        configure_backend(device)
        sim, provider, spec, net = build_actor(cfg, device, cfg.train.envs_per_actor)
        pool = make_pool(cfg, spec, device, weights_path, sim.schema.multiplayer)
        watcher = WeightsWatcher(weights_path, net)
        if not watcher.wait(stop):
            return
        seeds = SeedSource.from_queue(seed_q, stop)
        core = ActorCore(cfg, sim, net, spec, seeds, rank=rank, device=device, provider=provider,
                         version=watcher.version, pool=pool, sync=watcher.pool)
        target = flush_steps(cfg)
        last = time.time()
        loads0 = 0.0
        n = 0
        while not stop():
            if watcher.poll():
                core.new_weights(watcher.version, watcher.pool)
            elif pool is not None and n % 64 == 0 and len(pool.pool) < len(watcher.pool):
                pool.sync(watcher.pool, core.snap[core.snap >= 0].tolist())     # a snapshot file that was late
            core.step()
            n += 1
            now = time.time()
            if core.pending_steps >= target or (now - last > FLUSH_SECONDS and (core.done or core.cuts)):
                batch, info = core.take()
                info["t_weights"] = watcher.load_seconds - loads0
                loads0 = watcher.load_seconds
                info["weights_loads"] = watcher.loads
                t0 = time.perf_counter()
                if not _put(out_q, ("traj", rank, {"batch": batch, "info": info, "t_send": time.time()}), stop):
                    break
                core.info["t_send"] += time.perf_counter() - t0
                last = time.time()
    except BaseException:
        if stop():
            return
        tb = traceback.format_exc()
        print(f"actor {rank} failed:\n{tb}", file=sys.stderr, flush=True)
        try:
            out_q.put(("error", rank, tb), timeout=30)
            time.sleep(1.0)                     # let the queue's feeder thread write it out
        except Exception:
            pass
        failed = True
    else:
        failed = False
    finally:
        if sim is not None:
            sim.close()
        try:
            out_q.cancel_join_thread()
        except Exception:
            pass
    if failed:
        sys.exit(1)                             # a non-zero exit code: the learner stops with an error
