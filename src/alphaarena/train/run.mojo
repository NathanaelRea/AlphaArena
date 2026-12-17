"""Versioned actor jobs, checkpoint publication, monitoring and resume."""
from std.ffi import external_call
from alphaarena.data import Json, Rng, now, exists, mkdir, append_text
from alphaarena.schema import schema_hash
from alphaarena.sim import Sim
from alphaarena.model import Net
from alphaarena.hints import model_schema
from alphaarena.eval.play import seeds_arg, parent_dir
from alphaarena.eval.background import (
    version_name,
    atomic_text,
    publish_checkpoint,
)
from .rollout import Reward
from .learner import update
from .metrics import record_session, summarize_games
from .process import Workers, Evaluator


def resolve_checkpoint(resume: String) raises -> String:
    var latest = resume + "/checkpoints/latest.aa"
    if exists(latest):
        return latest^
    if not exists(resume) or resume.endswith(".pt"):
        raise Error("expected a native .aa checkpoint or a Mojo run directory")
    return resume.copy()


def _pool_path(directory: String, version: Int) -> String:
    return String(directory, "/pool/", version_name(version), ".aa")


struct Pool(Movable):
    var directory: String
    var versions: List[Int]
    var every: Int
    var capacity: Int

    def __init__(
        out self,
        cfg: Json,
        schema: Json,
        directory: String,
        checkpoint: String,
        metadata: Json,
    ) raises:
        self.directory = directory.copy()
        self.versions = []
        var active = (
            schema.path("players.max").i(1) > 1
            and cfg.path("selfplay.snapshot").f() > 0
        )
        self.every = cfg.path("selfplay.snapshot_every").i()
        self.capacity = cfg.path("selfplay.pool_size").i() if active else 0
        if active:
            mkdir(directory + "/pool")
            var previous = metadata["pool"]
            var source = parent_dir(parent_dir(checkpoint))
            for i in range(
                max(0, len(previous) - self.capacity), len(previous)
            ):
                var v = previous[i].i()
                var path = _pool_path(source, v)
                if exists(path):
                    if source != directory:
                        publish_checkpoint(path, _pool_path(directory, v))
                    self.versions.append(v)

    def capture(mut self, version: Int) -> Bool:
        if (
            self.capacity == 0
            or (len(self.versions) and version % self.every)
            or version in self.versions
        ):
            return False
        self.versions.append(version)
        if len(self.versions) > self.capacity:
            var old = _pool_path(self.directory, self.versions.pop(0))
            _ = external_call["unlink", Int32](old.as_c_string_span().ptr())
        return True

    def list_versions(self) -> Json:
        var versions = Json.array()
        for v in self.versions:
            versions.push(Json(v))
        return versions^

    def choices(self, seed: Int, actors: Int) -> List[String]:
        var rng = Rng(seed)
        var out = List[String]()
        if len(self.versions):
            for _ in range(max(1, actors)):
                out.append(
                    _pool_path(
                        self.directory,
                        self.versions[rng.rand(len(self.versions))],
                    )
                )
        return out^


def publish(
    mut net: Net,
    mut pool: Pool,
    mut metadata: Json,
    version: Int,
    next_seed: Int,
    rng: Rng,
    totals: Json,
    keep: Bool,
) raises:
    var directory = pool.directory.copy()
    var capture = pool.capture(version)
    metadata.set("pool", pool.list_versions())
    metadata.set("version", Json(version))
    metadata.set("next_seed", Json(next_seed))
    metadata.set("rng", Json(Int(rng.state)))
    metadata.set("counters", totals)
    var latest = directory + "/checkpoints/latest.aa"
    net.save(latest, metadata)
    if capture:
        publish_checkpoint(latest, _pool_path(directory, version))
    if keep:
        publish_checkpoint(
            latest,
            String(directory, "/checkpoints/", version_name(version), ".aa"),
        )


def train(cfg: Json, run_dir: String, resume: String) raises -> Json:
    var tc = cfg["train"]
    if tc.path("bridge.enabled").b() and not tc.path("bridge.token_file").s():
        raise Error("train.bridge.enabled requires train.bridge.token_file")
    if cfg.path("model.dropout").f() != 0:
        raise Error("model.dropout must be 0 for PPO training")
    _ = seeds_arg(cfg, "held-out", cfg["_config_path"].s())
    var sim = Sim(cfg, 1)
    var schema = sim.schema.copy()
    if (
        schema.path("players.max").i(1) > 1
        and cfg.path("selfplay.reference").f() > 0
    ):
        sim.need("reference_bot")
    var inputs = model_schema(schema, cfg)
    var reward = Reward(schema, cfg)
    var net = Net(inputs, cfg, tc["device"].s())
    var metadata = Json.obj()
    var checkpoint = String()
    if resume:
        checkpoint = resolve_checkpoint(resume)
        metadata = net.load(checkpoint, False)
        if metadata["game"].s(schema["game"].s()) != schema["game"].s():
            raise Error("cannot resume a different game")
    var directory = run_dir.copy()
    if not directory:
        if resume and exists(resume + "/checkpoints/latest.aa"):
            directory = resume.copy()
        else:
            directory = String(
                "runs/", schema["game"].s(), "-", Int(now() * 1000)
            )
    var latest = directory + "/checkpoints/latest.aa"
    if not resume and exists(latest):
        raise Error(
            "run already has a checkpoint, use --resume or choose another"
            " --run-dir"
        )
    mkdir(directory + "/checkpoints")
    mkdir(directory + "/eval")
    mkdir(directory + "/best")
    var totals = metadata["counters"]
    if totals.kind() != "object":
        totals = Json.obj()
    var version = metadata["version"].i()
    var rng = Rng(metadata["rng"].i(tc["seed"].i()))
    var next_seed = max(
        cfg.path("seeds.train_start").i(), metadata["next_seed"].i()
    )
    var pool = Pool(cfg, schema, directory, checkpoint, metadata)
    metadata.set("game", schema["game"])
    metadata.set("schema_hash", Json(schema_hash(schema)))
    metadata.set("config", cfg)
    record_session(cfg, schema, directory, checkpoint)
    var workers = Workers(cfg, inputs)
    var evaluator = Evaluator(directory)
    var every = max(1, cfg.path("eval.every").i())
    var eval_on = (
        cfg.path("eval.background").b() and cfg.path("eval.games").i() > 0
    )
    var check_every = tc["checkpoint_every"].i()
    var max_updates = tc["total_updates"].i()
    var seconds = tc["time_limit_minutes"].f() * 60
    var start = now()
    var reason = String()
    var previous_seconds = totals["seconds"].f()
    var last_log = start - 10
    _ = external_call["aa_signals", Int32](Int32(1))
    publish(net, pool, metadata, version, next_seed, rng, totals, False)
    while True:
        evaluator.finish(False)
        if external_call["aa_signals", Int32](Int32(0)) != 0:
            reason = "signal"
        elif max_updates > 0 and version >= max_updates:
            reason = "total_updates"
        elif seconds > 0 and now() - start >= seconds:
            reason = "time_limit"
        elif (
            cfg.path("loop.plateau_stop").b() and evaluator.status == "plateau"
        ):
            reason = "plateau"
        if reason:
            break
        var stats = Json.obj()
        var tick = now()
        var begin = next_seed
        var snapshots = pool.choices(
            version ^ tc["seed"].i(), tc["n_actors"].i()
        )
        var batch = workers.collect(
            tc["steps_per_update"].i(),
            next_seed,
            version,
            latest,
            snapshots,
            stats,
        )
        next_seed = batch.next_seed
        var collected = now()
        for message in batch.messages:
            var detail = Json.obj()
            detail.set("version", Json(version))
            detail.set("error", Json(message))
            append_text(directory + "/errors.jsonl", detail.dump() + "\n")
        update(net, batch, reward, version, tc, rng, stats)
        version += 1
        var learned = now()
        summarize_games(batch, schema, stats, totals)
        totals.set("seconds", Json(previous_seconds + learned - start))
        publish(
            net,
            pool,
            metadata,
            version,
            next_seed,
            rng,
            totals,
            check_every > 0 and version % check_every == 0,
        )
        var stamp = now()
        var dt = max(stamp - tick, Float64(1e-9))
        stats.set("version", Json(version))
        stats.set("elapsed_s", Json(stamp - start))
        stats.set("time", Json(stamp))
        stats.set("steps_per_s", Json(Float64(batch.env_steps) / dt))
        stats.set("trained_steps_per_s", Json(stats["fresh_steps"].f() / dt))
        stats.set("t_collect", Json(collected - tick))
        stats.set("t_ppo", Json(learned - collected))
        stats.set("t_publish", Json(stamp - learned))
        stats.set("update_s", Json(dt))
        stats.set("next_seed", Json(next_seed))
        var bounds = Json.array()
        bounds.push(Json(begin))
        bounds.push(Json(next_seed - 1))
        stats.set("seed_range", bounds)
        stats.set("plateau", Json(evaluator.status))
        if pool.capacity:
            stats.set("pool", metadata["pool"])
        append_text(directory + "/metrics.jsonl", stats.dump() + "\n")
        if stamp - last_log >= 10:
            print(
                String(
                    directory,
                    " v",
                    version,
                    "  ",
                    totals["games"].i(),
                    " games  mean score ",
                    stats["score"].f(),
                    "  ",
                    Int(stats["trained_steps_per_s"].f()),
                    " trained steps/s",
                )
            )
            last_log = stamp
        if eval_on and version % every == 0:
            evaluator.finish(False)
            evaluator.launch(cfg, version, latest)
    workers.close()
    publish_checkpoint(
        latest, String(directory, "/checkpoints/", version_name(version), ".aa")
    )
    evaluator.finish(True)
    var summary = Json.obj()
    summary.set("run_dir", Json(directory))
    summary.set("version", Json(version))
    summary.set("session_seconds", Json(now() - start))
    summary.set("stop_reason", Json(reason))
    summary.set("totals", totals)
    summary.set("env_steps", totals["env_steps"])
    summary.set("next_seed", Json(next_seed))
    summary.set(
        "discarded_games", Json(totals["truncated"].i() + totals["errors"].i())
    )
    summary.set("plateau", Json(evaluator.status))
    if totals["traj"].i():
        summary.set(
            "win_rate_total", Json(totals["wins"].f() / totals["traj"].f())
        )
        summary.set(
            "score_total", Json(totals["score_sum"].f() / totals["traj"].f())
        )
    atomic_text(directory + "/summary.json", summary.dump())
    print(
        String(
            "stopped (",
            reason,
            ") at version ",
            version,
            ", checkpoint in ",
            latest,
        )
    )
    return summary^
