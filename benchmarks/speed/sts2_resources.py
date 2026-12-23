"""Sample a live STS2 harness process group on Linux without stopping its processes."""

from __future__ import annotations

import argparse
import json
import os
import statistics
import time
from collections import Counter, defaultdict
from pathlib import Path

if __package__:
    from .sts2_harness import _find_drm_card
else:
    from sts2_harness import _find_drm_card

PROC = Path("/proc")


def process_stat(line: str):
    # comm can contain spaces and parentheses. The remaining fields start at state (3).
    name, rest = line.rsplit(")", 1)
    parts = rest.split()
    return (
        name.split("(", 1)[1],
        int(parts[2]),  # pgrp
        int(parts[19]),  # starttime protects against PID reuse
        int(parts[11]) + int(parts[12]),  # utime + stime, excludes children
    )


def workers(leader: int):
    roles = {
        "dotnet": "games",
        "exe": "actors",
        "python3": "adapters",
        "python": "adapters",
    }
    group = {}
    for pid in PROC.glob("[0-9]*"):
        try:
            name, pgid, start, ticks = process_stat(
                (pid / "stat").read_text(errors="replace")
            )
        except OSError:
            continue
        if pgid != leader:
            continue
        role = "learner" if int(pid.name) == leader else roles.get(name, name)
        group[pid] = (role, start, ticks)
    if PROC / str(leader) not in group:
        raise ValueError("Use the learner PID of a running sts2_harness.py trial")
    return group


def snapshot():
    ticks = list(map(int, (PROC / "stat").read_text().splitlines()[0].split()[1:9]))
    totals = {}
    for resource in ("cpu", "memory", "io"):
        path = PROC / "pressure" / resource
        if path.is_file():
            for line in path.read_text().splitlines():
                totals[resource + "_" + line.split()[0]] = int(line.split("total=")[1])
    vm = {
        k: int(v)
        for k, v in (
            line.split() for line in (PROC / "vmstat").read_text().splitlines()
        )
        if k in ("pswpin", "pswpout", "oom_kill", "pgscan_direct")
    }
    return ticks, totals, vm


def sensors(device: Path | None):
    for line in (PROC / "meminfo").read_text().splitlines():
        if line.startswith("MemAvailable:"):
            yield "mem_available_mib", int(line.split()[1]) / 1024
    if device is not None:
        for field, name, divisor in (
            ("gpu_busy_percent", "gpu_busy_pct", 1),
            ("mem_busy_percent", "gpu_mem_busy_pct", 1),
            ("mem_info_vram_used", "vram_used_mib", 1024**2),
        ):
            try:
                yield name, int((device / field).read_text()) / divisor
            except (OSError, ValueError):
                continue


def measure(pid: int, seconds: int):
    if seconds <= 0:
        raise ValueError("Choose a positive sample duration")
    device = _find_drm_card()
    samples = defaultdict(list)
    before, pressure, vm = snapshot()
    initial = workers(pid)
    start = time.monotonic()
    for _ in range(4 * seconds):
        for key, value in sensors(device):
            samples[key].append(value)
        time.sleep(0.25)
    final = workers(pid)
    elapsed = time.monotonic() - start
    after, pressure_end, vm_end = snapshot()
    if initial.keys() != final.keys() or any(
        initial[p][:2] != final[p][:2] for p in initial
    ):
        raise ValueError(
            "Workers changed during sampling. Use a stable training interval."
        )
    cpu = Counter()
    memory = Counter()
    for p, (role, _, ticks) in final.items():
        cpu[role] += ticks - initial[p][2]
        # Proportional set size counts a process's share of shared mappings.
        lines = (p / "smaps_rollup").read_text().splitlines()
        pss = next((int(s.split()[1]) for s in lines if s.startswith("Pss:")), None)
        if pss is None:
            raise ValueError(
                "Process memory unavailable. Check that training is active."
            )
        memory[role] += pss
    total = sum(after) - sum(before)
    idle = sum(after[3:5]) - sum(before[3:5])
    return {
        "seconds": round(elapsed, 3),
        "processes": dict(Counter(v[0] for v in final.values())),
        "cpu_busy_pct": round(100 * (total - idle) / total, 2),
        "logical_cpus": {
            k: round(v / os.sysconf("SC_CLK_TCK") / elapsed, 3) for k, v in cpu.items()
        },
        "pss_mib": {k: round(v / 1024, 1) for k, v in memory.items()},
        "pressure_pct": {
            k: round((pressure_end[k] - v) / elapsed / 1e4, 3)
            for k, v in pressure.items()
        },
        "vm_delta": {k: vm_end[k] - v for k, v in vm.items()},
        "sensors": {
            k: {
                "min": round(min(v), 2),
                "mean": round(statistics.mean(v), 2),
                "max": round(max(v), 2),
            }
            for k, v in samples.items()
        },
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("pid", type=int, help="PID of the harness-launched learner")
    parser.add_argument("--seconds", type=int, default=24)
    args = parser.parse_args()
    try:
        print(json.dumps(measure(args.pid, args.seconds), indent=2))
    except (OSError, ValueError) as error:
        parser.error(str(error))


if __name__ == "__main__":
    main()
