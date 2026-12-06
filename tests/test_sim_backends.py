"""Every backend against the toy simulator: module (reference), JSON frames, socket and pipe through
`alphaarena serve` in a subprocess; the C library backend against aa_deckbuilder when it exports the C ABI."""
import ctypes
import os
import subprocess
import sys
import time
from pathlib import Path

import numpy as np
import pytest

from alphaarena import config
from alphaarena.frames import encode_frame
from alphaarena.sim import SimulatorError, load_schema, make_sim, random_actions
from alphaarena.sim.backend import ClientBackend, connect
from alphaarena.sim.check import run_check

ROOT = Path(__file__).resolve().parents[1]
TOY = ROOT / "configs" / "toy.toml"
SERVE = ["{python}", "-m", "alphaarena", "serve", "{config}", "--set", "simulator.kind=pyo3"]


def toy(**over):
    return config.load(TOY, over)


def trace(sim, seeds, steps=40, seed=0) -> list:
    """Frames, outcomes, snapshots and reference choices over a fixed random action sequence."""
    rng = np.random.default_rng(seed)
    n = len(seeds)
    sim.reset(np.arange(n), seeds, [{"difficulty": i % 3} for i in range(n)])
    out = []
    bufs = sim.observe(np.arange(n))
    for t in range(steps):
        out.append([encode_frame(sim.schema, bufs, r) for r in range(n)])
        if sim.schema.has("reference_bot"):
            out.append(sim.reference_actions(np.arange(n)).tolist())
        acts = random_actions(bufs, n, rng)
        if t == 5:
            acts[0] = 1000                                   # one game-level error on the way
        if t == 10 and sim.schema.has("snapshot_restore"):
            h = sim.snapshot([1])
            sim.restore([2], h)
            sim.release(h)
            bufs = sim.observe(np.arange(n))
            out.append([encode_frame(sim.schema, bufs, r) for r in range(n)])
        res, bufs = sim.step_observe(np.arange(n), acts)
        out.append((res.done.tolist(), res.result.tolist(), res.scalars.tolist(), res.errors))
        if res.done.any():
            d = np.flatnonzero(res.done)
            sim.reset(d, d + 1000 * (t + 1))
            bufs = sim.observe(np.arange(n))
    out.append(sim.describe(1))
    return out


@pytest.fixture(scope="module")
def reference():
    sim = make_sim(toy(), 6)
    try:
        return trace(sim, list(range(6)))
    finally:
        sim.close()


PIPE = {"simulator.kind": "pipe", "simulator.command": SERVE + ["--stdio"]}
SOCKET = {"simulator.kind": "socket", "simulator.command": SERVE + ["--socket", "{socket}", "--once"]}


@pytest.mark.parametrize("over", [
    {"simulator.frames": "json"},
    PIPE,
    SOCKET,
    dict(PIPE, **{"simulator.frames": "json"}),
], ids=["json", "pipe", "socket", "pipe+json"])
def test_backend_matches_module(over, reference):
    sim = make_sim(toy(**over), 6)
    try:
        assert sim.kind.split("+")[0] == over.get("simulator.kind", "pyo3")
        got = trace(sim, list(range(6)))
        assert got == reference
        assert sim.stats["errors"] >= 1
    finally:
        sim.close()


def test_check_passes_over_socket():
    sim = make_sim(toy(**SOCKET), 4)
    try:
        s = run_check(sim, {"difficulty": [0, 1, 2]}, games=30)
        assert s["ok"], s["failures"]
        assert s["backend"] == "socket"
    finally:
        sim.close()


def test_connect_to_running_server(tmp_path):
    path = str(tmp_path / "toy.sock")
    proc = subprocess.Popen([sys.executable, "-m", "alphaarena", "serve", str(TOY), "--socket", path],
                            stderr=subprocess.PIPE)
    try:
        cfg = toy(**{"simulator.kind": "socket", "simulator.socket": path})
        assert load_schema(cfg).game == "toy_duel"           # SCHEMA without NEW, then CLOSE
        a, b = make_sim(cfg, 2), make_sim(cfg, 3)            # two connections = two instances
        a.reset(a.all_ids, [1, 2])
        b.reset(b.all_ids, [1, 2, 3])
        fa, fb = a.observe(a.all_ids), b.observe(b.all_ids)
        assert encode_frame(a.schema, fa, 1) == encode_frame(b.schema, fb, 1)
        a.close()
        b.reset([0], [5])                                    # b still works after a closed
        b.close()
        assert proc.poll() is None                           # the server keeps serving
    finally:
        proc.terminate()
        proc.wait(timeout=10)
    assert not os.path.exists(path)


def test_serve_once_exits_after_its_connection(tmp_path):
    path = str(tmp_path / "once.sock")
    proc = subprocess.Popen([sys.executable, "-m", "alphaarena", "serve", str(TOY), "--socket", path, "--once"],
                            stderr=subprocess.DEVNULL)
    try:
        sim = make_sim(toy(**{"simulator.kind": "socket", "simulator.socket": path}), 2)
        sim.reset(sim.all_ids, [1, 2])
        sim.close()
        assert proc.wait(timeout=10) == 0
        assert not os.path.exists(path)
    finally:
        if proc.poll() is None:
            proc.kill()


def test_call_errors_travel_back_and_process_is_cleaned_up():
    sim = make_sim(toy(**PIPE), 2)
    backend = sim.backend
    assert isinstance(backend, ClientBackend)
    with pytest.raises(SimulatorError, match="unknown settings"):
        backend.reset_many(np.array([0], np.int32), np.array([1], np.uint64), '{"nope": 1}')
    with pytest.raises(SimulatorError, match="out of range"):
        backend.reset_many(np.array([7], np.int32), np.array([1], np.uint64), "{}")
    sim.reset([0, 1], [1, 2])                                # the connection survives call errors
    assert sim.observe([0, 1])["player.count"][:2].tolist() == [1, 1]
    proc = backend.proc
    sim.close()
    assert proc.wait(timeout=10) == 0
    with pytest.raises(SimulatorError, match="closed"):
        sim.observe([0])


def test_server_exit_is_reported():
    cfg = toy(**{"simulator.kind": "pipe", "simulator.command": ["{python}", "-c", "import sys; sys.exit(3)"]})
    with pytest.raises(SimulatorError, match="code 3|closed"):
        make_sim(cfg, 1)
    cfg = toy(**{"simulator.kind": "socket", "simulator.connect_timeout": 5.0,
                 "simulator.command": ["{python}", "-c", "import sys; sys.exit(4)"]})
    t = time.monotonic()
    with pytest.raises(SimulatorError, match="code 4"):
        make_sim(cfg, 1)
    assert time.monotonic() - t < 5


def test_socket_without_server_times_out(tmp_path):
    cfg = toy(**{"simulator.kind": "socket", "simulator.socket": str(tmp_path / "none.sock"),
                 "simulator.connect_timeout": 0.2})
    with pytest.raises(SimulatorError, match="cannot connect"):
        connect(cfg.simulator)


# ---- C library backend: needs aa_deckbuilder built with its C ABI --------------------------------

def _deckbuilder_lib() -> str | None:
    try:
        import aa_deckbuilder
        path = aa_deckbuilder._native.__file__
        return path if hasattr(ctypes.CDLL(path), "aa_schema") else None
    except Exception:           # not installed, or mid-rebuild: skip
        return None


def _deckbuilder_has_simulator() -> bool:
    try:
        import aa_deckbuilder
        return hasattr(aa_deckbuilder, "Simulator")
    except Exception:
        return False


@pytest.mark.skipif(_deckbuilder_lib() is None, reason="aa_deckbuilder does not export the C ABI (aa_schema) yet")
def test_capi_backend_on_deckbuilder():
    cfg = config.Config(simulator=config.SimulatorConfig(kind="capi", library="aa_deckbuilder._native"))
    sim = make_sim(cfg, 8)
    try:
        assert sim.kind == "capi"
        s = run_check(sim, None, games=40, snapshot_tests=8, reference_games=20)
        assert s["ok"], s["failures"]
        if _deckbuilder_has_simulator():
            mod = make_sim(config.Config(simulator=config.SimulatorConfig(kind="pyo3", module="aa_deckbuilder")), 8)
            try:
                assert mod.schema.hash == sim.schema.hash
                for v in (sim, mod):
                    v.reset(v.all_ids, range(8))
                rng = np.random.default_rng(0)
                b1, b2 = sim.observe(sim.all_ids), mod.observe(mod.all_ids)
                for _ in range(30):
                    assert [encode_frame(sim.schema, b1, r) for r in range(8)] == \
                           [encode_frame(mod.schema, b2, r) for r in range(8)]
                    acts = random_actions(b1, 8, rng)
                    r1, b1 = sim.step_observe(sim.all_ids, acts)
                    r2, b2 = mod.step_observe(mod.all_ids, acts)
                    assert np.array_equal(r1.result, r2.result) and np.array_equal(r1.done, r2.done)
                    if r1.done.any():
                        d = np.flatnonzero(r1.done)
                        sim.reset(d, d + 100)
                        mod.reset(d, d + 100)
                        b1, b2 = sim.observe(sim.all_ids), mod.observe(mod.all_ids)
            finally:
                mod.close()
    finally:
        sim.close()


@pytest.mark.skipif(not _deckbuilder_has_simulator(), reason="aa_deckbuilder.Simulator is not built yet")
def test_check_deckbuilder_config(capsys):
    from alphaarena.cli import main
    rc = main(["check", str(ROOT / "configs" / "deckbuilder.toml"), "--games", "50"])
    out = capsys.readouterr().out
    assert rc == 0, out


# ---- vectorized frame batch decoder (used by the socket/pipe client) ------------------------------

def test_decode_batch_matches_frame_by_frame():
    from alphaarena.frames import FrameError, decode_frames_into
    from alphaarena.schema import allocate_buffers
    from alphaarena.sim.backend import decode_batch_into
    sim = make_sim(toy(), 32)
    rng = np.random.default_rng(0)
    sim.reset(sim.all_ids, range(32))
    try:
        for step in range(25):
            raw = sim.encode_frames(sim.all_ids)               # includes empty frames of finished games
            a = allocate_buffers(sim.schema, 40)
            b = allocate_buffers(sim.schema, 40)
            for x in (a, b):                                   # garbage past the counts must stay untouched
                for v in x.values():
                    v[...] = 7
            assert decode_batch_into(sim.schema, raw, a, 0, 32) == len(raw)
            assert decode_frames_into(sim.schema, raw, b) == len(raw)
            for k in a:
                assert np.array_equal(a[k].view(np.uint8), b[k].view(np.uint8)), k
            bufs = sim.observe(sim.all_ids)
            sim.step(sim.all_ids, random_actions(bufs, 32, rng))
        bad = bytearray(raw)
        bad[4:8] = b"XXXX"
        with pytest.raises(FrameError, match="magic"):
            decode_batch_into(sim.schema, bad, a)
        with pytest.raises(FrameError):
            decode_batch_into(sim.schema, raw[:-4], a)
        with pytest.raises(FrameError, match="expected"):
            decode_batch_into(sim.schema, raw, a, 0, 31)
        assert decode_batch_into(sim.schema, b"\0\0\0\0", a) == 4
    finally:
        sim.close()
