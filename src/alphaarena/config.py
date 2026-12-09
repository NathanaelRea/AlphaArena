"""Game config (C1, C2): one TOML file per game. See docs/config.md.

Everything about the network's inputs comes from the schema; the config only overrides defaults.
Every section is a dataclass with defaults, so a minimal config is just `[simulator]`.
"""
from __future__ import annotations

import dataclasses
import json
import tomllib
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any


class ConfigError(ValueError):
    pass


@dataclass
class SimulatorConfig:
    kind: str = "pyo3"                      # pyo3 | capi | socket | pipe
    module: str | None = None               # pyo3: importable module exposing `Simulator`
    library: str | None = None              # capi: path to the shared library
    socket: str | None = None               # socket: Unix socket path to connect to
    command: list[str] | None = None        # pipe: command to start (talks on stdin/stdout); socket: optional command to start first
    options: dict = field(default_factory=dict)     # passed to Simulator(n_envs, options)
    frames: str = "binary"                  # binary | json (P5 debug mode)
    connect_timeout: float = 30.0


@dataclass
class SeedsConfig:
    train_start: int = 100_000              # training games use seeds train_start, train_start+1, ... (E1)
    eval_start: int = 0                     # held-out evaluation seeds: eval_start .. eval_start+eval_count-1
    eval_count: int = 500
    eval_file: str | None = None            # optional JSON list of seeds, overrides start/count


@dataclass
class ShapingTerm:
    field: str | None = None                # "type.field": per-step, summed over entities of that type
    scalar: str | None = None               # outcome scalar name: terminal only
    weight: float = 0.0
    kind: str = "delta"                     # field terms: delta (potential-based, gamma-consistent) | value (per step)


@dataclass
class RewardConfig:
    win: float = 1.0
    loss: float = 0.0
    shaping: list[ShapingTerm] = field(default_factory=list)


@dataclass
class LookaheadConfig:
    enabled: bool = False
    policy: str = "action_types"            # action_types | reference | first
    action_types: list[str] = field(default_factory=list)   # continuation: pick the first legal action of these types, in this priority
    max_steps: int = 1                      # continuation steps after the candidate action
    fields: list[str] = field(default_factory=list)          # "type.field" whose change (sum over entities) becomes `la_delta_<type>_<field>`
    entities_removed: list[str] = field(default_factory=list)  # entity types whose count drop becomes `la_removed_<type>`
    game_over: bool = True                  # `la_win`, `la_loss` action fields
    only_when: list[str] = field(default_factory=list)       # compute only for frames containing an action of one of these types (empty = always)
    max_actions: int = 0                    # skip frames with more legal actions than this (0 = no limit)


@dataclass
class HintsConfig:
    disable_groups: list[str] = field(default_factory=list)  # hint_group tags whose fields are removed from model inputs (H1)
    lookahead: LookaheadConfig = field(default_factory=LookaheadConfig)


@dataclass
class FieldOverride:
    norm: str | None = None                 # none | scale | log1p | symlog
    scale: float | None = None
    drop: bool = False                      # remove the field from model inputs


@dataclass
class ModelConfig:
    d_model: int = 128
    n_layers: int = 3
    n_heads: int = 4
    ff_mult: int = 2
    name_dim: int = 0                       # 0 = d_model; otherwise names embed to name_dim then project
    cat_dim: int = 16                       # embedding size for categorical fields
    dropout: float = 0.0
    head_hidden: int = 256
    attention: str = "auto"                 # auto | grouped | padded (plain-PyTorch fallback) | nested
    compile: bool = False                   # torch.compile (falls back cleanly if unsupported)
    bf16: bool = False                      # bf16 autocast on GPU (ignored on CPU)
    fields: dict[str, FieldOverride] = field(default_factory=dict)   # key "type.field" or "actions.field"


@dataclass
class BridgeConfig:
    enabled: bool = False
    bind: str = "0.0.0.0"
    port: int = 47800
    token_file: str | None = None


@dataclass
class TrainConfig:
    device: str = "auto"                    # learner device: auto | cuda | cpu
    actor_device: str = "auto"
    n_actors: int = 4
    envs_per_actor: int = 64
    lr: float = 3e-4
    gamma: float = 0.997
    gae_lambda: float = 0.95
    clip: float = 0.2
    entropy_coef: float = 0.01
    value_coef: float = 0.5
    max_grad_norm: float = 1.0
    steps_per_update: int = 16384
    epochs: int = 2
    minibatch: int = 4096
    max_staleness: int = 2                  # drop steps collected by a policy more than this many versions old
    target_kl: float = 0.0                  # stop an update's epochs early when approx KL > 1.5 x this; 0 = off
    max_game_steps: int = 10_000            # a training game longer than this is cut off and discarded; 0 = no limit
    ema_decay: float = 0.99                 # EMA of weights for evaluation; 0 = off
    total_updates: int = 0                  # 0 = run until stopped / time limit
    time_limit_minutes: float = 0.0
    checkpoint_every: int = 25              # updates
    seed: int = 0
    bridge: BridgeConfig = field(default_factory=BridgeConfig)


@dataclass
class SelfplayConfig:
    """Multiplayer self-play (PRD S1, S2): who plays the seats of a training game. One seat, chosen uniformly,
    is always the current policy; every other seat is drawn with these weights."""
    current: float = 0.8                    # weight: the current policy (the learner's latest weights)
    snapshot: float = 0.2                   # weight: a past snapshot from the pool
    reference: float = 0.0                  # weight: the simulator's reference bot (needs `reference_bot`)
    snapshot_every: int = 10                # add the current weights to the pool every N updates (and at version 0)
    pool_size: int = 8                      # snapshots kept; the oldest is dropped


@dataclass
class EvalConfig:
    greedy: bool = True
    use_ema: bool = True
    background: bool = True                 # background evaluator during training (E4)
    every: int = 10                         # evaluate a new checkpoint every N updates
    games: int = 200                        # background evaluator: first N held-out seeds
    device: str = "cpu"
    envs: int = 64
    max_steps: int = 10_000                 # per game, to stop runaway games


@dataclass
class SprtConfig:
    delta: float = 0.03                     # difference (win-rate points) H1 asks for
    alpha: float = 0.05
    beta: float = 0.05
    batch: int = 200                        # seeds per round between tests
    max_games: int = 2000


@dataclass
class SweepConfig:
    mode: str = "random"                    # grid | random
    trials: int = 8
    updates: int = 30                       # updates per short training
    time_limit_minutes: float = 0.0
    eval_games: int = 300
    space: dict[str, Any] = field(default_factory=dict)    # "train.lr" -> [values] or {"log_uniform": [lo, hi]} / {"uniform": [lo, hi]}


@dataclass
class LoopConfig:
    plateau_margin: float = 0.01            # L1: improvement smaller than this ...
    plateau_window: int = 50                # ... over this many updates is a plateau
    report_games: int = 50
    report_top: int = 20
    value_drop: float = 0.25                # L2: flag a choice when the value falls by more than this right after it
    confident_win: float = 0.7              # L2: games rated above this, then lost
    trial_updates: int = 50                 # L4: updates per branch
    log: str = "hints/decisions.jsonl"      # L4 decision log


@dataclass
class Config:
    simulator: SimulatorConfig = field(default_factory=SimulatorConfig)
    settings: dict[str, dict[str, Any]] = field(default_factory=lambda: {"train": {}, "eval": {}})
    seeds: SeedsConfig = field(default_factory=SeedsConfig)
    reward: RewardConfig = field(default_factory=RewardConfig)
    hints: HintsConfig = field(default_factory=HintsConfig)
    model: ModelConfig = field(default_factory=ModelConfig)
    train: TrainConfig = field(default_factory=TrainConfig)
    selfplay: SelfplayConfig = field(default_factory=SelfplayConfig)
    eval: EvalConfig = field(default_factory=EvalConfig)
    sprt: SprtConfig = field(default_factory=SprtConfig)
    sweep: SweepConfig = field(default_factory=SweepConfig)
    loop: LoopConfig = field(default_factory=LoopConfig)
    path: str | None = None                 # file the config was loaded from (not a TOML key)

    def to_dict(self) -> dict:
        d = dataclasses.asdict(self)
        d.pop("path", None)
        return d

    def to_json(self) -> str:
        return json.dumps(self.to_dict(), sort_keys=True, indent=1)

    def with_overrides(self, overrides: dict[str, Any]) -> "Config":
        """Copy with dotted-key overrides, e.g. {"train.lr": 1e-4, "hints.lookahead.enabled": True}."""
        d = self.to_dict()
        for key, val in overrides.items():
            node = d
            parts = key.split(".")
            for p in parts[:-1]:
                if p not in node or not isinstance(node[p], dict):
                    raise ConfigError(f"unknown config key {key!r}")
                node = node[p]
            if parts[-1] not in node and not _open_dict(parts):
                raise ConfigError(f"unknown config key {key!r}")
            node[parts[-1]] = val
        c = from_dict(d)
        c.path = self.path
        return c


def _open_dict(parts: list[str]) -> bool:
    """Keys under these tables are free-form."""
    return parts[0] == "settings" or parts[:2] in (["model", "fields"], ["sweep", "space"], ["simulator", "options"])


def _build(cls, data: Any, where: str):
    if not dataclasses.is_dataclass(cls):
        return data
    if not isinstance(data, dict):
        raise ConfigError(f"{where}: expected a table")
    names = {f.name: f for f in dataclasses.fields(cls)}
    unknown = set(data) - set(names) - {"path"}
    if unknown:
        raise ConfigError(f"{where}: unknown keys {sorted(unknown)}")
    kw = {}
    for k, v in data.items():
        if k == "path":
            continue
        f = names[k]
        sub = f"{where}.{k}" if where else k
        kw[k] = _convert(f.type, v, sub)
    return cls(**kw)


_TYPES = {"SimulatorConfig": SimulatorConfig, "SeedsConfig": SeedsConfig, "RewardConfig": RewardConfig,
          "LookaheadConfig": LookaheadConfig, "HintsConfig": HintsConfig, "ModelConfig": ModelConfig,
          "TrainConfig": TrainConfig, "EvalConfig": EvalConfig, "SprtConfig": SprtConfig, "SweepConfig": SweepConfig,
          "LoopConfig": LoopConfig, "BridgeConfig": BridgeConfig, "SelfplayConfig": SelfplayConfig}


def _convert(tp: Any, v: Any, where: str):
    tname = tp if isinstance(tp, str) else getattr(tp, "__name__", str(tp))
    if tname in _TYPES:
        return _build(_TYPES[tname], v, where)
    if tname == "list[ShapingTerm]":
        return [_build(ShapingTerm, x, f"{where}[{i}]") for i, x in enumerate(v)]
    if tname == "dict[str, FieldOverride]":
        return {k: _build(FieldOverride, x, f"{where}.{k}") for k, x in v.items()}
    if tname == "float" and isinstance(v, int):
        return float(v)
    return v


def from_dict(d: dict) -> Config:
    c = _build(Config, d, "")
    for s in c.reward.shaping:
        if (s.field is None) == (s.scalar is None):
            raise ConfigError("reward.shaping: each term needs exactly one of `field` or `scalar`")
        if s.kind not in ("delta", "value"):
            raise ConfigError(f"reward.shaping: kind {s.kind!r} not in (delta, value)")
    if c.simulator.kind not in ("pyo3", "capi", "socket", "pipe"):
        raise ConfigError(f"simulator.kind {c.simulator.kind!r} not in (pyo3, capi, socket, pipe)")
    if c.simulator.frames not in ("binary", "json"):
        raise ConfigError("simulator.frames must be binary or json")
    sp = c.selfplay
    w = (sp.current, sp.snapshot, sp.reference)
    if any(not isinstance(x, (int, float)) or x < 0 for x in w) or sum(w) <= 0:
        raise ConfigError("selfplay: current, snapshot and reference are weights >= 0 with a positive sum")
    if sp.snapshot_every < 1 or sp.pool_size < 1:
        raise ConfigError("selfplay: snapshot_every and pool_size must be at least 1")
    c.settings = {"train": dict(c.settings.get("train", {})), "eval": dict(c.settings.get("eval", {}))}
    return c


def load(path: str | Path, overrides: dict[str, Any] | None = None) -> Config:
    p = Path(path)
    with open(p, "rb") as f:
        data = tomllib.load(f)
    c = from_dict(data)
    c.path = str(p.resolve())
    if overrides:
        c = c.with_overrides(overrides)
    return c
