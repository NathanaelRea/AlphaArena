"""Device choice, ROCm/CUDA feature checks and fallbacks, and `alphaarena check-gpu` (PRD section 6, risk table).

ROCm builds of PyTorch expose AMD GPUs as `torch.cuda` (`torch.version.hip` is set). Things that differ:
- TF32 exists only on Nvidia (Ampere+); `configure_backend` turns it on there and never on ROCm.
- SDPA kernels: on ROCm (aotriton) flash attention takes only fp16/bf16 without a mask; masked attention
  uses the memory-efficient kernel (fp32 and bf16) or math. The grouped layout works with both.
- Varlen (nested/jagged) SDPA with autograd hits GPU memory access faults on gfx1201 (torch 2.10+rocm7.1),
  which kill the process. `attention = "auto"` therefore always uses the grouped layout; `to_batch`
  refuses nested on ROCm (batch.nested_supported) unless AA_ALLOW_ROCM_NESTED=1.
- torch.compile needs a working Triton for the GPU; `PolicyValueNet.compile_parts` falls back to eager.
- Machines with an integrated GPU show it as a second device; `pick_device("auto")` takes the GPU with
  the most compute units.

`main(argv)` is `alphaarena check-gpu`. Every check that launches GPU kernels runs in its own subprocess
with a timeout and with core dumps off (a GPU fault then marks that feature unavailable instead of killing
the command or leaving `gpucore.*` files behind): a matmul proving the GPU does the work, SDPA backends,
forward+backward of PolicyValueNet on a synthetic batch against the CPU (fp32 and bf16), nested attention,
torch.compile, and a small benchmark (inference rows/s, train steps/s).
"""
from __future__ import annotations

import argparse
import contextlib
import json
import os
import platform
import subprocess
import sys
import time
import warnings
from typing import Any

import numpy as np
import torch
import torch.nn.functional as F

from ..schema import PROTOCOL_VERSION

# ---- device choice ------------------------------------------------------------------------------


def is_rocm() -> bool:
    return torch.version.hip is not None


def gpu_list() -> list[dict]:
    out = []
    if not torch.cuda.is_available():
        return out
    for i in range(torch.cuda.device_count()):
        p = torch.cuda.get_device_properties(i)
        out.append({"index": i, "name": p.name, "arch": getattr(p, "gcnArchName", f"sm_{p.major}{p.minor}"),
                    "memory_mb": p.total_memory // 2**20, "compute_units": p.multi_processor_count})
    return out


def pick_device(name: str = "auto") -> torch.device:
    """"auto": the GPU with the most compute units (a discrete card over an integrated one), else CPU.
    "cuda" / "gpu": the same, but a GPU is required. Otherwise any torch device string ("cpu", "cuda:1")."""
    name = (name or "auto").lower()
    if name in ("auto", "cuda", "gpu"):
        gpus = gpu_list()
        if not gpus:
            if name != "auto":
                raise RuntimeError("no GPU visible to PyTorch (torch.cuda.is_available() is False)")
            return torch.device("cpu")
        best = max(gpus, key=lambda g: (g["compute_units"], g["memory_mb"]))
        return torch.device("cuda", best["index"])
    dev = torch.device(name)
    if dev.type == "cuda" and (not torch.cuda.is_available() or (dev.index or 0) >= torch.cuda.device_count()):
        raise RuntimeError(f"device {name} is not available")
    return dev


def configure_backend(device: torch.device | str) -> dict:
    """Backend switches for `device`; returns what was set. TF32 only on Nvidia GPUs, never on ROCm."""
    device = torch.device(device)
    info: dict[str, Any] = {"device": str(device), "rocm": is_rocm()}
    if device.type != "cuda":
        return info
    torch.cuda.set_device(device)
    if is_rocm():
        # RDNA has no TF32; keep fp32 matmuls exact (hipBLASLt could otherwise pick xf32 paths on some GPUs).
        torch.backends.cuda.matmul.allow_tf32 = False
        torch.backends.cudnn.allow_tf32 = False
        info["tf32"] = False
    else:
        major, _ = torch.cuda.get_device_capability(device)
        tf32 = major >= 8
        torch.backends.cuda.matmul.allow_tf32 = tf32
        torch.backends.cudnn.allow_tf32 = tf32
        info["tf32"] = tf32
    info["bf16"] = bool(torch.cuda.is_bf16_supported())
    return info


def sync(device: torch.device) -> None:
    if device.type == "cuda":
        torch.cuda.synchronize(device)


# ---- synthetic benchmark data -------------------------------------------------------------------

def bench_schema() -> dict:
    """A deckbuilder-sized schema for benchmarks (about 45 entities and 20 actions per decision)."""
    f = lambda name, kind="float", **kw: {"name": name, "kind": kind, **kw}     # noqa: E731
    return {
        "protocol_version": PROTOCOL_VERSION, "game": "bench", "game_version": "1", "capabilities": [],
        "name_lists": {"card": [f"card{i}" for i in range(120)], "monster": [f"m{i}" for i in range(40)],
                       "status": [f"s{i}" for i in range(30)], "relic": [f"r{i}" for i in range(80)],
                       "potion": [f"p{i}" for i in range(20)]},
        "entity_types": [
            {"name": "player", "capacity": 1, "fields": [f("hp"), f("max_hp"), f("block"), f("energy"), f("gold"),
                                                       f("floor"), f("act", "cat", size=4), f("turn")]},
            {"name": "card", "capacity": 48, "names": "card", "fields": [
                f("cost"), f("zone", "cat", size=5), f("upgraded", "bool"), f("damage"), f("block"),
                f("playable", "bool"), f("damage_preview", hint_group="previews"), f("draw_pos", privileged=True)]},
            {"name": "enemy", "capacity": 4, "names": "monster", "fields": [
                f("hp"), f("max_hp"), f("block"), f("intent", "cat", size=8), f("intent_damage"), f("intent_hits")]},
            {"name": "status", "capacity": 16, "names": "status", "fields": [
                f("amount"), f("on_player", "bool"), f("owner", "ref", target="enemy")]},
            {"name": "relic", "capacity": 12, "names": "relic", "fields": [f("counter")]},
            {"name": "potion", "capacity": 3, "names": "potion", "fields": [f("slot", "cat", size=3)]}],
        "action_fields": [f("damage_dealt", hint_group="previews"), f("block_gained", hint_group="previews")],
        "action_types": [
            {"name": "end_turn", "slots": []},
            {"name": "play_card", "slots": [{"name": "card", "target": "card"},
                                            {"name": "target", "target": "enemy", "optional": True}]},
            {"name": "use_potion", "slots": [{"name": "potion", "target": "potion"},
                                             {"name": "target", "target": "enemy", "optional": True}]},
            {"name": "discard_potion", "slots": [{"name": "potion", "target": "potion"}]}],
        "max_actions": 40, "outcome": {"scalars": []}, "settings": []}


BENCH_COUNTS = {"player": (1, 1), "card": (12, 40), "enemy": (1, 3), "status": (0, 10), "relic": (1, 8), "potion": (0, 3)}


def random_packed(spec, n: int, seed: int = 0, counts: dict[str, tuple[int, int]] | None = None,
                  actions: tuple[int, int] = (5, 30)):
    """Random PackedFrames for `spec` (vectorized, for benchmarks; slots may point at missing entities, which
    the batch treats as empty)."""
    from .batch import PackedFrames
    rng = np.random.default_rng(seed)
    counts = counts or {}
    ent_ids, ent_fields, ent_off, cnt = [], [], [], {}
    for e in spec.entities:
        lo, hi = counts.get(e.name, (0, e.capacity))
        c = rng.integers(lo, min(hi, e.capacity) + 1, n)
        cnt[e.name] = c
    for e in spec.entities:
        c = cnt[e.name]
        N = int(c.sum())
        off = np.concatenate([[0], np.cumsum(c)]).astype(np.int64)
        step = np.repeat(np.arange(n), c)
        n_names = len(spec.name_lists[e.names]) if e.names else 1
        ent_ids.append(rng.integers(0, n_names, N).astype(np.int32))
        fl = np.zeros((N, e.n_raw), np.float32)
        for f in e.fields:
            if f.kind == "float":
                fl[:, f.column] = rng.normal(0, 5, N)
            elif f.kind == "bool":
                fl[:, f.column] = rng.integers(0, 2, N)
            elif f.kind == "cat":
                fl[:, f.column] = rng.integers(0, f.size, N)
            else:
                tc = cnt[f.target][step]
                fl[:, f.column] = np.floor(rng.random(N) * (tc + 1)) - 1
        ent_fields.append(fl)
        ent_off.append(off)
    na = rng.integers(actions[0], min(actions[1], spec.max_actions) + 1, n)
    A = int(na.sum())
    step = np.repeat(np.arange(n), na)
    at = rng.integers(0, len(spec.action_types), A).astype(np.int32)
    slots = np.full((A, spec.max_slots), -1, np.int32)
    for a in spec.action_types:
        m = at == a.index
        for s in a.slots:
            tc = cnt[s.target][step[m]]
            slots[m, s.index] = np.floor(rng.random(int(m.sum())) * tc).astype(np.int32) - (tc == 0)
    af = rng.normal(0, 3, (A, spec.n_raw_action_fields)).astype(np.float32)
    return PackedFrames(ent_ids, ent_fields, ent_off, at, np.zeros(A, np.int32), slots, af,
                        np.concatenate([[0], np.cumsum(na)]).astype(np.int64))


def _bench_net(schema_json: dict | None = None, **model_kw):
    from ..config import Config, ModelConfig
    from ..schema import Schema
    from .inputs import InputSpec
    from .net import PolicyValueNet
    schema = Schema.from_json(schema_json or bench_schema())
    spec = InputSpec.build(schema, Config())
    return spec, PolicyValueNet(spec, ModelConfig(**model_kw))


def _ppo_like_loss(net, b, logits, value):
    """Shaped like a PPO loss (log-prob of a chosen action, entropy, value error), for checks and benchmarks."""
    from .net import entropy, log_prob, log_softmax
    lp = log_softmax(logits, b)
    chosen = torch.zeros(b.n_steps, dtype=torch.long, device=lp.device)
    return -log_prob(lp, b, chosen).mean() - 0.01 * entropy(logits, b).mean() + 0.5 * (value - 0.5).pow(2).mean()


# ---- checks -------------------------------------------------------------------------------------

def check_matmul(device: torch.device) -> dict:
    """Prove the GPU does the work: run matmuls there, check against the CPU, time them."""
    out: dict[str, Any] = {}
    a = torch.randn(512, 512)
    b = torch.randn(512, 512)
    ref = a @ b
    ga, gb = a.to(device), b.to(device)
    gc = ga @ gb
    sync(device)
    out["on_device"] = gc.device.type == device.type
    out["max_err_vs_cpu"] = float((gc.cpu() - ref).abs().max())
    if device.type == "cuda":
        out["memory_allocated_mb"] = round(torch.cuda.memory_allocated(device) / 2**20, 1)
    for dt in (torch.float32, torch.bfloat16):
        n = 4096
        x = torch.randn(n, n, device=device, dtype=dt)
        y = torch.randn(n, n, device=device, dtype=dt)
        for _ in range(2):
            x @ y
        sync(device)
        reps = 10 if device.type == "cuda" else 1
        t = time.perf_counter()
        for _ in range(reps):
            x @ y
        sync(device)
        dt_s = (time.perf_counter() - t) / reps
        out[f"tflops_{str(dt).split('.')[-1]}"] = round(2 * n**3 / dt_s / 1e12, 2)
        del x, y
    return out


def check_sdpa(device: torch.device) -> dict:
    """Which SDPA backends run (and agree with math) for fp32/bf16, with and without a key mask."""
    from torch.nn.attention import SDPBackend, sdpa_kernel
    B, H, L, dh = 8, 4, 40, 32
    g = torch.Generator(device="cpu").manual_seed(0)
    q, k, v = (torch.randn(B, H, L, dh, generator=g).to(device) for _ in range(3))
    mask = torch.ones(B, 1, 1, L, dtype=torch.bool)
    mask[:, :, :, 30:] = False
    mask = mask.to(device)
    res: dict[str, Any] = {}
    for be in (SDPBackend.FLASH_ATTENTION, SDPBackend.EFFICIENT_ATTENTION, SDPBackend.CUDNN_ATTENTION, SDPBackend.MATH):
        for dt in (torch.float32, torch.bfloat16):
            for m in (None, mask):
                key = f"{be.name.lower()}/{str(dt).split('.')[-1]}/{'mask' if m is not None else 'nomask'}"
                try:
                    with warnings.catch_warnings():
                        warnings.simplefilter("ignore")
                        with sdpa_kernel([be]):
                            o = F.scaled_dot_product_attention(q.to(dt), k.to(dt), v.to(dt), attn_mask=m)
                        with sdpa_kernel([SDPBackend.MATH]):
                            r = F.scaled_dot_product_attention(q.float(), k.float(), v.float(), attn_mask=m)
                    sync(device)
                    err = float((o.float() - r).abs().max())
                    res[key] = "ok" if err < (2e-2 if dt == torch.bfloat16 else 1e-3) else f"wrong (err {err:.2e})"
                except Exception as ex:
                    res[key] = "unavailable"
                    del ex
    res["masked_fp32_backends"] = [k.split("/")[0] for k, v in res.items() if k.endswith("float32/mask") and v == "ok"]
    return res


def check_net(device: torch.device, n_steps: int = 512) -> dict:
    """Forward + backward of PolicyValueNet on a synthetic batch on `device`, against the CPU."""
    from .batch import to_batch
    spec, net = _bench_net(d_model=64, n_layers=2, n_heads=4)
    packed = random_packed(spec, n_steps, seed=1, counts=BENCH_COUNTS)
    out: dict[str, Any] = {}
    torch.manual_seed(0)
    ref_l, ref_v = net(to_batch(spec, packed, "cpu", attention="padded"))
    net = net.to(device)
    for att in ("grouped", "padded"):
        b = to_batch(spec, packed, device, attention=att)
        logits, value = net(b)
        loss = _ppo_like_loss(net, b, logits, value)
        net.zero_grad()
        loss.backward()
        sync(device)
        finite = all(bool(torch.isfinite(p.grad).all()) for p in net.parameters() if p.grad is not None)
        out[att] = {"logits_err_vs_cpu": float((logits.detach().cpu() - ref_l).abs().max()),
                    "value_err_vs_cpu": float((value.detach().cpu() - ref_v).abs().max()),
                    "grads_finite": finite, "groups": b.stats["groups"],
                    "padding_overhead": round(b.stats["padded_tokens"] / max(b.stats["tokens"], 1), 3)}
    out["ok"] = all(v["grads_finite"] and v["logits_err_vs_cpu"] < 1e-3 for v in out.values() if isinstance(v, dict))
    if device.type == "cuda" and torch.cuda.is_bf16_supported():
        from ..config import ModelConfig
        net.cfg = ModelConfig(**{**net.cfg.__dict__, "bf16": True})
        b = to_batch(spec, packed, device, attention="grouped")
        logits, value = net(b)
        loss = _ppo_like_loss(net, b, logits, value)
        net.zero_grad()
        loss.backward()
        sync(device)
        out["bf16"] = {"logits_err_vs_fp32": float((logits.detach().cpu() - ref_l).abs().max()),
                       "grads_finite": all(bool(torch.isfinite(p.grad).all()) for p in net.parameters() if p.grad is not None)}
    return out


def benchmark(device: torch.device, batch_sizes=(64, 256, 1024, 4096), train_sizes=(1024, 4096),
              seconds: float = 1.5, d_model: int = 128, n_layers: int = 3, attention: str = "grouped") -> dict:
    """Inference rows/s (to_batch + forward, no grad) and train steps/s (forward + backward + Adam)."""
    from ..config import ModelConfig
    from .batch import to_batch
    res: dict[str, Any] = {"model": {"d_model": d_model, "n_layers": n_layers, "attention": attention}}
    spec, net = _bench_net(d_model=d_model, n_layers=n_layers, n_heads=4)
    net = net.to(device)
    big = random_packed(spec, max(*batch_sizes, *train_sizes), seed=3, counts=BENCH_COUNTS)
    from .batch import select
    res["tokens_per_row"] = round(float(1 + big.entity_counts().sum(1).mean()), 1)
    res["actions_per_row"] = round(float(big.action_counts().mean()), 1)
    precisions = [False] + ([True] if device.type == "cuda" and torch.cuda.is_bf16_supported() else [])

    def timed(fn, min_reps=3):
        fn()
        sync(device)
        reps, t0 = 0, time.perf_counter()
        while reps < min_reps or time.perf_counter() - t0 < seconds:
            fn()
            reps += 1
        sync(device)
        return (time.perf_counter() - t0) / reps

    for bf in precisions:
        tag = "bf16" if bf else "fp32"
        net.cfg = ModelConfig(**{**net.cfg.__dict__, "bf16": bf})
        net.eval()
        inf = {}
        for n in batch_sizes:
            p = select(big, np.arange(n))
            t_batch = timed(lambda: to_batch(spec, p, device, attention=attention))
            b = to_batch(spec, p, device, attention=attention)

            def fwd():
                with torch.no_grad():
                    net(b)
            t_fwd = timed(fwd)
            inf[n] = {"rows_per_s": round(n / (t_batch + t_fwd)), "model_rows_per_s": round(n / t_fwd),
                      "to_batch_ms": round(1e3 * t_batch, 2), "forward_ms": round(1e3 * t_fwd, 2)}
        res[f"inference_{tag}"] = inf
        net.train()
        opt = torch.optim.Adam(net.parameters(), lr=1e-4)
        tr = {}
        for n in train_sizes:
            p = select(big, np.arange(n))
            b = to_batch(spec, p, device, attention=attention)

            def step():
                logits, value = net(b)
                loss = _ppo_like_loss(net, b, logits, value)
                opt.zero_grad(set_to_none=True)
                loss.backward()
                torch.nn.utils.clip_grad_norm_(net.parameters(), 1.0)
                opt.step()
            if device.type == "cuda":
                torch.cuda.reset_peak_memory_stats(device)
            t = timed(step)
            tr[n] = {"steps_per_s": round(1 / t, 2), "rows_per_s": round(n / t), "step_ms": round(1e3 * t, 1)}
            if device.type == "cuda":
                tr[n]["peak_memory_mb"] = round(torch.cuda.max_memory_allocated(device) / 2**20)
        res[f"train_{tag}"] = tr
    return res


# ---- subprocess probes (anything that may crash or hang the process) ---------------------------

PROBES = ("matmul", "sdpa", "net", "nested", "compile", "benchmark", "benchmark_quick", "selftest_crash")


def _no_core_dumps() -> None:        # runs in the child before exec
    try:
        import resource
        resource.setrlimit(resource.RLIMIT_CORE, (0, 0))
    except Exception:
        pass


def _probe(kind: str, device: torch.device, timeout: float) -> dict:
    """Run `--probe kind` in a subprocess (own temp working directory, core dumps off, timeout); its last
    JSON line is the result. A crash or timeout becomes {"ok": False, "error": ...}."""
    import shutil
    import tempfile
    cmd = [sys.executable, "-m", "alphaarena.model.device", "--probe", kind, "--device", str(device)]
    env = dict(os.environ, HSA_ENABLE_COREDUMP="0", PYTHONUNBUFFERED="1")
    if kind == "nested":
        env["AA_ALLOW_ROCM_NESTED"] = "1"
    src = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
    env["PYTHONPATH"] = src + (os.pathsep + env["PYTHONPATH"] if env.get("PYTHONPATH") else "")
    work = tempfile.mkdtemp(prefix="aa-check-gpu-")
    t = time.perf_counter()
    try:
        p = subprocess.run(cmd, capture_output=True, text=True, timeout=timeout, env=env, cwd=work,
                           preexec_fn=_no_core_dumps if os.name == "posix" else None)
    except subprocess.TimeoutExpired:
        return {"ok": False, "error": f"timed out after {timeout:.0f}s"}
    finally:
        shutil.rmtree(work, ignore_errors=True)
    lines = [ln for ln in p.stdout.splitlines() if ln.startswith("{")]
    last = json.loads(lines[-1]) if lines else {}
    if p.returncode != 0 or not lines or last.get("stage"):
        tail = [x for x in (p.stderr or p.stdout).strip().splitlines() if "amdgpu.ids" not in x][-2:]
        why = "GPU memory fault / crash" if p.returncode < 0 or "Memory access fault" in p.stderr else f"exit code {p.returncode}"
        out = {"ok": False, "error": f"{why}: {' | '.join(tail)[-300:]}", "seconds": round(time.perf_counter() - t, 1)}
        if last.get("stage"):
            out["reached"] = last["stage"]
        return out
    last["seconds"] = round(time.perf_counter() - t, 1)
    return last


_STAGE = ""


def _stage(name: str) -> None:
    """Mark progress inside a probe: printed at once (survives a crash) and added to an error result."""
    global _STAGE
    _STAGE = name
    print(json.dumps({"ok": False, "stage": name}), flush=True)


def _run_probe(kind: str, device: torch.device) -> dict:
    """The child side of `_probe`."""
    if kind == "matmul":
        return check_matmul(device)
    if kind == "sdpa":
        return check_sdpa(device) if device.type == "cuda" else {}
    if kind == "net":
        return check_net(device)
    if kind == "nested":
        return _probe_nested(device)
    if kind == "compile":
        return _probe_compile(device)
    if kind == "benchmark":
        return benchmark(device)
    if kind == "benchmark_quick":
        return benchmark(device, batch_sizes=(64, 1024), train_sizes=(1024,), seconds=0.5)
    if kind == "selftest_crash":            # tests: a probe that dies like a GPU fault does
        import signal
        _stage("about to crash")
        os.kill(os.getpid(), signal.SIGSEGV)
    raise ValueError(kind)


def _probe_nested(device: torch.device) -> dict:
    """Nested (varlen) attention vs grouped: forward without grad, then forward+backward."""
    from .batch import to_batch
    spec, net = _bench_net(d_model=64, n_layers=2, n_heads=4)
    net = net.to(device)
    packed = random_packed(spec, 512, seed=2, counts=BENCH_COUNTS)
    bg = to_batch(spec, packed, device, attention="grouped")
    bn = to_batch(spec, packed, device, attention="nested")
    if bn.attention != "nested":
        return {"ok": False, "error": f"no varlen attention on {device.type}"}
    out: dict[str, Any] = {}
    _stage("forward without grad")
    with torch.no_grad():
        lg, _ = net(bg)
        ln, _ = net(bn)
    sync(device)
    out["forward_err"] = float((lg - ln).abs().max())
    _stage("forward and backward")
    logits, value = net(bn)
    _ppo_like_loss(net, bn, logits, value).backward()
    sync(device)
    out["backward"] = "ok"
    out["ok"] = out["forward_err"] < 1e-3
    return out


def _probe_compile(device: torch.device) -> dict:
    """compile_parts on the net: compiles, matches eager (outputs and gradients), and how fast a train step is
    compared with eager."""
    from .batch import select, to_batch
    spec, net = _bench_net(d_model=128, n_layers=3, n_heads=4)
    net = net.to(device)
    big = random_packed(spec, 4096, seed=4, counts=BENCH_COUNTS)
    opt = torch.optim.Adam(net.parameters(), lr=1e-4)

    def grads(b):
        net.zero_grad(set_to_none=True)
        logits, value = net(b)
        _ppo_like_loss(net, b, logits, value).backward()
        return [p.grad.detach().clone() for p in net.parameters() if p.grad is not None]

    def step(b):
        logits, value = net(b)
        loss = _ppo_like_loss(net, b, logits, value)
        opt.zero_grad(set_to_none=True)
        loss.backward()
        opt.step()
        return loss

    def bench(b, reps=10):
        step(b)
        sync(device)
        t = time.perf_counter()
        for _ in range(reps):
            step(b)
        sync(device)
        return (time.perf_counter() - t) / reps

    b = to_batch(spec, select(big, np.arange(2048)), device)
    eager = bench(b)
    g_eager = grads(b)                          # same weights as the compiled gradients below
    t0 = time.perf_counter()
    _stage("compiling")
    with warnings.catch_warnings(record=True) as w:
        warnings.simplefilter("always")
        net.compile_parts()
        net.eval()
        with torch.no_grad():
            net(b)                              # first call: compile + check against eager
        net.train()
        _stage("compiled backward")
        g_comp = grads(b) if net.compiled else g_eager
        for n in (1000, 1500, 2048):            # other sizes must not recompile forever
            step(to_batch(spec, select(big, np.arange(n)), device))
        sync(device)
    compile_s = time.perf_counter() - t0
    fallback = [str(x.message)[:200] for x in w if str(x.message).startswith(("torch.compile failed", "torch.compile output"))]
    finite = all(bool(torch.isfinite(g).all()) for g in g_comp)
    grad_err = max(float(((a - c).abs().max() / (a.abs().max() + 1e-6))) for a, c in zip(g_eager, g_comp))
    compiled = net.compiled
    t = bench(b) if compiled else None
    return {"ok": compiled and not fallback and finite and grad_err < 1e-2, "compiled": compiled, "fallback": fallback,
            "grads_finite": finite, "grad_rel_err": grad_err, "compile_seconds": round(compile_s, 1),
            "train_step_ms_eager": round(1e3 * eager, 1), "train_step_ms_compiled": round(1e3 * t, 1) if t else None,
            "speedup": round(eager / t, 2) if t else None}


# ---- check-gpu ----------------------------------------------------------------------------------

def _versions() -> dict:
    return {"python": platform.python_version(), "torch": torch.__version__, "hip": torch.version.hip,
            "cuda": torch.version.cuda, "numpy": np.__version__,
            "triton": _try(lambda: __import__("triton").__version__)}


def _try(fn, default=None):
    try:
        return fn()
    except Exception:
        return default


def run_checks(device_name: str = "auto", quick: bool = False, compile_check: bool = True,
               nested_check: bool = True, compile_timeout: float = 600, log=print) -> dict:
    report: dict[str, Any] = {"versions": _versions(), "gpus": gpu_list()}
    device = pick_device(device_name)
    report["device"] = str(device)
    report["backend"] = configure_backend(device)
    if device.type == "cuda":
        report["device_name"] = torch.cuda.get_device_name(device)
    log(f"device: {device} {report.get('device_name', '')}  torch {torch.__version__}  "
        f"{'HIP ' + str(torch.version.hip) if is_rocm() else 'CUDA ' + str(torch.version.cuda)}")
    plan = [("matmul", 300), ("net", 600)]
    if device.type == "cuda":
        plan.insert(1, ("sdpa", 300))
        if nested_check:
            plan.append(("nested", 300))
    if compile_check:
        plan.append(("compile", compile_timeout))
    plan.append(("benchmark_quick" if quick else "benchmark", 1200))
    for kind, timeout in plan:
        log(f"checking {kind} (subprocess) ...")
        report[kind.replace("_quick", "")] = _probe(kind, device, timeout)
    report["ok"] = bool(device.type == "cuda" and report.get("matmul", {}).get("on_device") and report.get("net", {}).get("ok"))
    return report


def summary(report: dict) -> str:
    L = []
    v = report["versions"]
    L.append(f"torch {v['torch']} ({'HIP ' + str(v['hip']) if v['hip'] else 'CUDA ' + str(v['cuda'])}), python {v['python']}")
    for g in report.get("gpus", []):
        L.append(f"  gpu {g['index']}: {g['name']} {g['arch']} {g['memory_mb']} MB, {g['compute_units']} CUs")
    L.append(f"device: {report['device']} {report.get('device_name', '')}  tf32={report['backend'].get('tf32')} "
             f"bf16={report['backend'].get('bf16')}")
    m = report.get("matmul", {})
    if "error" in m:
        L.append(f"matmul: FAILED {m['error']}")
    else:
        L.append(f"matmul: on {report['device']}={m.get('on_device')}  err vs cpu {m.get('max_err_vs_cpu', 0):.1e}  "
                 f"{m.get('tflops_float32')} TFLOPS fp32, {m.get('tflops_bfloat16')} TFLOPS bf16")
    s = report.get("sdpa", {})
    if s:
        ok = sorted({k for k, x in s.items() if x == "ok"})
        L.append("sdpa ok: " + ", ".join(ok))
    n = report.get("net", {})
    if "error" in n:
        L.append(f"net: FAILED {n['error']}")
    else:
        for att in ("grouped", "padded"):
            if att in n:
                x = n[att]
                L.append(f"net {att}: logits err vs cpu {x['logits_err_vs_cpu']:.1e}, grads finite {x['grads_finite']}, "
                         f"{x['groups']} groups, padded/real tokens {x['padding_overhead']}")
        if "bf16" in n:
            L.append(f"net bf16: logits err vs fp32 {n['bf16']['logits_err_vs_fp32']:.1e}, grads finite {n['bf16']['grads_finite']}")
    if "nested" in report:
        x = report["nested"]
        where = f" during {x['reached']}" if x.get("reached") else ""
        L.append("nested attention: " + ("ok" if x.get("ok") else f"NOT usable{where} ({x.get('error', x)})"))
    if "compile" in report:
        x = report["compile"]
        if x.get("ok"):
            L.append(f"torch.compile: ok, compile {x['compile_seconds']}s, train step {x['train_step_ms_eager']} ms eager -> "
                     f"{x['train_step_ms_compiled']} ms compiled (x{x['speedup']})")
        else:
            L.append(f"torch.compile: NOT usable ({x.get('error') or x.get('fallback')})")
    b = report.get("benchmark", {})
    if "error" in b:
        L.append(f"benchmark: FAILED {b['error']}")
    elif b:
        L.append(f"benchmark (d_model {b['model']['d_model']}, {b['model']['n_layers']} layers, {b['tokens_per_row']} tokens and "
                 f"{b['actions_per_row']} actions per row):")
        for tag in ("fp32", "bf16"):
            if f"inference_{tag}" in b:
                L.append(f"  inference {tag}: " + ", ".join(f"{n}: {x['rows_per_s']}/s ({x['model_rows_per_s']}/s model)"
                                                           for n, x in b[f"inference_{tag}"].items()))
            if f"train_{tag}" in b:
                L.append(f"  train {tag}: " + ", ".join(f"{n} rows: {x['steps_per_s']} steps/s ({x['rows_per_s']} rows/s"
                                                       + (f", {x['peak_memory_mb']} MB" if 'peak_memory_mb' in x else "") + ")"
                                                       for n, x in b[f"train_{tag}"].items()))
    L.append("RESULT: " + ("GPU OK" if report.get("ok") else "GPU NOT USED / FAILED"))
    return "\n".join(L)


def main(argv: list[str] | None = None) -> int:
    """`alphaarena check-gpu`. Returns 0 if the GPU is used and the network runs on it correctly."""
    ap = argparse.ArgumentParser(prog="alphaarena check-gpu", description="Check the GPU stack and benchmark the model.")
    ap.add_argument("--device", default="auto", help="auto | cuda | cuda:N | cpu")
    ap.add_argument("--json", dest="json_out", metavar="OUT", help="write the full report as JSON")
    ap.add_argument("--quick", action="store_true", help="shorter benchmark")
    ap.add_argument("--no-compile", action="store_true", help="skip the torch.compile probe")
    ap.add_argument("--no-nested", action="store_true", help="skip the nested-attention probe")
    ap.add_argument("--compile-timeout", type=float, default=600)
    ap.add_argument("--probe", choices=PROBES, help=argparse.SUPPRESS)
    args = ap.parse_args(argv)
    if args.probe:
        device = pick_device(args.device)
        configure_backend(device)
        warnings.simplefilter("ignore")
        try:
            res = _run_probe(args.probe, device)
        except Exception as ex:
            res = {"ok": False, "error": f"{type(ex).__name__}: {str(ex).splitlines()[0][:300]}"}
            if _STAGE:
                res["reached"] = _STAGE
        print(json.dumps(res, default=str), flush=True)
        return 0
    with warnings.catch_warnings():
        warnings.simplefilter("ignore", UserWarning)
        report = run_checks(args.device, quick=args.quick, compile_check=not args.no_compile,
                            nested_check=not args.no_nested, compile_timeout=args.compile_timeout,
                            log=lambda s: print(s, file=sys.stderr, flush=True))
    print(summary(report))
    if args.json_out:
        os.makedirs(os.path.dirname(os.path.abspath(args.json_out)), exist_ok=True)
        with open(args.json_out, "w") as f:
            json.dump(report, f, indent=1, default=str)
    return 0 if report["ok"] else 1


if __name__ == "__main__":
    with contextlib.suppress(KeyboardInterrupt):
        sys.exit(main())
