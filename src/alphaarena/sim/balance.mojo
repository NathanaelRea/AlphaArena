"""Play a group of seeded games to completion and preserve original seed order."""
from alphaarena.data import Json, Rng
from alphaarena.sim import Sim
from .batch import Batch


struct Games(Movable):
    var scores: List[Float64]
    var scalars: List[Float64]
    var steps: Int

    def __init__(out self, games: Int, players: Int, width: Int):
        self.scores = List[Float64](length=games * players, fill=0)
        self.scalars = List[Float64](length=games * players * width, fill=0)
        self.steps = 0


def play_group(
    mut sim: Sim, first: Int, settings: Json, policy: String, rng_seed: Int
) raises -> Games:
    """A mixed game rotates the bot seat by seed index, including after other games finish.
    """
    var n = sim.n_envs
    var players = settings["players"].i(1)
    if players < sim.schema.path("players.min").i(
        1
    ) or players > sim.schema.path("players.max").i(1):
        raise Error("player count outside simulator range")
    var width = len(sim.schema.path("outcome.scalars"))
    var rng = Rng(rng_seed)
    var result = Games(n, players, width)
    var batch = Batch(sim, n)
    var seeds = List[UInt64](capacity=n)
    for env in range(n):
        seeds.append(UInt64(first + env))
    batch.reset(sim, batch.ids, seeds, settings)
    var mixed = policy == "ref_vs_random"
    var all_bots = policy == "reference" or policy == "ref_vs_ref"
    while len(batch.ids):
        if all_bots or mixed:
            batch.reference(sim)
        if not all_bots:
            batch.observe(sim)
            for row in range(len(batch.ids)):
                if (
                    mixed
                    and Int(batch.frames.to_play[row])
                    == Int(batch.ids[row]) % players
                ):
                    continue
                batch.actions[row] = Int32(
                    rng.rand(Int(batch.frames.action_count[row]))
                )
        batch.step(sim)
        result.steps += len(batch.ids)
        var live = 0
        for row in range(len(batch.ids)):
            var env = Int(batch.ids[row])
            if batch.outcomes.status[row] < 0:
                raise Error(
                    String("seed ", first + env, ": ", sim.last_error(env))
                )
            if batch.outcomes.done[row] == 0:
                batch.ids[live] = Int32(env)
                live += 1
                continue
            for seat in range(players):
                var src = row * batch.outcomes.players + seat
                var dst = env * players + seat
                result.scores[dst] = Float64(batch.outcomes.scores[src])
                for k in range(width):
                    result.scalars[dst * width + k] = Float64(
                        batch.outcomes.scalars[src * width + k]
                    )
        while len(batch.ids) > live:
            _ = batch.ids.pop()
    return result^
