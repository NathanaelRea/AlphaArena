"""A tiny pure-Python simulator for tests and quick experiments: `toy_duel`, a short card duel.

It implements the protocol's Python interface (docs/protocol.md section 5.1): a module-level `schema()`
and a `Simulator` class, so `[simulator] kind = "pyo3", module = "alphaarena.sim.toy"` loads it like a
compiled module. It declares all five capabilities and uses a ref field, a privileged field, hint-group
fields and a setting.

The game: the player (30 HP, 3 energy a turn) fights two monsters. Each turn the player draws 4 cards
(strike: 1 energy, 4 damage; guard: 1 energy, 5 block; heavy: 2 energy, 9 damage) and plays them until
out of energy or ending the turn; then each monster hits for its shown intent (block absorbs it). A
monster may protect the other (damage to the protected one is halved while the protector lives). The
next intent is hidden (privileged). Kill both monsters within 10 turns to win. Random play wins about a
third of the time, the scripted reference bot most of the time.

Options (JSON): `{"capabilities": [...]}` declares only some capabilities; `{"fault": ...}` breaks the
simulator on purpose for testing `alphaarena check`: "nondeterministic", "invalid_frame",
"json_mismatch", "snapshot" (restore keeps the target env's RNG).
"""
from __future__ import annotations

import json

import numpy as np

from ..frames import encode_frames as _encode_frames
from ..frames import frame_to_json
from ..schema import Schema, allocate_buffers

ALL_CAPABILITIES = ("deterministic_seed", "snapshot_restore", "reference_bot", "json_frames", "describe")
FAULTS = ("nondeterministic", "invalid_frame", "json_mismatch", "snapshot")

CARDS = ("strike", "guard", "heavy")
STRIKE, GUARD, HEAVY = 0, 1, 2
COST = (1, 1, 2)
POWER = (4, 5, 9)                  # strike/heavy: damage; guard: block
DRAW = (9, 16, 20)                 # cumulative weights out of 20: 45% strike, 35% guard, 20% heavy
MONSTERS = ("slime", "goblin", "brute")
MONSTER_HP = (12, 16, 22)
ATTACK = ((3, 6), (2, 9), (0, 14))  # intent damage range per monster (inclusive)
PLAYER_HP, ENERGY, HAND, MAX_TURNS = 30, 3, 4, 10
END_TURN, PLAY = 0, 1
MAX_ACTIONS = 1 + HAND * 2
_MASK = (1 << 64) - 1


def schema_dict(capabilities=ALL_CAPABILITIES) -> dict:
    scale = lambda s: {"kind": "scale", "scale": s}  # noqa: E731
    return {
        "protocol_version": 1, "game": "toy_duel", "game_version": "1",
        "capabilities": list(capabilities),
        "name_lists": {"card": list(CARDS), "monster": list(MONSTERS)},
        "settings": [{"name": "difficulty", "kind": "int", "min": 0, "max": 2, "default": 0}],
        "entity_types": [
            {"name": "player", "capacity": 1, "fields": [
                {"name": "hp", "kind": "float", "norm": scale(30)},
                {"name": "block", "kind": "float", "norm": scale(10)},
                {"name": "energy", "kind": "float", "norm": "none"},
                {"name": "turn", "kind": "float", "norm": scale(10)},
                {"name": "difficulty", "kind": "cat", "size": 3, "description": "the difficulty setting"},
                {"name": "incoming", "kind": "float", "norm": scale(10), "hint_group": "previews",
                 "description": "damage the monsters deal at the end of this turn, after block"}]},
            {"name": "card", "capacity": HAND, "names": "card", "fields": [
                {"name": "cost", "kind": "float", "norm": "none"},
                {"name": "power", "kind": "float", "norm": scale(10)}]},
            {"name": "enemy", "capacity": 2, "names": "monster", "fields": [
                {"name": "hp", "kind": "float", "norm": scale(20)},
                {"name": "intent", "kind": "float", "norm": scale(10), "description": "damage dealt at the end of this turn"},
                {"name": "protects", "kind": "ref", "target": "enemy",
                 "description": "the enemy this one protects (damage to it is halved), or -1"},
                {"name": "next_intent", "kind": "float", "norm": scale(10), "privileged": True,
                 "description": "next turn's intent (hidden from the player)"}]}],
        "action_fields": [{"name": "damage", "kind": "float", "norm": scale(10), "hint_group": "previews",
                           "description": "damage this action deals to its target"}],
        "action_types": [
            {"name": "end_turn", "slots": []},
            {"name": "play", "slots": [{"name": "card", "target": "card"},
                                       {"name": "target", "target": "enemy", "optional": True}]}],
        "max_actions": MAX_ACTIONS,
        "outcome": {"scalars": [{"name": "turns"}, {"name": "hp_left"}]},
    }


def schema() -> str:
    return json.dumps(schema_dict())


# ---- game rules ---------------------------------------------------------------------------------

class _Game:
    """One game. Monsters are [kind, hp, intent, next_intent, protects (monster index or -1)]."""
    __slots__ = ("rng", "difficulty", "hp", "block", "energy", "turn", "enemies", "hand", "done", "result", "acts")

    def copy(self) -> "_Game":
        g = _Game.__new__(_Game)
        g.rng, g.difficulty, g.hp, g.block, g.energy, g.turn = self.rng, self.difficulty, self.hp, self.block, self.energy, self.turn
        g.enemies = [e[:] for e in self.enemies]
        g.hand = self.hand[:]
        g.done, g.result, g.acts = self.done, self.result, self.acts   # acts is never mutated in place
        return g


def _rand(g: _Game, n: int) -> int:
    """splitmix64; the whole RNG state is one int, so snapshots copy it for free."""
    s = (g.rng + 0x9E3779B97F4A7C15) & _MASK
    g.rng = s
    z = ((s ^ (s >> 30)) * 0xBF58476D1CE4E5B9) & _MASK
    z = ((z ^ (z >> 27)) * 0x94D049BB133111EB) & _MASK
    return (z ^ (z >> 31)) % n


def _roll_intent(g: _Game, kind: int) -> int:
    lo, hi = ATTACK[kind]
    return lo + _rand(g, hi - lo + 1) + g.difficulty


def _new_game(seed: int, difficulty: int) -> _Game:
    g = _Game()
    g.rng, g.difficulty = seed & _MASK, difficulty
    g.hp, g.block, g.energy, g.turn, g.done, g.result = PLAYER_HP, 0, ENERGY, 1, False, 0
    g.enemies = []
    for _ in range(2):
        k = _rand(g, len(MONSTERS))
        g.enemies.append([k, MONSTER_HP[k] + 3 * difficulty, 0, 0, -1])
    for e in g.enemies:
        e[2], e[3] = _roll_intent(g, e[0]), _roll_intent(g, e[0])
    if _rand(g, 2):
        g.enemies[1][4] = 0
    _start_turn(g)
    return g


def _start_turn(g: _Game) -> None:
    g.block, g.energy = 0, ENERGY
    g.hand = []
    for _ in range(HAND):
        r = _rand(g, DRAW[-1])
        g.hand.append(STRIKE if r < DRAW[0] else GUARD if r < DRAW[1] else HEAVY)
    _refresh(g)


def _alive(g: _Game) -> list[int]:
    return [i for i, e in enumerate(g.enemies) if e[1] > 0]


def _legal(g: _Game) -> list[tuple[int, int, int, float, int]]:
    """(action type, hand index, enemy frame index or -1, damage, monster index or -1); end_turn last."""
    alive = _alive(g)
    halved = {g.enemies[j][4] for j in alive if g.enemies[j][4] >= 0}
    acts = []
    for ci, c in enumerate(g.hand):
        if COST[c] > g.energy:
            continue
        if c == GUARD:
            acts.append((PLAY, ci, -1, 0.0, -1))
        else:
            for k, i in enumerate(alive):
                acts.append((PLAY, ci, k, float(POWER[c] // 2 if i in halved else POWER[c]), i))
    acts.append((END_TURN, -1, -1, 0.0, -1))
    return acts


def _refresh(g: _Game) -> None:
    g.acts = _legal(g)
    while len(g.acts) == 1 and not g.done:     # nothing playable: end the turn automatically
        _end_turn(g)


def _end_turn(g: _Game) -> None:
    alive = _alive(g)
    dmg = sum(g.enemies[i][2] for i in alive)
    g.hp -= dmg - min(g.block, dmg)
    g.turn += 1
    if g.hp <= 0 or g.turn > MAX_TURNS:
        g.done, g.result, g.acts = True, 0, []
        return
    for i in alive:
        e = g.enemies[i]
        e[2], e[3] = e[3], _roll_intent(g, e[0])
    _start_turn(g)


def _apply(g: _Game, a: int) -> None:
    ty, ci, _, dmg, target = g.acts[a]
    if ty == END_TURN:
        _end_turn(g)
        return
    c = g.hand.pop(ci)
    g.energy -= COST[c]
    if c == GUARD:
        g.block += POWER[c]
    else:
        g.enemies[target][1] -= int(dmg)
        if not _alive(g):
            g.done, g.result, g.acts = True, 1, []
            return
    _refresh(g)


def _incoming(g: _Game) -> int:
    return max(0, sum(g.enemies[i][2] for i in _alive(g)) - g.block)


def _reference(g: _Game) -> int:
    """Scripted bot: block a big hit, otherwise take kills, then the biggest hit on the weakest monster."""
    acts = g.acts
    guard = next((k for k, a in enumerate(acts) if a[0] == PLAY and g.hand[a[1]] == GUARD), None)
    if guard is not None and _incoming(g) >= 6:
        return guard
    best, key = None, None
    for k, a in enumerate(acts):
        if a[0] == PLAY and a[4] >= 0:
            hp = g.enemies[a[4]][1]
            kk = (a[3] >= hp, a[3] / COST[g.hand[a[1]]], -hp)
            if key is None or kk > key:
                best, key = k, kk
    if best is not None:
        return best
    if guard is not None and _incoming(g) > 0:
        return guard
    return len(acts) - 1


# ---- protocol interface -------------------------------------------------------------------------

class Simulator:
    """The section 5.1 interface. Game-level errors end the game with result -1 (P7); misuse raises."""

    def __init__(self, n_envs: int, options: str = "{}"):
        opts = json.loads(options or "{}")
        unknown = set(opts) - {"capabilities", "fault"}
        if unknown:
            raise ValueError(f"toy: unknown options {sorted(unknown)}")
        caps = tuple(opts.get("capabilities", ALL_CAPABILITIES))
        if any(c not in ALL_CAPABILITIES for c in caps):
            raise ValueError(f"toy: unknown capabilities in {caps}")
        self.fault = opts.get("fault")
        if self.fault is not None and self.fault not in FAULTS:
            raise ValueError(f"toy: unknown fault {self.fault!r}; known: {FAULTS}")
        self.n_envs = int(n_envs)
        self._schema_json = json.dumps(schema_dict(caps))
        self._schema = Schema.from_json(self._schema_json)
        self.games: list[_Game | None] = [None] * self.n_envs
        self.errors: list[str | None] = [None] * self.n_envs
        self._snaps: dict[int, _Game] = {}
        self._next_handle = 1
        self._resets = 0
        self._scratch = allocate_buffers(self._schema, self.n_envs)

    # -- helpers
    def _ids(self, env_ids) -> list[int]:
        if not isinstance(env_ids, np.ndarray) or env_ids.dtype != np.int32 or env_ids.ndim != 1:
            raise TypeError("env_ids must be a 1-D int32 numpy array")
        ids = env_ids.tolist()
        for e in ids:
            if not 0 <= e < self.n_envs:
                raise ValueError(f"env id {e} out of range [0, {self.n_envs})")
        return ids

    @staticmethod
    def _arr(a, dtype, n: int, name: str) -> np.ndarray:
        if not isinstance(a, np.ndarray) or a.dtype != dtype or a.shape[0] != n or not a.flags.c_contiguous:
            raise TypeError(f"{name} must be a C-contiguous {np.dtype(dtype).name} array with {n} rows")
        return a

    def _fail(self, e: int, msg: str) -> None:
        self.errors[e] = msg
        g = self.games[e]
        if g is not None:
            g.done, g.result, g.acts = True, -1, []

    # -- calls
    def schema(self) -> str:
        return self._schema_json

    def reset_many(self, env_ids, seeds, settings: str = "{}") -> None:
        ids = self._ids(env_ids)
        seeds = self._arr(seeds, np.uint64, len(ids), "seeds").tolist()
        s = json.loads(settings or "{}")
        unknown = set(s) - {"difficulty"}
        if unknown:
            raise ValueError(f"toy: unknown settings {sorted(unknown)}")
        d = s.get("difficulty", 0)
        if not isinstance(d, int) or isinstance(d, bool) or not 0 <= d <= 2:
            raise ValueError(f"toy: difficulty must be an int in [0, 2], got {d!r}")
        for e, seed in zip(ids, seeds):
            if self.fault == "nondeterministic":
                self._resets += 1
                seed ^= self._resets
            self.games[e] = _new_game(seed, d)
            self.errors[e] = None

    def step_many(self, env_ids, actions, done, result, scalars) -> None:
        ids = self._ids(env_ids)
        n = len(ids)
        acts = self._arr(actions, np.int32, n, "actions").tolist()
        self._arr(done, np.uint8, n, "done")
        self._arr(result, np.int8, n, "result")
        self._arr(scalars, np.float32, n, "scalars")
        for r, (e, a) in enumerate(zip(ids, acts)):
            g = self.games[e]
            if g is None:
                self.errors[e] = "step before reset"
                done[r], result[r], scalars[r] = 1, -1, 0.0
                continue
            if g.done:
                self._fail(e, "step on a finished game")
            elif not 0 <= a < len(g.acts):
                self._fail(e, f"invalid action {a} ({len(g.acts)} legal)")
            else:
                try:
                    _apply(g, a)
                except Exception as ex:  # a rules bug ends this game only (P7)
                    self._fail(e, f"{type(ex).__name__}: {ex}")
            done[r], result[r] = g.done, g.result
            if g.done and g.result >= 0:
                scalars[r, 0], scalars[r, 1] = min(g.turn, MAX_TURNS), max(g.hp, 0)
            else:
                scalars[r] = 0.0

    def encode_into(self, env_ids, buffers) -> None:
        ids = self._ids(env_ids)
        b = buffers
        pc, pi, pf = b["player.count"], b["player.ids"], b["player.fields"]
        cc, ci, cf = b["card.count"], b["card.ids"], b["card.fields"]
        ec, ei, ef = b["enemy.count"], b["enemy.ids"], b["enemy.fields"]
        ac, at, aid, asl, af = b["actions.count"], b["actions.type"], b["actions.id"], b["actions.slots"], b["actions.fields"]
        for r, e in enumerate(ids):
            g = self.games[e]
            if g is None or g.done:
                pc[r] = cc[r] = ec[r] = ac[r] = 0
                continue
            pc[r] = 1
            pi[r, 0] = 0
            pf[r, 0] = (g.hp, g.block, g.energy, g.turn, g.difficulty, _incoming(g))
            nc = len(g.hand)
            cc[r] = nc
            ci[r, :nc] = g.hand
            cf[r, :nc] = [(COST[c], POWER[c]) for c in g.hand]
            alive = _alive(g)
            ec[r] = len(alive)
            ei[r, :len(alive)] = [g.enemies[i][0] for i in alive]
            frame = {i: k for k, i in enumerate(alive)}
            ef[r, :len(alive)] = [(g.enemies[i][1], g.enemies[i][2], frame.get(g.enemies[i][4], -1), g.enemies[i][3])
                                  for i in alive]
            if self.fault == "invalid_frame" and g.turn >= 2:
                ef[r, 0, 2] = 5                                    # ref past the end of the enemy list
            na = len(g.acts)
            ac[r] = na
            at[r, :na] = [a[0] for a in g.acts]
            aid[r, :na] = 0
            asl[r, :na] = [(a[1], a[2]) for a in g.acts]
            af[r, :na, 0] = [a[3] for a in g.acts]

    def encode_frames(self, env_ids) -> bytes:
        n = len(self._ids(env_ids))
        self.encode_into(env_ids, self._scratch)
        return _encode_frames(self._schema, self._scratch, range(n))

    def encode_json(self, env_ids) -> str:
        n = len(self._ids(env_ids))
        self.encode_into(env_ids, self._scratch)
        frames = [frame_to_json(self._schema, self._scratch, r) for r in range(n)]
        if self.fault == "json_mismatch":
            for f in frames:
                for row in f["entities"]["player"]["fields"]:
                    row[0] += 1.0
        return json.dumps(frames)

    def last_error(self, env_id: int) -> str | None:
        if not 0 <= env_id < self.n_envs:
            raise ValueError(f"env id {env_id} out of range")
        return self.errors[env_id]

    def snapshot_many(self, env_ids, handles) -> None:
        ids = self._ids(env_ids)
        self._arr(handles, np.uint64, len(ids), "handles")
        for r, e in enumerate(ids):
            g = self.games[e]
            if g is None:
                raise ValueError(f"snapshot of env {e} before reset")
            self._snaps[self._next_handle] = g.copy()
            handles[r] = self._next_handle
            self._next_handle += 1

    def restore_many(self, env_ids, handles) -> None:
        ids = self._ids(env_ids)
        hs = self._arr(handles, np.uint64, len(ids), "handles").tolist()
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
        self._arr(out, np.int32, len(ids), "out")
        for r, e in enumerate(ids):
            g = self.games[e]
            out[r] = _reference(g) if g is not None and not g.done else 0

    def describe(self, env_id: int) -> str:
        if not 0 <= env_id < self.n_envs:
            raise ValueError(f"env id {env_id} out of range")
        g = self.games[env_id]
        if g is None:
            return "(not started)"
        if g.done:
            return {1: "won", 0: "lost", -1: f"error: {self.errors[env_id]}"}[g.result] + f" on turn {min(g.turn, MAX_TURNS)}, hp {max(g.hp, 0)}"
        alive = _alive(g)
        lines = [f"turn {g.turn}/{MAX_TURNS}  hp {g.hp}  block {g.block}  energy {g.energy}  difficulty {g.difficulty}"
                 f"  incoming {_incoming(g)}"]
        for k, i in enumerate(alive):
            kind, hp, intent, nxt, prot = g.enemies[i]
            p = f"  protects {MONSTERS[g.enemies[prot][0]]}" if prot >= 0 and g.enemies[prot][1] > 0 else ""
            lines.append(f"enemy {k}: {MONSTERS[kind]} hp {hp} intent {intent} (next {nxt}){p}")
        lines.append("hand: " + ", ".join(f"{CARDS[c]}({COST[c]})" for c in g.hand))
        for k, a in enumerate(g.acts):
            if a[0] == END_TURN:
                lines.append(f"  [{k}] end turn")
            elif a[2] < 0:
                lines.append(f"  [{k}] {CARDS[g.hand[a[1]]]}")
            else:
                lines.append(f"  [{k}] {CARDS[g.hand[a[1]]]} -> {MONSTERS[g.enemies[a[4]][0]]} ({a[3]:g} damage)")
        return "\n".join(lines)
