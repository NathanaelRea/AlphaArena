"""What a game must supply to be served: its schema pieces and an encoder from an OpenSpiel state."""

from __future__ import annotations

import random

import pyspiel


def action(type_: str, id_: int = 0, slots: tuple[int, ...] = (), fields: tuple[float, ...] = ()) -> dict:
    return {"type": type_, "id": id_, "slots": list(slots), "fields": list(fields)}


class GameSpec:
    """One OpenSpiel game as an AlphaArena game.

    Subclasses set `openspiel_name` and implement `schema_parts` and `encode`. Everything else
    (seeds, chance, scores, snapshots, errors, the wire protocol) is the adapter's job.
    """

    openspiel_name = ""
    version = "1"
    has_reference = False      # `reference` is implemented
    can_resample = False       # `resample` is implemented
    has_infosets = False       # small enough to enumerate: enables the `probe` setting

    def __init__(self, params: dict | None = None):
        self.params = dict(params or {})
        self.options: dict = {}  # `[simulator.options]`, set by the adapter at NEW
        self.game = pyspiel.load_game(self.openspiel_name, self.params)
        kind = self.game.get_type()
        if kind.dynamics != pyspiel.GameType.Dynamics.SEQUENTIAL:
            raise ValueError(f"{self.openspiel_name}: only turn-based games fit the protocol")
        self.n_players = self.game.num_players()

    @property
    def name(self) -> str:
        return "openspiel_" + self.openspiel_name

    def schema_parts(self) -> dict:
        """`name_lists`, `entity_types`, `action_fields`, `action_types`, `max_actions`."""
        raise NotImplementedError

    def encode(self, state, player: int) -> tuple[dict, list[dict], list[int]]:
        """The frame from `player`'s perspective: entities, actions, and the OpenSpiel action
        behind each frame action (same order). Hidden information goes in privileged fields or
        nowhere."""
        raise NotImplementedError

    def reference(self, state, rng: random.Random) -> int:
        """The scripted bot's OpenSpiel action for the player to move."""
        raise NotImplementedError

    def resample(self, state, player: int, rng: random.Random):
        """A state `player` cannot tell from `state`, drawn using `rng` and `player`'s knowledge
        only, or None to decline."""
        raise NotImplementedError

    def describe(self, state) -> str:
        return str(state)
