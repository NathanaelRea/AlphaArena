"""Device choice, backend switches, GPU parity (skipped without a GPU) and check-gpu's subprocess probes."""
import os
import warnings

import numpy as np
import pytest
import torch

from alphaarena.config import ModelConfig
from alphaarena.model import device as dv
from alphaarena.model import net as netmod
from alphaarena.model.batch import nested_supported, pack_rows, to_batch
from alphaarena.model.inputs import InputSpec
from alphaarena.model.net import PolicyValueNet, entropy, log_softmax
from alphaarena.schema import Schema
from synth import random_buffers, rich_schema

GPU = torch.cuda.is_available()
ROCM = torch.version.hip is not None
gpu = pytest.mark.skipif(not GPU, reason="no GPU")
SMALL = ModelConfig(d_model=32, n_layers=2, n_heads=4, head_hidden=64, cat_dim=8)


def setup(n=300, seed=0, model=SMALL):
    s = Schema.from_json(rich_schema())
    spec = InputSpec.build(s)
    torch.manual_seed(seed)
    return spec, PolicyValueNet(spec, model), pack_rows(spec, random_buffers(s, n, seed=seed), range(n))


def loss_of(net, b):
    logits, value = net(b)
    return -log_softmax(logits, b).mean() - 0.01 * entropy(logits, b).mean() + value.pow(2).mean()


def test_pick_device_cpu_and_auto():
    assert dv.pick_device("cpu") == torch.device("cpu")
    d = dv.pick_device("auto")
    if GPU:
        best = max(dv.gpu_list(), key=lambda g: g["compute_units"])
        assert d == torch.device("cuda", best["index"])
    else:
        assert d.type == "cpu"
        with pytest.raises(RuntimeError):
            dv.pick_device("cuda")


def test_auto_attention_never_nested_off_cuda():
    spec, net, p = setup(20)
    assert net.attention_layout() == "grouped"
    assert to_batch(spec, p, "cpu", attention="nested").attention == "grouped"
    if GPU and ROCM:
        assert not nested_supported("cuda") or os.environ.get("AA_ALLOW_ROCM_NESTED") == "1"


def test_compile_failure_falls_back_to_eager(monkeypatch):
    spec, net, p = setup(30)
    b = to_batch(spec, p)
    with torch.no_grad():
        ref = net(b)

    def broken(name, fn):
        raise RuntimeError("no compiler here")
    monkeypatch.setattr(netmod, "_compiled", broken)
    net.compile_parts()
    with warnings.catch_warnings(record=True) as w:
        warnings.simplefilter("always")
        with torch.no_grad():
            out = net(b)
    assert not net.compiled and any("torch.compile failed" in str(x.message) for x in w)
    assert all(torch.equal(x, y) for x, y in zip(ref, out))


def test_probe_subprocess_reports_crashes_without_core_files(tmp_path, monkeypatch):
    monkeypatch.chdir(tmp_path)
    res = dv._probe("selftest_crash", torch.device("cpu"), timeout=120)
    assert res["ok"] is False and "crash" in res["error"] and res["reached"] == "about to crash"
    assert not [f for f in os.listdir(tmp_path) if f.startswith(("core", "gpucore"))]
    assert dv._probe("sdpa", torch.device("cpu"), timeout=120)["seconds"] > 0


def test_summary_formats_a_report():
    report = {"versions": dv._versions(), "gpus": [], "device": "cpu", "backend": {"tf32": None, "bf16": None},
              "matmul": {"on_device": True, "max_err_vs_cpu": 0.0, "tflops_float32": 1.0, "tflops_bfloat16": 0.5},
              "compile": {"ok": False, "error": "timed out after 600s"}, "nested": {"ok": False, "error": "GPU memory fault / crash"},
              "ok": False}
    text = dv.summary(report)
    assert "torch.compile: NOT usable (timed out" in text and "nested attention: NOT usable" in text


@gpu
def test_configure_backend_tf32_only_on_nvidia():
    info = dv.configure_backend(dv.pick_device("auto"))
    if ROCM:
        assert info["tf32"] is False and not torch.backends.cuda.matmul.allow_tf32


@gpu
@pytest.mark.parametrize("attention", ["grouped", "padded"])
def test_gpu_forward_backward_matches_cpu(attention):
    dev = dv.pick_device("cuda")
    dv.configure_backend(dev)
    spec, net, p = setup(400)
    cpu_loss = loss_of(net, to_batch(spec, p, attention=attention))
    cpu_loss.backward()
    cpu_grads = {k: v.grad.clone() for k, v in net.named_parameters() if v.grad is not None}
    net.zero_grad()
    net = net.to(dev)
    b = to_batch(spec, p, dev, attention=attention)
    assert b.tok_step.device.type == "cuda"
    gpu_loss = loss_of(net, b)
    gpu_loss.backward()
    assert abs(gpu_loss.item() - cpu_loss.item()) < 1e-4
    for k, g in cpu_grads.items():
        gg = dict(net.named_parameters())[k].grad.cpu()
        assert torch.allclose(gg, g, atol=1e-4, rtol=1e-3), k


@gpu
def test_gpu_bf16_autocast():
    dev = dv.pick_device("cuda")
    if not torch.cuda.is_bf16_supported():
        pytest.skip("no bf16")
    spec, net, p = setup(300, model=ModelConfig(**{**SMALL.__dict__, "bf16": True}))
    with torch.no_grad():
        ref_l, ref_v = PolicyValueNet.forward(net, to_batch(spec, p))      # CPU: autocast is off
    net = net.to(dev)
    b = to_batch(spec, p, dev)
    logits, value = net(b)
    assert logits.dtype == torch.float32 and torch.isfinite(logits).all()
    assert (logits.detach().cpu() - ref_l).abs().max() < 0.05 and (value.detach().cpu() - ref_v).abs().max() < 0.05
    loss_of(net, b).backward()
    assert all(torch.isfinite(x.grad).all() for x in net.parameters() if x.grad is not None)


@gpu
@pytest.mark.skipif(ROCM, reason="varlen attention faults the GPU on ROCm; check-gpu probes it in a subprocess")
def test_gpu_nested_matches_grouped():
    dev = dv.pick_device("cuda")
    spec, net, p = setup(400)
    net = net.to(dev)
    lg, vg = net(to_batch(spec, p, dev, attention="grouped"))
    bn = to_batch(spec, p, dev, attention="nested")
    ln, vn = net(bn)
    assert bn.attention == "nested" and torch.allclose(lg, ln, atol=1e-4) and torch.allclose(vg, vn, atol=1e-4)
    loss_of(net, bn).backward()


def test_random_packed_feeds_the_net():
    spec, net = dv._bench_net(d_model=32, n_layers=1, n_heads=4, head_hidden=32)
    p = dv.random_packed(spec, 64, seed=0, counts=dv.BENCH_COUNTS)
    with torch.no_grad():
        logits, value = net(to_batch(spec, p))
    assert logits.shape == (int(p.act_off[-1]),) and value.shape == (64,)
    assert np.isfinite(logits.numpy()).all()
