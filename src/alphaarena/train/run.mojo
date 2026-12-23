"""Versioned actor jobs, checkpoint publication, monitoring and resume."""
from std.ffi import external_call
from alphaarena.data import (
    Json,
    Rng,
    now,
    exists,
    mkdir,
    append_text,
    read_text,
)
from alphaarena.schema import schema_hash
from alphaarena.curriculum import mix_at, uses_kind
from alphaarena.sim import Sim
from alphaarena.model import Net
from alphaarena.model.gpu import limit_device_memory
from alphaarena.hints import model_schema
from alphaarena.features import assistance_manifest, recipe_manifest
from alphaarena.config import defaults, load_config
from alphaarena.eval.play import seeds_arg, parent_dir, players_of, sample_settings
from alphaarena.sim.outcomes import check_outcome
from alphaarena.eval.background import (
    version_name,
    atomic_text,
    publish_checkpoint,
)
from .rollout import Reward
from .learner import update_timed
from alphaarena.teacher.distill import Distiller
from .metrics import record_session, summarize_games
from .process import Workers, Evaluator
from .pool import Pool, _pool_path


def resolve_checkpoint(resume: String) raises -> String:
    var latest = resume + "/checkpoints/latest.aa"
    if exists(latest):
        return latest^
    if not exists(resume) or resume.endswith(".pt"):
        raise Error("expected a native .aa checkpoint or a Mojo run directory")
    return resume.copy()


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
    var capture = pool.capture(version, totals["env_steps"].i())
    metadata.set("pool", pool.list_versions())
    metadata.set("pool_members", pool.rows())
    metadata.set("version", Json(version))
    metadata.set("next_seed", Json(next_seed))
    metadata.set("rng", Json(Int(rng.state)))
    metadata.set("counters", totals)
    var latest = directory + "/checkpoints/latest.aa"
    net.save(latest, metadata)
    if capture:
        publish_checkpoint(latest, _pool_path(directory, version))
    pool.write_index()
    if keep:
        publish_checkpoint(
            latest,
            String(directory, "/checkpoints/", version_name(version), ".aa"),
        )


struct Job(Copyable, Movable):
    """One collection: every actor plays its share of the seeds from `start` with the policy of
    `version`. With `train.overlap` the next job runs while the learner updates on the last one,
    so its `weights` and checkpoint opponents are links under RUN/inflight that keep their
    contents when the learner publishes."""

    var version: Int
    var start: Int
    var weights: String
    var opponents: List[Json]
    var plan: Json
    var sent: Bool

    def __init__(out self):
        self.version = -1
        self.start = 0
        self.weights = ""
        self.opponents = []
        self.plan = Json.obj()
        self.sent = False

    def record(self) -> Json:
        """What a checkpoint keeps of the job in flight, enough to collect it again on resume.
        """
        var out = Json.obj()
        out.set("version", Json(self.version))
        out.set("start", Json(self.start))
        var rows = Json.array()
        for choice in self.opponents:
            var row = Json.obj()
            for key in ["kind", "slot", "id"]:
                row.set(key, choice[key])
            rows.push(row)
        out.set("opponents", rows)
        return out^


def stage(
    cfg: Json, pool: Pool, weights: String, version: Int, start: Int
) -> Job:
    """The job for the policy of `version`: its curriculum stage and one opponent per actor.
    """
    var job = Job()
    job.version = version
    job.start = start
    job.weights = weights.copy()
    job.plan = mix_at(cfg["selfplay"], version)
    job.opponents = pool.assign(
        version ^ cfg.path("train.seed").i(),
        cfg.path("train.n_actors").i(),
        job.plan["mix"],
    )
    return job^


def pin(mut job: Job, directory: String) raises:
    """Link the job's weights and opponents into RUN/inflight and point the job at the links.
    job.json goes away first and comes back last, so it never describes other files.
    """
    var folder = directory + "/inflight"
    mkdir(folder)
    var note = folder + "/job.json"
    _ = external_call["unlink", Int32](note.as_c_string_span().ptr())
    var policy = folder + "/policy.aa"
    publish_checkpoint(job.weights, policy)
    job.weights = policy^
    for i in range(len(job.opponents)):
        var link = String(folder, "/opponent-", i, ".aa")
        publish_checkpoint(job.opponents[i]["path"].s(), link)
        job.opponents[i].set("path", Json(link))
    atomic_text(folder + "/job.json", job.record().dump())


def restage(
    cfg: Json,
    metadata: Json,
    checkpoint: String,
    directory: String,
    version: Int,
    start: Int,
) -> Job:
    """The job that was in flight when `checkpoint` was written, or a job with version -1.

    A pipelined checkpoint of version V was published while the actors collected with V - 1.
    Collecting that job again, from the same seeds, weights and opponents, makes a resumed run
    continue as the uninterrupted one would. It needs RUN/inflight to still describe that job:
    an older checkpoint of the run, or a run stopped between the two, starts a new job instead.
    """
    var job = Job()
    var saved = metadata["pipeline"]
    var folder = parent_dir(parent_dir(checkpoint)) + "/inflight"
    try:
        if (
            saved.kind() != "object"
            or saved["version"].i(-1) != version - 1
            or saved["start"].i(-1) != start
            or not exists(folder + "/job.json")
            or not exists(folder + "/policy.aa")
            or Json.parse(read_text(folder + "/job.json")).dump()
            != saved.dump()
        ):
            return job^
        var found = Job()
        found.version = version - 1
        found.start = start
        found.weights = folder + "/policy.aa"
        found.plan = mix_at(cfg["selfplay"], found.version)
        var rows = saved["opponents"]
        for i in range(len(rows)):
            var choice = rows[i]
            var link = String(folder, "/opponent-", i, ".aa")
            if not exists(link):
                return job^
            choice.set("path", Json(link))
            found.opponents.append(choice^)
        pin(found, directory)
        return found^
    except:
        return job^


def audit_shared(mut sim: Sim, cfg: Json) raises:
    """Reject invalid cooperative outcomes before collecting learner data."""
    var start = cfg.path("seeds.train_start").i()
    var rng = Rng(start)
    for i in range(4):
        var settings = sample_settings(cfg.path("settings.train"), start + i)
        var seats = players_of(sim.schema, settings)
        sim.reset(0, start + i, settings)
        var done = False
        for _ in range(cfg.path("eval.max_steps").i()):
            var action = rng.rand(len(sim.frame(0).action_id))
            if i % 2 and sim.has("reference_bot"):
                action = sim.reference(0)
            var outcome = sim.step(0, action)
            check_outcome(outcome, seats, True)
            if outcome.done:
                done = True
                break
        if not done:
            raise Error("shared outcome audit reached eval.max_steps")


def train(cfg: Json, run_dir: String, resume: String) raises -> Json:
    var tc = cfg["train"]
    if tc.path("bridge.enabled").b() and not tc.path("bridge.token_file").s():
        raise Error("train.bridge.enabled requires train.bridge.token_file")
    if cfg.path("model.dropout").f() != 0:
        raise Error("model.dropout must be 0 for PPO training")
    var overlap = tc["overlap"].b()
    if overlap and tc["max_staleness"].i() < 1:
        # A pipelined batch is always one version behind when the learner gets to it.
        raise Error("train.overlap needs train.max_staleness of at least 1")
    _ = seeds_arg(cfg, "held-out", cfg["_config_path"].s())
    var sim = Sim(cfg, 1)
    var schema = sim.schema.copy()
    if schema.path("outcome.scoring").s() == "shared":
        audit_shared(sim, cfg)
    if schema.path("players.max").i(1) > 1 and uses_kind(
        cfg["selfplay"], "reference"
    ):
        sim.need("reference_bot")
    var inputs = model_schema(schema, cfg)
    var reward = Reward(schema, cfg)
    var distiller = Distiller(cfg, schema)
    limit_device_memory(tc["device_memory_mb"].i(2048))
    var net = Net(inputs, cfg, tc["device"].s())
    net.size_learner(tc["gpu_optimizer"].b())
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
    metadata.set("assistance", assistance_manifest(cfg, schema))
    # The control is the config file itself, so --set overrides show as changed.
    var control = defaults()
    if cfg["_config_path"].s() and exists(cfg["_config_path"].s()):
        control = load_config(cfg["_config_path"].s(), [])
    metadata.set("recipe", recipe_manifest(cfg, control))
    record_session(cfg, schema, directory, checkpoint)
    var workers = Workers(cfg, inputs)
    var evaluator = Evaluator(directory)
    var every = max(1, cfg.path("eval.every").i())
    var eval_on = (
        cfg.path("eval.background").b() and cfg.path("eval.games").i() > 0
    )
    var check_every = tc["checkpoint_every"].i()
    var max_updates = tc["total_updates"].i()
    var max_steps = tc["total_env_steps"].i()
    var seconds = tc["time_limit_minutes"].f() * 60
    var start = now()
    var reason = String()
    var previous_seconds = totals["seconds"].f()
    var last_log = start - 10
    _ = external_call["aa_signals", Int32](Int32(1))
    if not overlap and metadata.has("pipeline"):
        # A synchronous run keeps no job in flight; the next collection starts from next_seed.
        metadata.set("pipeline", Json())
    publish(net, pool, metadata, version, next_seed, rng, totals, False)
    # train.overlap: the one job planned or in flight. The actors collect it while the learner
    # updates on the batch before it, so the queue is one deep and each batch is one version old.
    var queued = Job()
    if overlap:
        queued = restage(
            cfg, metadata, checkpoint, directory, version, next_seed
        )
        if queued.version < 0:
            queued = stage(cfg, pool, latest, version, next_seed)
            pin(queued, directory)
    while True:
        evaluator.finish(False)
        if external_call["aa_signals", Int32](Int32(0)) != 0:
            reason = "signal"
        elif max_steps > 0 and totals["env_steps"].i() >= max_steps:
            reason = "total_env_steps"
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
        var job = queued.copy()
        if not overlap:
            job = stage(cfg, pool, latest, version, next_seed)
        if not job.sent:
            workers.submit(
                tc["steps_per_update"].i(),
                job.start,
                job.version,
                job.weights,
                job.opponents,
                job.plan,
            )
        var begin = job.start
        var plan = job.plan.copy()
        var batch = workers.receive(stats)
        next_seed = batch.next_seed
        if overlap:
            # The next job takes the seeds after this batch and the weights this update is about
            # to replace. It is planned and pinned even when this update is the last, so a
            # resumed run collects it; the actors only start it when the run goes on.
            queued = stage(cfg, pool, latest, version, next_seed)
            pin(queued, directory)
            var last = (
                external_call["aa_signals", Int32](Int32(0)) != 0
                or (max_updates > 0 and version + 1 >= max_updates)
                or (
                    max_steps > 0
                    and totals["env_steps"].i() + batch.env_steps >= max_steps
                )
            )
            if not last:
                workers.submit(
                    tc["steps_per_update"].i(),
                    queued.start,
                    queued.version,
                    queued.weights,
                    queued.opponents,
                    queued.plan,
                )
                queued.sent = True
            stats.set("overlap", Json(True))
            stats.set("behavior_version", Json(job.version))
        var collected = now()
        for message in batch.messages:
            var detail = Json.obj()
            detail.set("version", Json(job.version))
            detail.set("error", Json(message))
            append_text(directory + "/errors.jsonl", detail.dump() + "\n")
        var learning = Json.obj()
        update_timed(
            net, batch, reward, version, tc, rng, stats, distiller, learning
        )
        stats.set("ppo_timing", learning)
        version += 1
        var learned = now()
        summarize_games(batch, schema, stats, totals)
        if schema.path("players.max").i(1) > 1:
            if overlap:
                # The pool captured a version since this job's opponents were assigned.
                pool.rebase(batch, job.opponents)
            pool.observe(batch, stats)
            var members = Json.array()
            for choice in job.opponents:
                members.push(choice["id"])
            plan.set("members", members)
            stats.set("selfplay", plan)
        totals.set("seconds", Json(previous_seconds + learned - start))
        if overlap:
            metadata.set("pipeline", queued.record())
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
        # Where collection went inside the actors: means over the actors of the whole job, loading
        # weights, the simulator, lookahead hints and inference, and the slowest actor's job.
        var actors = Float64(max(1, stats["messages"].i()))
        var spent = Json.obj()
        var parts: List[String] = ["job", "load", "sim", "hints", "infer"]
        for i in range(len(parts)):
            spent.set(parts[i], Json(batch.timing[i] / actors))
        spent.set("slowest_job", Json(batch.timing[5]))
        stats.set("actor_timing", spent)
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
