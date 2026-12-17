# Adapted from AlphaDefect (https://github.com/hmty-CHEN/AlphaDefect-Public, MIT, (c) 2026 Qiyue Chen), python/sts2rl/train.py at 51b6ccb.
"""Trajectories, rewards and GAE (PRD T1, P6, P7, P8, S1, C1).

A **trajectory** is one seat's decisions in one game, in order (S1): in a multiplayer game every seat the
current policy plays gives one trajectory, and the other seats' moves are part of its environment. A
single-player game is the case of one seat, so its trajectory is the whole game.

Actors send trajectories as a `TrajBatch`: the packed frames of every decision point the current policy
took (one `PackedFrames`, the steps of each trajectory contiguous and in order), and per step the action
taken, the behaviour policy's log-probability and value estimate and the policy version that chose it; per
trajectory the seat, the game's seat count, the seat's score and outcome scalars, the seed, the settings and
what played the other seats. A seat that never got a decision has a trajectory of length 0 (it counts in
the statistics, not in learning). Games that end in a simulator error (status -1, P7) or run past
`train.max_game_steps` never get here: actors discard what they have not sent of them and only count it.

**Segments** (`train.segment_steps`). A long game would otherwise reach the learner only when it ends, by
which time its first steps were chosen by a policy too many versions old (`train.max_staleness`). So an
actor sends each seat's trajectory in pieces of at most `segment_steps` decisions while the game goes on:
a **cut** segment (`ended` False) is followed by the seat's next decision, whose behaviour value (`boot`)
and frame (`next_frames`, one row per cut segment) the segment carries; the last piece (`ended` True) ends
with the game and carries the seat's score and scalars. `t0` is a piece's first step within the seat's whole
trajectory. Rewards are the same per step as for the whole trajectory (the cut's next frame stands in for
s_{t+1}); GAE bootstraps at a cut from `boot` (`gae`), so a segment's advantages are the whole
trajectory's, truncated at the cut and completed by the value estimate there.

Rewards are computed by the learner from the frames (`RewardFn`), so actors need no reward config. For a
trajectory with decision points s_0 .. s_{T-1} (the seat's own frames, from its perspective), its actions
and its end s_T (an empty frame: the game is over):

    r_t = [t = T-1] * (loss + (win - loss) * score + sum_k w_k * scalar_k)       terminal reward + scalar terms
        + sum over `delta` field terms  w * (gamma * F(s_{t+1}) - F(s_t))         potential-based shaping
        + sum over `value` field terms  w * F(s_{t+1})                             per-step value

where score is the seat's own score (1 win, 0 loss, a share for a tie, so a shared win is rewarded in
proportion between `reward.loss` and `reward.win`), scalar_k the seat's own outcome scalars, F(s) the field
summed over the entities of its type in frame s, and F(s_T) = 0. Delta terms telescope: their discounted sum
over a trajectory is -F(s_0) whatever the policy does, so they change credit assignment but not which
policy is best (Ng et al., 1999). Value terms and scalar terms change the objective. In a cut segment the
terminal term is absent and s_{t+1} after its last step is the seat's next decision (`next_frames`).

`gae` computes generalized advantage estimates per trajectory with the stored behaviour values; the value
after the last step is 0 when the trajectory ended with its game and `boot` after a cut.
"""
from __future__ import annotations

from dataclasses import dataclass, field
from typing import Sequence

import numpy as np

from ..config import RewardConfig
from ..model.batch import PackedFrames, concat, select
from ..schema import Schema

# what played the other seats of a trajectory's game: a bit mask (0 = no other seats: single-player)
OPP_CURRENT, OPP_SNAPSHOT, OPP_REFERENCE = 1, 2, 4
_OPP_NAMES = ((OPP_CURRENT, "current"), (OPP_SNAPSHOT, "snapshot"), (OPP_REFERENCE, "reference"))


def opponent_label(mask: int) -> str:
    """"current", "snapshot", "reference", "current+reference", ... ("none" for single-player games)."""
    return "+".join(n for b, n in _OPP_NAMES if int(mask) & b) or "none"


def offsets(lengths: np.ndarray) -> np.ndarray:
    """[n + 1] int64 start offsets of consecutive segments with these lengths."""
    off = np.zeros(len(lengths) + 1, np.int64)
    np.cumsum(np.asarray(lengths, np.int64), out=off[1:])
    return off


@dataclass
class TrajBatch:
    """Trajectories (whole, or segments of them); the steps of trajectory i are rows off[i] .. off[i+1]-1
    (off = offsets(ep_len))."""
    frames: PackedFrames                    # [N] decision points
    ep_len: np.ndarray                      # int32 [E] steps per trajectory (0: the seat never acted)
    action: np.ndarray                      # int32 [N] index of the chosen action within its step
    logp: np.ndarray                        # float32 [N] behaviour log-probability of the chosen action
    value: np.ndarray                       # float32 [N] behaviour value estimate
    version: np.ndarray                     # int32 [N] policy version that chose the action
    score: np.ndarray                       # float32 [E] the seat's score: 1 win, 0 loss, a tie's share (0 if cut)
    scalars: np.ndarray                     # float32 [E, K] the seat's outcome scalars (schema order; 0 when cut)
    seed: np.ndarray                        # int64 [E]
    settings: list[dict] = field(default_factory=list)   # [E] settings the game was reset with
    seat: np.ndarray | None = None          # int32 [E] the seat (0 in single-player games)
    players: np.ndarray | None = None       # int32 [E] seats in the game
    opp: np.ndarray | None = None           # int8 [E] what played the other seats (OPP_* bits)
    game: np.ndarray | None = None          # int64 [E] game id, unique per actor (trajectories of one game share it)
    rank: np.ndarray | None = None          # int32 [E] actor that played the game
    t0: np.ndarray | None = None            # int32 [E] index of the first step within the seat's whole trajectory
    ended: np.ndarray | None = None         # bool [E] True: ends with its game; False: a segment cut while it went on
    boot: np.ndarray | None = None          # float32 [E] value after the last step: behaviour value at the seat's next
                                            #   decision for a cut segment, 0 when ended
    next_frames: PackedFrames | None = None  # the seat's next decision after each cut segment (in trajectory order)

    def __post_init__(self) -> None:
        e = len(self.ep_len)
        if self.seat is None:
            self.seat = np.zeros(e, np.int32)
        if self.players is None:
            self.players = np.ones(e, np.int32)
        if self.opp is None:
            self.opp = np.zeros(e, np.int8)
        if self.game is None:
            self.game = np.arange(e, dtype=np.int64)
        if self.t0 is None:
            self.t0 = np.zeros(e, np.int32)
        if self.ended is None:
            self.ended = np.ones(e, bool)
        if self.boot is None:
            self.boot = np.zeros(e, np.float32)

    @property
    def n_steps(self) -> int:
        return int(self.action.shape[0])

    @property
    def n_traj(self) -> int:
        return int(self.ep_len.shape[0])

    @property
    def n_cut(self) -> int:
        """Segments cut while their game went on (each has a row in `next_frames`)."""
        return int((~self.ended).sum())

    @property
    def length(self) -> np.ndarray:
        """[E] the seat's decisions from the start of its game to the end of this trajectory (t0 + ep_len)."""
        return self.t0.astype(np.int64) + self.ep_len

    @property
    def n_games(self) -> int:
        """Distinct games (several trajectories share a game when the current policy played several seats)."""
        if self.n_traj == 0:
            return 0
        rank = self.rank if self.rank is not None else np.zeros(self.n_traj, np.int32)
        return len(set(zip(rank.tolist(), self.game.tolist())))

    def offsets(self) -> np.ndarray:
        return offsets(self.ep_len)

    def check(self) -> None:
        n, e = self.n_steps, self.n_traj
        if self.frames.n_steps != n or int(self.ep_len.sum()) != n:
            raise ValueError(f"TrajBatch: {self.frames.n_steps} frames, {n} actions, {int(self.ep_len.sum())} steps in trajectories")
        for k in ("logp", "value", "version"):
            if getattr(self, k).shape != (n,):
                raise ValueError(f"TrajBatch.{k} has shape {getattr(self, k).shape}, expected ({n},)")
        for k in ("score", "seed", "seat", "players", "opp", "game", "t0", "ended", "boot"):
            if getattr(self, k).shape != (e,):
                raise ValueError(f"TrajBatch.{k} has shape {getattr(self, k).shape}, expected ({e},)")
        if self.rank is not None and self.rank.shape != (e,):
            raise ValueError("TrajBatch.rank does not match the number of trajectories")
        if self.scalars.ndim != 2 or self.scalars.shape[0] != e or len(self.settings) != e:
            raise ValueError("TrajBatch: scalars / settings do not match the number of trajectories")
        if e and ((self.ep_len < 0).any() or (self.seat < 0).any() or (self.seat >= self.players).any()):
            raise ValueError("TrajBatch: negative length or a seat outside its game")
        if e and ((self.t0 < 0).any() or (self.ep_len[~self.ended] <= 0).any()):
            raise ValueError("TrajBatch: negative t0 or a cut segment without steps")
        if not np.isfinite(self.boot).all() or (self.boot[self.ended] != 0).any():
            raise ValueError("TrajBatch: boot must be finite, and 0 for trajectories that ended with their game")
        nf = 0 if self.next_frames is None else self.next_frames.n_steps
        if nf != self.n_cut:
            raise ValueError(f"TrajBatch: {self.n_cut} cut segments but {nf} next frames")

    def subset(self, idx) -> "TrajBatch":
        """The trajectories `idx` (sorted indices), steps and all."""
        idx = np.asarray(idx, np.int64).reshape(-1)
        if len(idx) == self.n_traj and np.array_equal(idx, np.arange(self.n_traj)):
            return self
        lens = self.ep_len[idx].astype(np.int64)
        steps = np.repeat(self.offsets()[idx], lens) + (np.arange(int(lens.sum()), dtype=np.int64)
                                                        - np.repeat(offsets(lens)[:-1], lens))
        nf = None
        cut = ~self.ended[idx]
        if cut.any():
            row = np.cumsum(~self.ended) - 1           # trajectory -> its row in next_frames
            nf = select(self.next_frames, row[idx[cut]])
        return TrajBatch(frames=select(self.frames, steps), ep_len=self.ep_len[idx], action=self.action[steps],
                         logp=self.logp[steps], value=self.value[steps], version=self.version[steps],
                         score=self.score[idx], scalars=self.scalars[idx], seed=self.seed[idx],
                         settings=[self.settings[i] for i in idx.tolist()], seat=self.seat[idx],
                         players=self.players[idx], opp=self.opp[idx], game=self.game[idx],
                         rank=None if self.rank is None else self.rank[idx], t0=self.t0[idx], ended=self.ended[idx],
                         boot=self.boot[idx], next_frames=nf)

    def finished(self) -> "TrajBatch":
        """The trajectories that ended with their game (for game statistics: a game counts once, when it ends)."""
        return self.subset(np.flatnonzero(self.ended))


def concat_batches(parts: Sequence[TrajBatch]) -> TrajBatch:
    parts = [p for p in parts if p.n_traj]
    if not parts:
        raise ValueError("concat_batches: nothing to concatenate")
    if len(parts) == 1:
        return parts[0]
    cat = np.concatenate
    nf = [p.next_frames for p in parts if p.n_cut]
    return TrajBatch(frames=concat([p.frames for p in parts]), ep_len=cat([p.ep_len for p in parts]),
                     action=cat([p.action for p in parts]), logp=cat([p.logp for p in parts]),
                     value=cat([p.value for p in parts]), version=cat([p.version for p in parts]),
                     score=cat([p.score for p in parts]), scalars=cat([p.scalars for p in parts]),
                     seed=cat([p.seed for p in parts]), settings=[s for p in parts for s in p.settings],
                     seat=cat([p.seat for p in parts]), players=cat([p.players for p in parts]),
                     opp=cat([p.opp for p in parts]), game=cat([p.game for p in parts]),
                     rank=cat([p.rank if p.rank is not None else np.full(p.n_traj, -1, np.int32) for p in parts]),
                     t0=cat([p.t0 for p in parts]), ended=cat([p.ended for p in parts]),
                     boot=cat([p.boot for p in parts]), next_frames=concat(nf) if nf else None)


# ---- rewards ------------------------------------------------------------------------------------

def field_sums(frames: PackedFrames, type_index: int, column: int) -> np.ndarray:
    """[n_steps] float64: one field summed over the entities of one type in each step."""
    vals = frames.ent_fields[type_index][:, column].astype(np.float64)
    off = frames.ent_off[type_index]
    nonempty = off[:-1] < off[1:]
    sums = np.zeros(len(nonempty), dtype=np.float64)
    sums[nonempty] = np.add.reduceat(vals, off[:-1][nonempty])
    return sums


@dataclass(frozen=True)
class _FieldTerm:
    key: str
    type_index: int
    column: int
    weight: float
    kind: str                               # delta | value


class RewardFn:
    """`[reward]` resolved against the schema; `rewards(batch, gamma)` per the module docstring."""

    def __init__(self, cfg: RewardConfig, schema: Schema):
        self.win, self.loss = float(cfg.win), float(cfg.loss)
        self.fields: list[_FieldTerm] = []
        self.scalars: list[tuple[str, int, float]] = []
        for i, s in enumerate(cfg.shaping):
            where = f"reward.shaping[{i}]"
            if s.scalar is not None:
                if s.scalar not in schema.outcome_scalars:
                    raise ValueError(f"{where}: {schema.game!r} has no outcome scalar {s.scalar!r} "
                                     f"(it has {list(schema.outcome_scalars)})")
                self.scalars.append((s.scalar, schema.outcome_scalars.index(s.scalar), float(s.weight)))
                continue
            tname, dot, fname = (s.field or "").partition(".")
            try:
                ti = schema.entity_index(tname)
                t = schema.entity_types[ti]
                col = t.field_index(fname) if dot else -1
            except (KeyError, ValueError):
                col = -1
            if col < 0:
                raise ValueError(f"{where}: field {s.field!r} is not \"type.field\" of an entity type in the schema")
            if t.fields[col].kind not in ("float", "bool"):
                raise ValueError(f"{where}: field {s.field!r} is {t.fields[col].kind}; only float and bool fields can be summed")
            if s.kind not in ("delta", "value"):
                raise ValueError(f"{where}: kind {s.kind!r} not in (delta, value)")
            self.fields.append(_FieldTerm(s.field, ti, col, float(s.weight), s.kind))

    def result_reward(self, score: np.ndarray) -> np.ndarray:
        """[E] loss + (win - loss) * score: `win` for a win, `loss` for a loss, in proportion for a shared win."""
        return self.loss + (self.win - self.loss) * np.asarray(score, np.float64)

    def terminal(self, score: np.ndarray, scalars: np.ndarray) -> np.ndarray:
        """[E] reward added at the last step of each trajectory."""
        r = self.result_reward(score)
        for _, k, w in self.scalars:
            r = r + w * np.asarray(scalars, np.float64)[:, k]
        return r

    def _field_terms(self, b: TrajBatch, gamma: float) -> list[np.ndarray]:
        if not self.fields:
            return []
        last = b.offsets()[1:] - 1
        end_last = last[b.ended & (b.ep_len > 0)]       # the game is over after it: F(s_T) = 0
        cut_last = last[~b.ended]                        # s_{t+1} is the seat's next decision (next_frames)
        out = []
        for t in self.fields:
            f = field_sums(b.frames, t.type_index, t.column)
            f_next = np.append(f[1:], 0.0)
            f_next[end_last] = 0.0
            if len(cut_last):
                f_next[cut_last] = field_sums(b.next_frames, t.type_index, t.column)
            out.append(t.weight * (gamma * f_next - f if t.kind == "delta" else f_next))
        return out

    def rewards(self, b: TrajBatch, gamma: float) -> np.ndarray:
        """[N] float32 reward of every step."""
        r = np.zeros(b.n_steps, np.float64)
        fin = b.ended & (b.ep_len > 0)
        r[b.offsets()[1:][fin] - 1] += self.terminal(b.score[fin], b.scalars[fin])
        for x in self._field_terms(b, gamma):
            r += x
        return r.astype(np.float32)

    def parts(self, b: TrajBatch, gamma: float) -> dict[str, float]:
        """Each reward component summed over the batch, per trajectory (with steps) that ended with its game
        (for metrics; cut segments add their shaping to the sum, their game's result comes with its end)."""
        has = b.ended & (b.ep_len > 0)
        e = max(int(has.sum()), 1)
        out = {"result": float(self.result_reward(b.score[has]).sum()) / e}
        for name, k, w in self.scalars:
            key = f"scalar:{name}"
            out[key] = out.get(key, 0.0) + float(w * b.scalars[has, k].astype(np.float64).sum()) / e
        for t, x in zip(self.fields, self._field_terms(b, gamma)):
            key = f"{t.kind}:{t.key}"
            out[key] = out.get(key, 0.0) + float(x.sum()) / e
        return out


# ---- GAE ----------------------------------------------------------------------------------------

def gae(values: np.ndarray, rewards: np.ndarray, ep_len: np.ndarray, gamma: float, lam: float,
        boot: np.ndarray | None = None) -> tuple[np.ndarray, np.ndarray]:
    """Generalized advantage estimation over consecutive trajectories (adapted from AlphaDefect train.gae,
    vectorized across trajectories). `boot[i]` is the value after trajectory i's last step (default 0: the
    game ended; a cut segment's `TrajBatch.boot`). Returns (advantages, returns = advantages + values), float32."""
    v = np.asarray(values, np.float64)
    r = np.asarray(rewards, np.float64)
    L = np.asarray(ep_len, np.int64)
    off = offsets(L)
    n = len(v)
    if int(off[-1]) != n or len(r) != n:
        raise ValueError(f"gae: {n} values, {len(r)} rewards, {int(off[-1])} steps in trajectories")
    ends = off[1:] - 1
    has = L > 0
    next_v = np.append(v[1:], 0.0)
    next_v[ends[has]] = 0.0 if boot is None else np.asarray(boot, np.float64)[has]
    delta = r + gamma * next_v - v
    adv = np.zeros(n, np.float64)
    acc = np.zeros(len(L), np.float64)
    gl = gamma * lam
    for k in range(int(L.max(initial=0))):          # k-th step from the end of every trajectory at once
        m = L > k
        i = ends[m] - k
        acc[m] = delta[i] + gl * acc[m]
        adv[i] = acc[m]
    return adv.astype(np.float32), (adv + v).astype(np.float32)


def explained_variance(pred: np.ndarray, target: np.ndarray) -> float | None:
    """1 - Var(target - pred) / Var(target); None when there are too few samples or no variance."""
    if len(target) < 2:
        return None
    var = float(np.var(target))
    if var <= 0:
        return None
    return 1.0 - float(np.var(np.asarray(target, np.float64) - pred)) / var
