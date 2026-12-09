"""A small pure-Python multiplayer simulator for tests and self-play experiments: `toy_market`, a gem-trading
race for 2 to 4 seats (the `players` setting).

Like `toy`, it implements the protocol's Python interface (docs/protocol.md section 5.1, through pysim.py),
so `[simulator] kind = "pyo3", module = "alphaarena.sim.toy_mp"` loads it. It declares all five
capabilities and exercises everything multiplayer: `to_play`, frames from the acting seat's perspective,
hidden hands, a privileged field with other seats' hidden state, chance, a decision asked of a seat whose
turn it is not, and per-seat scores and scalars.

The game. Each seat holds a hidden hand of gems in three colors (amber, jade, onyx); everyone starts with
two random gems. Seats take turns for 8 rounds. A turn starts with a draw: two random gems, or with
probability 1/8 a thief who takes the seat's largest pile instead. Then the seat may make one offer to
another seat ("my X for your Y"), which that seat accepts or refuses, and ends its turn by cashing one
pile (k gems of one color score k * k points) or passing. Uncashed gems are worth nothing at the end;
the most points wins (ties share the win). Big piles score much more but are what the thief takes, and
the game ends whether your piles are cashed or not.

Encoding, from the acting seat's perspective (`to_play`):
- `table` (1): round, rounds left, the seat count, whether the actor is answering an offer, whether this
  turn's offer is used;
- `seat` (one per seat): `rel` 0 is the acting seat, 1 the next in turn order, and so on; public points,
  hand size, whose turn it is, turns left and gems lost to thieves; the exact hand (`amber`, `jade`,
  `onyx`) is privileged, so only the value estimate sees other seats' hands;
- `hold` (one per color the actor holds): the actor's own piles, sent only in the actor's frames;
- `offer` (only while answering): what the actor would receive and pay, and a ref to the offering seat.

Reference bot: cashes its largest pile once it has 3 gems (and on its last turn), offers a single gem for
its largest color to the next seat, and accepts any offer that does not shrink its own piles' value. It
beats random play clearly (about 0.7 of the wins at two seats, 0.45 at four), but its low threshold and
its endgame leave plenty for a learned policy: a hand-written bot that waits for 5 gems and plans the
last turns wins about 0.7 against it at two seats and 0.6 at four.

Faults (option `fault`, for testing `alphaarena check`): the common ones of pysim.py, "invalid_frame"
(a categorical field out of range), "to_play" (one past the last seat from round 2 on), "final_to_play"
(finished games' frames keep the last seat) and "scores" (losers get a quarter point each).
"""
from __future__ import annotations

import json

from ..schema import PROTOCOL_VERSION
from .pysim import ALL_CAPABILITIES, COMMON_FAULTS, PySimulator, rand

FAULTS = COMMON_FAULTS + ("invalid_frame", "to_play", "final_to_play", "scores")

GEMS = ("amber", "jade", "onyx")
NG = len(GEMS)
ROUNDS = 8
START_GEMS = 2
DRAW = 2                        # gems drawn at the start of a turn
THIEF_ODDS = 8                  # a turn starts with a thief instead of the draw with probability 1 / THIEF_ODDS
MIN_SEATS, MAX_SEATS, DEFAULT_SEATS = 2, 4, 3
CASH, OFFER, PASS, ACCEPT, REFUSE = range(5)
MAX_ACTIONS = NG + NG * (NG - 1) * (MAX_SEATS - 1) + 1


def pile_points(k: int) -> int:
    """Points for cashing k gems of one color."""
    return k * k


def schema_dict(capabilities=ALL_CAPABILITIES) -> dict:
    scale = lambda s: {"kind": "scale", "scale": s}  # noqa: E731
    num = lambda name, s, **kw: {"name": name, "kind": "float", "norm": scale(s), **kw}  # noqa: E731
    return {
        "protocol_version": PROTOCOL_VERSION, "game": "toy_market", "game_version": "1",
        "capabilities": list(capabilities),
        "players": {"min": MIN_SEATS, "max": MAX_SEATS},
        "settings": [{"name": "players", "kind": "int", "min": MIN_SEATS, "max": MAX_SEATS, "default": DEFAULT_SEATS}],
        "name_lists": {"gem": list(GEMS)},
        "entity_types": [
            {"name": "table", "capacity": 1, "fields": [
                num("round", ROUNDS),
                num("rounds_left", ROUNDS, description="rounds after this one"),
                {"name": "players", "kind": "cat", "size": MAX_SEATS + 1, "description": "the players setting"},
                {"name": "answering", "kind": "bool", "description": "the acting seat is answering an offer"},
                {"name": "offered", "kind": "bool", "description": "this turn's offer has been made"}]},
            {"name": "seat", "capacity": MAX_SEATS, "fields": [
                {"name": "rel", "kind": "cat", "size": MAX_SEATS,
                 "description": "0 = the acting seat, 1 = the next seat in turn order, ..."},
                num("points", 50),
                num("gems", 10, description="gems in hand (public; which colors is hidden)"),
                {"name": "to_move", "kind": "bool", "description": "it is this seat's turn"},
                num("turns_left", ROUNDS, description="turns this seat has yet to start"),
                num("stolen", 5, description="gems this seat lost to thieves"),
                num("amber", 5, privileged=True, description="the seat's hidden hand: amber gems"),
                num("jade", 5, privileged=True, description="the seat's hidden hand: jade gems"),
                num("onyx", 5, privileged=True, description="the seat's hidden hand: onyx gems")]},
            {"name": "hold", "capacity": NG, "names": "gem", "description": "the acting seat's own piles", "fields": [
                num("count", 5),
                num("value", 25, hint_group="previews", description="points for cashing this pile now"),
                {"name": "largest", "kind": "bool", "hint_group": "previews",
                 "description": "the pile a thief would take"}]},
            {"name": "offer", "capacity": 1, "description": "the offer the acting seat is answering", "fields": [
                {"name": "receive", "kind": "cat", "names": "gem", "description": "the gem the actor would get"},
                {"name": "pay", "kind": "cat", "names": "gem", "description": "the gem the actor would give"},
                {"name": "from", "kind": "ref", "target": "seat", "description": "the seat making the offer"}]}],
        "action_fields": [num("points", 25, hint_group="previews", description="points this action scores")],
        "action_types": [
            {"name": "cash", "slots": [{"name": "pile", "target": "hold"}]},
            {"name": "offer", "names": "gem", "description": "id: the gem wanted in return",
             "slots": [{"name": "give", "target": "hold"}, {"name": "to", "target": "seat"}]},
            {"name": "pass", "slots": []},
            {"name": "accept", "slots": [{"name": "offer", "target": "offer"}]},
            {"name": "refuse", "slots": [{"name": "offer", "target": "offer"}]}],
        "max_actions": MAX_ACTIONS,
        "outcome": {"scalars": [{"name": "points"}, {"name": "stolen"}]},
    }


def schema() -> str:
    return json.dumps(schema_dict())


# ---- game rules ---------------------------------------------------------------------------------

class _Game:
    """One game. `seat` is whose turn it is; while `answering`, `offer` = (from, to, give, want) and the
    seat `to` acts. `acts` holds (type, id, slot 0, slot 1, points, argument) per legal action."""
    __slots__ = ("rng", "n", "hands", "points", "stolen", "round", "seat", "answering", "offered", "offer",
                 "done", "status", "acts", "to_play")

    def copy(self) -> "_Game":
        g = _Game.__new__(_Game)
        for k in self.__slots__:
            setattr(g, k, getattr(self, k))
        g.hands = [h[:] for h in self.hands]
        g.points, g.stolen = self.points[:], self.stolen[:]
        return g                                    # acts and offer are replaced, never mutated in place


def _largest(h: list[int]) -> int:
    """The color a thief would take: the biggest pile, the first color on ties; -1 for an empty hand."""
    best = -1
    for c in range(NG):
        if h[c] and (best < 0 or h[c] > h[best]):
            best = c
    return best


def _new_game(seed: int, players: int) -> _Game:
    g = _Game()
    g.rng, g.n = seed, players
    g.hands = [[0] * NG for _ in range(players)]
    for h in g.hands:
        for _ in range(START_GEMS):
            h[rand(g, NG)] += 1
    g.points, g.stolen = [0] * players, [0] * players
    g.round, g.seat, g.answering, g.offered, g.offer = 1, 0, False, False, None
    g.done, g.status, g.to_play = False, 0, 0
    _start_turn(g)
    _refresh(g)
    return g


def _start_turn(g: _Game) -> None:
    h = g.hands[g.seat]
    if rand(g, THIEF_ODDS) == 0:
        c = _largest(h)
        if c >= 0:
            g.stolen[g.seat] += h[c]
            h[c] = 0
    else:
        for _ in range(DRAW):
            h[rand(g, NG)] += 1
    g.offered = False


def _end_turn(g: _Game) -> None:
    g.seat += 1
    if g.seat == g.n:
        g.seat = 0
        g.round += 1
        if g.round > ROUNDS:
            g.done, g.acts, g.to_play = True, [], 0
            return
    _start_turn(g)


def _refresh(g: _Game) -> None:
    """Legal actions and the acting seat for the current decision point."""
    if g.answering:
        _, to, _, want = g.offer
        g.to_play = to
        acts = [(ACCEPT, 0, 0, -1, 0.0, None)] if g.hands[to][want] else []
        acts.append((REFUSE, 0, 0, -1, 0.0, None))
        g.acts = acts
        return
    s = g.to_play = g.seat
    h = g.hands[s]
    held = [c for c in range(NG) if h[c]]
    acts = [(CASH, 0, i, -1, float(pile_points(h[c])), c) for i, c in enumerate(held)]
    if not g.offered:
        for i, x in enumerate(held):
            for y in range(NG):
                if y != x:
                    for rel in range(1, g.n):
                        acts.append((OFFER, y, i, rel, 0.0, (x, y, (s + rel) % g.n)))
    acts.append((PASS, 0, -1, -1, 0.0, None))
    g.acts = acts


def _apply(g: _Game, a: int) -> None:
    t, arg = g.acts[a][0], g.acts[a][5]
    if t == CASH:
        h = g.hands[g.seat]
        g.points[g.seat] += pile_points(h[arg])
        h[arg] = 0
        _end_turn(g)
    elif t == PASS:
        _end_turn(g)
    elif t == OFFER:
        give, want, to = arg
        g.offer, g.offered, g.answering = (g.seat, to, give, want), True, True
    else:
        if t == ACCEPT:
            frm, to, give, want = g.offer
            g.hands[frm][give] -= 1
            g.hands[to][give] += 1
            g.hands[to][want] -= 1
            g.hands[frm][want] += 1
        g.offer, g.answering = None, False
    if not g.done:
        _refresh(g)


def _reference(g: _Game) -> int:
    """Scripted bot (module docstring). Returns an index into g.acts."""
    if g.answering:
        _, to, give, want = g.offer
        h = g.hands[to]
        return 0 if h[want] and h[give] >= h[want] else len(g.acts) - 1
    s = g.seat
    h = g.hands[s]
    big = _largest(h)
    if big >= 0 and (h[big] >= 3 or g.round == ROUNDS):
        return next(k for k, a in enumerate(g.acts) if a[0] == CASH and a[5] == big)
    if big >= 0 and h[big] >= 2 and not g.offered:
        single = next((c for c in range(NG) if h[c] == 1), None)
        if single is not None:
            want = (single, big, (s + 1) % g.n)
            return next(k for k, a in enumerate(g.acts) if a[0] == OFFER and a[5] == want)
    return len(g.acts) - 1


def _scores(g: _Game) -> list[float]:
    best = max(g.points)
    winners = [s for s in range(g.n) if g.points[s] == best]
    return [1.0 / len(winners) if s in winners else 0.0 for s in range(g.n)]


# ---- protocol interface -------------------------------------------------------------------------

class Simulator(PySimulator):
    """toy_market behind the section 5.1 interface (pysim.PySimulator does the plumbing)."""

    NAME = "toy_mp"
    FAULTS = ("invalid_frame", "to_play", "final_to_play", "scores")
    schema_dict = staticmethod(schema_dict)

    def check_settings(self, s: dict) -> dict:
        unknown = set(s) - {"players"}
        if unknown:
            raise ValueError(f"toy_mp: unknown settings {sorted(unknown)}")
        p = s.get("players", DEFAULT_SEATS)
        if not isinstance(p, int) or isinstance(p, bool) or not MIN_SEATS <= p <= MAX_SEATS:
            raise ValueError(f"toy_mp: players must be an int in [{MIN_SEATS}, {MAX_SEATS}], got {p!r}")
        return {"players": p}

    def new_game(self, seed: int, settings: dict) -> _Game:
        return _new_game(seed, settings["players"])

    def apply(self, g: _Game, a: int) -> None:
        _apply(g, a)

    def outcome(self, g: _Game, scores, scalars) -> None:
        for s, v in enumerate(_scores(g)):
            scores[s] = 0.25 if self.fault == "scores" and v == 0 else v
            scalars[s, 0], scalars[s, 1] = g.points[s], g.stolen[s]

    def encode_into(self, env_ids, buffers) -> None:
        super().encode_into(env_ids, buffers)
        if self.fault == "final_to_play":
            for r, e in enumerate(self._ids(env_ids)):
                g = self.games[e]
                if g is not None and g.done:
                    buffers["to_play"][r] = g.n - 1

    def encode_rows(self, rows: list, b: dict) -> None:
        tp = b["to_play"]
        tc, ti, tf = b["table.count"], b["table.ids"], b["table.fields"]
        sc, si, sf = b["seat.count"], b["seat.ids"], b["seat.fields"]
        hc, hi, hf = b["hold.count"], b["hold.ids"], b["hold.fields"]
        oc, oi, of = b["offer.count"], b["offer.ids"], b["offer.fields"]
        ac, at, aid, asl, af = b["actions.count"], b["actions.type"], b["actions.id"], b["actions.slots"], b["actions.fields"]
        for r, g in rows:
            a, n = g.to_play, g.n
            tp[r] = n if self.fault == "to_play" and g.round >= 2 else a
            tc[r] = 1
            ti[r, 0] = 0
            tf[r, 0] = (g.round, ROUNDS - g.round, n, g.answering, g.offered)
            sc[r] = n
            si[r, :n] = 0
            for rel in range(n):
                q = (a + rel) % n
                h = g.hands[q]
                left = ROUNDS - g.round + (q > g.seat)
                sf[r, rel] = (rel, g.points[q], sum(h), q == g.seat, left, g.stolen[q], h[0], h[1], h[2])
            if self.fault == "invalid_frame" and g.round >= 2:
                sf[r, 0, 0] = MAX_SEATS + 3                         # rel outside its categories
            h = g.hands[a]
            big = _largest(h)
            held = [c for c in range(NG) if h[c]]
            hc[r] = len(held)
            if held:
                hi[r, :len(held)] = held
                hf[r, :len(held)] = [(h[c], pile_points(h[c]), c == big) for c in held]
            if g.answering:
                frm, _, give, want = g.offer
                oc[r] = 1
                oi[r, 0] = 0
                of[r, 0] = (give, want, (frm - a) % n)
            else:
                oc[r] = 0
            na = len(g.acts)
            ac[r] = na
            at[r, :na] = [x[0] for x in g.acts]
            aid[r, :na] = [x[1] for x in g.acts]
            asl[r, :na] = [(x[2], x[3]) for x in g.acts]
            af[r, :na, 0] = [x[4] for x in g.acts]

    def reference(self, g: _Game) -> int:
        return _reference(g)

    def describe_game(self, g: _Game) -> str:
        if g.done:
            return (f"game over after {ROUNDS} rounds: points {g.points}, scores "
                    + "[" + ", ".join(f"{v:g}" for v in _scores(g)) + "]")
        lines = [f"round {g.round}/{ROUNDS}, seat {g.seat}'s turn" + (", offer made" if g.offered else "")
                 + (f"; seat {g.to_play} answers seat {g.offer[0]}'s offer: {GEMS[g.offer[2]]} for {GEMS[g.offer[3]]}"
                    if g.answering else "")]
        for s in range(g.n):
            h = g.hands[s]
            lines.append(f"seat {s}{' *' if s == g.to_play else '  '} points {g.points[s]:3d}  hand "
                         + " ".join(f"{GEMS[c]} {h[c]}" for c in range(NG)) + f"  stolen {g.stolen[s]}")
        for k, x in enumerate(g.acts):
            t, arg = x[0], x[5]
            if t == CASH:
                text = f"cash {GEMS[arg]} ({x[4]:g} points)"
            elif t == OFFER:
                text = f"offer {GEMS[arg[0]]} for {GEMS[arg[1]]} to seat {arg[2]}"
            else:
                text = ("pass", "accept", "refuse")[(PASS, ACCEPT, REFUSE).index(t)]
            lines.append(f"  [{k}] {text}")
        return "\n".join(lines)
