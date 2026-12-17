"""Mistake report with readable replays (PRD L2, L3): `alphaarena report`.

    uv run alphaarena report CONFIG --checkpoint CKPT [--games N] [--top K] [--out DIR] [--opponent P]
        [--follow N] [--rollouts K] [--device D] [--set k=v ...]

**Games.** The checkpoint plays the first `[loop] report_games` held-out seeds with `[settings.eval]` (greedy
with its EMA weights by default, `[eval] greedy` / `use_ema`, and the config's hints). In multiplayer games it
plays one seat, rotating with the seed (`seed % players`, as `alphaarena eval` does), against the simulator's
reference bot in the other seats (random play when there is none); `--opponent random|CKPT` picks another
fixed opponent and `--opponent self` is self-play (the model in every seat, every seat's decisions
recorded). For every decision of the model's seats the report records the frame, the model's probability of
each legal action and its value estimate, the action taken, the reference bot's choice (`reference_bot`),
the lookahead value of each legal action (`snapshot_restore`), and the game's later decisions (any seat).

**Units.** Scores are in result units: 1 is the difference between a win and a loss (`reward.win -
reward.loss`), so for an unshaped reward they are points of win probability.

**Sources** (L2). A decision of seat s at its own turn t is flagged by:

1. `value_drop`: the value falls sharply right after the choice: drop = -(r_t + gamma V_{t+1} - V_t), where V
   is the model's value of seat s's own frames (V_{t+1} at the seat's next decision, 0 after the game's end)
   and r_t the training reward of the step (`[reward]` with `train.gamma`: the result at the end, shaping on
   the way, so shaping alone is no drop). Flagged when drop > `[loop] value_drop`; score = drop.
2. `lookahead` (needs `snapshot_restore`): each legal action a is taken from a snapshot and continued as
   `[hints.lookahead]` says (policy, action_types, stop_after, max_steps, others, max_other_steps: the same
   engine as the lookahead hints, hints/lookahead.py, whether or not they are enabled), and valued
   Q(a) = V(the last frame of seat s it reached) + the potential-based shaping between that frame and this
   one (`delta` terms), or the result reward when the game ended in it; unknown when no frame of seat s
   followed or the simulator failed. Flagged when max_a Q(a) - Q(taken) > `[loop] lookahead_margin`;
   score = that gap. When `[hints.lookahead]` does not fit the game, the continuation falls back to "take
   the action and read seat s's next decision" (max_steps 0; other seats by the reference bot or `first`).
3. `confident_win`: games the model rated as likely wins, then lost (seat s scored 0). The implied win chance
   at turn t is p_t = ((V_t - S_t) / gamma^(T-1-t) - loss) / (win - loss), clipped to [0, 1], where S_t is
   the discounted shaping reward the seat actually got from t on, so expected shaping does not pass for a
   win. Flagged when max_t p_t >= `[loop] confident_win`, at the decision where the value turned: the
   largest fall p_t - p_{t+1} (p_T = 0) from the first confident decision on; score = max_t p_t.
4. `reference_bot` (needs `reference_bot` and `snapshot_restore`): where the bot would choose differently,
   the game is played to its end from a snapshot twice: with the model's choice and with the bot's, each then
   continued by the model (and the same opponents); `[loop] report_rollouts` times each when that play is
   random (sampled play or a random opponent), once otherwise. A rollout's outcome is seat s's terminal
   reward (result and outcome-scalar terms). Flagged when the bot's mean is higher; score = the difference.

Lookaheads and rollouts play the real game on from a snapshot, chance included (the same draws, dice and
hidden hands as the game itself), so they tell what would have happened in this game, which the model could
not know; a choice punished only by bad luck can show up, and the other sources weigh it.

**Ranking.** The flags of one decision make one item whose score is the sum of its sources' scores, so a
decision several sources agree on ranks higher. Each available source's own best ceil(top / 4) decisions
(by that source's score) are always reported; the rest of the `[loop] report_top` places go to the highest
combined scores, and items are listed by combined score. `by_source` keeps every flagged decision of each
source in that source's order.

**Readable replays** (L3). Each item shows the game, the state (the simulator's `describe` text when it has
one; always the schema-driven rendering of render.py in JSON), every legal action with the model's probability
and lookahead value (marked: taken, the bot's choice, the lookahead's best), the action taken, and the next
`--follow` decisions of the game (any seat; the model's with probability and value) up to its end.

**Output** (`--out`; default `<run dir>/report-vNNNNNN` for a checkpoint in a run directory's `checkpoints/`
or `best/`, else `report-<checkpoint name>` next to the checkpoint file):

    report.json      the games, every source (availability, rule, flagged count), the items with their
                     replays, `by_source`
    report.md        the same as text (written from report.json)
    decisions.jsonl  every recorded decision: game seed, seat, decision number, value, implied win chance,
                     TD drop, action taken and its probability, the bot's choice, every action's probability
                     and lookahead value
"""
from __future__ import annotations

import argparse
import dataclasses
import json
import math
import os
import sys
import time
from collections import deque
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any, Sequence

import numpy as np
import torch

from ..config import Config
from ..hints.lookahead import LookaheadError, LookaheadHints, default_scratch_envs
from ..schema import Schema, allocate_buffers
from .render import action_text, named_frame, state_text

SOURCES = ("reference_bot", "lookahead", "value_drop", "confident_win")
TITLES = {"reference_bot": "reference bot", "lookahead": "lookahead", "value_drop": "value drop",
          "confident_win": "confident win"}
FOLLOW = 5


# ---- the model under study ----------------------------------------------------------------------

class ReportModel:
    """What the report needs of the model it studies. `NetModel` wraps a checkpoint; tests script one."""
    greedy = True

    def bind(self, sim, cfg: Config) -> None:
        self.sim = sim

    def start(self, env_ids: np.ndarray, seeds: np.ndarray) -> None:
        pass

    def evaluate(self, sim, env_ids: np.ndarray, bufs: dict, rows: np.ndarray
                 ) -> tuple[np.ndarray, list[np.ndarray], np.ndarray]:
        """For the frames in buffer rows `rows` (env_ids[i]'s in row rows[i]): the action chosen, the probability
        of each legal action, the value estimate."""
        raise NotImplementedError

    def values(self, bufs: dict, rows: np.ndarray) -> np.ndarray:
        """Value estimates of the frames in `rows` (frames of no running env: no hints)."""
        raise NotImplementedError

    def act(self, env_ids: np.ndarray, bufs: dict, rows: np.ndarray) -> np.ndarray:
        """The actions chosen (rollouts)."""
        return self.evaluate(self.sim, env_ids, bufs, rows)[0]

    def describe(self) -> dict:
        return {"player": "model"}


class NetModel(ReportModel):
    """A checkpoint (`eval.play.load_model_player`): its policy, value head and hints."""

    def __init__(self, player):
        self.player = player
        self.greedy = player.greedy

    def bind(self, sim, cfg):
        super().bind(sim, cfg)
        self.player.bind(sim, cfg)

    def start(self, env_ids, seeds):
        self.player.start(env_ids, seeds)

    @torch.no_grad()
    def evaluate(self, sim, env_ids, bufs, rows):
        from ..hints import compute_hints
        from ..model.batch import pack_rows
        from ..model.net import log_softmax
        p = self.player
        rows = np.asarray(rows, np.int64)
        extra = compute_hints(p.provider, sim, np.asarray(env_ids, np.int32), bufs, rows)
        packed = pack_rows(p.spec, bufs, rows, extra)
        b = p.net.make_batch(packed, p.device)
        logits, value = p.net(b)
        choice, logits = p.choose(env_ids, packed, b, logits)
        probs = log_softmax(logits, b).exp().cpu().numpy().astype(np.float64)
        off = packed.act_off
        return (choice.cpu().numpy().astype(np.int32), [probs[off[i]:off[i + 1]] for i in range(len(rows))],
                value.float().cpu().numpy().astype(np.float64))

    @torch.no_grad()
    def values(self, bufs, rows):
        from ..model.batch import pack_rows
        p = self.player
        rows = np.asarray(rows, np.int64)
        L = p.spec.n_extra_action_fields      # the value head does not read actions: hints are zeros here
        extra = np.zeros((len(rows), p.spec.max_actions, L), np.float32) if L else None
        packed = pack_rows(p.spec, bufs, rows, extra)
        _, value = p.net(p.net.make_batch(packed, p.device))
        return value.float().cpu().numpy().astype(np.float64)

    def act(self, env_ids, bufs, rows):
        return self.player.act(env_ids, bufs, rows)

    def describe(self):
        return self.player.describe()


# ---- the lookahead continuation -----------------------------------------------------------------

class Continuation(LookaheadHints):
    """`[hints.lookahead]`'s continuation, keeping the frame each lookahead ends on (for the model's value).

    It runs LookaheadHints' own engine (`_run`), which records every frame of the acting seat a lookahead
    reaches through `_values`; here `_values` stores those frames and returns their ids in place of field
    values, so after `_run` each lookahead's "value" is the id of the last frame of the acting seat it reached
    (-1: none)."""

    def __init__(self, cfg, schema: Schema):
        cfg = dataclasses.replace(cfg, enabled=True, fields=[], entities_removed=[], game_over=True, only_when=[],
                                  max_actions=0)
        super().__init__(cfg, schema)
        self._chunks: list[dict] = []
        self._n = 0

    def _values(self, b, rows):
        rows = np.asarray(rows, np.int64)
        first = self._n
        self._chunks.append({k: v[rows].copy() for k, v in b.items()})
        self._n += len(rows)
        return np.arange(first, self._n, dtype=np.float64)[:, None], np.zeros((len(rows), 0))

    def run(self, sim, env_ids: np.ndarray, bufs: dict, rows: np.ndarray) -> dict:
        """Every legal action of every frame (`rows` of `bufs`, env_ids[i]'s frame in rows[i]) taken and continued
        in the scratch envs. Returns {"frame", "action": [P] which frame and action each lookahead is, "end": [P]
        id of its last frame of the acting seat in "frames" (-1: none), "ended": [P] the game ended in it,
        "score": [P] the acting seat's score then, "error": [P], "frames": the end frames (buffers) or None}."""
        env_ids = np.asarray(env_ids, np.int32)
        rows = np.asarray(rows, np.int64)
        A = sim.schema.max_actions
        cnt = np.clip(bufs["actions.count"][rows], 0, A).astype(np.int64)
        fr = np.flatnonzero(cnt > 0)
        pc = cnt[fr]
        P = int(pc.sum())
        pf = np.repeat(np.arange(len(fr)), pc)
        start = np.zeros(len(fr), np.int64)
        if len(fr):
            np.cumsum(pc[:-1], out=start[1:])
        pa = np.arange(P) - start[pf] if P else np.zeros(0, np.int64)
        out = {"frame": fr[pf], "action": pa, "end": np.full(P, -1, np.int64), "ended": np.zeros(P, bool),
               "score": np.zeros(P), "error": np.zeros(P, bool), "frames": None}
        if not P:
            return out
        scratch = sim.scratch_ids
        if not len(scratch):
            raise ValueError("the lookahead needs scratch envs: make_sim(cfg, n_envs, scratch=k)")
        if self._bufs is None or self._bufs["to_play"].shape[0] != len(scratch):
            self._bufs = allocate_buffers(sim.schema, len(scratch))
        self._chunks, self._n = [], 0
        fr_rows = rows[fr]
        seat = bufs["to_play"][fr_rows].astype(np.int64)
        ptype = bufs["actions.type"][fr_rows[pf], pa]
        V, C = np.full((P, 1), -1.0), np.zeros((P, 0))
        win, loss, err = np.zeros(P), np.zeros(P), np.zeros(P, bool)
        try:
            handles = sim.snapshot(env_ids[fr])
        except Exception:                           # noqa: BLE001 - a simulator failure only loses these values
            err[:] = True
            handles = None
        if handles is not None:
            try:
                self._run(sim, scratch, handles, pf, pa, ptype, seat, V, C, win, loss, err)
            finally:
                try:
                    sim.release(handles)
                except Exception:                   # noqa: BLE001
                    pass
        out["end"] = V[:, 0].astype(np.int64)
        out["ended"] = (win + loss) > 0.5               # set only when the game ended: win + loss = 1
        out["score"] = win
        out["error"] = err
        if self._chunks:
            out["frames"] = {k: np.concatenate([c[k] for c in self._chunks]) for k in self._chunks[0]}
        self._chunks = []
        return out


def make_continuation(cfg: Config, schema: Schema) -> tuple[Continuation | None, dict]:
    """The report's lookahead (`[hints.lookahead]`'s continuation, or the fallback) and how it was set up."""
    if not schema.has("snapshot_restore"):
        return None, {"available": False, "why": "needs the simulator capability snapshot_restore"}
    la = cfg.hints.lookahead
    keys = ("policy", "action_types", "stop_after", "max_steps", "others", "max_other_steps")
    try:
        c = Continuation(la, schema)
        return c, {"available": True, "fallback": False, "continuation": {k: getattr(c.cfg, k) for k in keys}}
    except LookaheadError as e:
        if la.forbid_private_state:
            return None, {"available": False, "why": str(e)}
        fb = dataclasses.replace(la, policy="first", max_steps=0, stop_after=[],
                                 others="reference" if schema.has("reference_bot") else "first")
        c = Continuation(fb, schema)
        return c, {"available": True, "fallback": True, "why": str(e),
                   "continuation": {k: getattr(c.cfg, k) for k in keys}}


# ---- records ------------------------------------------------------------------------------------

@dataclass
class _Dec:
    """One decision of the model's."""
    id: int
    game: int
    seat: int
    step: int                       # decision number in the game (every seat)
    turn: int                       # the seat's own decision number
    frame: dict                     # frames.frame_to_json
    describe: str | None
    probs: np.ndarray               # [A] probability of each legal action
    value: float
    action: int
    bot: int | None = None          # the reference bot's choice
    q: np.ndarray | None = None     # [A] lookahead values (nan: unknown)
    handle: int | None = None       # snapshot for the bot comparison
    td: float | None = None         # r_t + gamma V_{t+1} - V_t (reward units)
    reward: float | None = None
    next_value: float | None = None
    win_estimate: float | None = None
    rollouts: dict | None = None    # {"model": [...], "bot": [...]} outcomes
    last: bool = False              # the seat's last decision in a finished game


@dataclass
class _Game:
    index: int
    seed: int
    settings: dict
    players: int
    model_seats: list[int]          # the seats the model plays: the evaluated one, or all of them (self-play)
    steps: int = 0
    finished: bool = False
    error: str | None = None
    scores: list[float] = field(default_factory=list)
    scalars: list[list[float]] = field(default_factory=list)
    timeline: list[dict] = field(default_factory=list)


def _potential(rf, schema: Schema, bufs: dict, rows: np.ndarray) -> np.ndarray:
    """Sum over the `delta` shaping terms of w * F(frame) (F: the field summed over the entities of its type)."""
    rows = np.asarray(rows, np.int64)
    out = np.zeros(len(rows))
    for t in rf.fields:
        if t.kind != "delta":
            continue
        name = schema.entity_types[t.type_index].name
        vals = bufs[f"{name}.fields"][rows, :, t.column].astype(np.float64)
        c = bufs[f"{name}.count"][rows]
        out += t.weight * np.where(np.arange(vals.shape[1]) < c[:, None], vals, 0.0).sum(1)
    return out


def _frame_json(schema: Schema, bufs: dict, row: int) -> dict:
    from ..frames import frame_to_json
    return frame_to_json(schema, bufs, int(row))


def _r(x: Any, nd: int = 4) -> Any:
    if x is None:
        return None
    x = float(x)
    return None if not math.isfinite(x) else round(x, nd)


# ---- the report ---------------------------------------------------------------------------------

class _Report:
    def __init__(self, cfg: Config, model: ReportModel, *, games: int, opponent: str, rollouts: int | None,
                 device: str | None, follow: int, log):
        from ..eval.play import heldout_seeds, seats_for, settings_for
        from ..hints import scratch_envs
        from ..sim import load_schema, make_sim, players_of, validate_settings
        from ..train.rollout import RewardFn
        self.cfg, self.model, self.log = cfg, model, log
        self.follow = max(0, int(follow))
        self.schema = schema = load_schema(cfg)
        self.rf = RewardFn(cfg.reward, schema)
        self.unit = float(cfg.reward.win - cfg.reward.loss) or 1.0
        seeds = heldout_seeds(cfg, games)
        if not seeds:
            raise ValueError("no held-out seeds to play")
        sets = settings_for(seeds, cfg.settings.get("eval", {}))
        players = [players_of(schema, validate_settings(schema, s)) for s in sets]
        self.multi = schema.multiplayer
        self.self_play = self.multi and opponent == "self"
        hero = seats_for(seeds, players, None)
        self.games = [_Game(i, int(s), st, p, list(range(p)) if self.self_play else [h])
                      for i, (s, st, p, h) in enumerate(zip(seeds, sets, players, hero))]
        self.has_ref = schema.has("reference_bot")
        self.has_snap = schema.has("snapshot_restore")
        self.has_describe = schema.has("describe")
        # `[eval] envs` games at once; all of them also run the reference-bot rollouts afterwards
        n_env = max(1, int(cfg.eval.envs))
        if not (self.has_ref and self.has_snap):
            n_env = min(n_env, len(seeds))
        scratch = scratch_envs(cfg, n_env)
        if self.has_snap:
            scratch = max(scratch, default_scratch_envs(cfg.hints.lookahead, n_env))
        self.sim = make_sim(cfg, n_env, scratch=scratch)
        self.cont, self.cont_info = make_continuation(cfg, schema)
        self.opponent = None
        self.opponent_label = ""
        if self.multi and not self.self_play:
            from ..eval.play import default_opponent, load_opponent
            if opponent in ("default", None):
                self.opponent = default_opponent(schema)
            else:
                self.opponent = load_opponent(cfg, opponent, schema, device=device)
            self.opponent_label = self.opponent.label
        elif self.self_play:
            self.opponent_label = "self"
        model.bind(self.sim, cfg)
        if self.opponent is not None:
            self.opponent.bind(self.sim, cfg)
        from ..eval.play import RandomPlayer
        random_play = (not getattr(model, "greedy", True)) or isinstance(self.opponent, RandomPlayer) or (
            self.opponent is not None and getattr(self.opponent, "greedy", True) is False)
        self.rollouts = max(1, int(rollouts if rollouts is not None else cfg.loop.report_rollouts)) if random_play else 1
        self.random_play = random_play
        self.max_steps = int(cfg.eval.max_steps)
        self.decs: list[_Dec] = []
        self.chunks: list = []                       # packed frames (schema layout) of the decisions, in order
        self.turns: dict[tuple[int, int], int] = {}  # decisions so far of each (game, seat)

    # ---- playing the games ------------------------------------------------------------------------
    def _copy_rows(self, tmp: dict, envs: np.ndarray) -> None:
        for k, a in self.sim.bufs.items():
            a[envs] = tmp[k][:len(envs)]

    def play(self) -> None:
        sim, schema = self.sim, self.schema
        bufs = sim.bufs
        n_env = sim.n_envs
        tmp = allocate_buffers(schema, n_env)
        game_of = np.full(n_env, -1, np.int64)
        steps = np.zeros(n_env, np.int64)
        nxt = 0
        total = len(self.games)

        def start(envs: np.ndarray) -> np.ndarray:
            nonlocal nxt
            k = min(len(envs), total - nxt)
            envs = np.asarray(envs[:k], np.int32)
            if not k:
                return envs
            gs = self.games[nxt:nxt + k]
            nxt += k
            sd = np.array([g.seed for g in gs], np.uint64)
            sim.reset(envs, sd, [g.settings for g in gs])
            game_of[envs] = [g.index for g in gs]
            steps[envs] = 0
            self.model.start(envs, sd)
            if self.opponent is not None:
                self.opponent.start(envs, sd)
            sim.observe(envs, tmp)
            self._copy_rows(tmp, envs)
            return envs

        active = start(sim.all_ids.copy())
        done = 0
        t_last = time.time()
        while len(active):
            m = len(active)
            tp = bufs["to_play"][active].astype(np.int64)
            mine = np.array([int(t) in self.games[int(game_of[e])].model_seats for e, t in zip(active, tp)], bool)
            acts = np.zeros(m, np.int32)
            r = active[mine]
            if len(r):
                acts[mine] = self._decide(r, game_of, steps)
            o = active[~mine]
            if len(o):
                a = np.asarray(self.opponent.act(o, bufs, o), np.int32)
                acts[~mine] = a
                for e, x in zip(o.tolist(), a.tolist()):
                    g = self.games[int(game_of[e])]
                    g.timeline.append({"step": int(steps[e]), "seat": int(bufs["to_play"][e]), "by": self.opponent_label,
                                       "index": x, "action": action_text(schema, _frame_json(schema, bufs, e), x)})
            res, _ = sim.step_observe(active, acts, tmp)
            self._copy_rows(tmp, active)
            steps[active] += 1
            cut = ~res.done & (steps[active] >= self.max_steps)
            ended = res.done | cut
            if ended.any():
                msgs = dict(res.errors)
                for i in np.flatnonzero(ended).tolist():
                    e = int(active[i])
                    g = self.games[int(game_of[e])]
                    g.steps = int(steps[e])
                    g.finished = bool(res.finished[i])
                    if g.finished:
                        g.scores = [float(x) for x in res.scores[i, :g.players]]
                        g.scalars = [[float(v) for v in row] for row in res.scalars[i, :g.players]]
                    else:
                        g.error = msgs.get(e, "unknown error") if res.done[i] else f"cut off after {self.max_steps} steps"
                    game_of[e] = -1
                done += int(ended.sum())
                if time.time() - t_last > 10:
                    t_last = time.time()
                    self.log(f"  {done}/{total} games, {len(self.decs)} decisions")
                fresh = start(active[ended])
                active = np.concatenate([active[~ended], fresh]).astype(np.int32)

    def _decide(self, envs: np.ndarray, game_of: np.ndarray, steps: np.ndarray) -> np.ndarray:
        from ..model.batch import pack_rows
        sim, schema, bufs = self.sim, self.schema, self.sim.bufs
        envs = np.asarray(envs, np.int32)
        choice, probs, values = self.model.evaluate(sim, envs, bufs, envs)
        choice = np.asarray(choice, np.int32)
        bot = sim.reference_actions(envs) if self.has_ref else None
        pot = _potential(self.rf, schema, bufs, envs)
        q = self._q_values(envs, pot) if self.cont is not None else [None] * len(envs)
        self.chunks.append(pack_rows(schema, bufs, envs))
        new = []
        for i, e in enumerate(envs.tolist()):
            g = self.games[int(game_of[e])]
            s = int(bufs["to_play"][e])
            turn = self.turns.get((g.index, s), 0)
            self.turns[(g.index, s)] = turn + 1
            frame = _frame_json(schema, bufs, e)
            desc = None
            if self.has_describe:
                try:
                    desc = sim.describe(e)
                except Exception:                   # noqa: BLE001 - the text is a convenience
                    desc = None
            b = int(bot[i]) if bot is not None else None
            if b is not None and not 0 <= b < len(probs[i]):
                b = None
            d = _Dec(len(self.decs), g.index, s, int(steps[e]), turn, frame, desc, np.asarray(probs[i], np.float64),
                     float(values[i]), int(choice[i]), b, q[i])
            self.decs.append(d)
            new.append(d)
            g.timeline.append({"step": d.step, "seat": s, "by": "model", "index": d.action, "decision": d.id,
                               "action": action_text(schema, frame, d.action)})
        if self.has_ref and self.has_snap:
            dis = [i for i, d in enumerate(new) if d.bot is not None and d.bot != d.action]
            if dis:
                hs = sim.snapshot(envs[dis])
                for i, h in zip(dis, hs.tolist()):
                    new[i].handle = int(h)
        return choice

    def _q_values(self, envs: np.ndarray, pot0: np.ndarray) -> list[np.ndarray]:
        bufs = self.sim.bufs
        cnt = bufs["actions.count"][envs]
        out = [np.full(int(c), np.nan) for c in cnt]
        r = self.cont.run(self.sim, envs, bufs, envs)
        P = len(r["action"])
        if not P:
            return out
        vals = np.full(P, np.nan)
        ok = ~r["error"]
        fin = ok & r["ended"]
        vals[fin] = self.rf.result_reward(r["score"][fin]) - pot0[r["frame"][fin]]
        use = ok & ~r["ended"] & (r["end"] >= 0)
        if use.any() and r["frames"] is not None:
            ids = r["end"][use]
            vals[use] = (self.model.values(r["frames"], ids) + _potential(self.rf, self.schema, r["frames"], ids)
                         - pot0[r["frame"][use]])
        for k in range(P):
            out[int(r["frame"][k])][int(r["action"][k])] = vals[k]
        return out

    # ---- the reference bot's choices, played out --------------------------------------------------
    def compare_bot(self) -> None:
        decs = {d.id: d for d in self.decs if d.handle is not None}
        if not decs:
            return
        sim, schema, bufs = self.sim, self.schema, self.sim.bufs
        tmp = allocate_buffers(schema, sim.n_envs)
        K = self.rollouts
        tasks = deque((d.id, br, k, a) for d in decs.values() for br, a in (("model", d.action), ("bot", d.bot))
                      for k in range(K))
        for d in decs.values():
            d.rollouts = {"model": [], "bot": []}
        task_of: list = [None] * sim.n_envs
        forced = np.full(sim.n_envs, -1, np.int64)
        steps = np.zeros(sim.n_envs, np.int64)
        self.log(f"  reference bot: {len(decs)} decisions where it differs, {len(tasks)} rollouts")

        def launch(envs: np.ndarray) -> np.ndarray:
            envs = np.asarray(envs[:min(len(envs), len(tasks))], np.int32)
            if not len(envs):
                return envs
            ts = [tasks.popleft() for _ in range(len(envs))]
            sim.restore(envs, np.array([decs[t[0]].handle for t in ts], np.uint64))
            # rollout k of both branches gets the same seed (a random opponent plays the same stream in both)
            sd = np.array([(self.games[decs[t[0]].game].seed * 1_000_003 + t[0] * 7919 + t[2] * 104_729) % (1 << 62)
                           for t in ts], np.uint64)
            self.model.start(envs, sd)
            if self.opponent is not None:
                self.opponent.start(envs, sd)
            sim.observe(envs, tmp)
            self._copy_rows(tmp, envs)
            for e, t in zip(envs.tolist(), ts):
                task_of[e] = t
                forced[e] = t[3]
                steps[e] = 0
            return envs

        live = launch(sim.all_ids.copy())
        while len(live):
            m = len(live)
            acts = np.zeros(m, np.int32)
            f = forced[live] >= 0
            acts[f] = forced[live[f]]
            forced[live[f]] = -1
            rest = live[~f]
            if len(rest):
                tp = bufs["to_play"][rest].astype(np.int64)
                mine = np.array([int(t) in self.games[decs[task_of[e][0]].game].model_seats
                                 for e, t in zip(rest.tolist(), tp)], bool)
                sel = np.flatnonzero(~f)
                if mine.any():
                    acts[sel[mine]] = np.asarray(self.model.act(rest[mine], bufs, rest[mine]), np.int32)
                if (~mine).any():
                    acts[sel[~mine]] = np.asarray(self.opponent.act(rest[~mine], bufs, rest[~mine]), np.int32)
            res, _ = sim.step_observe(live, acts, tmp)
            self._copy_rows(tmp, live)
            steps[live] += 1
            ended = res.done | (steps[live] >= self.max_steps)
            for i in np.flatnonzero(ended).tolist():
                e = int(live[i])
                t = task_of[e]
                d = decs[t[0]]
                if res.finished[i]:
                    sc = float(res.scores[i, d.seat])
                    R = float(self.rf.terminal(np.array([sc]), res.scalars[i, d.seat][None, :])[0])
                    d.rollouts[t[1]].append({"reward": R, "score": sc})
                else:
                    d.rollouts[t[1]].append(None)
                task_of[e] = None
            free = live[ended]
            fresh = launch(free)
            live = np.concatenate([live[~ended], fresh]).astype(np.int32)
        hs = np.array([d.handle for d in decs.values()], np.uint64)
        sim.release(hs)
        for d in decs.values():
            d.handle = None

    # ---- values along each trajectory --------------------------------------------------------------
    def signals(self) -> None:
        """TD error and implied win chance of every decision of finished games (module docstring)."""
        from ..model.batch import concat, select
        from ..train.rollout import TrajBatch
        if not self.decs:
            return
        frames = concat(self.chunks)
        trajs = []
        by: dict[tuple[int, int], list[_Dec]] = {}
        for d in self.decs:
            by.setdefault((d.game, d.seat), []).append(d)
        for (gi, s), ds in by.items():
            g = self.games[gi]
            if g.finished:
                trajs.append((g, s, sorted(ds, key=lambda d: d.turn)))
        if not trajs:
            return
        order = np.array([d.id for _, _, ds in trajs for d in ds], np.int64)
        K = len(self.schema.outcome_scalars)
        b = TrajBatch(frames=select(frames, order), ep_len=np.array([len(ds) for _, _, ds in trajs], np.int32),
                      action=np.array([d.action for d in (self.decs[i] for i in order)], np.int32),
                      logp=np.zeros(len(order), np.float32),
                      value=np.array([self.decs[i].value for i in order], np.float32),
                      version=np.zeros(len(order), np.int32),
                      score=np.array([g.scores[s] for g, s, _ in trajs], np.float32),
                      scalars=np.array([g.scalars[s] if K else [] for g, s, _ in trajs], np.float32).reshape(len(trajs), K),
                      seed=np.array([g.seed for g, _, _ in trajs], np.int64),
                      settings=[g.settings for g, _, _ in trajs],
                      seat=np.array([s for _, s, _ in trajs], np.int32),
                      players=np.array([g.players for g, _, _ in trajs], np.int32))
        gamma = float(self.cfg.train.gamma)
        rew = self.rf.rewards(b, gamma).astype(np.float64)
        off = b.offsets()
        win, loss = float(self.cfg.reward.win), float(self.cfg.reward.loss)
        for t, (g, s, ds) in enumerate(trajs):
            r = rew[off[t]:off[t + 1]]
            v = np.array([d.value for d in ds])
            T = len(ds)
            nv = np.append(v[1:], 0.0)
            td = r + gamma * nv - v
            shaping = r.copy()
            shaping[-1] -= float(self.rf.result_reward(np.array([g.scores[s]]))[0])
            S = np.zeros(T)
            acc = 0.0
            for k in range(T - 1, -1, -1):
                acc = shaping[k] + gamma * acc
                S[k] = acc
            disc = gamma ** np.arange(T - 1, -1, -1, dtype=np.float64)
            p = np.clip(((v - S) / np.maximum(disc, 1e-12) - loss) / (win - loss if win != loss else 1.0), 0.0, 1.0)
            for k, d in enumerate(ds):
                d.td, d.reward, d.next_value, d.win_estimate = float(td[k]), float(r[k]), float(nv[k]), float(p[k])
            ds[-1].last = True

    # ---- the sources -------------------------------------------------------------------------------
    def flags(self) -> dict[str, list[dict]]:
        lc, u = self.cfg.loop, self.unit
        out: dict[str, list[dict]] = {s: [] for s in SOURCES}
        for d in self.decs:
            if d.td is not None:
                drop = -d.td / u
                if drop > lc.value_drop:
                    after = "the game's end" if d.last else "the seat's next decision"
                    out["value_drop"].append({"decision": d.id, "score": drop, "value": d.value, "reward": d.reward,
                                              "next_value": d.next_value, "td": d.td,
                                              "text": f"the value fell by {drop:.3f}: {d.value:.3f} here, reward "
                                                      f"{d.reward:+.3f} and {d.next_value:.3f} at {after}"})
            if d.q is not None and len(d.q) and np.isfinite(d.q[d.action]) and np.isfinite(d.q).any():
                best = int(np.nanargmax(d.q))
                gap = float(d.q[best] - d.q[d.action]) / u
                if best != d.action and gap > lc.lookahead_margin:
                    out["lookahead"].append({"decision": d.id, "score": gap, "best": best, "taken": d.action,
                                             "q_best": float(d.q[best]), "q_taken": float(d.q[d.action]),
                                             "text": f"the lookahead values [{best}] {self._atext(d, best)} at "
                                                     f"{d.q[best]:.3f}, the taken [{d.action}] at {d.q[d.action]:.3f}"})
            if d.rollouts:
                rm = [x for x in d.rollouts["model"] if x is not None]
                rb = [x for x in d.rollouts["bot"] if x is not None]
                if rm and rb:
                    mm = float(np.mean([x["reward"] for x in rm]))
                    mb = float(np.mean([x["reward"] for x in rb]))
                    diff = (mb - mm) / u
                    if diff > 1e-9:
                        wm = sum(x["score"] >= 1 for x in rm)
                        wb = sum(x["score"] >= 1 for x in rb)
                        out["reference_bot"].append({
                            "decision": d.id, "score": diff, "bot": d.bot, "taken": d.action, "rollouts": len(rm),
                            "reward_bot": mb, "reward_model": mm, "wins_bot": wb, "wins_model": wm,
                            "text": f"the bot's [{d.bot}] {self._atext(d, d.bot)} then the model: reward {mb:.3f}, "
                                    f"{wb}/{len(rb)} won; the model's [{d.action}]: {mm:.3f}, {wm}/{len(rm)} won"})
        by: dict[tuple[int, int], list[_Dec]] = {}
        for d in self.decs:
            if d.win_estimate is not None:
                by.setdefault((d.game, d.seat), []).append(d)
        for (gi, s), ds in by.items():
            g = self.games[gi]
            if g.scores[s] > 0:
                continue
            ds = sorted(ds, key=lambda d: d.turn)
            p = np.array([d.win_estimate for d in ds])
            peak = int(np.argmax(p))
            if p[peak] < self.cfg.loop.confident_win:
                continue
            first = int(np.flatnonzero(p >= self.cfg.loop.confident_win)[0])
            fall = p - np.append(p[1:], 0.0)
            k = first + int(np.argmax(fall[first:]))
            d = ds[k]
            out["confident_win"].append({
                "decision": d.id, "score": float(p[peak]), "peak": float(p[peak]), "peak_decision": ds[peak].step,
                "before": float(p[k]), "after": float(p[k + 1]) if k + 1 < len(p) else 0.0,
                "text": f"rated a win chance of {p[peak]:.2f} (decision {ds[peak].step}), then lost; it turned here: "
                        f"{p[k]:.2f} -> {(p[k + 1] if k + 1 < len(p) else 0.0):.2f}"})
        for s in out:
            out[s].sort(key=lambda x: (-x["score"], x["decision"]))
        return out

    def _atext(self, d: _Dec, a: int | None) -> str:
        return "" if a is None else action_text(self.schema, d.frame, a)

    # ---- the document ------------------------------------------------------------------------------
    def sources_info(self, flags: dict) -> dict:
        lc = self.cfg.loop
        info = {
            "reference_bot": {"available": self.has_ref and self.has_snap,
                              "why": None if self.has_ref and self.has_snap else
                              "needs the simulator capabilities reference_bot and snapshot_restore",
                              "rule": f"the bot's choice, then the model, ends with a higher reward ({self.rollouts} "
                                      f"rollout{'s' if self.rollouts > 1 else ''} per branch)",
                              "rollouts": self.rollouts, "random_play": self.random_play,
                              "compared": sum(1 for d in self.decs if d.rollouts)},
            "lookahead": {**self.cont_info,
                          "rule": f"another action's lookahead value is more than {lc.lookahead_margin:g} above the "
                                  "taken one's", "threshold": lc.lookahead_margin},
            "value_drop": {"available": True, "threshold": lc.value_drop,
                           "rule": f"the value falls by more than {lc.value_drop:g} right after the choice"},
            "confident_win": {"available": True, "threshold": lc.confident_win,
                              "rule": f"rated a win chance of at least {lc.confident_win:g}, then lost"}}
        for s in SOURCES:
            info[s]["flagged"] = len(flags[s])
        return info

    def items(self, flags: dict, top: int) -> tuple[list[dict], dict]:
        merged: dict[int, dict] = {}
        for s in SOURCES:
            for f in flags[s]:
                it = merged.setdefault(f["decision"], {"decision": f["decision"], "sources": {}, "score": 0.0})
                it["sources"][s] = f
                it["score"] += f["score"]
        avail = [s for s in SOURCES if flags[s]]
        chosen: list[int] = []
        each = math.ceil(top / 4) if top > 0 else 0
        for s in avail:
            for f in flags[s][:each]:
                if f["decision"] not in chosen:
                    chosen.append(f["decision"])
        for it in sorted(merged.values(), key=lambda x: (-x["score"], x["decision"])):
            if len(chosen) >= top:
                break
            if it["decision"] not in chosen:
                chosen.append(it["decision"])
        picked = sorted((merged[i] for i in chosen), key=lambda x: (-x["score"], x["decision"]))
        rank = {it["decision"]: k + 1 for k, it in enumerate(picked)}
        by_source = {s: [{"decision": f["decision"], "score": _r(f["score"]), "item": rank.get(f["decision"]),
                          **self._where(self.decs[f["decision"]])} for f in flags[s]] for s in SOURCES}
        return [self.item(it, rank[it["decision"]]) for it in picked], by_source

    def _where(self, d: _Dec) -> dict:
        return {"seed": self.games[d.game].seed, "seat": d.seat, "step": d.step}

    def _result_text(self, g: _Game, seat: int) -> str:
        if not g.finished:
            return f"error: {g.error}"
        sc = g.scores[seat]
        what = "won" if sc >= 1 else "lost" if sc <= 0 else "tied"
        return f"{what} (score {sc:g})" + (f"; scores {', '.join(f'{x:g}' for x in g.scores)}" if g.players > 1 else "")

    def item(self, it: dict, rank: int) -> dict:
        d = self.decs[it["decision"]]
        g = self.games[d.game]
        schema = self.schema
        best = int(np.nanargmax(d.q)) if d.q is not None and np.isfinite(d.q).any() else None
        if best is not None and np.isfinite(d.q[d.action]) and d.q[best] <= d.q[d.action]:
            best = None                     # marked only when the lookahead values it above the taken action
        nf = named_frame(schema, d.frame)
        acts = []
        for a, act in enumerate(nf["actions"]):
            acts.append({"index": a, "text": act["text"], "prob": _r(d.probs[a]),
                         "value": _r(d.q[a]) if d.q is not None else None, "taken": a == d.action,
                         "bot": d.bot == a, "lookahead_best": best == a})
        followed = []
        later = [x for x in g.timeline if x["step"] > d.step]
        for x in later[:self.follow]:
            e = {"step": x["step"], "seat": x["seat"], "by": x["by"], "index": x["index"], "action": x["action"]}
            if x.get("decision") is not None:
                dd = self.decs[x["decision"]]
                e.update(prob=_r(dd.probs[dd.action]), value=_r(dd.value))
            followed.append(e)
        end = None
        if len(later) <= self.follow:
            end = f"game over after {g.steps} decisions: {self._result_text(g, d.seat)}"
        return {"rank": rank, "decision": d.id, "score": _r(it["score"]),
                "sources": [{"source": s, "score": _r(f["score"]), "text": f["text"],
                             **{k: (_r(v) if isinstance(v, float) else v) for k, v in f.items()
                                if k not in ("decision", "score", "text")}}
                            for s, f in sorted(it["sources"].items(), key=lambda kv: -kv[1]["score"])],
                "game": {"seed": g.seed, "settings": g.settings, "players": g.players, "seat": d.seat,
                         "model_seats": g.model_seats, "opponent": self.opponent_label or None,
                         "decisions": g.steps, "result": self._result_text(g, d.seat),
                         "score": g.scores[d.seat] if g.finished else None},
                "step": d.step, "turn": d.turn, "value": _r(d.value), "win_estimate": _r(d.win_estimate),
                "state": {"describe": d.describe, "text": state_text(schema, d.frame), "frame": nf},
                "actions": acts, "taken": d.action, "bot": d.bot, "lookahead_best": best,
                "followed": followed, "end": end}

    def summary(self) -> dict:
        from ..eval.play import GameResult, summarize
        n = len(self.games)
        errors = sum(1 for g in self.games if not g.finished)
        out: dict[str, Any] = {"games": n, "errors": errors, "decisions": len(self.decs),
                               "mean_steps": _r(np.mean([g.steps for g in self.games])) if n else None}
        if not self.self_play:
            res = []
            for g in self.games:
                h = g.model_seats[0]
                sc = g.scores[h] if g.finished else 0.0
                res.append(GameResult(seed=g.seed, settings=g.settings, win=g.finished and sc >= 1,
                                      result=(1 if sc >= 1 else 0) if g.finished else -1, steps=g.steps, seat=h,
                                      players=g.players, opponent=self.opponent_label, score=sc,
                                      scores=g.scores))
            s = summarize(res)
            out.update({k: s[k] for k in ("wins", "win_rate", "ci95", "score", "score_ci95", "fair_share")})
        return out

    def decision_lines(self) -> list[dict]:
        out = []
        for d in self.decs:
            out.append({"id": d.id, **self._where(d), "turn": d.turn, "value": _r(d.value),
                        "win_estimate": _r(d.win_estimate), "drop": _r(-d.td / self.unit) if d.td is not None else None,
                        "action": d.action, "prob": _r(d.probs[d.action]), "bot": d.bot,
                        "probs": [_r(x) for x in d.probs], "q": None if d.q is None else [_r(x) for x in d.q]})
        return out

    def close(self) -> None:
        self.sim.close()


def build_report(cfg: Config, model: ReportModel, *, games: int | None = None, top: int | None = None,
                 opponent: str = "default", follow: int = FOLLOW, rollouts: int | None = None,
                 device: str | None = None, log=None) -> tuple[dict, list[dict]]:
    """Play, flag, rank and render (module docstring); returns (report.json's content, decisions.jsonl's lines)."""
    log = log or (lambda s: print(s, flush=True))
    games = int(games if games is not None else cfg.loop.report_games)
    top = int(top if top is not None else cfg.loop.report_top)
    if games < 1:
        raise ValueError("report: games must be at least 1")
    t0 = time.time()
    rep = _Report(cfg, model, games=games, opponent=opponent, rollouts=rollouts, device=device, follow=follow, log=log)
    try:
        mode = ("single-player" if not rep.multi else "self-play: the model in every seat" if rep.self_play
                else f"the model in one seat (seed % players) against {rep.opponent_label} in the others")
        log(f"report on {rep.schema.game}: {games} held-out games ({mode})")
        rep.play()
        t_play = time.time() - t0
        if rep.has_ref and rep.has_snap:
            rep.compare_bot()
        rep.signals()
        flags = rep.flags()
        items, by_source = rep.items(flags, top)
        doc = {"game": rep.schema.game, "schema_hash": rep.schema.hash, "config": cfg.path,
               "model": model.describe(),
               "games": {"count": len(rep.games), "seeds": [rep.games[0].seed, rep.games[-1].seed],
                         "settings": cfg.settings.get("eval", {}), "mode": mode,
                         "opponent": rep.opponent_label or None, **rep.summary()},
               "units": "result units: 1 = a win minus a loss (reward.win - reward.loss)",
               "scoring": "an item's score is the sum of its sources' scores; each source's best ceil(top / 4) are "
                          "always listed, the rest of the places go to the highest scores",
               "loop": dataclasses.asdict(cfg.loop), "sources": rep.sources_info(flags), "top": top,
               "follow": rep.follow, "items": items, "by_source": by_source,
               "elapsed_s": {"play": round(t_play, 2), "total": round(time.time() - t0, 2)}}
        return doc, rep.decision_lines()
    finally:
        rep.close()


# ---- text ---------------------------------------------------------------------------------------

def _cell(x: Any) -> str:
    if x is None:
        return "-"
    if isinstance(x, float):
        return f"{x:.3f}"
    return str(x).replace("|", "\\|")


def item_markdown(it: dict) -> str:
    g = it["game"]
    seat = f", seat {g['seat']}" if g["players"] > 1 else ""
    lines = [f"### {it['rank']}. seed {g['seed']}{seat}, decision {it['step']}: score {it['score']:.3f}", ""]
    for s in it["sources"]:
        lines.append(f"- **{TITLES[s['source']]}** ({s['score']:.3f}): {s['text']}")
    sets = ", ".join(f"{k}={v}" for k, v in sorted(g["settings"].items()))
    opp = f", against {g['opponent']}" if g.get("opponent") and g["opponent"] != "self" else ""
    lines += ["", f"Game: seed {g['seed']}" + (f" ({sets})" if sets else "") + f"{opp}: {g['result']}, "
              f"{g['decisions']} decisions. Here: the seat's decision {it['turn']}, value {_cell(it['value'])}"
              + (f", implied win chance {it['win_estimate']:.2f}" if it["win_estimate"] is not None else "") + ".", ""]
    st = it["state"]
    if st["describe"]:
        lines += ["State (the simulator's description):", "", "```", st["describe"], "```", ""]
    else:
        lines += ["State (from the schema):", "", "```", st["text"], "```", ""]
    lines += ["| | # | action | prob | lookahead value |", "|---|---:|---|---:|---:|"]
    for a in it["actions"]:
        mark = ", ".join(m for m, on in (("taken", a["taken"]), ("bot", a["bot"]), ("best", a["lookahead_best"])) if on)
        lines.append(f"| {mark} | {a['index']} | {_cell(a['text'])} | {_cell(a['prob'])} | {_cell(a['value'])} |")
    lines += ["", "What followed:", ""]
    for x in it["followed"]:
        who = "model" if x["by"] == "model" else x["by"]
        extra = f" (prob {x['prob']:.3f}, value {x['value']:.3f})" if x.get("prob") is not None else ""
        seat_s = f", seat {x['seat']}" if g["players"] > 1 else ""
        lines.append(f"- decision {x['step']}{seat_s}, {who}: [{x['index']}] {x['action']}{extra}")
    if it["end"]:
        lines.append(f"- {it['end']}")
    return "\n".join(lines) + "\n"


def report_markdown(doc: dict) -> str:
    """report.md, written from report.json's content."""
    m, gm = doc["model"], doc["games"]
    lines = [f"# Mistake report: {doc['game']}", ""]
    who = m.get("checkpoint") or m.get("player")
    lines.append(f"- Model: {who}" + (f" (version {m['version']}" + (", EMA weights" if m.get("ema") else "") + ")"
                                      if m.get("version") is not None else ""))
    lines.append(f"- Config: {doc['config']}")
    lines.append(f"- Games: {gm['count']} held-out seeds {gm['seeds'][0]}..{gm['seeds'][1]}, {gm['mode']}"
                 + (f", settings {gm['settings']}" if gm["settings"] else ""))
    if gm.get("win_rate") is not None:
        lo, hi = gm["ci95"]
        lines.append(f"- Result: {gm['wins']}/{gm['count']} won = {gm['win_rate']:.3f} [{lo:.3f}, {hi:.3f}], mean score "
                     f"{gm['score']:.3f}" + (f" (fair share {gm['fair_share']:.3f})" if gm["fair_share"] < 1 else "")
                     + f", {gm['errors']} errors")
    lines.append(f"- Decisions recorded: {gm['decisions']}")
    lines.append(f"- Scores are in {doc['units']}; {doc['scoring']}.")
    lines += ["", "## Sources", "", "| source | available | flagged | rule |", "|---|---|---:|---|"]
    for s in SOURCES:
        x = doc["sources"][s]
        av = "yes" if x["available"] else f"no: {x.get('why')}"
        if s == "lookahead" and x.get("fallback"):
            av += " (fallback continuation)"
        lines.append(f"| {TITLES[s]} | {av} | {x['flagged']} | {_cell(x['rule'])} |")
    lines += ["", "Best of each source (item number, score):", ""]
    for s in SOURCES:
        top = [f"#{f['item']} ({f['score']:.3f})" if f["item"] else f"seed {f['seed']} decision {f['step']} "
               f"({f['score']:.3f})" for f in doc["by_source"][s][:8]]
        lines.append(f"- {TITLES[s]}: " + (", ".join(top) if top else "none"))
    lines += ["", "## Items", "", "Marks in the action tables: taken (the model's choice), bot (the reference bot's "
              "choice), best (the lookahead's highest value, when above the taken action's). Lookahead values are in "
              "reward units, like the model's value.", ""]
    if not doc["items"]:
        lines.append("No decision was flagged.")
    for it in doc["items"]:
        lines.append(item_markdown(it))
    return "\n".join(lines).rstrip() + "\n"


# ---- command ------------------------------------------------------------------------------------

def default_out(ckpt: str | os.PathLike, version: int | None) -> Path:
    """`<run dir>/report-vNNNNNN` for a checkpoint in a run directory, else `report-<name>` next to it."""
    p = Path(ckpt)
    if p.is_dir():
        return p / (f"report-v{version:06d}" if version is not None else "report")
    base = p.parent.parent if p.parent.name in ("checkpoints", "best") else p.parent
    return base / (f"report-v{version:06d}" if version is not None else f"report-{p.stem}")


def write_report(out: str | os.PathLike, doc: dict, lines: Sequence[dict]) -> dict:
    out = Path(out)
    out.mkdir(parents=True, exist_ok=True)
    doc = {**doc, "files": {"json": "report.json", "text": "report.md", "decisions": "decisions.jsonl"}}
    tmp = out / "report.json.tmp"
    tmp.write_text(json.dumps(doc, indent=1, default=str))
    os.replace(tmp, out / "report.json")
    (out / "report.md").write_text(report_markdown(json.loads((out / "report.json").read_text())))
    with open(out / "decisions.jsonl", "w") as f:
        for x in lines:
            f.write(json.dumps(x) + "\n")
    return doc


def main(argv: list[str] | None = None) -> int:
    from ..cli import add_config_args, load_config_args
    ap = argparse.ArgumentParser(prog="alphaarena report",
                                 description="Rank a checkpoint's likely mistakes on held-out games, with readable replays.")
    add_config_args(ap)
    ap.add_argument("--checkpoint", required=True, help="a checkpoint file or run directory (its checkpoints/latest.pt)")
    ap.add_argument("--games", type=int, help="held-out games to play (default [loop] report_games)")
    ap.add_argument("--top", type=int, help="items to list (default [loop] report_top)")
    ap.add_argument("--out", help="output directory (default <run dir>/report-vNNNNNN)")
    ap.add_argument("--opponent", default="default",
                    help="multiplayer: the other seats: `reference` (the default when the simulator has a reference "
                         "bot, else random), `random`, a checkpoint, or `self` (self-play: the model in every seat)")
    ap.add_argument("--follow", type=int, default=FOLLOW, help=f"later decisions shown per item (default {FOLLOW})")
    ap.add_argument("--rollouts", type=int, help="reference-bot rollouts per branch when play is random "
                                                 "(default [loop] report_rollouts)")
    ap.add_argument("--device", help="device for the model (default eval.device)")
    ap.add_argument("--quiet", action="store_true", help="print only the summary")
    args = ap.parse_args(argv)
    cfg = load_config_args(args)
    log = (lambda s: None) if args.quiet else (lambda s: print(s, flush=True))
    try:
        from ..eval.play import load_model_player
        if not Path(args.checkpoint).exists():
            raise ValueError(f"no checkpoint {args.checkpoint}")
        player = load_model_player(cfg, args.checkpoint, device=args.device)
        out = Path(args.out) if args.out else default_out(args.checkpoint, player.info.get("version"))
        doc, lines = build_report(cfg, NetModel(player), games=args.games, top=args.top, opponent=args.opponent,
                                  follow=args.follow, rollouts=args.rollouts, device=args.device, log=log)
        write_report(out, doc, lines)
    except (OSError, ValueError) as e:
        print(f"alphaarena report: {e}", file=sys.stderr)
        return 1
    flagged = ", ".join(f"{TITLES[s]} {doc['sources'][s]['flagged']}" for s in SOURCES if doc["sources"][s]["available"])
    print(f"report: {doc['games']['decisions']} decisions in {doc['games']['count']} games; flagged: {flagged}; "
          f"{len(doc['items'])} items -> {out / 'report.md'}, {out / 'report.json'}")
    return 0
