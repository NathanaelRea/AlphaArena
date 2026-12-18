"""Run provenance and per-setting, seat count and opponent score breakdowns."""
from std.ffi import external_call
from alphaarena.schema import schema_hash
from alphaarena.hints import cost_summary
from alphaarena.curriculum import kind_names
from alphaarena.data import Json, exists, read_text, now
from alphaarena.eval.background import atomic_text
from .rollout import Batch, Trajectory


def record_session(
    cfg: Json, schema: Json, run_dir: String, resume: String
) raises:
    var file = run_dir + "/run.json"
    var session = Json(handle=external_call["aa_run_info", Int]())
    session.set("started", Json(now()))
    session.set("config_path", cfg["_config_path"])
    session.set("config", cfg)
    session.set("runtime", Json("Mojo"))
    session.set("device", cfg.path("train.device"))
    session.set("actor_device", cfg.path("train.actor_device"))
    session.set("schema_hash", Json(schema_hash(schema)))
    session.set("resumed_from", Json(resume))
    var record = session.copy()
    if exists(file):
        record = Json.parse(read_text(file))
    else:
        record.set("game", schema["game"])
        record.set("game_version", schema["game_version"])
        var seeds = cfg["seeds"]
        seeds.set("train_seed", cfg.path("train.seed"))
        record.set("seeds", seeds)
        record.set("created", session["started"])
        record.set("sessions", Json.array())
    var sessions = record["sessions"]
    sessions.push(session)
    record.set("sessions", sessions)
    atomic_text(file, record.dump())


def _group(mut groups: Json, key: String, traj: Trajectory):
    var row = groups[key]
    if row.kind() == "null":
        row = Json.obj()
    var n = row["n"].i() + 1
    row.set("n", Json(n))
    for metric in ["score", "win_rate", "fair"]:
        var x = traj.score
        if metric == "win_rate":
            x = Float64(x >= 1)
        elif metric == "fair":
            x = 1.0 / Float64(traj.players)
        var old = row[metric].f()
        row.set(metric, Json(old + (x - old) / Float64(n)))
    groups.set(key, row)


def summarize_games(
    batch: Batch, schema: Json, mut stats: Json, mut totals: Json
):
    var wins = 0
    var score = Float64(0)
    var n = Float64(max(1, len(batch.trajectories)))
    var settings = Json.obj()
    var opponents = Json.obj()
    var players = Json.obj()
    var scalars = Json.obj()
    var names = schema.path("outcome.scalars")
    var sums = List[Float64](length=len(names), fill=0)
    for t in batch.trajectories:
        wins += Int(t.score >= 1)
        score += t.score
        var keys = List[String]()
        for key in t.settings.keys():
            keys.append(
                String(key, "=", t.settings[key].s(t.settings[key].dump()))
            )
        _group(settings, ",".join(keys) if len(keys) else String("default"), t)
        if t.players > 1:
            var labels = List[String]()
            var kinds = kind_names()
            for j in range(len(kinds)):
                if t.opponents & (1 << j):
                    labels.append(kinds[j].copy())
            _group(opponents, "+".join(labels), t)
            _group(players, String(t.players), t)
        for j in range(len(sums)):
            sums[j] += Float64(t.scalars[j])
    for j in range(len(sums)):
        scalars.set(names[j]["name"].s(names[j].s()), Json(sums[j] / n))
    stats.set("scalars", scalars)
    stats.set("by_settings", settings)
    stats.set("score_by_opponent", opponents)
    stats.set("score_by_players", players)
    stats.set("games", Json(batch.games))
    stats.set("wins", Json(wins))
    stats.set("score", Json(score / n))
    stats.set("win_rate", Json(Float64(wins) / n))
    stats.set("traj", Json(len(batch.trajectories)))
    stats.set("ep_len", Json(Float64(batch.steps) / n))
    stats.set("errors", Json(batch.errors))
    stats.set("truncated", Json(batch.truncated))
    stats.set("bootstrapped", Json(batch.bootstrapped))
    stats.set("discarded_steps", Json(batch.discarded))
    stats.set("policy_steps", Json(batch.steps))
    if len(batch.hints):
        stats.set("hints", cost_summary(batch.hints, Json()))
    for key in [
        "wins",
        "traj",
        "games",
        "errors",
        "truncated",
        "skipped",
        "discarded_steps",
        "policy_steps",
        "fresh_steps",
        "stale_steps",
        "dropped_games",
    ]:
        totals.set(key, Json(totals[key].i() + stats[key].i()))
    totals.set("env_steps", Json(totals["env_steps"].i() + batch.env_steps))
    totals.set("score_sum", Json(totals["score_sum"].f() + score))
    stats.set("env_steps", totals["env_steps"])
    for key in ["games", "errors", "truncated", "skipped"]:
        stats.set(String(key, "_total"), totals[key])
