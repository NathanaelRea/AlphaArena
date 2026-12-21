"""Fallback for any other turn-based OpenSpiel game: the game's own tensor as one entity.

It uses the information-state tensor when the game has one (perfect recall), else the observation
tensor. Both are OpenSpiel's per-player views, so hidden information stays hidden, but an
observation tensor may forget past moves; nothing here is privileged.
"""

from __future__ import annotations

from .base import GameSpec, action

LIMIT = 4096


class TensorSpec(GameSpec):
    def __init__(self, openspiel_name: str, params=None):
        self.openspiel_name = openspiel_name
        super().__init__(params)
        kind = self.game.get_type()
        self.infostate = kind.provides_information_state_tensor
        if not self.infostate and not kind.provides_observation_tensor:
            raise ValueError(f"{openspiel_name}: no information-state or observation tensor")
        self.size = (self.game.information_state_tensor_size() if self.infostate
                     else self.game.observation_tensor_size())
        self.n_actions = self.game.num_distinct_actions()
        if self.size > LIMIT or self.n_actions > LIMIT:
            raise ValueError(f"{openspiel_name}: tensor or action space above {LIMIT}; write a GameSpec for it")

    def schema_parts(self):
        return {
            "name_lists": {"move": [f"a{i}" for i in range(self.n_actions)]},
            "entity_types": [{"name": "obs", "capacity": 1, "fields": [
                {"name": f"x{i}", "kind": "float", "norm": "none"} for i in range(self.size)]}],
            "action_fields": [],
            "action_types": [{"name": "act", "names": "move", "slots": []}],
            "max_actions": self.n_actions,
        }

    def encode(self, state, player):
        tensor = state.information_state_tensor(player) if self.infostate else state.observation_tensor(player)
        legal = state.legal_actions()
        return {"obs": {"ids": [0], "fields": [[float(x) for x in tensor]]}}, [action("act", a) for a in legal], legal
