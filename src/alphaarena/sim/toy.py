"""A tiny pure-Python simulator for tests and quick experiments: `toy_duel`, a short single-player card duel.

It implements the protocol's Python interface (docs/protocol.md section 5.1, through pysim.py): a
module-level `schema()` and a `Simulator` class, so `[simulator] kind = "pyo3", module = "alphaarena.sim.toy"`
loads it like a compiled module. It declares all five capabilities and uses a ref field, a privileged
field, hint-group fields and a setting. The multiplayer counterpart is `toy_mp`.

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

from ..schema import PROTOCOL_VERSION
from .pysim import ALL_CAPABILITIES, COMMON_FAULTS, PySimulator, rand

FAULTS = COMMON_FAULTS + ("invalid_frame",)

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


def schema_dict(capabilities=ALL_CAPABILITIES) -> dict:
    scale = lambda s: {"kind": "scale", "scale": s}  # noqa: E731
    return {
        "protocol_version": PROTOCOL_VERSION, "game": "toy_duel", "game_version": "1",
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
    __slots__ = ("rng", "difficulty", "hp", "block", "energy", "turn", "enemies", "hand", "done", "status", "won",
                 "acts")

    def copy(self) -> "_Game":
        g = _Game.__new__(_Game)
        g.rng, g.difficulty, g.hp, g.block, g.energy, g.turn = self.rng, self.difficulty, self.hp, self.block, self.energy, self.turn
        g.enemies = [e[:] for e in self.enemies]
        g.hand = self.hand[:]
        g.done, g.status, g.won, g.acts = self.done, self.status, self.won, self.acts   # acts is never mutated in place
        return g


_rand = rand


def _roll_intent(g: _Game, kind: int) -> int:
    lo, hi = ATTACK[kind]
    return lo + _rand(g, hi - lo + 1) + g.difficulty


def _new_game(seed: int, difficulty: int) -> _Game:
    g = _Game()
    g.rng, g.difficulty = seed, difficulty
    g.hp, g.block, g.energy, g.turn, g.done, g.status, g.won = PLAYER_HP, 0, ENERGY, 1, False, 0, False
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
        g.done, g.acts = True, []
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
            g.done, g.won, g.acts = True, True, []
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

class Simulator(PySimulator):
    """toy_duel behind the section 5.1 interface (pysim.PySimulator does the plumbing)."""

    NAME = "toy"
    FAULTS = ("invalid_frame",)
    schema_dict = staticmethod(schema_dict)

    def check_settings(self, s: dict) -> dict:
        unknown = set(s) - {"difficulty"}
        if unknown:
            raise ValueError(f"toy: unknown settings {sorted(unknown)}")
        d = s.get("difficulty", 0)
        if not isinstance(d, int) or isinstance(d, bool) or not 0 <= d <= 2:
            raise ValueError(f"toy: difficulty must be an int in [0, 2], got {d!r}")
        return {"difficulty": d}

    def new_game(self, seed: int, settings: dict) -> _Game:
        return _new_game(seed, settings["difficulty"])

    def apply(self, g: _Game, a: int) -> None:
        _apply(g, a)

    def outcome(self, g: _Game, scores, scalars) -> None:
        scores[0] = 1.0 if g.won else 0.0
        scalars[0, 0], scalars[0, 1] = min(g.turn, MAX_TURNS), max(g.hp, 0)

    def encode_rows(self, rows: list, b: dict) -> None:
        tp = b["to_play"]
        pc, pi, pf = b["player.count"], b["player.ids"], b["player.fields"]
        cc, ci, cf = b["card.count"], b["card.ids"], b["card.fields"]
        ec, ei, ef = b["enemy.count"], b["enemy.ids"], b["enemy.fields"]
        ac, at, aid, asl, af = b["actions.count"], b["actions.type"], b["actions.id"], b["actions.slots"], b["actions.fields"]
        for r, g in rows:
            tp[r] = 0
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

    def reference(self, g: _Game) -> int:
        return _reference(g)

    def describe_game(self, g: _Game) -> str:
        if g.done:
            return ("won" if g.won else "lost") + f" on turn {min(g.turn, MAX_TURNS)}, hp {max(g.hp, 0)}"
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
