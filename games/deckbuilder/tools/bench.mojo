"""Benchmark deckbuilder with batched simulator calls."""

from alphaarena.sim.game_bench import run_game_bench


def main() raises:
    run_game_bench("deckbuilder", "configs/deckbuilder.toml")
