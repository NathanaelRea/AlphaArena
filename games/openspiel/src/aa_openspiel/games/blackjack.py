"""Blackjack (one player against the dealer). The player sees its own cards and the dealer's
upcard; the dealer's hole card is a privileged field."""

from __future__ import annotations

from .base import GameSpec, action

RANKS = ["ace", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten", "jack", "queen", "king"]


def rank(card: int) -> int:
    return card % 13


class Blackjack(GameSpec):
    openspiel_name = "blackjack"
    has_reference = True
    can_resample = True
    HOLE = 2  # position of the dealer's hidden card in the deal: player, player, dealer hole, dealer up

    def schema_parts(self):
        return {
            "name_lists": {"rank": RANKS, "move": ["hit", "stand"]},
            "entity_types": [
                {"name": "table", "capacity": 1, "fields": [
                    {"name": "total", "kind": "float", "norm": {"kind": "scale", "scale": 21},
                     "description": "the player's best total"},
                    {"name": "soft", "kind": "bool", "description": "an ace is counted as 11"},
                    {"name": "dealer_up", "kind": "cat", "names": "rank"},
                    {"name": "dealer_hole", "kind": "cat", "names": "rank", "privileged": True}]},
                {"name": "card", "capacity": 12, "names": "rank", "fields": [
                    {"name": "suit", "kind": "cat", "size": 4}],
                 "description": "the player's cards in the order drawn"},
            ],
            "action_fields": [],
            "action_types": [{"name": "act", "names": "move", "slots": []}],
            "max_actions": 2,
        }

    def encode(self, state, player):
        cards, dealer, up = state.cards(player), state.cards(state.dealer_id()), state.dealers_visible_card()
        total = state.get_best_player_total(player)
        hard = sum(min(rank(c) + 1, 10) for c in cards)
        hole = next(c for c in dealer if c != up)
        entities = {
            "table": {"ids": [0], "fields": [[float(total), float(total != hard), float(rank(up)), float(rank(hole))]]},
            "card": {"ids": [rank(c) for c in cards], "fields": [[float(c // 13)] for c in cards]},
        }
        legal = state.legal_actions()
        return entities, [action("act", a) for a in legal], legal

    def reference(self, state, rng):
        """Basic strategy for hit or stand."""
        total = state.get_best_player_total(0)
        soft = total != sum(min(rank(c) + 1, 10) for c in state.cards(0))
        up = min(rank(state.dealers_visible_card()) + 1, 10)  # ace = 1
        if soft:
            stand = total >= 19 or (total == 18 and 2 <= up <= 8)
        else:
            stand = total >= 17 or (total >= 13 and 2 <= up <= 6) or (total == 12 and 4 <= up <= 6)
        return 1 if stand else 0

    def resample(self, state, player, rng):
        """Another hole card: any card the player has not seen. Later draws are redrawn by the
        adapter from the sampling seed."""
        history = state.history()
        seen = {a for i, a in enumerate(history[:4]) if i != self.HOLE} | set(state.cards(player))
        history[self.HOLE] = rng.choice([c for c in range(52) if c not in seen])
        world = self.game.new_initial_state()
        for a in history:
            world.apply_action(a)
        return world
