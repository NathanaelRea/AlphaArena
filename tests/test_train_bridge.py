"""Remote actors over TCP (train/bridge.py): the safe frame codec, authentication, and a learner fed only
by remote actors on localhost."""
import json
import secrets
import socket
import subprocess
import sys
import threading
import time
from pathlib import Path

import numpy as np
import pytest
import torch

from alphaarena.config import load
from alphaarena.train.actor import ActorCore, SeedSource, build_actor
from alphaarena.train.bridge import decode, encode, hello, load_token, run_remote

ROOT = Path(__file__).resolve().parents[1]
TOY = str(ROOT / "configs" / "toy.toml")
TOY_MP = str(ROOT / "configs" / "toy_mp.toml")


def free_port() -> int:
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def roundtrip(obj):
    data = encode(obj)
    hl = int.from_bytes(data[4:12], "little")
    return decode(data[20:20 + hl], data[20 + hl:])


def test_codec_round_trips_actor_messages():
    """Including segments: their bootstrap values and next frames."""
    cfg = load(TOY, {"train.envs_per_actor": 4, "train.segment_steps": 2})
    torch.manual_seed(0)
    sim, _, spec, net = build_actor(cfg, "cpu", 4)
    core = ActorCore(cfg, sim, net, spec, SeedSource.counter(7))
    while len(core.done) < 5:
        core.step()
    batch, info = core.take()
    sim.close()
    assert batch.n_cut > 0 and batch.ended.any()
    msg = ["traj", 101, {"batch": batch, "info": info, "t_send": 1.5}]
    back = roundtrip(msg)
    assert back[0] == "traj" and back[1] == 101 and back[2]["info"] == info and back[2]["t_send"] == 1.5
    b = back[2]["batch"]
    b.check()
    assert b.frames.equals(batch.frames) and b.next_frames.equals(batch.next_frames) and b.settings == batch.settings
    for k in ("ep_len", "action", "logp", "value", "version", "score", "scalars", "seed", "seat", "players", "opp",
              "game", "rank", "t0", "ended", "boot"):
        assert np.array_equal(getattr(b, k), getattr(batch, k)) and getattr(b, k).dtype == getattr(batch, k).dtype, k


def test_codec_refuses_what_it_cannot_send_or_trust():
    with pytest.raises(TypeError):
        encode({"x": np.array([object()])})
    with pytest.raises(TypeError):
        encode({"x": {1, 2}})
    data = encode({"x": np.arange(3)})
    hl = int.from_bytes(data[4:12], "little")
    head = data[20:20 + hl].replace(b'"__a"', b'"__q"')
    with pytest.raises(ValueError):
        decode(head, data[20 + hl:])


def test_remote_actors_feed_a_learner_on_localhost(tmp_path):
    """A learner with no local actors (toy_mp, a new snapshot every update) fed by one remote actor process over
    TCP: authentication, seeds, weights and the snapshot pool (fetched by the remote side), trajectories."""
    token = tmp_path / "token"
    token.write_text(secrets.token_hex(32))
    port = free_port()
    run = tmp_path / "run"
    learner = subprocess.Popen(
        [sys.executable, "-m", "alphaarena", "train", TOY_MP, "--run-dir", str(run), "--set", "train.n_actors=0",
         "--set", "train.bridge.enabled=true", "--set", "train.bridge.bind=127.0.0.1", "--set", f"train.bridge.port={port}",
         "--set", f'train.bridge.token_file="{token}"', "--set", "train.total_updates=4",
         # Require each new weight publication before another update. Otherwise the four short
         # updates can finish on queued games before any snapshot opponent finishes a game.
         "--set", "train.max_staleness=0", "--set", "train.steps_per_update=512", "--set", "train.minibatch=256", "--set", "selfplay.snapshot_every=1",
         "--set", "selfplay.snapshot=1.0", "--set", "selfplay.current=0.2", "--set", "selfplay.reference=0.2"],
        stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
    try:
        t_end = time.time() + 120
        while True:                          # wait for the bridge to listen
            try:
                info = hello("127.0.0.1", port, load_token(token))
                break
            except OSError:
                assert time.time() < t_end and learner.poll() is None, "learner did not start its bridge"
                time.sleep(0.3)
        assert len(info["schema_hash"]) == 64 and info["version"] == 0
        wrong = tmp_path / "wrong"
        wrong.write_text(secrets.token_hex(32))
        with pytest.raises(ConnectionError):
            hello("127.0.0.1", port, load_token(wrong))
        cfg = load(TOY_MP, {"train.envs_per_actor": 16, "selfplay.snapshot_every": 1, "selfplay.snapshot": 1.0,
                            "selfplay.current": 0.2, "selfplay.reference": 0.2, "train.segment_steps": 4})
        stop = threading.Event()
        timer = threading.Timer(150, stop.set)
        timer.start()
        rc = run_remote(cfg, "127.0.0.1", port, load_token(token), n_actors=1, rank_base=200, stop=stop, log=lambda s: None)
        timer.cancel()
        assert rc == 0 and not stop.is_set() or rc == 0
        out, _ = learner.communicate(timeout=60)
    finally:
        if learner.poll() is None:
            learner.kill()
    assert learner.returncode == 0, out
    m = [json.loads(x) for x in (run / "metrics.jsonl").read_text().splitlines()]
    assert [x["version"] for x in m] == [1, 2, 3, 4]
    assert all(x["remote_messages"] == x["messages"] > 0 for x in m)
    assert all(x["segments"] > 0 and 512 <= x["fresh_steps"] < 512 + 4 * 4 for x in m)     # segments over the bridge
    assert sum(x["bridge"]["msgs"] for x in m) >= sum(x["messages"] for x in m)
    assert m[0]["bridge"]["auth_failed"] == 1
    # the remote actor played snapshots it could only have fetched over the bridge
    assert any("snapshot" in k for x in m for k in x["score_by_opponent"])
    s = json.loads((run / "summary.json").read_text())
    assert s["stop_reason"] == "total_updates" and s["totals"]["games"] > 0


def test_server_validates_frames_and_sends_any_new_weights_version(tmp_path):
    import queue
    import struct
    import zlib
    from alphaarena.train.bridge import BridgeServer, _recv_exact, check_message, connect
    from alphaarena.train.run import SeedAllocator
    with pytest.raises(ValueError, match="actor message"):
        check_message(["traj", 1, {"batch": None}])
    with pytest.raises(ValueError, match="number"):
        check_message(["traj", 1, {"batch": None, "info": {"steps": "many"}}])
    check_message(["traj", 1, {"batch": None, "info": {"steps": 3, "error_messages": []}}])
    # a batch whose scores are outside [0, 1] is refused
    cfg = load(TOY_MP, {"train.envs_per_actor": 4})
    sim, _, spec, net = build_actor(cfg, "cpu", 4)
    core = ActorCore(cfg, sim, net, spec, SeedSource.counter(7))
    while len(core.done) < 2:
        core.step()
    batch, info = core.take()
    sim.close()
    check_message(roundtrip(["traj", 3, {"batch": batch, "info": info}]))
    # segments: a cut without its next frame, or a non-finite bootstrap value, is refused
    seg_cfg = load(TOY_MP, {"train.envs_per_actor": 4, "train.segment_steps": 2})
    sim, _, spec, net = build_actor(seg_cfg, "cpu", 4)
    core = ActorCore(seg_cfg, sim, net, spec, SeedSource.counter(7))
    while len(core.done) < 2:
        core.step()
    seg, seg_info = core.take()
    sim.close()
    assert seg.n_cut > 0
    check_message(roundtrip(["traj", 3, {"batch": seg, "info": seg_info}]))
    nf = seg.next_frames
    seg.next_frames = None
    with pytest.raises(ValueError, match="next frames"):
        check_message(roundtrip(["traj", 3, {"batch": seg, "info": seg_info}]))
    seg.next_frames = nf
    seg.boot[np.flatnonzero(~seg.ended)[0]] = np.nan
    with pytest.raises(ValueError, match="boot"):
        check_message(roundtrip(["traj", 3, {"batch": seg, "info": seg_info}]))
    batch.score[0] = 2.0
    with pytest.raises(ValueError, match="scores"):
        check_message(roundtrip(["traj", 3, {"batch": batch, "info": info}]))
    # a payload that inflates past what the header announces is refused
    data = encode({"x": np.zeros(4, np.uint8)})
    hl = int.from_bytes(data[4:12], "little")
    with pytest.raises(ValueError, match="array sizes"):
        decode(data[20:20 + hl], zlib.compress(b"\0" * 10_000_000))
    # weights: a learner resumed from an older checkpoint (version 5) still serves remote actors that had 7;
    # the pool list comes with the weights, and the snapshot files the client lacks
    token = b"x" * 32
    w = tmp_path / "weights.pt"
    w.write_bytes(b"weights-v5")
    (tmp_path / "pool").mkdir()
    (tmp_path / "pool" / "v000004.pt").write_bytes(b"snapshot-v4")
    (tmp_path / "pool" / "v000002.pt").write_bytes(b"snapshot-v2")
    srv = BridgeServer("127.0.0.1", 0, token, queue.Queue(), w, SeedAllocator(100, 10))
    try:
        srv.set_version(5, [2, 4])
        s = connect("127.0.0.1", srv.port, token, b"W")
        s.settimeout(10)
        s.sendall(struct.pack("<qQ", 7, 3) + b"[2]")
        v, hn = struct.unpack("<qQ", _recv_exact(s, 16))
        head = json.loads(_recv_exact(s, hn))
        assert v == 5 and head == {"pool": [2, 4], "size": 10, "files": [[4, 11]]}
        assert _recv_exact(s, 10) == b"weights-v5" and _recv_exact(s, 11) == b"snapshot-v4"
        s.close()
        # the remote side's loop writes the pool next to its weights file and drops snapshots left out
        from alphaarena.train.bridge import STOPPED, weights_loop
        local = tmp_path / "remote"
        (local / "pool").mkdir(parents=True)
        (local / "pool" / "v000001.pt").write_bytes(b"old")
        stop, status = threading.Event(), {}
        th = threading.Thread(target=weights_loop, args=("127.0.0.1", srv.port, token, local / "weights.pt", stop, status))
        th.start()
        t_end = time.time() + 10
        while status.get("version") != 5 and time.time() < t_end:
            time.sleep(0.05)
        assert (local / "weights.pt").read_bytes() == b"weights-v5"
        assert sorted(p.name for p in (local / "pool").iterdir()) == ["v000002.pt", "v000004.pt"]
        srv.set_version(STOPPED)
        th.join(timeout=10)
        assert not th.is_alive() and status.get("learner_stopped") and stop.is_set()
        srv.set_version(5, [2, 4])
        s = connect("127.0.0.1", srv.port, token, b"S")
        s.settimeout(10)
        s.sendall(struct.pack("<q", 4))
        assert struct.unpack("<q", _recv_exact(s, 8))[0] == 100 and srv.allocator.next == 104
        s.close()
    finally:
        srv.close()
