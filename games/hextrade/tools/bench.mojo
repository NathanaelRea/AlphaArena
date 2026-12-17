"""Benchmark hextrade with batched simulator calls."""

from alphaarena.sim.game_bench import run_game_bench


def main() raises:
    run_game_bench("hextrade", "configs/hextrade.toml", "players", 4)
