"""`alphaarena train CONFIG [--run-dir DIR] [--resume DIR|CKPT] [--set k=v ...]` (PRD T1-T4).

The learner runs in this process; `train.n_actors` actor processes are started with `spawn`, plus remote
actors through the bridge when `[train.bridge] enabled` (bridge.py). Each update: collect finished games
until `train.steps_per_update` fresh steps are in, run PPO (learner.py), publish weights with the new
version, append one JSON line to `run_dir/metrics.jsonl`, and every `train.checkpoint_every` updates save
`run_dir/checkpoints/vNNNNNN.pt` and `latest.pt`. Training stops on SIGINT/SIGTERM, when the version
reaches `train.total_updates`, after `train.time_limit_minutes` of this session, or on a plateau when
`[loop] plateau_stop` is set, always with a final checkpoint.

Run directory:
    run.json             config, schema hash, git commit (+ dirty flag), seeds, argv, host, versions, device;
                         one entry per session in "sessions" (a resume appends one)
    metrics.jsonl        one line per update
    errors.jsonl         simulator errors (P7): rank, seed, settings, step, message (games discarded)
    weights.pt           the latest published weights and EMA (what actors load)
    checkpoints/         vNNNNNN.pt (no optimizer state) and latest.pt (everything needed to resume)
    summary.json         totals when the session ends

    pool/                multiplayer self-play: snapshot weights vNNNNNN.pt (selfplay.py)
    eval.jsonl, eval/, best/, eval_status.json
                         the background evaluator (`[eval] background`, eval/background.py): one line per
                         evaluation, per-seed CSVs, the best checkpoints so far
    plateau.json         plateau detection (L1, loop/plateau.py) over eval.jsonl, rewritten when it changes; every
                         metrics line carries its status (`plateau`), and `[loop] plateau_stop` stops the run on one

Multiplayer games (PRD S1, S2): actors assign the seats of every training game to the current policy, a
past snapshot or the reference bot (`[selfplay]`), and send one trajectory per seat the current policy
played. Every `selfplay.snapshot_every` updates (and at version 0) the learner adds its weights to the
snapshot pool, writes them to `pool/` and lists the pool in the weights file it publishes. Metrics report
the current policy's score by what played the other seats (`score_by_opponent`).

`--resume DIR` continues the run in DIR from DIR/checkpoints/latest.pt (weights, EMA, optimizer, version,
counters, the training seed position and the snapshot pool); `--resume CKPT` starts from a checkpoint
file. Either way the config given on the command line is used, and `--run-dir` writes the continued run
elsewhere.
"""
from __future__ import annotations

import argparse
import json
import math
import multiprocessing as mp
import os
import platform
import queue
import signal
import socket
import subprocess
import sys
import threading
import time
from pathlib import Path
from typing import Any, Callable

import numpy as np
import torch

from ..config import Config
from ..loop.plateau import PlateauWatch
from ..loop.plateau import describe as describe_plateau
from .actor import run_actor
from .rollout import TrajBatch, opponent_label
from .selfplay import SnapshotPool, check_selfplay, pool_enabled

REPO = Path(__file__).resolve().parents[3]
NO_DATA_TIMEOUT = 600.0                 # seconds without any message from any actor before giving up
PRINT_EVERY = 10.0                      # seconds between progress lines on stdout


class TrainingError(RuntimeError):
    pass


# ---- seeds --------------------------------------------------------------------------------------

class SeedAllocator:
    """Hands out disjoint blocks of training seeds from `seeds.train_start` on; `next` is saved in
    checkpoints, so a resumed run continues after every seed handed out before (unused ones are skipped)."""

    def __init__(self, start: int, block: int):
        self.next = int(start)
        self.block = int(block)
        self.lock = threading.Lock()

    def alloc(self, n: int | None = None) -> tuple[int, int]:
        n = int(n or self.block)
        with self.lock:
            s = self.next
            self.next += n
        return s, n

    def feed(self, q, stop: threading.Event) -> threading.Thread:
        """Keep `q` (actors take blocks from it) topped up in a thread."""
        def run():
            blk = None
            while not stop.is_set():
                if blk is None:
                    blk = self.alloc()
                try:
                    q.put(blk, timeout=0.5)
                    blk = None
                except queue.Full:
                    pass
                except (ValueError, OSError):     # queue closed
                    return
        th = threading.Thread(target=run, daemon=True, name="seeds")
        th.start()
        return th


# ---- run records --------------------------------------------------------------------------------

def git_info(path: Path = REPO) -> dict:
    def git(*a):
        r = subprocess.run(["git", "-C", str(path), *a], capture_output=True, text=True, timeout=10)
        return r.stdout.strip() if r.returncode == 0 else None
    try:
        commit = git("rev-parse", "HEAD")
        if commit is None:
            return {"commit": None}
        status = git("status", "--porcelain", "--untracked-files=no")
        return {"commit": commit, "dirty": bool(status), "branch": git("rev-parse", "--abbrev-ref", "HEAD")}
    except (OSError, subprocess.SubprocessError):
        return {"commit": None}


def device_info(device: torch.device) -> dict:
    out: dict[str, Any] = {"device": str(device), "rocm": torch.version.hip is not None}
    if device.type == "cuda":
        p = torch.cuda.get_device_properties(device)
        out.update(name=p.name, arch=getattr(p, "gcnArchName", None), memory_mb=p.total_memory // 2**20)
    return out


def session_record(cfg: Config, argv: list[str] | None, device: torch.device, schema, resume: str | None) -> dict:
    return {"started": time.strftime("%Y-%m-%dT%H:%M:%S%z"), "argv": list(argv) if argv is not None else sys.argv,
            "cwd": os.getcwd(), "host": socket.gethostname(), "platform": platform.platform(),
            "python": platform.python_version(), "torch": torch.__version__, "numpy": np.__version__,
            "git": git_info(), "learner": device_info(device), "actor_device": cfg.train.actor_device,
            "cpu_count": os.cpu_count(), "resumed_from": resume, "config_path": cfg.path,
            "schema_hash": schema.hash, "config": cfg.to_dict()}


def write_run_json(run_dir: Path, cfg: Config, schema, session: dict) -> None:
    p = run_dir / "run.json"
    rec = json.loads(p.read_text()) if p.exists() else None
    if rec is None:
        rec = {"config": cfg.to_dict(), "config_path": cfg.path, "game": schema.game, "game_version": schema.game_version,
               "schema_hash": schema.hash, "git": session["git"], "argv": session["argv"], "host": session["host"],
               "python": session["python"], "torch": session["torch"], "device": session["learner"],
               "seeds": {"train_start": cfg.seeds.train_start, "eval_start": cfg.seeds.eval_start,
                         "eval_count": cfg.seeds.eval_count, "eval_file": cfg.seeds.eval_file,
                         "test_start": cfg.seeds.test_start, "test_count": cfg.seeds.test_count,
                         "train_seed": cfg.train.seed},
               "created": session["started"], "sessions": []}
    rec["sessions"].append(session)
    tmp = p.with_suffix(".tmp")
    tmp.write_text(json.dumps(rec, indent=1, default=str))
    os.replace(tmp, p)


def default_run_dir(cfg: Config) -> Path:
    stem = Path(cfg.path).stem if cfg.path else "run"
    return Path("runs") / f"{stem}-{time.strftime('%Y%m%d-%H%M%S')}"


# ---- counters -----------------------------------------------------------------------------------

COUNTERS = ("env_steps", "policy_steps", "games", "traj", "wins", "score_sum", "errors", "truncated", "discarded_steps",
            "fresh_steps", "stale_steps", "dropped_games", "skipped", "seconds")


class Stats:
    """Counters for one collection window and for the whole run (saved in checkpoints)."""

    def __init__(self, totals: dict | None = None):
        self.total: dict[str, Any] = {k: 0 for k in COUNTERS}
        self.total["score_sum"] = 0.0
        self.total.update({k: v for k, v in (totals or {}).items() if k in COUNTERS})
        self.window()

    def window(self) -> None:
        self.w: dict[str, Any] = {"env_steps": 0, "policy_steps": 0, "games": 0, "wins": 0, "errors": 0,
                                  "truncated": 0, "discarded_steps": 0, "messages": 0, "remote_messages": 0,
                                  "t_model": 0.0, "t_sim": 0.0, "t_pack": 0.0, "t_hints": 0.0, "t_send": 0.0,
                                  "t_weights": 0.0, "t_opponents": 0.0, "error_messages": [], "hints": {}}

    def add_info(self, rank: int, info: dict) -> None:
        w = self.w
        for k in ("errors", "truncated", "discarded_steps"):
            w[k] += int(info.get(k, 0))
        for k, v in info.items():            # the actors' hint provider cost (hint_seconds, hint_lookaheads, ...)
            if k.startswith("hint_") and isinstance(v, (int, float)):
                w["hints"][k] = w["hints"].get(k, 0) + v
        w["env_steps"] += int(info.get("steps", 0))
        w["policy_steps"] += int(info.get("policy_steps", info.get("steps", 0)))
        for k in ("t_model", "t_sim", "t_pack", "t_hints", "t_send", "t_weights", "t_opponents"):
            w[k] += float(info.get(k, 0.0))
        w["messages"] += 1
        w["remote_messages"] += int(rank >= 100)
        w["error_messages"] += info.get("error_messages", [])


def _settings_key(s: dict) -> str:
    return ",".join(f"{k}={s[k]}" for k in sorted(s)) or "default"


def _group(keys: list, score: np.ndarray, players: np.ndarray) -> dict:
    out: dict[str, dict] = {}
    for key in sorted(set(keys), key=str):
        m = np.array([k == key for k in keys])
        out[str(key)] = {"n": int(m.sum()), "score": round(float(score[m].mean()), 4),
                         "win_rate": round(float((score[m] >= 1.0).mean()), 4),
                         "fair": round(float((1.0 / players[m]).mean()), 4)}
    return out


def game_stats(b: TrajBatch | None, scalar_names: tuple[str, ...]) -> dict:
    """Statistics of the current policy's trajectories (one per game and seat it played): score (1 win,
    0 loss, a share for a tie), win rate (score 1), by settings, and in multiplayer games by what played
    the other seats (`by_opponent`, with the fair share 1/players) and by seat count."""
    b = b.finished() if b is not None else None      # a game counts when it ends (not its earlier segments)
    if b is None or b.n_traj == 0:
        return {"games": 0, "traj": 0, "wins": 0, "win_rate": None, "score": None, "score_sum": 0.0, "ep_len": None,
                "scalars": {}, "by_settings": {}, "by_opponent": {}, "by_players": {}}
    score = b.score.astype(np.float64)
    wins = score >= 1.0
    keys = [_settings_key(s) for s in b.settings]
    out = {"games": b.n_games, "traj": b.n_traj, "wins": int(wins.sum()), "win_rate": float(wins.mean()),
           "score": float(score.mean()), "score_sum": float(score.sum()), "ep_len": float(b.length.mean()),
           "scalars": {n: float(b.scalars[:, k].mean()) for k, n in enumerate(scalar_names)},
           "by_settings": _group(keys, score, b.players) if len(set(keys)) > 1 else {},
           "by_opponent": {}, "by_players": {}}
    if int(b.players.max()) > 1:
        out["by_opponent"] = _group([opponent_label(x) for x in b.opp.tolist()], score, b.players)
        out["by_players"] = _group(b.players.tolist(), score, b.players)
    return out


def progress_line(version: int, tot: dict, rec: dict, g: dict, m: dict, t_collect: float) -> str:
    wr = "-" if g["win_rate"] is None else f"{g['win_rate']:.3f}"
    ev = m["explained_variance"]
    line = (f"v{version} {tot['env_steps'] / 1e6:.2f}M steps {rec['steps_per_s'] / 1e3:.1f}k/s "
            f"games {g['games']} win {wr} len {g['ep_len'] or 0:.0f}")
    if g["by_opponent"]:                      # games against one kind of opponent: score / fair share
        line += " | score" + "".join(f" vs {k} {v['score']:.2f}/{v['fair']:.2f}" for k, v in g["by_opponent"].items()
                                     if k in ("current", "snapshot", "reference"))
    return (line + f" | pi {m['loss_pi']:.3f} v {m['loss_v']:.4f} ent {m['entropy']:.3f} kl {m['approx_kl']:.4f} "
            f"clip {m['clip_frac']:.3f} ev {'-' if ev is None else f'{ev:.2f}'} | stale {m['stale_steps']}/{m['steps']} "
            f"err {tot['errors']} | collect {t_collect:.2f}s ppo {m['t_ppo']:.2f}s")


# ---- the training loop --------------------------------------------------------------------------

def _resolve_resume(resume: str) -> Path:
    p = Path(resume)
    if p.is_dir():
        ck = p / "checkpoints" / "latest.pt"
        if not ck.exists():
            raise SystemExit(f"--resume {resume}: no checkpoints/latest.pt in that directory")
        return ck
    if not p.exists():
        raise SystemExit(f"--resume {resume}: no such file or directory")
    return p


def train(cfg: Config, run_dir: str | Path | None = None, resume: str | None = None, argv: list[str] | None = None,
          stop: threading.Event | None = None, log: Callable[[str], None] | None = None) -> dict:
    """Train until stopped; returns the summary (also written to run_dir/summary.json)."""
    from ..eval.play import reserved_test_range
    from ..hints import cost_summary, hint_fields, make_hint_provider
    from ..model.checkpoint import load_into, read_checkpoint, remap_state, save_checkpoint
    from ..model.device import configure_backend, pick_device
    from ..model.inputs import InputSpec
    from ..sim import load_schema
    from .learner import Learner, UpdateBuffer, learner_threads, params_finite, restore_optimizer

    log = log or (lambda s: print(s, flush=True))
    reserved_test_range(cfg)
    tc = cfg.train
    if tc.bridge.enabled and not tc.bridge.token_file:
        raise SystemExit("train.bridge.enabled needs train.bridge.token_file (a file holding a shared secret)")
    if not tc.bridge.enabled and tc.n_actors <= 0:
        raise SystemExit("train.n_actors is 0 and the bridge is off: nothing would collect games")
    ckpt_in = _resolve_resume(resume) if resume else None
    if run_dir is None:
        run_dir = Path(resume) if resume and Path(resume).is_dir() else default_run_dir(cfg)
    run_dir = Path(run_dir)
    (run_dir / "checkpoints").mkdir(parents=True, exist_ok=True)

    schema = load_schema(cfg)
    try:
        check_selfplay(cfg.selfplay, schema)
    except ValueError as e:
        raise SystemExit(str(e))
    provider = make_hint_provider(cfg, schema)
    spec = InputSpec.build(schema, cfg, extra_action_fields=hint_fields(provider))
    device = pick_device(tc.device)
    configure_backend(device)
    torch.set_num_threads(learner_threads(tc.learner_threads, device))
    torch.manual_seed(tc.seed)
    learner = Learner(cfg, schema, spec, device)
    next_seed = int(cfg.seeds.train_start)
    totals: dict = {}
    sp = cfg.selfplay
    pool = SnapshotPool(run_dir / "pool", sp.pool_size, sp.snapshot_every) if pool_enabled(sp, schema) else None
    if ckpt_in is not None:
        ck = read_checkpoint(ckpt_in)
        rep = load_into(learner.net, spec, ck)
        ex = rep.extra
        learner.version = int(ex.get("version", 0))
        if rep.optimizer is not None:
            restore_optimizer(learner.opt, rep.optimizer, tc.lr)
        learner.load_ema(rep.ema)
        totals = dict(ex.get("counters") or {})
        next_seed = max(next_seed, int(ex.get("next_seed", next_seed)))
        if ex.get("rng") is not None:
            learner.rng.bit_generator.state = ex["rng"]
        if pool is not None and ex.get("pool"):
            pool.load(ex["pool"], lambda st: remap_state(st, ck["layout"], learner.net)[0])
        log(f"resumed from {ckpt_in}: version {learner.version}, {totals.get('env_steps', 0)} env steps, "
            f"next seed {next_seed}" + ("" if rep.optimizer is not None else " (optimizer state reset)"))
        if rep.schema_changed or rep.new_params or rep.dropped_params:
            log(rep.summary())
    stats = Stats(totals)
    session = session_record(cfg, argv, device, schema, str(ckpt_in) if ckpt_in else None)
    write_run_json(run_dir, cfg, schema, session)
    weights_path = run_dir / "weights.pt"
    if pool is not None and not pool.versions:
        pool.add(learner.version, learner.net.state_dict())
    pool_extra = lambda: {"pool": pool.versions} if pool is not None else None      # noqa: E731
    learner.publish(weights_path, pool_extra())

    stop = stop or threading.Event()
    halt = threading.Event()                 # set on shutdown, for helper threads
    old_handlers: dict = {}

    def on_signal(signum, frame):
        if stop.is_set():
            raise KeyboardInterrupt
        log(f"signal {signal.Signals(signum).name}: stopping after this update (again to abort it)")
        stop.set()

    ctx = mp.get_context("spawn")
    n_act = int(tc.n_actors)
    out_q = ctx.Queue(maxsize=max(2, n_act))
    seed_q = ctx.Queue(maxsize=max(2, 2 * n_act))
    stop_ev = ctx.Event()
    feed: queue.Queue = queue.Queue(maxsize=3)      # unpickled messages ready for the next update
    allocator = SeedAllocator(next_seed, max(64, tc.envs_per_actor))
    actors: list = []
    bridge = None
    evaluator = None                         # background evaluator (E4, eval/background.py)

    def pump():                              # mp queue -> local feed (unpickling off the main thread)
        while not halt.is_set():
            try:
                item = out_q.get(timeout=0.5)
            except queue.Empty:
                continue
            except (EOFError, OSError, ValueError):
                return
            while not halt.is_set():
                try:
                    feed.put(item, timeout=0.5)
                    break
                except queue.Full:
                    pass

    t_start = t_end = time.time()
    deadline = t_start + tc.time_limit_minutes * 60 if tc.time_limit_minutes > 0 else math.inf
    metrics_f = open(run_dir / "metrics.jsonl", "a")
    errors_f = open(run_dir / "errors.jsonl", "a")
    scalar_names = schema.outcome_scalars
    last_ckpt = learner.version
    stop_reason = None
    last_print = 0.0
    t_last = time.time()
    plateau = PlateauWatch(run_dir, cfg.loop.plateau_margin, cfg.loop.plateau_window)   # L1, from eval.jsonl

    def checkpoint(final: bool = False) -> float:
        t0 = time.perf_counter()
        st = dict(stats.total)
        st["seconds"] = stats.total["seconds"] + (time.time() - t_start)
        extra = {"ema": learner.ema_state(), "version": learner.version, "counters": st, "next_seed": allocator.next,
                 "rng": learner.rng.bit_generator.state, "config": cfg.to_dict(), "schema_hash": schema.hash,
                 "saved_at": time.time(), "final": final}
        save_checkpoint(run_dir / "checkpoints" / f"v{learner.version:06d}.pt", learner.net, spec, extra)
        save_checkpoint(run_dir / "checkpoints" / "latest.pt", learner.net, spec,
                        {**extra, "optimizer": learner.opt.state_dict(),
                         **({"pool": pool.state_dict()} if pool is not None else {})})
        return time.perf_counter() - t0

    pending = UpdateBuffer(tc.max_staleness)  # what arrived beyond an update's steps waits for the next one

    def collect() -> TrajBatch | None:
        t_wait = time.time()
        while pending.fresh(learner.version) < tc.steps_per_update:
            if stop.is_set() or time.time() >= deadline:
                return None
            dead = [p for p in actors if not p.is_alive()]
            if dead:
                raise TrainingError(f"actor process(es) {[p.name for p in dead]} exited (exit codes "
                                    f"{[p.exitcode for p in dead]}; their traceback is on stderr)")
            try:
                kind, rank, payload = feed.get(timeout=0.5)
            except queue.Empty:
                if time.time() - t_wait > NO_DATA_TIMEOUT:
                    raise TrainingError(f"no games from any actor for {NO_DATA_TIMEOUT:.0f} s")
                continue
            t_wait = time.time()
            if kind == "error":
                raise TrainingError(f"actor {rank} failed:\n{payload}")
            stats.add_info(int(rank), payload["info"])
            pending.add(payload.get("batch"))
        return pending.take(learner.version, tc.steps_per_update)

    try:
        if threading.current_thread() is threading.main_thread():
            for sig in (signal.SIGINT, signal.SIGTERM):
                old_handlers[sig] = signal.signal(sig, on_signal)
        allocator.feed(seed_q, halt)
        threading.Thread(target=pump, daemon=True, name="feeder").start()
        if tc.bridge.enabled:
            from .bridge import BridgeServer, load_token
            try:
                bridge = BridgeServer(tc.bridge.bind, tc.bridge.port, load_token(tc.bridge.token_file), feed,
                                      weights_path, allocator, schema_hash=schema.hash, block=allocator.block, log=log,
                                      pool_dir=run_dir / "pool")
            except OSError as e:
                raise TrainingError(f"bridge: cannot listen on {tc.bridge.bind}:{tc.bridge.port} or read the token: {e}")
            bridge.set_version(learner.version)
            log(f"bridge listening on {tc.bridge.bind}:{bridge.port}")
        for r in range(n_act):
            p = ctx.Process(target=run_actor, args=(r, cfg, str(weights_path), out_q, seed_q, stop_ev, os.getpid()),
                            name=f"actor-{r}", daemon=True)
            p.start()
            actors.append(p)
        log(f"training {schema.game} (schema {schema.hash[:12]}) in {run_dir}: learner on {device}, {n_act} actors x "
            f"{tc.envs_per_actor} games on {tc.actor_device}, {tc.steps_per_update} steps per update")
        if cfg.eval.background:
            from ..eval.background import start_background
            evaluator = start_background(cfg, run_dir, log)      # its own process; never raises
        while True:
            if tc.total_updates and learner.version >= tc.total_updates:
                stop_reason = "total_updates"
                break
            t0 = time.time()
            batch = collect()
            t_collect = time.time() - t0
            if batch is None:
                stop_reason = "signal" if stop.is_set() else "time_limit"
                break
            m = learner.update(batch)
            t1 = time.perf_counter()
            if pool is not None and pool.due(learner.version):
                pool.add(learner.version, learner.net.state_dict())     # file first, then the list that names it
            learner.publish(weights_path, pool_extra())
            if bridge is not None:
                bridge.set_version(learner.version, pool.versions if pool is not None else [])
            t_pub = time.perf_counter() - t1
            w = stats.w
            for e in w["error_messages"]:
                errors_f.write(json.dumps({"version": learner.version, **e}, default=str) + "\n")
            errors_f.flush()
            g = game_stats(batch, scalar_names)
            tot = stats.total
            tot["env_steps"] += w["env_steps"]
            tot["policy_steps"] += w["policy_steps"]
            for k in ("games", "traj", "wins", "score_sum"):
                tot[k] += g[k]
            for k in ("errors", "truncated", "discarded_steps"):
                tot[k] += w[k]
            tot["fresh_steps"] += m["fresh_steps"]
            tot["stale_steps"] += m["stale_steps"]
            tot["dropped_games"] += m["dropped_games"]
            tot["skipped"] += m["skipped"]
            t_ck = 0.0
            if tc.checkpoint_every > 0 and learner.version - last_ckpt >= tc.checkpoint_every:
                t_ck = checkpoint()
                last_ckpt = learner.version
            now = time.time()
            dt = max(now - t_last, 1e-9)
            t_last = now
            rec = {"version": learner.version, "time": round(now, 2), "elapsed_s": round(now - t_start, 2),
                   "env_steps": tot["env_steps"], "steps_per_s": round(w["env_steps"] / dt, 1),
                   "policy_steps": w["policy_steps"], "trained_steps_per_s": round(m["fresh_steps"] / dt, 1),
                   "update_s": round(dt, 3), "games": g["games"], "games_total": tot["games"], "traj": g["traj"],
                   "win_rate": g["win_rate"], "wins": g["wins"], "score": g["score"],
                   "ep_len": g["ep_len"], "scalars": g["scalars"], "by_settings": g["by_settings"],
                   "score_by_opponent": g["by_opponent"], "score_by_players": g["by_players"],
                   "errors": w["errors"], "errors_total": tot["errors"], "truncated": w["truncated"],
                   "truncated_total": tot["truncated"], "discarded_steps": w["discarded_steps"],
                   **{k: m[k] for k in ("loss_pi", "loss_v", "entropy", "approx_kl", "clip_frac", "explained_variance",
                                        "grad_norm", "skipped", "epochs", "early_stop", "minibatches", "value_mean",
                                        "return_mean", "adv_std", "reward_per_traj", "steps", "fresh_steps",
                                        "stale_steps", "dropped_games", "segments")},
                   "carried_steps": pending.n_steps, "skipped_total": tot["skipped"], "lag_mean": m["lag_mean"],
                   "messages": w["messages"], "remote_messages": w["remote_messages"],
                   "t_collect": round(t_collect, 3), "t_prep": round(m["t_prep"], 3), "t_ppo": round(m["t_ppo"], 3),
                   "t_mb_wait": round(m["t_mb_wait"], 3), "t_publish": round(t_pub, 3), "t_checkpoint": round(t_ck, 3),
                   "actor_s": {k[2:]: round(w[k], 2) for k in ("t_model", "t_sim", "t_pack", "t_hints", "t_opponents",
                                                              "t_send", "t_weights")},
                   "lr": tc.lr, "entropy_coef": m.get("entropy_coef", tc.entropy_coef),
                   "seed_range": [int(batch.seed.min()), int(batch.seed.max())], "next_seed": allocator.next}
            if provider is not None:     # hint cost in the actors this window: per decision, lookaheads, errors
                rec["hints"] = cost_summary(w["hints"])
            changed = plateau.poll()     # the background evaluator's newest evaluations (L1)
            if changed is not None:
                log(describe_plateau(changed))
            rec["plateau"] = plateau.status
            if pool is not None:
                rec["pool"] = pool.versions
            if device.type == "cuda":
                rec["gpu_mem_mb"] = round(torch.cuda.max_memory_allocated(device) / 2**20)
            if bridge is not None:
                rec["bridge"] = bridge.stats()
            metrics_f.write(json.dumps(rec, default=float) + "\n")
            metrics_f.flush()
            stats.window()
            if now - last_print >= PRINT_EVERY or learner.version == 1:
                last_print = now
                log(progress_line(learner.version, tot, rec, g, m, t_collect))
            if cfg.loop.plateau_stop and plateau.status == "plateau":
                stop_reason = "plateau"
                break
            if time.time() >= deadline:
                stop_reason = "time_limit"
                break
    finally:
        halt.set()
        stop_ev.set()
        if evaluator is not None:
            evaluator.request_stop()
        if bridge is not None:
            bridge.close()
        t_end = time.time()
        try:
            if not params_finite(learner.net):
                log("parameters are not finite: no final checkpoint (latest.pt keeps the last good one)")
            elif stop_reason is not None or learner.version > last_ckpt:
                checkpoint(final=True)
        finally:
            metrics_f.close()
            errors_f.close()
            _shutdown(actors, out_q, other_queues=(seed_q,))
            if evaluator is not None:
                evaluator.stop()
            for s, h in old_handlers.items():
                signal.signal(s, h)
    tot = dict(stats.total)
    tot["seconds"] = tot["seconds"] + (t_end - t_start)
    summary = {"run_dir": str(run_dir), "stop_reason": stop_reason, "version": learner.version,
               "session_seconds": round(t_end - t_start, 1), "totals": tot,
               "win_rate_total": tot["wins"] / tot["traj"] if tot["traj"] else None,
               "score_total": tot["score_sum"] / tot["traj"] if tot["traj"] else None,
               "discarded_games": tot["errors"] + tot["truncated"], "next_seed": allocator.next,
               "plateau": None if plateau.result is None else
               {k: plateau.result.get(k) for k in ("status", "since", "version", "improvement", "improvement_ci95")}}
    (run_dir / "summary.json").write_text(json.dumps(summary, indent=1))
    log(f"stopped ({stop_reason}) at version {learner.version}: {tot['env_steps']} env steps, {tot['games']} games, "
        f"{tot['errors']} simulator errors and {tot['truncated']} cut-off games discarded; checkpoint in "
        f"{run_dir / 'checkpoints' / 'latest.pt'}")
    return summary


def _shutdown(actors: list, out_q, timeout: float = 15.0, other_queues: tuple = ()) -> None:
    """Wait for actors to see the stop event (they give up blocked puts and do not wait for their queue's
    feeder thread), then terminate stragglers. The queue is not drained: an actor that exits in the middle
    of writing a message leaves a partial one that would block a reader forever. Queues this process writes
    to (`other_queues`) are closed without waiting for their feeder threads (otherwise interpreter exit can
    hang on a full pipe nobody reads)."""
    t_end = time.time() + timeout
    for p in actors:
        p.join(timeout=max(0.0, t_end - time.time()))
    for p in actors:
        if p.is_alive():
            p.terminate()
            p.join(timeout=5)
        if p.is_alive():
            p.kill()
            p.join(timeout=5)
    for q in (out_q, *other_queues):
        try:
            q.cancel_join_thread()
            q.close()
        except Exception:
            pass


def main(argv: list[str] | None = None) -> int:
    from ..cli import add_config_args, load_config_args
    ap = argparse.ArgumentParser(prog="alphaarena train", description="Train with PPO: actors + learner (+ bridge).")
    add_config_args(ap)
    ap.add_argument("--run-dir", help="run directory (default runs/<config>-<time>; with --resume DIR: DIR)")
    ap.add_argument("--resume", metavar="DIR|CKPT", help="continue a run directory (its checkpoints/latest.pt) or a checkpoint")
    args = ap.parse_args(argv)
    cfg = load_config_args(args)
    try:
        summary = train(cfg, args.run_dir, args.resume, argv=["alphaarena", "train", *(argv if argv is not None else sys.argv[1:])])
    except TrainingError as e:
        print(f"alphaarena train: {e}", file=sys.stderr)
        return 1
    return 0 if summary["stop_reason"] in ("signal", "total_updates", "time_limit", "plateau") else 1
