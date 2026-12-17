"""Balance check for Hextrade: scores by seat for the reference bot and random play, at 3 and 4 seats.

    mojo build -I src -Xlinker target/release/libaa_io.a games/hextrade/tools/balance.mojo -o balance
    ./balance --games 4000 [--players 3 4]

Rows (each over --games games, seeds first_seed..):
- `ref_vs_random`: the reference bot in one seat (rotating with the game number), random legal play in
  the others. `seat_score` is the bot's mean score; fair share is 1 / players.
- `ref_vs_ref`: the bot in every seat. `per_seat` is each seat's mean score (seat 0 moves first in
  every round; the setup runs in snake order), so its spread is the first-player advantage.
- `random_vs_random`: random legal play everywhere; how long games run and how often the round cap ends
  them.
For every row: mean decisions per game and per seat, rounds, how often the round cap (not the points
target) ended the game, trades and contracts per seat, and env-steps per second.
"""
from std.math import sqrt
from alphaarena.sim.tool_args import Cli, fail, fixed, pad
from alphaarena.data import Json, now
from alphaarena.sim.balance import play_group, Games
from alphaarena.sim import Sim

comptime USAGE = """usage: balance [--config PATH] [--set KEY=VALUE ...] [--games N] [--first-seed N] [--threads N] [--players P ...]
               [--rows ref_vs_random|ref_vs_ref|random_vs_random ...] [--json]"""


def scalar_names(schema: Json) -> List[String]:
    var names = schema.path("outcome.scalars")
    var out = List[String]()
    for k in range(len(names)):
        out.append(names[k]["name"].s())
    return out^


def index_of(names: List[String], name: String) raises -> Int:
    for k in range(len(names)):
        if names[k] == name:
            return k
    raise Error(String("no field named ", name))


def points_target(mut sim: Sim, seed: Int, settings: Json) raises -> Float64:
    """The points target the game shows in its `game` entity for this player count.
    """
    sim.reset(0, seed, settings)
    var frame = sim.frame(0)
    var types = sim.schema["entity_types"]
    for e in range(len(types)):
        if types[e]["name"].s() == "game":
            var fields = List[String]()
            for f in range(len(types[e]["fields"])):
                fields.append(types[e]["fields"][f]["name"].s())
            return Float64(frame.entities[e].fields[index_of(fields, "target")])
    raise Error("schema has no game entity")


def total(r: Games, names: List[String], name: String) raises -> Float64:
    """Sum of one outcome scalar over every game and seat."""
    var k = len(names)
    var j = index_of(names, name)
    var sum = 0.0
    for i in range(len(r.scalars) // k):
        sum += r.scalars[i * k + j]
    return sum


def summarize(
    r: Games, names: List[String], games: Int, players: Int, target: Float64
) raises -> Json:
    var k = len(names)
    var n = Float64(games)
    var seats = Float64(games * players)

    var out = Json.obj()
    out.set("games", Json(games))
    var per_seat = Json.array()
    for s in range(players):
        var sum = 0.0
        for g in range(games):
            sum += r.scores[g * players + s]
        per_seat.push(Json(sum / n))
    out.set("per_seat", per_seat)
    out.set("decisions", Json(total(r, names, "decisions") / n))
    out.set("decisions_per_seat", Json(total(r, names, "decisions") / seats))
    var rounds = 0.0
    var capped = 0
    var points = index_of(names, "points")
    var rounds_col = index_of(names, "rounds")
    for g in range(games):
        rounds += r.scalars[(g * players) * k + rounds_col]
        var best = -1.0e300
        for s in range(players):
            best = max(best, r.scalars[(g * players + s) * k + points])
        capped += Int(best < target)
    out.set("rounds", Json(rounds / n))
    out.set("capped", Json(Float64(capped) / n))
    out.set("points", Json(total(r, names, "points") / seats))
    out.set(
        "trades_per_seat", Json(total(r, names, "trades") / seats / 2)
    )  # each trade counts for both seats
    out.set("contracts_per_seat", Json(total(r, names, "contracts") / seats))
    out.set(
        "market_buys_per_seat", Json(total(r, names, "market_buys") / seats)
    )
    out.set("produced_per_seat", Json(total(r, names, "produced") / seats))
    out.set("posts_per_seat", Json(total(r, names, "posts") / seats))
    out.set("workshops_per_seat", Json(total(r, names, "workshops") / seats))
    return out^


def main() raises:
    var cli = Cli(
        USAGE,
        [
            "--config",
            "--set",
            "--threads",
            "--games",
            "--first-seed",
            "--players",
            "--rows",
            "--json",
        ],
    )
    var games = cli.int("--games", 4000)
    var first_seed = cli.int("--first-seed", 0)
    var player_counts = cli.ints("--players", [3, 4])
    var rows = cli.all("--rows")
    if not len(rows):
        rows = ["ref_vs_random", "ref_vs_ref", "random_vs_random"]
    for row in rows:
        if (
            row != "ref_vs_random"
            and row != "ref_vs_ref"
            and row != "random_vs_random"
        ):
            fail(USAGE, String("unknown row ", row))
    if games < 1:
        fail(USAGE, "--games must be positive")
    var sim = Sim(cli.config("configs/hextrade.toml"), games)
    if sim.schema["game"].s() != "hextrade":
        fail(USAGE, "the config must load the Hextrade simulator")
    var names = scalar_names(sim.schema)
    var out = Json.array()
    for players in player_counts:
        var settings = Json.obj()
        settings.set("players", Json(players))
        var target = points_target(sim, first_seed, settings)
        for row in rows:
            var t0 = now()
            var r = play_group(sim, first_seed, settings, row, players)
            var dt = now() - t0
            var s = summarize(r, names, games, players, target)
            s.set("row", Json(row))
            s.set("players", Json(players))
            s.set("fair_share", Json(1.0 / Float64(players)))
            s.set(
                "steps_per_s", Json(Int(Float64(r.steps) / dt) if dt > 0 else 0)
            )
            if row == "ref_vs_random":
                var sum = 0.0
                var squares = 0.0
                var by_seat = List[Float64](length=players, fill=0)
                var count = List[Int](length=players, fill=0)
                for g in range(games):
                    var x = r.scores[g * players + g % players]
                    sum += x
                    squares += x * x
                    by_seat[g % players] += x
                    count[g % players] += 1
                var mean = sum / Float64(games)
                s.set("seat_score", Json(mean))
                s.set(
                    "seat_score_se",
                    Json(
                        sqrt(
                            max(0.0, squares / Float64(games) - mean * mean)
                            / Float64(games)
                        )
                    ),
                )
                var seat_scores = Json.array()
                for j in range(players):
                    seat_scores.push(
                        Json(by_seat[j] / Float64(count[j])) if count[
                            j
                        ] else Json()
                    )
                s.set("seat_score_by_seat", seat_scores)
            out.push(s)
    if cli.has("--json"):
        print(out.dump())
        return
    print(
        String(
            pad("row", 17, True),
            " P ",
            pad("score", 14),
            " ",
            pad("per seat", 30),
            " ",
            pad("dec", 6),
            " ",
            pad("dec/seat", 8),
            " ",
            pad("rounds", 6),
            " ",
            pad("capped", 6),
            " ",
            pad("pts", 5),
            " ",
            pad("posts", 5),
            " ",
            pad("shops", 5),
            " ",
            pad("contr", 5),
            " ",
            pad("trades", 6),
            " ",
            pad("market", 6),
            " ",
            pad("prod", 5),
            " ",
            pad("steps/s", 8),
        )
    )
    for i in range(len(out)):
        var s = out[i]
        var bot = s.has("seat_score")
        var score = String(
            fixed(s["seat_score"].f(), 3),
            "+-",
            fixed(s["seat_score_se"].f(), 3),
        ) if bot else String("-")
        var values = s["seat_score_by_seat"] if bot else s["per_seat"]
        var per = String()
        for j in range(len(values)):
            per += String(" " if j else "", fixed(values[j].f(), 3))
        print(
            String(
                pad(s["row"].s(), 17, True),
                " ",
                s["players"].i(),
                " ",
                pad(score, 14),
                " ",
                pad(per, 30),
                " ",
                pad(fixed(s["decisions"].f(), 0), 6),
                " ",
                pad(fixed(s["decisions_per_seat"].f(), 1), 8),
                " ",
                pad(fixed(s["rounds"].f(), 1), 6),
                " ",
                pad(fixed(100 * s["capped"].f(), 1), 5),
                "% ",
                pad(fixed(s["points"].f(), 1), 5),
                " ",
                pad(fixed(s["posts_per_seat"].f(), 2), 5),
                " ",
                pad(fixed(s["workshops_per_seat"].f(), 2), 5),
                " ",
                pad(fixed(s["contracts_per_seat"].f(), 2), 5),
                " ",
                pad(fixed(s["trades_per_seat"].f(), 2), 6),
                " ",
                pad(fixed(s["market_buys_per_seat"].f(), 2), 6),
                " ",
                pad(fixed(s["produced_per_seat"].f(), 1), 5),
                " ",
                pad(String(s["steps_per_s"].i()), 8),
            )
        )
    print(
        "score: the bot seat's mean score (fair share 1/P); per seat:"
        " ref_vs_random by the bot's seat, "
        + "otherwise each seat's mean score"
    )
