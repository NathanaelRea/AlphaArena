"""Game profiling, bottleneck diagnosis, experiment proposals, and history recommendations.

Implements AlphaArena v1 discovery capabilities:
- #3: Machine-readable game profile via the v1 simulator interface (bounded random & reference play,
  observation sizes, rewards, progress/repetition, throughput, snapshot cost, capabilities,
  hidden information, randomness, multiplayer, uncertainty, and missing signals).
- #12: Bottleneck diagnosis and ranked experiment proposals from plateau/mistake/training reports,
  distinguishing diagnoses from hypotheses and guarding against misleading signals.
- #23: History-informed recipe recommendations using profile similarity with compatibility filtering,
  provenance, cold-start baseline, exploration retention, disable switch, and held-out evaluation
  with leakage prevention and negative-transfer tracking.

Pure Python 3.11+ standard library only; invokes `./alphaarena` native Mojo commands when available.
"""

from __future__ import annotations

import hashlib
import json
import math
import os
import random
import sqlite3
import struct
import subprocess
import tempfile
import time
import tomllib
from collections import Counter
from dataclasses import dataclass
from pathlib import Path
from typing import Any, Callable, Iterable

# ---------------------------------------------------------------------------
# Protocol & Schema Constants
# ---------------------------------------------------------------------------

FRAME_MAGIC = 0x31464141  # "AAF1"
ALL_V1_CAPABILITIES = (
    "deterministic_seed",
    "snapshot_restore",
    "reference_bot",
    "json_frames",
    "describe",
)
VALID_OBJECTIVES = ("win-rate", "score", "training-efficiency", "single-pass", "strongest")
NON_TEST_SPLITS = ("selection", "confirmation", "validation", "held-out", "held_out", "dev")
TEST_SPLITS = ("test", "final", "final-test", "final_test", "reserved")

OP_SCHEMA = 1
OP_NEW = 2
OP_RESET = 3
OP_STEP = 4
OP_ENCODE = 5
OP_STEP_ENCODE = 6
OP_SNAPSHOT = 7
OP_RESTORE = 8
OP_RELEASE = 9
OP_REFERENCE = 10
OP_LAST_ERROR = 11
OP_DESCRIBE = 12
OP_ENCODE_JSON = 13
OP_CLOSE = 14


# ---------------------------------------------------------------------------
# Config & Native CLI Helpers
# ---------------------------------------------------------------------------


def load_config(path: str | Path) -> dict[str, Any]:
    """Load an AlphaArena TOML config and attach its resolved `_path`."""
    resolved = Path(path).resolve()
    with resolved.open("rb") as handle:
        cfg = tomllib.load(handle)
    cfg["_path"] = str(resolved)
    return cfg


def _normalize_config(config: dict[str, Any] | str | Path) -> dict[str, Any]:
    if isinstance(config, (str, Path)):
        return load_config(config)
    if not isinstance(config, dict):
        raise TypeError("config must be a dict from tomllib (with optional _path) or a path")
    out = dict(config)
    if "_path" not in out and "_config_path" in out:
        out["_path"] = out["_config_path"]
    return out


def _repo_root() -> Path:
    return Path(__file__).resolve().parent.parent


def _find_alphaarena_bin(alphaarena_bin: str | Path | None = None) -> Path | None:
    candidates: list[Path] = []
    if alphaarena_bin is not None:
        candidates.append(Path(alphaarena_bin))
    candidates.extend(
        [
            Path.cwd() / "alphaarena",
            _repo_root() / "alphaarena",
            Path.cwd() / "target" / "release" / "alphaarena",
            _repo_root() / "target" / "release" / "alphaarena",
        ]
    )
    for candidate in candidates:
        if candidate.is_file() and os.access(candidate, os.X_OK):
            return candidate.resolve()
    return None


def _toml_scalar(value: Any) -> str:
    if isinstance(value, bool):
        return "true" if value else "false"
    if isinstance(value, int):
        return str(value)
    if isinstance(value, float):
        if not math.isfinite(value):
            raise ValueError(f"Non-finite TOML float: {value}")
        return repr(value)
    if isinstance(value, str):
        return json.dumps(value)
    if isinstance(value, (list, tuple)):
        return "[" + ", ".join(_toml_scalar(item) for item in value) + "]"
    raise TypeError(f"Unsupported TOML scalar type: {type(value).__name__}")


def _toml_key(key: str) -> str:
    if key and all(ch.isalnum() or ch in ("_", "-") for ch in key):
        return key
    return json.dumps(key)


def _dump_toml(data: dict[str, Any]) -> str:
    lines: list[str] = []

    def emit_table(prefix: list[str], table: dict[str, Any]) -> None:
        scalars: list[tuple[str, Any]] = []
        subtables: list[tuple[str, dict[str, Any]]] = []
        array_tables: list[tuple[str, list[dict[str, Any]]]] = []
        for k, v in table.items():
            if not prefix and k.startswith("_"):
                continue
            if v is None:
                continue
            if isinstance(v, dict):
                subtables.append((k, v))
            elif isinstance(v, list) and v and all(isinstance(item, dict) for item in v):
                array_tables.append((k, v))
            else:
                scalars.append((k, v))
        if prefix and (scalars or (not subtables and not array_tables)):
            lines.append("[" + ".".join(_toml_key(p) for p in prefix) + "]")
        for k, v in scalars:
            lines.append(f"{_toml_key(k)} = {_toml_scalar(v)}")
        if scalars:
            lines.append("")
        for k, items in array_tables:
            header = ".".join(_toml_key(p) for p in (*prefix, k))
            for item in items:
                lines.append(f"[[{header}]]")
                for ik, iv in item.items():
                    if iv is not None:
                        lines.append(f"{_toml_key(ik)} = {_toml_scalar(iv)}")
                lines.append("")
        for k, sub in subtables:
            emit_table([*prefix, k], sub)

    emit_table([], data)
    return "\n".join(lines).strip() + "\n"


def _config_file_for_cli(cfg: dict[str, Any]) -> tuple[Path, Path | None]:
    """Return (config_path, temp_path_to_cleanup_or_None)."""
    raw_path = cfg.get("_path")
    if isinstance(raw_path, (str, Path)) and Path(raw_path).is_file():
        return Path(raw_path).resolve(), None
    fd, tmp_name = tempfile.mkstemp(prefix="aa_discovery_", suffix=".toml")
    os.close(fd)
    tmp_path = Path(tmp_name)
    tmp_path.write_text(_dump_toml(cfg), encoding="utf-8")
    return tmp_path, tmp_path


def _cfg_get(cfg: dict[str, Any], dotted: str, default: Any = None) -> Any:
    cur: Any = cfg
    for part in dotted.split("."):
        if isinstance(cur, dict) and part in cur:
            cur = cur[part]
        else:
            return default
    return cur


def _canonical_schema_hash(schema: dict[str, Any]) -> str:
    clean = {k: v for k, v in schema.items() if k != "hash"}
    encoded = json.dumps(clean, sort_keys=True, separators=(",", ":"), ensure_ascii=False).encode("utf-8")
    return hashlib.sha256(encoded).hexdigest()


# ---------------------------------------------------------------------------
# Statistics Helpers (Stdlib Only)
# ---------------------------------------------------------------------------


def _percentile(sorted_vals: list[float], p: float) -> float:
    if not sorted_vals:
        return 0.0
    if len(sorted_vals) == 1:
        return float(sorted_vals[0])
    pos = p * (len(sorted_vals) - 1)
    lo = int(math.floor(pos))
    hi = min(len(sorted_vals) - 1, lo + 1)
    frac = pos - lo
    return float(sorted_vals[lo] * (1.0 - frac) + sorted_vals[hi] * frac)


def _wilson_ci95(successes: float, total: int) -> list[float]:
    if total <= 0:
        return [0.0, 1.0]
    p = max(0.0, min(1.0, successes / total))
    z = 1.959963984540054
    z2 = z * z
    denom = 1.0 + z2 / total
    center = (p + z2 / (2.0 * total)) / denom
    margin = (z / denom) * math.sqrt((p * (1.0 - p) + z2 / (4.0 * total)) / total)
    return [round(max(0.0, center - margin), 6), round(min(1.0, center + margin), 6)]


def summarize_distribution(values: Iterable[float]) -> dict[str, Any]:
    """Summarize numeric samples with quantiles, standard error, and 95% CI."""
    nums = [float(v) for v in values if isinstance(v, (int, float)) and not isinstance(v, bool) and math.isfinite(v)]
    n = len(nums)
    if n == 0:
        return {
            "count": 0,
            "mean": None,
            "std": None,
            "se": None,
            "ci95": [None, None],
            "min": None,
            "p10": None,
            "p50": None,
            "p90": None,
            "p95": None,
            "max": None,
        }
    nums.sort()
    mean = math.fsum(nums) / n
    if n > 1:
        var = math.fsum((x - mean) ** 2 for x in nums) / (n - 1)
        std = math.sqrt(max(0.0, var))
        se = std / math.sqrt(n)
    else:
        std = 0.0
        se = 0.0
    half = 1.959963984540054 * se
    return {
        "count": n,
        "mean": round(mean, 6),
        "std": round(std, 6),
        "se": round(se, 6),
        "ci95": [round(mean - half, 6), round(mean + half, 6)],
        "min": round(nums[0], 6),
        "p10": round(_percentile(nums, 0.10), 6),
        "p50": round(_percentile(nums, 0.50), 6),
        "p90": round(_percentile(nums, 0.90), 6),
        "p95": round(_percentile(nums, 0.95), 6),
        "max": round(nums[-1], 6),
    }


def _proportion_summary(successes: float, total: int) -> dict[str, Any]:
    if total <= 0:
        return {"count": 0, "successes": 0.0, "rate": None, "se": None, "ci95": [None, None]}
    rate = max(0.0, min(1.0, successes / total))
    se = math.sqrt(max(0.0, rate * (1.0 - rate)) / total)
    return {
        "count": total,
        "successes": round(float(successes), 6),
        "rate": round(rate, 6),
        "se": round(se, 6),
        "ci95": _wilson_ci95(successes, total),
    }


# ---------------------------------------------------------------------------
# v1 Wire Protocol Simulator Client (Stdlib Only)
# ---------------------------------------------------------------------------


@dataclass
class DecodedFrame:
    """Decoded AlphaArena v1 binary frame with observation & repetition summaries."""

    to_play: int
    n_actions: int
    byte_length: int
    entity_counts: list[int]
    entity_ids: list[list[int]]
    entity_fields: list[list[float]]
    action_types: list[int]
    action_ids: list[int]
    action_slots: list[int]
    action_fields: list[float]
    raw_bytes: bytes
    public_obs_hash: str


class SimulatorError(RuntimeError):
    """Raised when a simulator protocol call fails."""


def _schema_layout(schema: dict[str, Any]) -> dict[str, Any]:
    entity_types = schema.get("entity_types") or []
    action_types = schema.get("action_types") or []
    action_fields = schema.get("action_fields") or []
    max_slots = max((len(at.get("slots") or []) for at in action_types), default=0)
    players_spec = schema.get("players") or {"min": 1, "max": 1}
    max_players = int(players_spec.get("max", 1))
    min_players = int(players_spec.get("min", 1))
    scalars = (schema.get("outcome") or {}).get("scalars") or []
    scalar_names = [s["name"] if isinstance(s, dict) else str(s) for s in scalars]

    entity_field_counts = [len(et.get("fields") or []) for et in entity_types]
    entity_public_indices: list[list[int]] = []
    entity_field_index: dict[str, tuple[int, int]] = {}
    privileged_fields: list[str] = []
    hint_groups: set[str] = set()

    for et_idx, et in enumerate(entity_types):
        et_name = et["name"]
        pub_idx: list[int] = []
        for f_idx, field in enumerate(et.get("fields") or []):
            f_name = field["name"]
            entity_field_index[f"{et_name}.{f_name}"] = (et_idx, f_idx)
            if field.get("privileged"):
                privileged_fields.append(f"{et_name}.{f_name}")
            else:
                pub_idx.append(f_idx)
            hg = field.get("hint_group")
            if hg:
                hint_groups.add(str(hg))
        entity_public_indices.append(pub_idx)

    action_public_indices: list[int] = []
    action_field_names: list[str] = []
    for f_idx, field in enumerate(action_fields):
        f_name = field["name"]
        action_field_names.append(f_name)
        if field.get("privileged"):
            privileged_fields.append(f"actions.{f_name}")
        else:
            action_public_indices.append(f_idx)
        hg = field.get("hint_group")
        if hg:
            hint_groups.add(str(hg))

    return {
        "n_entity_types": len(entity_types),
        "entity_names": [et["name"] for et in entity_types],
        "entity_capacities": [int(et.get("capacity", 0)) for et in entity_types],
        "entity_field_counts": entity_field_counts,
        "entity_public_indices": entity_public_indices,
        "entity_field_index": entity_field_index,
        "max_slots": max_slots,
        "n_action_fields": len(action_fields),
        "action_field_names": action_field_names,
        "action_public_indices": action_public_indices,
        "action_type_names": [at["name"] for at in action_types],
        "min_players": min_players,
        "max_players": max_players,
        "scalar_names": scalar_names,
        "n_scalars": len(scalar_names),
        "privileged_fields": sorted(privileged_fields),
        "hint_groups": sorted(hint_groups),
    }


def decode_frame_batch(schema: dict[str, Any], payload: bytes, layout: dict[str, Any] | None = None) -> list[DecodedFrame]:
    """Decode a v1 binary frame batch payload."""
    lay = layout or _schema_layout(schema)
    if len(payload) < 4:
        raise SimulatorError("Truncated frame batch header")
    (n_frames,) = struct.unpack_from("<I", payload, 0)
    offset = 4
    frames: list[DecodedFrame] = []
    n_et_expected = lay["n_entity_types"]
    f_counts = lay["entity_field_counts"]
    ent_pub = lay["entity_public_indices"]
    act_pub = lay["action_public_indices"]
    max_slots = lay["max_slots"]
    n_act_fields = lay["n_action_fields"]

    for _ in range(n_frames):
        start = offset
        if offset + 20 > len(payload):
            raise SimulatorError("Truncated frame header")
        magic, byte_len, n_et, n_actions, to_play = struct.unpack_from("<5I", payload, offset)
        offset += 20
        if magic != FRAME_MAGIC:
            raise SimulatorError(f"Invalid frame magic: {magic:#x}")
        if n_et != n_et_expected:
            raise SimulatorError(f"Frame entity type count {n_et} != schema {n_et_expected}")
        if start + byte_len > len(payload):
            raise SimulatorError("Truncated frame body")
        counts = list(struct.unpack_from(f"<{n_et}I", payload, offset)) if n_et else []
        offset += 4 * n_et

        entity_ids: list[list[int]] = []
        entity_fields: list[list[float]] = []
        hasher = hashlib.sha256()
        hasher.update(struct.pack("<2I", to_play, n_actions))
        if counts:
            hasher.update(struct.pack(f"<{n_et}I", *counts))

        for t_idx, cnt in enumerate(counts):
            if cnt:
                ids = list(struct.unpack_from(f"<{cnt}i", payload, offset))
                offset += 4 * cnt
                hasher.update(struct.pack(f"<{cnt}i", *ids))
            else:
                ids = []
            entity_ids.append(ids)

            fc = f_counts[t_idx]
            total_f = cnt * fc
            if total_f:
                vals = list(struct.unpack_from(f"<{total_f}f", payload, offset))
                offset += 4 * total_f
                pub_cols = ent_pub[t_idx]
                if len(pub_cols) == fc:
                    hasher.update(payload[offset - 4 * total_f : offset])
                elif pub_cols:
                    pub_vals = [vals[r * fc + c] for r in range(cnt) for c in pub_cols]
                    hasher.update(struct.pack(f"<{len(pub_vals)}f", *pub_vals))
            else:
                vals = []
            entity_fields.append(vals)

        if n_actions:
            a_types = list(struct.unpack_from(f"<{n_actions}i", payload, offset))
            offset += 4 * n_actions
            a_ids = list(struct.unpack_from(f"<{n_actions}i", payload, offset))
            offset += 4 * n_actions
            n_slot_vals = n_actions * max_slots
            a_slots = list(struct.unpack_from(f"<{n_slot_vals}i", payload, offset)) if n_slot_vals else []
            offset += 4 * n_slot_vals
            n_af_vals = n_actions * n_act_fields
            a_fields = list(struct.unpack_from(f"<{n_af_vals}f", payload, offset)) if n_af_vals else []
            offset += 4 * n_af_vals

            hasher.update(struct.pack(f"<{n_actions}i", *a_types))
            hasher.update(struct.pack(f"<{n_actions}i", *a_ids))
            if a_slots:
                hasher.update(struct.pack(f"<{n_slot_vals}i", *a_slots))
            if n_af_vals:
                if len(act_pub) == n_act_fields:
                    hasher.update(payload[offset - 4 * n_af_vals : offset])
                elif act_pub:
                    pub_af = [a_fields[r * n_act_fields + c] for r in range(n_actions) for c in act_pub]
                    hasher.update(struct.pack(f"<{len(pub_af)}f", *pub_af))
        else:
            a_types, a_ids, a_slots, a_fields = [], [], [], []

        raw_bytes = bytes(payload[start : start + byte_len])
        offset = start + byte_len
        frames.append(
            DecodedFrame(
                to_play=int(to_play),
                n_actions=int(n_actions),
                byte_length=int(byte_len),
                entity_counts=counts,
                entity_ids=entity_ids,
                entity_fields=entity_fields,
                action_types=a_types,
                action_ids=a_ids,
                action_slots=a_slots,
                action_fields=a_fields,
                raw_bytes=raw_bytes,
                public_obs_hash=hasher.hexdigest()[:24],
            )
        )
    return frames


class SimulatorClient:
    """Stdlib client for the AlphaArena v1 binary pipe simulator protocol."""

    def __init__(self, command: list[str], cwd: str | Path | None = None) -> None:
        self._command = list(command)
        self._proc = subprocess.Popen(
            self._command,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            cwd=str(cwd) if cwd is not None else None,
        )
        self._schema: dict[str, Any] | None = None
        self._layout: dict[str, Any] | None = None
        self._closed = False

    @classmethod
    def from_config(
        cls,
        config: dict[str, Any] | str | Path,
        *,
        alphaarena_bin: str | Path | None = None,
    ) -> tuple["SimulatorClient", Path | None]:
        """Open a simulator client for any AlphaArena config.

        For `kind = "pipe"` configs with an explicit `command`, speaks directly to the
        pipe simulator command. For all other configs (`mojo`, `capi`, `socket`), wraps
        the simulator via `./alphaarena serve CONFIG --stdio`.
        """
        cfg = _normalize_config(config)
        sim_cfg = cfg.get("simulator") or {}
        kind = str(sim_cfg.get("kind") or "mojo")
        command = sim_cfg.get("command")
        if kind == "pipe" and isinstance(command, list) and command:
            return cls([str(x) for x in command]), None
        binary = _find_alphaarena_bin(alphaarena_bin)
        if binary is None:
            raise SimulatorError("Could not locate executable ./alphaarena binary")
        cfg_path, tmp_path = _config_file_for_cli(cfg)
        try:
            client = cls([str(binary), "serve", str(cfg_path), "--stdio",
                          *(arg for edit in cfg.get("_overrides", []) for arg in ("--set", edit))])
        except Exception:
            if tmp_path is not None and tmp_path.exists():
                tmp_path.unlink(missing_ok=True)
            raise
        return client, tmp_path

    def __enter__(self) -> "SimulatorClient":
        return self

    def __exit__(self, exc_type: Any, exc: Any, tb: Any) -> None:
        self.close()

    def _read_exact(self, n: int) -> bytes:
        assert self._proc.stdout is not None
        chunks = bytearray()
        while len(chunks) < n:
            chunk = self._proc.stdout.read(n - len(chunks))
            if not chunk:
                err = ""
                if self._proc.stderr is not None:
                    try:
                        err = self._proc.stderr.read().decode("utf-8", errors="replace").strip()
                    except Exception:
                        err = ""
                raise SimulatorError(f"Simulator closed stdout unexpectedly ({err or 'EOF'})")
            chunks.extend(chunk)
        return bytes(chunks)

    def _call(self, op: int, payload: bytes = b"") -> bytes:
        if self._closed:
            raise SimulatorError("SimulatorClient is closed")
        assert self._proc.stdin is not None
        header = struct.pack("<II", 4 + len(payload), op)
        self._proc.stdin.write(header)
        if payload:
            self._proc.stdin.write(payload)
        self._proc.stdin.flush()
        resp_header = self._read_exact(8)
        size, status = struct.unpack("<II", resp_header)
        if size < 4 or size > 268435456:
            raise SimulatorError(f"Invalid simulator response size: {size}")
        body = self._read_exact(size - 4) if size > 4 else b""
        if status != 0:
            msg = body.decode("utf-8", errors="replace")
            raise SimulatorError(f"Simulator op {op} failed (status {status}): {msg}")
        return body

    def schema(self) -> dict[str, Any]:
        if self._schema is None:
            raw = self._call(OP_SCHEMA)
            self._schema = json.loads(raw.decode("utf-8"))
            self._layout = _schema_layout(self._schema)
        return self._schema

    @property
    def layout(self) -> dict[str, Any]:
        if self._layout is None:
            self.schema()
        assert self._layout is not None
        return self._layout

    def new(self, n_envs: int, options: dict[str, Any] | None = None) -> None:
        opts = json.dumps(options or {}, separators=(",", ":")).encode("utf-8")
        self._call(OP_NEW, struct.pack("<I", int(n_envs)) + opts)

    def reset_many(self, env_ids: list[int], seeds: list[int], settings: dict[str, Any] | None = None) -> None:
        n = len(env_ids)
        if n != len(seeds):
            raise ValueError("env_ids and seeds must have equal length")
        settings_bytes = json.dumps(settings or {}, separators=(",", ":")).encode("utf-8")
        payload = (
            struct.pack("<I", n)
            + struct.pack(f"<{n}Q", *[int(s) for s in seeds])
            + struct.pack(f"<{n}i", *[int(e) for e in env_ids])
            + settings_bytes
        )
        self._call(OP_RESET, payload)

    def _unpack_step(self, n: int, body: bytes) -> tuple[list[dict[str, Any]], int]:
        lay = self.layout
        p = lay["max_players"]
        k = lay["n_scalars"]
        offset = 0
        done = list(struct.unpack_from(f"<{n}i", body, offset))
        offset += 4 * n
        status = list(struct.unpack_from(f"<{n}i", body, offset))
        offset += 4 * n
        scores_flat = list(struct.unpack_from(f"<{n * p}f", body, offset))
        offset += 4 * n * p
        scalars_flat = list(struct.unpack_from(f"<{n * p * k}f", body, offset)) if (n * p * k) else []
        offset += 4 * n * p * k
        outcomes: list[dict[str, Any]] = []
        for i in range(n):
            sc = scores_flat[i * p : (i + 1) * p]
            if k:
                row_scalars = [
                    scalars_flat[(i * p + seat) * k : (i * p + seat + 1) * k] for seat in range(p)
                ]
            else:
                row_scalars = [[] for _ in range(p)]
            outcomes.append(
                {
                    "done": bool(done[i]),
                    "status": int(status[i]),
                    "scores": sc,
                    "scalars": row_scalars,
                }
            )
        return outcomes, offset

    def step_many(self, env_ids: list[int], actions: list[int]) -> list[dict[str, Any]]:
        n = len(env_ids)
        payload = (
            struct.pack("<I", n)
            + struct.pack(f"<{n}i", *[int(e) for e in env_ids])
            + struct.pack(f"<{n}i", *[int(a) for a in actions])
        )
        body = self._call(OP_STEP, payload)
        outcomes, _ = self._unpack_step(n, body)
        return outcomes

    def encode_frames(self, env_ids: list[int]) -> list[DecodedFrame]:
        n = len(env_ids)
        payload = struct.pack("<I", n) + struct.pack(f"<{n}i", *[int(e) for e in env_ids])
        body = self._call(OP_ENCODE, payload)
        return decode_frame_batch(self.schema(), body, self.layout)

    def step_encode(self, env_ids: list[int], actions: list[int]) -> tuple[list[dict[str, Any]], list[DecodedFrame]]:
        n = len(env_ids)
        payload = (
            struct.pack("<I", n)
            + struct.pack(f"<{n}i", *[int(e) for e in env_ids])
            + struct.pack(f"<{n}i", *[int(a) for a in actions])
        )
        body = self._call(OP_STEP_ENCODE, payload)
        outcomes, offset = self._unpack_step(n, body)
        frames = decode_frame_batch(self.schema(), body[offset:], self.layout)
        return outcomes, frames

    def snapshot_many(self, env_ids: list[int]) -> list[int]:
        n = len(env_ids)
        payload = struct.pack("<I", n) + struct.pack(f"<{n}i", *[int(e) for e in env_ids])
        body = self._call(OP_SNAPSHOT, payload)
        (count,) = struct.unpack_from("<I", body, 0)
        return list(struct.unpack_from(f"<{count}Q", body, 4))

    def restore_many(self, env_ids: list[int], handles: list[int]) -> None:
        n = len(env_ids)
        payload = (
            struct.pack("<I", n)
            + struct.pack(f"<{n}Q", *[int(h) for h in handles])
            + struct.pack(f"<{n}i", *[int(e) for e in env_ids])
        )
        self._call(OP_RESTORE, payload)

    def release_many(self, handles: list[int]) -> None:
        n = len(handles)
        payload = struct.pack("<I", n) + struct.pack(f"<{n}Q", *[int(h) for h in handles])
        self._call(OP_RELEASE, payload)

    def _planning(self, capability: str, opcode: int, payload: bytes, fmt: str) -> tuple:
        if capability not in self.schema().get("capabilities", []):
            raise SimulatorError(f"Simulator lacks capability {capability}")
        data = self._call(opcode, payload)
        if len(data) != struct.calcsize(fmt):
            raise SimulatorError(f"Invalid response size for {capability}")
        return struct.unpack(fmt, data)

    def sample_hidden(self, env: int, seed: int) -> bool:
        """Sample in place. On refusal no rollout may use the unchanged state."""
        payload = struct.pack("<IQi", 1, seed, env)
        sampled, = self._planning("sample_hidden", 15, payload, "<i")
        if sampled not in (0, 1):
            raise SimulatorError("Invalid sampling result")
        return bool(sampled)

    def _key(self, env: int, public: bool) -> int:
        capability = "observation_key" if public else "state_key"
        count, key = self._planning(capability, 17 if public else 16, struct.pack("<Ii", 1, env), "<IQ")
        if count != 1:
            raise SimulatorError("Expected exactly one state key")
        return key

    def observation_key(self, env: int) -> int:
        return self._key(env, True)

    def state_key(self, env: int) -> int:
        return self._key(env, False)

    def terminal_proof(self, env: int) -> tuple[float, ...] | None:
        """None means unknown. Zero is a proven loss for that seat."""
        fmt = f"<i{self.layout['max_players']}f"
        proven, *scores = self._planning("terminal_proof", 18, struct.pack("<Ii", 1, env), fmt)
        if proven not in (0, 1):
            raise SimulatorError("Invalid proof result")
        return tuple(scores) if proven else None

    def heuristic_value(self, env: int) -> tuple[float, ...]:
        fmt = f"<{self.layout['max_players']}f"
        return self._planning("heuristic_value", 19, struct.pack("<Ii", 1, env), fmt)

    def reference_actions(self, env_ids: list[int]) -> list[int]:
        n = len(env_ids)
        payload = struct.pack("<I", n) + struct.pack(f"<{n}i", *[int(e) for e in env_ids])
        body = self._call(OP_REFERENCE, payload)
        return list(struct.unpack_from(f"<{n}i", body, 0))

    def last_error(self, env_id: int) -> str:
        body = self._call(OP_LAST_ERROR, struct.pack("<i", int(env_id)))
        return body.decode("utf-8", errors="replace")

    def describe(self, env_id: int) -> str:
        body = self._call(OP_DESCRIBE, struct.pack("<i", int(env_id)))
        return body.decode("utf-8", errors="replace")

    def encode_json(self, env_ids: list[int]) -> list[dict[str, Any]]:
        n = len(env_ids)
        payload = struct.pack("<I", n) + struct.pack(f"<{n}i", *[int(e) for e in env_ids])
        body = self._call(OP_ENCODE_JSON, payload)
        return json.loads(body.decode("utf-8"))

    def close(self) -> None:
        if self._closed:
            return
        try:
            if self._proc.poll() is None:
                try:
                    self._call(OP_CLOSE)
                except Exception:
                    pass
        finally:
            self._closed = True
            for pipe in (self._proc.stdin, self._proc.stdout, self._proc.stderr):
                if pipe is not None:
                    try:
                        pipe.close()
                    except Exception:
                        pass
            try:
                self._proc.wait(timeout=2.0)
            except Exception:
                try:
                    self._proc.kill()
                    self._proc.wait(timeout=2.0)
                except Exception:
                    pass


# ---------------------------------------------------------------------------
# Issue #3: Game Profiling
# ---------------------------------------------------------------------------


def _reserved_test_range(cfg: dict[str, Any]) -> tuple[int, int]:
    """Return (test_start, test_end_exclusive) for reserved test seeds; empty if disabled."""
    test_count = int(_cfg_get(cfg, "seeds.test_count", 0) or 0)
    if test_count <= 0:
        return (0, 0)
    test_start = int(_cfg_get(cfg, "seeds.test_start", 90000) or 0)
    return (test_start, test_start + test_count)


def _ensure_safe_seed(seed: int, test_start: int, test_end: int) -> int:
    """Advance seed past the reserved test range [test_start, test_end) if needed."""
    if test_end > test_start and test_start <= seed < test_end:
        return test_end
    return seed


def _sample_settings(spec: dict[str, Any] | None, rng: random.Random) -> dict[str, Any]:
    result: dict[str, Any] = {}
    if not isinstance(spec, dict):
        return result
    for key, val in spec.items():
        if isinstance(val, list):
            if val:
                result[key] = val[rng.randrange(len(val))]
        else:
            result[key] = val
    return result


def _players_for_settings(schema: dict[str, Any], settings: dict[str, Any]) -> int:
    if "players" in settings:
        return max(1, int(settings["players"]))
    for s in schema.get("settings") or []:
        if s.get("name") == "players" and "default" in s:
            return max(1, int(s["default"]))
    return max(1, int((schema.get("players") or {}).get("max", 1)))


def _field_sum(frame: DecodedFrame, layout: dict[str, Any], field_spec: str) -> float | None:
    loc = layout["entity_field_index"].get(field_spec)
    if loc is None:
        return None
    et_idx, f_idx = loc
    fc = layout["entity_field_counts"][et_idx]
    cnt = frame.entity_counts[et_idx]
    vals = frame.entity_fields[et_idx]
    if cnt == 0 or fc == 0:
        return 0.0
    return math.fsum(vals[r * fc + f_idx] for r in range(cnt))


def _compute_shaping_step(
    prev_frame: DecodedFrame,
    next_frame: DecodedFrame | None,
    layout: dict[str, Any],
    shaping: list[dict[str, Any]],
    gamma: float,
) -> float:
    total = 0.0
    for term in shaping:
        field_name = term.get("field")
        if not field_name:
            continue
        weight = float(term.get("weight", 0.0))
        if weight == 0.0:
            continue
        kind = str(term.get("kind", "delta"))
        f_prev = _field_sum(prev_frame, layout, str(field_name))
        f_next = 0.0 if next_frame is None else (_field_sum(next_frame, layout, str(field_name)) or 0.0)
        if f_prev is None:
            continue
        if kind == "delta":
            total += weight * (gamma * f_next - f_prev)
        elif kind == "value":
            total += weight * f_next
    return total


def _run_rollout_probe(
    client: SimulatorClient,
    schema: dict[str, Any],
    cfg: dict[str, Any],
    *,
    policy: str,
    step_budget: int,
    seed: int,
    max_episode_steps: int,
    hero_only_reference: bool = False,
) -> dict[str, Any]:
    """Run bounded rollouts (`random` or `reference`) through the simulator interface."""
    lay = client.layout
    rng = random.Random(seed)
    settings_spec = _cfg_get(cfg, "settings.train", {}) or {}
    reward_cfg = cfg.get("reward") or {}
    r_win = float(reward_cfg.get("win", 1.0))
    r_loss = float(reward_cfg.get("loss", 0.0))
    shaping = list(reward_cfg.get("shaping") or [])
    gamma = float(_cfg_get(cfg, "train.gamma", 0.997))
    scalar_names = lay["scalar_names"]
    scalar_weights = {
        str(t["scalar"]): float(t.get("weight", 0.0))
        for t in shaping
        if isinstance(t, dict) and t.get("scalar")
    }

    episode_lengths: list[int] = []
    seat_episode_lengths: list[int] = []
    truncated_episodes = 0
    error_episodes = 0
    action_counts: list[int] = []
    forced_actions = 0
    frame_bytes: list[int] = []
    entity_totals: list[int] = []
    per_entity_counts: list[list[int]] = [[] for _ in range(lay["n_entity_types"])]
    seat_turns: Counter[int] = Counter()
    seat_scores_sum: Counter[int] = Counter()
    seat_scores_cnt: Counter[int] = Counter()
    hero_scores: list[float] = []
    wins = 0.0
    ties = 0
    zero_score_games = 0
    shaped_returns: list[float] = []
    nonzero_reward_steps = 0
    total_steps = 0
    scalar_samples: dict[str, list[float]] = {name: [] for name in scalar_names}

    # Repetition & progress tracking
    repeated_steps = 0
    forced_repeated_steps = 0
    escapable_repeated_steps = 0
    episodes_with_repetition = 0
    max_revisits = 0
    unique_obs_ratios: list[float] = []
    field_deltas_observed: Counter[str] = Counter()
    shaping_field_names = [
        str(t["field"]) for t in shaping if isinstance(t, dict) and t.get("field")
    ]

    # Sample trajectories for randomness/replay verification (first finished episode)
    sample_trace: dict[str, Any] | None = None

    test_start, test_end = _reserved_test_range(cfg)
    next_game_seed = _ensure_safe_seed(seed, test_start, test_end)
    games_started = 0
    t_start = time.perf_counter()

    while total_steps < step_budget:
        game_seed = _ensure_safe_seed(next_game_seed, test_start, test_end)
        next_game_seed = game_seed + 1
        settings = _sample_settings(settings_spec, rng)
        n_players = _players_for_settings(schema, settings)
        hero_seat = games_started % n_players if hero_only_reference else 0
        games_started += 1

        client.reset_many([0], [game_seed], settings)
        frame = client.encode_frames([0])[0]

        ep_steps = 0
        ep_seat_steps: Counter[int] = Counter()
        seen_obs: Counter[str] = Counter()
        ep_has_repeat = False
        ep_reward_hero = 0.0
        prev_hero_frame: DecodedFrame | None = None
        trace_actions: list[int] = []
        trace_hashes: list[str] = []
        finished = False
        errored = False
        final_outcome: dict[str, Any] | None = None

        while total_steps < step_budget and ep_steps < max_episode_steps:
            if frame.n_actions <= 0:
                break
            seat = frame.to_play
            seat_turns[seat] += 1
            ep_seat_steps[seat] += 1
            action_counts.append(frame.n_actions)
            if frame.n_actions == 1:
                forced_actions += 1
            frame_bytes.append(frame.byte_length)
            entity_totals.append(sum(frame.entity_counts))
            for idx, cnt in enumerate(frame.entity_counts):
                per_entity_counts[idx].append(cnt)

            obs_key = frame.public_obs_hash
            if seen_obs[obs_key] > 0:
                repeated_steps += 1
                ep_has_repeat = True
                if frame.n_actions <= 1:
                    forced_repeated_steps += 1
                else:
                    escapable_repeated_steps += 1
            seen_obs[obs_key] += 1
            if seen_obs[obs_key] > max_revisits:
                max_revisits = seen_obs[obs_key]

            if policy == "reference" and (not hero_only_reference or seat == hero_seat):
                action = client.reference_actions([0])[0]
                if action < 0 or action >= frame.n_actions:
                    action = rng.randrange(frame.n_actions)
            else:
                action = rng.randrange(frame.n_actions)

            if sample_trace is None:
                trace_actions.append(action)
                trace_hashes.append(hashlib.sha256(frame.raw_bytes).hexdigest()[:24])

            outcomes, next_frames = client.step_encode([0], [action])
            outcome = outcomes[0]
            next_frame = next_frames[0]

            if seat == hero_seat:
                if prev_hero_frame is not None:
                    for fname in shaping_field_names:
                        v0 = _field_sum(prev_hero_frame, lay, fname)
                        v1 = _field_sum(frame, lay, fname)
                        if v0 is not None and v1 is not None and abs(v1 - v0) > 1e-7:
                            field_deltas_observed[fname] += 1
                    r_step = _compute_shaping_step(prev_hero_frame, frame, lay, shaping, gamma)
                    if abs(r_step) > 1e-12:
                        nonzero_reward_steps += 1
                    ep_reward_hero += r_step
                prev_hero_frame = frame

            ep_steps += 1
            total_steps += 1

            if outcome["done"]:
                if outcome["status"] < 0:
                    errored = True
                else:
                    finished = True
                    final_outcome = outcome
                break
            frame = next_frame

        if seen_obs and ep_steps > 0:
            unique_obs_ratios.append(len(seen_obs) / ep_steps)
        if ep_has_repeat:
            episodes_with_repetition += 1

        if finished and final_outcome is not None:
            episode_lengths.append(ep_steps)
            seat_episode_lengths.append(ep_seat_steps.get(hero_seat, ep_steps))
            scores = final_outcome["scores"][:n_players]
            for s_idx, s_val in enumerate(scores):
                seat_scores_sum[s_idx] += float(s_val)
                seat_scores_cnt[s_idx] += 1
            hero_sc = float(scores[hero_seat]) if hero_seat < len(scores) else 0.0
            hero_scores.append(hero_sc)
            if hero_sc >= 1.0 - 1e-6:
                wins += 1.0
            elif hero_sc > 0.0:
                ties += 1
            if max(scores, default=0.0) <= 1e-6:
                zero_score_games += 1

            hero_scalars = final_outcome["scalars"][hero_seat] if hero_seat < len(final_outcome["scalars"]) else []
            term_reward = r_loss + (r_win - r_loss) * hero_sc
            for s_name, s_val in zip(scalar_names, hero_scalars):
                val_f = float(s_val)
                scalar_samples[s_name].append(val_f)
                if s_name in scalar_weights:
                    term_reward += scalar_weights[s_name] * val_f
            if prev_hero_frame is not None:
                term_reward += _compute_shaping_step(prev_hero_frame, None, lay, shaping, gamma)
            if abs(term_reward) > 1e-12:
                nonzero_reward_steps += 1
            ep_reward_hero += term_reward
            shaped_returns.append(ep_reward_hero)

            if sample_trace is None and trace_actions:
                sample_trace = {
                    "seed": game_seed,
                    "settings": settings,
                    "actions": trace_actions,
                    "frame_hashes": trace_hashes,
                    "scores": [round(float(x), 6) for x in scores],
                }
        elif errored:
            error_episodes += 1
        else:
            truncated_episodes += 1

    elapsed_s = max(1e-9, time.perf_counter() - t_start)
    completed = len(episode_lengths)
    mean_hero_score_dist = summarize_distribution(hero_scores)
    win_prop = _proportion_summary(wins, completed)
    per_seat_mean = {
        str(seat): round(seat_scores_sum[seat] / seat_scores_cnt[seat], 6)
        for seat in sorted(seat_scores_cnt)
        if seat_scores_cnt[seat] > 0
    }
    turn_total = max(1, sum(seat_turns.values()))
    seat_turn_dist = {str(seat): round(cnt / turn_total, 6) for seat, cnt in sorted(seat_turns.items())}

    per_entity_summary: dict[str, Any] = {}
    for idx, et_name in enumerate(lay["entity_names"]):
        cap = lay["entity_capacities"][idx]
        dist = summarize_distribution(per_entity_counts[idx])
        util = round(dist["mean"] / cap, 6) if (cap > 0 and dist["mean"] is not None) else None
        per_entity_summary[et_name] = {
            "capacity": cap,
            "mean": dist["mean"],
            "p50": dist["p50"],
            "p95": dist["p95"],
            "max": dist["max"],
            "utilization": util,
        }

    scalars_summary: dict[str, Any] = {}
    active_progress_signals: list[str] = []
    for name, vals in scalar_samples.items():
        dist = summarize_distribution(vals)
        nz = sum(1 for v in vals if abs(v) > 1e-9)
        nz_rate = round(nz / len(vals), 6) if vals else None
        has_variance = dist["std"] is not None and dist["std"] > 1e-9
        if has_variance or (nz_rate is not None and nz_rate > 0.0):
            active_progress_signals.append(f"scalar:{name}")
        scalars_summary[name] = {
            **dist,
            "nonzero_rate": nz_rate,
        }
    for fname, cnt in sorted(field_deltas_observed.items()):
        if cnt > 0:
            active_progress_signals.append(f"field_delta:{fname}")

    return {
        "available": True,
        "policy": policy,
        "steps": total_steps,
        "elapsed_seconds": round(elapsed_s, 6),
        "steps_per_second": round(total_steps / elapsed_s, 3),
        "games_started": games_started,
        "episodes_completed": completed,
        "episodes_truncated": truncated_episodes,
        "errors": error_episodes,
        "episode_lengths": summarize_distribution(episode_lengths),
        "seat_episode_lengths": summarize_distribution(seat_episode_lengths),
        "action_counts": {
            **summarize_distribution(action_counts),
            "forced_action_rate": round(forced_actions / max(1, total_steps), 6),
        },
        "observation_sizes": {
            "frame_bytes": summarize_distribution(frame_bytes),
            "entity_count": summarize_distribution(entity_totals),
            "max_entity_capacity": sum(lay["entity_capacities"]),
            "per_entity_type": per_entity_summary,
            "action_slots": lay["max_slots"],
            "action_fields": lay["n_action_fields"],
            "max_actions": int(schema.get("max_actions", 0)),
        },
        "rewards": {
            "win_rate": win_prop["rate"],
            "win_rate_ci95": win_prop["ci95"],
            "win_rate_se": win_prop["se"],
            "mean_score": mean_hero_score_dist["mean"],
            "score_ci95": mean_hero_score_dist["ci95"],
            "score_se": mean_hero_score_dist["se"],
            "tie_rate": round(ties / completed, 6) if completed else None,
            "zero_score_rate": round(zero_score_games / completed, 6) if completed else None,
            "shaped_return": summarize_distribution(shaped_returns),
            "nonzero_reward_step_rate": round(nonzero_reward_steps / max(1, total_steps), 6),
            "reward_sparsity": round(1.0 - (nonzero_reward_steps / max(1, total_steps)), 6),
            "outcome_scalars": scalars_summary,
        },
        "repetition": {
            "repeated_observation_rate": round(repeated_steps / max(1, total_steps), 6),
            "episodes_with_repetition_rate": round(episodes_with_repetition / max(1, games_started), 6),
            "max_state_revisits": int(max_revisits),
            "mean_unique_observation_ratio": summarize_distribution(unique_obs_ratios)["mean"],
            "forced_repetition_rate": (
                round(forced_repeated_steps / repeated_steps, 6) if repeated_steps > 0 else 0.0
            ),
            "escapable_repetition_rate": (
                round(escapable_repeated_steps / repeated_steps, 6) if repeated_steps > 0 else 0.0
            ),
            "repeated_steps": repeated_steps,
        },
        "progress": {
            "available": bool(active_progress_signals),
            "active_signals": active_progress_signals,
            "outcome_scalars_present": bool(scalar_names),
            "shaping_terms_configured": len(shaping),
        },
        "seats": {
            "turn_distribution": seat_turn_dist,
            "mean_scores": per_seat_mean,
        },
        "_sample_trace": sample_trace,
    }


def _probe_randomness(
    client: SimulatorClient,
    schema: dict[str, Any],
    cfg: dict[str, Any],
    sample_trace: dict[str, Any] | None,
    seed: int,
) -> dict[str, Any]:
    """Probe seed sensitivity and replay determinism through the simulator interface."""
    caps = set(schema.get("capabilities") or [])
    det_declared = "deterministic_seed" in caps
    rng = random.Random(seed + 17)
    settings = (
        dict(sample_trace["settings"])
        if sample_trace is not None
        else _sample_settings(_cfg_get(cfg, "settings.train", {}) or {}, rng)
    )

    # Check initial state variation across distinct seeds (avoiding reserved test range)
    test_start, test_end = _reserved_test_range(cfg)
    probe_seed = _ensure_safe_seed(seed + 1000, test_start, test_end)
    initial_hashes: set[str] = set()
    for _ in range(4):
        probe_seed = _ensure_safe_seed(probe_seed, test_start, test_end)
        client.reset_many([0], [probe_seed], settings)
        probe_seed += 1
        frame = client.encode_frames([0])[0]
        initial_hashes.add(hashlib.sha256(frame.raw_bytes).hexdigest()[:24])
    varies_across_seeds = len(initial_hashes) > 1

    # Check replay determinism on the recorded trace (or a short fresh rollout)
    replay_deterministic: bool | None = None
    stochastic_replay_observed = False
    if sample_trace is not None and sample_trace.get("actions"):
        client.reset_many([0], [sample_trace["seed"]], sample_trace["settings"])
        frame = client.encode_frames([0])[0]
        matched = True
        for act, expected_hash in zip(sample_trace["actions"], sample_trace["frame_hashes"]):
            actual_hash = hashlib.sha256(frame.raw_bytes).hexdigest()[:24]
            if actual_hash != expected_hash or act >= frame.n_actions:
                matched = False
                break
            outcomes, next_frames = client.step_encode([0], [act])
            frame = next_frames[0]
            if outcomes[0]["done"]:
                break
        replay_deterministic = matched
        stochastic_replay_observed = not matched
    else:
        # Short probe if no episode finished in budget
        safe_s = _ensure_safe_seed(seed, test_start, test_end)
        client.reset_many([0], [safe_s], settings)
        f1 = client.encode_frames([0])[0]
        h1 = hashlib.sha256(f1.raw_bytes).hexdigest()[:24]
        client.reset_many([0], [safe_s], settings)
        f2 = client.encode_frames([0])[0]
        h2 = hashlib.sha256(f2.raw_bytes).hexdigest()[:24]
        replay_deterministic = h1 == h2
        stochastic_replay_observed = not replay_deterministic

    if stochastic_replay_observed:
        classification = "stochastic_unseeded"
    elif det_declared and replay_deterministic:
        classification = "deterministic_seeded" if varies_across_seeds else "deterministic_fixed"
    elif replay_deterministic:
        classification = "observed_deterministic_undeclared"
    else:
        classification = "unverified"

    return {
        "deterministic_seed_declared": det_declared,
        "replay_deterministic": replay_deterministic,
        "stochastic_replay_observed": stochastic_replay_observed,
        "initial_state_varies_across_seeds": varies_across_seeds,
        "distinct_initial_states_of_4": len(initial_hashes),
        "classification": classification,
    }


def _probe_snapshot_cost(
    client: SimulatorClient,
    schema: dict[str, Any],
    cfg: dict[str, Any],
    *,
    seed: int,
    samples: int,
) -> dict[str, Any]:
    caps = set(schema.get("capabilities") or [])
    if "snapshot_restore" not in caps:
        return {
            "available": False,
            "reason": "simulator lacks snapshot_restore capability",
        }
    rng = random.Random(seed + 31)
    settings = _sample_settings(_cfg_get(cfg, "settings.train", {}) or {}, rng)
    test_start, test_end = _reserved_test_range(cfg)
    cur_seed = _ensure_safe_seed(seed, test_start, test_end)
    client.reset_many([0], [cur_seed], settings)
    cur_seed += 1
    frame = client.encode_frames([0])[0]

    snap_us: list[float] = []
    rest_us: list[float] = []
    rel_us: list[float] = []
    rt_us: list[float] = []
    step_us: list[float] = []

    n_samples = max(5, min(samples, 40))
    for _ in range(n_samples):
        if frame.n_actions <= 0:
            cur_seed = _ensure_safe_seed(cur_seed, test_start, test_end)
            client.reset_many([0], [cur_seed], settings)
            cur_seed += 1
            frame = client.encode_frames([0])[0]
        t0 = time.perf_counter()
        handle = client.snapshot_many([0])[0]
        t1 = time.perf_counter()
        act = rng.randrange(max(1, frame.n_actions))
        ts0 = time.perf_counter()
        outcomes, _ = client.step_encode([0], [act])
        ts1 = time.perf_counter()
        t2 = time.perf_counter()
        client.restore_many([0], [handle])
        t3 = time.perf_counter()
        client.release_many([handle])
        t4 = time.perf_counter()

        s_val = (t1 - t0) * 1e6
        r_val = (t3 - t2) * 1e6
        l_val = (t4 - t3) * 1e6
        snap_us.append(s_val)
        rest_us.append(r_val)
        rel_us.append(l_val)
        rt_us.append(s_val + r_val + l_val)
        step_us.append((ts1 - ts0) * 1e6)

        # Advance one real step so we sample diverse states
        outcomes, next_frames = client.step_encode([0], [act])
        if outcomes[0]["done"]:
            cur_seed = _ensure_safe_seed(cur_seed, test_start, test_end)
            client.reset_many([0], [cur_seed], settings)
            cur_seed += 1
            frame = client.encode_frames([0])[0]
        else:
            frame = next_frames[0]

    rt_dist = summarize_distribution(rt_us)
    step_dist = summarize_distribution(step_us)
    ratio = (
        round(rt_dist["mean"] / step_dist["mean"], 4)
        if (rt_dist["mean"] is not None and step_dist["mean"] and step_dist["mean"] > 0)
        else None
    )
    return {
        "available": True,
        "samples": n_samples,
        "snapshot_us": summarize_distribution(snap_us),
        "restore_us": summarize_distribution(rest_us),
        "release_us": summarize_distribution(rel_us),
        "roundtrip_us": rt_dist,
        "step_encode_us": step_dist,
        "snapshot_to_step_ratio": ratio,
    }


def _run_native_bench(
    cfg: dict[str, Any],
    *,
    seed: int,
    bench_seconds: float,
    alphaarena_bin: str | Path | None = None,
) -> dict[str, Any] | None:
    binary = _find_alphaarena_bin(alphaarena_bin)
    if binary is None or bench_seconds <= 0:
        return None
    cfg_path, tmp_path = _config_file_for_cli(cfg)
    try:
        envs = min(16, max(1, int(_cfg_get(cfg, "eval.envs", 16))))
        proc = subprocess.run(
            [
                str(binary),
                "bench",
                str(cfg_path),
                *(arg for edit in cfg.get("_overrides", []) for arg in ("--set", edit)),
                "--envs",
                str(envs),
                "--seconds",
                f"{bench_seconds:.3f}",
                "--seed",
                str(seed),
                "--json",
                "-",
            ],
            capture_output=True,
            text=True,
            timeout=max(10.0, bench_seconds * 10.0 + 5.0),
        )
        if proc.returncode != 0:
            return None
        for line in reversed(proc.stdout.strip().splitlines()):
            line = line.strip()
            if line.startswith("{") and line.endswith("}"):
                data = json.loads(line)
                data["source"] = "alphaarena_bench"
                return data
        return None
    except Exception:
        return None
    finally:
        if tmp_path is not None and tmp_path.exists():
            tmp_path.unlink(missing_ok=True)


def profile(
    config: dict[str, Any] | str | Path,
    seed: int = 0,
    steps: int = 1000,
    *,
    bench_seconds: float = 0.25,
    max_episode_steps: int | None = None,
    include_bench: bool = True,
    alphaarena_bin: str | Path | None = None,
    client: SimulatorClient | None = None,
) -> dict[str, Any]:
    """Build a machine-readable profile of a game using bounded random and reference play.

    Operates entirely through the v1 simulator interface (and optionally `./alphaarena bench`
    for native throughput measurements).

    Args:
        config: Dict loaded via `tomllib` (with optional top-level `_path`), or path to TOML.
        seed: Deterministic seed controlling rollout sampling and benchmark seeding.
        steps: Total simulator step budget across bounded random and reference probes (> 0).
        bench_seconds: Duration for native `./alphaarena bench` throughput probe (0 disables).
        max_episode_steps: Optional per-episode step cap (defaults to config `eval.max_steps` or 500).
        include_bench: Whether to invoke `./alphaarena bench` when available.
        alphaarena_bin: Optional explicit path to `./alphaarena` executable.
        client: Optional pre-connected `SimulatorClient` (for testing).

    Returns:
        Machine-readable game profile dict covering capabilities, multiplayer, hidden information,
        randomness, episode/action distributions, observation sizes, rewards, progress/repetition,
        throughput, snapshot cost, uncertainty, and missing signals.
    """
    if isinstance(steps, bool) or not isinstance(steps, int) or steps <= 0:
        raise ValueError("steps must be a positive integer")
    if isinstance(seed, bool) or not isinstance(seed, int):
        raise ValueError("seed must be an integer")

    cfg = _normalize_config(config)
    test_start, test_end = _reserved_test_range(cfg)
    if test_end > test_start and test_start <= seed < test_end:
        raise ValueError(
            f"seed {seed} falls inside reserved test seed range [{test_start}, {test_end}); "
            "pass a non-reserved seed such as seeds.train_start"
        )
    train_start = int(_cfg_get(cfg, "seeds.train_start", 100000) or 100000)
    # Keep bench seeds strictly outside [test_start, test_end) even for fast games
    bench_seed = seed
    if test_end > test_start and seed < test_end:
        bench_seed = max(train_start, test_end)
    ep_cap = int(max_episode_steps if max_episode_steps is not None else min(int(_cfg_get(cfg, "eval.max_steps", 500)), max(50, steps)))

    owned_client = client is None
    tmp_path: Path | None = None
    if owned_client:
        client, tmp_path = SimulatorClient.from_config(cfg, alphaarena_bin=alphaarena_bin)

    try:
        assert client is not None
        schema = client.schema()
        lay = client.layout
        schema_hash = _canonical_schema_hash(schema)
        sim_options = _cfg_get(cfg, "simulator.options", {}) or {}
        if owned_client:
            client.new(1, sim_options)

        declared_caps = sorted(str(c) for c in (schema.get("capabilities") or []))
        cap_set = set(declared_caps)
        missing_caps = [c for c in ALL_V1_CAPABILITIES if c not in cap_set]
        has_ref = "reference_bot" in cap_set
        has_snap = "snapshot_restore" in cap_set
        is_multiplayer = lay["max_players"] > 1

        # Split bounded step budget between random and reference play
        if has_ref and steps >= 4:
            random_budget = max(2, int(round(steps * 0.6)))
            ref_budget = max(2, steps - random_budget)
        else:
            random_budget = steps
            ref_budget = 0

        random_play = _run_rollout_probe(
            client,
            schema,
            cfg,
            policy="random",
            step_budget=random_budget,
            seed=seed,
            max_episode_steps=ep_cap,
        )
        sample_trace = random_play.pop("_sample_trace", None)

        reference_play: dict[str, Any]
        reference_vs_random: dict[str, Any] | None = None
        if has_ref and ref_budget > 0:
            ref_seed = _ensure_safe_seed(seed + 10_000, test_start, test_end)
            vs_seed = _ensure_safe_seed(max(seed + 20_000, ref_seed + 10_000), test_start, test_end)
            if is_multiplayer and ref_budget >= 4:
                self_budget = max(2, ref_budget // 2)
                vs_budget = max(2, ref_budget - self_budget)
                reference_play = _run_rollout_probe(
                    client,
                    schema,
                    cfg,
                    policy="reference",
                    step_budget=self_budget,
                    seed=ref_seed,
                    max_episode_steps=ep_cap,
                )
                reference_play.pop("_sample_trace", None)
                reference_vs_random = _run_rollout_probe(
                    client,
                    schema,
                    cfg,
                    policy="reference",
                    step_budget=vs_budget,
                    seed=vs_seed,
                    max_episode_steps=ep_cap,
                    hero_only_reference=True,
                )
                reference_vs_random.pop("_sample_trace", None)
                reference_play["vs_random"] = {
                    "episodes_completed": reference_vs_random["episodes_completed"],
                    "mean_score": reference_vs_random["rewards"]["mean_score"],
                    "score_ci95": reference_vs_random["rewards"]["score_ci95"],
                    "win_rate": reference_vs_random["rewards"]["win_rate"],
                    "win_rate_ci95": reference_vs_random["rewards"]["win_rate_ci95"],
                }
            else:
                reference_play = _run_rollout_probe(
                    client,
                    schema,
                    cfg,
                    policy="reference",
                    step_budget=ref_budget,
                    seed=ref_seed,
                    max_episode_steps=ep_cap,
                )
                reference_play.pop("_sample_trace", None)
        else:
            reference_play = {
                "available": False,
                "reason": "simulator lacks reference_bot capability",
            }

        randomness = _probe_randomness(client, schema, cfg, sample_trace, seed)
        snapshot_cost = _probe_snapshot_cost(
            client,
            schema,
            cfg,
            seed=seed,
            samples=max(5, min(25, steps // 10)),
        )
    finally:
        if owned_client and client is not None:
            client.close()
        if tmp_path is not None and tmp_path.exists():
            tmp_path.unlink(missing_ok=True)

    # Throughput: prefer native ./alphaarena bench when available, fallback to protocol probe
    bench_data = (
        _run_native_bench(cfg, seed=bench_seed, bench_seconds=bench_seconds, alphaarena_bin=alphaarena_bin)
        if include_bench and owned_client
        else None
    )
    if bench_data is not None:
        throughput = {
            "source": "alphaarena_bench",
            "steps_per_second": round(float(bench_data.get("steps_per_second", 0.0)), 3),
            "games_per_second": round(float(bench_data.get("games_per_second", 0.0)), 3),
            "us_per_env_step": bench_data.get("us_per_env_step") or {},
            "framework_share": bench_data.get("framework_share"),
            "envs": bench_data.get("envs"),
            "env_steps": bench_data.get("env_steps"),
            "bench_seconds": bench_data.get("seconds"),
            "probe_steps_per_second": random_play["steps_per_second"],
        }
    else:
        us_total = round(1e6 / max(1e-9, random_play["steps_per_second"]), 3)
        throughput = {
            "source": "protocol_probe",
            "steps_per_second": random_play["steps_per_second"],
            "games_per_second": round(
                random_play["episodes_completed"] / max(1e-9, random_play["elapsed_seconds"]), 3
            ),
            "us_per_env_step": {"total": us_total},
            "framework_share": None,
            "envs": 1,
            "env_steps": random_play["steps"],
            "bench_seconds": random_play["elapsed_seconds"],
            "probe_steps_per_second": random_play["steps_per_second"],
        }

    # Explicit hidden information reporting
    forbid_private = bool(_cfg_get(cfg, "hints.lookahead.forbid_private_state", False))
    priv_fields = lay["privileged_fields"]
    if priv_fields:
        hidden_status = "declared_privileged"
    elif forbid_private:
        hidden_status = "private_state_flagged_in_config"
    elif is_multiplayer:
        hidden_status = "multiplayer_perspective_possible_hidden_state"
    else:
        hidden_status = "not_declared_unverified"

    hidden_information = {
        "has_privileged_fields": bool(priv_fields),
        "privileged_fields": priv_fields,
        "forbid_private_state": forbid_private,
        "multiplayer_perspective": is_multiplayer,
        "status": hidden_status,
        "caveat": (
            "Protocol inspection detects declared privileged fields, multiplayer perspectives, "
            "and config flags; undeclared hidden state or internal RNG cannot be ruled out solely from schema."
        ),
    }

    # Explicit multiplayer reporting
    settings_players = _cfg_get(cfg, "settings.train.players")
    if isinstance(settings_players, list) and settings_players:
        mean_players = sum(float(p) for p in settings_players) / len(settings_players)
    elif isinstance(settings_players, (int, float)):
        mean_players = float(settings_players)
    else:
        mean_players = 0.5 * (lay["min_players"] + lay["max_players"])
    fair_share = round(1.0 / max(1.0, mean_players), 6)

    multiplayer = {
        "is_multiplayer": is_multiplayer,
        "players": {"min": lay["min_players"], "max": lay["max_players"]},
        "fair_share": fair_share,
        "observed_seats": sorted(int(k) for k in random_play["seats"]["turn_distribution"]),
        "turn_distribution": random_play["seats"]["turn_distribution"],
        "random_seat_scores": random_play["seats"]["mean_scores"],
    }

    # Explicit capabilities reporting
    setting_names = [s.get("name") for s in (schema.get("settings") or []) if isinstance(s, dict)]
    lookahead_cfg = _cfg_get(cfg, "hints.lookahead", {}) or {}
    disabled_groups = list(_cfg_get(cfg, "hints.disable_groups", []) or [])
    extra_cap_flags = {cap: True for cap in declared_caps if cap not in ALL_V1_CAPABILITIES}
    capabilities = {
        **{cap: (cap in cap_set) for cap in ALL_V1_CAPABILITIES},
        **extra_cap_flags,
        "declared": declared_caps,
        "missing": missing_caps,
        "hint_groups": lay["hint_groups"],
        "disabled_hint_groups": disabled_groups,
        "lookahead_configured": bool(lookahead_cfg.get("fields") or lookahead_cfg.get("entities_removed") or lookahead_cfg.get("action_types")),
        "lookahead_enabled": bool(lookahead_cfg.get("enabled", False)),
        "lookahead_forbids_private_state": forbid_private,
        "has_repeat_count_field": "repeat_count" in lay["action_field_names"],
        "has_memory_setting": "memory" in setting_names,
        "has_dead_position_setting": "dead_position_detection" in setting_names,
    }

    # Reference vs random skill gap
    ref_gap: float | None = None
    ref_gap_ci95: list[float | None] = [None, None]
    if reference_play.get("available"):
        if is_multiplayer and isinstance(reference_play.get("vs_random"), dict):
            ref_score = reference_play["vs_random"].get("mean_score")
            if ref_score is not None:
                ref_gap = round(float(ref_score) - fair_share, 6)
                ci = reference_play["vs_random"].get("score_ci95") or [None, None]
                if ci[0] is not None and ci[1] is not None:
                    ref_gap_ci95 = [round(ci[0] - fair_share, 6), round(ci[1] - fair_share, 6)]
        else:
            r_wr = random_play["rewards"].get("win_rate")
            b_wr = reference_play["rewards"].get("win_rate")
            if r_wr is not None and b_wr is not None:
                ref_gap = round(float(b_wr) - float(r_wr), 6)
                se_r = random_play["rewards"].get("win_rate_se") or 0.0
                se_b = reference_play["rewards"].get("win_rate_se") or 0.0
                se = math.sqrt(se_r * se_r + se_b * se_b)
                half = 1.959963984540054 * se
                ref_gap_ci95 = [round(ref_gap - half, 6), round(ref_gap + half, 6)]

    # Missing signals & uncertainty
    missing_reasons: dict[str, str] = {}
    if not has_ref:
        missing_reasons["reference_play"] = "simulator lacks reference_bot capability"
    if not has_snap:
        missing_reasons["snapshot_cost"] = "simulator lacks snapshot_restore capability"
    if "deterministic_seed" not in cap_set:
        missing_reasons["deterministic_seed"] = "simulator does not declare deterministic_seed capability"
    if "describe" not in cap_set:
        missing_reasons["describe"] = "simulator does not declare describe capability"
    if "json_frames" not in cap_set:
        missing_reasons["json_frames"] = "simulator does not declare json_frames capability"
    if not lay["scalar_names"]:
        missing_reasons["outcome_scalars"] = "schema declares no outcome.scalars progress metrics"
    if not random_play["progress"]["available"]:
        missing_reasons["progress_signals"] = "no varying outcome scalars or delta shaping fields observed"
    if hidden_status == "not_declared_unverified":
        missing_reasons["hidden_information_verification"] = "no privileged fields declared; hidden state cannot be disproven via protocol"
    if random_play["episodes_completed"] == 0:
        missing_reasons["completed_random_episodes"] = "step budget exhausted before any random episode finished"
    if has_ref and reference_play.get("available") and reference_play.get("episodes_completed", 0) == 0:
        missing_reasons["completed_reference_episodes"] = "step budget exhausted before any reference episode finished"
    if bench_data is None:
        missing_reasons["native_bench"] = "native ./alphaarena bench skipped or unavailable; throughput estimated from protocol probe"

    low_sample_warnings: list[str] = []
    if random_play["episodes_completed"] < 10:
        low_sample_warnings.append(
            f"only {random_play['episodes_completed']} random episodes completed within {steps} steps; confidence intervals are wide"
        )
    if random_play["episodes_truncated"] > 0:
        low_sample_warnings.append(
            f"{random_play['episodes_truncated']} random episode(s) were truncated by the step or episode limit"
        )
    if has_ref and reference_play.get("available") and reference_play.get("episodes_completed", 0) < 10:
        low_sample_warnings.append(
            f"only {reference_play.get('episodes_completed', 0)} reference episodes completed within step budget"
        )

    uncertainty = {
        "step_budget": steps,
        "random_steps_collected": random_play["steps"],
        "random_episodes_completed": random_play["episodes_completed"],
        "random_episodes_truncated": random_play["episodes_truncated"],
        "reference_steps_collected": reference_play.get("steps", 0) if reference_play.get("available") else 0,
        "reference_episodes_completed": reference_play.get("episodes_completed", 0) if reference_play.get("available") else 0,
        "reference_episodes_truncated": reference_play.get("episodes_truncated", 0) if reference_play.get("available") else 0,
        "low_sample_warnings": low_sample_warnings,
    }

    return {
        "profile_version": 1,
        "game": str(schema.get("game", "unknown")),
        "game_version": str(schema.get("game_version", "unknown")),
        "protocol_version": int(schema.get("protocol_version", 1)),
        "schema_hash": schema_hash,
        "seed": seed,
        "steps_budget": steps,
        "capabilities": capabilities,
        "multiplayer": multiplayer,
        "hidden_information": hidden_information,
        "randomness": randomness,
        "episode_lengths": random_play["episode_lengths"],
        "action_counts": random_play["action_counts"],
        "observation_sizes": random_play["observation_sizes"],
        "rewards": {
            **random_play["rewards"],
            "reference_win_rate": (
                reference_play["rewards"]["win_rate"] if reference_play.get("available") else None
            ),
            "reference_win_rate_gap": ref_gap,
            "reference_win_rate_gap_ci95": ref_gap_ci95,
        },
        "repetition": random_play["repetition"],
        "progress": {
            **random_play["progress"],
            "reference_available": bool(reference_play.get("available")),
            "reference_win_rate_gap": ref_gap,
        },
        "random_play": random_play,
        "reference_play": reference_play,
        "throughput": throughput,
        "snapshot_cost": snapshot_cost,
        "uncertainty": uncertainty,
        "reserved_test_seeds_excluded": {
            "test_start": test_start,
            "test_count": max(0, test_end - test_start),
            "verified": True,
        },
        "missing_signals": sorted(missing_reasons.keys()),
        "missing_signal_reasons": missing_reasons,
    }


# ---------------------------------------------------------------------------
# Issue #12: Bottleneck Diagnosis & Ranked Experiment Proposals
# ---------------------------------------------------------------------------


def _load_jsonl(path: Path) -> list[dict[str, Any]]:
    rows: list[dict[str, Any]] = []
    if not path.is_file():
        return rows
    for line in path.read_text(encoding="utf-8").splitlines():
        line = line.strip()
        if not line:
            continue
        try:
            obj = json.loads(line)
            if isinstance(obj, dict):
                rows.append(obj)
        except json.JSONDecodeError:
            continue
    return rows


def _shannon_entropy(probs: Iterable[float]) -> float:
    total = 0.0
    for p in probs:
        if p > 1e-12:
            total -= float(p) * math.log(float(p))
    return total


def _extract_report_context(
    cfg: dict[str, Any],
    game_profile: dict[str, Any],
    report: dict[str, Any] | None,
) -> dict[str, Any]:
    """Normalize heterogeneous report/plateau/metrics/decisions inputs."""
    rep = report if isinstance(report, dict) else {}
    run_dir_raw = rep.get("run_dir")
    run_dir = Path(run_dir_raw) if isinstance(run_dir_raw, (str, Path)) and Path(run_dir_raw).is_dir() else None

    # 1. Plateau & evaluation history
    plateau = rep.get("plateau") if isinstance(rep.get("plateau"), dict) else None
    if plateau is None and "status" in rep and ("improvement" in rep or "evaluations" in rep or "plateau" in rep):
        plateau = rep
    eval_history = list(rep.get("eval_history") or rep.get("evaluations_log") or [])
    if not eval_history and run_dir is not None:
        eval_history = _load_jsonl(run_dir / "eval.jsonl")
    if plateau is None and eval_history:
        last_eval = eval_history[-1]
        if isinstance(last_eval.get("plateau"), dict):
            plateau = last_eval["plateau"]

    # 2. Mistake report (alphaarena report report.json)
    mistake = (
        rep.get("mistake_report")
        if isinstance(rep.get("mistake_report"), dict)
        else rep.get("report")
        if isinstance(rep.get("report"), dict)
        else rep
        if ("sources" in rep or "items" in rep or "games" in rep)
        else {}
    )
    if not mistake and run_dir is not None and (run_dir / "report" / "report.json").is_file():
        try:
            mistake = json.loads((run_dir / "report" / "report.json").read_text(encoding="utf-8"))
        except Exception:
            mistake = {}

    # 3. Training metrics (metrics.jsonl or summary dict)
    raw_metrics = rep.get("metrics")
    metrics_rows: list[dict[str, Any]] = []
    if isinstance(raw_metrics, list):
        metrics_rows = [m for m in raw_metrics if isinstance(m, dict)]
    elif isinstance(raw_metrics, dict):
        metrics_rows = [raw_metrics]
    elif any(k in rep for k in ("explained_variance", "entropy", "stale_steps", "fresh_steps", "clip_frac", "loss_v")):
        metrics_rows = [rep]
    elif run_dir is not None:
        metrics_rows = _load_jsonl(run_dir / "metrics.jsonl")

    # 4. Decisions trace (decisions.jsonl)
    decisions = list(rep.get("decisions") or [])
    if not decisions and run_dir is not None and (run_dir / "report" / "decisions.jsonl").is_file():
        decisions = _load_jsonl(run_dir / "report" / "decisions.jsonl")

    # 5. Teacher summary (optional external teacher / reference disagreement summary)
    teacher = rep.get("teacher") if isinstance(rep.get("teacher"), dict) else {}

    # 6. Explicit repetition diagnostics (optional override/summary from report)
    rep_obs = rep.get("repetition") if isinstance(rep.get("repetition"), dict) else {}

    return {
        "plateau": plateau or {},
        "eval_history": eval_history,
        "mistake": mistake or {},
        "metrics_rows": metrics_rows,
        "decisions": decisions,
        "teacher": teacher,
        "repetition": rep_obs,
        "raw": rep,
    }


def _estimate_wall_seconds(cfg: dict[str, Any], game_profile: dict[str, Any], updates: int) -> float | None:
    sps = (game_profile.get("throughput") or {}).get("steps_per_second")
    if not isinstance(sps, (int, float)) or sps <= 0:
        return None
    steps_per_update = int(_cfg_get(cfg, "train.steps_per_update", 4096))
    # Include modest 2.5x factor for policy inference + PPO learner overhead over raw sim speed
    return round((updates * steps_per_update) / max(1.0, float(sps)) * 2.5, 2)


def _cost_block(
    cfg: dict[str, Any],
    game_profile: dict[str, Any],
    *,
    relative_compute: str,
    estimated_updates: int,
    inference_overhead: str = "none",
    requires_scratch: bool = False,
) -> dict[str, Any]:
    return {
        "relative_compute": relative_compute,
        "estimated_updates": int(estimated_updates),
        "estimated_wall_seconds": _estimate_wall_seconds(cfg, game_profile, estimated_updates),
        "inference_overhead": inference_overhead,
        "requires_scratch": bool(requires_scratch),
    }


def diagnose(
    config: dict[str, Any] | str | Path,
    game_profile: dict[str, Any] | None,
    report: dict[str, Any] | None,
    *,
    history: list[dict[str, Any]] | None = None,
) -> dict[str, Any]:
    """Diagnose potential bottlenecks from observed evidence and game capabilities.

    Explicitly covers:
    1. learning_progress
    2. value_calibration (including misleading high value accuracy with poor actions)
    3. entropy
    4. reward_sparsity
    5. stale_samples
    6. repeated_observations (including misleading repeated positions without an escape)
    7. teacher_disagreement
    8. missing_historical_context

    Distinguishes evidence-backed `diagnosis` entries from testable `hypothesis` entries.
    """
    cfg = _normalize_config(config)
    prof = game_profile if isinstance(game_profile, dict) else {}
    ctx = _extract_report_context(cfg, prof, report)

    caps = prof.get("capabilities") or {}
    multiplayer = prof.get("multiplayer") or {}
    is_mp = bool(multiplayer.get("is_multiplayer", False))
    fair_share = float(multiplayer.get("fair_share", 1.0 if not is_mp else 0.333333))
    prof_rewards = prof.get("rewards") or {}
    prof_rep = prof.get("repetition") or {}
    prof_actions = prof.get("action_counts") or {}

    findings: list[dict[str, Any]] = []
    covered: dict[str, str] = {}

    def add_finding(
        fid: str,
        category: str,
        classification: str,
        severity: str,
        confidence: float,
        summary: str,
        evidence: dict[str, Any],
        caveats: list[str] | None = None,
    ) -> None:
        findings.append(
            {
                "id": fid,
                "category": category,
                "classification": classification,  # "diagnosis" | "hypothesis"
                "severity": severity,  # "high" | "medium" | "low" | "info"
                "confidence": round(max(0.0, min(1.0, float(confidence))), 3),
                "summary": summary,
                "evidence": evidence,
                "caveats": list(caveats or []),
            }
        )

    # --- Pull common metrics ---
    metrics_rows = ctx["metrics_rows"]
    recent_metrics = metrics_rows[-5:] if metrics_rows else []
    latest_m = recent_metrics[-1] if recent_metrics else {}
    mistake = ctx["mistake"]
    games_info = mistake.get("games") if isinstance(mistake.get("games"), dict) else {}
    sources = mistake.get("sources") if isinstance(mistake.get("sources"), dict) else {}
    items = list(mistake.get("items") or [])
    decisions = ctx["decisions"]
    plateau = ctx["plateau"]
    eval_history = ctx["eval_history"]

    # Estimate current policy win rate / score
    current_score: float | None = None
    if isinstance(plateau.get("recent"), dict) and plateau["recent"].get("mean") is not None:
        current_score = float(plateau["recent"]["mean"])
    elif eval_history and eval_history[-1].get("score") is not None:
        current_score = float(eval_history[-1]["score"])
    elif games_info.get("count"):
        current_score = float(games_info.get("wins", 0)) / max(1, int(games_info["count"]))
    elif ctx["raw"].get("win_rate") is not None:
        current_score = float(ctx["raw"]["win_rate"])
    elif ctx["raw"].get("score") is not None:
        current_score = float(ctx["raw"]["score"])

    ref_win_rate = prof_rewards.get("reference_win_rate")
    if is_mp and isinstance((prof.get("reference_play") or {}).get("vs_random"), dict):
        ref_benchmark = float(fair_share)
    elif isinstance(ref_win_rate, (int, float)):
        ref_benchmark = float(ref_win_rate)
    else:
        ref_benchmark = None

    # ------------------------------------------------------------------
    # 1. Learning Progress
    # ------------------------------------------------------------------
    p_status = str(plateau.get("status") or "").lower()
    if not p_status and eval_history and len(eval_history) >= 2:
        delta_eval = float(eval_history[-1].get("score", 0.0)) - float(eval_history[0].get("score", 0.0))
        margin = float(_cfg_get(cfg, "loop.plateau_margin", 0.01))
        if delta_eval > margin:
            p_status = "improving"
        elif delta_eval < -margin:
            p_status = "declining"
        else:
            p_status = "plateau"
    if not p_status:
        p_status = "unknown"
    if plateau.get("declining"):
        p_status = "declining"

    if p_status == "improving":
        covered["learning_progress"] = "improving"
        add_finding(
            "learning_progress_improving",
            "learning_progress",
            "diagnosis",
            "info",
            0.9,
            "Evaluation score is still improving above the plateau margin; continuing training is preferred over changing recipes.",
            {
                "status": p_status,
                "improvement": plateau.get("improvement"),
                "improvement_ci95": plateau.get("improvement_ci95"),
                "version": plateau.get("version") or latest_m.get("version"),
                "current_score": current_score,
            },
        )
    elif p_status in ("plateau", "declining"):
        covered["learning_progress"] = p_status
        add_finding(
            f"learning_progress_{p_status}",
            "learning_progress",
            "diagnosis",
            "high" if p_status == "declining" else "medium",
            0.9,
            (
                "Evaluation performance is declining; intervention or stabilization is needed."
                if p_status == "declining"
                else "Evaluation performance has plateaued below the improvement margin; explore alternative recipes."
            ),
            {
                "status": p_status,
                "since": plateau.get("since"),
                "improvement": plateau.get("improvement"),
                "improvement_ci95": plateau.get("improvement_ci95"),
                "best": plateau.get("best"),
                "current_score": current_score,
            },
        )
    else:
        covered["learning_progress"] = p_status
        add_finding(
            "learning_progress_uncertain",
            "learning_progress",
            "hypothesis",
            "low",
            0.4,
            f"Learning progress status is '{p_status}'; more evaluation checkpoints are needed to separate progress from noise.",
            {
                "status": p_status,
                "evaluations": plateau.get("evaluations", len(eval_history)),
                "current_score": current_score,
            },
        )

    # ------------------------------------------------------------------
    # 2. Value Calibration + Misleading Signal #1 (High Value Accuracy, Poor Actions)
    # ------------------------------------------------------------------
    ev_vals = [float(m["explained_variance"]) for m in recent_metrics if isinstance(m.get("explained_variance"), (int, float))]
    mean_ev = (math.fsum(ev_vals) / len(ev_vals)) if ev_vals else None
    loss_v_vals = [float(m["loss_v"]) for m in recent_metrics if isinstance(m.get("loss_v"), (int, float))]
    mean_loss_v = (math.fsum(loss_v_vals) / len(loss_v_vals)) if loss_v_vals else None

    brier: float | None = None
    val_bias: float | None = None
    if decisions:
        pairs = [
            (float(d["value"]), float(d["score"]))
            for d in decisions
            if isinstance(d.get("value"), (int, float)) and isinstance(d.get("score"), (int, float))
        ]
        if pairs:
            brier = math.fsum((v - s) ** 2 for v, s in pairs) / len(pairs)
            val_bias = math.fsum(v - s for v, s in pairs) / len(pairs)

    n_decisions = int(games_info.get("decisions", len(decisions) or 0))
    vd_flagged = int((sources.get("value_drop") or {}).get("flagged", 0))
    cw_flagged = int((sources.get("confident_win") or {}).get("flagged", 0))
    la_flagged = int((sources.get("lookahead") or {}).get("flagged", 0))
    ref_flagged = int((sources.get("reference_bot") or {}).get("flagged", 0))
    n_games_rep = max(1, int(games_info.get("count", 0)))

    ref_regrets = [
        float(it["reference_regret"])
        for it in items
        if isinstance(it.get("reference_regret"), (int, float)) and float(it["reference_regret"]) > 0
    ]
    la_gaps = [
        float(it["lookahead_gap"])
        for it in items
        if isinstance(it.get("lookahead_gap"), (int, float)) and float(it["lookahead_gap"]) > 0
    ]

    value_accurate = (mean_ev is not None and mean_ev >= 0.75) or (brier is not None and brier <= 0.08)
    actions_poor = False
    poor_action_reasons: list[str] = []
    if current_score is not None and ref_benchmark is not None and current_score < ref_benchmark - 0.15:
        actions_poor = True
        poor_action_reasons.append(f"score {current_score:.3f} lags benchmark {ref_benchmark:.3f}")
    elif current_score is not None and current_score < 0.25 and not is_mp:
        actions_poor = True
        poor_action_reasons.append(f"low single-player win rate {current_score:.3f}")
    if ref_flagged >= max(3, int(0.05 * max(1, n_decisions))) or (ref_regrets and (sum(ref_regrets) / len(ref_regrets)) >= 0.2):
        actions_poor = True
        poor_action_reasons.append(f"reference_bot flagged {ref_flagged} costly action errors")
    if la_flagged >= max(3, int(0.05 * max(1, n_decisions))) or (la_gaps and (sum(la_gaps) / len(la_gaps)) >= 0.2):
        actions_poor = True
        poor_action_reasons.append(f"lookahead flagged {la_flagged} better alternatives")

    misleading_high_val_poor_act = bool(value_accurate and actions_poor)
    value_miscalibrated = (
        (mean_ev is not None and mean_ev < 0.35)
        or (brier is not None and brier > 0.25)
        or (cw_flagged / n_games_rep >= 0.15 and games_info.get("count", 0) >= 5)
        or (vd_flagged / max(1, n_decisions) >= 0.05 and n_decisions >= 20)
    )

    if misleading_high_val_poor_act:
        covered["value_calibration"] = "misleading_high_accuracy_poor_actions"
        add_finding(
            "misleading_high_value_accuracy_poor_actions",
            "value_calibration",
            "diagnosis",
            "high",
            0.88,
            "Value accuracy is high while action quality remains poor; the critic accurately predicts losses or state value, so critic loss weight is unlikely to be the bottleneck.",
            {
                "explained_variance": round(mean_ev, 4) if mean_ev is not None else None,
                "brier_mse": round(brier, 4) if brier is not None else None,
                "current_score": current_score,
                "reference_benchmark": ref_benchmark,
                "poor_action_reasons": poor_action_reasons,
            },
            caveats=[
                "High explained_variance can occur trivially when outcomes are mostly losses or strongly determined by early state.",
                "Do not treat high value accuracy as evidence that policy optimization is healthy.",
            ],
        )
        add_finding(
            "policy_action_selection_bottleneck",
            "value_calibration",
            "hypothesis",
            "high",
            0.7,
            "Action scoring, exploration, credit assignment, or missing action-level features (not value calibration) is likely limiting play.",
            {
                "reference_flagged": ref_flagged,
                "lookahead_flagged": la_flagged,
                "mean_reference_regret": round(sum(ref_regrets) / len(ref_regrets), 4) if ref_regrets else None,
            },
        )
    elif value_miscalibrated:
        covered["value_calibration"] = "poor"
        add_finding(
            "value_calibration_poor",
            "value_calibration",
            "diagnosis",
            "high" if (mean_ev is not None and mean_ev < 0.1) else "medium",
            0.85,
            "Value estimates are poorly calibrated or overconfident relative to realized outcomes.",
            {
                "explained_variance": round(mean_ev, 4) if mean_ev is not None else None,
                "loss_v": round(mean_loss_v, 4) if mean_loss_v is not None else None,
                "brier_mse": round(brier, 4) if brier is not None else None,
                "value_bias": round(val_bias, 4) if val_bias is not None else None,
                "value_drop_flagged": vd_flagged,
                "confident_win_flagged": cw_flagged,
            },
        )
        add_finding(
            "value_horizon_or_capacity_hypothesis",
            "value_calibration",
            "hypothesis",
            "medium",
            0.65,
            "Adjusting GAE/segment horizon, value loss weight, or model capacity may improve value targets and credit assignment.",
            {
                "segment_steps": _cfg_get(cfg, "train.segment_steps", 32),
                "gae_lambda": _cfg_get(cfg, "train.gae_lambda", 0.95),
                "value_coef": _cfg_get(cfg, "train.value_coef", 0.5),
            },
        )
    elif mean_ev is not None or brier is not None:
        covered["value_calibration"] = "healthy"
        add_finding(
            "value_calibration_ok",
            "value_calibration",
            "diagnosis",
            "info",
            0.75,
            "Observed value calibration metrics are within a healthy range.",
            {
                "explained_variance": round(mean_ev, 4) if mean_ev is not None else None,
                "brier_mse": round(brier, 4) if brier is not None else None,
            },
        )
    else:
        covered["value_calibration"] = "missing"
        add_finding(
            "value_calibration_unobserved",
            "value_calibration",
            "hypothesis",
            "low",
            0.35,
            "No explained_variance or decision value trace was provided; value calibration cannot be verified.",
            {"value_drop_flagged": vd_flagged, "confident_win_flagged": cw_flagged},
        )

    # ------------------------------------------------------------------
    # 3. Entropy
    # ------------------------------------------------------------------
    ent_vals = [float(m["entropy"]) for m in recent_metrics if isinstance(m.get("entropy"), (int, float))]
    mean_ent = (math.fsum(ent_vals) / len(ent_vals)) if ent_vals else None
    if mean_ent is None and decisions:
        d_ents = [
            _shannon_entropy(d["probabilities"])
            for d in decisions
            if isinstance(d.get("probabilities"), list) and len(d["probabilities"]) > 1
        ]
        if d_ents:
            mean_ent = math.fsum(d_ents) / len(d_ents)

    mean_actions = prof_actions.get("mean")
    max_ent = math.log(max(2.0, float(mean_actions))) if isinstance(mean_actions, (int, float)) and mean_actions > 1.0 else None
    norm_ent = (mean_ent / max_ent) if (mean_ent is not None and max_ent and max_ent > 0) else None

    if mean_ent is not None:
        low_ent = mean_ent < 0.08 or (norm_ent is not None and norm_ent < 0.12)
        high_ent = norm_ent is not None and norm_ent > 0.88 and len(metrics_rows) >= 5
        if low_ent and (p_status in ("plateau", "declining") or actions_poor):
            covered["entropy"] = "collapsed"
            add_finding(
                "entropy_collapse",
                "entropy",
                "diagnosis",
                "high",
                0.88,
                "Policy entropy has collapsed near zero while performance still has headroom, indicating premature exploitation.",
                {
                    "entropy": round(mean_ent, 4),
                    "normalized_entropy": round(norm_ent, 4) if norm_ent is not None else None,
                    "mean_actions": mean_actions,
                    "entropy_coef": _cfg_get(cfg, "train.entropy_coef", 0.01),
                },
            )
        elif high_ent:
            covered["entropy"] = "near_uniform"
            add_finding(
                "entropy_near_uniform",
                "entropy",
                "diagnosis",
                "medium",
                0.78,
                "Policy entropy remains close to uniform across legal actions; the policy is not concentrating on strong moves.",
                {
                    "entropy": round(mean_ent, 4),
                    "normalized_entropy": round(norm_ent, 4) if norm_ent is not None else None,
                    "entropy_coef": _cfg_get(cfg, "train.entropy_coef", 0.01),
                },
            )
        else:
            covered["entropy"] = "healthy"
            add_finding(
                "entropy_healthy",
                "entropy",
                "diagnosis",
                "info",
                0.75,
                "Policy entropy is in an intermediate range relative to the action branching factor.",
                {
                    "entropy": round(mean_ent, 4),
                    "normalized_entropy": round(norm_ent, 4) if norm_ent is not None else None,
                },
            )
    else:
        covered["entropy"] = "missing"
        add_finding(
            "entropy_unobserved",
            "entropy",
            "hypothesis",
            "low",
            0.3,
            "No policy entropy metrics or action probability distributions were supplied.",
            {},
        )

    # ------------------------------------------------------------------
    # 4. Reward Sparsity
    # ------------------------------------------------------------------
    rand_wr = prof_rewards.get("win_rate")
    prof_sparsity = prof_rewards.get("reward_sparsity")
    shaping_cfg = list(_cfg_get(cfg, "reward.shaping", []) or [])
    ep_len_mean = (prof.get("episode_lengths") or {}).get("mean")
    sparse_terminal = (
        (isinstance(rand_wr, (int, float)) and rand_wr <= 0.03)
        or (current_score is not None and current_score <= 0.03 and not is_mp)
    )
    high_step_sparsity = isinstance(prof_sparsity, (int, float)) and prof_sparsity >= 0.95
    if sparse_terminal and (high_step_sparsity or not shaping_cfg):
        covered["reward_sparsity"] = "sparse"
        add_finding(
            "reward_sparsity_high",
            "reward_sparsity",
            "diagnosis",
            "high",
            0.85,
            "Rewards are highly sparse: random or current play rarely reaches a positive terminal outcome and few intermediate steps carry signal.",
            {
                "random_win_rate": rand_wr,
                "current_score": current_score,
                "reward_sparsity": prof_sparsity,
                "shaping_terms": len(shaping_cfg),
                "mean_episode_length": ep_len_mean,
            },
        )
        progress_signals = (prof.get("progress") or {}).get("active_signals") or []
        add_finding(
            "reward_shaping_hypothesis",
            "reward_sparsity",
            "hypothesis",
            "medium",
            0.65 if progress_signals else 0.45,
            (
                "Adding or weighting potential-based / outcome-scalar shaping may accelerate early credit assignment."
                if progress_signals
                else "No progress outcome scalars were detected; denser credit assignment may require exploration schedules or teacher guidance."
            ),
            {"available_progress_signals": progress_signals},
            caveats=["Non-potential shaping changes the objective; always validate on unshaped win rate / score."],
        )
    else:
        covered["reward_sparsity"] = "moderate_or_dense"
        add_finding(
            "reward_sparsity_acceptable",
            "reward_sparsity",
            "diagnosis",
            "info",
            0.7,
            "Terminal outcomes or configured shaping terms provide regular learning signal.",
            {"random_win_rate": rand_wr, "reward_sparsity": prof_sparsity, "shaping_terms": len(shaping_cfg)},
        )

    # ------------------------------------------------------------------
    # 5. Stale Samples
    # ------------------------------------------------------------------
    stale_sum = sum(int(m.get("stale_steps", 0)) for m in recent_metrics if isinstance(m.get("stale_steps"), (int, float)))
    fresh_sum = sum(int(m.get("fresh_steps", 0)) for m in recent_metrics if isinstance(m.get("fresh_steps"), (int, float)))
    lag_vals = [float(m["lag_mean"]) for m in recent_metrics if isinstance(m.get("lag_mean"), (int, float))]
    clip_vals = [float(m["clip_frac"]) for m in recent_metrics if isinstance(m.get("clip_frac"), (int, float))]
    kl_vals = [float(m["approx_kl"]) for m in recent_metrics if isinstance(m.get("approx_kl"), (int, float))]
    early_stops = sum(1 for m in recent_metrics if m.get("early_stop"))
    dropped_games = sum(int(m.get("dropped_games", 0)) for m in recent_metrics if isinstance(m.get("dropped_games"), (int, float)))

    has_staleness_data = bool(recent_metrics) and (
        (stale_sum + fresh_sum) > 0 or lag_vals or clip_vals or kl_vals
    )
    stale_frac = (stale_sum / (stale_sum + fresh_sum)) if (stale_sum + fresh_sum) > 0 else 0.0
    mean_lag = (math.fsum(lag_vals) / len(lag_vals)) if lag_vals else 0.0
    mean_clip = (math.fsum(clip_vals) / len(clip_vals)) if clip_vals else 0.0
    mean_kl = (math.fsum(kl_vals) / len(kl_vals)) if kl_vals else 0.0

    if has_staleness_data and (stale_frac > 0.05 or mean_lag > 0.5 or mean_clip > 0.25 or early_stops >= 2 or dropped_games > 0):
        covered["stale_samples"] = "elevated"
        add_finding(
            "stale_samples_detected",
            "stale_samples",
            "diagnosis",
            "high" if (stale_frac > 0.15 or mean_clip > 0.35) else "medium",
            0.9,
            "Significant sample staleness, clipping, or off-policy drift detected in recent updates.",
            {
                "stale_fraction": round(stale_frac, 4),
                "stale_steps": stale_sum,
                "fresh_steps": fresh_sum,
                "lag_mean": round(mean_lag, 4),
                "clip_frac": round(mean_clip, 4),
                "approx_kl": round(mean_kl, 5),
                "early_stops": early_stops,
                "dropped_games": dropped_games,
            },
        )
    elif has_staleness_data:
        covered["stale_samples"] = "healthy"
        add_finding(
            "stale_samples_low",
            "stale_samples",
            "diagnosis",
            "info",
            0.85,
            "Sample staleness and PPO clipping are low in recent updates.",
            {"stale_fraction": round(stale_frac, 4), "lag_mean": round(mean_lag, 4), "clip_frac": round(mean_clip, 4)},
        )
    else:
        covered["stale_samples"] = "missing"
        add_finding(
            "stale_samples_unobserved",
            "stale_samples",
            "hypothesis",
            "low",
            0.3,
            "No training batch freshness or PPO clipping metrics were provided.",
            {},
        )

    # ------------------------------------------------------------------
    # 6. Repeated Observations + Misleading Signal #2 (Repeated Positions Without Escape)
    # ------------------------------------------------------------------
    rep_info = ctx["repetition"]
    rep_rate = rep_info.get("repeated_observation_rate")
    if rep_rate is None and decisions:
        # Derive repetition directly from decision traces if states/hashes are present
        seen_by_seed: dict[Any, Counter[str]] = {}
        rep_cnt = 0
        forced_rep_cnt = 0
        escape_cnt = 0
        for d in decisions:
            s_key = d.get("seed", 0)
            state_sig = d.get("obs_hash") or json.dumps(d.get("state"), sort_keys=True, separators=(",", ":"))
            counter = seen_by_seed.setdefault(s_key, Counter())
            if counter[state_sig] > 0:
                rep_cnt += 1
                probs = d.get("probabilities") or []
                n_act_d = int(d.get("n_actions", len(probs)))
                has_esc = d.get("escape_action_available")
                if has_esc is False or n_act_d <= 1:
                    forced_rep_cnt += 1
                else:
                    escape_cnt += 1
            counter[state_sig] += 1
        rep_rate = rep_cnt / max(1, len(decisions))
        if rep_cnt > 0:
            rep_info = {
                **rep_info,
                "repeated_observation_rate": rep_rate,
                "forced_repetition_rate": forced_rep_cnt / rep_cnt,
                "escapable_repetition_rate": escape_cnt / rep_cnt,
            }
    if rep_rate is None:
        rep_rate = prof_rep.get("repeated_observation_rate")

    escape_available_flag = rep_info.get("escape_action_available")
    escapable_rate = rep_info.get("escapable_repetition_rate")
    if escapable_rate is None:
        escapable_rate = prof_rep.get("escapable_repetition_rate")
    forced_rep_rate = rep_info.get("forced_repetition_rate")
    if forced_rep_rate is None:
        forced_rep_rate = prof_rep.get("forced_repetition_rate")
    dead_position_rate = rep_info.get("dead_position_rate")

    high_repetition = isinstance(rep_rate, (int, float)) and rep_rate >= 0.12
    inescapable_repetition = high_repetition and (
        escape_available_flag is False
        or (isinstance(escapable_rate, (int, float)) and escapable_rate <= 0.1)
        or (isinstance(forced_rep_rate, (int, float)) and forced_rep_rate >= 0.9)
        or (isinstance(dead_position_rate, (int, float)) and dead_position_rate >= 0.7)
    )

    if inescapable_repetition:
        covered["repeated_observations"] = "misleading_inescapable_repetition"
        add_finding(
            "misleading_inescapable_repetition",
            "repeated_observations",
            "diagnosis",
            "high",
            0.88,
            "Repeated observations occur frequently, but repeated states lack an escape action (forced cycle or provably dead position); memory or repeat penalties cannot resolve them.",
            {
                "repeated_observation_rate": round(float(rep_rate), 4),
                "escape_action_available": escape_available_flag,
                "escapable_repetition_rate": escapable_rate,
                "forced_repetition_rate": forced_rep_rate,
                "dead_position_rate": dead_position_rate,
            },
            caveats=[
                "Repetition in inescapable/dead positions is a symptom of earlier mistakes, not a missing loop-breaker at the repeated state.",
                "Suppressing repeat_penalty/memory-only fixes as primary remedies avoids wasted trials.",
            ],
        )
        add_finding(
            "upstream_decision_before_dead_end",
            "repeated_observations",
            "hypothesis",
            "medium",
            0.7,
            "Longer credit-assignment horizons, lookahead/planning before entering the dead-end, or early dead-position termination (if supported) are better candidates than local repeat penalties.",
            {
                "has_dead_position_setting": bool(caps.get("has_dead_position_setting")),
                "snapshot_restore": bool(caps.get("snapshot_restore")),
            },
        )
    elif high_repetition:
        covered["repeated_observations"] = "actionable_repetition"
        add_finding(
            "repeated_observations_looping",
            "repeated_observations",
            "diagnosis",
            "medium",
            0.82,
            "Episodes frequently revisit identical public observations while alternative actions remain available.",
            {
                "repeated_observation_rate": round(float(rep_rate), 4),
                "escapable_repetition_rate": escapable_rate,
                "has_repeat_count_field": bool(caps.get("has_repeat_count_field")),
                "has_memory_setting": bool(caps.get("has_memory_setting")),
                "disabled_hint_groups": caps.get("disabled_hint_groups") or [],
            },
        )
        add_finding(
            "memory_or_history_hypothesis",
            "repeated_observations",
            "hypothesis",
            "medium",
            0.65,
            "Enabling public history/memory observations or repeat penalties (where supported) may break unproductive loops.",
            {"repeat_penalty_current": _cfg_get(cfg, "eval.repeat_penalty", 0.0)},
        )
    else:
        covered["repeated_observations"] = "low"
        add_finding(
            "repeated_observations_low",
            "repeated_observations",
            "diagnosis",
            "info",
            0.75,
            "Observation repetition rate is low.",
            {"repeated_observation_rate": round(float(rep_rate), 4) if isinstance(rep_rate, (int, float)) else None},
        )

    # ------------------------------------------------------------------
    # 7. Teacher Disagreement
    # ------------------------------------------------------------------
    teacher = ctx["teacher"]
    ref_source = sources.get("reference_bot") if isinstance(sources.get("reference_bot"), dict) else {}
    teacher_available = bool(
        teacher
        or ref_source.get("available")
        or caps.get("reference_bot")
        or (prof.get("reference_play") or {}).get("available")
    )
    disagreement_rate = teacher.get("disagreement_rate")
    teacher_adv = teacher.get("advantage")
    if teacher_adv is None and isinstance(teacher.get("teacher_win_rate"), (int, float)) and isinstance(teacher.get("student_win_rate"), (int, float)):
        teacher_adv = float(teacher["teacher_win_rate"]) - float(teacher["student_win_rate"])
    if teacher_adv is None and ref_benchmark is not None and current_score is not None:
        teacher_adv = ref_benchmark - current_score
    mean_regret = (
        float(teacher["mean_regret"])
        if isinstance(teacher.get("mean_regret"), (int, float))
        else (sum(ref_regrets) / len(ref_regrets) if ref_regrets else None)
    )

    if not teacher_available:
        covered["teacher_disagreement"] = "unavailable"
        add_finding(
            "teacher_unavailable",
            "teacher_disagreement",
            "diagnosis",
            "info",
            0.95,
            "No reference bot or external teacher is available for this game.",
            {"reference_bot_capability": False},
        )
    elif (ref_flagged > 0 or (isinstance(disagreement_rate, (int, float)) and disagreement_rate >= 0.15)) and (
        (isinstance(teacher_adv, (int, float)) and teacher_adv > 0.03)
        or (isinstance(mean_regret, (int, float)) and mean_regret > 0.05)
    ):
        covered["teacher_disagreement"] = "costly_disagreement"
        add_finding(
            "teacher_disagreement_costly",
            "teacher_disagreement",
            "diagnosis",
            "high",
            0.84,
            "The policy frequently disagrees with a stronger reference/teacher policy on decisions with positive regret.",
            {
                "reference_flagged": ref_flagged,
                "disagreement_rate": disagreement_rate,
                "teacher_advantage": round(float(teacher_adv), 4) if isinstance(teacher_adv, (int, float)) else None,
                "mean_regret": round(float(mean_regret), 4) if isinstance(mean_regret, (int, float)) else None,
            },
        )
        add_finding(
            "teacher_distillation_or_feature_hypothesis",
            "teacher_disagreement",
            "hypothesis",
            "medium",
            0.62,
            "Teacher-assisted exploration, reference opponent mixing (multiplayer), or missing action features may close the gap; verify distillation pays for its compute cost.",
            {"is_multiplayer": is_mp, "teacher_uses_search": bool(teacher.get("uses_search", False))},
            caveats=["A stronger teacher (especially search) does not guarantee single-pass distillation improves greedy play."],
        )
    elif isinstance(disagreement_rate, (int, float)) and disagreement_rate >= 0.15 and isinstance(teacher_adv, (int, float)) and teacher_adv <= 0.0:
        covered["teacher_disagreement"] = "benign_or_student_stronger"
        add_finding(
            "teacher_disagreement_non_costly",
            "teacher_disagreement",
            "diagnosis",
            "info",
            0.8,
            "The policy disagrees with the teacher, but the teacher shows no net advantage; imitating the teacher risks regressing.",
            {"disagreement_rate": disagreement_rate, "teacher_advantage": round(float(teacher_adv), 4)},
        )
    else:
        covered["teacher_disagreement"] = "low_or_unmeasured"
        add_finding(
            "teacher_disagreement_low",
            "teacher_disagreement",
            "diagnosis",
            "info",
            0.65,
            "No costly teacher disagreement was flagged in the supplied report.",
            {"reference_flagged": ref_flagged, "teacher_advantage": teacher_adv},
        )

    # ------------------------------------------------------------------
    # 8. Missing Historical Context
    # ------------------------------------------------------------------
    missing_ctx: list[str] = []
    if len(eval_history) < 2 and not plateau.get("evaluations"):
        missing_ctx.append("no_eval_history")
    if not metrics_rows:
        missing_ctx.append("no_training_metrics")
    if not mistake or not games_info:
        missing_ctx.append("no_mistake_report")
    if not decisions:
        missing_ctx.append("no_decision_traces")
    if not prof:
        missing_ctx.append("no_game_profile")
    if not history:
        missing_ctx.append("no_prior_experiment_history")

    if missing_ctx:
        covered["missing_historical_context"] = "incomplete"
        add_finding(
            "missing_historical_context",
            "missing_historical_context",
            "diagnosis",
            "medium" if len(missing_ctx) >= 3 else "low",
            0.95,
            f"Historical context is incomplete ({', '.join(missing_ctx)}); recommendations relying on absent signals remain hypotheses.",
            {"missing_context": missing_ctx},
        )
    else:
        covered["missing_historical_context"] = "complete"
        add_finding(
            "historical_context_present",
            "missing_historical_context",
            "diagnosis",
            "info",
            0.9,
            "Evaluation history, training metrics, mistake report, decision traces, profile, and prior history are all present.",
            {"eval_points": len(eval_history), "metric_rows": len(metrics_rows), "prior_runs": len(history or [])},
        )

    diagnoses_list = [f for f in findings if f["classification"] == "diagnosis"]
    hypotheses_list = [f for f in findings if f["classification"] == "hypothesis"]
    return {
        "plateau_status": p_status,
        "current_score": current_score,
        "covered_dimensions": covered,
        "findings": findings,
        "diagnoses": diagnoses_list,
        "hypotheses": hypotheses_list,
        "misleading_signals": {
            "high_value_accuracy_with_poor_actions": misleading_high_val_poor_act,
            "repeated_positions_without_escape": inescapable_repetition,
        },
        "context_summary": {
            "metrics_rows": len(metrics_rows),
            "eval_points": len(eval_history),
            "decision_rows": len(decisions),
            "mistake_items": len(items),
        },
    }


def _dedupe_proposals(items: list[dict[str, Any]]) -> list[dict[str, Any]]:
    seen: set[str] = set()
    out: list[dict[str, Any]] = []
    for item in items:
        key = json.dumps(
            {"strategy": item["strategy"], "overrides": item["overrides"]},
            sort_keys=True,
            separators=(",", ":"),
        )
        if key not in seen:
            seen.add(key)
            out.append(item)
    return out


def proposals(
    config: dict[str, Any] | str | Path,
    profile: dict[str, Any] | None,
    report: dict[str, Any] | None,
    *,
    history: list[dict[str, Any]] | str | Path | sqlite3.Connection | None = None,
    use_history: bool = True,
    objective: str | None = None,
    budget: dict[str, Any] | None = None,
    allowed_assistance: dict[str, Any] | Iterable[str] | None = None,
    max_proposals: int = 8,
    seed: int = 0,
) -> list[dict[str, Any]]:
    """Turn game profile, plateau/mistake reports, and optional history into ranked proposals.

    Each returned proposal dict contains:
        - `strategy`: stable strategy name
        - `overrides`: dict of valid dotted AlphaArena config keys
        - `reason`: evidence-backed human-readable rationale
        - `kind`: diagnosis_driven | hypothesis_driven | history_recommended | cold_start_baseline | exploration
        - `basis`: list of finding IDs (diagnoses / hypotheses)
        - `expected_cost`: compute, updates, wall-time estimate, inference overhead, scratch flag
        - `priority`: numeric ranking score (list is returned sorted descending)
        - `evidence`: structured evidence dictionary
        - `contributing_runs`: historical runs that influenced the proposal (empty if none)
    """
    cfg = _normalize_config(config)
    prof = profile if isinstance(profile, dict) else {}
    rep = report if isinstance(report, dict) else {}

    # Allow callers to pass history inside report if not given as kwarg
    effective_history = history if history is not None else rep.get("history")
    history_enabled = bool(use_history) and not bool(rep.get("disable_recommendations", False))
    loaded_history = _load_history_records(effective_history) if (effective_history is not None and history_enabled) else []

    diag = diagnose(cfg, prof, rep, history=loaded_history)
    finding_ids = {f["id"] for f in diag["findings"]}
    caps = prof.get("capabilities") or {}
    multiplayer = prof.get("multiplayer") or {}
    is_mp = bool(multiplayer.get("is_multiplayer", False))
    ep_len_mean = (prof.get("episode_lengths") or {}).get("mean") or 30.0
    p_status = diag["plateau_status"]

    trial_updates = int(_cfg_get(cfg, "loop.trial_updates", 50))
    cur_version = int(
        (rep.get("plateau") or {}).get("version")
        or rep.get("version")
        or (rep.get("metrics")[-1].get("version") if isinstance(rep.get("metrics"), list) and rep.get("metrics") else 0)
        or _cfg_get(cfg, "train.total_updates", 0)
        or 0
    )
    cur_lr = float(_cfg_get(cfg, "train.lr", 3e-4))
    cur_ent = float(_cfg_get(cfg, "train.entropy_coef", 0.01))
    cur_gamma = float(_cfg_get(cfg, "train.gamma", 0.997))
    cur_seg = int(_cfg_get(cfg, "train.segment_steps", 32))
    cur_gae = float(_cfg_get(cfg, "train.gae_lambda", 0.95))
    cur_val_coef = float(_cfg_get(cfg, "train.value_coef", 0.5))
    cur_epochs = int(_cfg_get(cfg, "train.epochs", 2))
    cur_d_model = int(_cfg_get(cfg, "model.d_model", 128))
    cur_n_layers = int(_cfg_get(cfg, "model.n_layers", 3))
    cur_n_heads = int(_cfg_get(cfg, "model.n_heads", 4))

    candidates: list[dict[str, Any]] = []
    skipped_strategies: list[dict[str, str]] = []

    def add_prop(
        strategy: str,
        overrides: dict[str, Any],
        reason: str,
        *,
        kind: str,
        basis: list[str],
        priority: float,
        relative_compute: str,
        estimated_updates: int,
        inference_overhead: str = "none",
        requires_scratch: bool = False,
        evidence: dict[str, Any] | None = None,
        contributing_runs: list[dict[str, Any]] | None = None,
    ) -> None:
        candidates.append(
            {
                "strategy": strategy,
                "overrides": overrides,
                "reason": reason,
                "kind": kind,
                "basis": list(basis),
                "expected_cost": _cost_block(
                    cfg,
                    prof,
                    relative_compute=relative_compute,
                    estimated_updates=estimated_updates,
                    inference_overhead=inference_overhead,
                    requires_scratch=requires_scratch,
                ),
                "priority": round(float(priority), 4),
                "evidence": dict(evidence or {}),
                "contributing_runs": list(contributing_runs or []),
            }
        )

    # 1. While improving -> propose longer training FIRST!
    if p_status == "improving":
        extra = max(trial_updates, int(_cfg_get(cfg, "loop.plateau_window", 25)))
        next_updates = max(cur_version + extra, extra)
        add_prop(
            "continue_training",
            {"train.total_updates": next_updates},
            f"Evaluation score is still improving (diagnosis: learning_progress_improving); extend training to {next_updates} updates before altering the recipe.",
            kind="diagnosis_driven",
            basis=["learning_progress_improving"],
            priority=100.0,
            relative_compute="medium",
            estimated_updates=extra,
            evidence={"plateau_status": p_status, "current_version": cur_version, "target_updates": next_updates},
        )
    elif p_status in ("insufficient", "unclear", "unknown"):
        extra = max(trial_updates, int(_cfg_get(cfg, "loop.plateau_window", 25)))
        next_updates = max(cur_version + extra, extra)
        add_prop(
            "continue_training",
            {"train.total_updates": next_updates},
            f"Learning progress is '{p_status}'; collect more updates and evaluations up to {next_updates} updates to establish a clear baseline.",
            kind="hypothesis_driven",
            basis=["learning_progress_uncertain"],
            priority=72.0,
            relative_compute="medium",
            estimated_updates=extra,
            evidence={"plateau_status": p_status, "current_version": cur_version},
        )

    # 2. Stale samples / PPO instability -> stabilize updates
    if "stale_samples_detected" in finding_ids:
        stab_overrides: dict[str, Any] = {
            "train.lr": round(max(1e-5, cur_lr * 0.5), 7),
            "train.target_kl": 0.02,
        }
        if cur_epochs > 1:
            stab_overrides["train.epochs"] = 1
        add_prop(
            "stabilize_ppo_staleness",
            stab_overrides,
            "Observed elevated stale samples, clipping, or KL drift; reduce learning rate, limit PPO epochs, and enable target_kl early stopping.",
            kind="diagnosis_driven",
            basis=["stale_samples_detected"],
            priority=92.0 if p_status != "improving" else 55.0,
            relative_compute="low",
            estimated_updates=trial_updates,
            evidence=next(f["evidence"] for f in diag["findings"] if f["id"] == "stale_samples_detected"),
        )

    # 3. Entropy collapse or near-uniform entropy
    if "entropy_collapse" in finding_ids:
        new_ent = round(min(0.05, max(0.02, cur_ent * 2.5)), 5)
        decay_start = max(1, cur_version + 1)
        decay_end = decay_start + max(10, trial_updates)
        add_prop(
            "entropy_schedule",
            {
                "train.entropy_coef": new_ent,
                "train.entropy_coef_final": round(max(0.002, cur_ent * 0.5), 5),
                "train.entropy_decay_start": decay_start,
                "train.entropy_decay_end": decay_end,
            },
            "Policy entropy collapsed prematurely; raise initial entropy bonus with a linear decay schedule to restore exploration.",
            kind="diagnosis_driven",
            basis=["entropy_collapse"],
            priority=88.0,
            relative_compute="low",
            estimated_updates=trial_updates,
            evidence=next(f["evidence"] for f in diag["findings"] if f["id"] == "entropy_collapse"),
        )
    elif "entropy_near_uniform" in finding_ids:
        add_prop(
            "decay_entropy_and_boost_lr",
            {
                "train.entropy_coef": round(max(0.001, cur_ent * 0.35), 5),
                "train.lr": round(min(3e-3, cur_lr * 1.5), 7),
            },
            "Policy entropy remains near uniform; lower entropy regularization and increase learning rate so the policy sharpens.",
            kind="diagnosis_driven",
            basis=["entropy_near_uniform"],
            priority=82.0,
            relative_compute="low",
            estimated_updates=trial_updates,
            evidence=next(f["evidence"] for f in diag["findings"] if f["id"] == "entropy_near_uniform"),
        )

    # 4. Misleading Signal #1: High value accuracy with poor actions
    if "misleading_high_value_accuracy_poor_actions" in finding_ids:
        # Specifically AVOID critic-only value_coef hikes; focus on policy exploration, credit assignment & action quality
        add_prop(
            "policy_exploration_and_credit_assignment",
            {
                "train.entropy_coef": round(min(0.04, max(0.015, cur_ent * 2.0)), 5),
                "train.clip": 0.25,
                "train.gae_lambda": min(0.99, max(cur_gae, 0.97)),
            },
            "Value head is already accurate while actions are poor (misleading critic signal); prioritize policy exploration and advantage estimation rather than increasing value_coef.",
            kind="hypothesis_driven",
            basis=["misleading_high_value_accuracy_poor_actions", "policy_action_selection_bottleneck"],
            priority=87.0,
            relative_compute="medium",
            estimated_updates=trial_updates,
            evidence=next(
                f["evidence"] for f in diag["findings"] if f["id"] == "misleading_high_value_accuracy_poor_actions"
            ),
        )
    elif "value_calibration_poor" in finding_ids:
        new_seg = min(128, max(cur_seg * 2, int(round(ep_len_mean)))) if ep_len_mean > cur_seg else max(16, cur_seg)
        add_prop(
            "tune_value_calibration",
            {
                "train.value_coef": round(min(1.0, max(0.75, cur_val_coef * 1.5)), 4),
                "train.segment_steps": int(new_seg),
                "train.gae_lambda": min(0.99, max(cur_gae, 0.97)),
            },
            "Value predictions are poorly calibrated relative to realized outcomes; strengthen critic supervision and extend GAE segments.",
            kind="diagnosis_driven",
            basis=["value_calibration_poor", "value_horizon_or_capacity_hypothesis"],
            priority=85.0,
            relative_compute="medium",
            estimated_updates=trial_updates,
            evidence=next(f["evidence"] for f in diag["findings"] if f["id"] == "value_calibration_poor"),
        )

    # 5. Repeated observations — distinguish actionable loops from inescapable dead-ends!
    if "misleading_inescapable_repetition" in finding_ids:
        # Do NOT recommend repeat_penalty or memory-only loop breakers as primary fix!
        target_gamma = 0.999 if cur_gamma < 0.999 else 1.0
        target_seg = max(64, cur_seg * 2) if cur_seg > 0 else 0
        overrides_dead: dict[str, Any] = {
            "train.gamma": target_gamma,
            "train.segment_steps": target_seg,
            "train.gae_lambda": min(0.99, max(cur_gae, 0.98)),
        }
        if caps.get("has_dead_position_setting"):
            overrides_dead["settings.train.dead_position_detection"] = 1
        add_prop(
            "upstream_credit_assignment_for_dead_ends",
            overrides_dead,
            "Repeated observations lack escape actions (dead-end/forced cycle); avoid local repeat penalties and instead extend upstream credit assignment to prevent entering dead positions.",
            kind="hypothesis_driven",
            basis=["misleading_inescapable_repetition", "upstream_decision_before_dead_end"],
            priority=86.0,
            relative_compute="medium",
            estimated_updates=trial_updates,
            evidence=next(f["evidence"] for f in diag["findings"] if f["id"] == "misleading_inescapable_repetition"),
        )
    elif "repeated_observations_looping" in finding_ids:
        rep_overrides: dict[str, Any] = {}
        disabled_groups = list(caps.get("disabled_hint_groups") or [])
        if "history" in disabled_groups:
            rep_overrides["hints.disable_groups"] = [g for g in disabled_groups if g != "history"]
        if caps.get("has_memory_setting"):
            rep_overrides["settings.train.memory"] = 1
            rep_overrides["settings.eval.memory"] = 1
        if caps.get("has_repeat_count_field"):
            rep_overrides["eval.repeat_penalty"] = 2.0
        if not rep_overrides:
            rep_overrides = {"train.entropy_coef": round(min(0.03, max(0.015, cur_ent * 1.8)), 5)}
        add_prop(
            "break_escapable_repetition",
            rep_overrides,
            "Repeated public observations occur while escape actions exist; enable public history/memory or repeat penalty (where supported) to break loops.",
            kind="hypothesis_driven",
            basis=["repeated_observations_looping", "memory_or_history_hypothesis"],
            priority=83.0,
            relative_compute="low",
            estimated_updates=trial_updates,
            inference_overhead="low" if "eval.repeat_penalty" in rep_overrides else "none",
            evidence=next(f["evidence"] for f in diag["findings"] if f["id"] == "repeated_observations_looping"),
        )

    # 6. Public hint groups currently disabled
    disabled_groups = list(caps.get("disabled_hint_groups") or [])
    if disabled_groups and p_status in ("plateau", "declining", "unknown", "unclear"):
        add_prop(
            "enable_public_hint_groups",
            {"hints.disable_groups": []},
            f"Schema exposes disabled public hint groups ({', '.join(disabled_groups)}); test enabling them in a paired trial.",
            kind="hypothesis_driven",
            basis=[f"learning_progress_{p_status}"] if p_status in ("plateau", "declining") else ["learning_progress_uncertain"],
            priority=79.0,
            relative_compute="low",
            estimated_updates=trial_updates,
            inference_overhead="low",
            evidence={"disabled_hint_groups": disabled_groups},
        )

    # 7. Lookahead hints (capability + privacy guard!)
    can_lookahead = (
        bool(caps.get("snapshot_restore"))
        and bool(caps.get("lookahead_configured"))
        and not bool(caps.get("lookahead_enabled"))
        and not bool(caps.get("lookahead_forbids_private_state"))
    )
    if can_lookahead and (
        p_status in ("plateau", "declining")
        or "misleading_high_value_accuracy_poor_actions" in finding_ids
        or "teacher_disagreement_costly" in finding_ids
    ):
        add_prop(
            "enable_lookahead_hints",
            {"hints.lookahead.enabled": True},
            "Simulator supports snapshot_restore without private-state restriction and defines a lookahead block; test enabling lookahead action hints.",
            kind="hypothesis_driven",
            basis=[fid for fid in ("misleading_high_value_accuracy_poor_actions", "teacher_disagreement_costly", f"learning_progress_{p_status}") if fid in finding_ids],
            priority=81.0,
            relative_compute="high",
            estimated_updates=trial_updates,
            inference_overhead="high",
            evidence={"snapshot_cost": prof.get("snapshot_cost") or {}},
        )
    elif bool(caps.get("lookahead_forbids_private_state")):
        skipped_strategies.append(
            {"strategy": "enable_lookahead_hints", "reason": "forbid_private_state is set in config"}
        )
    elif not caps.get("snapshot_restore"):
        skipped_strategies.append(
            {"strategy": "enable_lookahead_hints", "reason": "simulator lacks snapshot_restore capability"}
        )

    # 8. Teacher disagreement & multiplayer self-play opponent mix
    if "teacher_disagreement_costly" in finding_ids:
        if is_mp and caps.get("reference_bot"):
            cur_ref = float(_cfg_get(cfg, "selfplay.reference", 0.0))
            new_ref = round(min(0.4, max(0.25, cur_ref + 0.15)), 3)
            new_snap = round(float(_cfg_get(cfg, "selfplay.snapshot", 0.25)), 3)
            new_cur = round(max(0.3, 1.0 - new_ref - new_snap), 3)
            add_prop(
                "increase_reference_opponent_mix",
                {
                    "selfplay.reference": new_ref,
                    "selfplay.snapshot": new_snap,
                    "selfplay.current": new_cur,
                },
                "Multiplayer policy shows costly disagreement with a stronger reference bot; increase reference opponent share in self-play.",
                kind="hypothesis_driven",
                basis=["teacher_disagreement_costly", "teacher_distillation_or_feature_hypothesis"],
                priority=84.0,
                relative_compute="medium",
                estimated_updates=trial_updates,
                evidence=next(f["evidence"] for f in diag["findings"] if f["id"] == "teacher_disagreement_costly"),
            )
        else:
            add_prop(
                "tune_policy_for_teacher_gap",
                {
                    "train.lr": round(max(1e-4, cur_lr * 0.7), 7),
                    "train.steps_per_update": int(_cfg_get(cfg, "train.steps_per_update", 4096) * 2),
                },
                "Policy diverges from a stronger reference/teacher on high-regret moves; increase batch size and refine learning rate for lower-variance policy updates.",
                kind="hypothesis_driven",
                basis=["teacher_disagreement_costly", "teacher_distillation_or_feature_hypothesis"],
                priority=78.0,
                relative_compute="medium",
                estimated_updates=trial_updates,
                evidence=next(f["evidence"] for f in diag["findings"] if f["id"] == "teacher_disagreement_costly"),
            )

    # 9. Reward sparsity
    if "reward_sparsity_high" in finding_ids:
        shaping_list = list(_cfg_get(cfg, "reward.shaping", []) or [])
        if shaping_list:
            w0 = float(shaping_list[0].get("weight", 0.01))
            add_prop(
                "tune_reward_shaping_weight",
                {"reward.shaping.0.weight": round(max(0.01, w0 * 2.0), 5)},
                "Sparse reward signal detected; test increasing the first configured shaping term weight (validate on unshaped win rate).",
                kind="hypothesis_driven",
                basis=["reward_sparsity_high", "reward_shaping_hypothesis"],
                priority=77.0,
                relative_compute="medium",
                estimated_updates=trial_updates,
                evidence=next(f["evidence"] for f in diag["findings"] if f["id"] == "reward_sparsity_high"),
            )
        else:
            add_prop(
                "sparse_reward_horizon_and_exploration",
                {
                    "train.gamma": 0.999 if cur_gamma < 0.999 else cur_gamma,
                    "train.entropy_coef": round(min(0.03, max(0.02, cur_ent * 2.0)), 5),
                    "train.segment_steps": max(64, cur_seg * 2) if cur_seg > 0 else 0,
                },
                "Sparse terminal rewards with no shaping terms configured; raise discount/horizon and exploration bonus to discover winning trajectories.",
                kind="hypothesis_driven",
                basis=["reward_sparsity_high", "reward_shaping_hypothesis"],
                priority=77.0,
                relative_compute="medium",
                estimated_updates=trial_updates,
                evidence=next(f["evidence"] for f in diag["findings"] if f["id"] == "reward_sparsity_high"),
            )

    # 10. Plateau alternatives: credit assignment & model capacity (scratch) & self-play diversity
    if p_status in ("plateau", "declining"):
        add_prop(
            "tune_credit_assignment",
            {
                "train.gamma": round(min(0.999, max(cur_gamma, 0.998)), 4) if ep_len_mean >= 40 else 0.99,
                "train.gae_lambda": 0.98 if cur_gae < 0.97 else 0.92,
                "train.segment_steps": max(64, cur_seg * 2) if (cur_seg > 0 and ep_len_mean > cur_seg) else 0,
            },
            "Training has plateaued; test alternative discount and GAE credit-assignment horizon.",
            kind="hypothesis_driven",
            basis=[f"learning_progress_{p_status}"],
            priority=76.0,
            relative_compute="medium",
            estimated_updates=trial_updates,
            evidence={"mean_episode_length": ep_len_mean, "current_gamma": cur_gamma, "current_segment_steps": cur_seg},
        )
        if is_mp:
            add_prop(
                "diversify_selfplay_pool",
                {
                    "selfplay.pool_size": max(12, int(_cfg_get(cfg, "selfplay.pool_size", 8)) + 4),
                    "selfplay.snapshot": round(min(0.4, max(0.3, float(_cfg_get(cfg, "selfplay.snapshot", 0.2)))), 3),
                    "selfplay.current": 0.5,
                },
                "Multiplayer training plateaued; broaden the opponent snapshot pool to reduce self-play cycling.",
                kind="hypothesis_driven",
                basis=[f"learning_progress_{p_status}"],
                priority=75.0,
                relative_compute="medium",
                estimated_updates=trial_updates,
                evidence={"is_multiplayer": True},
            )
        next_d = min(256, cur_d_model * 2) if cur_d_model < 256 else cur_d_model
        next_layers = min(6, cur_n_layers + 1)
        if next_d != cur_d_model or next_layers != cur_n_layers:
            add_prop(
                "scale_model_capacity",
                {
                    "model.d_model": next_d,
                    "model.n_layers": next_layers,
                    "model.n_heads": max(cur_n_heads, 4),
                },
                "Training plateaued at current network size; benchmark a larger transformer from scratch under matched compute.",
                kind="hypothesis_driven",
                basis=[f"learning_progress_{p_status}"],
                priority=70.0,
                relative_compute="high",
                estimated_updates=max(trial_updates * 2, 40),
                inference_overhead="medium",
                requires_scratch=True,
                evidence={"current_d_model": cur_d_model, "current_n_layers": cur_n_layers},
            )

    # 11. Merge history recommendations when provided & enabled (Issue #23)
    if effective_history is not None and history_enabled and prof:
        rec = recommend_recipes(
            cfg,
            prof,
            effective_history,
            enabled=True,
            objective=objective,
            budget=budget,
            allowed_assistance=allowed_assistance,
            max_recommendations=max(3, max_proposals // 2),
            exploration_slots=1,
            seed=seed,
        )
        for cand in rec["candidates"]:
            # If currently improving, keep continue_training ranked above history overrides
            prio = float(cand["priority"])
            if p_status == "improving" and prio >= 95.0:
                prio = 65.0
            candidates.append({**cand, "priority": round(prio, 4)})
    elif not candidates:
        # Explicit cold-start baseline when no report evidence triggered specific changes
        add_prop(
            "cold_start_baseline",
            {},
            "No plateau, bottleneck, or compatible prior history detected; run the unmodified baseline config first.",
            kind="cold_start_baseline",
            basis=["missing_historical_context"] if "missing_historical_context" in finding_ids else [],
            priority=60.0,
            relative_compute="low",
            estimated_updates=trial_updates,
            evidence={"cold_start": True},
        )

    candidates = _dedupe_proposals(candidates)
    candidates.sort(key=lambda item: (-float(item["priority"]), item["strategy"]))
    if max_proposals > 0:
        candidates = candidates[:max_proposals]
    return candidates


# ---------------------------------------------------------------------------
# Issue #23: Profile Similarity, Compatibility Filtering & History Recommendations
# ---------------------------------------------------------------------------

# (feature_name, scale, weight)
_PROFILE_SIMILARITY_SPEC: tuple[tuple[str, float, float], ...] = (
    ("is_multiplayer", 1.0, 2.5),
    ("log_players", 1.0, 1.5),
    ("log_episode_length", 1.5, 1.8),
    ("log_branching", 1.2, 1.5),
    ("forced_action_rate", 0.5, 0.8),
    ("log_obs_entities", 1.5, 1.2),
    ("log_obs_bytes", 2.0, 0.8),
    ("reward_sparsity", 0.5, 1.8),
    ("repetition_rate", 0.4, 1.4),
    ("has_hidden_info", 1.0, 1.6),
    ("has_reference_bot", 1.0, 0.8),
    ("has_snapshot_restore", 1.0, 0.8),
)


def _extract_profile_features(prof: dict[str, Any] | None) -> dict[str, float]:
    if not isinstance(prof, dict) or not prof:
        return {}
    # Allow compact feature dicts directly
    if "features" in prof and isinstance(prof["features"], dict):
        return {k: float(v) for k, v in prof["features"].items() if isinstance(v, (int, float))}

    feats: dict[str, float] = {}
    mp = prof.get("multiplayer") or {}
    if "is_multiplayer" in mp:
        feats["is_multiplayer"] = 1.0 if mp["is_multiplayer"] else 0.0
    players_max = (mp.get("players") or {}).get("max")
    if isinstance(players_max, (int, float)) and players_max >= 1:
        feats["log_players"] = math.log1p(float(players_max))
        feats.setdefault("is_multiplayer", 1.0 if players_max > 1 else 0.0)

    ep_mean = (prof.get("episode_lengths") or {}).get("mean")
    if isinstance(ep_mean, (int, float)) and ep_mean >= 0:
        feats["log_episode_length"] = math.log1p(float(ep_mean))

    act = prof.get("action_counts") or {}
    if isinstance(act.get("mean"), (int, float)) and act["mean"] >= 0:
        feats["log_branching"] = math.log1p(float(act["mean"]))
    if isinstance(act.get("forced_action_rate"), (int, float)):
        feats["forced_action_rate"] = float(act["forced_action_rate"])

    obs = prof.get("observation_sizes") or {}
    ent_mean = (obs.get("entity_count") or {}).get("mean")
    if isinstance(ent_mean, (int, float)) and ent_mean >= 0:
        feats["log_obs_entities"] = math.log1p(float(ent_mean))
    bytes_mean = (obs.get("frame_bytes") or {}).get("mean")
    if isinstance(bytes_mean, (int, float)) and bytes_mean >= 0:
        feats["log_obs_bytes"] = math.log1p(float(bytes_mean))

    rew = prof.get("rewards") or {}
    if isinstance(rew.get("reward_sparsity"), (int, float)):
        feats["reward_sparsity"] = float(rew["reward_sparsity"])
    elif isinstance(rew.get("win_rate"), (int, float)):
        feats["reward_sparsity"] = 1.0 - float(rew["win_rate"])

    rep = prof.get("repetition") or {}
    if isinstance(rep.get("repeated_observation_rate"), (int, float)):
        feats["repetition_rate"] = float(rep["repeated_observation_rate"])

    hidden = prof.get("hidden_information") or {}
    if "has_privileged_fields" in hidden or "forbid_private_state" in hidden:
        feats["has_hidden_info"] = (
            1.0 if (hidden.get("has_privileged_fields") or hidden.get("forbid_private_state")) else 0.0
        )

    caps = prof.get("capabilities") or {}
    if isinstance(caps, dict):
        if "reference_bot" in caps:
            feats["has_reference_bot"] = 1.0 if caps["reference_bot"] else 0.0
        if "snapshot_restore" in caps:
            feats["has_snapshot_restore"] = 1.0 if caps["snapshot_restore"] else 0.0
    return feats


def profile_similarity(profile_a: dict[str, Any], profile_b: dict[str, Any]) -> dict[str, Any]:
    """Compute interpretable similarity in [0.0, 1.0] between two game profiles."""
    fa = _extract_profile_features(profile_a)
    fb = _extract_profile_features(profile_b)
    shared: list[str] = []
    missing: list[str] = []
    contributions: dict[str, float] = {}
    weighted_dist = 0.0
    total_weight = 0.0

    for name, scale, weight in _PROFILE_SIMILARITY_SPEC:
        if name in fa and name in fb:
            shared.append(name)
            diff = abs(fa[name] - fb[name]) / max(1e-9, scale)
            weighted_dist += weight * diff
            total_weight += weight
            contributions[name] = round(math.exp(-diff), 4)
        else:
            missing.append(name)

    if total_weight <= 0.0:
        return {
            "similarity": 0.0,
            "distance": None,
            "shared_features": [],
            "missing_features": missing,
            "feature_contributions": {},
        }

    norm_dist = weighted_dist / total_weight
    # Penalize slightly if few features overlap, and apply a structural penalty across SP/MP boundary
    overlap = len(shared) / len(_PROFILE_SIMILARITY_SPEC)
    mp_factor = 1.0
    if "is_multiplayer" in fa and "is_multiplayer" in fb and abs(fa["is_multiplayer"] - fb["is_multiplayer"]) > 0.5:
        mp_factor = 0.55
    sim = math.exp(-1.25 * norm_dist) * (0.5 + 0.5 * overlap) * mp_factor
    return {
        "similarity": round(max(0.0, min(1.0, sim)), 6),
        "distance": round(norm_dist, 6),
        "shared_features": shared,
        "missing_features": missing,
        "feature_contributions": contributions,
    }


def _load_history_records(
    history: list[dict[str, Any]] | str | Path | sqlite3.Connection | None,
) -> list[dict[str, Any]]:
    if history is None:
        return []
    if isinstance(history, list):
        return [dict(r) for r in history if isinstance(r, dict)]
    if isinstance(history, sqlite3.Connection):
        rows: list[dict[str, Any]] = []
        try:
            for path, raw in history.execute("SELECT path, data FROM runs ORDER BY path"):
                item = json.loads(raw)
                if isinstance(item, dict):
                    item.setdefault("manifest", path)
                    rows.append(item)
        except Exception:
            pass
        return rows
    if isinstance(history, (str, Path)):
        p = Path(history)
        if p.is_file():
            if p.suffix == ".sqlite" or p.suffix == ".db":
                conn = sqlite3.connect(p)
                try:
                    return _load_history_records(conn)
                finally:
                    conn.close()
            text = p.read_text(encoding="utf-8").strip()
            if not text:
                return []
            if text.startswith("["):
                data = json.loads(text)
                return [dict(r) for r in data if isinstance(r, dict)]
            return _load_jsonl(p)
        if p.is_dir():
            if (p / "history.sqlite").is_file():
                return _load_history_records(p / "history.sqlite")
            out: list[dict[str, Any]] = []
            for mpath in sorted(p.rglob("manifest.json")):
                try:
                    item = json.loads(mpath.read_text(encoding="utf-8"))
                    if isinstance(item, dict):
                        item.setdefault("manifest", str(mpath.resolve()))
                        out.append(item)
                except Exception:
                    continue
            return out
    return []


def _record_run_id(record: dict[str, Any], index: int) -> str:
    return str(
        record.get("run_id")
        or record.get("id")
        or record.get("name")
        or record.get("manifest")
        or f"run_{index}"
    )


def _record_overrides(record: dict[str, Any]) -> dict[str, Any]:
    if isinstance(record.get("overrides"), dict):
        return dict(record["overrides"])
    recipe = record.get("recipe")
    if isinstance(recipe, dict):
        if isinstance(recipe.get("overrides"), dict):
            return dict(recipe["overrides"])
        return dict(recipe)
    return {}


def _record_assistance_tags(record: dict[str, Any], overrides: dict[str, Any]) -> set[str]:
    tags: set[str] = set()
    raw = record.get("assistance")
    if isinstance(raw, dict):
        for k, v in raw.items():
            if isinstance(v, bool):
                if v:
                    tags.add(str(k))
            elif isinstance(v, (list, tuple)) and v:
                tags.add(str(k))
            elif isinstance(v, (int, float)) and v > 0:
                tags.add(str(k))
            elif isinstance(v, str) and v and v.lower() not in ("none", "off", "false"):
                tags.add(str(k))
    elif isinstance(raw, (list, tuple, set)):
        for item in raw:
            if item:
                tags.add(str(item))
    if overrides.get("hints.lookahead.enabled") is True:
        tags.add("lookahead")
    if float(overrides.get("selfplay.reference", 0.0) or 0.0) > 0:
        tags.add("reference_bot")
    if overrides.get("settings.train.memory") or overrides.get("settings.eval.memory"):
        tags.add("memory")
    return tags


def _record_outcome_delta(record: dict[str, Any]) -> tuple[float | None, float | None, str]:
    outcome = record.get("outcome") if isinstance(record.get("outcome"), dict) else {}
    status = str(outcome.get("status") or outcome.get("decision") or record.get("status") or record.get("decision") or "completed").lower()
    score = outcome.get("score")
    if score is None:
        score = outcome.get("win_rate")
    if score is None:
        score = record.get("score")
    if score is None:
        score = record.get("win_rate")
    delta = outcome.get("delta")
    if delta is None:
        delta = record.get("delta")
    baseline = outcome.get("baseline_score")
    if baseline is None:
        baseline = record.get("baseline_score")
    if delta is None and isinstance(score, (int, float)) and isinstance(baseline, (int, float)):
        delta = float(score) - float(baseline)
    score_f = float(score) if isinstance(score, (int, float)) and math.isfinite(score) else None
    delta_f = float(delta) if isinstance(delta, (int, float)) and math.isfinite(delta) else None
    return delta_f, score_f, status


def _extract_budget_metrics(budget: dict[str, Any] | int | float | None, record: dict[str, Any] | None = None) -> dict[str, float | None]:
    out: dict[str, float | None] = {"updates": None, "wall_s": None, "inference_ms": None}
    src = budget if isinstance(budget, dict) else {}
    if isinstance(budget, (int, float)) and not isinstance(budget, bool):
        out["wall_s"] = float(budget)
    for k, target_k in (
        ("updates", "updates"),
        ("max_updates", "updates"),
        ("budget_updates", "updates"),
        ("wall_s", "wall_s"),
        ("wall_seconds", "wall_s"),
        ("max_wall_seconds", "wall_s"),
        ("budget_seconds", "wall_s"),
        ("inference_ms", "inference_ms"),
        ("latency_ms", "inference_ms"),
        ("max_inference_ms", "inference_ms"),
        ("inference_budget_ms", "inference_ms"),
    ):
        val = src.get(k)
        if val is None and isinstance(record, dict):
            val = record.get(k)
        if isinstance(val, (int, float)) and not isinstance(val, bool) and math.isfinite(val):
            out[target_k] = float(val)
    if isinstance(src.get("budget_hours"), (int, float)):
        out["wall_s"] = float(src["budget_hours"]) * 3600.0
    return out


def filter_compatible_history(
    history: list[dict[str, Any]] | str | Path | sqlite3.Connection | None,
    target_profile: dict[str, Any],
    *,
    target_game: str | None = None,
    target_game_version: str | None = None,
    objective: str | None = None,
    budget: dict[str, Any] | float | None = None,
    allowed_assistance: dict[str, Any] | Iterable[str] | None = None,
    exclude_games: Iterable[str] | None = None,
    budget_ratio_bounds: tuple[float, float] = (0.1, 4.0),
) -> tuple[list[dict[str, Any]], list[dict[str, Any]]]:
    """Filter historical runs for compatibility with the target game, version, budget, objective, and assistance.

    Also enforces test-split leakage prevention by excluding reserved test splits and any
    explicitly held-out games in `exclude_games`.

    Returns:
        `(compatible_records, excluded_records)` where each excluded entry records `run_id`, `game`, and `reason`.
    """
    records = _load_history_records(history)
    t_game = str(target_game if target_game is not None else target_profile.get("game", ""))
    t_ver = str(target_game_version if target_game_version is not None else target_profile.get("game_version", ""))
    t_caps = target_profile.get("capabilities") or {}
    t_mp = bool((target_profile.get("multiplayer") or {}).get("is_multiplayer", False))
    excluded_games_set = {str(g) for g in (exclude_games or [])}
    t_budget = _extract_budget_metrics(budget)

    allowed_assist_set: set[str] | None = None
    disallowed_assist_set: set[str] = set()
    if isinstance(allowed_assistance, dict):
        for k, v in allowed_assistance.items():
            if not v:
                disallowed_assist_set.add(str(k))
        if any(bool(v) for v in allowed_assistance.values()):
            allowed_assist_set = {str(k) for k, v in allowed_assistance.items() if v}
    elif allowed_assistance is not None:
        allowed_assist_set = {str(x) for x in allowed_assistance}

    compatible: list[dict[str, Any]] = []
    excluded: list[dict[str, Any]] = []

    for idx, rec in enumerate(records):
        run_id = _record_run_id(rec, idx)
        rec_game = str(rec.get("game") or (rec.get("profile") or {}).get("game") or "unknown")
        rec_ver = rec.get("game_version") or (rec.get("profile") or {}).get("game_version")

        def reject(reason: str) -> None:
            excluded.append({"run_id": run_id, "game": rec_game, "reason": reason})

        # 1. Test-split leakage check
        split = str(rec.get("split") or rec.get("seed_split") or (rec.get("outcome") or {}).get("split") or "").lower()
        if (
            split in TEST_SPLITS
            or bool(rec.get("is_test_split"))
            or bool(rec.get("uses_reserved_test_seeds"))
            or bool((rec.get("outcome") or {}).get("is_test_split"))
        ):
            reject("test_split_leakage")
            continue

        # 2. Held-out game exclusion (prevents cross-game evaluation leakage)
        if rec_game in excluded_games_set:
            reject("held_out_game_excluded")
            continue

        # 3. Same-game incompatible version check
        if t_game and rec_game == t_game and t_ver and rec_ver is not None and str(rec_ver) != t_ver:
            reject(f"incompatible_game_version ({rec_ver} != {t_ver})")
            continue

        # 4. Objective compatibility check
        rec_obj = rec.get("objective")
        if objective is not None:
            if rec_obj is None:
                reject("missing_objective")
                continue
            if str(rec_obj).lower() != str(objective).lower():
                reject(f"incompatible_objective ({rec_obj} != {objective})")
                continue

        # 5. Budget compatibility check (inference cap + training scale)
        rec_budget = _extract_budget_metrics(rec.get("budget"), rec)
        if t_budget["inference_ms"] is not None and rec_budget["inference_ms"] is not None:
            if rec_budget["inference_ms"] > t_budget["inference_ms"] * 1.05:
                reject(
                    f"exceeds_inference_budget ({rec_budget['inference_ms']}ms > {t_budget['inference_ms']}ms)"
                )
                continue
        lo_ratio, hi_ratio = budget_ratio_bounds
        budget_mismatch = False
        for axis in ("updates", "wall_s"):
            tb = t_budget[axis]
            rb = rec_budget[axis]
            if tb is not None and tb > 0 and rb is not None and rb > 0:
                ratio = rb / tb
                if ratio < lo_ratio or ratio > hi_ratio:
                    reject(f"incompatible_budget_{axis} ({rb} vs target {tb})")
                    budget_mismatch = True
                    break
        if budget_mismatch:
            continue

        # 6. Assistance & capability compatibility check
        overrides = _record_overrides(rec)
        assist_tags = _record_assistance_tags(rec, overrides)
        if assist_tags & disallowed_assist_set:
            reject(f"disallowed_assistance ({sorted(assist_tags & disallowed_assist_set)})")
            continue
        if allowed_assist_set is not None and not assist_tags.issubset(allowed_assist_set):
            extra = sorted(assist_tags - allowed_assist_set)
            reject(f"incompatible_assistance ({extra})")
            continue
        if "lookahead" in assist_tags and (
            not t_caps.get("snapshot_restore") or t_caps.get("lookahead_forbids_private_state")
        ):
            reject("target_lacks_lookahead_capability_or_forbids_private_state")
            continue
        if ("reference_bot" in assist_tags or "teacher" in assist_tags) and not t_caps.get("reference_bot"):
            reject("target_lacks_reference_bot_capability")
            continue
        if any(k.startswith("selfplay.") for k in overrides) and not t_mp:
            reject("multiplayer_override_on_single_player_game")
            continue
        if "eval.repeat_penalty" in overrides and not t_caps.get("has_repeat_count_field"):
            reject("target_lacks_repeat_count_field")
            continue
        if any(k.endswith(".memory") for k in overrides) and not t_caps.get("has_memory_setting"):
            reject("target_lacks_memory_setting")
            continue

        # 7. Must have an interpretable outcome
        delta, score, status = _record_outcome_delta(rec)
        if delta is None and score is None:
            reject("missing_outcome")
            continue
        if status == "failed":
            reject("failed_run")
            continue

        compatible.append(
            {
                **rec,
                "_run_id": run_id,
                "_game": rec_game,
                "_game_version": str(rec_ver) if rec_ver is not None else "unknown",
                "_overrides": overrides,
                "_delta": delta,
                "_score": score,
                "_status": status,
                "_assistance": sorted(assist_tags),
            }
        )

    return compatible, excluded


def _exploration_pool(cfg: dict[str, Any], target_profile: dict[str, Any]) -> list[dict[str, Any]]:
    """Capability-safe exploration recipes for cold-start or retaining exploration."""
    caps = target_profile.get("capabilities") or {}
    is_mp = bool((target_profile.get("multiplayer") or {}).get("is_multiplayer", False))
    cur_lr = float(_cfg_get(cfg, "train.lr", 3e-4))
    cur_ent = float(_cfg_get(cfg, "train.entropy_coef", 0.01))
    cur_gamma = float(_cfg_get(cfg, "train.gamma", 0.997))
    cur_seg = int(_cfg_get(cfg, "train.segment_steps", 32))

    pool: list[dict[str, Any]] = [
        {
            "strategy": "explore_higher_entropy",
            "overrides": {"train.entropy_coef": round(min(0.05, max(0.02, cur_ent * 2.5)), 5)},
            "reason": "Exploration slot: test stronger entropy regularization to prevent premature convergence.",
            "relative_compute": "low",
        },
        {
            "strategy": "explore_lower_lr",
            "overrides": {"train.lr": round(max(5e-5, cur_lr * 0.5), 7)},
            "reason": "Exploration slot: test a more conservative learning rate for steadier PPO updates.",
            "relative_compute": "low",
        },
        {
            "strategy": "explore_longer_horizon",
            "overrides": {
                "train.gamma": 0.999 if cur_gamma < 0.999 else 0.99,
                "train.segment_steps": max(64, cur_seg * 2) if cur_seg > 0 else 32,
            },
            "reason": "Exploration slot: probe longer GAE credit assignment.",
            "relative_compute": "medium",
        },
        {
            "strategy": "explore_higher_lr_batch",
            "overrides": {
                "train.lr": round(min(3e-3, cur_lr * 1.5), 7),
                "train.gae_lambda": 0.98,
            },
            "reason": "Exploration slot: probe faster policy updates with higher GAE lambda.",
            "relative_compute": "low",
        },
    ]
    if is_mp and caps.get("reference_bot"):
        pool.append(
            {
                "strategy": "explore_selfplay_reference_mix",
                "overrides": {"selfplay.current": 0.5, "selfplay.snapshot": 0.25, "selfplay.reference": 0.25},
                "reason": "Exploration slot: test balanced multiplayer self-play with reference opponents.",
                "relative_compute": "medium",
            }
        )
    return pool


def recommend_recipes(
    config: dict[str, Any] | str | Path,
    target_profile: dict[str, Any],
    history: list[dict[str, Any]] | str | Path | sqlite3.Connection | None = None,
    *,
    enabled: bool = True,
    objective: str | None = None,
    budget: dict[str, Any] | float | None = None,
    allowed_assistance: dict[str, Any] | Iterable[str] | None = None,
    max_recommendations: int = 5,
    exploration_slots: int = 1,
    min_similarity: float = 0.25,
    seed: int = 0,
    exclude_games: Iterable[str] | None = None,
) -> dict[str, Any]:
    """Prioritize initial recipes using historical outcomes and profile similarity.

    Always retains:
    - an explicit `cold_start_baseline` (`overrides: {}`)
    - exploration slot(s) (`is_exploration: True`)
    - per-suggestion provenance (`contributing_runs`)
    - an explicit `enabled=False` switch to disable history recommendations.
    """
    cfg = _normalize_config(config)
    trial_updates = int(_cfg_get(cfg, "loop.trial_updates", 50))
    target_meta = {
        "game": str(target_profile.get("game", "unknown")),
        "game_version": str(target_profile.get("game_version", "unknown")),
        "schema_hash": str(target_profile.get("schema_hash", "")),
    }

    cold_start_cand = {
        "strategy": "cold_start_baseline",
        "overrides": {},
        "reason": "Explicit cold-start baseline recipe (unmodified config) for fair comparison and transfer verification.",
        "kind": "cold_start_baseline",
        "basis": ["cold_start_baseline"],
        "expected_cost": _cost_block(cfg, target_profile, relative_compute="low", estimated_updates=trial_updates),
        "priority": 90.0,
        "evidence": {"cold_start": True},
        "contributing_runs": [],
        "is_cold_start_baseline": True,
        "is_exploration": False,
        "predicted_gain": 0.0,
        "uncertainty": None,
    }

    pool = _exploration_pool(cfg, target_profile)
    rng = random.Random(seed)
    rng.shuffle(pool)

    if not enabled:
        explore_cands = []
        for idx, item in enumerate(pool[: max(1, exploration_slots)]):
            explore_cands.append(
                {
                    "strategy": item["strategy"],
                    "overrides": dict(item["overrides"]),
                    "reason": item["reason"],
                    "kind": "exploration",
                    "basis": ["exploration_retention"],
                    "expected_cost": _cost_block(
                        cfg, target_profile, relative_compute=item["relative_compute"], estimated_updates=trial_updates
                    ),
                    "priority": round(60.0 - idx, 4),
                    "evidence": {"recommendations_disabled": True},
                    "contributing_runs": [],
                    "is_cold_start_baseline": False,
                    "is_exploration": True,
                    "predicted_gain": None,
                    "uncertainty": None,
                }
            )
        return {
            "enabled": False,
            "disabled_reason": "recommendations disabled by caller",
            "cold_start": True,
            "target": target_meta,
            "candidates": [cold_start_cand, *explore_cands][: max(1, max_recommendations)],
            "compatible_runs_count": 0,
            "excluded_runs": [],
            "penalized_recipes": [],
        }

    compatible, excluded = filter_compatible_history(
        history,
        target_profile,
        objective=objective,
        budget=budget,
        allowed_assistance=allowed_assistance,
        exclude_games=exclude_games,
    )

    # Group compatible runs by canonical override signature
    grouped: dict[str, dict[str, Any]] = {}
    for rec in compatible:
        overrides = rec["_overrides"]
        if not overrides:
            continue
        rec_profile = rec.get("profile") if isinstance(rec.get("profile"), dict) else {}
        if rec_profile:
            sim_info = profile_similarity(target_profile, rec_profile)
            sim = sim_info["similarity"]
        else:
            sim = 0.5 if rec["_game"] == target_meta["game"] else 0.0
        if sim < min_similarity:
            excluded.append(
                {
                    "run_id": rec["_run_id"],
                    "game": rec["_game"],
                    "reason": f"below_min_similarity ({sim:.3f} < {min_similarity:.3f})",
                }
            )
            continue

        sig = json.dumps(overrides, sort_keys=True, separators=(",", ":"))
        entry = grouped.setdefault(
            sig,
            {
                "strategy": str(rec.get("strategy") or "history_recommended_recipe"),
                "overrides": overrides,
                "runs": [],
            },
        )
        # Convert status/delta into signed transfer signal
        delta = rec["_delta"]
        if delta is None:
            if rec["_status"] in ("keep", "improved"):
                delta = 0.03
            elif rec["_status"] in ("reject", "regressed"):
                delta = -0.02
            else:
                delta = 0.0
        entry["runs"].append(
            {
                "run_id": rec["_run_id"],
                "game": rec["_game"],
                "game_version": rec["_game_version"],
                "similarity": round(sim, 4),
                "delta": round(float(delta), 6),
                "score": rec["_score"],
                "status": rec["_status"],
                "weight": round(sim * sim, 6),
            }
        )

    # Shrinkage-weighted scoring per recipe (shrinks toward 0 with prior weight 0.25)
    prior_shrink = 0.25
    ranked_history: list[dict[str, Any]] = []
    penalized: list[dict[str, Any]] = []
    for entry in grouped.values():
        runs = sorted(entry["runs"], key=lambda r: (-r["weight"], r["run_id"]))
        w_sum = math.fsum(r["weight"] for r in runs)
        mean_delta = math.fsum(r["weight"] * r["delta"] for r in runs) / (w_sum + prior_shrink)
        mean_sim = math.fsum(r["similarity"] for r in runs) / len(runs)
        var_delta = (
            math.fsum(r["weight"] * ((r["delta"] - mean_delta) ** 2) for r in runs) / max(1e-9, w_sum)
            if len(runs) > 1
            else 0.05
        )
        unc = math.sqrt(max(0.0, var_delta) / max(1, len(runs)))

        if mean_delta <= 0.0:
            penalized.append(
                {
                    "strategy": entry["strategy"],
                    "overrides": entry["overrides"],
                    "predicted_gain": round(mean_delta, 6),
                    "contributing_runs": runs,
                    "reason": "Historical outcomes on similar games were non-positive; deprioritized to reduce negative transfer.",
                }
            )
            continue

        run_refs = ", ".join(f"{r['run_id']} ({r['game']}, sim={r['similarity']:.2f}, delta={r['delta']:+.3f})" for r in runs[:3])
        ranked_history.append(
            {
                "strategy": entry["strategy"],
                "overrides": dict(entry["overrides"]),
                "reason": f"Prioritized from {len(runs)} compatible historical run(s) with similarity {mean_sim:.2f} and expected gain {mean_delta:+.3f}: {run_refs}.",
                "kind": "history_recommended",
                "basis": ["history_profile_similarity"],
                "expected_cost": _cost_block(
                    cfg,
                    target_profile,
                    relative_compute="high" if any(k.startswith("model.") for k in entry["overrides"]) else "medium",
                    estimated_updates=trial_updates,
                    requires_scratch=any(k.startswith("model.") for k in entry["overrides"]),
                ),
                "priority": round(80.0 + min(19.0, mean_delta * 100.0 * mean_sim), 4),
                "evidence": {
                    "mean_similarity": round(mean_sim, 4),
                    "weighted_gain": round(mean_delta, 6),
                    "n_contributing_runs": len(runs),
                },
                "contributing_runs": runs,
                "is_cold_start_baseline": False,
                "is_exploration": False,
                "predicted_gain": round(mean_delta, 6),
                "uncertainty": round(unc, 6),
            }
        )

    ranked_history.sort(key=lambda item: (-item["predicted_gain"], -item["priority"], item["strategy"]))

    # Assemble final list: explicit cold-start baseline + top history picks + retained exploration slot(s)
    n_explore = max(0, int(exploration_slots)) if max_recommendations >= 2 else 0
    if ranked_history and max_recommendations >= 2 and (max_recommendations - 1 - n_explore) < 1:
        n_explore = max(0, max_recommendations - 2)
    n_history_slots = max(0, max_recommendations - 1 - n_explore)
    selected_history = ranked_history[:n_history_slots]
    used_sigs = {
        json.dumps(item["overrides"], sort_keys=True, separators=(",", ":"))
        for item in [cold_start_cand, *selected_history]
    }

    explore_cands: list[dict[str, Any]] = []
    for item in pool:
        if len(explore_cands) >= n_explore:
            break
        sig = json.dumps(item["overrides"], sort_keys=True, separators=(",", ":"))
        if sig in used_sigs:
            continue
        used_sigs.add(sig)
        explore_cands.append(
            {
                "strategy": item["strategy"],
                "overrides": dict(item["overrides"]),
                "reason": item["reason"],
                "kind": "exploration",
                "basis": ["exploration_retention"],
                "expected_cost": _cost_block(
                    cfg, target_profile, relative_compute=item["relative_compute"], estimated_updates=trial_updates
                ),
                "priority": round(65.0 - len(explore_cands), 4),
                "evidence": {"retained_exploration": True},
                "contributing_runs": [],
                "is_cold_start_baseline": False,
                "is_exploration": True,
                "predicted_gain": None,
                "uncertainty": None,
            }
        )

    all_candidates = [cold_start_cand, *selected_history, *explore_cands]
    all_candidates.sort(key=lambda item: (-float(item["priority"]), item["strategy"]))

    return {
        "enabled": True,
        "disabled_reason": None,
        "cold_start": len(selected_history) == 0,
        "target": target_meta,
        "candidates": all_candidates[: max(1, max_recommendations)],
        "compatible_runs_count": len(compatible),
        "excluded_runs": excluded,
        "penalized_recipes": penalized,
    }


def evaluate_recommendations(
    history: list[dict[str, Any]] | str | Path | sqlite3.Connection,
    held_out_games: list[dict[str, Any]],
    *,
    evaluator: Callable[[dict[str, Any], dict[str, Any], int], float] | None = None,
    compute_budget: int = 2,
    fixed_baseline_recipes: list[dict[str, Any]] | None = None,
    objective: str | None = None,
    budget: dict[str, Any] | float | None = None,
    allowed_assistance: dict[str, Any] | Iterable[str] | None = None,
    seed: int = 0,
) -> dict[str, Any]:
    """Evaluate history-informed recommendations on held-out games with equal compute.

    Guarantees:
    - Strict leakage prevention: excludes each held-out game from its own history AND
      excludes any test-split records, asserting zero leaked run IDs.
    - Equal compute: both the fixed starting recipe arm and the recommended arm evaluate
      at most `compute_budget` candidate recipes per game.
    - Explicit negative-transfer recording whenever the recommended arm scores below the
      fixed starting recipe arm on a held-out game.

    Each item in `held_out_games` should contain:
        - `game`: str
        - `config`: dict (or path)
        - `profile`: dict
        - optional `outcomes`: dict[canonical_overrides_json | strategy, float] when `evaluator` is None
    """
    if compute_budget < 1:
        raise ValueError("compute_budget must be >= 1")
    all_records = _load_history_records(history)
    fixed_recipes = list(fixed_baseline_recipes) if fixed_baseline_recipes is not None else [{}]
    if not fixed_recipes:
        fixed_recipes = [{}]

    def score_recipe(game_case: dict[str, Any], overrides: dict[str, Any], strategy: str, eval_seed: int) -> float:
        if evaluator is not None:
            return float(evaluator(game_case, overrides, eval_seed))
        table = game_case.get("outcomes") or {}
        sig = json.dumps(overrides, sort_keys=True, separators=(",", ":"))
        if sig in table:
            return float(table[sig])
        if strategy in table:
            return float(table[strategy])
        if "{}" in table:
            return float(table["{}"])
        if "cold_start_baseline" in table:
            return float(table["cold_start_baseline"])
        raise KeyError(f"No evaluator or outcome table entry for game {game_case.get('game')} recipe {sig}")

    per_game: list[dict[str, Any]] = []
    negative_transfer_games: list[dict[str, Any]] = []
    leakage_verified = True
    wins = 0
    ties = 0
    losses = 0

    all_held_out_names = {
        str(gc.get("game") or (gc.get("profile") or {}).get("game") or f"held_out_{i}")
        for i, gc in enumerate(held_out_games)
    }

    for idx, game_case in enumerate(held_out_games):
        g_name = str(game_case.get("game") or (game_case.get("profile") or {}).get("game") or f"held_out_{idx}")
        g_cfg = _normalize_config(game_case.get("config") or {})
        g_prof = dict(game_case.get("profile") or {})
        g_prof.setdefault("game", g_name)

        rec = recommend_recipes(
            g_cfg,
            g_prof,
            all_records,
            enabled=True,
            objective=objective,
            budget=budget,
            allowed_assistance=allowed_assistance,
            max_recommendations=max(compute_budget + 2, 4),
            exploration_slots=1,
            seed=seed + idx,
            exclude_games=all_held_out_names,
        )

        # Verify zero leakage from any held-out game or test split
        for cand in rec["candidates"]:
            for cr in cand.get("contributing_runs") or []:
                if cr.get("game") in all_held_out_names:
                    leakage_verified = False

        # Arm A: recommended prioritized candidates (up to compute_budget)
        # Prioritize history recommendations first alongside baseline within equal compute_budget
        rec_cands = sorted(
            rec["candidates"],
            key=lambda c: (0 if c.get("kind") == "history_recommended" else 1 if c.get("is_cold_start_baseline") else 2, -float(c.get("priority", 0.0))),
        )[:compute_budget]

        # Arm B: fixed starting recipe baseline (padded to at most compute_budget with default exploration)
        default_explore = [item["overrides"] for item in _exploration_pool(g_cfg, g_prof)]
        fixed_arm: list[dict[str, Any]] = []
        for ov in fixed_recipes:
            if len(fixed_arm) < compute_budget:
                fixed_arm.append(dict(ov))
        for ov in default_explore:
            if len(fixed_arm) >= compute_budget:
                break
            if ov not in fixed_arm:
                fixed_arm.append(dict(ov))

        eval_seed = seed + idx * 101
        rec_evals = []
        for cand in rec_cands:
            sc = score_recipe(game_case, cand["overrides"], cand["strategy"], eval_seed)
            rec_evals.append(
                {
                    "strategy": cand["strategy"],
                    "overrides": cand["overrides"],
                    "score": round(sc, 6),
                    "contributing_runs": cand.get("contributing_runs") or [],
                }
            )
        fixed_evals = []
        for f_idx, ov in enumerate(fixed_arm):
            strat = "fixed_baseline" if f_idx == 0 else f"fixed_default_{f_idx}"
            sc = score_recipe(game_case, ov, strat, eval_seed)
            fixed_evals.append({"strategy": strat, "overrides": ov, "score": round(sc, 6)})

        rec_best = max(rec_evals, key=lambda x: x["score"])
        fixed_best = max(fixed_evals, key=lambda x: x["score"])
        transfer_delta = round(rec_best["score"] - fixed_best["score"], 6)
        neg = transfer_delta < -1e-9
        if transfer_delta > 1e-9:
            wins += 1
        elif neg:
            losses += 1
        else:
            ties += 1

        game_row = {
            "game": g_name,
            "compute_budget": compute_budget,
            "recommended_trials": len(rec_evals),
            "fixed_trials": len(fixed_evals),
            "equal_compute_verified": len(rec_evals) == len(fixed_evals) <= compute_budget,
            "recommended_best_score": rec_best["score"],
            "recommended_best_recipe": rec_best["overrides"],
            "fixed_baseline_best_score": fixed_best["score"],
            "fixed_baseline_best_recipe": fixed_best["overrides"],
            "transfer_delta": transfer_delta,
            "negative_transfer": neg,
            "contributing_runs": rec_best["contributing_runs"],
            "excluded_runs_count": len(rec["excluded_runs"]),
        }
        per_game.append(game_row)
        if neg:
            negative_transfer_games.append(
                {
                    "game": g_name,
                    "transfer_delta": transfer_delta,
                    "recommended_recipe": rec_best["overrides"],
                    "contributing_runs": rec_best["contributing_runs"],
                }
            )

    deltas = [g["transfer_delta"] for g in per_game]
    return {
        "held_out_games_count": len(per_game),
        "compute_budget_per_game": compute_budget,
        "equal_compute_verified": all(g["equal_compute_verified"] for g in per_game),
        "leakage_verified": leakage_verified,
        "wins": wins,
        "ties": ties,
        "losses": losses,
        "mean_transfer_delta": round(math.fsum(deltas) / len(deltas), 6) if deltas else 0.0,
        "transfer_delta_summary": summarize_distribution(deltas),
        "negative_transfer_count": len(negative_transfer_games),
        "negative_transfer_rate": round(len(negative_transfer_games) / len(per_game), 6) if per_game else 0.0,
        "negative_transfer_games": negative_transfer_games,
        "per_game": per_game,
    }


__all__ = [
    "DecodedFrame",
    "SimulatorClient",
    "SimulatorError",
    "decode_frame_batch",
    "diagnose",
    "evaluate_recommendations",
    "filter_compatible_history",
    "load_config",
    "profile",
    "profile_similarity",
    "proposals",
    "recommend_recipes",
    "summarize_distribution",
]
