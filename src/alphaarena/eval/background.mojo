# Adapted from AlphaDefect (https://github.com/hmty-CHEN/AlphaDefect-Public, MIT, (c) 2026 Qiyue Chen), python/sts2rl/evaluator.py at 51b6ccb.
from std.ffi import external_call
from alphaarena.data import Json, append_text, read_text, now, mkdir
from alphaarena.sim import Sim
from alphaarena.loop.plateau import analyze, read_eval_log
from alphaarena.curriculum import uses_kind
from .panel import panel_exploitability, panel_forgetting
from .play import (
    Player,
    capability,
    play_one,
    parent_dir,
    sample_settings,
    seeds_arg,
    summarize,
    write_csv,
    write_output,
)


def version_name(version: Int) -> String:
    var value = String(version)
    while value.byte_length() < 6:
        value = String("0", value)
    return String("v", value)


def atomic_text(path: String, text: String) raises:
    var pending = String(path, ".tmp")
    var destination = String(path)
    write_output(pending, text)
    if (
        external_call["rename", Int32](
            pending.as_c_string_span().ptr(),
            destination.as_c_string_span().ptr(),
        )
        != 0
    ):
        raise Error(String("could not publish ", path))


def publish_checkpoint(source: String, path: String) raises:
    mkdir(parent_dir(path))
    var original = String(source)
    var pending = String(path, ".tmp")
    var destination = String(path)
    _ = external_call["unlink", Int32](pending.as_c_string_span().ptr())
    if (
        external_call["link", Int32](
            original.as_c_string_span().ptr(), pending.as_c_string_span().ptr()
        )
        != 0
    ):
        raise Error(String("could not link checkpoint ", source))
    if (
        external_call["rename", Int32](
            pending.as_c_string_span().ptr(),
            destination.as_c_string_span().ptr(),
        )
        != 0
    ):
        _ = external_call["unlink", Int32](pending.as_c_string_span().ptr())
        raise Error(String("could not publish checkpoint ", path))
    # A second publish of the same inode makes rename a successful no-op.
    _ = external_call["unlink", Int32](pending.as_c_string_span().ptr())


def ranks_higher(a: Json, b: Json) -> Bool:
    var sa = a["score"].f(-1.0)
    var sb = b["score"].f(-1.0)
    if sa != sb:
        return sa > sb
    var wa = a["win_rate"].f()
    var wb = b["win_rate"].f()
    if wa != wb:
        return wa > wb
    return a["version"].i() > b["version"].i()


def keep_best(
    cfg: Json, directory: String, source: String, record: Json, key: String
) raises:
    var keep = cfg.path("eval.best_keep").i()
    if keep <= 0:
        return
    var best_dir = String(directory, "/best/")
    var index_path = String(best_dir, "index.json")
    var previous = Json.array()
    try:
        previous = Json.parse(read_text(index_path))["best"]
    except:
        pass
    var same = List[Json]()
    var other = List[Json]()
    var entry = Json.obj()
    for name in [
        "version",
        "score",
        "win_rate",
        "ci95",
        "score_ci95",
        "games",
        "opponent",
        "env_steps",
        "time",
    ]:
        entry.set(name, record[name])
    var filename = String(version_name(record["version"].i()), ".aa")
    entry.set("file", Json(filename))
    entry.set("key", Json(key))
    for i in range(len(previous)):
        var old = previous[i]
        if old["file"].s() == filename:
            continue
        if old["key"].s() == key:
            same.append(old^)
        else:
            other.append(old^)
    var position = 0
    while position < len(same) and ranks_higher(same[position], entry):
        position += 1
    if position >= keep:
        return
    same.insert(position, entry^)
    mkdir(best_dir)
    publish_checkpoint(source, String(best_dir, filename))
    if position == 0:
        publish_checkpoint(source, String(best_dir, "best.aa"))
    var entries = Json.array()
    for i in range(min(keep, len(same))):
        entries.push(same[i])
    for old in other:
        entries.push(old)
    var index = Json.obj()
    index.set("metric", Json("score, then win_rate, then version"))
    index.set("best", entries)
    atomic_text(index_path, index.dump())
    for i in range(keep, len(same)):
        var remove_file = True
        var path = same[i]["file"].s()
        for old in other:
            if old["file"].s() == path:
                remove_file = False
        if remove_file:
            var full = String(best_dir, path)
            _ = external_call["unlink", Int32](full.as_c_string_span().ptr())


def background_eval(
    cfg: Json, run_dir: String, version: Int, source: String = ""
) raises -> String:
    var ec = cfg["eval"]
    if not ec["background"].b() or ec["games"].i() <= 0:
        return ""
    var records = read_eval_log(run_dir)
    var latest = 0
    for row in records:
        latest = max(latest, row["version"].i())
    var every = max(1, ec["every"].i())
    if version < (latest // every + 1) * every:
        return ""
    var current_status = Json.obj()
    current_status.set("state", Json("evaluating"))
    current_status.set("version", Json(version))
    current_status.set("updated", Json(now()))
    var status_path = String(run_dir, "/eval_status.json")
    atomic_text(status_path, current_status.dump())
    var start = now()
    var sim = Sim(cfg, 1)
    var base = version_name(version)
    var checkpoint = source if source else String(
        run_dir, "/checkpoints/latest.aa"
    )
    var player = Player(
        checkpoint, sim.schema, cfg, device=ec["background_device"].s("cpu")
    )
    var seeds = seeds_arg(cfg, String(ec["games"].i()))
    if not len(seeds):
        raise Error("background evaluator has no held-out seeds")
    var settings = cfg.path("settings.eval")
    var multi = sim.schema.path("players.max").i(1) > 1
    var names = List[String]()
    if multi:
        var opponents = ec["opponents"]
        for i in range(len(opponents)):
            var name = opponents[i].s()
            if name != "reference" or capability(sim.schema, "reference_bot"):
                names.append(name)
    if not len(names):
        names.append("random" if multi else "")
    var files = Json.array()
    var per = Json.obj()
    var record = Json.obj()
    for name in names:
        var opponent = Optional[Player]()
        if name:
            opponent = Player(name, sim.schema, cfg)
        var rows = List[Json]()
        for seed in seeds:
            rows.append(
                play_one(
                    sim,
                    player,
                    opponent,
                    seed,
                    sample_settings(settings, seed),
                    -1,
                    ec["max_steps"].i(),
                )
            )
        var filename = String("eval/", base)
        if name:
            var parts = name.split("/")
            filename += String("-", parts[len(parts) - 1])
        filename += ".csv"
        write_csv(String(run_dir, "/", filename), rows, sim.schema)
        files.push(Json(filename))
        var summary = summarize(rows)
        if not len(record):
            record = summary.copy()
        if name:
            # A scripted opponent the run also trains against is not held out.
            summary.set(
                "in_training",
                Json(
                    (name == "reference" or name == "random")
                    and uses_kind(cfg["selfplay"], name)
                ),
            )
            summary.set(
                "gap", Json() if summary["fair_share"].kind() == "null" else Json(summary["fair_share"].f() - summary["score"].f())
            )
            per.set(name, summary)
    record.set("version", Json(version))
    record.set("time", Json(now()))
    record.set("eval_s", Json(now() - start))
    record.set("greedy", Json(player.greedy))
    record.set("weights", Json("ema" if player.use_ema else "raw"))
    record.set("csv", files)
    var seed_bounds = Json.array()
    seed_bounds.push(Json(seeds[0]))
    seed_bounds.push(Json(seeds[len(seeds) - 1]))
    record.set("seeds", seed_bounds)
    if multi:
        record.set("opponent", Json(names[0]))
        record.set("by_opponent", per)
        record.set("exploitability", panel_exploitability(per))
        record.set("forgetting", panel_forgetting(records, per))
    try:
        for line in read_text(String(run_dir, "/metrics.jsonl")).split("\n"):
            try:
                var metric = Json.parse(String(line))
                if metric["version"].i(-1) == version:
                    record.set("env_steps", metric["env_steps"])
                    record.set("train_elapsed_s", metric["elapsed_s"])
            except:
                pass
    except:
        pass
    records.append(record.copy())
    var plateau = analyze(
        records,
        cfg.path("loop.plateau_margin").f(),
        cfg.path("loop.plateau_window").i(),
    )
    var status = plateau["status"].s()
    atomic_text(String(run_dir, "/plateau.json"), plateau.dump())
    record.set("plateau", Json(status))
    append_text(String(run_dir, "/eval.jsonl"), String(record.dump(), "\n"))
    var identity = Json.obj()
    identity.set("seeds", seed_bounds)
    identity.set("games", Json(len(seeds)))
    identity.set("settings", settings)
    identity.set("opponent", record["opponent"])
    identity.set("repeat_penalty", ec["repeat_penalty"])
    identity.set("greedy", ec["greedy"])
    identity.set("ema", ec["use_ema"])
    identity.set("max_steps", ec["max_steps"])
    try:
        keep_best(cfg, run_dir, checkpoint, record, identity.sha256())
    except e:
        append_text(
            String(run_dir, "/eval_errors.txt"),
            String("keeping best version ", version, ": ", e, "\n"),
        )
    current_status.set("state", Json("waiting"))
    current_status.set("last_version", Json(version))
    current_status.set("updated", Json(now()))
    atomic_text(status_path, current_status.dump())
    return status
