"""Throughput measurements for the bundled game simulators."""
from .tool_args import Cli, fail, fixed
from alphaarena.data import Json, Rng, now
from alphaarena.sim import Sim
from .batch import Batch

comptime USAGE = """usage: bench [--config PATH] [--set KEY=VALUE ...] [--envs N] [--threads N] [--seconds S] [--policy random|reference] [--players P | --draw D]"""


def run_game_bench(
    game: String, config: String, setting: String = "", default: Int = 0
) raises:
    var allowed: List[String] = [
        "--config",
        "--set",
        "--envs",
        "--seconds",
        "--policy",
        "--threads",
    ]
    if setting != "":
        allowed.append("--" + setting)
    var cli = Cli(USAGE, allowed)
    var n = cli.int("--envs", 256)
    var seconds = Float64(cli.get("--seconds", "3"))
    var policy = cli.get("--policy", "random")
    if policy != "random" and policy != "reference":
        fail(USAGE, "--policy must be random or reference")
    if n < 1 or seconds <= 0:
        fail(USAGE, "--envs and --seconds must be positive")
    var settings = Json.obj()
    if setting != "":
        settings.set(setting, Json(cli.int("--" + setting, default)))
    var cfg = cli.config(config)
    var sim = Sim(cfg, n)
    if sim.schema["game"].s() != game:
        fail(USAGE, String("the config must load the ", game, " simulator"))
    var batch = Batch(sim, n)
    var seeds = List[UInt64](capacity=n)
    for env in range(n):
        seeds.append(UInt64(env))
    batch.reset(sim, batch.ids, seeds, settings)
    var reset_ids = List[Int32](capacity=n)
    var reset_seeds = List[UInt64](capacity=n)
    var rng = Rng(0)
    var next_seed = UInt64(n)
    var steps = 0
    var games = 0
    var t_sim = Float64(0)
    var t_bot = Float64(0)
    var t0 = now()
    while now() - t0 < seconds:
        var t = now()
        batch.observe(sim)
        t_sim += now() - t
        if policy == "random":
            for row in range(n):
                batch.actions[row] = Int32(
                    rng.rand(Int(batch.frames.action_count[row]))
                )
        else:
            t = now()
            batch.reference(sim)
            t_bot += now() - t
        t = now()
        batch.step(sim)
        t_sim += now() - t
        steps += n
        reset_ids.clear()
        reset_seeds.clear()
        for row in range(n):
            if batch.outcomes.status[row] < 0:
                var env = Int(batch.ids[row])
                raise Error(String("env ", env, ": ", sim.last_error(env)))
            if batch.outcomes.done[row] != 0:
                games += 1
                reset_ids.append(batch.ids[row])
                reset_seeds.append(next_seed)
                next_seed += 1
        batch.reset(sim, reset_ids, reset_seeds, settings)
    var wall = now() - t0
    var bot = (
        String(
            ", reference ", fixed(1e6 * t_bot / Float64(steps), 2), " us/step"
        ) if policy
        == "reference" else String()
    )
    var game_settings = String()
    if setting != "":
        game_settings = String(setting, " ", settings[setting].i(), ", ")
    print(
        String(
            n,
            " envs, ",
            cfg.path("simulator.options.threads").i(1),
            " thread(s), ",
            game_settings,
            policy,
            " actions: ",
            fixed(Float64(steps) / wall, 0),
            " env-steps/s end to end, ",
            fixed(Float64(steps) / t_sim, 0),
            " env-steps/s in frame + step (",
            fixed(1e6 * t_sim / Float64(steps), 2),
            " us/step)",
            bot,
            ", ",
            games,
            " games finished",
        )
    )
