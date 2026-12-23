from std.math import exp, log, round, sqrt
from std.os import listdir
from std.os.path import isdir
from alphaarena.data import Args, Json, Rng, now
from alphaarena.sim import Sim
from alphaarena.sim.outcomes import check_outcome
from .play import (
    Player,
    players_of,
    sample_settings,
    seeds_arg,
    play_many,
    write_output,
    csv_escape,
    parent_dir,
)
from .statistics import Samples


def enumerate_tables(
    mut tables: List[List[Int]],
    mut table: List[Int],
    players: Int,
    seats: Int,
    start: Int,
):
    if len(table) == seats:
        if table[0] != table[seats - 1]:
            tables.append(table.copy())
        return
    for p in range(start, players):
        table.append(p)
        enumerate_tables(
            tables, table, players, seats, p + Int(players >= seats)
        )
        _ = table.pop()


def tables_for(players: Int, seats: Int) raises -> List[List[Int]]:
    if players < 2 or seats < 2:
        raise Error("league tables require at least two players and two seats")
    var tables = List[List[Int]]()
    var table = List[Int]()
    enumerate_tables(tables, table, players, seats, 0)
    return tables^


def fit_bt(
    wins: List[Float64], counts: List[Float64], players: Int
) -> List[Float64]:
    var strength = List[Float64](length=players, fill=0.0)
    for _ in range(500):
        var largest = 0.0
        for i in range(players):
            var gradient = 0.0
            var curvature = 0.0
            for j in range(players):
                var n = counts[i * players + j]
                if n > 0.0:
                    var p = 1.0 / (1.0 + exp(strength[j] - strength[i]))
                    gradient += wins[i * players + j] - n * p
                    curvature += n * p * (1.0 - p)
            if curvature > 1e-12:
                var step = min(1.0, max(-1.0, gradient / curvature))
                strength[i] += step
                largest = max(largest, abs(step))
        if largest < 1e-10:
            break
    return strength^


@fieldwise_init
struct Match(Copyable, Movable):
    var a: Int
    var b: Int
    var score: Float64
    var group: Int


def score_groups(groups: List[Json]) -> List[Match]:
    var matches = List[Match]()
    for g in range(len(groups)):
        var players = groups[g]["indices"]
        var scores = groups[g]["scores"]
        for i in range(len(scores)):
            for j in range(i + 1, len(scores)):
                var a = players[i].i()
                var b = players[j].i()
                if a == b:
                    continue
                var left = scores[i].f()
                var right = scores[j].f()
                matches.append(
                    Match(
                        a,
                        b,
                        1.0 if left > right else (0.0 if left < right else 0.5),
                        g,
                    )
                )
    return matches^


def fit_ratings(
    matches: List[Match], weights: List[Int], players: Int, anchor: Int
) -> Tuple[List[Float64], List[Bool]]:
    var wins = List[Float64](length=players * players, fill=0.0)
    var counts = List[Float64](length=players * players, fill=0.0)
    var met = List[Bool](length=players * players, fill=False)
    var played = List[Bool](length=players, fill=False)
    for game in matches:
        var left = game.a * players + game.b
        var right = game.b * players + game.a
        if not met[left]:
            wins[left] += 0.5
            wins[right] += 0.5
            counts[left] += 1.0
            counts[right] += 1.0
            met[left] = True
            met[right] = True
        var weight = Float64(weights[game.group])
        wins[left] += weight * game.score
        wins[right] += weight * (1.0 - game.score)
        counts[left] += weight
        counts[right] += weight
        played[game.a] = True
        played[game.b] = True
    var strengths = fit_bt(wins, counts, players)
    var center = Samples()
    for i in range(players):
        if played[i]:
            center.add(strengths[i])
    var baseline = (
        strengths[anchor] if anchor >= 0 and played[anchor] else center.mean
    )
    for i in range(players):
        strengths[i] = (strengths[i] - baseline) * (400.0 / log(10.0))
    return (strengths^, played^)


def sort_samples(mut values: List[Float64]):
    for i in range(1, len(values)):
        var j = i
        while j > 0 and values[j - 1] > values[j]:
            var value = values[j - 1]
            values[j - 1] = values[j]
            values[j] = value
            j -= 1


def percentile(values: List[Float64], p: Float64) -> Float64:
    var position = p * Float64(len(values) - 1)
    var lo = Int(position)
    var t = position - Float64(lo)
    return values[lo] * (1.0 - t) + values[min(len(values) - 1, lo + 1)] * t


def checkpoint_version(filename: String) -> Int:
    if filename.startswith("v") and filename.endswith(".aa"):
        var parts = filename.split(".")
        try:
            return Int(String(parts[0])[byte=1:])
        except:
            pass
    return -1


def last_component(path: String) -> String:
    var pieces = path.rstrip("/").split("/")
    return String(pieces[len(pieces) - 1])


def expand_players(
    requested: List[String], per_run: Int
) raises -> Tuple[List[String], List[String]]:
    var specs = List[String]()
    var labels = List[String]()
    for path in requested:
        if isdir(path):
            var versions = List[Int]()
            var by_version = Dict[Int, String]()
            # A run directory, or a folder of numbered checkpoints such as RUN/pool.
            var folder = String(path, "/checkpoints")
            var run = last_component(path)
            if not isdir(folder):
                folder = path.copy()
                if run == "pool":
                    run = String(last_component(parent_dir(path)), "/pool")
            for filename in listdir(folder):
                var version = checkpoint_version(filename)
                if version >= 0:
                    versions.append(version)
                    by_version[version] = filename.copy()
            for i in range(1, len(versions)):
                var j = i
                while j > 0 and versions[j] < versions[j - 1]:
                    var value = versions[j]
                    versions[j] = versions[j - 1]
                    versions[j - 1] = value
                    j -= 1
            if not len(versions):
                raise Error(String("no numbered checkpoints in ", path))
            var take = len(versions) if per_run <= 0 else min(
                per_run, len(versions)
            )
            for i in range(take):
                var selected = len(versions) - 1 if take == 1 else Int(
                    round(Float64(i * (len(versions) - 1)) / Float64(take - 1))
                )
                var version = versions[selected]
                var spec = String(folder, "/", by_version[version])
                if spec not in specs:
                    specs.append(spec^)
                    labels.append(String(run, "/v", version))
        elif path not in specs:
            specs.append(path.copy())
            if path == "random" or path == "reference":
                labels.append(path.copy())
            else:
                var filename = last_component(path)
                var directory = parent_dir(path)
                var parent = last_component(directory)
                if parent == "checkpoints" or parent == "best":
                    parent = last_component(parent_dir(directory))
                var version = checkpoint_version(filename)
                labels.append(
                    String(parent, "/v", version) if version
                    >= 0 else String(parent, "/", filename)
                )
    for i in range(len(labels)):
        var duplicate = True
        while duplicate:
            duplicate = False
            for j in range(i):
                if labels[j] == labels[i]:
                    labels[i] += "'"
                    duplicate = True
                    break
    return (specs^, labels^)


def worst_pairing(
    points: List[Float64], counts: List[Int], labels: List[String], a: Int
) -> Json:
    """The opponent a player scores least against. An exploitability proxy: the best response in the league.
    """
    var n = len(labels)
    var out = Json.obj()
    var lowest = Float64(2)
    for b in range(n):
        if counts[n * a + b]:
            var score = points[n * a + b] / Float64(counts[n * a + b])
            if score < lowest:
                lowest = score
                out.set("worst_opponent", Json(labels[b]))
                out.set("score", Json(score))
                out.set("games", Json(counts[n * a + b]))
    return out^


def run_of(label: String, description: Json) -> String:
    """`RUN/v12` belongs to RUN. Bots and single files without a version belong to no run.
    """
    if description["player"].s() != "model":
        return ""
    var parts = label.split("/v")
    if len(parts) < 2:
        return ""
    var tail = String(parts[len(parts) - 1])
    return String(
        label[byte = 0 : label.byte_length() - tail.byte_length() - 2]
    )


def run_forgetting(
    points: List[Float64],
    counts: List[Int],
    labels: List[String],
    descriptions: List[Json],
) -> Json:
    """Where the newest checkpoint of a run does worse than an earlier one of the same run: against another
    league player, or against the earlier checkpoint itself (below an even score).
    """
    var n = len(labels)
    var out = Json.array()
    for latest in range(n):
        var run = run_of(labels[latest], descriptions[latest])
        if not run:
            continue
        var newest = True
        for other in range(n):
            if (
                run_of(labels[other], descriptions[other]) == run
                and descriptions[other]["version"].i()
                > descriptions[latest]["version"].i()
            ):
                newest = False
        if not newest:
            continue
        for earlier in range(n):
            if (
                earlier == latest
                or run_of(labels[earlier], descriptions[earlier]) != run
            ):
                continue
            for o in range(n):
                var before = Float64(0.5)
                if o != earlier:
                    if (
                        o == latest
                        or run_of(labels[o], descriptions[o]) == run
                        or not counts[n * earlier + o]
                    ):
                        continue
                    before = points[n * earlier + o] / Float64(
                        counts[n * earlier + o]
                    )
                if not counts[n * latest + o]:
                    continue
                var after = points[n * latest + o] / Float64(
                    counts[n * latest + o]
                )
                if after < before:
                    var row = Json.obj()
                    row.set("run", Json(run))
                    row.set("latest", Json(labels[latest]))
                    row.set("earlier", Json(labels[earlier]))
                    row.set("opponent", Json(labels[o]))
                    row.set("earlier_score", Json(before))
                    row.set("latest_score", Json(after))
                    row.set("drop", Json(before - after))
                    row.set("games", Json(counts[n * latest + o]))
                    out.push(row)
    return out^


def opponent_mixtures(
    points: List[Float64],
    counts: List[Int],
    labels: List[String],
    descriptions: List[Json],
    power: Float64,
) -> Json:
    """For each checkpoint, weights over the league players it met, heavier on those it scores less against:
    (1 - pairwise score) ^ power, normalized. Candidates for `selfplay.frozen_paths`.
    """
    var n = len(labels)
    var out = Json.array()
    for a in range(n):
        if descriptions[a]["player"].s() != "model":
            continue
        var weights = List[Float64](length=n, fill=0.0)
        var total = Float64(0)
        for b in range(n):
            if counts[n * a + b]:
                var lost = 1.0 - points[n * a + b] / Float64(counts[n * a + b])
                weights[b] = Float64(1)
                if power > 0:
                    weights[b] = exp(power * log(max(lost, 1e-6)))
                total += weights[b]
        var opponents = Json.array()
        for b in range(n):
            if counts[n * a + b] and total > 0:
                var row = Json.obj()
                row.set("player", Json(labels[b]))
                row.set("spec", descriptions[b]["spec"])
                row.set(
                    "score",
                    Json(points[n * a + b] / Float64(counts[n * a + b])),
                )
                row.set("weight", Json(weights[b] / total))
                opponents.push(row)
        var mixture = Json.obj()
        mixture.set("candidate", Json(labels[a]))
        mixture.set("power", Json(power))
        mixture.set("opponents", opponents)
        out.push(mixture)
    return out^


def play_rotation(
    mut sim: Sim,
    mut players: List[Player],
    order: List[Int],
    labels: Json,
    index: Int,
    rotation: Int,
    seeds: List[Int],
    settings: List[Json],
    steps: Int,
    mut rows: List[Json],
    mut groups: List[Json],
) raises -> Int:
    """Play the same lineup on a batch of deals, keeping a random stream for each seat.
    """
    var seats = len(order)
    var indices = Json.array()
    for p in order:
        indices.push(Json(p))
    var errors = 0
    for first in range(0, len(seeds), sim.n_envs):
        var count = min(sim.n_envs, len(seeds) - first)
        var rngs = List[Rng](capacity=count * seats)
        var turns = List[Int](length=count, fill=0)
        var scores = List[Json](length=count, fill=Json.array())
        var failures = List[Json](length=count, fill=Json())
        var active = List[Int](range(count))
        for env in range(count):
            var seed = seeds[first + env]
            sim.reset(env, seed, settings[first + env])
            for seat in range(seats):
                rngs.append(Rng(seed ^ (seat * 0x75EA9)))
        while len(active):
            var remaining = List[Int](capacity=len(active))
            for env in active:
                if turns[env] >= steps:
                    failures[env] = Json(
                        String("cut off after ", steps, " steps")
                    )
                    continue
                var seat = sim.frame(env).to_play
                if seat < 0 or seat >= seats:
                    raise Error("invalid acting seat in league")
                var p = order[seat]
                var stream = env * seats + seat
                players[p].rng = rngs[stream].copy()
                var action = players[p].act(sim, env)
                rngs[stream] = players[p].rng.copy()
                var outcome = sim.step(env, action)
                turns[env] += 1
                if outcome.status < 0:
                    failures[env] = Json(outcome.error)
                elif outcome.done:
                    if sim.schema.path("outcome.scoring").s() == "shared":
                        check_outcome(outcome, seats, True)
                    for s in range(seats):
                        scores[env].push(Json(Float64(outcome.scores[s])))
                else:
                    remaining.append(env)
            active = remaining^
        for env in range(count):
            var detail = Json.obj()
            detail.set("table", Json(index))
            detail.set("rotation", Json(rotation))
            detail.set("seed", Json(seeds[first + env]))
            detail.set("settings", settings[first + env])
            detail.set("players", labels)
            detail.set("scores", scores[env])
            detail.set("steps", Json(turns[env]))
            detail.set("error", failures[env])
            rows.append(detail^)
            if failures[env].kind() != "null":
                errors += 1
                continue
            var group = Json.obj()
            group.set("indices", indices)
            group.set("scores", scores[env])
            groups.append(group^)
    return errors


def league_command(
    args: Args, cfg: Json, settings: Json, config_path: String
) raises -> Int:
    var expanded = expand_players(
        args.all("--players"),
        Int(args.get("--per-run", String(cfg.path("league.per_run").i()))),
    )
    ref specs = expanded[0]
    ref player_labels = expanded[1]
    if len(specs) < 2:
        raise Error("league requires at least two players via --players")
    var requested = Int(
        args.get("--games", String(cfg.path("league.games").i()))
    )
    if requested < 1:
        raise Error("league requires at least one game")
    var envs = Int(args.get("--envs", String(cfg.path("eval.envs").i())))
    if envs < 1:
        raise Error("league requires at least one environment")
    var sim = Sim(cfg, min(envs, requested))
    var shared = sim.schema.path("outcome.scoring").s() == "shared"
    if shared and not args.has("--tables"):
        raise Error("use --tables FILE to evaluate cooperative partners without competitive ratings")
    var settings0 = sample_settings(settings, 0)
    var seats = players_of(sim.schema, settings0)
    var seeds = seeds_arg(
        cfg, String((requested + seats - 1) // seats), config_path
    )
    if not len(seeds):
        raise Error("league requires held-out seeds")
    var players = List[Player]()
    var descriptions = List[Json]()
    var anchor = args.get("--anchor", cfg.path("league.anchor").s("auto"))
    var anchor_index = -1
    var random_index = -1
    for i in range(len(specs)):
        var player = Player(
            specs[i], sim.schema, cfg, device=args.get("--device")
        )
        var info = player.describe()
        info.set("label", Json(player_labels[i]))
        info.set("spec", Json(specs[i]))
        descriptions.append(info^)
        players.append(player^)
        if (
            player_labels[i] == anchor
            or specs[i] == anchor
            or (anchor == "auto" and specs[i] == "reference")
        ):
            anchor_index = i
        if specs[i] == "random":
            random_index = i
    if anchor == "auto" and anchor_index < 0:
        anchor_index = random_index
    if (
        anchor != ""
        and anchor != "mean"
        and anchor != "auto"
        and anchor_index < 0
    ):
        raise Error("league anchor must match a player")
    var tables = List[List[Int]]()
    if seats > 1:
        tables = tables_for(len(players), seats)
    else:
        tables.append(List[Int](range(len(players))))
    var groups = List[Json]()
    var rows = List[Json]()
    var errors = 0
    var steps = cfg.path("eval.max_steps").i()
    var start = now()
    if seats == 1:
        var per_player = List[List[Json]]()
        for p in range(len(players)):
            var opponent = Optional[Player]()
            per_player.append(
                play_many(sim, players[p], opponent, seeds, settings, 0, steps)
            )
        for i in range(len(seeds)):
            var order = Json.array()
            var scores = Json.array()
            for p in range(len(players)):
                ref row = per_player[p][i]
                order.push(Json(p))
                scores.push(row["score"])
                var detail = Json.obj()
                detail.set("table", Json(0))
                detail.set("rotation", Json(0))
                detail.set("seed", Json(seeds[i]))
                detail.set("settings", row["settings"])
                var label = Json.array()
                label.push(Json(player_labels[p]))
                detail.set("players", label)
                detail.set("scores", row["scores"])
                detail.set("steps", row["steps"])
                detail.set("error", row["error"])
                errors += Int(row["result"].i() < 0)
                rows.append(detail^)
            var group = Json.obj()
            group.set("indices", order)
            group.set("scores", scores)
            groups.append(group^)
    else:
        var selected = List[Json](capacity=len(seeds))
        for seed in seeds:
            var game_settings = sample_settings(settings, seed)
            if players_of(sim.schema, game_settings) != seats:
                raise Error("league requires a fixed seat count")
            selected.append(game_settings^)
        for index in range(len(tables)):
            ref table = tables[index]
            for rotation in range(seats):
                var order = List[Int](capacity=seats)
                var labels = Json.array()
                for seat in range(seats):
                    var p = table[(seat - rotation + seats) % seats]
                    order.append(p)
                    labels.push(Json(player_labels[p]))
                errors += play_rotation(
                    sim,
                    players,
                    order,
                    labels,
                    index,
                    rotation,
                    seeds,
                    selected,
                    steps,
                    rows,
                    groups,
                )
    if args.has("--tables"):
        var panel = Json.obj()
        var roster = Json.array()
        var games = Json.array()
        for description in descriptions:
            roster.push(description)
        for detail in rows:
            games.push(detail)
        panel.set("shared", Json(shared))
        panel.set("errors", Json(errors))
        panel.set("roster", roster)
        panel.set("games", games)
        write_output(args.get("--tables"), panel.dump())
        return Int(errors > 0)
    var matches = score_groups(groups)
    var ratings = fit_ratings(
        matches,
        List[Int](length=len(groups), fill=1),
        len(players),
        anchor_index,
    )
    var bootstrap = Int(
        args.get("--bootstrap", String(cfg.path("league.bootstrap").i()))
    )
    var bootstrap_scores = List[List[Float64]](
        length=len(players), fill=List[Float64]()
    )
    var rng = Rng(0)
    if len(groups) > 1:
        for _ in range(bootstrap):
            var weights = List[Int](length=len(groups), fill=0)
            for _ in range(len(groups)):
                weights[rng.rand(len(groups))] += 1
            var sampled = fit_ratings(
                matches, weights, len(players), anchor_index
            )
            for i in range(len(players)):
                bootstrap_scores[i].append(sampled[0][i])
    var n = len(players)
    var win = List[Int](length=n, fill=0)
    var loss = List[Int](length=n, fill=0)
    var draw = List[Int](length=n, fill=0)
    var points = List[Float64](length=n * n, fill=0.0)
    var counts = List[Int](length=n * n, fill=0)
    var group_scores = List[Samples](length=n, fill=Samples())
    for group in groups:
        var indices = group["indices"]
        var scores = group["scores"]
        for i in range(len(indices)):
            group_scores[indices[i].i()].add(scores[i].f())
    var seat_scores = List[Samples](length=n * seats, fill=Samples())
    if seats > 1:
        for group in groups:
            var indices = group["indices"]
            var scores = group["scores"]
            for i in range(len(indices)):
                seat_scores[indices[i].i() * seats + i].add(scores[i].f())
    for game in matches:
        var left = n * game.a + game.b
        var right = n * game.b + game.a
        points[left] += game.score
        counts[left] += 1
        points[right] += 1.0 - game.score
        counts[right] += 1
        if game.score == 1.0:
            win[game.a] += 1
            loss[game.b] += 1
        elif game.score == 0.0:
            loss[game.a] += 1
            win[game.b] += 1
        else:
            draw[game.a] += 1
            draw[game.b] += 1
    var rank_order = List[Int]()
    for i in range(n):
        var at = 0
        var elo = ratings[0][i] if ratings[1][i] else -1.0e20
        while at < len(rank_order):
            var prior = rank_order[at]
            var compare_elo = ratings[0][prior] if ratings[1][
                prior
            ] else -1.0e20
            if elo > compare_elo:
                break
            at += 1
        rank_order.insert(at, i)
    var table_scores = Json.array()
    var rating_csv = String(
        "rank,player,elo,se,elo_lo,elo_hi,games,score,fair_share,wins,draws,losses,version,spec\n"
    )
    var seat_csv = String("player,seat,games,score\n")
    var player_info = Json.array()
    for info in descriptions:
        player_info.push(info)
    for rank in range(n):
        var i = rank_order[rank]
        var row = descriptions[i].copy()
        row.set("player", Json(player_labels[i]))
        row.set("rank", Json(rank + 1) if ratings[1][i] else Json())
        row.set("elo", Json(ratings[0][i]) if ratings[1][i] else Json())
        row.set("played", Json(ratings[1][i]))
        row.set("games", Json(group_scores[i].count))
        row.set(
            "score",
            Json(group_scores[i].mean) if group_scores[i].count else Json(),
        )
        row.set("fair_share", Json(1.0 / Float64(seats)))
        row.set("wins", Json(win[i]))
        row.set("draws", Json(draw[i]))
        row.set("losses", Json(loss[i]))
        var ci = Json.array()
        var samples = Samples()
        if len(bootstrap_scores[i]) and ratings[1][i]:
            sort_samples(bootstrap_scores[i])
            ci.push(Json(percentile(bootstrap_scores[i], 0.025)))
            ci.push(Json(percentile(bootstrap_scores[i], 0.975)))
            for value in bootstrap_scores[i]:
                samples.add(value)
        else:
            ci.push(Json())
            ci.push(Json())
        row.set(
            "se",
            Json(sqrt(samples.m2 / Float64(samples.count - 1))) if samples.count
            > 1 else Json(),
        )
        row.set("ci95", ci)
        if seats > 1:
            var by_seat = Json.obj()
            for s in range(seats):
                ref at = seat_scores[i * seats + s]
                if at.count:
                    var cell = Json.obj()
                    cell.set("games", Json(at.count))
                    cell.set("score", Json(at.mean))
                    by_seat.set(String("seat ", s, " of ", seats), cell)
                    seat_csv += String(
                        csv_escape(player_labels[i]),
                        ",",
                        s,
                        ",",
                        at.count,
                        ",",
                        at.mean,
                        "\n",
                    )
            row.set("by_seat", by_seat)
        row.set(
            "exploitability", worst_pairing(points, counts, player_labels, i)
        )
        table_scores.push(row)
        rating_csv += String(
            csv_num(row["rank"]),
            ",",
            csv_escape(player_labels[i]),
            ",",
            csv_num(row["elo"]),
            ",",
            csv_num(row["se"]),
            ",",
            csv_num(ci[0]),
            ",",
            csv_num(ci[1]),
            ",",
            group_scores[i].count,
            ",",
            csv_num(row["score"]),
            ",",
            row["fair_share"].f(),
            ",",
            win[i],
            ",",
            draw[i],
            ",",
            loss[i],
            ",",
            csv_num(row["version"]),
            ",",
            csv_escape(specs[i]),
            "\n",
        )
        print(String(player_labels[i], " Elo ", row["elo"].dump()))
    var pairwise = Json.array()
    var pair_csv = String("a,b,games,score,expected\n")
    for a in range(n):
        for b in range(n):
            var index = n * a + b
            if not counts[index]:
                continue
            var actual = points[index] / Float64(counts[index])
            var strength_b = ratings[0][b]
            var strength_a = ratings[0][a]
            var expected = 1.0 / (
                1.0 + exp((strength_b - strength_a) * log(10.0) / 400.0)
            )
            var pair = Json.obj()
            pair.set("a", Json(player_labels[a]))
            pair.set("b", Json(player_labels[b]))
            pair.set("games", Json(counts[index]))
            pair.set("score", Json(actual))
            pair.set("expected", Json(expected))
            pairwise.push(pair)
            pair_csv += String(
                csv_escape(player_labels[a]),
                ",",
                csv_escape(player_labels[b]),
                ",",
                counts[index],
                ",",
                actual,
                ",",
                expected,
                "\n",
            )
    var output = args.get("--out", String("runs/league-", Int(start)))
    var score = Json.obj()
    score.set("ratings", table_scores)
    score.set("players", player_info)
    score.set("pairwise", pairwise)
    score.set(
        "forgetting",
        run_forgetting(points, counts, player_labels, descriptions),
    )
    score.set(
        "mixtures",
        opponent_mixtures(
            points,
            counts,
            player_labels,
            descriptions,
            cfg.path("league.mixture_power").f(1.0),
        ),
    )
    score.set("game", sim.schema["game"])
    score.set("multiplayer", Json(seats > 1))
    score.set("seats", Json(seats))
    score.set("tables", Json(len(tables)))
    score.set("games", Json(len(rows)))
    score.set("games_per_table", Json(len(seeds) * seats))
    score.set("errors", Json(errors))
    score.set("bootstrap", Json(bootstrap))
    score.set("prior_draws", Json(1.0))
    score.set("settings", settings)
    score.set(
        "anchor",
        Json(player_labels[anchor_index] if anchor_index >= 0 else "mean"),
    )
    score.set("elapsed_s", Json(now() - start))
    write_output(String(output, "/league.json"), score.dump())
    write_output(String(output, "/ratings.csv"), rating_csv)
    write_output(String(output, "/pairwise.csv"), pair_csv)
    if seats > 1:
        write_output(String(output, "/seats.csv"), seat_csv)
    var csv = String("table,rotation,seed,settings")
    for s in range(seats):
        csv += String(",player_", s)
    for s in range(seats):
        csv += String(",score_", s)
    csv += ",steps,error\n"
    for row in rows:
        csv += String(
            row["table"].i(),
            ",",
            row["rotation"].i(),
            ",",
            row["seed"].i(),
            ",",
            csv_escape(row["settings"].dump()),
        )
        for s in range(seats):
            csv += String(",", csv_escape(row["players"][s].s()))
        for s in range(seats):
            csv += String(",", csv_num(row["scores"][s]))
        csv += String(
            ",", row["steps"].i(), ",", csv_escape(row["error"].s()), "\n"
        )
    write_output(String(output, "/games.csv"), csv)
    return 0


def csv_num(value: Json) -> String:
    return "" if value.kind() == "null" else value.dump()
