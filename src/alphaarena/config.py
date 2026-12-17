"""Game config (C1, C2): one TOML file per game. See docs/config.md.

Everything about the network's inputs comes from the schema; the config only overrides defaults.
Every section is a dataclass with defaults, so a minimal config is just `[simulator]`.
"""
from __future__ import annotations

import dataclasses
import json
import math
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
    test_start: int = 90_000
    test_count: int = 0                     # zero disables the reserved final evaluation split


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
    """Generic lookahead hints (H2); see hints/lookahead.py and docs/config.md."""
    enabled: bool = False
    forbid_private_state: bool = False
    policy: str = "action_types"            # action_types | reference | first
    action_types: list[str] = field(default_factory=list)   # continuation: pick the first legal action of these types, in this priority
    max_steps: int = 1                      # continuation steps of the acting seat after the candidate action
    stop_after: list[str] = field(default_factory=list)      # stop at the acting seat's next decision after it took one of these (candidate included)
    fields: list[str] = field(default_factory=list)          # "type.field" (sum over entities) or "type[i].field" (entity i): change becomes `la_delta_...`
    entities_removed: list[str] = field(default_factory=list)  # entity types whose count drop becomes `la_removed_<type>`
    game_over: bool = True                  # `la_win`, `la_loss` action fields
    only_when: list[str] = field(default_factory=list)       # compute only for frames containing an action of one of these types (empty = always)
    max_actions: int = 0                    # skip frames with more legal actions than this (0 = no limit)
    others: str = "reference"               # multiplayer: other seats' decisions in the continuation: reference | policy | first | stop
    max_other_steps: int = 200              # multiplayer: at most this many other seats' steps per lookahead
    scratch_envs: int = 0                   # lookaheads run together (spare simulator envs); 0 = min(envs x 32, 1024)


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
    entropy_coef_final: float | None = None # optional final entropy weight
    entropy_decay_start: int = 1            # global PPO update at the initial weight
    entropy_decay_end: int | None = None    # global PPO update at the final weight
    value_coef: float = 0.5
    max_grad_norm: float = 1.0
    steps_per_update: int = 16384
    epochs: int = 2
    minibatch: int = 4096
    max_staleness: int = 2                  # drop steps collected by a policy more than this many versions old
    segment_steps: int = 32                 # send each seat's trajectory in pieces of at most this many steps; 0 = whole
    target_kl: float = 0.0                  # stop an update's epochs early when approx KL > 1.5 x this; 0 = off
    max_game_steps: int = 10_000            # a training game longer than this is cut off and discarded; 0 = no limit
    ema_decay: float = 0.99                 # EMA of weights for evaluation; 0 = off
    total_updates: int = 0                  # 0 = run until stopped / time limit
    time_limit_minutes: float = 0.0
    checkpoint_every: int = 25              # updates
    seed: int = 0
    learner_threads: int = 0                # torch intra-op threads in the learner process; 0 = auto
    actor_threads: int = 0                  # torch intra-op threads in each actor process; 0 = auto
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
    repeat_penalty: float = 0.0             # evaluation logit penalty per prior use on the same board
    greedy: bool = True
    use_ema: bool = True
    background: bool = True                 # background evaluator during training (E4)
    every: int = 10                         # evaluate a new checkpoint every N updates
    games: int = 200                        # background evaluator: first N held-out seeds
    device: str = "cpu"
    envs: int = 64
    max_steps: int = 10_000                 # per game, to stop runaway games
    opponents: list[str] = field(default_factory=lambda: ["reference", "random"])   # multiplayer: fixed opponents (S3) for the background evaluator and sweep; the first ranks
    background_device: str = "cpu"          # background evaluator: device (CPU by default: idle resources, not the learner's GPU)
    background_threads: int = 2             # background evaluator: torch CPU threads
    background_nice: int = 19               # background evaluator: added niceness (0 = same priority as training)
    best_keep: int = 3                      # background evaluator: best checkpoints kept in run_dir/best/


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
class LeagueConfig:
    """Ratings over a league of players (PRD S4): `alphaarena league`."""
    games: int = 30                         # games per table (multiplayer: rounded up to whole seat rotations); single-player: seeds
    per_run: int = 0                        # a run directory adds its checkpoints: all (0) or this many, evenly spaced, the last included
    anchor: str = "auto"                    # player rated 0: auto (reference, else random, else the mean) or a player's label
    bootstrap: int = 200                    # resamples of the games for the rating intervals (0 = none)


@dataclass
class LoopConfig:
    """The improvement loop (PRD L1-L5): `alphaarena plateau`, `report`, `trial`; see docs/improvement-loop.md."""
    plateau_margin: float = 0.01            # L1: improvement smaller than this ...
    plateau_window: int = 50                # ... over this many updates is a plateau
    plateau_stop: bool = False              # L1: training stops when it detects a plateau (otherwise it only marks it)
    report_games: int = 50
    report_top: int = 20
    value_drop: float = 0.25                # L2: flag a choice when the value falls by more than this right after it
    lookahead_margin: float = 0.1           # L2: flag a choice when a short lookahead values another action this much higher
    confident_win: float = 0.7              # L2: games rated above this, then lost
    report_rollouts: int = 4                # L2: rollouts per branch of the reference-bot comparison when play is random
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
    league: LeagueConfig = field(default_factory=LeagueConfig)
    loop: LoopConfig = field(default_factory=LoopConfig)
    path: str | None = None                 # file the config was loaded from (not a TOML key)

    def to_dict(self) -> dict:
        d = dataclasses.asdict(self)
        d.pop("path", None)
        return d

    def to_json(self) -> str:
        return json.dumps(self.to_dict(), sort_keys=True, indent=1)

    def with_overrides(self, overrides: dict[str, Any]) -> "Config":
        """Copy with dotted-key overrides, e.g. {"train.lr": 1e-4, "hints.lookahead.enabled": True}. A number
        indexes a list of tables: {"reward.shaping.0.weight": 0.02}."""
        d = self.to_dict()
        for key, val in overrides.items():
            set_dotted(d, key, val)
        c = from_dict(d)
        c.path = self.path
        return c


def set_dotted(d: dict, key: str, val: Any) -> None:
    """Set `key` ("train.lr", "reward.shaping.0.weight") in a config dict in place; ConfigError if the key
    does not exist (keys under free-form tables are created)."""
    node: Any = d
    parts = key.split(".")
    for p in parts[:-1]:
        if isinstance(node, list) and p.isdigit() and int(p) < len(node):
            node = node[int(p)]
        elif isinstance(node, dict) and p in node and isinstance(node[p], (dict, list)):
            node = node[p]
        else:
            raise ConfigError(f"unknown config key {key!r}")
    last = parts[-1]
    if isinstance(node, list):
        if not (last.isdigit() and int(last) < len(node)):
            raise ConfigError(f"unknown config key {key!r}")
        node[int(last)] = val
        return
    if last not in node and not _open_dict(parts):
        raise ConfigError(f"unknown config key {key!r}")
    node[last] = val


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
          "LeagueConfig": LeagueConfig, "LoopConfig": LoopConfig, "BridgeConfig": BridgeConfig, "SelfplayConfig": SelfplayConfig}


def _convert(tp: Any, v: Any, where: str):
    tname = tp if isinstance(tp, str) else getattr(tp, "__name__", str(tp))
    if tname in _TYPES:
        return _build(_TYPES[tname], v, where)
    if tname == "list[ShapingTerm]":
        return [_build(ShapingTerm, x, f"{where}[{i}]") for i, x in enumerate(v)]
    if tname == "dict[str, FieldOverride]":
        return {k: _build(FieldOverride, x, f"{where}.{k}") for k, x in v.items()}
    if tname in ("float", "float | None") and type(v) is int:
        try:
            return float(v)
        except OverflowError as exc:
            raise ConfigError(f"{where} must be a finite number") from exc
    return v


def _finite_number(value: Any, where: str) -> float:
    if type(value) not in (int, float) or not math.isfinite(value):
        raise ConfigError(f"{where} must be a finite number")
    return value


def from_dict(d: dict) -> Config:
    c = _build(Config, d, "")
    if _finite_number(c.eval.repeat_penalty, "eval.repeat_penalty") < 0:
        raise ConfigError("eval.repeat_penalty must be nonnegative")
    _finite_number(c.reward.win, "reward.win")
    _finite_number(c.reward.loss, "reward.loss")
    for i, s in enumerate(c.reward.shaping):
        _finite_number(s.weight, f"reward.shaping[{i}].weight")
        if (s.field is None) == (s.scalar is None):
            raise ConfigError("reward.shaping: each term needs exactly one of `field` or `scalar`")
        if s.kind not in ("delta", "value"):
            raise ConfigError(f"reward.shaping: kind {s.kind!r} not in (delta, value)")
    if c.simulator.kind not in ("pyo3", "capi", "socket", "pipe"):
        raise ConfigError(f"simulator.kind {c.simulator.kind!r} not in (pyo3, capi, socket, pipe)")
    if c.simulator.frames not in ("binary", "json"):
        raise ConfigError("simulator.frames must be binary or json")
    sp = c.selfplay
    w = [_finite_number(getattr(sp, name), f"selfplay.{name}") for name in ("current", "snapshot", "reference")]
    if min(w) < 0 or not 0 < sum(w) < math.inf:
        raise ConfigError("selfplay: current, snapshot and reference are weights >= 0 with a positive finite sum")
    if sp.snapshot_every < 1 or sp.pool_size < 1:
        raise ConfigError("selfplay: snapshot_every and pool_size must be at least 1")
    dropout = _finite_number(c.model.dropout, "model.dropout")
    if not 0 <= dropout <= 1:
        raise ConfigError("model.dropout must be between 0 and 1")
    tc = c.train
    for name in ("gamma", "gae_lambda", "ema_decay"):
        if not 0 <= _finite_number(getattr(tc, name), f"train.{name}") <= 1:
            raise ConfigError(f"train.{name} must be between 0 and 1")
    if not 0 <= _finite_number(tc.clip, "train.clip") < 1:
        raise ConfigError("train.clip must be at least 0 and less than 1")
    for name in ("lr", "entropy_coef", "value_coef", "max_grad_norm", "target_kl", "time_limit_minutes"):
        if _finite_number(getattr(tc, name), f"train.{name}") < 0:
            raise ConfigError(f"train.{name} must be nonnegative")
    if type(tc.entropy_decay_start) is not int or tc.entropy_decay_start < 1:
        raise ConfigError("train.entropy_decay_start must be a positive integer")
    if tc.entropy_coef_final is None:
        if tc.entropy_decay_end is not None or tc.entropy_decay_start != 1:
            raise ConfigError("train.entropy_decay_start and train.entropy_decay_end require train.entropy_coef_final")
    else:
        final = _finite_number(tc.entropy_coef_final, "train.entropy_coef_final")
        if not 0 <= final <= tc.entropy_coef:
            raise ConfigError("train.entropy_coef_final must be between 0 and train.entropy_coef")
        if type(tc.entropy_decay_end) is not int or tc.entropy_decay_end <= tc.entropy_decay_start:
            raise ConfigError("train.entropy_decay_end must be an integer greater than train.entropy_decay_start")
    if min(tc.segment_steps, tc.learner_threads, tc.actor_threads) < 0:
        raise ConfigError("train: segment_steps, learner_threads and actor_threads must be >= 0")
    c.settings ={"train": dict(c.settings.get("train", {})), "eval": dict(c.settings.get("eval", {}))}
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
