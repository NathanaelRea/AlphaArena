from alphaarena.data import Args, Json, now, read_text
from alphaarena.schema import schema_hash
from alphaarena.features import assistance_manifest
from alphaarena.config import (
    defaults,
    load_config,
    override_config,
)
from alphaarena.sim import Sim
from alphaarena.loop.plateau import analyze, read_eval_log
from alphaarena.loop.report import report_command
from alphaarena.loop.trial import trial_command
from .play import (
    Player,
    check_non_test_seeds,
    default_opponent,
    play_many,
    sample_settings,
    seed_split,
    seeds_arg,
    setting_overrides,
    summarize,
    write_csv,
    write_output,
)
from .compare import compare
from .league import league_command
from .sweep import sweep_command


def eval_command(command: String, args: Args, cfg: Json) raises -> Int:
    var config_path = String()
    if len(args.pos):
        config_path = args.pos[0]
    if command == "plateau":
        var records = read_eval_log(config_path)
        if not len(records):
            raise Error(
                String("no evaluations in ", config_path, "/eval.jsonl")
            )
        var loop = defaults()["loop"]
        try:
            var stored = Json.parse(
                read_text(String(config_path, "/run.json"))
            ).path("config.loop")
            for key in stored.keys():
                loop.set(key, stored[key])
        except:
            pass
        var margin = Float64(
            args.get("--margin", String(loop["plateau_margin"].f()))
        )
        var window = Int(
            args.get("--window", String(loop["plateau_window"].i()))
        )
        var report = analyze(records, margin, window)
        report.set("run_dir", Json(config_path))
        var path = args.get("--json")
        if path == "-":
            print(report.dump())
        else:
            if path:
                write_output(path, report.dump())
            print(
                String(
                    "Plateau status ",
                    report["status"].s(),
                    ". ",
                    report["reason"].s(),
                )
            )
        return 0
    if command == "trial":
        return trial_command(args, cfg, config_path)
    if command == "sweep":
        return sweep_command(args, cfg, config_path)
    if command == "report":
        return report_command(args, cfg, config_path)
    if command == "league":
        return league_command(
            args,
            cfg,
            setting_overrides(cfg, args.all("--settings")),
            config_path,
        )
    var spec = args.get("--seeds", "held-out")
    var seat = Int(args.get("--seat", "-1"))
    var steps = Int(args.get("--max-steps", "0"))
    if command == "compare":
        var a = args.get("--a")
        var b = args.get("--b")
        if not a or not b:
            raise Error("compare requires --a and --b")
        var path_b = args.get("--config-b", config_path)
        var cfg_a = override_config(cfg, args.all("--set-a"))
        var seeds = seeds_arg(cfg_a, spec, config_path)
        var settings = setting_overrides(cfg_a, args.all("--settings"))
        var cfg_b = cfg.copy()
        if path_b != config_path:
            cfg_b = load_config(path_b, args.all("--set"))
        cfg_b = override_config(cfg_b, args.all("--set-b"))
        if spec == "test":
            var other = seeds_arg(cfg_b, "test", path_b)
            if len(other) != len(seeds) or other[0] != seeds[0]:
                raise Error(
                    "compare --seeds test requires matching reserved test seed"
                    " ranges"
                )
        else:
            check_non_test_seeds(cfg_b, seeds)
        var output = args.get("--out", String("runs/compare-", Int(now())))
        var width = Int(args.get("--envs", String(cfg_a.path("eval.envs").i())))
        if width < 1:
            raise Error("compare requires at least one environment")
        _ = compare(
            cfg_a,
            a,
            cfg_b,
            b,
            seeds,
            settings,
            args.get("--opponent"),
            seat,
            output,
            steps,
            seed_split(spec),
            config_path,
            path_b,
            args.get("--device"),
            width,
            args.has("--quiet"),
        )
        return 0
    if command != "eval":
        raise Error(String("unknown evaluation command ", command))
    var seeds = seeds_arg(cfg, spec, config_path)
    var settings = setting_overrides(cfg, args.all("--settings"))
    if steps <= 0:
        steps = cfg.path("eval.max_steps").i()
    var name = args.get("--player")
    if not name:
        raise Error("eval requires --player")
    var envs = Int(args.get("--envs", String(cfg.path("eval.envs").i())))
    if envs < 1:
        raise Error("eval requires at least one environment")
    var sim = Sim(cfg, min(envs, max(1, len(seeds))))
    var player = Player(
        name,
        sim.schema,
        cfg,
        args.has("--sample"),
        args.has("--no-ema"),
        Float64(args.get("--temperature", "1")),
        args.get("--device"),
        batched=sim.n_envs > 1,
    )
    if args.has("--intervene"):
        var plan = Json.parse(read_text(args.get("--intervene")))
        var mode = plan["mode"].s()
        if mode == "branch":
            if plan["branches"].kind() != "object":
                raise Error("branch requires a map of seeds to step and action")
        elif (
            sim.schema["game"].s() != "deckbuilder"
            or sim.schema["game_version"].s() != "2.0"
            or not sim.has("reference_bot")
            or sim.schema["entity_types"][0]["name"].s() != "player"
            or sim.schema["entity_types"][2]["name"].s() != "enemy"
            or sim.schema["entity_types"][0]["fields"][13]["name"].s() != "turn"
            or sim.schema["entity_types"][0]["fields"][14]["name"].s() != "fights_won"
            or sim.schema["entity_types"][2]["fields"][0]["name"].s() != "hp"
            or sim.schema["entity_types"][0]["fields"][13]["privileged"].b()
            or sim.schema["entity_types"][0]["fields"][14]["privileged"].b()
            or sim.schema["entity_types"][2]["fields"][0]["privileged"].b()
            or not ((mode == "one-fight" and plan["turns"].i() > 0)
                    or (mode == "permanent" and plan["turn"].i(10) > 0))
        ):
            raise Error("expected branch or a Deckbuilder v2 intervention")
        player.intervention = plan^
    var opponent = Optional[Player]()
    var opponent_name = args.get("--opponent")
    if sim.schema.path("players.max").i(1) > 1:
        if not opponent_name:
            opponent_name = default_opponent(sim.schema)
        opponent = Player(
            opponent_name,
            sim.schema,
            cfg,
            args.has("--sample"),
            args.has("--no-ema"),
            Float64(args.get("--temperature", "1")),
            args.get("--device"),
        )
    elif opponent_name or seat > 0:
        raise Error("opponent and seat require a multiplayer game")
    var start = now()
    var rows = play_many(
        sim, player, opponent, seeds, settings, seat, steps, args.has("--record-actions")
    )
    var summary = summarize(rows)
    if args.has("--intervene"):
        summary.set("intervention", player.intervention)
    summary.set("max_steps", Json(steps))
    var near_perfect = len(rows) > 0 and summary["wins"].i() * 100 >= len(rows) * 99
    summary.set("near_perfect", Json(near_perfect))
    # A forced first-seat win can disappear in the seat-averaged result.
    var flagged_seats = Json.obj()
    if summary.has("by_seat"):
        var seats = summary["by_seat"]
        for key in seats.keys():
            var totals = seats[key]
            if totals["wins"].i() * 100 >= totals["games"].i() * 99:
                var counts = Json.obj()
                counts.set("wins", totals["wins"])
                counts.set("games", totals["games"])
                flagged_seats.set(key, counts)
        summary.set("near_perfect_seats", flagged_seats)
    summary.set("config", Json(config_path))
    summary.set("game", sim.schema["game"])
    summary.set("schema_hash", Json(schema_hash(sim.schema)))
    summary.set("settings", settings)
    summary.set("seeds", Json(spec))
    summary.set("seed_split", Json(seed_split(spec)))
    summary.set("elapsed_s", Json(now() - start))
    summary.set("parameters", player.parameters())
    var latency = player.latency()
    for key in latency.keys():
        summary.set(key, latency[key])
    var player_info = player.describe()
    var assistance = assistance_manifest(cfg, sim.schema)
    if player.planner:
        var search = assistance["search"]
        search.set("enabled", Json(True))
        search.set("planner", player_info["player"])
        search.set("continuation", player_info["continuation"])
        assistance.set("search", search)
    summary.set("assistance", assistance)
    for key in player_info.keys():
        summary.set(key, player_info[key])
    if opponent:
        var info = opponent.value().describe()
        info.set("label", Json(opponent_name))
        summary.set("opponent", info)
    if args.has("--csv"):
        write_csv(args.get("--csv"), rows, sim.schema)
    var json_path = args.get("--json")
    if json_path:
        var details = Json.array()
        for row in rows:
            details.push(row)
        summary.set("games_detail", details)
        if json_path == "-":
            print(summary.dump())
        else:
            write_output(json_path, summary.dump())
    if json_path != "-":
        print(
            String(
                name,
                ": ",
                summary["wins"].i(),
                "/",
                len(rows),
                " wins, mean score ",
                summary["score"].dump(),
            )
        )
        if summary["errors"].i() > 0:
            print(
                String(
                    "Review: ", summary["errors"].i(), "/", len(rows),
                    " games ended with errors or cutoffs. They count as non-wins.",
                )
            )
        if near_perfect:
            print(
                "Review: at least 99% wins. Check difficulty, opponents and fresh"
                " seeds. Use --record-actions and --json for replay (docs/audit.md)."
            )
        elif len(flagged_seats.keys()):
            for key in flagged_seats.keys():
                var counts = flagged_seats[key]
                print(
                    String(
                        "Review: ", key, " won ", counts["wins"].i(), "/",
                        counts["games"].i(), " games. Check seat advantage on fresh openings.",
                    )
                )
    return 0
