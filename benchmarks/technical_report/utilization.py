#!/usr/bin/env python3
"""CPU and GPU use while training: run `alphaarena train` for a few updates and sample how busy
the machine is.

    python3 benchmarks/technical_report/utilization.py --game hextrade --setup gpu --updates 2 --out util.jsonl

Run from the repository root on an otherwise idle machine. Every `--interval` seconds it records
the busy share of all logical CPUs (from /proc/stat), the GPU's busy percent and its used memory
(amdgpu sysfs, `--card`). Setups: `cpu` (each config's devices, which is the CPU), `split`
(`train.device=gpu`) and `gpu` (`train.device=gpu`, `train.actor_device=gpu`). Background
evaluation is off.

Appends one JSON row per run: the samples, their means, the GPU's busy percent and memory before
the run, and per update the timings of metrics.jsonl with `end_t`, the update's end on the
samples' clock, so collection and learning can be told apart.
"""
import argparse
import json
import subprocess
import sys
import tempfile
import time
from pathlib import Path

SETUPS = {"cpu": [], "split": ["train.device=gpu"], "gpu": ["train.device=gpu", "train.actor_device=gpu"]}
FIELDS = ("version", "elapsed_s", "env_steps", "t_collect", "t_ppo", "t_publish", "steps_per_s", "actor_timing", "ppo_timing")


def cpu_times() -> tuple[int, int]:
    with open("/proc/stat") as f:
        values = [int(x) for x in f.readline().split()[1:]]
    return sum(values), values[3] + values[4]  # all, idle + iowait


def read(path: Path) -> int:
    try:
        return int(path.read_text().strip())
    except (OSError, ValueError):
        return 0


def main() -> int:
    p = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    p.add_argument("--bin", default="target/release/alphaarena")
    p.add_argument("--game", required=True)
    p.add_argument("--setup", choices=sorted(SETUPS), default="cpu")
    p.add_argument("--updates", type=int, default=2)
    p.add_argument("--interval", type=float, default=0.25, help="seconds between samples")
    p.add_argument("--card", default="/sys/class/drm/card1/device", help="the GPU's sysfs device directory")
    p.add_argument("--set", action="append", default=[], metavar="KEY=VALUE")
    p.add_argument("--out", required=True)
    a = p.parse_args()
    card = Path(a.card)
    run = Path(tempfile.mkdtemp(prefix=f"utilization-{a.game}-{a.setup}-")) / "run"
    sets = ["train.time_limit_minutes=0", f"train.total_updates={a.updates}", "eval.background=false", *SETUPS[a.setup], *a.set]
    argv = [a.bin, "train", f"configs/{a.game}.toml", "--run-dir", str(run)]
    for item in sets:
        argv += ["--set", item]
    vram_base = read(card / "mem_info_vram_used") >> 20
    gpu_idle = []
    for _ in range(8):
        gpu_idle.append(read(card / "gpu_busy_percent"))
        time.sleep(0.1)
    samples = []
    t0 = time.time()
    total0, idle0 = cpu_times()
    proc = subprocess.Popen(argv, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, text=True)
    while proc.poll() is None:
        time.sleep(a.interval)
        total, idle = cpu_times()
        busy = 1.0 - (idle - idle0) / max(1, total - total0)
        total0, idle0 = total, idle
        samples.append({"t": round(time.time() - t0, 2), "cpu": round(100 * busy, 1), "gpu": read(card / "gpu_busy_percent"),
                        "vram_mb": read(card / "mem_info_vram_used") >> 20})
    err = proc.stderr.read() if proc.stderr else ""
    updates = []
    if (run / "metrics.jsonl").exists():
        with open(run / "metrics.jsonl") as f:
            for m in map(json.loads, f):
                updates.append({**{k: m.get(k) for k in FIELDS}, "end_t": round(m["time"] - t0, 3)})

    def mean(xs):
        return round(sum(xs) / len(xs), 1) if xs else None

    row = {"game": a.game, "setup": a.setup, "updates": a.updates, "sets": sets, "rc": proc.returncode,
           "wall_s": round(time.time() - t0, 1), "cpu_mean": mean([s["cpu"] for s in samples]),
           "gpu_mean": mean([s["gpu"] for s in samples]), "gpu_idle_mean": mean(gpu_idle),
           "vram_base_mb": vram_base, "vram_max_mb": max((s["vram_mb"] for s in samples), default=None),
           "per_update": updates, "samples": samples, "stderr_tail": err[-400:] if proc.returncode else ""}
    with open(a.out, "a") as f:
        f.write(json.dumps(row) + "\n")
    print(json.dumps({k: v for k, v in row.items() if k not in ("samples", "per_update")}))
    return proc.returncode


if __name__ == "__main__":
    sys.exit(main())
