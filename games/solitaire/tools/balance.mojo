"""Balance check for Klondike: win rates of random legal play and of the reference bot, draw 1 and draw 3.

    mojo build -I src -Xlinker target/release/libaa_io.a games/solitaire/tools/balance.mojo -o balance
    ./balance --seeds 4000 --draw 1 3

Targets (games/solitaire/README.md): random legal play wins near 0%; the reference bot clearly more.
Besides the win rate it reports the decisions per game (all games and wins only), cards on the foundations,
face-down cards turned up, passes through the stock, and how games end.
"""
from std.math import sqrt
from alphaarena.sim.tool_args import Cli, fail, fixed, pad
from alphaarena.data import Json, now
from alphaarena.sim.balance import play_group
from alphaarena.sim import Sim

comptime USAGE = """usage: balance [--config PATH] [--set KEY=VALUE ...] [--seeds N] [--first-seed N] [--threads N]
               [--draw D ...] [--policy random|reference ...] [--json]"""


def end_reasons() -> List[String]:
    return ["won", "stuck", "idle_limit", "decision_limit"]


struct Totals(Movable):
    var games: Int
    var wins: Int
    var decisions: Float64
    var decisions_on_win: Float64
    var longest_win: Int
    var foundation_cards: Float64
    var revealed: Float64
    var passes: Float64
    var ends: List[Int]

    def __init__(out self):
        self.games = 0
        self.wins = 0
        self.decisions = 0
        self.decisions_on_win = 0
        self.longest_win = 0
        self.foundation_cards = 0
        self.revealed = 0
        self.passes = 0
        self.ends = List[Int](length=4, fill=0)


def scalar_index(schema: Json, name: String) raises -> Int:
    var names = schema.path("outcome.scalars")
    for k in range(len(names)):
        if names[k]["name"].s() == name:
            return k
    raise Error(String("schema has no outcome scalar ", name))


def play(
    mut sim: Sim, first_seed: Int, games: Int, draw: Int, policy: String
) raises -> Totals:
    """Plays one game per seed to the end; random legal play draws from an Rng seeded with the draw.
    """
    var settings = Json.obj()
    settings.set("draw", Json(draw))
    var moves = scalar_index(sim.schema, "moves")
    var foundation = scalar_index(sim.schema, "foundation_cards")
    var revealed = scalar_index(sim.schema, "revealed")
    var passes = scalar_index(sim.schema, "passes")
    var end_reason = scalar_index(sim.schema, "end_reason")
    var totals = Totals()
    var width = len(sim.schema.path("outcome.scalars"))
    var outcome = play_group(sim, first_seed, settings, policy, draw)
    for g in range(games):
        var won = outcome.scores[g] == 1.0
        var steps = Float64(
            outcome.scalars[g * width + moves]
        )  # single-player: seat 0
        totals.games += 1
        totals.decisions += steps
        totals.foundation_cards += Float64(
            outcome.scalars[g * width + foundation]
        )
        totals.revealed += Float64(outcome.scalars[g * width + revealed])
        totals.passes += Float64(outcome.scalars[g * width + passes])
        var reason = Int(outcome.scalars[g * width + end_reason])
        if reason >= 0 and reason < len(totals.ends):
            totals.ends[reason] += 1
        if won:
            totals.wins += 1
            totals.decisions_on_win += steps
            totals.longest_win = max(totals.longest_win, Int(steps))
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
            "--draw",
            "--policy",
            "--json",
        ],
    )
    var games = cli.int("--seeds", 4000)
    var first_seed = cli.int("--first-seed", 0)
    var draws = cli.ints("--draw", [1, 3])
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
    var sim = Sim(cli.config("configs/solitaire.toml"), games)
    if sim.schema["game"].s() != "klondike":
        fail(USAGE, "the config must load the Klondike simulator")
    var rows = Json.array()
    for policy in policies:
        for draw in draws:
            var t0 = now()
            var r = play(sim, first_seed, games, draw, policy)
            var dt = now() - t0
            var n = Float64(games)
            var rate = Float64(r.wins) / n
            var row = Json.obj()
            row.set("policy", Json(policy))
            row.set("draw", Json(draw))
            row.set("games", Json(games))
            row.set("win_rate", Json(rate))
            row.set("win_rate_se", Json(sqrt(rate * (1.0 - rate) / n)))
            row.set("decisions", Json(r.decisions / n))
            row.set(
                "decisions_on_win",
                Json(r.decisions_on_win / Float64(r.wins) if r.wins else 0.0),
            )
            row.set("longest_win", Json(r.longest_win))
            row.set("foundation_cards", Json(r.foundation_cards / n))
            row.set("revealed", Json(r.revealed / n))
            row.set("passes", Json(r.passes / n))
            var ends = Json.obj()
            var names = end_reasons()
            for k in range(len(names)):
                ends.set(names[k], Json(r.ends[k]))
            row.set("ends", ends)
            row.set("steps_per_s", Json(r.decisions / dt if dt > 0 else 0.0))
            rows.push(row)
    if cli.has("--json"):
        print(rows.dump())
        return
    print(
        String(
            pad("policy", 10, True),
            " ",
            pad("draw", 4),
            " ",
            pad("win%", 12),
            " ",
            pad("decisions", 9),
            " ",
            pad("on win", 6),
            " ",
            pad("longest", 7),
            " ",
            pad("found.", 6),
            " ",
            pad("turned", 6),
            " ",
            pad("passes", 6),
            "  ends: won/stuck/idle limit/decision limit",
        )
    )
    for i in range(len(rows)):
        var r = rows[i]
        var ends = String()
        var names = end_reasons()
        for k in range(len(names)):
            ends += String("/" if k else "", r["ends"][names[k]].i())
        print(
            String(
                pad(r["policy"].s(), 10, True),
                " ",
                pad(String(r["draw"].i()), 4),
                " ",
                pad(fixed(100 * r["win_rate"].f(), 1), 5),
                "% ±",
                pad(fixed(100 * r["win_rate_se"].f(), 1), 4),
                " ",
                pad(fixed(r["decisions"].f(), 1), 9),
                " ",
                pad(fixed(r["decisions_on_win"].f(), 1), 6),
                " ",
                pad(String(r["longest_win"].i()), 7),
                " ",
                pad(fixed(r["foundation_cards"].f(), 1), 6),
                " ",
                pad(fixed(r["revealed"].f(), 1), 6),
                " ",
                pad(fixed(r["passes"].f(), 2), 6),
                "  ",
                ends,
            )
        )
