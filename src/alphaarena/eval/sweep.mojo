from std.ffi import external_call
from std.math import exp, log, round
from alphaarena.data import Args, Json, Rng, now, mkdir, read_text
from alphaarena.config import override_config, load_config
from alphaarena.sim import Sim
from alphaarena.train import train
from .play import (
    Player,
    default_opponent,
    sample_settings,
    seeds_arg,
    play_one,
    summarize,
    write_csv,
    write_output,
    csv_escape,
)
from .background import atomic_text


def overrides_for(point: Json) -> List[String]:
    var result = List[String]()
    for key in point.keys():
        result.append(String(key, "=", point[key].dump()))
    return result^


def toml_value(value: Json) -> String:
    if value.kind() == "array":
        var text = String("[")
        for i in range(len(value)):
            if i:
                text += ", "
            text += toml_value(value[i])
        return String(text, "]")
    if value.kind() == "object":
        var text = String("{ ")
        var first = True
        for key in value.keys():
            if value[key].kind() == "null":
                continue
            if not first:
                text += ", "
            first = False
            text += String(Json(key).dump(), " = ", toml_value(value[key]))
        return String(text, " }")
    return value.dump()


def dump_toml(document: Json) -> String:
    var text = String()
    for key in document.keys():
        if key == "_config_path":
            continue
        var value = document[key]
        if value.kind() != "null":
            text += String(Json(key).dump(), " = ", toml_value(value), "\n")
    return text^


def sweep_points(cfg: Json, mode: String, trials: Int) raises -> List[Json]:
    var space = cfg.path("sweep.space")
    if not len(space):
        raise Error("sweep: [sweep.space] is empty")
    var points = List[Json]()
    var keys = space.keys()
    for key in keys:
        var spec = space[key]
        if spec.kind() == "array":
            if not len(spec):
                raise Error(String("sweep: empty dimension ", key))
            for i in range(len(spec)):
                _ = override_config(cfg, [String(key, "=", spec[i].dump())])
        elif mode == "random":
            var bounds = spec["uniform"]
            var logarithmic = spec.has("log_uniform")
            if logarithmic:
                bounds = spec["log_uniform"]
            if (
                len(spec) != 1
                or len(bounds) != 2
                or bounds[0].f() > bounds[1].f()
                or (logarithmic and bounds[0].f() <= 0.0)
            ):
                raise Error(String("sweep: invalid range ", key))
        else:
            raise Error("sweep grid requires a list for each dimension")
    if mode == "grid":
        points.append(Json.obj())
        for key in keys:
            var next_points = List[Json]()
            var spec = space[key]
            for point in points:
                for i in range(len(spec)):
                    var next = point.copy()
                    next.set(key, spec[i])
                    next_points.append(next^)
            points = next_points^
    elif mode == "random" and trials > 0:
        var rng = Rng(0x5EEB ^ cfg.path("train.seed").i())
        for _ in range(trials):
            var point = Json.obj()
            for key in keys:
                var spec = space[key]
                if spec.kind() == "array":
                    point.set(key, spec[rng.rand(len(spec))])
                else:
                    var logarithmic = spec.has("log_uniform")
                    var bounds = spec["log_uniform"] if logarithmic else spec[
                        "uniform"
                    ]
                    var lo = bounds[0].f()
                    var hi = bounds[1].f()
                    var fraction = rng.uniform()
                    var value = exp(
                        log(lo) + fraction * (log(hi) - log(lo))
                    ) if logarithmic else lo + fraction * (hi - lo)
                    point.set(
                        key,
                        Json(Int(round(value))) if cfg.path(key).kind()
                        == "int" else Json(value),
                    )
            points.append(point^)
    else:
        raise Error(
            "sweep requires grid mode or random mode with positive trials"
        )
    return points^


def better(a: Json, b: Json) -> Bool:
    var left = a["score"].f(-1.0)
    var right = b["score"].f(-1.0)
    if left != right:
        return left > right
    return a["win_rate"].f(-1.0) > b["win_rate"].f(-1.0)


def sweep_run(folder: String, index: Int) -> String:
    var number = String(index)
    while number.byte_length() < 3:
        var padded = String("0", number)
        number = padded^
    return String(folder, "/trial_", number)


def primary_opponent(cfg: Json, schema: Json) -> String:
    var names = cfg.path("eval.opponents")
    for i in range(len(names)):
        var name = names[i].s()
        if name != "reference" or default_opponent(schema) == "reference":
            return name
    return "random"


def run_trial(
    cfg: Json,
    options: Json,
    point: Json,
    seeds: List[Int],
    folder: String,
    i: Int,
) -> Json:
    var entry = Json.obj()
    var run = sweep_run(folder, i)
    entry.set("trial", Json(i))
    entry.set("params", point)
    entry.set("run_dir", Json(run))
    try:
        var scores_config = override_config(cfg, overrides_for(point))
        var trial_overrides = List[String]()
        trial_overrides.append("eval.background=false")
        trial_overrides.append(
            String("train.total_updates=", max(0, options["updates"].i()))
        )
        if options.has("time_limit_minutes"):
            trial_overrides.append(
                String(
                    "train.time_limit_minutes=",
                    options["time_limit_minutes"].f(),
                )
            )
        var trial_config = override_config(scores_config, trial_overrides)
        var training_start = now()
        var training = train(trial_config, run, "")
        entry.set("train_s", Json(now() - training_start))
        entry.set("version", training["version"])
        entry.set("env_steps", training["env_steps"])
        var eval_start = now()
        var sim = Sim(scores_config, 1)
        var model = Player(run, sim.schema, scores_config)
        var opponent = Optional[Player]()
        if sim.schema.path("players.max").i(1) > 1:
            opponent = Player(
                primary_opponent(scores_config, sim.schema),
                sim.schema,
                scores_config,
            )
        var rows = List[Json]()
        for seed in seeds:
            var settings = sample_settings(
                scores_config.path("settings.eval"), seed
            )
            rows.append(
                play_one(
                    sim,
                    model,
                    opponent,
                    seed,
                    settings,
                    -1,
                    scores_config.path("eval.max_steps").i(),
                )
            )
        var eval_result = summarize(rows)
        for key in eval_result.keys():
            entry.set(key, eval_result[key])
        entry.set("eval_s", Json(now() - eval_start))
        entry.set("status", Json("ok"))
        write_csv(String(run, "/eval.csv"), rows, sim.schema)
        write_output(String(run, "/eval.json"), eval_result.dump())
    except e:
        entry.set("status", Json("failed"))
        entry.set("error", Json(String(e)))
    return entry^


def sweep_command(args: Args, cfg: Json, config_path: String) raises -> Int:
    var start = now()
    var options = cfg["sweep"]
    var mode = args.get("--mode", options["mode"].s())
    var picks = sweep_points(
        cfg, mode, Int(args.get("--trials", String(options["trials"].i())))
    )
    var folder = args.get("--out", String("runs/sweep-", Int(start)))
    var games = options["eval_games"].i()
    if games < 1 or (
        options["updates"].i() <= 0 and options["time_limit_minutes"].f() <= 0.0
    ):
        raise Error(
            "sweep requires held-out games and a positive training budget"
        )
    var seeds = seeds_arg(cfg, String(games), config_path)
    if not len(seeds):
        raise Error("sweep requires held-out evaluation seeds")
    var completed = Json.array()
    var ranked = List[Json]()
    var result = Json.obj()
    result.set("mode", Json(mode))
    result.set("eval_games", Json(games))
    var parallel = max(1, Int(args.get("--parallel", "1")))
    var worker_ids = List[Int32](length=parallel, fill=0)
    for i in range(len(picks)):
        var slot = i % parallel
        if slot == 0 and parallel > 1:
            for j in range(min(parallel, len(picks) - i)):
                var index = i + j
                var path = sweep_run(folder, index)
                mkdir(path)
                var worker = external_call["fork", Int32]()
                if worker == 0:
                    var log_path = String(path, "/train.log")
                    var c_path = log_path.as_c_string_span()
                    var log_fd = external_call["creat", Int32](
                        c_path.ptr(), Int32(420)
                    )
                    if log_fd >= 0:
                        _ = external_call["dup2", Int32](log_fd, Int32(1))
                        _ = external_call["dup2", Int32](log_fd, Int32(2))
                        _ = external_call["close", Int32](log_fd)
                    try:
                        # A forked child has no threads but the one that called fork,
                        # so the learner's thread pool must not be used here.
                        var serial = override_config(
                            cfg, ["train.learner_threads=1"]
                        )
                        var trial = run_trial(
                            serial, options, picks[index], seeds, folder, index
                        )
                        atomic_text(
                            String(path, "/trial-result.json"), trial.dump()
                        )
                        external_call["_exit", NoneType](Int32(0))
                    except:
                        external_call["_exit", NoneType](Int32(1))
                worker_ids[j] = worker
        var entry = Json.obj()
        if parallel == 1 or worker_ids[slot] < 0:
            entry = run_trial(cfg, options, picks[i], seeds, folder, i)
        else:
            var status = Int32(0)
            var completed_pid = external_call["waitpid", Int32](
                worker_ids[slot], Pointer(to=status), Int32(0)
            )
            var path = sweep_run(folder, i)
            if completed_pid > 0 and status == 0:
                entry = Json.parse(
                    read_text(String(path, "/trial-result.json"))
                )
            else:
                entry.set("trial", Json(i))
                entry.set("params", picks[i])
                entry.set("run_dir", Json(path))
                entry.set("status", Json("failed"))
                entry.set(
                    "error",
                    Json(String("sweep worker exited with status ", status)),
                )
        var position = 0
        while position < len(ranked) and not better(entry, ranked[position]):
            position += 1
        ranked.insert(position, entry.copy())
        completed.push(entry)
        result.set("trials", completed)
        result.set("complete", Json(False))
        atomic_text(String(folder, "/sweep.json"), result.dump())
    var ranking = Json.array()
    var csv = String("rank,trial,status,score,win_rate,params,run_dir,error\n")
    for rank in range(len(ranked)):
        ref item = ranked[rank]
        ranking.push(item["trial"])
        csv += String(
            rank + 1,
            ",",
            item["trial"].i(),
            ",",
            item["status"].s(),
            ",",
            item["score"].dump(),
            ",",
            item["win_rate"].dump(),
            ",",
            csv_escape(item["params"].dump()),
            ",",
            csv_escape(item["run_dir"].s()),
            ",",
            csv_escape(item["error"].s()),
            "\n",
        )
    result.set("ranking", ranking)
    var ok = ranked[0]["status"].s() == "ok"
    if ok:
        var path = String(folder, "/best.toml")
        var best_config = override_config(
            cfg, overrides_for(ranked[0]["params"])
        )
        write_output(path, dump_toml(best_config))
        _ = load_config(path, [])
        result.set("best", ranked[0])
        result.set("best_config", Json(path))
    result.set("complete", Json(True))
    result.set("elapsed_s", Json(now() - start))
    atomic_text(String(folder, "/sweep.json"), result.dump())
    atomic_text(String(folder, "/results.csv"), csv)
    print(String("Sweep results written to ", folder))
    return 0 if ok else 1
