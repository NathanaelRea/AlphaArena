"""Generic lookahead hints (PRD H2): for each legal action, what happens if it is taken and a short default
continuation is played. Works for any simulator with `snapshot_restore`; configured by `[hints.lookahead]`
(docs/config.md).

For every frame it hints (see `only_when`, `max_actions`), `LookaheadHints.compute` snapshots the game once,
then for each legal action (a **lookahead**): restores the snapshot into a scratch env (`sim.scratch_ids`,
spare envs of the same simulator instance), takes the action, plays the continuation, reads the frame and
compares it with the frame it started from. The game envs are only snapshotted, never stepped, so games play
exactly as they would without hints.

**Batching.** The lookaheads of every frame in one `compute` call share the scratch envs: each round is one
`restore` (lookaheads starting in the free scratch envs), one `step_observe` (every running lookahead takes
its next step), and at most one `reference_actions` call. A scratch env whose lookahead ends takes the next
waiting one, so a batch larger than the scratch envs is processed in a stream rather than in chunks.

**The continuation.** After the candidate action, at each decision point:

- the game ended: stop. `la_win` is the acting seat's score (1 win, 0 loss, a share for a tie) and
  `la_loss` is 1 minus it.
- the acting seat decides (`to_play` is the seat whose frame is being hinted): its frame is recorded (the
  deltas are read from the last recorded frame). Then it continues with `policy` (`action_types`: the first
  legal action of the first listed type that has one; `reference`: the simulator's reference bot; `first`:
  action 0) for at most `max_steps` steps, and stops when the policy has no action (no listed type legal).
- `stop_after`: once the acting seat has taken an action of one of these types (the candidate action
  included), the lookahead stops at the acting seat's next decision, so "end the turn" reads the start of
  its next turn whichever action was the candidate. In multiplayer games it stops at the acting seat's next
  decision at which a `stop_after` action is legal (its next turn); its decisions before that (answering
  another seat's offer) are played like the other seats'.
- multiplayer, another seat decides: `others` says how it plays (`reference`: the reference bot; `policy`:
  the same rule as the acting seat; `first`: action 0; `stop`: the lookahead ends there), for at most
  `max_other_steps` steps of other seats per lookahead.

Frames are encoded from the acting seat's perspective (protocol P8), and only the acting seat's own frames
are recorded, so every delta is read from its point of view. When no frame of the acting seat came after
the candidate action (the game ended, or the others' steps ran out), the deltas are 0.

**Fields** (action fields, `hint_group = "lookahead"`, in this order):

- `la_delta_<type>_<field>` for each `fields` entry `"type.field"`: the change of the field summed over
  the entities of that type; `"type[i].field"` reads entity i (0 if absent) and gives
  `la_delta_<type><i>_<field>` (in multiplayer games entity 0 of a per-seat type is by convention the acting
  seat, so `"seat[0].points"` is its own points). Fields must be float or bool and not privileged; the delta
  keeps the field's input transform.
- `la_removed_<type>` for each `entities_removed` type: the drop in the number of entities of that type
  (negative when entities were added).
- `la_win`, `la_loss` (with `game_over`): above.
- `la_error`: 1 when the lookahead hit a simulator error (the action's other hint fields are then 0). An
  error never stops training; errors are counted in `stats()["hint_errors"]`.

Frames skipped by `only_when` or `max_actions` get all zeros.

**Hidden information.** A lookahead plays the real game forward from a snapshot, RNG included, so chance
(draws, dice, enemy moves) comes out as it will in the game, and other seats' moves depend on their hidden
hands. The hints can therefore carry information the acting seat could not see; the paired trial (L4)
decides whether they help, and evaluation computes them the same way.
"""
from __future__ import annotations

import re
import time
from collections import deque
from dataclasses import dataclass
from typing import TYPE_CHECKING

import numpy as np

from ..schema import NAME_RE, Field, Norm, Schema, allocate_buffers

if TYPE_CHECKING:
    from ..config import LookaheadConfig
    from ..sim import VecSim

GROUP = "lookahead"
POLICIES = ("action_types", "reference", "first")
OTHERS = ("reference", "policy", "first", "stop")
STAT_KEYS = ("hint_seconds", "hint_calls", "hint_decisions", "hint_frames", "hint_skipped", "hint_lookaheads",
             "hint_sim_steps", "hint_rounds", "hint_errors")
DEFAULT_SCRATCH_PER_ENV = 32
MAX_DEFAULT_SCRATCH = 1024

_FIELD_RE = re.compile(r"^([a-z][a-z0-9_]*)(?:\[(\d+)\])?\.([a-z][a-z0-9_]*)$")


def default_scratch_envs(la: "LookaheadConfig", n_envs: int) -> int:
    """Scratch envs for `n_envs` game envs: `scratch_envs`, or enough for `max_actions` (32 without a
    limit) lookaheads per env, at most 1024."""
    if la.scratch_envs > 0:
        return int(la.scratch_envs)
    per = la.max_actions if la.max_actions > 0 else DEFAULT_SCRATCH_PER_ENV
    return int(max(1, min(n_envs * per, MAX_DEFAULT_SCRATCH)))


@dataclass(frozen=True)
class _Delta:
    type: str                   # entity type
    column: int                 # field column in the type's field array
    index: int | None           # entity index, or None for the sum over entities
    capacity: int


class LookaheadError(ValueError):
    """`[hints.lookahead]` does not fit the simulator's schema."""


class LookaheadHints:
    """The H2 hint provider (`hints.HintProvider`). Construction needs only the schema (the learner builds
    one for its input spec); `compute` needs a `VecSim` with scratch envs."""

    def __init__(self, cfg: "LookaheadConfig", schema: Schema):
        self.cfg, self.schema = cfg, schema
        game = schema.game

        def bad(msg: str) -> LookaheadError:
            return LookaheadError(f"[hints.lookahead] for {game!r}: {msg}")

        if cfg.forbid_private_state and (any(f.privileged for t in schema.entity_types for f in t.fields)
                                         or any(f.privileged for f in schema.action_fields)):
            raise bad("exact snapshots can expose hidden information. Set forbid_private_state=false "
                      "only for privileged diagnostics")
        if not schema.has("snapshot_restore"):
            raise bad("needs the simulator capability snapshot_restore")
        if cfg.policy not in POLICIES:
            raise bad(f"policy {cfg.policy!r} not in {POLICIES}")
        if cfg.others not in OTHERS:
            raise bad(f"others {cfg.others!r} not in {OTHERS}")
        for k in ("max_steps", "max_other_steps", "max_actions", "scratch_envs"):
            v = getattr(cfg, k)
            if not isinstance(v, int) or isinstance(v, bool) or v < 0:
                raise bad(f"{k} must be an int >= 0, got {v!r}")
        self.multiplayer = schema.multiplayer
        uses_ref = cfg.policy == "reference" or (self.multiplayer and (
            cfg.others == "reference" or (cfg.others == "policy" and cfg.policy == "reference")))
        if uses_ref and not schema.has("reference_bot"):
            raise bad("the continuation uses the reference bot (policy or others = \"reference\"), but the "
                      "simulator lacks the capability reference_bot")
        type_index = {a.name: i for i, a in enumerate(schema.action_types)}

        def action_types(key: str) -> np.ndarray:
            names = list(getattr(cfg, key))
            unknown = [n for n in names if n not in type_index]
            if unknown:
                raise bad(f"{key}: unknown action types {unknown}; the schema has {list(type_index)}")
            return np.array([type_index[n] for n in names], np.int32)

        self._prio = action_types("action_types")
        self._stop_after = action_types("stop_after")
        self._only_when = action_types("only_when") if cfg.only_when else None
        needs_types = cfg.max_steps > 0 or (self.multiplayer and cfg.others == "policy")
        if cfg.policy == "action_types" and needs_types and not len(self._prio):
            raise bad("policy = \"action_types\" needs action_types (such as [\"end_turn\"])")

        fields: list[Field] = []
        self._deltas: list[_Delta] = []
        for spec in cfg.fields:
            m = _FIELD_RE.match(spec) if isinstance(spec, str) else None
            if m is None:
                raise bad(f"fields: {spec!r} is not \"type.field\" or \"type[i].field\"")
            tname, idx, fname = m.group(1), m.group(2), m.group(3)
            try:
                et = schema.entity(tname)
                col = et.field_index(fname)
            except KeyError as e:
                raise bad(f"fields: {spec!r}: {e.args[0]}") from None
            f = et.fields[col]
            if f.kind not in ("float", "bool"):
                raise bad(f"fields: {spec!r} is a {f.kind} field; only float and bool fields have a delta")
            if f.privileged:
                raise bad(f"fields: {spec!r} is privileged; its delta would show the policy hidden information")
            index = None if idx is None else int(idx)
            if index is not None and index >= et.capacity:
                raise bad(f"fields: {spec!r}: entity {index} is past the capacity {et.capacity} of {tname!r}")
            where = f"{tname}{index}" if index is not None else tname
            self._deltas.append(_Delta(tname, col, index, et.capacity))
            what = f"entity {index} of type {tname}" if index is not None else f"summed over {tname} entities"
            fields.append(Field(f"la_delta_{where}_{fname}", "float", hint_group=GROUP,
                                norm=f.norm if f.norm.kind != "none" else Norm(),
                                description=f"lookahead: change of {fname} ({what})"))
        self._removed: list[str] = []
        for tname in cfg.entities_removed:
            try:
                schema.entity(tname)
            except KeyError:
                raise bad(f"entities_removed: no entity type {tname!r}") from None
            self._removed.append(tname)
            fields.append(Field(f"la_removed_{tname}", "float", hint_group=GROUP,
                                description=f"lookahead: drop in the number of {tname} entities"))
        if cfg.game_over:
            fields.append(Field("la_win", "float", hint_group=GROUP,
                                description="lookahead: the game ended; the acting seat's score"))
            fields.append(Field("la_loss", "float", hint_group=GROUP,
                                description="lookahead: the game ended; 1 minus the acting seat's score"))
        if not fields:
            raise bad("no hint fields: set fields, entities_removed or game_over")
        fields.append(Field("la_error", "bool", hint_group=GROUP,
                            description="lookahead: the simulator failed during the lookahead"))
        names = [f.name for f in fields]
        dup = sorted({n for n in names if names.count(n) > 1})
        if dup:
            raise bad(f"fields give duplicate names {dup}")
        clash = set(names) & {f.name for f in schema.action_fields}
        if clash:
            raise bad(f"hint names {sorted(clash)} clash with the schema's action fields")
        for n in names:
            if not NAME_RE.match(n):
                raise bad(f"hint name {n!r} must match {NAME_RE.pattern}")
        self.fields = fields
        self.n_deltas, self.n_removed = len(self._deltas), len(self._removed)
        self._stats: dict[str, float] = dict.fromkeys(STAT_KEYS, 0)
        self._stats["hint_seconds"] = 0.0
        self.recent_errors: deque[str] = deque(maxlen=20)
        self._bufs: dict[str, np.ndarray] | None = None

    # ---- HintProvider ---------------------------------------------------------------------------
    def stats(self) -> dict:
        """Cumulative counters: seconds in `compute`, calls, decisions (frames passed in), frames looked
        ahead from, frames skipped (only_when, max_actions), lookaheads, simulator steps and rounds in scratch
        envs, lookaheads that hit a simulator error."""
        return dict(self._stats)

    def compute(self, sim: "VecSim", env_ids: np.ndarray, bufs: dict[str, np.ndarray], rows: np.ndarray) -> np.ndarray:
        t0 = time.perf_counter()
        env_ids = np.asarray(env_ids, np.int32)
        rows = np.asarray(rows, np.int64)
        out = np.zeros((len(env_ids), sim.schema.max_actions, len(self.fields)), np.float32)
        st = self._stats
        st["hint_calls"] += 1
        st["hint_decisions"] += len(env_ids)
        try:
            if len(env_ids):
                self._compute(sim, env_ids, bufs, rows, out)
        finally:
            st["hint_seconds"] += time.perf_counter() - t0
        return out

    # ---- internals ------------------------------------------------------------------------------
    def _note(self, n: int, msg: str) -> None:
        self._stats["hint_errors"] += n
        self.recent_errors.append(msg)

    def _values(self, b: dict[str, np.ndarray], rows: np.ndarray) -> tuple[np.ndarray, np.ndarray]:
        """[len(rows), deltas] field values and [len(rows), removed] entity counts of the frames in `rows`."""
        m = len(rows)
        V = np.zeros((m, self.n_deltas), np.float64)
        counts: dict[str, np.ndarray] = {}

        def count(t: str) -> np.ndarray:
            if t not in counts:
                counts[t] = b[f"{t}.count"][rows].astype(np.int64)
            return counts[t]

        for j, d in enumerate(self._deltas):
            c = count(d.type)
            if d.index is None:
                vals = b[f"{d.type}.fields"][rows, :, d.column]
                V[:, j] = np.where(np.arange(d.capacity) < c[:, None], vals, 0.0).sum(1)
            else:
                V[:, j] = np.where(c > d.index, b[f"{d.type}.fields"][rows, d.index, d.column], 0.0)
        C = np.zeros((m, self.n_removed), np.float64)
        for j, t in enumerate(self._removed):
            C[:, j] = count(t)
        return V, C

    def _has(self, b: dict[str, np.ndarray], rows: np.ndarray, types: np.ndarray) -> np.ndarray:
        """bool[len(rows)]: the frame has a legal action of one of `types`."""
        A = b["actions.type"].shape[1]
        valid = np.arange(A) < b["actions.count"][rows][:, None]
        return (np.isin(b["actions.type"][rows], types) & valid).any(1)

    def _by_types(self, b: dict[str, np.ndarray], rows: np.ndarray) -> np.ndarray:
        """The first legal action of the first `action_types` entry that has one, or -1, for each row."""
        A = b["actions.type"].shape[1]
        types = b["actions.type"][rows]
        valid = np.arange(A) < b["actions.count"][rows][:, None]
        choice = np.full(len(rows), -1, np.int64)
        for t in self._prio:
            hit = (types == t) & valid
            new = hit.any(1) & (choice < 0)
            if new.any():
                choice[new] = hit[new].argmax(1)
        return choice

    def _compute(self, sim: "VecSim", env_ids: np.ndarray, bufs: dict[str, np.ndarray], rows: np.ndarray,
                 out: np.ndarray) -> None:
        st, cfg = self._stats, self.cfg
        A = sim.schema.max_actions
        cnt = np.clip(bufs["actions.count"][rows], 0, A).astype(np.int64)
        ok = cnt > 0
        if self._only_when is not None:
            ok &= self._has(bufs, rows, self._only_when)
        if cfg.max_actions:
            ok &= cnt <= cfg.max_actions
        fr = np.flatnonzero(ok)                             # frames looked ahead from (positions in env_ids)
        st["hint_skipped"] += int((cnt > 0).sum()) - len(fr)
        if not len(fr):
            return
        scratch = sim.scratch_ids
        if not len(scratch):
            raise ValueError("lookahead hints need scratch envs: make_sim(cfg, n_envs, "
                             "scratch=hints.scratch_envs(cfg, n_envs))")
        if self._bufs is None or self._bufs["to_play"].shape[0] != len(scratch):
            self._bufs = allocate_buffers(sim.schema, len(scratch))
        st["hint_frames"] += len(fr)
        fr_rows = rows[fr]
        V0, C0 = self._values(bufs, fr_rows)
        seat = bufs["to_play"][fr_rows].astype(np.int64)
        pc = cnt[fr]
        P = int(pc.sum())
        pf = np.repeat(np.arange(len(fr)), pc)             # frame (index into fr) of each lookahead
        start = np.zeros(len(fr), np.int64)
        np.cumsum(pc[:-1], out=start[1:])
        pa = np.arange(P) - start[pf]                       # its candidate action
        ptype = bufs["actions.type"][fr_rows[pf], pa]
        st["hint_lookaheads"] += P
        V, C = V0[pf].copy(), C0[pf].copy()
        win, loss = np.zeros(P), np.zeros(P)
        err = np.zeros(P, bool)
        try:
            handles = sim.snapshot(env_ids[fr])
        except Exception as e:                              # noqa: BLE001 - a simulator failure must not stop play
            err[:] = True
            self._note(P, f"snapshot: {type(e).__name__}: {e}")
        else:
            try:
                self._run(sim, scratch, handles, pf, pa, ptype, seat, V, C, win, loss, err)
            finally:
                try:
                    sim.release(handles)
                except Exception as e:                      # noqa: BLE001
                    self._note(0, f"release: {type(e).__name__}: {e}")
        block = np.zeros((P, len(self.fields)), np.float32)
        D, R = self.n_deltas, self.n_removed
        block[:, :D] = V - V0[pf]
        block[:, D:D + R] = C0[pf] - C
        if cfg.game_over:
            block[:, D + R] = win
            block[:, D + R + 1] = loss
        block[err] = 0.0
        block[err, -1] = 1.0
        out[fr[pf], pa] = block

    def _run(self, sim, scratch, handles, pf, pa, ptype, seat, V, C, win, loss, err) -> None:
        """Play every lookahead to its end in the scratch envs, writing the last own frame's values into V
        and C, the outcome into win / loss, and errors into err."""
        st, cfg, ob = self._stats, self.cfg, self._bufs
        P, K = len(pf), len(scratch)
        pseat = seat[pf]
        slot = np.full(K, -1, np.int64)                     # lookahead running in each scratch env
        act = np.zeros(K, np.int32)                         # its next action
        own_steps = np.zeros(P, np.int64)
        other_steps = np.zeros(P, np.int64)
        ended = np.isin(ptype, self._stop_after)            # took a stop_after action: stop at its next turn
        single = not self.multiplayer
        nxt = 0
        while True:
            free = np.flatnonzero(slot < 0)
            if nxt < P and len(free):
                take = free[:P - nxt]
                new = np.arange(nxt, nxt + len(take))
                nxt += len(take)
                try:
                    sim.restore(scratch[take], handles[pf[new]])
                except Exception as e:                      # noqa: BLE001
                    err[new] = True
                    self._note(len(new), f"restore: {type(e).__name__}: {e}")
                else:
                    slot[take] = new
                    act[take] = pa[new]
            live = np.flatnonzero(slot >= 0)
            if not len(live):
                if nxt >= P:
                    break
                continue
            p = slot[live]
            m = len(live)
            try:
                res, _ = sim.step_observe(scratch[live], act[live], ob)
            except Exception as e:                          # noqa: BLE001
                err[p] = True
                slot[live] = -1
                self._note(m, f"step: {type(e).__name__}: {e}")
                continue
            st["hint_sim_steps"] += m
            st["hint_rounds"] += 1
            bad = res.error
            if bad.any():
                err[p[bad]] = True
                self._note(int(bad.sum()), "; ".join(msg for _, msg in res.errors[:3]))
            fin = res.done & ~bad
            if fin.any():
                sc = res.scores[np.flatnonzero(fin), pseat[p[fin]]].astype(np.float64)
                win[p[fin]] = sc
                loss[p[fin]] = 1.0 - sc
            go = ~res.done
            own = go & (ob["to_play"][:m].astype(np.int64) == pseat[p])
            if own.any():
                o = np.flatnonzero(own)
                V[p[o]], C[p[o]] = self._values(ob, o)
            # who decides next, and how
            stop_here = np.zeros(m, bool)
            if ended.any():
                e_own = own & ended[p]
                if e_own.any():
                    if single:
                        stop_here |= e_own
                    else:
                        o = np.flatnonzero(e_own)
                        stop_here[o[self._has(ob, o, self._stop_after)]] = True
            mine = own & ~ended[p] & ~stop_here             # the acting seat continues with `policy`
            theirs = go & ~mine & ~stop_here                # other seats (and the acting seat's turn-out decisions)
            stop_here |= mine & (own_steps[p] >= cfg.max_steps)
            mine &= ~stop_here
            if cfg.others == "stop":
                stop_here |= theirs
                theirs[:] = False
            else:
                over = theirs & (other_steps[p] >= cfg.max_other_steps)
                stop_here |= over
                theirs &= ~over
            rule_mine = cfg.policy
            rule_theirs = cfg.policy if cfg.others == "policy" else cfg.others
            choice = np.full(m, -1, np.int64)
            need_ref = np.zeros(m, bool)
            for sel, rule in ((mine, rule_mine), (theirs, rule_theirs)):
                if not sel.any():
                    continue
                if rule == "first":
                    choice[sel] = 0
                elif rule == "action_types":
                    choice[sel] = self._by_types(ob, np.flatnonzero(sel))
                else:
                    need_ref |= sel
            if need_ref.any():
                q = np.flatnonzero(need_ref)
                try:
                    choice[q] = sim.reference_actions(scratch[live[q]])
                except Exception as e:                      # noqa: BLE001
                    err[p[q]] = True
                    self._note(len(q), f"reference_actions: {type(e).__name__}: {e}")
                    choice[q] = -1
                else:
                    wrong = (choice[q] < 0) | (choice[q] >= ob["actions.count"][q])
                    if wrong.any():
                        err[p[q[wrong]]] = True
                        self._note(int(wrong.sum()), f"reference_actions gave {choice[q[wrong]][:3].tolist()}, "
                                                     f"outside the legal actions")
                        choice[q[wrong]] = -1
            go_on = (mine | theirs) & (choice >= 0) & ~err[p]
            if go_on.any():
                g = np.flatnonzero(go_on)
                gm = g[mine[g]]
                own_steps[p[gm]] += 1
                if len(self._stop_after) and len(gm):
                    ended[p[gm]] |= np.isin(ob["actions.type"][gm, choice[gm]], self._stop_after)
                other_steps[p[g[~mine[g]]]] += 1
                act[live[g]] = choice[g]
            slot[live[~go_on]] = -1
