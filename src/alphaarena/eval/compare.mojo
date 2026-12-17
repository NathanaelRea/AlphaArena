from alphaarena.data import Json, now, mkdir
from alphaarena.schema import schema_hash
from alphaarena.sim import Sim
from .play import (
    Player,
    summarize,
    default_opponent,
    sample_settings,
    play_schedule,
    players_of,
    interval,
    read_csv,
    write_csv,
    write_output,
)
from .sprt import SprtResult, sprt, describe, verdict_meaning


def result_json(r: SprtResult) -> Json:
    var result = Json.obj()
    result.set("n", Json(r.n))
    result.set("score_a", Json(r.score_a.value()) if r.score_a else Json())
    result.set("score_b", Json(r.score_b.value()) if r.score_b else Json())
    result.set("wins_a", Json(r.wins_a))
    result.set("wins_b", Json(r.wins_b))
    result.set("a_better", Json(r.a_better))
    result.set("b_better", Json(r.b_better))
    result.set("d", Json(r.d))
    result.set("diff", Json(r.diff))
    var ci = Json.array()
    if r.ci95:
        ci = interval(r.ci95.value()[0], r.ci95.value()[1])
    else:
        ci.push(Json())
        ci.push(Json())
    result.set("ci95", ci)
    result.set("delta", Json(r.delta))
    result.set("alpha", Json(r.alpha))
    result.set("beta", Json(r.beta))
    result.set("q1", Json(r.q1))
    result.set("llr", Json(r.llr))
    result.set("bounds", interval(r.bounds[0], r.bounds[1]))
    result.set("verdict", Json(r.verdict))
    return result^


def config_diff(a: Json, b: Json, prefix: String = "") -> Json:
    var out = Json.obj()
    var keys = a.keys()
    for key in b.keys():
        if not a.has(key):
            keys.append(key.copy())
    for key in keys:
        if not prefix and key == "_config_path":
            continue
        var av = a[key]
        var bv = b[key]
        var path = String(prefix, ".", key) if prefix else key.copy()
        if av.kind() == "object" and bv.kind() == "object":
            var inner = config_diff(av, bv, path)
            for nested in inner.keys():
                out.set(nested, inner[nested])
        elif av.dump() != bv.dump():
            var difference = Json.obj()
            difference.set("a", av)
            difference.set("b", bv)
            out.set(path, difference)
    return out^


def score(row: Json) -> Float64:
    if row["result"].i() < 0:
        return 0.0
    if row["players"].i(1) == 1:
        return Float64(Int(row["win"].b()))
    return row["score"].f()


def pair_scores(
    a: List[Json], b: List[Json]
) raises -> Tuple[List[Int], List[Float64], List[Float64]]:
    var other = Dict[Int, Json]()
    for row in b:
        other[row["seed"].i()] = row.copy()
    var seeds = List[Int]()
    var av = List[Float64]()
    var bv = List[Float64]()
    for row in a:
        var seed = row["seed"].i()
        if seed not in other:
            continue
        ref counterpart = other[seed]
        if (
            row["players"].i() != counterpart["players"].i()
            or row["seat"].i() != counterpart["seat"].i()
        ):
            raise Error(
                String(
                    (
                        "paired results must share a seat and player count for"
                        " seed "
                    ),
                    seed,
                )
            )
        seeds.append(seed)
        av.append(score(row))
        bv.append(score(counterpart))
    return (seeds^, av^, bv^)


struct Side(Movable):
    var player: Optional[Player]
    var opponent: Optional[Player]
    var recorded: Dict[Int, Json]
    var source: String

    def __init__(
        out self,
        spec: String,
        schema: Json,
        cfg: Json,
        opp: String,
        opponent_cfg: Json,
        device: String,
    ) raises:
        self.player = None
        self.opponent = None
        self.recorded = Dict[Int, Json]()
        self.source = String()
        if spec.endswith(".csv"):
            self.source = spec
            for row in read_csv(spec):
                self.recorded[row["seed"].i()] = row.copy()
        else:
            self.player = Player(spec, schema, cfg, device=device)
            if opp:
                self.opponent = Player(opp, schema, opponent_cfg, device=device)

    def evaluate(
        mut self,
        mut sim: Sim,
        seeds: List[Int],
        settings: List[Json],
        seats: List[Int],
        steps: Int,
        mut rows: List[Json],
    ) raises:
        if self.player:
            var played = play_schedule(
                sim,
                self.player.value(),
                self.opponent,
                seeds,
                settings,
                seats,
                steps,
            )
            for row in played:
                rows.append(row.copy())
        else:
            for seed in seeds:
                rows.append(self.recorded[seed].copy())

    def describe(self, schema: Json, config_path: String) -> Json:
        var out = Json.obj()
        if self.player:
            out = self.player.value().describe()
        else:
            out.set("recorded", Json(self.source))
        out.set("game", schema["game"])
        out.set("schema_hash", Json(schema_hash(schema)))
        out.set("config", Json(config_path))
        return out^


def compare(
    cfg_a: Json,
    a: String,
    cfg_b: Json,
    b: String,
    seeds: List[Int],
    settings: Json,
    opponent: String,
    seat: Int,
    output_dir: String,
    steps: Int,
    split: String = "validation",
    config_a: String = "",
    config_b: String = "",
    device: String = "",
    envs: Int = 0,
    quiet: Bool = False,
) raises -> Json:
    var sprt_config = cfg_a["sprt"]
    var batch = sprt_config["batch"].i()
    var max_games = sprt_config["max_games"].i()
    if batch < 1 or max_games < 1:
        raise Error("sprt.batch and sprt.max_games must be at least 1")
    var width = envs if envs else cfg_a.path("eval.envs").i(1)
    if width < 1 or not len(seeds):
        raise Error("compare needs positive --envs and at least one seed")
    width = min(width, batch, max_games, len(seeds))
    var sim_a = Sim(cfg_a, width)
    var sim_b = Sim(cfg_b, width)
    var game = sim_a.schema["game"].s()
    if game != sim_b.schema["game"].s():
        raise Error("compare requires players of the same game")
    var multi = sim_a.schema.path("players.max").i(1) > 1
    if not multi and (opponent or seat > 0):
        raise Error("opponent and seat require a multiplayer game")
    var opp = String()
    if multi:
        opp = opponent if opponent else default_opponent(sim_a.schema)
    var sa = Side(a, sim_a.schema, cfg_a, opp, cfg_a, device)
    var sb = Side(b, sim_b.schema, cfg_b, opp, cfg_a, device)
    var available = List[Int]()
    for seed in seeds:
        if (not sa.source or seed in sa.recorded) and (
            not sb.source or seed in sb.recorded
        ):
            available.append(seed)
        if len(available) == max_games:
            break
    if not len(available):
        raise Error("no common seeds to compare")
    var start = now()
    var rows_a = List[Json]()
    var rows_b = List[Json]()
    var rounds = Json.array()
    var stop = String()
    var summary = Json.obj()
    summary.set("game", Json(game))
    summary.set("a", sa.describe(sim_a.schema, config_a))
    summary.set("b", sb.describe(sim_b.schema, config_b))
    summary.set("config_diff", config_diff(cfg_a, cfg_b))
    summary.set("opponent", Json(opp) if opp else Json())
    summary.set("settings", settings.copy())
    summary.set("sprt", sprt_config.copy())
    for first in range(0, len(available), batch):
        var group = List[Int](
            available[first : min(first + batch, len(available))]
        )
        var selected = List[Json]()
        var seats = List[Int]()
        for seed in group:
            var game_setting = sample_settings(settings, seed)
            var game_seat = seat
            if sa.source:
                game_setting = sa.recorded[seed]["settings"]
                game_seat = sa.recorded[seed]["seat"].i()
            elif sb.source:
                game_setting = sb.recorded[seed]["settings"]
                game_seat = sb.recorded[seed]["seat"].i()
            if (
                sa.source
                and sb.source
                and game_setting.dump() != sb.recorded[seed]["settings"].dump()
            ):
                raise Error(
                    String("recorded settings disagree for seed ", seed)
                )
            selected.append(game_setting^)
            seats.append(game_seat)
        sa.evaluate(
            sim_a,
            group,
            selected,
            seats,
            steps if steps > 0 else cfg_a.path("eval.max_steps").i(),
            rows_a,
        )
        sb.evaluate(
            sim_b,
            group,
            selected,
            seats,
            steps if steps > 0 else cfg_b.path("eval.max_steps").i(),
            rows_b,
        )
        var played = len(rows_a)
        var paired = pair_scores(rows_a, rows_b)
        var result = sprt(
            paired[1],
            paired[2],
            sprt_config["delta"].f(),
            sprt_config["alpha"].f(),
            sprt_config["beta"].f(),
        )
        if (
            not quiet
            or result.verdict != "undecided"
            or played == len(available)
        ):
            print(describe(result))
        var r = result_json(result)
        r.set("elapsed_s", Json(now() - start))
        rounds.push(r.copy())
        if result.verdict != "undecided":
            stop = result.verdict
        elif played == len(available):
            stop = "max_games" if played >= max_games else "seeds"
        var seed_meta = Json.obj()
        seed_meta.set("split", Json(split))
        seed_meta.set("planned", Json(len(available)))
        seed_meta.set("played", Json(played))
        seed_meta.set("first", Json(available[0]))
        seed_meta.set("last", Json(available[played - 1]))
        summary.set("seeds", seed_meta)
        summary.set("stopped", Json(stop) if stop else Json())
        summary.set("verdict", Json(result.verdict))
        summary.set("meaning", Json(verdict_meaning(result.verdict)))
        summary.set("result", r)
        summary.set("rounds", rounds.copy())
        summary.set("summary_a", summarize(rows_a))
        summary.set("summary_b", summarize(rows_b))
        summary.set("elapsed_s", Json(now() - start))
        if output_dir:
            write_csv(String(output_dir, "/a.csv"), rows_a, sim_a.schema)
            write_csv(String(output_dir, "/b.csv"), rows_b, sim_b.schema)
            summary.set(
                "files",
                Json.parse(
                    '{"a":"a.csv","b":"b.csv","summary":"summary.json"}'
                ),
            )
            write_output(String(output_dir, "/summary.json"), summary.dump())
        if stop:
            break
    return summary^
