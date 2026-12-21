"""The games with a hand-written encoder. Any other name falls back to `TensorSpec`."""

from .base import GameSpec
from .blackjack import Blackjack
from .board import Checkers, Othello
from .poker import KuhnPoker, LeducPoker, PokerSpec
from .tensor import TensorSpec

SPECS = {cls.openspiel_name: cls for cls in (KuhnPoker, LeducPoker, Othello, Checkers, Blackjack)}


def load(name: str, params: dict | None = None, encoder: str = "auto") -> GameSpec:
    """`encoder`: `auto` (hand-written when there is one), `entities` (hand-written only) or `tensor`."""
    if encoder not in ("auto", "entities", "tensor"):
        raise ValueError(f"unknown encoder {encoder}")
    if encoder != "tensor" and name in SPECS:
        return SPECS[name](params)
    if encoder == "entities":
        raise ValueError(f"no entity encoder for {name}; known: {', '.join(sorted(SPECS))}")
    return TensorSpec(name, params)
