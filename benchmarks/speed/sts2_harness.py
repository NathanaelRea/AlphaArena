"""Automated throughput comparison and quality validation harness for AlphaArena training.

Supports:
- Analyzing and validating existing run directories (e.g. runs/sts2-pilot/gpu-review/quiet)
- Executing configurable AlphaArena binary/command variants with flock GPU serialization,
  VRAM/RAM headroom guards, hard process-group timeouts, and ROCm/KFD contention monitoring
- Comparing wall time, warm trained decisions/s, rejected/stale steps, phase costs (including
  overlapped/async actor-learner timing), learning health metrics, and checkpoint parity.

Usage examples:
  .venv/bin/python benchmarks/speed/sts2_harness.py validate-quiet
  .venv/bin/python benchmarks/speed/sts2_harness.py analyze runs/sts2-pilot/gpu-review/quiet/base12b runs/sts2-pilot/gpu-review/quiet/combined24 --baseline base12b
  .venv/bin/python benchmarks/speed/sts2_harness.py run --spec benchmarks/speed/sts2_grouped_sweep.toml --out-dir runs/sts2-speed --baseline bf16
"""

from __future__ import annotations

import argparse
import fcntl
import hashlib
import json
import math
import os
import re
import signal
import statistics
import struct
import subprocess
import sys
import threading
import time
import tomllib
from contextlib import contextmanager
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any

REPO_ROOT = Path(__file__).resolve().parents[2]
DEFAULT_LOCK_PATH = "/tmp/aa-9070.lock"
DEFAULT_QUIET_DIR = REPO_ROOT / "runs/sts2-pilot/gpu-review/quiet"
DEFAULT_TIMEOUT_S = 60.0
DEFAULT_MIN_FREE_VRAM_BYTES = 3_100_000_000
DEFAULT_MIN_AVAIL_RAM_KB = 7_750_000

OVERLAP_OPTIONAL_KEYS = (
    "t_wait",
    "t_collect_wait",
    "collect_wait_s",
    "t_overlap",
    "overlap_s",
    "queue_wait_s",
    "async_wait_s",
    "pipeline_wait_s",
    "queue_depth",
    "actor_version_lag",
    "policy_lag",
)

FRAMES_RE = re.compile(
    r"frames\s+(\d+)\s+avg tokens\s+([0-9.eE+-]+)\s+max tokens\s+(\d+)"
)


def default_sts2_env(repo_root: Path = REPO_ROOT) -> dict[str, str]:
    """Safe, reproducible environment defaults for STS2 GPU timing runs."""
    return {
        "DOTNET_TieredCompilation": "0",
        "DOTNET_ROOT": str(repo_root / "runs/sts2-pilot/sdk"),
        "OPENBLAS_NUM_THREADS": "1",
        "OMP_NUM_THREADS": "1",
        "MODULAR_DEVICE_CONTEXT_MEMORY_MANAGER_SIZE": "1711276032",
        "MODULAR_DEVICE_CONTEXT_HOST_MEMORY_MANAGER_SIZE": "427819008",
    }


def _is_finite_number(val: Any) -> bool:
    if isinstance(val, bool):
        return True
    if isinstance(val, (int, float)):
        return math.isfinite(val)
    return True


def _check_finite_recursive(obj: Any, prefix: str = "") -> list[str]:
    bad: list[str] = []
    if isinstance(obj, dict):
        for k, v in obj.items():
            bad.extend(
                _check_finite_recursive(v, f"{prefix}.{k}" if prefix else str(k))
            )
    elif isinstance(obj, list):
        for i, v in enumerate(obj):
            bad.extend(_check_finite_recursive(v, f"{prefix}[{i}]"))
    elif isinstance(obj, float) and not math.isfinite(obj):
        bad.append(f"{prefix}={obj}")
    return bad


def _safe_div(num: float, den: float) -> float | None:
    if den is None or den <= 0 or not math.isfinite(num) or not math.isfinite(den):
        return None
    return num / den


def _round_opt(val: float | None, digits: int = 4) -> float | None:
    if val is None or not math.isfinite(val):
        return None
    return round(val, digits)


def _find_drm_card() -> Path | None:
    for candidate in (
        Path("/sys/class/drm/card1/device"),
        Path("/sys/class/drm/card0/device"),
    ):
        if (candidate / "mem_info_vram_total").is_file():
            return candidate
    drm = Path("/sys/class/drm")
    if drm.is_dir():
        for card in sorted(drm.glob("card*/device")):
            if (card / "mem_info_vram_total").is_file():
                return card
    return None


def check_system_headroom(
    min_free_vram_bytes: int = DEFAULT_MIN_FREE_VRAM_BYTES,
    min_avail_ram_kb: int = DEFAULT_MIN_AVAIL_RAM_KB,
) -> dict[str, Any]:
    """Check GPU VRAM and host RAM headroom before launching a GPU training job."""
    info: dict[str, Any] = {
        "ok": True,
        "free_vram_bytes": None,
        "used_vram_bytes": None,
        "total_vram_bytes": None,
        "avail_ram_kb": None,
        "reasons": [],
    }
    card = _find_drm_card()
    if card is not None:
        try:
            total = int((card / "mem_info_vram_total").read_text().strip())
            used = int((card / "mem_info_vram_used").read_text().strip())
            free = total - used
            info["total_vram_bytes"] = total
            info["used_vram_bytes"] = used
            info["free_vram_bytes"] = free
            if free < min_free_vram_bytes:
                info["ok"] = False
                info["reasons"].append(
                    f"low VRAM headroom: {free / 1e9:.2f} GB free < {min_free_vram_bytes / 1e9:.2f} GB"
                )
        except OSError as exc:
            info["reasons"].append(f"could not read VRAM sysfs: {exc}")

    meminfo = Path("/proc/meminfo")
    if meminfo.is_file():
        try:
            for line in meminfo.read_text().splitlines():
                if line.startswith("MemAvailable:"):
                    avail_kb = int(line.split()[1])
                    info["avail_ram_kb"] = avail_kb
                    if avail_kb < min_avail_ram_kb:
                        info["ok"] = False
                        info["reasons"].append(
                            f"low RAM headroom: {avail_kb / 1e6:.2f} GB avail < {min_avail_ram_kb / 1e6:.2f} GB"
                        )
                    break
        except OSError as exc:
            info["reasons"].append(f"could not read /proc/meminfo: {exc}")
    return info


class GpuMonitor:
    """Lightweight ROCm/KFD sampler that flags concurrent GPU processes."""

    def __init__(
        self,
        allowed_comms: set[str] | None = None,
        interval_s: float = 0.3,
    ):
        self.card = _find_drm_card()
        self.kfd_proc = Path("/sys/class/kfd/kfd/proc")
        self.allowed_comms = allowed_comms or set()
        self.allowed_pgid: int | None = None
        self.interval_s = interval_s
        self.samples: list[dict[str, Any]] = []
        self._stop = threading.Event()
        self._thread: threading.Thread | None = None

    def _sample_once(self) -> dict[str, Any]:
        procs: list[dict[str, Any]] = []
        if self.kfd_proc.is_dir():
            for entry in self.kfd_proc.iterdir():
                try:
                    pid = int(entry.name)
                    comm = Path("/proc", entry.name, "comm").read_text().strip()
                    try:
                        pgid = os.getpgid(pid)
                    except OSError:
                        pgid = None
                    procs.append({"pid": pid, "pgid": pgid, "comm": comm})
                except (
                    FileNotFoundError,
                    ProcessLookupError,
                    PermissionError,
                    ValueError,
                ):
                    pass
        busy = None
        vram_used = None
        if self.card is not None:
            try:
                busy = int((self.card / "gpu_busy_percent").read_text().strip())
                vram_used = int((self.card / "mem_info_vram_used").read_text().strip())
            except (OSError, ValueError):
                pass
        return {
            "t": time.time(),
            "gpu_busy_percent": busy,
            "vram_used_bytes": vram_used,
            "kfd_procs": sorted(procs, key=lambda x: (x["comm"], x["pid"])),
        }

    def _loop(self) -> None:
        while not self._stop.is_set():
            self.samples.append(self._sample_once())
            self._stop.wait(self.interval_s)

    def start(self) -> None:
        self.samples.append(self._sample_once())
        self._thread = threading.Thread(target=self._loop, daemon=True)
        self._thread.start()

    def stop(
        self,
        allowed_pids: set[int] | None = None,
        allowed_pgid: int | None = None,
    ) -> dict[str, Any]:
        self._stop.set()
        if self._thread is not None:
            self._thread.join(timeout=2.0)
        self.samples.append(self._sample_once())
        allowed_pids = allowed_pids or set()
        pgid_target = allowed_pgid if allowed_pgid is not None else self.allowed_pgid
        busy_vals = [
            s["gpu_busy_percent"]
            for s in self.samples
            if s["gpu_busy_percent"] is not None
        ]
        vram_vals = [
            s["vram_used_bytes"]
            for s in self.samples
            if s["vram_used_bytes"] is not None
        ]
        observed_comms: set[str] = set()
        foreign_comms: set[str] = set()
        for s in self.samples:
            for p in s["kfd_procs"]:
                observed_comms.add(p["comm"])
                in_session = (
                    pgid_target is not None and p.get("pgid") == pgid_target
                ) or p["pid"] in allowed_pids
                if not in_session and (
                    not self.allowed_comms or p["comm"] not in self.allowed_comms
                ):
                    foreign_comms.add(p["comm"])
        return {
            "sample_count": len(self.samples),
            "gpu_busy_median": statistics.median(busy_vals) if busy_vals else None,
            "gpu_busy_mean": round(statistics.mean(busy_vals), 2)
            if busy_vals
            else None,
            "gpu_busy_max": max(busy_vals) if busy_vals else None,
            "vram_used_peak_mb": round(max(vram_vals) / (1024 * 1024), 1)
            if vram_vals
            else None,
            "observed_kfd_comms": sorted(observed_comms),
            "foreign_kfd_comms": sorted(foreign_comms),
            "contention_detected": bool(foreign_comms),
        }


def parse_checkpoint_params(path: Path) -> dict[str, Any]:
    """Read an AlphaArena native .aa checkpoint and summarize parameter finiteness and digest."""
    if not path.is_file():
        return {"present": False, "path": str(path)}
    import numpy as np

    try:
        with path.open("rb") as f:

            def read_u64() -> int:
                raw = f.read(8)
                if len(raw) != 8:
                    raise ValueError("unexpected EOF reading u64")
                return struct.unpack("<Q", raw)[0]

            def read_bytes() -> bytes:
                n = read_u64()
                raw = f.read(n)
                if len(raw) != n:
                    raise ValueError("unexpected EOF reading byte block")
                return raw

            magic = read_bytes()
            if magic != b"AlphaArena Mojo 1":
                return {
                    "present": True,
                    "ok": False,
                    "path": str(path),
                    "error": f"unexpected checkpoint magic: {magic!r}",
                }
            _schema_bytes = read_bytes()
            _arch_bytes = read_bytes()
            meta_bytes = read_bytes()
            metadata = json.loads(meta_bytes.decode("utf-8"))
            optimizer_step = read_u64()
            _rng_state = read_u64()
            tensor_count = read_u64()

            hasher = hashlib.sha256()
            total_params = 0
            non_finite_params = 0
            l2_sq = 0.0
            max_abs = 0.0
            for _ in range(tensor_count):
                name = read_bytes()
                size = read_u64()
                raw_w = f.read(4 * size)
                if len(raw_w) != 4 * size:
                    raise ValueError(f"truncated weights for {name!r}")
                state = f.read(12 * size)
                if len(state) != 12 * size:
                    raise ValueError(f"truncated optimizer or EMA for {name!r}")
                if not np.isfinite(np.frombuffer(state, dtype="<f4")).all():
                    raise ValueError(f"non-finite optimizer or EMA for {name!r}")
                arr = np.frombuffer(raw_w, dtype=np.float32)
                finite_mask = np.isfinite(arr)
                total_params += int(arr.size)
                if not finite_mask.all():
                    non_finite_params += int(arr.size - np.count_nonzero(finite_mask))
                else:
                    if arr.size:
                        l2_sq += float(
                            np.dot(arr.astype(np.float64), arr.astype(np.float64))
                        )
                        max_abs = max(max_abs, float(np.max(np.abs(arr))))
                hasher.update(name)
                hasher.update(raw_w)
            trailing = f.read(1)
            if trailing:
                raise ValueError("unexpected trailing bytes in checkpoint")
            file_sha256 = hashlib.sha256(path.read_bytes()).hexdigest()
            return {
                "present": True,
                "ok": non_finite_params == 0,
                "path": str(path),
                "version": metadata.get("version"),
                "optimizer_step": optimizer_step,
                "tensor_count": tensor_count,
                "param_count": total_params,
                "non_finite_params": non_finite_params,
                "param_l2": round(math.sqrt(l2_sq), 6)
                if non_finite_params == 0
                else None,
                "param_max_abs": round(max_abs, 6) if non_finite_params == 0 else None,
                "weights_sha256": hasher.hexdigest(),
                "file_sha256": file_sha256,
            }
    except (OSError, ValueError, TypeError, OverflowError, struct.error) as exc:
        return {"present": True, "ok": False, "path": str(path), "error": str(exc)}


def compare_checkpoints(path_a: Path, path_b: Path) -> dict[str, Any]:
    """Compare learned parameter tensors between two AlphaArena .aa checkpoints."""
    import numpy as np

    def load_tensors(path: Path) -> tuple[int, dict[str, np.ndarray]]:
        with path.open("rb") as f:

            def read_u64() -> int:
                return struct.unpack("<Q", f.read(8))[0]

            def read_bytes() -> bytes:
                return f.read(read_u64())

            magic = read_bytes()
            if magic != b"AlphaArena Mojo 1":
                raise ValueError(f"unsupported magic in {path}: {magic!r}")
            for _ in range(3):
                read_bytes()
            step = read_u64()
            _rng = read_u64()
            tensors: dict[str, np.ndarray] = {}
            for _ in range(read_u64()):
                name = read_bytes().decode("utf-8")
                size = read_u64()
                if name in tensors:
                    raise ValueError(f"duplicate tensor {name}")
                tensors[name] = np.frombuffer(f.read(4 * size), dtype="<f4").copy()
                if tensors[name].size != size or len(f.read(12 * size)) != 12 * size:
                    raise ValueError(f"truncated checkpoint at {name}")
            if f.read(1):
                raise ValueError(f"trailing bytes in {path}")
            return step, tensors

    try:
        step_a, a = load_tensors(path_a)
        step_b, b = load_tensors(path_b)
        if a.keys() != b.keys():
            return {
                "ok": False,
                "error": "parameter key sets differ",
                "step_a": step_a,
                "step_b": step_b,
            }
        x = np.concatenate([a[k] for k in a])
        y = np.concatenate([b[k] for k in a])
        finite_a = bool(np.isfinite(x).all())
        finite_b = bool(np.isfinite(y).all())
        if not (finite_a and finite_b):
            return {
                "ok": False,
                "error": f"non-finite weights (finite_a={finite_a}, finite_b={finite_b})",
            }
        diff = x.astype(np.float64) - y.astype(np.float64)
        norm_x = float(np.linalg.norm(x.astype(np.float64)))
        rel_l2 = (
            float(np.linalg.norm(diff) / norm_x)
            if norm_x > 0
            else (None if diff.any() else 0.0)
        )
        return {
            "ok": True,
            "step_a": step_a,
            "step_b": step_b,
            "same_optimizer_step": step_a == step_b,
            "param_count": int(x.size),
            "identical_bytes": x.tobytes() == y.tobytes(),
            "num_different": int(np.count_nonzero(diff)),
            "max_abs_diff": float(np.max(np.abs(diff))) if diff.size else 0.0,
            "rel_l2_diff": rel_l2,
        }
    except (OSError, ValueError, TypeError, OverflowError, struct.error) as exc:
        return {"ok": False, "error": str(exc)}


def parse_log_stats(log_path: Path | None) -> dict[str, Any]:
    """Extract frame/token statistics and any error lines from a trainer stdout/stderr log."""
    if log_path is None or not log_path.is_file():
        return {}
    try:
        text = log_path.read_text(errors="replace")
    except OSError:
        return {}
    info: dict[str, Any] = {"log_path": str(log_path)}
    matches = FRAMES_RE.findall(text)
    if matches:
        frames, avg_tok, max_tok = matches[-1]
        info["frames"] = int(frames)
        info["avg_tokens"] = round(float(avg_tok), 3)
        info["max_tokens"] = int(max_tok)
    lines = text.splitlines()
    info["log_tail"] = lines[-10:]
    return info


@dataclass
class QualityThresholds:
    max_rejected_fraction: float = 0.0
    max_errors: int = 0
    max_dropped_games: int = 0
    min_entropy: float = 0.1
    max_approx_kl: float = 0.1
    max_lag_mean: float | None = None
    require_value_loss_drop: bool = True
    require_no_gpu_contention: bool = True


def analyze_metrics_rows(
    name: str,
    rows: list[dict[str, Any]],
    *,
    warmup_updates: int = 1,
    expected_updates: int | None = None,
    wall_s: float | None = None,
    summary_json: dict[str, Any] | None = None,
    run_json: dict[str, Any] | None = None,
    checkpoint_info: dict[str, Any] | None = None,
    log_info: dict[str, Any] | None = None,
    gpu_monitor: dict[str, Any] | None = None,
    thresholds: QualityThresholds | None = None,
    run_dir: str | None = None,
) -> dict[str, Any]:
    """Compute rigorous throughput, phase/overlap costs, rejection accounting, and learning quality."""
    thresholds = thresholds or QualityThresholds()
    result: dict[str, Any] = {
        "name": name,
        "run_dir": run_dir,
        "status": "ok",
        "failure_reason": None,
        "updates": len(rows),
        "warmup_updates": warmup_updates,
    }

    if not rows:
        result["status"] = "failed"
        result["failure_reason"] = "no completed updates in metrics.jsonl"
        return result

    # Validate versions and finiteness
    non_finite = _check_finite_recursive(rows, "metrics")
    versions = [r.get("version") for r in rows]
    consecutive_versions = all(
        isinstance(v, int) and v == idx + 1 for idx, v in enumerate(versions)
    )
    positive_times = all(
        isinstance(r.get("update_s"), (int, float))
        and math.isfinite(r["update_s"])
        and r["update_s"] > 0
        for r in rows
    )

    if not positive_times or warmup_updates < 0:
        result["status"] = "failed"
        result["failure_reason"] = (
            "missing or invalid update duration or negative warmup"
        )
        return result

    if len(rows) <= warmup_updates:
        result["status"] = "failed"
        result["failure_reason"] = (
            f"only {len(rows)} update(s) completed; need > {warmup_updates} warmup update(s)"
        )
        return result

    warm = rows[warmup_updates:]
    warmup_rows = rows[:warmup_updates]

    # Wall time and step counts
    warmup_s = sum(float(r["update_s"]) for r in warmup_rows)
    warm_update_s = sum(float(r["update_s"]) for r in warm)
    total_update_s = warmup_s + warm_update_s

    elapsed_delta_warm_s: float | None = None
    if warmup_rows and "elapsed_s" in warm[-1] and "elapsed_s" in warmup_rows[-1]:
        elapsed_delta_warm_s = float(warm[-1]["elapsed_s"]) - float(
            warmup_rows[-1]["elapsed_s"]
        )
    elif not warmup_rows and "elapsed_s" in warm[-1]:
        elapsed_delta_warm_s = float(warm[-1]["elapsed_s"])

    effective_wall_s = wall_s
    if (
        effective_wall_s is None
        and summary_json
        and isinstance(summary_json.get("session_seconds"), (int, float))
    ):
        effective_wall_s = float(summary_json["session_seconds"])
    if effective_wall_s is None and isinstance(rows[-1].get("elapsed_s"), (int, float)):
        effective_wall_s = float(rows[-1]["elapsed_s"])
    if effective_wall_s is None:
        effective_wall_s = total_update_s

    def row_trained_steps(r: dict[str, Any]) -> int:
        if "fresh_steps" in r and r["fresh_steps"] is not None:
            return int(r["fresh_steps"])
        return int(r.get("steps", 0))

    warm_trained_steps = sum(row_trained_steps(r) for r in warm)
    total_trained_steps = sum(row_trained_steps(r) for r in rows)
    warm_steps_raw = sum(int(r.get("steps", row_trained_steps(r))) for r in warm)
    warm_policy_steps = sum(
        int(r.get("policy_steps", row_trained_steps(r))) for r in warm
    )
    total_policy_steps = sum(
        int(r.get("policy_steps", row_trained_steps(r))) for r in rows
    )
    total_env_steps = int(rows[-1].get("env_steps", total_trained_steps))
    warmup_env_steps = int(warmup_rows[-1].get("env_steps", 0)) if warmup_rows else 0
    warm_env_steps = total_env_steps - warmup_env_steps

    warm_dps = _safe_div(warm_trained_steps, warm_update_s)
    warm_elapsed_dps = (
        _safe_div(warm_trained_steps, elapsed_delta_warm_s)
        if elapsed_delta_warm_s
        else None
    )
    # On a bounded overlapped run, the last update can train without
    # concurrent inference. Expose the middle interval separately so the
    # faster final update cannot inflate a sustained-rate estimate.
    middle_dps = None
    middle_s = None
    middle_steps = sum(row_trained_steps(r) for r in warm[:-1])
    if len(warm) > 1 and warmup_rows:
        start = warmup_rows[-1].get("elapsed_s")
        finish = warm[-2].get("elapsed_s")
        if _is_finite_number(start) and _is_finite_number(finish) and finish > start:
            middle_s = finish - start
            middle_dps = middle_steps / middle_s

    counted = [
        r
        for r in warm
        if "input_tokens" in r.get("ppo_timing", {})
        and "trunk_rows" in r["ppo_timing"]
        and r.get("epochs", 0) > 0
        and not r.get("early_stop")
    ]
    token_passes = sum(row_trained_steps(r) * r["epochs"] for r in counted)
    input_tokens = sum(r["ppo_timing"]["input_tokens"] for r in counted)
    trunk_rows = sum(r["ppo_timing"]["trunk_rows"] for r in counted)
    end_to_end_dps = _safe_div(total_trained_steps, effective_wall_s)

    warm_update_times = [float(r["update_s"]) for r in warm]
    warm_rates = [
        row_trained_steps(r) / float(r["update_s"])
        for r in warm
        if float(r["update_s"]) > 0
    ]
    warm_rate_cv = (
        statistics.stdev(warm_rates) / statistics.mean(warm_rates)
        if len(warm_rates) >= 2 and statistics.mean(warm_rates) > 0
        else 0.0
    )

    # Rejected / lost / stale steps across ALL updates and WARM updates
    def sum_int(seq: list[dict[str, Any]], key: str) -> int:
        return sum(int(r.get(key, 0) or 0) for r in seq)

    discarded_total = sum_int(rows, "discarded_steps")
    stale_total = sum_int(rows, "stale_steps")
    dropped_games_total = sum_int(rows, "dropped_games")
    truncated_total = sum_int(rows, "truncated")
    skipped_total = sum_int(rows, "skipped")
    errors_total = sum_int(rows, "errors")
    bootstrapped_total = sum_int(rows, "bootstrapped")
    rejected_total = discarded_total + stale_total

    discarded_warm = sum_int(warm, "discarded_steps")
    stale_warm = sum_int(warm, "stale_steps")
    rejected_warm = discarded_warm + stale_warm
    errors_warm = sum_int(warm, "errors")
    dropped_games_warm = sum_int(warm, "dropped_games")

    denom_total = total_policy_steps + discarded_total
    rejected_fraction_total = (rejected_total / denom_total) if denom_total > 0 else 0.0
    denom_warm = warm_policy_steps + discarded_warm
    rejected_fraction_warm = (rejected_warm / denom_warm) if denom_warm > 0 else 0.0

    lag_vals = [
        float(r["lag_mean"])
        for r in warm
        if isinstance(r.get("lag_mean"), (int, float))
    ]
    lag_mean_warm = statistics.mean(lag_vals) if lag_vals else 0.0
    early_stops = sum(1 for r in rows if r.get("early_stop"))

    # Phase timing & overlapping timing support across WARM updates
    t_collect_s = sum(float(r.get("t_collect", 0.0) or 0.0) for r in warm)
    t_ppo_s = sum(float(r.get("t_ppo", 0.0) or 0.0) for r in warm)
    t_publish_s = sum(float(r.get("t_publish", 0.0) or 0.0) for r in warm)

    sim_s = sum(float(r.get("actor_timing", {}).get("sim", 0.0) or 0.0) for r in warm)
    infer_s = sum(
        float(r.get("actor_timing", {}).get("infer", 0.0) or 0.0) for r in warm
    )
    load_s = sum(float(r.get("actor_timing", {}).get("load", 0.0) or 0.0) for r in warm)
    hints_s = sum(
        float(r.get("actor_timing", {}).get("hints", 0.0) or 0.0) for r in warm
    )
    actor_job_s = sum(
        float(r.get("actor_timing", {}).get("job", 0.0) or 0.0) for r in warm
    )
    slowest_job_s = sum(
        float(r.get("actor_timing", {}).get("slowest_job", 0.0) or 0.0) for r in warm
    )

    actor_other_s = max(0.0, actor_job_s - sim_s - infer_s - load_s - hints_s)
    # In async/overlapped trainers, actor_job_s may exceed learner's blocking t_collect wait.
    transfer_wait_s = max(0.0, t_collect_s - actor_job_s)
    actor_hidden_s = max(0.0, actor_job_s - t_collect_s)

    ppo_grad_s = sum(
        float(r.get("ppo_timing", {}).get("gradient", 0.0) or 0.0) for r in warm
    )
    ppo_opt_s = sum(
        float(r.get("ppo_timing", {}).get("optimizer", 0.0) or 0.0) for r in warm
    )
    ppo_prep_s = sum(
        float(r.get("ppo_timing", {}).get("prepare", 0.0) or 0.0) for r in warm
    )
    ppo_ema_s = sum(float(r.get("ppo_timing", {}).get("ema", 0.0) or 0.0) for r in warm)
    ppo_merge_s = sum(
        float(r.get("ppo_timing", {}).get("merge", 0.0) or 0.0) for r in warm
    )
    ppo_imit_s = sum(
        float(r.get("ppo_timing", {}).get("imitation", 0.0) or 0.0) for r in warm
    )
    ppo_other_s = max(
        0.0,
        t_ppo_s
        - ppo_grad_s
        - ppo_opt_s
        - ppo_prep_s
        - ppo_ema_s
        - ppo_merge_s
        - ppo_imit_s,
    )

    # Device / GPU sub-phase breakdown (meaningful when ppo_timing.device is True)
    gpu_rows = [r for r in warm if r.get("ppo_timing", {}).get("device")]
    fwd_s = sum(
        float(r["ppo_timing"].get("forward_thread_s", 0.0) or 0.0) for r in gpu_rows
    )
    bwd_s = sum(
        float(r["ppo_timing"].get("backward_thread_s", 0.0) or 0.0) for r in gpu_rows
    )
    dev_bwd_s = sum(
        float(r["ppo_timing"].get("device_backward_s", 0.0) or 0.0) for r in gpu_rows
    )
    head_bwd_s = sum(
        float(r["ppo_timing"].get("head_backward_s", 0.0) or 0.0) for r in gpu_rows
    )
    embed_bwd_s = sum(
        float(r["ppo_timing"].get("embed_backward_s", 0.0) or 0.0) for r in gpu_rows
    )
    loss_s = sum(float(r["ppo_timing"].get("loss_s", 0.0) or 0.0) for r in gpu_rows)
    max_dev_bwd_s = max(
        (
            float(r["ppo_timing"].get("max_device_backward_s", 0.0) or 0.0)
            for r in gpu_rows
        ),
        default=0.0,
    )
    device_batches_warm = sum(
        int(r["ppo_timing"].get("device_batches", 0) or 0) for r in gpu_rows
    )

    # Overlap accounting:
    # 1) Top-level phase sum vs update_s (when collect and ppo overlap in parallel)
    phase_sum_s = t_collect_s + t_ppo_s + t_publish_s
    # 2) Also account for actor background work hidden behind PPO (actor_job_s > t_collect_s)
    full_work_sum_s = max(t_collect_s, actor_job_s) + t_ppo_s + t_publish_s
    overlap_direct_s = max(0.0, phase_sum_s - warm_update_s)
    overlap_total_s = max(0.0, full_work_sum_s - warm_update_s)
    unaccounted_s = max(0.0, warm_update_s - phase_sum_s)
    shorter_major = min(max(t_collect_s, actor_job_s), t_ppo_s)
    overlap_efficiency = (
        _safe_div(overlap_total_s, shorter_major) if shorter_major > 0 else 0.0
    )
    is_overlapped = (
        any(r.get("overlap") for r in warm)
        or overlap_total_s > 0.02 * warm_update_s
        or actor_hidden_s > 0.02 * warm_update_s
    )

    # Preserve any explicit async/overlap fields emitted by future trainer variants
    extra_overlap_fields: dict[str, Any] = {}
    for key in OVERLAP_OPTIONAL_KEYS:
        vals = [
            float(r[key])
            for r in warm
            if isinstance(r.get(key), (int, float)) and not isinstance(r.get(key), bool)
        ]
        if vals:
            extra_overlap_fields[key] = {
                "sum": round(sum(vals), 4),
                "mean": round(statistics.mean(vals), 4),
                "max": round(max(vals), 4),
            }
        # Also check inside actor_timing / ppo_timing
        for sub in ("actor_timing", "ppo_timing"):
            sub_vals = [
                float(r[sub][key])
                for r in warm
                if isinstance(r.get(sub), dict)
                and isinstance(r[sub].get(key), (int, float))
                and not isinstance(r[sub].get(key), bool)
            ]
            if sub_vals:
                extra_overlap_fields[f"{sub}.{key}"] = {
                    "sum": round(sum(sub_vals), 4),
                    "mean": round(statistics.mean(sub_vals), 4),
                    "max": round(max(sub_vals), 4),
                }

    # Compatibility with quiet/stats.py: rem = t - sim - infer - ppo
    stats_py_other_s = warm_update_s - sim_s - infer_s - t_ppo_s

    def to_us(sec: float) -> float | None:
        return _safe_div(sec * 1e6, warm_trained_steps)

    us_per_step = {
        "total": _round_opt(to_us(warm_update_s), 1),
        "sim": _round_opt(to_us(sim_s), 1),
        "infer": _round_opt(to_us(infer_s), 1),
        "collect": _round_opt(to_us(t_collect_s), 1),
        "actor_job": _round_opt(to_us(actor_job_s), 1),
        "slowest_job": _round_opt(to_us(slowest_job_s), 1),
        "load": _round_opt(to_us(load_s), 1),
        "transfer_wait": _round_opt(to_us(transfer_wait_s), 1),
        "actor_other": _round_opt(to_us(actor_other_s), 1),
        "ppo": _round_opt(to_us(t_ppo_s), 1),
        "ppo_grad": _round_opt(to_us(ppo_grad_s), 1),
        "ppo_opt": _round_opt(to_us(ppo_opt_s), 1),
        "ppo_other": _round_opt(
            to_us(ppo_other_s + ppo_ema_s + ppo_prep_s + ppo_merge_s + ppo_imit_s), 1
        ),
        "publish": _round_opt(to_us(t_publish_s), 1),
        "other_stats_py": _round_opt(to_us(stats_py_other_s), 1),
        "overlap": _round_opt(to_us(overlap_total_s), 1),
        "fwd": _round_opt(to_us(fwd_s), 1) if gpu_rows else None,
        "bwd": _round_opt(to_us(bwd_s), 1) if gpu_rows else None,
        "dev_bwd": _round_opt(to_us(dev_bwd_s), 1) if gpu_rows else None,
        "head_bwd": _round_opt(to_us(head_bwd_s), 1) if gpu_rows else None,
        "embed_bwd": _round_opt(to_us(embed_bwd_s), 1) if gpu_rows else None,
        "loss": _round_opt(to_us(loss_s), 1) if gpu_rows else None,
    }

    # Theoretical throughput ceilings
    if is_overlapped:
        # With overlap, eliminating sim leaves max(collect_without_sim, ppo) + publish
        zero_sim_time = (
            max(max(0.0, max(t_collect_s, actor_job_s) - sim_s), t_ppo_s) + t_publish_s
        )
    else:
        zero_sim_time = warm_update_s - sim_s
    zero_sim_ceiling = (
        _safe_div(warm_trained_steps, zero_sim_time) if zero_sim_time > 0 else None
    )
    ppo_only_ceiling = _safe_div(warm_trained_steps, t_ppo_s)
    collect_only_ceiling = _safe_div(warm_trained_steps, max(t_collect_s, actor_job_s))

    # Dominant bottleneck component
    bottleneck_candidates = {
        "sim": sim_s,
        "infer": infer_s,
        "ppo_grad": ppo_grad_s,
        "ppo_opt": ppo_opt_s,
        "publish_and_other": max(
            0.0, t_publish_s + load_s + transfer_wait_s + actor_other_s
        ),
    }
    bottleneck = max(bottleneck_candidates, key=lambda k: bottleneck_candidates[k])

    if is_overlapped and slowest_job_s and t_ppo_s:
        # Counts of actor time after a job starts include its full GPU
        # inference time. The learner only waits for the uncovered tail.
        if min(slowest_job_s, t_ppo_s) >= 0.95 * max(slowest_job_s, t_ppo_s):
            bottleneck = "balanced"
        else:
            bottleneck = "collection" if slowest_job_s > t_ppo_s else "PPO"

    # Learning & game metrics
    def get_floats(seq: list[dict[str, Any]], key: str) -> list[float]:
        return [
            float(r[key])
            for r in seq
            if isinstance(r.get(key), (int, float)) and not isinstance(r.get(key), bool)
        ]

    loss_v_all = get_floats(rows, "loss_v")
    loss_pi_warm = get_floats(warm, "loss_pi")
    ev_all = get_floats(rows, "explained_variance")
    entropy_all = get_floats(rows, "entropy")
    entropy_warm = get_floats(warm, "entropy")
    kl_all = get_floats(rows, "approx_kl")
    kl_warm = get_floats(warm, "approx_kl")
    clip_all = get_floats(rows, "clip_frac")
    clip_warm = get_floats(warm, "clip_frac")
    grad_norm_all = get_floats(rows, "grad_norm")
    reward_traj_warm = get_floats(warm, "reward_per_traj")
    ep_len_warm = get_floats(warm, "ep_len")
    floor_warm = [
        float(r["scalars"]["floor"])
        for r in warm
        if isinstance(r.get("scalars"), dict)
        and isinstance(r["scalars"].get("floor"), (int, float))
    ]
    minibatches_all = [int(r.get("minibatches", 0) or 0) for r in rows]
    minibatches_warm = [int(r.get("minibatches", 0) or 0) for r in warm]

    # Config summary from run.json if available
    train_cfg: dict[str, Any] = {}
    if run_json and isinstance(run_json.get("config"), dict):
        tc = run_json["config"].get("train", {})
        mc = run_json["config"].get("model", {})
        train_cfg = {
            "device": tc.get("device"),
            "actor_device": tc.get("actor_device"),
            "n_actors": tc.get("n_actors"),
            "envs_per_actor": tc.get("envs_per_actor"),
            "actor_threads": tc.get("actor_threads"),
            "learner_threads": tc.get("learner_threads"),
            "steps_per_update": tc.get("steps_per_update"),
            "minibatch": tc.get("minibatch"),
            "epochs": tc.get("epochs"),
            "total_updates": tc.get("total_updates"),
            "device_memory_mb": tc.get("device_memory_mb"),
            "actor_device_memory_mb": tc.get("actor_device_memory_mb"),
            "bf16": mc.get("bf16"),
            "d_model": mc.get("d_model"),
            "n_layers": mc.get("n_layers"),
        }

    # Automated quality gates
    checks: dict[str, dict[str, Any]] = {}

    def record_check(
        key: str, passed: bool, detail: str, severity: str = "fail"
    ) -> None:
        checks[key] = {"passed": passed, "severity": severity, "detail": detail}

    record_check(
        "all_metrics_finite",
        len(non_finite) == 0,
        "all finite"
        if not non_finite
        else f"non-finite fields: {', '.join(non_finite[:5])}",
    )
    record_check(
        "consecutive_versions",
        consecutive_versions,
        f"versions 1..{len(rows)}"
        if consecutive_versions
        else f"unexpected versions: {versions}",
    )
    record_check(
        "positive_update_times",
        positive_times,
        "all update_s > 0" if positive_times else "non-positive update_s encountered",
    )
    if expected_updates is not None:
        record_check(
            "expected_updates",
            len(rows) >= expected_updates,
            f"{len(rows)}/{expected_updates} updates completed",
        )
    record_check(
        "zero_errors",
        errors_total <= thresholds.max_errors
        and dropped_games_total <= thresholds.max_dropped_games,
        f"errors={errors_total}, dropped_games={dropped_games_total}",
    )
    record_check(
        "rejected_steps_bounded",
        rejected_fraction_total <= thresholds.max_rejected_fraction,
        f"discarded={discarded_total}, stale={stale_total}, frac={rejected_fraction_total:.4f}",
    )
    record_check(
        "no_skipped_updates", skipped_total == 0, f"skipped minibatches={skipped_total}"
    )
    if entropy_all:
        record_check(
            "entropy_healthy",
            entropy_all[-1] >= thresholds.min_entropy,
            f"entropy {entropy_all[0]:.3f} -> {entropy_all[-1]:.3f} (min {thresholds.min_entropy})",
        )
    if kl_all:
        record_check(
            "kl_bounded",
            max(kl_all) <= thresholds.max_approx_kl,
            f"max approx_kl={max(kl_all):.6f} (limit {thresholds.max_approx_kl})",
        )
    if thresholds.max_lag_mean is not None:
        record_check(
            "lag_bounded",
            lag_mean_warm <= thresholds.max_lag_mean,
            f"warm lag_mean={lag_mean_warm:.3f} (limit {thresholds.max_lag_mean})",
        )
    if len(loss_v_all) >= 3 and thresholds.require_value_loss_drop:
        record_check(
            "value_loss_improving",
            loss_v_all[-1] < loss_v_all[0],
            f"loss_v {loss_v_all[0]:.4f} -> {loss_v_all[-1]:.4f}",
            severity="warn",
        )
    if checkpoint_info is not None:
        record_check(
            "checkpoint_finite",
            bool(checkpoint_info.get("ok")),
            (
                f"{checkpoint_info.get('param_count')} params finite"
                if checkpoint_info.get("ok")
                else f"checkpoint error: {checkpoint_info.get('error') or checkpoint_info.get('non_finite_params')}"
            ),
        )
    if gpu_monitor and thresholds.require_no_gpu_contention:
        record_check(
            "no_gpu_contention",
            not gpu_monitor.get("contention_detected", False),
            (
                f"kfd procs: {gpu_monitor.get('observed_kfd_comms')}"
                if not gpu_monitor.get("contention_detected")
                else f"foreign GPU procs: {gpu_monitor.get('foreign_kfd_comms')}"
            ),
            severity="warn",
        )

    hard_failures = [
        k for k, c in checks.items() if not c["passed"] and c["severity"] == "fail"
    ]
    warnings = [
        k for k, c in checks.items() if not c["passed"] and c["severity"] == "warn"
    ]
    if hard_failures:
        result["status"] = "quality_failed"
        result["failure_reason"] = f"quality checks failed: {', '.join(hard_failures)}"

    result.update(
        {
            "config": train_cfg,
            "throughput": {
                "wall_s": _round_opt(effective_wall_s, 4),
                "startup_and_warmup_s": _round_opt(warmup_s, 4),
                "warm_updates": len(warm),
                "warm_wall_s": _round_opt(warm_update_s, 4),
                "warm_elapsed_delta_s": _round_opt(elapsed_delta_warm_s, 4),
                "warm_trained_decisions": warm_trained_steps,
                "warm_steps_raw": warm_steps_raw,
                "warm_env_steps": warm_env_steps,
                "total_trained_decisions": total_trained_steps,
                "total_env_steps": total_env_steps,
                "warm_decisions_per_s": _round_opt(warm_dps, 4),
                "warm_elapsed_decisions_per_s": _round_opt(warm_elapsed_dps, 4),
                "middle_elapsed_s": _round_opt(middle_s, 4),
                "middle_decisions": middle_steps if middle_s else None,
                "middle_decisions_per_s": _round_opt(middle_dps, 4),
                "input_tokens_per_frame": _round_opt(
                    _safe_div(input_tokens, token_passes), 2
                ),
                "trunk_rows_per_frame": _round_opt(
                    _safe_div(trunk_rows, token_passes), 2
                ),
                "end_to_end_decisions_per_s": _round_opt(end_to_end_dps, 4),
                "warm_update_s_list": [round(x, 3) for x in warm_update_times],
                "warm_update_s_median": _round_opt(
                    statistics.median(warm_update_times), 4
                ),
                "warm_rate_cv": _round_opt(warm_rate_cv, 4),
                "steps_per_update_list": [row_trained_steps(r) for r in rows],
                "games_total": int(rows[-1].get("games_total", 0) or 0),
                "warm_games": sum_int(warm, "games"),
                "ep_len_warm_mean": _round_opt(statistics.mean(ep_len_warm), 2)
                if ep_len_warm
                else None,
                "zero_sim_ceiling_dps": _round_opt(zero_sim_ceiling, 4),
                "ppo_only_ceiling_dps": _round_opt(ppo_only_ceiling, 4),
                "collect_only_ceiling_dps": _round_opt(collect_only_ceiling, 4),
                "bottleneck": bottleneck,
            },
            "rejected": {
                "discarded_steps_total": discarded_total,
                "discarded_steps_warm": discarded_warm,
                "stale_steps_total": stale_total,
                "stale_steps_warm": stale_warm,
                "rejected_steps_total": rejected_total,
                "rejected_steps_warm": rejected_warm,
                "rejected_fraction_total": _round_opt(rejected_fraction_total, 6),
                "rejected_fraction_warm": _round_opt(rejected_fraction_warm, 6),
                "dropped_games_total": dropped_games_total,
                "dropped_games_warm": dropped_games_warm,
                "truncated_total": truncated_total,
                "skipped_total": skipped_total,
                "bootstrapped_total": bootstrapped_total,
                "errors_total": errors_total,
                "errors_warm": errors_warm,
                "lag_mean_warm": _round_opt(lag_mean_warm, 4),
                "early_stops": early_stops,
            },
            "phases": {
                "warm_s": {
                    "update": _round_opt(warm_update_s, 4),
                    "collect": _round_opt(t_collect_s, 4),
                    "actor_job": _round_opt(actor_job_s, 4),
                    "slowest_job": _round_opt(slowest_job_s, 4),
                    "sim": _round_opt(sim_s, 4),
                    "infer": _round_opt(infer_s, 4),
                    "load": _round_opt(load_s, 4),
                    "hints": _round_opt(hints_s, 4),
                    "actor_other": _round_opt(actor_other_s, 4),
                    "transfer_wait": _round_opt(transfer_wait_s, 4),
                    "ppo": _round_opt(t_ppo_s, 4),
                    "ppo_grad": _round_opt(ppo_grad_s, 4),
                    "ppo_opt": _round_opt(ppo_opt_s, 4),
                    "ppo_ema": _round_opt(ppo_ema_s, 4),
                    "ppo_prepare": _round_opt(ppo_prep_s, 6),
                    "ppo_other": _round_opt(ppo_other_s, 4),
                    "publish": _round_opt(t_publish_s, 4),
                    "other_stats_py": _round_opt(stats_py_other_s, 4),
                    "fwd": _round_opt(fwd_s, 4) if gpu_rows else None,
                    "bwd": _round_opt(bwd_s, 4) if gpu_rows else None,
                    "dev_bwd": _round_opt(dev_bwd_s, 4) if gpu_rows else None,
                    "head_bwd": _round_opt(head_bwd_s, 4) if gpu_rows else None,
                    "embed_bwd": _round_opt(embed_bwd_s, 4) if gpu_rows else None,
                    "loss": _round_opt(loss_s, 4) if gpu_rows else None,
                    "max_dev_bwd": _round_opt(max_dev_bwd_s, 4) if gpu_rows else None,
                },
                "us_per_decision": us_per_step,
                "device_batches_warm": device_batches_warm if gpu_rows else None,
                "overlap": {
                    "detected": is_overlapped,
                    "phase_sum_s": _round_opt(phase_sum_s, 4),
                    "full_work_sum_s": _round_opt(full_work_sum_s, 4),
                    "overlap_direct_s": _round_opt(overlap_direct_s, 4),
                    "overlap_total_s": _round_opt(overlap_total_s, 4),
                    "actor_hidden_s": _round_opt(actor_hidden_s, 4),
                    "unaccounted_s": _round_opt(unaccounted_s, 4),
                    "overlap_efficiency": _round_opt(overlap_efficiency, 4),
                    "extra_fields": extra_overlap_fields,
                },
            },
            "learning": {
                "loss_v_first": _round_opt(loss_v_all[0], 5) if loss_v_all else None,
                "loss_v_last": _round_opt(loss_v_all[-1], 5) if loss_v_all else None,
                "loss_v_ratio": (
                    _round_opt(loss_v_all[-1] / loss_v_all[0], 4)
                    if len(loss_v_all) >= 2 and loss_v_all[0] > 0
                    else None
                ),
                "loss_pi_warm_mean": _round_opt(statistics.mean(loss_pi_warm), 5)
                if loss_pi_warm
                else None,
                "ev_first": _round_opt(ev_all[0], 5) if ev_all else None,
                "ev_last": _round_opt(ev_all[-1], 5) if ev_all else None,
                "entropy_first": _round_opt(entropy_all[0], 4) if entropy_all else None,
                "entropy_last": _round_opt(entropy_all[-1], 4) if entropy_all else None,
                "entropy_warm_mean": _round_opt(statistics.mean(entropy_warm), 4)
                if entropy_warm
                else None,
                "approx_kl_warm_mean": _round_opt(statistics.mean(kl_warm), 6)
                if kl_warm
                else None,
                "approx_kl_max": _round_opt(max(kl_all), 6) if kl_all else None,
                "clip_frac_warm_mean": _round_opt(statistics.mean(clip_warm), 5)
                if clip_warm
                else None,
                "clip_frac_max": _round_opt(max(clip_all), 5) if clip_all else None,
                "grad_norm_first": _round_opt(grad_norm_all[0], 4)
                if grad_norm_all
                else None,
                "grad_norm_last": _round_opt(grad_norm_all[-1], 4)
                if grad_norm_all
                else None,
                "grad_norm_max": _round_opt(max(grad_norm_all), 4)
                if grad_norm_all
                else None,
                "reward_per_traj_warm": _round_opt(statistics.mean(reward_traj_warm), 4)
                if reward_traj_warm
                else None,
                "mean_floor_warm": _round_opt(statistics.mean(floor_warm), 3)
                if floor_warm
                else None,
                "value_mean_last": _round_opt(rows[-1].get("value_mean"), 4),
                "return_mean_last": _round_opt(rows[-1].get("return_mean"), 4),
                "minibatches_per_update_warm": _round_opt(
                    statistics.mean(minibatches_warm), 2
                )
                if minibatches_warm
                else None,
                "optimizer_steps_total": sum(minibatches_all),
                "epochs": rows[-1].get("epochs"),
                "lr": rows[-1].get("lr"),
            },
            "quality": {
                "passed": len(hard_failures) == 0,
                "hard_failures": hard_failures,
                "warnings": warnings,
                "checks": checks,
            },
            "checkpoint": checkpoint_info or {},
            "log": log_info or {},
            "gpu_monitor": gpu_monitor or {},
            "stop_reason": summary_json.get("stop_reason") if summary_json else None,
        }
    )
    return result


def analyze_run_dir(
    run_dir: Path,
    *,
    name: str | None = None,
    warmup_updates: int = 1,
    expected_updates: int | None = None,
    wall_s: float | None = None,
    log_path: Path | None = None,
    gpu_monitor: dict[str, Any] | None = None,
    check_checkpoint: bool = True,
    thresholds: QualityThresholds | None = None,
) -> dict[str, Any]:
    """Load metrics.jsonl, summary.json, run.json, checkpoint, and log from a run directory."""
    run_dir = Path(run_dir)
    run_name = name or run_dir.name
    metrics_path = run_dir / "metrics.jsonl"
    if not metrics_path.is_file():
        return {
            "name": run_name,
            "run_dir": str(run_dir),
            "status": "failed",
            "failure_reason": f"missing {metrics_path}",
        }

    rows: list[dict[str, Any]] = []
    try:
        for lineno, line in enumerate(metrics_path.read_text().splitlines(), start=1):
            stripped = line.strip()
            if not stripped:
                continue
            rows.append(json.loads(stripped))
    except (OSError, ValueError) as exc:
        return {
            "name": run_name,
            "run_dir": str(run_dir),
            "status": "failed",
            "failure_reason": f"corrupt metrics.jsonl: {exc}",
        }

    summary_json = None
    summary_path = run_dir / "summary.json"
    if summary_path.is_file():
        try:
            summary_json = json.loads(summary_path.read_text())
        except (OSError, ValueError):
            summary_json = None

    run_json = None
    run_json_path = run_dir / "run.json"
    if run_json_path.is_file():
        try:
            run_json = json.loads(run_json_path.read_text())
        except (OSError, ValueError):
            run_json = None

    if log_path is None:
        sibling_log = run_dir.parent / f"{run_dir.name}.log"
        inside_log = run_dir / "train.log"
        if inside_log.is_file():
            log_path = inside_log
        elif sibling_log.is_file():
            log_path = sibling_log
    log_info = parse_log_stats(log_path)

    ckpt_info = None
    if check_checkpoint:
        ckpt_info = parse_checkpoint_params(run_dir / "checkpoints/latest.aa")

    return analyze_metrics_rows(
        run_name,
        rows,
        warmup_updates=warmup_updates,
        expected_updates=expected_updates,
        wall_s=wall_s,
        summary_json=summary_json,
        run_json=run_json,
        checkpoint_info=ckpt_info,
        log_info=log_info,
        gpu_monitor=gpu_monitor,
        thresholds=thresholds,
        run_dir=str(run_dir),
    )


@dataclass
class VariantSpec:
    name: str
    command: list[str] | None = None
    binary: str | None = None
    config: str | None = None
    overrides: list[str] = field(default_factory=list)
    extra_args: list[str] = field(default_factory=list)
    env: dict[str, str] = field(default_factory=dict)
    cwd: str | None = None
    timeout_s: float = DEFAULT_TIMEOUT_S
    nice: int | None = 10
    warmup_updates: int = 1
    expected_updates: int | None = None
    existing_run_dir: str | None = None
    check_checkpoint: bool = True
    thresholds: dict[str, Any] = field(default_factory=dict)

    @classmethod
    def from_dict(cls, raw: dict[str, Any]) -> VariantSpec:
        return cls(
            name=str(raw["name"]),
            command=list(raw["command"]) if raw.get("command") else None,
            binary=raw.get("binary"),
            config=raw.get("config"),
            overrides=list(raw.get("overrides", [])),
            extra_args=list(raw.get("extra_args", [])),
            env={str(k): str(v) for k, v in raw.get("env", {}).items()},
            cwd=raw.get("cwd"),
            timeout_s=float(raw.get("timeout_s", DEFAULT_TIMEOUT_S)),
            nice=raw.get("nice", 10),
            warmup_updates=int(raw.get("warmup_updates", 1)),
            expected_updates=(
                int(raw["expected_updates"])
                if raw.get("expected_updates") is not None
                else None
            ),
            existing_run_dir=raw.get("existing_run_dir"),
            check_checkpoint=bool(raw.get("check_checkpoint", True)),
            thresholds=dict(raw.get("thresholds", {})),
        )


def build_variant_command(
    spec: VariantSpec, run_dir: Path, repo_root: Path = REPO_ROOT
) -> list[str]:
    """Resolve a VariantSpec into an argv list with {run_dir} and {repo_root} substitution."""
    subs = {"run_dir": str(run_dir), "repo_root": str(repo_root)}
    if spec.command:
        argv = [arg.format(**subs) for arg in spec.command]
    else:
        if not spec.binary or not spec.config:
            raise ValueError(
                f"variant {spec.name!r} requires either 'command' or 'binary'+'config'"
            )
        binary = spec.binary.format(**subs)
        config = spec.config.format(**subs)
        argv = [binary, "train", config, "--run-dir", str(run_dir)]
        for ov in spec.overrides:
            argv += ["--set", ov.format(**subs)]
        argv += [a.format(**subs) for a in spec.extra_args]
    if spec.nice is not None:
        argv = ["nice", "-n", str(spec.nice)] + argv
    return argv


def _extract_expected_updates(spec: VariantSpec) -> int | None:
    if spec.expected_updates is not None:
        return spec.expected_updates
    for ov in spec.overrides:
        if ov.startswith("train.total_updates="):
            try:
                return int(ov.split("=", 1)[1])
            except ValueError:
                return None
    if spec.command:
        for tok in spec.command:
            if tok.startswith("train.total_updates="):
                try:
                    return int(tok.split("=", 1)[1])
                except ValueError:
                    return None
    return None


@contextmanager
def gpu_lock(lock_path: str):
    if not lock_path:
        yield
        return
    with open(lock_path, "a+") as fh:
        fcntl.flock(fh.fileno(), fcntl.LOCK_EX)
        yield


def execute_variant(
    spec: VariantSpec,
    out_dir: Path,
    *,
    lock_path: str = DEFAULT_LOCK_PATH,
    repo_root: Path = REPO_ROOT,
    min_free_vram_bytes: int = DEFAULT_MIN_FREE_VRAM_BYTES,
    min_avail_ram_kb: int = DEFAULT_MIN_AVAIL_RAM_KB,
    skip_headroom_check: bool = False,
) -> dict[str, Any]:
    """Execute one AlphaArena variant (or load existing_run_dir) under GPU flock serialization."""
    thresholds = (
        QualityThresholds(**spec.thresholds) if spec.thresholds else QualityThresholds()
    )

    if spec.existing_run_dir:
        existing_path = Path(spec.existing_run_dir.format(repo_root=str(repo_root)))
        if not existing_path.is_absolute():
            existing_path = repo_root / existing_path
        return analyze_run_dir(
            existing_path,
            name=spec.name,
            warmup_updates=spec.warmup_updates,
            expected_updates=_extract_expected_updates(spec),
            check_checkpoint=spec.check_checkpoint,
            thresholds=thresholds,
        )

    if spec.name in {"", ".", ".."} or Path(spec.name).name != spec.name:
        raise ValueError("variant name must be a single directory name")
    run_dir = out_dir / spec.name
    if run_dir.exists() and any(run_dir.iterdir()):
        # Never overwrite an existing run silently; fail cleanly so caller picks a unique dir.
        return {
            "name": spec.name,
            "run_dir": str(run_dir),
            "status": "failed",
            "failure_reason": f"run directory is not empty: {run_dir}",
        }
    run_dir.mkdir(parents=True, exist_ok=True)
    log_path = out_dir / f"{spec.name}.log"
    argv = build_variant_command(spec, run_dir, repo_root=repo_root)

    env = os.environ.copy()
    env.update(default_sts2_env(repo_root))
    for k, v in spec.env.items():
        env[k] = v.format(run_dir=str(run_dir), repo_root=str(repo_root))

    cwd = Path(spec.cwd.format(repo_root=str(repo_root))) if spec.cwd else repo_root
    # Actors spawned via /proc/self/exe show up as "exe"; pgid matching handles descendants exactly.
    monitor = GpuMonitor()

    with gpu_lock(lock_path):
        if not skip_headroom_check:
            headroom = check_system_headroom(min_free_vram_bytes, min_avail_ram_kb)
            if not headroom["ok"]:
                return {
                    "name": spec.name,
                    "run_dir": str(run_dir),
                    "status": "headroom_error",
                    "failure_reason": "; ".join(headroom["reasons"]),
                    "headroom": headroom,
                    "argv": argv,
                }

        t0 = time.monotonic()
        timed_out = False
        returncode = -1
        with log_path.open("w") as log_fh:
            proc = subprocess.Popen(
                argv,
                cwd=str(cwd),
                env=env,
                stdout=log_fh,
                stderr=subprocess.STDOUT,
                stdin=subprocess.DEVNULL,
                start_new_session=True,
            )
            monitor.allowed_pgid = proc.pid
            monitor.start()
            try:
                returncode = proc.wait(timeout=spec.timeout_s)
            except subprocess.TimeoutExpired:
                timed_out = True
                try:
                    os.killpg(proc.pid, signal.SIGKILL)
                except ProcessLookupError:
                    pass
                proc.wait(timeout=10.0)
                returncode = 124
        wall_s = time.monotonic() - t0
        gpu_stats = monitor.stop(allowed_pids={proc.pid}, allowed_pgid=proc.pid)

    if timed_out:
        log_info = parse_log_stats(log_path)
        return {
            "name": spec.name,
            "run_dir": str(run_dir),
            "status": "timeout",
            "failure_reason": f"exceeded timeout of {spec.timeout_s:.1f}s",
            "returncode": returncode,
            "argv": argv,
            "throughput": {"wall_s": round(wall_s, 4)},
            "gpu_monitor": gpu_stats,
            "log": log_info,
        }

    if returncode != 0:
        log_info = parse_log_stats(log_path)
        tail = log_info.get("log_tail", [])
        last_line = tail[-1] if tail else f"exit code {returncode}"
        return {
            "name": spec.name,
            "run_dir": str(run_dir),
            "status": "failed",
            "failure_reason": f"exit {returncode}: {last_line}",
            "returncode": returncode,
            "argv": argv,
            "throughput": {"wall_s": round(wall_s, 4)},
            "gpu_monitor": gpu_stats,
            "log": log_info,
        }

    report = analyze_run_dir(
        run_dir,
        name=spec.name,
        warmup_updates=spec.warmup_updates,
        expected_updates=_extract_expected_updates(spec),
        wall_s=wall_s,
        log_path=log_path,
        gpu_monitor=gpu_stats,
        check_checkpoint=spec.check_checkpoint,
        thresholds=thresholds,
    )
    report["returncode"] = returncode
    report["argv"] = argv
    return report


def compute_deltas(
    results: list[dict[str, Any]], baseline_name: str | None = None
) -> dict[str, Any]:
    """Attach relative speedups and phase deltas against a chosen baseline run."""
    by_name = {r["name"]: r for r in results}
    base = by_name.get(baseline_name) if baseline_name else None
    if base is None:
        for r in results:
            if r.get("status") == "ok" and r.get("throughput", {}).get(
                "warm_decisions_per_s"
            ):
                base = r
                break
    if base is None or not base.get("throughput", {}).get("warm_decisions_per_s"):
        return {"baseline": None, "deltas": {}}

    base_dps = base["throughput"]["warm_decisions_per_s"]
    base_wall = base["throughput"]["wall_s"]
    base_us = base.get("phases", {}).get("us_per_decision", {})

    deltas: dict[str, Any] = {}
    for r in results:
        tp = r.get("throughput", {})
        dps = tp.get("warm_decisions_per_s")
        us = r.get("phases", {}).get("us_per_decision", {})
        if not dps:
            deltas[r["name"]] = {"speedup_vs_baseline": None}
            continue
        delta_entry: dict[str, Any] = {
            "speedup_vs_baseline": round(dps / base_dps, 4),
            "dps_delta": round(dps - base_dps, 2),
            "wall_ratio_vs_baseline": (
                round(tp["wall_s"] / base_wall, 4)
                if tp.get("wall_s") and base_wall
                else None
            ),
            "us_deltas": {},
        }
        for key in ("total", "sim", "infer", "ppo", "ppo_grad", "ppo_opt", "overlap"):
            a, b = us.get(key), base_us.get(key)
            if a is not None and b is not None:
                delta_entry["us_deltas"][key] = round(a - b, 1)
        deltas[r["name"]] = delta_entry
    return {"baseline": base["name"], "deltas": deltas}


def _fmt(val: Any, fmt: str = ".1f", default: str = "-") -> str:
    if val is None:
        return default
    if isinstance(val, (int, float)) and not isinstance(val, bool):
        if not math.isfinite(val):
            return "NaN"
        return format(val, fmt)
    return str(val)


def render_markdown_report(
    results: list[dict[str, Any]],
    comparison: dict[str, Any],
    *,
    title: str = "AlphaArena Training Optimization Comparison",
    parity_rows: list[dict[str, Any]] | None = None,
) -> str:
    """Format a concise Markdown report covering throughput, phases/overlap, and learning quality."""
    baseline = comparison.get("baseline")
    deltas = comparison.get("deltas", {})
    lines = [f"# {title}", ""]
    if baseline:
        lines.append(f"Baseline: `{baseline}`")
        lines.append("")

    # Table 1: Throughput & reliability
    lines.append("## 1. Throughput, Wall Time & Rejections")
    lines.append("")
    lines.append(
        "| Run | Status | Wall (s) | Warmup (s) | Warm (s) | Warm Steps | Warm dec/s | Speedup | Rej/Stale | Errors | Overlap (s) | Bottleneck |"
    )
    lines.append("|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---|")
    for r in results:
        tp = r.get("throughput", {})
        rej = r.get("rejected", {})
        ov = r.get("phases", {}).get("overlap", {})
        d = deltas.get(r["name"], {})
        spd = (
            f"{d['speedup_vs_baseline']:.2f}x" if d.get("speedup_vs_baseline") else "-"
        )
        rej_str = (
            f"{rej.get('discarded_steps_total', 0)}/{rej.get('stale_steps_total', 0)}"
            if rej
            else "-"
        )
        ov_str = f"{ov.get('overlap_total_s', 0.0):.2f}" if ov else "-"
        lines.append(
            f"| `{r['name']}` | {r.get('status', '?')} "
            f"| {_fmt(tp.get('wall_s'), '.2f')} "
            f"| {_fmt(tp.get('startup_and_warmup_s'), '.2f')} "
            f"| {_fmt(tp.get('warm_wall_s'), '.2f')} "
            f"| {_fmt(tp.get('warm_trained_decisions'), ',d')} "
            f"| {_fmt(tp.get('warm_decisions_per_s'), '.1f')} "
            f"| {spd} "
            f"| {rej_str} "
            f"| {_fmt(rej.get('errors_total'), 'd')} "
            f"| {ov_str} "
            f"| {tp.get('bottleneck', '-')} |"
        )
    lines.append("")

    lines.append("## Elapsed rates and transformer workload")
    lines.append("")
    lines.append(
        "Warm rates above use summed update times. The elapsed rates below also include "
        "time between updates. The middle interval excludes warmup and the last update, "
        "when concurrent inference may have stopped. With overlap, collection and PPO "
        "are labeled balanced when their durations differ by at most 5% of the longer one."
    )
    lines.append("")
    lines.append(
        "| Run | Warm elapsed dec/s | Middle dec/s | Input rows/frame | Transformer rows/frame |"
    )
    lines.append("|---|---:|---:|---:|---:|")
    for r in results:
        tp = r.get("throughput", {})
        lines.append(
            f"| `{r['name']}` | {_fmt(tp.get('warm_elapsed_decisions_per_s'), '.1f')} "
            f"| {_fmt(tp.get('middle_decisions_per_s'), '.1f')} "
            f"| {_fmt(tp.get('input_tokens_per_frame'), '.2f')} "
            f"| {_fmt(tp.get('trunk_rows_per_frame'), '.2f')} |"
        )
    lines.append("")

    # Table 2: Phase costs (us/decision)
    lines.append("## 2. Phase Costs (µs per warm trained decision)")
    lines.append("")
    lines.append(
        "Sim includes the adapter and IPC. Sim and inference are actor means. "
        "The slowest actor and PPO can run concurrently. Collect is the learner's "
        "remaining wait. The ceilings assume the remaining work takes the same time."
    )
    lines.append("")
    lines.append(
        "| Run | Total µs | Sim µs | Infer µs | Slowest actor µs | Collect µs | PPO µs | Grad µs | Opt µs | DevBwd µs | HeadBwd µs | EmbBwd µs | Overlap µs | Zero-Sim Ceiling | PPO-Only Ceiling |"
    )
    lines.append(
        "|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|"
    )
    for r in results:
        us = r.get("phases", {}).get("us_per_decision", {})
        tp = r.get("throughput", {})
        if not us:
            lines.append(
                f"| `{r['name']}` | - | - | - | - | - | - | - | - | - | - | - | - | - | - |"
            )
            continue
        lines.append(
            f"| `{r['name']}` "
            f"| {_fmt(us.get('total'), '.0f')} "
            f"| {_fmt(us.get('sim'), '.0f')} "
            f"| {_fmt(us.get('infer'), '.0f')} "
            f"| {_fmt(us.get('slowest_job'), '.0f')} "
            f"| {_fmt(us.get('collect'), '.0f')} "
            f"| {_fmt(us.get('ppo'), '.0f')} "
            f"| {_fmt(us.get('ppo_grad'), '.0f')} "
            f"| {_fmt(us.get('ppo_opt'), '.0f')} "
            f"| {_fmt(us.get('dev_bwd'), '.0f')} "
            f"| {_fmt(us.get('head_bwd'), '.0f')} "
            f"| {_fmt(us.get('embed_bwd'), '.0f')} "
            f"| {_fmt(us.get('overlap'), '.0f')} "
            f"| {_fmt(tp.get('zero_sim_ceiling_dps'), '.0f')}/s "
            f"| {_fmt(tp.get('ppo_only_ceiling_dps'), '.0f')}/s |"
        )
    lines.append("")

    # Table 3: Learning & quality validation
    lines.append("## 3. Learning & Quality Validation")
    lines.append("")
    lines.append(
        "| Run | Quality | loss_v (v1→vN) | EV (v1→vN) | Entropy (v1→vN) | Max KL | Max Clip | GradNorm (v1→vN) | Floor | OptSteps | GPU Contention |"
    )
    lines.append("|---|---|---|---|---|---:|---:|---|---:|---:|---|")
    for r in results:
        lrn = r.get("learning", {})
        q = r.get("quality", {})
        gm = r.get("gpu_monitor", {})
        if not lrn:
            reason = r.get("failure_reason", "failed")
            lines.append(
                f"| `{r['name']}` | FAIL ({reason}) | - | - | - | - | - | - | - | - | - |"
            )
            continue
        q_str = (
            "PASS"
            if q.get("passed")
            else f"FAIL ({','.join(q.get('hard_failures', []))})"
        )
        if q.get("warnings"):
            q_str += f" [warn: {','.join(q['warnings'])}]"
        lv = f"{_fmt(lrn.get('loss_v_first'), '.3f')}→{_fmt(lrn.get('loss_v_last'), '.4f')}"
        ev = f"{_fmt(lrn.get('ev_first'), '.3f')}→{_fmt(lrn.get('ev_last'), '.3f')}"
        ent = f"{_fmt(lrn.get('entropy_first'), '.3f')}→{_fmt(lrn.get('entropy_last'), '.3f')}"
        gn = f"{_fmt(lrn.get('grad_norm_first'), '.2f')}→{_fmt(lrn.get('grad_norm_last'), '.2f')}"
        cont = (
            "YES"
            if gm.get("contention_detected")
            else ("clean" if gm.get("sample_count") else "n/a")
        )
        lines.append(
            f"| `{r['name']}` | {q_str} | {lv} | {ev} | {ent} "
            f"| {_fmt(lrn.get('approx_kl_max'), '.5f')} "
            f"| {_fmt(lrn.get('clip_frac_max'), '.4f')} "
            f"| {gn} "
            f"| {_fmt(lrn.get('mean_floor_warm'), '.2f')} "
            f"| {_fmt(lrn.get('optimizer_steps_total'), 'd')} "
            f"| {cont} |"
        )
    lines.append("")

    if parity_rows:
        lines.append("## 4. Checkpoint Parameter Parity")
        lines.append("")
        lines.append(
            "| Pair | Steps | Params | Identical | Max Abs Diff | Rel L2 Diff |"
        )
        lines.append("|---|---:|---:|---|---:|---:|")
        for pr in parity_rows:
            if not pr.get("ok"):
                lines.append(
                    f"| `{pr['pair']}` | - | - | FAIL ({pr.get('error')}) | - | - |"
                )
            else:
                lines.append(
                    f"| `{pr['pair']}` | {pr['step_a']}/{pr['step_b']} "
                    f"| {pr['param_count']:,} | {'yes' if pr['identical_bytes'] else 'no'} "
                    f"| {pr['max_abs_diff']:.3e} | {pr['rel_l2_diff']:.3e} |"
                )
        lines.append("")

    failed = [r for r in results if r.get("status") != "ok"]
    if failed:
        lines.append("## Failures & Warnings")
        lines.append("")
        for r in failed:
            lines.append(
                f"- `{r['name']}` ({r.get('status')}): {r.get('failure_reason')}"
            )
        lines.append("")

    return "\n".join(lines)


def validate_quiet_logs(quiet_dir: Path = DEFAULT_QUIET_DIR) -> dict[str, Any]:
    """Validate harness analysis against runs/sts2-pilot/gpu-review/quiet and its stats.json."""
    stats_path = quiet_dir / "stats.json"
    expected_stats = json.loads(stats_path.read_text()) if stats_path.is_file() else {}
    run_dirs = sorted(p.parent for p in quiet_dir.glob("*/metrics.jsonl"))
    results: list[dict[str, Any]] = []
    mismatches: list[str] = []

    for rdir in run_dirs:
        rep = analyze_run_dir(
            rdir, warmup_updates=1, expected_updates=5, check_checkpoint=True
        )
        results.append(rep)
        exp = expected_stats.get(rdir.name)
        if exp:
            tp = rep["throughput"]
            ph = rep["phases"]["warm_s"]
            rej = rep["rejected"]
            checks = [
                ("steps", tp["warm_trained_decisions"], exp["steps"], 0.0),
                ("sec", tp["warm_wall_s"], exp["sec"], 1e-3),
                ("rate", tp["warm_decisions_per_s"], exp["rate"], 1e-2),
                ("sim", ph["sim"], exp["sim"], 1e-3),
                ("infer", ph["infer"], exp["infer"], 1e-3),
                ("ppo", ph["ppo"], exp["ppo"], 1e-3),
                ("other", ph["other_stats_py"], exp["other"], 1e-3),
                ("opt", ph["ppo_opt"], exp["opt"], 1e-3),
                ("ceiling", tp["zero_sim_ceiling_dps"], exp["ceiling"], 5e-2),
                ("ppo_only", tp["ppo_only_ceiling_dps"], exp["ppo_only"], 5e-2),
                ("discarded", rej["discarded_steps_total"], exp["discarded"], 0.0),
                ("errors", rej["errors_total"], exp["errors"], 0.0),
                ("games", tp["games_total"], exp["games"], 0.0),
            ]
            for label, got, want, tol in checks:
                if got is None or abs(float(got) - float(want)) > tol:
                    mismatches.append(f"{rdir.name}.{label}: got={got} want={want}")
            if (
                "checkpoint_sha256" in exp
                and rep.get("checkpoint", {}).get("file_sha256")
                != exp["checkpoint_sha256"]
            ):
                mismatches.append(f"{rdir.name}.checkpoint_sha256 mismatch")

    parity_pairs = [
        ("base12", "grouped12"),
        ("pooled12", "combined12"),
        ("base12", "pooled12"),
        ("base12", "base12b"),
        ("combined12", "combined12b"),
    ]
    parity_rows = []
    for a, b in parity_pairs:
        pa = quiet_dir / a / "checkpoints/latest.aa"
        pb = quiet_dir / b / "checkpoints/latest.aa"
        if pa.is_file() and pb.is_file():
            cmp_res = compare_checkpoints(pa, pb)
            cmp_res["pair"] = f"{a} vs {b}"
            parity_rows.append(cmp_res)
            if not cmp_res.get("ok"):
                mismatches.append(f"parity {a} vs {b}: {cmp_res.get('error')}")

    comparison = compute_deltas(results, baseline_name="base12b")
    return {
        "quiet_dir": str(quiet_dir),
        "validated_runs": len(results),
        "stats_json_matched": len(mismatches) == 0,
        "mismatches": mismatches,
        "results": results,
        "comparison": comparison,
        "parity": parity_rows,
    }


def load_spec_file(path: Path) -> list[VariantSpec]:
    """Load variant definitions from a JSON or TOML file."""
    text = path.read_text()
    if path.suffix.lower() == ".toml":
        data = tomllib.loads(text)
    else:
        data = json.loads(text)
    variants_raw = (
        data["variants"] if isinstance(data, dict) and "variants" in data else data
    )
    if not isinstance(variants_raw, list):
        raise TypeError(
            "spec file must contain a list of variants or a 'variants' array"
        )
    return [VariantSpec.from_dict(item) for item in variants_raw]


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="cmd", required=True)

    p_val = sub.add_parser(
        "validate-quiet", help="Validate harness against quiet baseline logs"
    )
    p_val.add_argument("--quiet-dir", type=Path, default=DEFAULT_QUIET_DIR)
    p_val.add_argument("--json-out", type=Path)
    p_val.add_argument("--md-out", type=Path)

    p_ana = sub.add_parser(
        "analyze", help="Analyze and compare existing run directories"
    )
    p_ana.add_argument("runs", type=Path, nargs="+")
    p_ana.add_argument("--baseline", default=None)
    p_ana.add_argument("--warmup", type=int, default=1)
    p_ana.add_argument("--json-out", type=Path)
    p_ana.add_argument("--md-out", type=Path)
    p_ana.add_argument("--title", default="AlphaArena Training Comparison")

    p_run = sub.add_parser(
        "run", help="Run configured variants under GPU flock and compare"
    )
    p_run.add_argument(
        "--spec", type=Path, required=True, help="JSON or TOML variant spec file"
    )
    p_run.add_argument(
        "--out-dir", type=Path, required=True, help="Unique output directory"
    )
    p_run.add_argument("--baseline", default=None)
    p_run.add_argument(
        "--lock", default=DEFAULT_LOCK_PATH, help="flock file path (empty to disable)"
    )
    p_run.add_argument("--skip-headroom", action="store_true")
    p_run.add_argument("--title", default="AlphaArena Optimization Run Comparison")

    p_par = sub.add_parser(
        "parity", help="Compare learned parameters of two .aa checkpoints"
    )
    p_par.add_argument("ckpt_a", type=Path)
    p_par.add_argument("ckpt_b", type=Path)

    args = parser.parse_args(argv)

    if args.cmd == "validate-quiet":
        payload = validate_quiet_logs(args.quiet_dir)
        md = render_markdown_report(
            payload["results"],
            payload["comparison"],
            title="Validation Against runs/sts2-pilot/gpu-review/quiet",
            parity_rows=payload["parity"],
        )
        print(md)
        print(
            f"\nstats.json parity: {'PASS' if payload['stats_json_matched'] else 'FAIL'} "
            f"({payload['validated_runs']} runs, {len(payload['mismatches'])} mismatches)"
        )
        if payload["mismatches"]:
            for m in payload["mismatches"]:
                print(f"  MISMATCH: {m}")
        if args.json_out:
            args.json_out.parent.mkdir(parents=True, exist_ok=True)
            args.json_out.write_text(json.dumps(payload, indent=2) + "\n")
        if args.md_out:
            args.md_out.parent.mkdir(parents=True, exist_ok=True)
            args.md_out.write_text(md + "\n")
        return 0 if payload["stats_json_matched"] else 1

    if args.cmd == "analyze":
        results = [
            analyze_run_dir(rdir, warmup_updates=args.warmup, check_checkpoint=True)
            for rdir in args.runs
        ]
        comparison = compute_deltas(results, baseline_name=args.baseline)
        md = render_markdown_report(results, comparison, title=args.title)
        print(md)
        payload = {"results": results, "comparison": comparison}
        if args.json_out:
            args.json_out.parent.mkdir(parents=True, exist_ok=True)
            args.json_out.write_text(json.dumps(payload, indent=2) + "\n")
        if args.md_out:
            args.md_out.parent.mkdir(parents=True, exist_ok=True)
            args.md_out.write_text(md + "\n")
        return 0 if all(r.get("status") == "ok" for r in results) else 1

    if args.cmd == "run":
        specs = load_spec_file(args.spec)
        args.out_dir.mkdir(parents=True, exist_ok=True)
        results: list[dict[str, Any]] = []
        for spec in specs:
            print(f"[harness] running/loading variant: {spec.name}", flush=True)
            res = execute_variant(
                spec,
                args.out_dir,
                lock_path=args.lock,
                skip_headroom_check=args.skip_headroom,
            )
            results.append(res)
            tp = res.get("throughput", {})
            print(
                f"[harness] {spec.name}: status={res.get('status')} "
                f"wall={tp.get('wall_s')}s warm_dps={tp.get('warm_decisions_per_s')}",
                flush=True,
            )
        comparison = compute_deltas(results, baseline_name=args.baseline)
        md = render_markdown_report(results, comparison, title=args.title)
        (args.out_dir / "report.json").write_text(
            json.dumps({"results": results, "comparison": comparison}, indent=2) + "\n"
        )
        (args.out_dir / "report.md").write_text(md + "\n")
        print("\n" + md)
        return 0 if all(r.get("status") == "ok" for r in results) else 1

    if args.cmd == "parity":
        res = compare_checkpoints(args.ckpt_a, args.ckpt_b)
        print(json.dumps(res, indent=2))
        return 0 if res.get("ok") else 1

    return 1


if __name__ == "__main__":
    sys.exit(main())
