"""Balance check for the example game: win rates of random legal play and of the reference bot.

    mojo build -I src -Xlinker target/release/libaa_io.a games/deckbuilder/tools/balance.mojo -o balance
    ./balance --seeds 4000 --ascension 0 2 5

Targets (docs: games/deckbuilder/README.md): random play wins under ~5% at ascension 0; the reference
bot wins roughly 20-50% at ascension 0 and less at higher ascension.
"""
from alphaarena.sim.tool_args import Cli, fail, fixed, pad
from alphaarena.data import Json, now
from alphaarena.sim.balance import play_group
from alphaarena.sim import Sim

comptime USAGE = """usage: balance [--config PATH] [--set KEY=VALUE ...] [--seeds N] [--first-seed N] [--threads N]
               [--ascension A ...] [--policy random|reference ...] [--json]"""


def scalar_index(schema: Json, name: String) raises -> Int:
    var names = schema.path("outcome.scalars")
    for k in range(len(names)):
        if names[k]["name"].s() == name:
            return k
    raise Error(String("schema has no outcome scalar ", name))


struct Totals(Movable):
    var wins: Int
    var decisions: Float64
    var fights_won: Float64
    var elites_won: Float64
    var hp_left_on_win: Float64
    var floors: List[Int]

    def __init__(out self):
        self.wins = 0
        self.decisions = 0
        self.fights_won = 0
        self.elites_won = 0
        self.hp_left_on_win = 0
        self.floors = List[Int](length=10, fill=0)


def play(
    mut sim: Sim, first_seed: Int, games: Int, ascension: Int, policy: String
) raises -> Totals:
    """Plays one game per seed to the end; random legal play draws from an Rng seeded with the ascension.
    """
    var settings = Json.obj()
    settings.set("ascension", Json(ascension))
    var floor = scalar_index(sim.schema, "floor")
    var fights = scalar_index(sim.schema, "fights_won")
    var elites = scalar_index(sim.schema, "elites_won")
    var hp = scalar_index(sim.schema, "hp_left")
    var decisions = scalar_index(sim.schema, "decisions")
    var totals = Totals()
    var width = len(sim.schema.path("outcome.scalars"))
    var outcome = play_group(sim, first_seed, settings, policy, ascension)
    for g in range(games):
        totals.decisions += Float64(
            outcome.scalars[g * width + decisions]
        )  # single-player: seat 0
        totals.fights_won += Float64(outcome.scalars[g * width + fights])
        totals.elites_won += Float64(outcome.scalars[g * width + elites])
        var reached = Int(outcome.scalars[g * width + floor])
        while reached >= len(totals.floors):
            totals.floors.append(0)
        totals.floors[reached] += 1
        if outcome.scores[g] == 1.0:
            totals.wins += 1
            totals.hp_left_on_win += Float64(outcome.scalars[g * width + hp])
    return totals^


def main() raises:
    var cli = Cli(
        USAGE,
        [
            "--config",
            "--set",
            "--threads",
            "--seeds",
            "--first-seed",
            "--ascension",
            "--policy",
            "--json",
        ],
    )
    var games = cli.int("--seeds", 4000)
    var first_seed = cli.int("--first-seed", 0)
    var ascensions = cli.ints("--ascension", [0, 2, 5])
    var policies = cli.all("--policy")
    if not len(policies):
        policies = ["random", "reference"]
    for policy in policies:
        if policy != "random" and policy != "reference":
            fail(
                USAGE,
                String("--policy must be random or reference, not ", policy),
            )
    if games < 1:
        fail(USAGE, "--seeds must be positive")
    var sim = Sim(cli.config("configs/deckbuilder.toml"), games)
    if sim.schema["game"].s() != "deckbuilder":
        fail(USAGE, "the config must load the deckbuilder simulator")
    var rows = Json.array()
    for policy in policies:
        for ascension in ascensions:
            var t0 = now()
            var r = play(sim, first_seed, games, ascension, policy)
            var dt = now() - t0
            var n = Float64(games)
            var row = Json.obj()
            row.set("policy", Json(policy))
            row.set("ascension", Json(ascension))
            row.set("games", Json(games))
            row.set("win_rate", Json(Float64(r.wins) / n))
            row.set("decisions", Json(r.decisions / n))
            row.set("fights_won", Json(r.fights_won / n))
            row.set("elites_won", Json(r.elites_won / n))
            row.set(
                "hp_left_on_win",
                Json(r.hp_left_on_win / Float64(r.wins) if r.wins else 0.0),
            )
            var floors = Json.array()
            for count in r.floors:
                floors.push(Json(count))
            row.set("games_ending_on_floor", floors)
            row.set("steps_per_s", Json(r.decisions / dt if dt > 0 else 0.0))
            rows.push(row)
    if cli.has("--json"):
        print(rows.dump())
        return
    print(
        String(
            pad("policy", 10, True),
            " ",
            pad("asc", 3),
            " ",
            pad("win%", 7),
            " ",
            pad("decisions", 9),
            " ",
            pad("fights", 6),
            " ",
            pad("elites", 6),
            " ",
            pad("hp@win", 6),
            "  games ending on floor 0..9 (9 = won)",
        )
    )
    for i in range(len(rows)):
        var r = rows[i]
        print(
            String(
                pad(r["policy"].s(), 10, True),
                " ",
                pad(String(r["ascension"].i()), 3),
                " ",
                pad(fixed(100 * r["win_rate"].f(), 1), 6),
                "% ",
                pad(fixed(r["decisions"].f(), 1), 9),
                " ",
                pad(fixed(r["fights_won"].f(), 2), 6),
                " ",
                pad(fixed(r["elites_won"].f(), 2), 6),
                " ",
                pad(fixed(r["hp_left_on_win"].f(), 1), 6),
                "  ",
                r["games_ending_on_floor"].dump(),
            )
        )
