"""Kuhn and Leduc poker (two players).

What the acting seat's policy sees is exactly its OpenSpiel information state: its own card, the
public card, and the whole betting sequence. The opponent's card is a privileged field (value
head only). tests/test_hidden_information.py checks both directions on every information set.
"""

from __future__ import annotations

from pathlib import Path

from .base import GameSpec, action

REFERENCE_DIR = Path(__file__).resolve().parents[3] / "target" / "reference"


class PokerSpec(GameSpec):
    has_reference = True
    can_resample = True
    has_infosets = True

    ranks: list[str] = []
    n_suits = 1
    moves: list[str] = []
    stake_scale = 1.0
    reference_iterations = 1000

    def __init__(self, params=None):
        super().__init__(params)
        if self.n_players != 2:
            raise ValueError(f"{self.openspiel_name}: the adapter supports the two-player game")
        self._infosets = None
        self._policy = None

    # ---- schema -------------------------------------------------------------------------------

    def schema_parts(self) -> dict:
        n_ranks, scale = len(self.ranks), {"kind": "scale", "scale": self.stake_scale}
        card_fields = [{"name": "suit", "kind": "cat", "size": self.n_suits}]
        return {
            "name_lists": {"card": self.ranks, "move": self.moves},
            "entity_types": [
                {"name": "table", "capacity": 1, "fields": [
                    {"name": "seat", "kind": "cat", "size": 2, "description": "the acting seat: 0 acts first"},
                    {"name": "round", "kind": "cat", "size": 2},
                    {"name": "pot", "kind": "float", "norm": scale},
                    {"name": "my_stake", "kind": "float", "norm": scale},
                    {"name": "opponent_stake", "kind": "float", "norm": scale},
                    {"name": "opponent_rank", "kind": "cat", "size": n_ranks, "privileged": True},
                    {"name": "opponent_suit", "kind": "cat", "size": self.n_suits, "privileged": True}]},
                {"name": "hand", "capacity": 1, "names": "card", "fields": card_fields,
                 "description": "the acting seat's private card"},
                {"name": "board", "capacity": 1, "names": "card", "fields": card_fields,
                 "description": "the public card, once dealt"},
                {"name": "bet", "capacity": self.game.max_game_length(), "names": "move", "fields": [
                    {"name": "mine", "kind": "bool", "description": "made by the acting seat"},
                    {"name": "round", "kind": "cat", "size": 2},
                    {"name": "order", "kind": "float", "norm": "none", "description": "0 = first bet of the game"}]},
            ],
            "action_fields": [],
            "action_types": [{"name": "act", "names": "move", "slots": []}],
            "max_actions": len(self.moves),
        }

    # ---- reading a state ----------------------------------------------------------------------

    def cards(self, state) -> tuple[list[int], int]:
        """Private card of each seat and the public card (-1 before it is dealt)."""
        raise NotImplementedError

    def stakes(self, state) -> list[float]:
        raise NotImplementedError

    def bets(self, state) -> tuple[list[tuple[int, int, int]], int]:
        """(player, move, round) for every player action so far, and the current round. A chance
        event after the private deal (the public card) starts the next round."""
        out, round_, dealt = [], 0, 0
        for item in state.full_history():
            if item.player < 0:
                dealt += 1
                if dealt > self.n_players:
                    round_ += 1
            else:
                out.append((item.player, item.action, round_))
        return out, round_

    def encode(self, state, player):
        private, public = self.cards(state)
        stakes, (bets, round_) = self.stakes(state), self.bets(state)
        other = 1 - player
        entities = {
            "table": {"ids": [0], "fields": [[
                float(player), float(round_),
                float(sum(stakes)), float(stakes[player]), float(stakes[other]),
                float(private[other] // self.n_suits), float(private[other] % self.n_suits)]]},
            "hand": {"ids": [private[player] // self.n_suits], "fields": [[float(private[player] % self.n_suits)]]},
        }
        if public >= 0:
            entities["board"] = {"ids": [public // self.n_suits], "fields": [[float(public % self.n_suits)]]}
        if bets:
            entities["bet"] = {
                "ids": [move for _, move, _ in bets],
                "fields": [[float(who == player), float(r), float(i)] for i, (who, _, r) in enumerate(bets)],
            }
        legal = state.legal_actions()
        return entities, [action("act", a) for a in legal], legal

    # ---- information sets ---------------------------------------------------------------------

    def infosets(self) -> dict[str, list[tuple[object, float]]]:
        """Every information state string -> the states in it with their chance reach probability,
        in a fixed order (sorted by string)."""
        if self._infosets is None:
            found: dict[str, list] = {}

            def walk(state, chance):
                if state.is_terminal():
                    return
                if state.is_chance_node():
                    for a, p in state.chance_outcomes():
                        walk(state.child(a), chance * p)
                    return
                found.setdefault(state.information_state_string(), []).append((state, chance))
                for a in state.legal_actions():
                    walk(state.child(a), chance)

            walk(self.game.new_initial_state(), 1.0)
            self._infosets = dict(sorted(found.items()))
        return self._infosets

    def infoset_keys(self, player: int) -> list[str]:
        return [k for k, states in self.infosets().items() if states[0][0].current_player() == player]

    def resample(self, state, player, rng):
        states = self.infosets()[state.information_state_string(player)]
        return rng.choices([s for s, _ in states], weights=[w for _, w in states])[0].clone()

    # ---- reference bot ------------------------------------------------------------------------

    def reference_policy(self) -> dict[str, dict[int, float]]:
        """A near-equilibrium average policy from OpenSpiel's CFR+ (solved once, on first use):
        information state string -> action -> probability."""
        if self._policy is None:
            iterations = int(self.options.get("reference_iterations", self.reference_iterations))
            if self.options.get("cache_reference", False):
                try:
                    self._load_or_solve(iterations)
                except OSError:
                    pass  # A read-only checkout can still run the solver in memory.
            if self._policy is None:
                self._solve(iterations)
        return self._policy

    def _solve(self, iterations: int) -> None:
        import pyspiel

        solver = pyspiel.CFRPlusSolver(self.game)
        for _ in range(iterations):
            solver.evaluate_and_update_policy()
        average = solver.average_policy()  # only valid while the solver is alive
        self._policy = {key: dict(average.action_probabilities(states[0][0]))
                        for key, states in self.infosets().items()}

    def _load_or_solve(self, iterations: int) -> None:
        """Share the deterministic strategy between processes. Each game still samples its own moves."""
        import fcntl
        import hashlib
        import json
        import pyspiel

        spec = ["cfr-plus-v1", pyspiel.__version__, self.version, str(self.game), iterations]
        key = hashlib.sha256(json.dumps(spec).encode()).digest()
        REFERENCE_DIR.mkdir(parents=True, exist_ok=True)
        with (REFERENCE_DIR / (key.hex() + ".policy")).open("a+b") as cache:
            # Actors can reach their first reference seat at the same time.
            fcntl.flock(cache, fcntl.LOCK_EX)
            cache.seek(0)
            digest, payload = cache.read(32), cache.read()
            if digest == hashlib.sha256(key + payload).digest():
                self._policy = {k: dict(pairs) for k, pairs in json.loads(payload).items()}
                return
            self._solve(iterations)
            payload = json.dumps({k: list(p.items()) for k, p in self._policy.items()}).encode()
            cache.seek(0)
            cache.truncate()
            cache.write(hashlib.sha256(key + payload).digest() + payload)

    def reference(self, state, rng):
        probs = self.reference_policy()[state.information_state_string()]
        actions = sorted(probs)
        return rng.choices(actions, weights=[probs[a] for a in actions])[0]


class KuhnPoker(PokerSpec):
    openspiel_name = "kuhn_poker"
    ranks = ["jack", "queen", "king"]
    moves = ["pass", "bet"]
    stake_scale = 2.0

    def cards(self, state):
        return state.history()[:2], -1

    def stakes(self, state):
        stakes = [1.0, 1.0]  # the antes
        for who, move, _ in self.bets(state)[0]:
            stakes[who] += move  # a bet, or the call of one, adds one chip
        return stakes


class LeducPoker(PokerSpec):
    openspiel_name = "leduc_poker"
    ranks = ["jack", "queen", "king"]
    n_suits = 2
    moves = ["fold", "call", "raise"]
    stake_scale = 13.0
    reference_iterations = 300

    def cards(self, state):
        public = state.public_card()
        return [state.private_card(0), state.private_card(1)], public if public >= 0 else -1

    def stakes(self, state):
        money = state.money()
        start = (sum(money) + state.pot()) / 2  # chips are conserved until the pot is paid out
        return [start - m for m in money]
