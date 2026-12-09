"""`alphaarena schema CONFIG` and `alphaarena check CONFIG` (protocol section 8).

`check` plays games with random legal actions and checks, for any simulator:
- every frame with `frames.validate_row`; that `to_play` is a seat of that game (its `players` setting);
  that finished games have empty frames with `to_play` 0;
- every step's outcome: status 0 or -1; scores and scalars 0 while the game runs; when it ends, per-seat
  scores in [0, 1] (0 or 1 in single-player games) that are 0 for seats the game does not have, with the
  win shared equally (the winners' scores sum to 1) or no winner at all;
- that `encode_into`, the binary frames (`encode_frames`) and, with `json_frames`, the JSON frames agree;
- with `deterministic_seed`: every game replayed from its seed, settings and actions gives byte-identical
  frames and the same outcome (the PRD's determinism check);
- with `snapshot_restore`: restoring a mid-game snapshot into another env (and again into the same env)
  reproduces the continuation;
- with `reference_bot`: the bot's choices are legal for every seat, and it plays games to the end (its win
  rate is reported; in multiplayer games, playing every seat, and one seat against random play);
- with `describe`: text;
- the error path (P7): an invalid action ends only that game, with status -1 and a message, and is counted.
Exit status 0 and a JSON summary on success; 1 and a readable list of problems on failure.
"""
from __future__ import annotations

import argparse
import json
import sys
import time
from collections import deque
from dataclasses import dataclass, field

import numpy as np

from ..frames import FrameError, decode_frames_into, encode_frame, frame_views, json_into, validate_row
from ..schema import Schema, SchemaError, allocate_buffers
from . import load_schema_json, make_sim
from .backend import SimulatorError
from .vec import SettingsError, StepResult, VecSim, players_of, random_actions, sample_settings, validate_settings


# ---- schema ------------------------------------------------------------------------------------

def schema_info(schema: Schema) -> dict:
    return {
        "game": schema.game, "game_version": schema.game_version, "protocol_version": schema.protocol_version,
        "hash": schema.hash, "capabilities": sorted(schema.capabilities),
        "entity_types": {t.name: {"capacity": t.capacity, "names": t.names, "fields": [f.name for f in t.fields]}
                         for t in schema.entity_types},
        "action_types": {a.name: {"slots": [s.name for s in a.slots], "names": a.names} for a in schema.action_types},
        "action_fields": [f.name for f in schema.action_fields], "max_actions": schema.max_actions,
        "outcome_scalars": list(schema.outcome_scalars),
        "players": {"min": schema.min_players, "max": schema.max_players},
        "settings": {s.name: {"kind": s.kind, "default": s.default} for s in schema.settings},
        "name_lists": {k: len(v) for k, v in schema.name_lists.items()},
    }


def schema_summary(schema: Schema) -> str:
    def ftag(f) -> str:
        tags = [f.kind if f.kind != "cat" else f"cat[{f.names or f.size}]"]
        if f.kind == "ref":
            tags = [f"ref->{f.target}"]
        if f.privileged:
            tags.append("privileged")
        if f.hint_group:
            tags.append(f"hint:{f.hint_group}")
        return f"{f.name} ({', '.join(tags)})"

    lines = [f"{schema.game} {schema.game_version}  (protocol {schema.protocol_version})",
             f"hash          {schema.hash}",
             f"capabilities  {', '.join(sorted(schema.capabilities)) or '(none)'}",
             "name lists    " + (", ".join(f"{k} ({len(v)})" for k, v in schema.name_lists.items()) or "(none)"),
             "entity types:"]
    for t in schema.entity_types:
        lines.append(f"  {t.name} x{t.capacity}" + (f" ids from {t.names}" if t.names else "") + ": "
                     + ", ".join(ftag(f) for f in t.fields))
    lines.append(f"action types (max {schema.max_actions} actions, {schema.max_slots} slots):")
    for a in schema.action_types:
        slots = ", ".join(f"{s.name}->{s.target}{'?' if s.optional else ''}" for s in a.slots)
        lines.append(f"  {a.name}({slots})" + (f" ids from {a.names}" if a.names else ""))
    if schema.action_fields:
        lines.append("action fields: " + ", ".join(ftag(f) for f in schema.action_fields))
    lines.append("outcome scalars: " + (", ".join(schema.outcome_scalars) or "(none)"))
    if schema.multiplayer:
        lo, hi = schema.min_players, schema.max_players
        lines.append(f"players: {lo}" + (f" to {hi} (setting `players`)" if lo < hi else "") + ", one score per seat")
    if schema.settings:
        lines.append("settings: " + ", ".join(
            f"{s.name} ({s.kind}" + (f" {list(s.values)}" if s.kind == "cat" else f" {s.min}..{s.max}")
            + f", default {s.default})" for s in schema.settings))
    return "\n".join(lines)


def schema_main(argv: list[str]) -> int:
    from ..cli import add_config_args, load_config_args
    ap = argparse.ArgumentParser(prog="alphaarena schema", description="Load and validate a simulator's schema; "
                                 "print its hash and a summary.")
    add_config_args(ap)
    ap.add_argument("--json", metavar="OUT", help="also write the summary as JSON ('-' for stdout)")
    ap.add_argument("--raw", metavar="OUT", help="write the schema JSON as the simulator sent it")
    args = ap.parse_args(argv)
    cfg = load_config_args(args)
    try:
        text = load_schema_json(cfg.simulator, cfg.path)
        schema = Schema.from_json(text)
    except (SimulatorError, SchemaError, json.JSONDecodeError) as e:
        print(f"alphaarena schema: {type(e).__name__}: {e}", file=sys.stderr)
        return 1
    if args.json != "-":
        print(schema_summary(schema))
    if args.json:
        _write_json(args.json, schema_info(schema))
    if args.raw:
        with open(args.raw, "w") as f:
            f.write(text)
    return 0


def _write_json(out: str, obj: dict) -> None:
    text = json.dumps(obj, indent=1, sort_keys=False)
    if out == "-":
        print(text)
    else:
        with open(out, "w") as f:
            f.write(text + "\n")


# ---- check -------------------------------------------------------------------------------------

@dataclass
class GameRecord:
    seed: int
    settings: dict
    players: int = 1                                    # seats in this game
    frames: list[bytes] = field(default_factory=list)   # binary frame before each action
    actions: list[int] = field(default_factory=list)
    status: int | None = None                           # 0 ended normally, -1 error; None: not finished (cut or abandoned)
    scores: list[float] | None = None                   # per seat (schema.max_players)
    scalars: list[list[float]] | None = None            # per seat, per outcome scalar
    invalid: bool = False
    note: str = ""

    def label(self) -> str:
        s = ", ".join(f"{k}={v}" for k, v in self.settings.items())
        return f"seed {self.seed}" + (f" ({s})" if s else "") + (f", {self.note}" if self.note else "")

    def end(self, res: StepResult, j: int) -> None:
        """Record row j of a step result as this game's outcome."""
        self.status, self.scores, self.scalars = int(res.status[j]), res.scores[j].tolist(), res.scalars[j].tolist()

    def outcome(self) -> tuple:
        return self.status, self.scores, self.scalars


def frame_diff(schema: Schema, a: bytes, b: bytes) -> str:
    """Where two binary frames first differ, readably."""
    try:
        va, _ = frame_views(schema, a)
        vb, _ = frame_views(schema, b)
    except FrameError as e:
        return f"undecodable frame: {e}"
    for k, x in va.items():
        y = vb[k]
        if isinstance(x, int):
            if x != y:
                return f"{k} {x} vs {y}"
            continue
        if x.shape != y.shape:
            return f"{k} shape {x.shape} vs {y.shape}"
        ne = np.argwhere(x.view(np.uint32) != y.view(np.uint32)) if x.size else np.zeros((0, 1))
        if ne.size:
            i = tuple(ne[0].tolist())
            where = f"{k}[{i[0]}]"
            if len(i) > 1:
                t, _, part = k.partition(".")
                names = ([f.name for f in schema.action_fields] if t == "actions" else
                         [f.name for f in schema.entity(t).fields]) if part == "fields" else None
                where += f".{names[i[1]]}" if names else f"[{i[1]}]"
            return f"{where}: {x[i].item()!r} vs {y[i].item()!r}"
    return "frames differ"


class Checker:
    def __init__(self, sim: VecSim, settings_spec: dict | None, games: int, seed: int, max_steps: int,
                 snapshot_tests: int = 32, reference_games: int = 100, max_failures: int = 50):
        self.sim, self.schema = sim, sim.schema
        self.n_games, self.seed, self.max_steps = games, seed, max_steps
        self.snapshot_tests, self.reference_games = snapshot_tests, reference_games
        self.rng = np.random.default_rng(seed)
        self.spec = settings_spec or {}
        self.failures: list[str] = []
        self.n_failures = 0
        self.max_failures = max_failures
        self.summary: dict = {}
        E = sim.n_envs
        self.pbufs = allocate_buffers(self.schema, E)    # binary parity
        self.jbufs = allocate_buffers(self.schema, E)    # JSON parity

    def fail(self, msg: str) -> None:
        self.n_failures += 1
        if len(self.failures) < self.max_failures:
            self.failures.append(msg)

    # -- phases
    def run(self) -> dict:
        t0 = time.perf_counter()
        s, sim = self.schema, self.sim
        self.summary.update(game=s.game, game_version=s.game_version, schema_hash=s.hash, backend=sim.kind,
                            capabilities=sorted(s.capabilities), games=self.n_games, envs=sim.n_envs, seed=self.seed)
        if s.multiplayer:
            self.summary["players"] = {"min": s.min_players, "max": s.max_players}
        records = self._make_records(self.n_games, self.seed)
        self._phase("random_play", lambda: self._random_play(records))
        if s.has("deterministic_seed"):
            self._phase("determinism", lambda: self._determinism(records))
        else:
            self.summary["determinism"] = "skipped: no deterministic_seed capability"
        if s.has("snapshot_restore"):
            self._phase("snapshot", lambda: self._snapshots(records))
        else:
            self.summary["snapshot"] = "skipped: no snapshot_restore capability"
        if s.has("reference_bot"):
            self._phase("reference_bot", lambda: self._reference(records))
        self._phase("error_path", self._error_path)
        self.summary["seconds"] = round(time.perf_counter() - t0, 3)
        self.summary["ok"] = self.n_failures == 0
        self.summary["n_failures"] = self.n_failures
        self.summary["failures"] = self.failures
        return self.summary

    def _phase(self, name: str, fn) -> None:
        try:
            out = fn()
            if out is not None:
                self.summary[name] = out
        except Exception as e:      # a simulator raising on a valid call is a failure to report, not a crash
            self.fail(f"{name}: a simulator call raised {type(e).__name__}: {e}")
            self.summary[name] = "aborted"

    def _make_records(self, n: int, seed: int) -> list[GameRecord]:
        recs = []
        for g in range(n):
            st = validate_settings(self.schema, sample_settings(self.spec, self.rng))
            recs.append(GameRecord(seed=seed + g, settings=st, players=players_of(self.schema, st)))
        return recs

    def _reset(self, envs: np.ndarray, recs: list[GameRecord]) -> None:
        self.sim.reset(envs, [r.seed for r in recs], [r.settings for r in recs])

    # -- per-frame and per-step rules
    def _frame_errors(self, bufs: dict, r: int, rec: GameRecord) -> list[str]:
        """validate_row, plus: `to_play` must be a seat of this game, not only below the schema's maximum."""
        errs = validate_row(self.schema, bufs, r)
        tp = int(bufs["to_play"][r])
        if rec.players <= tp < self.schema.max_players:
            errs.insert(0, f"to_play {tp} is not a seat of this {rec.players}-seat game")
        return errs

    def _outcome_errors(self, res: StepResult, j: int, players: int) -> list[str]:
        """Protocol section 5.2 rules for row j of a step result in a game with `players` seats."""
        st, sc, sk = int(res.status[j]), res.scores[j], res.scalars[j]
        if st not in (0, -1):
            return [f"status {st} is not 0 or -1"]
        if not res.done[j]:
            return ["scores or scalars are not 0 while the game runs"] if sc.any() or sk.any() else []
        if st != 0:
            return []
        errs = []
        if not np.isfinite(sc).all() or not np.isfinite(sk).all():
            return [f"non-finite scores {sc.tolist()} or scalars"]
        live = sc[:players]
        if (live < 0).any() or (live > 1).any():
            errs.append(f"scores {live.tolist()} outside [0, 1]")
        if sc[players:].any() or sk[players:].any():
            errs.append(f"seats past the game's {players} have nonzero scores or scalars")
        if players == 1:
            if live[0] not in (0.0, 1.0):
                errs.append(f"single-player score {live[0]} is not 1 (win) or 0 (loss)")
        else:
            won = live[live > 0]
            if won.size and (abs(float(won.sum()) - 1.0) > 1e-4 or float(won.max() - won.min()) > 1e-4):
                errs.append(f"scores {live.tolist()} are not well formed: the winners must share 1 equally "
                            "(1 win, 0 loss, a share for a tie)")
        return errs

    def _check_outcomes(self, res: StepResult, recs: list[GameRecord], what: str) -> None:
        for j, rec in enumerate(recs):
            for e in self._outcome_errors(res, j, rec.players):
                self.fail(f"malformed outcome{what}: {rec.label()}: {e}")

    def _parity(self, envs: np.ndarray, bufs: dict, raws: list[bytes], recs: list[GameRecord], t: list[int]) -> None:
        s, sim, k = self.schema, self.sim, len(envs)
        try:
            decode_frames_into(s, sim.encode_frames(envs), self.pbufs, 0, range(k))
            for r in range(k):
                b = encode_frame(s, self.pbufs, r)
                if b != raws[r]:
                    self.fail(f"binary frames differ from encode_into: {recs[r].label()} step {t[r]}: "
                              f"{frame_diff(s, b, raws[r])}")
            self._counts["binary_parity"] += k
        except FrameError as e:
            self.fail(f"encode_frames gave an undecodable frame batch: {e}")
        if s.has("json_frames"):
            try:
                frames = sim.encode_json(envs)
                if len(frames) != k:
                    raise FrameError(f"{len(frames)} JSON frames for {k} envs")
                for r, f in enumerate(frames):
                    json_into(s, f, self.jbufs, r)
                    b = encode_frame(s, self.jbufs, r)
                    if b != raws[r]:
                        self.fail(f"JSON frames differ from encode_into: {recs[r].label()} step {t[r]}: "
                                  f"{frame_diff(s, b, raws[r])}")
                self._counts["json_parity"] += k
            except (FrameError, KeyError, TypeError, ValueError) as e:
                self.fail(f"encode_json gave an unreadable frame: {type(e).__name__}: {e}")

    def _check_empty(self, envs: np.ndarray, recs: list[GameRecord]) -> None:
        if not len(envs):
            return
        b = self.sim.observe(envs)
        for r, rec in enumerate(recs):
            counts = [int(b[f"{t.name}.count"][r]) for t in self.schema.entity_types] + [int(b["actions.count"][r])]
            if any(counts):
                self.fail(f"finished game's frame is not empty (protocol section 3): {rec.label()}, counts {counts}")
            if int(b["to_play"][r]) != 0:
                self.fail(f"finished game's frame has to_play {int(b['to_play'][r])}, must be 0 (protocol "
                          f"section 3): {rec.label()}")

    def _random_play(self, records: list[GameRecord]) -> dict:
        sim, s, E = self.sim, self.schema, self.sim.n_envs
        self._counts = {"frames": 0, "binary_parity": 0, "json_parity": 0}
        queue = deque(range(len(records)))
        env_game = np.full(E, -1)
        unfinished = described = 0

        def start(envs) -> None:
            take = []
            for e in envs:
                env_game[e] = queue.popleft() if queue else -1
                if env_game[e] >= 0:
                    take.append(e)
            if take:
                self._reset(np.asarray(take, np.int32), [records[env_game[e]] for e in take])

        start(range(E))
        while (env_game >= 0).any():
            envs = np.flatnonzero(env_game >= 0).astype(np.int32)
            k = envs.size
            recs = [records[g] for g in env_game[envs]]
            bufs = sim.observe(envs)
            raws = [encode_frame(s, bufs, r) for r in range(k)]
            steps = [len(rec.actions) for rec in recs]
            ok = np.ones(k, bool)
            for r, rec in enumerate(recs):
                errs = self._frame_errors(bufs, r, rec)
                if errs:
                    self.fail(f"invalid frame: {rec.label()} step {steps[r]}: " + "; ".join(errs[:3]))
                    ok[r] = False
            self._counts["frames"] += k
            self._parity(envs, bufs, raws, recs, steps)
            if s.has("reference_bot"):
                ra = sim.reference_actions(envs)
                bad = np.flatnonzero(ok & ((ra < 0) | (ra >= bufs["actions.count"][:k])))
                for r in bad[:3]:
                    self.fail(f"reference bot chose action {ra[r]} of {bufs['actions.count'][r]} for seat "
                              f"{bufs['to_play'][r]}: {recs[r].label()}")
            if s.has("describe") and described < 5:
                text = sim.describe(int(envs[0]))
                described += 1
                if not isinstance(text, str) or not text.strip():
                    self.fail("describe returned empty text")
            acts = random_actions(bufs, k, self.rng)
            for r, rec in enumerate(recs):
                rec.frames.append(raws[r])
                rec.actions.append(int(acts[r]))
            # invalid frames: abandon those games (no step on a malformed action list)
            for r in np.flatnonzero(~ok):
                recs[r].invalid = True
            live = np.flatnonzero(ok)
            ended = [int(envs[r]) for r in np.flatnonzero(~ok)]
            if live.size:
                res = sim.step(envs[live], acts[live])
                errs = dict(res.errors)
                self._check_outcomes(res, [recs[r] for r in live], "")
                done_envs, done_recs = [], []
                for j, r in enumerate(live.tolist()):
                    rec, e = recs[r], int(envs[r])
                    if res.done[j]:
                        rec.end(res, j)
                        if rec.status == -1:
                            self.fail(f"simulator error during random legal play: {rec.label()} step {steps[r]}: "
                                      f"{errs.get(e, '?')}")
                        done_envs.append(e)
                        done_recs.append(rec)
                    elif len(rec.actions) >= self.max_steps:
                        unfinished += 1
                        ended.append(e)
                self._check_empty(np.asarray(done_envs, np.int32), done_recs)
                ended += done_envs
            start(ended)
        fin = [r for r in records if r.status is not None]
        steps = sum(len(r.actions) for r in records)
        out = {"finished": len(fin), "unfinished": unfinished, "invalid": sum(r.invalid for r in records),
               "errors": sum(r.status == -1 for r in fin)}
        if s.multiplayer:
            out["mean_scores"] = _mean_scores([r for r in fin if r.status == 0])
        else:
            wins = sum(r.status == 0 and r.scores[0] >= 1 for r in fin)
            out.update(wins=wins, losses=sum(r.status == 0 for r in fin) - wins,
                       win_rate=round(wins / max(len(fin), 1), 4))
        out.update(steps=steps, mean_steps=round(steps / max(len(records), 1), 2),
                   frames_validated=self._counts["frames"], binary_parity_frames=self._counts["binary_parity"],
                   json_parity_frames=self._counts["json_parity"])
        return out

    def _replay(self, envs: np.ndarray, recs: list[GameRecord], what: str) -> int:
        """envs[i] sits at recs[i].frames[0]; step through recs[i].actions comparing frames and outcome."""
        sim, s = self.sim, self.schema
        live, t, steps = list(range(len(recs))), 0, 0
        while live:
            ids = envs[live]
            b = sim.observe(ids)
            keep = []
            for r, i in enumerate(live):
                raw = encode_frame(s, b, r)
                if raw != recs[i].frames[t]:
                    self.fail(f"{what}: {recs[i].label()} frame differs at step {t}: {frame_diff(s, raw, recs[i].frames[t])}")
                else:
                    keep.append(i)
            live = keep
            if not live:
                break
            res = sim.step(envs[live], [recs[i].actions[t] for i in live])
            t += 1
            steps += len(live)
            nxt = []
            for j, i in enumerate(live):
                rec = recs[i]
                ended_before = t == len(rec.actions) and rec.status is not None
                if bool(res.done[j]) != ended_before:
                    self.fail(f"{what}: {rec.label()} " + (f"ended at step {t}, originally after {len(rec.actions)}"
                              if res.done[j] else f"originally ended after step {t}, replay goes on"))
                elif res.done[j]:
                    again = GameRecord(rec.seed, rec.settings)
                    again.end(res, j)
                    if again.outcome() != rec.outcome():
                        self.fail(f"{what}: {rec.label()} outcome (status, scores, scalars) {again.outcome()}, "
                                  f"originally {rec.outcome()}")
                elif t < len(rec.actions):
                    nxt.append(i)
            live = nxt
        return steps

    def _determinism(self, records: list[GameRecord]) -> dict:
        E = self.sim.n_envs
        games = [r for r in reversed(records) if r.frames and not r.invalid]   # reversed: other envs than before
        steps = 0
        for i in range(0, len(games), E):
            batch = games[i:i + E]
            envs = np.arange(len(batch), dtype=np.int32)
            self._reset(envs, batch)
            steps += self._replay(envs, batch, "determinism")
        return {"games": len(games), "steps": steps}

    def _play_random(self, envs: np.ndarray, recs: list[GameRecord], limit: int) -> None:
        """Play envs (already positioned) to the end with random actions, recording into recs."""
        sim, s = self.sim, self.schema
        live = list(range(len(envs)))
        while live:
            ids = envs[live]
            b = sim.observe(ids)
            acts = random_actions(b, len(live), self.rng)
            for r, i in enumerate(live):
                recs[i].frames.append(encode_frame(s, b, r))
                recs[i].actions.append(int(acts[r]))
            res = sim.step(ids, acts)
            nxt = []
            for j, i in enumerate(live):
                if res.done[j]:
                    recs[i].end(res, j)
                elif len(recs[i].actions) < limit:
                    nxt.append(i)
            live = nxt

    def _snapshots(self, records: list[GameRecord]) -> dict:
        sim, E = self.sim, self.sim.n_envs
        P = max(1, E // 2)
        sources = [r for r in records if not r.invalid][: self.snapshot_tests]
        tests = steps = 0
        for i in range(0, len(sources), P):
            batch = sources[i:i + P]
            m = len(batch)
            A = np.arange(m, dtype=np.int32)
            B = A + m if E >= 2 * m else A
            self._reset(A, batch)
            mid = self.rng.integers(1, 12, m)
            alive = np.ones(m, bool)
            for t in range(int(mid.max())):
                sel = np.flatnonzero(alive & (t < mid))
                if not sel.size:
                    break
                b = sim.observe(A[sel])
                res = sim.step(A[sel], random_actions(b, sel.size, self.rng))
                alive[sel[res.done]] = False
            live = A[alive]
            if not live.size:
                continue
            handles = sim.snapshot(live)
            cont = [GameRecord(seed=batch[j].seed, settings=batch[j].settings, players=batch[j].players,
                               note=f"snapshot after step {mid[j]}") for j in np.flatnonzero(alive)]
            self._play_random(live, cont, self.max_steps)
            targets = B[alive]
            sim.restore(targets, handles)
            steps += self._replay(targets, cont, "snapshot restored into another env")
            sim.restore(live, handles)
            steps += self._replay(live, cont, "snapshot restored a second time")
            sim.release(handles)
            tests += len(cont)
        return {"tests": tests, "steps": steps}

    def _reference(self, records: list[GameRecord]) -> dict:
        games = [r for r in records if not r.invalid][: self.reference_games]
        if not self.schema.multiplayer:
            return self._bot_games(games, against_random=False)
        return {"self_play": self._bot_games(games, against_random=False),
                "vs_random": self._bot_games(games, against_random=True)}

    def _bot_games(self, games: list[GameRecord], against_random: bool) -> dict:
        """The reference bot plays every seat, or (against_random) one seat, rotating over games, with random
        legal actions in the others. Every game must end within max_steps, without errors."""
        sim, E = self.sim, self.sim.n_envs
        what = " (reference bot against random play)" if against_random else " (reference bot)"
        fin = unfinished = 0
        score_sum: dict[int, np.ndarray] = {}         # seat count -> summed scores per seat (hero score at [0])
        count: dict[int, int] = {}
        for i in range(0, len(games), E):
            batch = games[i:i + E]
            envs = np.arange(len(batch), dtype=np.int32)
            hero = np.array([(i + j) % g.players for j, g in enumerate(batch)])
            self._reset(envs, batch)
            live, steps = np.arange(len(batch)), 0
            while live.size and steps < self.max_steps:
                ids = envs[live]
                acts = sim.reference_actions(ids)
                if against_random:
                    b = sim.observe(ids)
                    acts = np.where(b["to_play"][:live.size] == hero[live], acts,
                                    random_actions(b, live.size, self.rng))
                res = sim.step(ids, acts)
                for e, msg in res.errors:
                    self.fail(f"simulator error{what}: {batch[int(e)].label()}: {msg}")
                self._check_outcomes(res, [batch[k] for k in live], what)
                for j in np.flatnonzero(res.finished):
                    k = int(live[j])
                    p = batch[k].players
                    sc = res.scores[j, :p].astype(np.float64)
                    if against_random:
                        sc = np.roll(sc, -int(hero[k]))[:1]
                    score_sum[p] = score_sum.get(p, 0.0) + sc
                    count[p] = count.get(p, 0) + 1
                    fin += 1
                live = live[~res.done]
                steps += 1
            unfinished += live.size
        if unfinished:
            self.fail(f"the reference bot left {unfinished} game(s) unfinished after {self.max_steps} steps{what}"
                      " (raise --max-steps if games are that long)")
        out: dict = {"games": fin, "unfinished": int(unfinished)}
        if not self.schema.multiplayer:
            out["win_rate"] = round(float(score_sum.get(1, [0.0])[0]) / max(fin, 1), 4)
        elif against_random:
            out["score"] = {str(p): {"games": count[p], "mean": round(float(score_sum[p][0]) / count[p], 4),
                                     "fair_share": round(1 / p, 4)} for p in sorted(count)}
        else:
            out["mean_scores"] = {str(p): [round(float(x) / count[p], 4) for x in score_sum[p]] for p in sorted(count)}
        return out

    def _error_path(self) -> str:
        sim, E = self.sim, self.sim.n_envs
        ids = np.arange(min(E, 2), dtype=np.int32)
        sim.reset(ids, [self.seed + 7_777_777 + i for i in range(ids.size)],
                  [validate_settings(self.schema, sample_settings(self.spec, self.rng)) for _ in ids])
        b = sim.observe(ids)
        counts = b["actions.count"][: ids.size].copy()
        acts = np.zeros(ids.size, np.int32)
        acts[0] = counts[0] + 5
        before = sim.stats["errors"]
        problems = []
        try:
            res = sim.step(ids, acts)
        except SimulatorError as e:
            self.fail(f"P7: an invalid action index raised a call error instead of ending the game with status -1: {e}")
            return "failed"
        if not (res.done[0] and res.status[0] == -1):
            problems.append(f"an invalid action gave done={bool(res.done[0])} status={int(res.status[0])}, "
                            "expected done=1 status=-1")
        elif not res.errors or not res.errors[0][1] or res.errors[0][1] == "unknown error":
            problems.append("no last_error message for a game that ended with status -1")
        if ids.size > 1 and res.status[1] == -1:
            problems.append("an invalid action in one env made another env fail")
        if sim.stats["errors"] != before + int((res.status == -1).sum()):
            problems.append("errors were not counted")
        if res.status[0] == -1:
            self._check_empty(ids[:1], [GameRecord(self.seed, {})])
            try:
                again = sim.step(ids[:1], [0])
                if again.status[0] != -1:
                    problems.append(f"stepping a finished game gave status {int(again.status[0])}, expected -1")
            except SimulatorError as e:
                problems.append(f"stepping a finished game raised a call error: {e}")
        for p in problems:
            self.fail(f"P7: {p}")
        return "ok" if not problems else "failed"


def _mean_scores(recs: list[GameRecord]) -> dict[str, list[float]]:
    """Mean score per seat of games that ended normally, by seat count."""
    by: dict[int, list[list[float]]] = {}
    for r in recs:
        by.setdefault(r.players, []).append(r.scores[:r.players])
    return {str(p): np.round(np.mean(v, 0), 4).tolist() for p, v in sorted(by.items())}


def run_check(sim: VecSim, settings_spec: dict | None = None, games: int = 200, seed: int = 0,
              max_steps: int = 10_000, snapshot_tests: int = 32, reference_games: int = 100) -> dict:
    """Run every check on an open VecSim; returns the summary (`summary["ok"]`, `summary["failures"]`)."""
    return Checker(sim, settings_spec, games, seed, max_steps, snapshot_tests, reference_games).run()


def format_failure(summary: dict) -> str:
    lines = [f"alphaarena check: FAILED with {summary['n_failures']} problem(s): {summary.get('game')} "
             f"(schema {str(summary.get('schema_hash', ''))[:12]}, backend {summary.get('backend')}, "
             f"{summary.get('games')} games, seed {summary.get('seed')})"]
    for k in ("random_play", "determinism", "snapshot", "reference_bot", "error_path"):
        if k in summary:
            v = summary[k]
            lines.append(f"  {k}: " + (", ".join(f"{a}={b}" for a, b in v.items()) if isinstance(v, dict) else str(v)))
    lines.append("problems:")
    lines += [f"  - {f}" for f in summary["failures"]]
    if summary["n_failures"] > len(summary["failures"]):
        lines.append(f"  ... and {summary['n_failures'] - len(summary['failures'])} more")
    return "\n".join(lines)


def main(argv: list[str]) -> int:
    from ..cli import add_config_args, load_config_args
    ap = argparse.ArgumentParser(prog="alphaarena check", description=__doc__.split("\n\n")[1].split("\n")[0])
    add_config_args(ap)
    ap.add_argument("--games", type=int, default=200, help="random games to play (default 200)")
    ap.add_argument("--seed", type=int, default=0, help="first game seed; also seeds the random actions (default 0)")
    ap.add_argument("--envs", type=int, default=0, help="envs in the simulator (default min(games, 16))")
    ap.add_argument("--max-steps", type=int, default=0, help="cut games longer than this (default eval.max_steps)")
    ap.add_argument("--snapshot-tests", type=int, default=32, help="snapshot/restore tests (default 32)")
    ap.add_argument("--json", metavar="OUT", help="write the JSON summary here too")
    args = ap.parse_args(argv)
    cfg = load_config_args(args)
    envs = args.envs or max(1, min(args.games, 16))
    try:
        sim = make_sim(cfg, envs)
    except (SimulatorError, SchemaError, json.JSONDecodeError) as e:
        print(f"alphaarena check: cannot load the simulator: {type(e).__name__}: {e}", file=sys.stderr)
        return 1
    try:
        summary = run_check(sim, cfg.settings.get("train"), args.games, args.seed,
                            args.max_steps or cfg.eval.max_steps, args.snapshot_tests)
    except SettingsError as e:
        print(f"alphaarena check: settings.train does not match the schema: {e}", file=sys.stderr)
        return 1
    finally:
        sim.close()
    if args.json:
        _write_json(args.json, summary)
    if summary["ok"]:
        print(json.dumps(summary, indent=1))
        return 0
    print(format_failure(summary))
    return 1
