"""`alphaarena train` end to end on the toy games (CPU): learning beats random play (toy) and self-play beats the
reference bot (toy_mp); checkpoints and resume (with the snapshot pool), run records, clean stop on SIGINT."""
import json
import signal
import subprocess
import sys
import time
from pathlib import Path

import pytest
import torch

from alphaarena.config import load
from alphaarena.eval.play import RandomPlayer, ReferencePlayer, heldout_seeds, load_model_player, play, summarize
from alphaarena.model.checkpoint import read_checkpoint
from alphaarena.train.actor import read_weights
from alphaarena.train.run import train

ROOT = Path(__file__).resolve().parents[1]
TOY = str(ROOT / "configs" / "toy.toml")
TOY_MP = str(ROOT / "configs" / "toy_mp.toml")
QUIET = lambda s: None       # noqa: E731


def metrics(run: Path) -> list[dict]:
    return [json.loads(x) for x in (run / "metrics.jsonl").read_text().splitlines()]


def test_training_beats_random_play(tmp_path):
    cfg = load(TOY, {"train.total_updates": 20, "train.checkpoint_every": 10})
    run = tmp_path / "run"
    s = train(cfg, run, log=QUIET)
    assert s["stop_reason"] == "total_updates" and s["version"] == 20
    assert s["totals"]["errors"] == 0 and s["totals"]["games"] > 1000
    m = metrics(run)
    assert [x["version"] for x in m] == list(range(1, 21))
    assert m[-1]["env_steps"] > m[0]["env_steps"] > 0 and all(x["fresh_steps"] >= 2048 for x in m)
    assert {"loss_pi", "loss_v", "entropy", "approx_kl", "clip_frac", "explained_variance", "win_rate", "scalars",
            "errors", "stale_steps", "grad_norm", "skipped", "steps_per_s", "t_ppo", "t_collect", "score"} <= set(m[-1])
    assert m[-1]["score_by_opponent"] == {} and "pool" not in m[-1] and not (run / "pool").exists()
    assert sorted(p.name for p in (run / "checkpoints").iterdir()) == ["latest.pt", "v000010.pt", "v000020.pt"]
    # greedy on the held-out seeds at difficulty 1: random play wins about 13%, the reference bot about 76%
    seeds = heldout_seeds(cfg)
    trained = summarize(play(cfg, load_model_player(cfg, run), seeds))
    rnd = summarize(play(cfg, RandomPlayer(), seeds))
    assert trained["win_rate"] > rnd["win_rate"] + 0.15, (trained, rnd)


@pytest.mark.slow
def test_self_play_beats_the_reference_bot(tmp_path):
    """toy_mp, 2 to 4 seats, one network in every seat plus snapshots and reference bots (configs/toy_mp.toml).
    About 25 s of CPU training; then greedy in one seat (rotating) against reference bots in the other two."""
    cfg = load(TOY_MP, {"train.total_updates": 40, "train.checkpoint_every": 20})
    run = tmp_path / "run"
    s = train(cfg, run, log=QUIET)
    assert s["stop_reason"] == "total_updates" and s["totals"]["errors"] == 0
    m = metrics(run)
    assert m[-1]["pool"] == [15, 20, 25, 30, 35, 40] and {"current", "reference"} <= set(m[-1]["score_by_opponent"])
    seeds = heldout_seeds(cfg)                       # 300 seeds at 3 seats: fair share 1/3
    trained = summarize(play(cfg, load_model_player(cfg, run), seeds))
    ref = summarize(play(cfg, ReferencePlayer(), seeds))
    assert abs(ref["score"] - 1 / 3) < 0.06 and trained["fair_share"] == pytest.approx(1 / 3)
    assert trained["score"] > 0.45, (trained, ref)          # about 0.62-0.68 in three runs


def test_checkpoint_and_resume_continue_version_counters_and_seeds(tmp_path):
    over = {"train.n_actors": 1, "train.envs_per_actor": 16, "train.steps_per_update": 512, "train.minibatch": 256,
            "train.checkpoint_every": 2, "train.total_updates": 3}
    run = tmp_path / "run"
    train(load(TOY, over), run, argv=["first"], log=QUIET)
    assert sorted(p.name for p in (run / "checkpoints").iterdir()) == ["latest.pt", "v000002.pt", "v000003.pt"]
    ck = read_checkpoint(run / "checkpoints" / "latest.pt")
    ex = ck["extra"]
    m1 = metrics(run)
    assert ex["version"] == 3 and ex["final"] and ex["counters"]["env_steps"] == m1[-1]["env_steps"]
    assert ex["counters"]["games"] == sum(x["games"] for x in m1)
    assert "optimizer" in ex and "ema" in ex and ex["next_seed"] >= 100000 + 16
    assert "optimizer" not in read_checkpoint(run / "checkpoints" / "v000002.pt")["extra"]
    step1 = ex["optimizer"]["state"][0]["step"]

    s = train(load(TOY, {**over, "train.total_updates": 5}), resume=str(run), argv=["second"], log=QUIET)
    assert s["version"] == 5 and s["run_dir"] == str(run)
    m = metrics(run)
    assert [x["version"] for x in m] == [1, 2, 3, 4, 5]
    assert m[3]["env_steps"] > m[2]["env_steps"] and m[3]["games_total"] > m[2]["games_total"]
    assert m[3]["seed_range"][0] >= ex["next_seed"]              # no seed of the first session is played again
    assert max(x["seed_range"][1] for x in m1) < ex["next_seed"]
    ex2 = read_checkpoint(run / "checkpoints" / "latest.pt")["extra"]
    assert ex2["version"] == 5 and ex2["counters"]["games"] == sum(x["games"] for x in m)
    assert ex2["optimizer"]["state"][0]["step"] == step1 + m[3]["minibatches"] + m[4]["minibatches"]
    rec = json.loads((run / "run.json").read_text())
    assert [x["argv"] for x in rec["sessions"]] == [["first"], ["second"]]
    assert rec["sessions"][1]["resumed_from"].endswith("latest.pt")
    assert len(rec["schema_hash"]) == 64 and rec["game"] == "toy_duel"
    assert rec["seeds"]["train_start"] == 100000 and rec["seeds"]["eval_count"] == 200
    assert rec["config"]["train"]["steps_per_update"] == 512 and "commit" in rec["git"]
    for k in ("host", "python", "torch", "device", "argv"):
        assert k in rec, k


def test_resume_keeps_the_snapshot_pool(tmp_path):
    over = {"train.n_actors": 1, "train.envs_per_actor": 16, "train.steps_per_update": 512, "train.minibatch": 256,
            "train.checkpoint_every": 10, "train.total_updates": 3, "selfplay.snapshot_every": 1,
            "selfplay.pool_size": 2, "selfplay.snapshot": 0.5}
    run = tmp_path / "run"
    train(load(TOY_MP, over), run, log=QUIET)
    ex = read_checkpoint(run / "checkpoints" / "latest.pt")["extra"]
    assert sorted(ex["pool"]) == [2, 3] and "pool" not in read_checkpoint(run / "checkpoints" / "v000003.pt")["extra"]
    assert sorted(p.name for p in (run / "pool").iterdir()) == ["v000002.pt", "v000003.pt"]
    assert read_weights(run / "weights.pt")["pool"] == [2, 3]
    m1 = metrics(run)
    assert [x["pool"] for x in m1] == [[0, 1], [1, 2], [2, 3]]
    assert any(k.startswith("snapshot") or "+snapshot" in k for x in m1 for k in x["score_by_opponent"])
    # resume into a new run directory: the pool comes from the checkpoint, files and all
    run2 = tmp_path / "run2"
    s = train(load(TOY_MP, {**over, "train.total_updates": 4}), run2, resume=str(run), log=QUIET)
    assert s["version"] == 4
    m2 = metrics(run2)
    assert [x["version"] for x in m2] == [4] and m2[0]["pool"] == [3, 4]
    w = read_weights(run2 / "pool" / "v000003.pt")
    assert all(torch.equal(w["state"][k], v) for k, v in ex["pool"][3].items())
    assert sorted(read_checkpoint(run2 / "checkpoints" / "latest.pt")["extra"]["pool"]) == [3, 4]


def test_sigint_stops_cleanly_with_a_final_checkpoint(tmp_path):
    run = tmp_path / "run"
    p = subprocess.Popen([sys.executable, "-m", "alphaarena", "train", TOY, "--run-dir", str(run),
                          "--set", "train.n_actors=1", "--set", "train.steps_per_update=512",
                          "--set", "train.checkpoint_every=1000", "--set", "train.time_limit_minutes=5"],
                         stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
    try:
        t_end = time.time() + 120
        while time.time() < t_end and not ((run / "metrics.jsonl").exists() and metrics(run)):
            time.sleep(0.2)
        assert metrics(run), "no update within 120 s"
        p.send_signal(signal.SIGINT)
        out, _ = p.communicate(timeout=60)
    finally:
        if p.poll() is None:
            p.kill()
    assert p.returncode == 0, out
    s = json.loads((run / "summary.json").read_text())
    assert s["stop_reason"] == "signal"
    ck = read_checkpoint(run / "checkpoints" / "latest.pt")
    assert ck["extra"]["version"] == s["version"] >= 1 and ck["extra"]["final"]


def test_config_errors_are_refused_before_starting(tmp_path):
    with pytest.raises(SystemExit, match="token_file"):
        train(load(TOY, {"train.bridge.enabled": True}), tmp_path / "a", log=QUIET)
    with pytest.raises(SystemExit, match="nothing would collect"):
        train(load(TOY, {"train.n_actors": 0}), tmp_path / "b", log=QUIET)
    with pytest.raises(SystemExit, match="no such file"):
        train(load(TOY), tmp_path / "c", resume=str(tmp_path / "missing"), log=QUIET)
    no_bot = {"simulator.options": {"capabilities": ["deterministic_seed"]}, "selfplay.reference": 0.5}
    with pytest.raises(SystemExit, match="no reference bot"):
        train(load(TOY_MP, no_bot), tmp_path / "d", log=QUIET)


def test_a_failing_actor_stops_training_with_an_error(tmp_path, capfd):
    from alphaarena.train.run import TrainingError
    with pytest.raises(TrainingError, match="actor"):
        train(load(TOY, {"train.actor_device": "no_such_device", "train.n_actors": 1}), tmp_path / "run", log=QUIET)
    assert "actor 0 failed" in capfd.readouterr().err
    assert not (tmp_path / "run" / "checkpoints" / "latest.pt").exists()      # no update, nothing to save


def test_resumed_optimizer_takes_this_runs_learning_rate():
    import torch
    from alphaarena.train.learner import make_optimizer, restore_optimizer
    lin = torch.nn.Linear(2, 2)
    a = make_optimizer(lin, 1e-3, torch.device("cpu"))
    lin(torch.ones(1, 2)).sum().backward()
    a.step()
    b = make_optimizer(lin, 5e-4, torch.device("cpu"))
    restore_optimizer(b, a.state_dict(), 5e-4)
    assert b.param_groups[0]["lr"] == 5e-4 and b.state[lin.weight]["step"] == 1


def test_optimizer_state_moves_between_cpu_and_fused_gpu_adam():
    """A run trained on the CPU (plain Adam: step counters on the CPU) resumed on the GPU (fused Adam wants them
    on the GPU), and back. Before restore_optimizer placed the counters, the fused step raised."""
    import io
    import torch
    from alphaarena.train.learner import guarded_step, make_optimizer, restore_optimizer
    if not torch.cuda.is_available():
        pytest.skip("needs a GPU (fused Adam)")
    gpu, cpu = torch.device("cuda"), torch.device("cpu")
    torch.manual_seed(0)
    x = torch.randn(4, 3)

    def trained(device):
        lin = torch.nn.Linear(3, 2).to(device)
        opt = make_optimizer(lin, 1e-3, device)
        lin(x.to(device)).sum().backward()
        guarded_step(lin, opt, 1.0)
        return lin, opt

    for src, dst in ((cpu, gpu), (gpu, cpu)):
        lin, opt = trained(src)
        buf = io.BytesIO()                  # as a checkpoint: saved, then read back onto the CPU
        torch.save(opt.state_dict(), buf)
        buf.seek(0)
        state = torch.load(buf, map_location="cpu", weights_only=True)
        moved = torch.nn.Linear(3, 2).to(dst)
        moved.load_state_dict(lin.state_dict())
        opt2 = make_optimizer(moved, 1e-3, dst)
        restore_optimizer(opt2, state, 1e-3)
        moved(x.to(dst)).sum().backward()
        bad, _ = guarded_step(moved, opt2, 1.0)
        st = opt2.state[moved.weight]
        assert bad.item() == 0.0 and float(st["step"]) == 2 and st["exp_avg"].device.type == dst.type
        assert st["step"].device.type == (dst.type if opt2.defaults.get("fused") else "cpu")
