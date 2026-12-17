"""Play fixed seed lists (PRD E1, S3) and write per-seed results (E3): `play()` and `alphaarena eval`.

    results = play(cfg, load_player(cfg, "runs/x/checkpoints/latest.pt"), heldout_seeds(cfg))
    summarize(results)                      # win rate and mean score with 95% intervals, outcome scalars, errors
    write_csv("out.csv", results, cfg)      # one row per seed

Players: a checkpoint (greedy by default, or sampled; its EMA weights by default when it has them),
`random` (uniform over legal actions, with an RNG seeded from the game seed, so the same seed gives the
same game whatever the batching), and `reference` (the simulator's scripted bot, `reference_bot`). A
checkpoint player computes the same hints (hints/) as training did. A `Player` chooses actions for any
subset of the games stepped together (`act(env_ids, bufs, rows)`), so two players can share one game.

Multiplayer games (S3). The evaluated player sits in one seat and the `opponent` (default: the reference
bot when the simulator has one, else random) plays every other seat. The seat rotates with the seed
(`seed % players`, so seeds 0, 1, 2, ... visit every seat and a seed always gets the same seat) unless
`seats` fixes it. Each result has the seat, the seat count, the opponent, every seat's score and the
evaluated seat's score and outcome scalars; `win` means the evaluated seat won alone (score 1). A
single-player game is the case of one seat and no opponent.

Settings: `settings` is one dict for every game, a dict whose list values are sampled per game, or a list
with one dict per seed. Sampling is seeded by the game seed (`actor.game_settings` with salt `EVAL_SALT`),
so every player gets the same settings on the same seed and paired comparisons line up.

Results are returned in seed-list order. With greedy, scripted or random players and a `deterministic_seed`
simulator they are reproducible and do not depend on `envs` (up to near-ties between actions, which bf16
inference on a GPU can break differently in different batches). Sampled play (`greedy=False`) uses a
separate random stream per deal so batching does not change the noise added to each decision. Games
that hit a simulator error (P7) are reported with `result = -1` and the message; games longer than
`max_steps` decisions (all seats together) are cut off (`result = -1`, error "cut off after N steps").
"""
from __future__ import annotations

import argparse
import csv
import json
import math
import os
import sys
import time
from dataclasses import asdict, dataclass, field
from pathlib import Path
from typing import Any, Callable, Mapping, Sequence

import numpy as np
import torch

from ..config import Config
from ..schema import Schema

EVAL_SALT = 0x5EED_E7A1      # settings sampling for evaluation seeds (independent of train.seed)


# ---- results ------------------------------------------------------------------------------------

@dataclass
class GameResult:
    seed: int
    settings: dict
    win: bool                                # the evaluated seat won alone (score 1)
    result: int                              # 1 win, 0 no win, -1 simulator error or cut off
    steps: int                               # decisions in the game (every seat)
    scalars: dict[str, float] = field(default_factory=dict)   # the evaluated seat's outcome scalars
    error: str | None = None
    seat: int = 0                            # the evaluated player's seat
    players: int = 1                         # seats in the game
    opponent: str = ""                       # what played the other seats ("" in single-player games)
    score: float = 0.0                       # the evaluated seat's score: 1 win, 0 loss, a share for a tie
    scores: list[float] = field(default_factory=list)          # every seat's score

    def to_dict(self) -> dict:
        return asdict(self)


def wilson(k: int, n: int, z: float = 1.96) -> tuple[float, float]:
    """95% Wilson score interval for k successes in n trials."""
    if n == 0:
        return (0.0, 1.0)
    p = k / n
    d = 1 + z * z / n
    c = (p + z * z / (2 * n)) / d
    h = z * math.sqrt(p * (1 - p) / n + z * z / (4 * n * n)) / d
    return (max(0.0, c - h), min(1.0, c + h))


def mean_ci(x: Sequence[float], z: float = 1.96) -> tuple[float | None, list[float | None]]:
    """Mean and a normal-approximation 95% interval."""
    a = np.asarray(x, np.float64)
    if not len(a):
        return None, [None, None]
    m = float(a.mean())
    h = z * float(a.std(ddof=1)) / math.sqrt(len(a)) if len(a) > 1 else float("inf")
    return m, [max(0.0, m - h), min(1.0, m + h)]


def _split(results: Sequence[GameResult], key: Callable[[GameResult], str]) -> dict:
    by: dict[str, list[GameResult]] = {}
    for r in results:
        by.setdefault(key(r), []).append(r)
    return {k: {"games": len(v), "wins": sum(x.win for x in v), "win_rate": sum(x.win for x in v) / len(v),
                "score": float(np.mean([x.score for x in v]))} for k, v in sorted(by.items())}


def summarize(results: Sequence[GameResult]) -> dict:
    """Win rate (with a 95% Wilson interval) and mean score (with a 95% normal interval) over every game
    (errors count as losses), the fair share (mean of 1 / seats), mean steps and outcome scalars over games
    without errors, errors, and the same split by settings and by seat when they vary."""
    n = len(results)
    wins = sum(r.win for r in results)
    ok = [r for r in results if r.result >= 0]
    lo, hi = wilson(wins, n)
    score, score_ci = mean_ci([r.score for r in results])
    names = list(results[0].scalars) if results else []
    out = {"games": n, "wins": wins, "win_rate": wins / n if n else None, "ci95": [lo, hi],
           "score": score, "score_ci95": score_ci,
           "fair_share": float(np.mean([1.0 / r.players for r in results])) if n else None,
           "errors": n - len(ok), "mean_steps": float(np.mean([r.steps for r in ok])) if ok else None,
           "scalars": {k: float(np.mean([r.scalars[k] for r in ok])) for k in names} if ok else {}}
    if len({json.dumps(r.settings, sort_keys=True) for r in results}) > 1:
        out["by_settings"] = _split(results, lambda r: ",".join(f"{k}={v}" for k, v in sorted(r.settings.items())))
    if any(r.players > 1 for r in results):
        out["by_seat"] = _split(results, lambda r: f"seat {r.seat} of {r.players}")
    return out


def csv_columns(scalar_names: Sequence[str], max_players: int = 1) -> list[str]:
    return ["seed", "settings", "seat", "players", "opponent", "win", "result", "score", "steps",
            *[f"score_{s}" for s in range(max_players)], *scalar_names, "error"]


def write_csv(path: str | os.PathLike, results: Sequence[GameResult], scalar_names: Sequence[str] | None = None,
              max_players: int | None = None) -> None:
    """One row per seed: seed, settings (compact JSON), the evaluated seat, the seat count, the opponent, win
    (0/1), result, the evaluated seat's score, steps, every seat's score (`score_0`, ...; empty past the
    game's seats), the evaluated seat's outcome scalars, error."""
    names = list(scalar_names) if scalar_names is not None else (list(results[0].scalars) if results else [])
    P = max_players if max_players is not None else max([len(r.scores) for r in results] + [1])
    Path(path).parent.mkdir(parents=True, exist_ok=True)
    with open(path, "w", newline="") as f:
        w = csv.writer(f)
        w.writerow(csv_columns(names, P))
        for r in results:
            sc = [f"{r.scores[s]:g}" if s < len(r.scores) else "" for s in range(P)]
            w.writerow([r.seed, json.dumps(r.settings, sort_keys=True, separators=(",", ":")), r.seat, r.players,
                        r.opponent, int(r.win), r.result, f"{r.score:g}", r.steps, *sc,
                        *[f"{r.scalars.get(k, 0.0):g}" for k in names], r.error or ""])


def read_csv(path: str | os.PathLike) -> list[GameResult]:
    """Results back from `write_csv` (for comparisons against earlier runs or external baselines)."""
    out = []
    fixed = {"seed", "settings", "seat", "players", "opponent", "win", "result", "score", "steps", "error"}
    with open(path, newline="") as f:
        for row in csv.DictReader(f):
            P = sum(1 for k in row if k.startswith("score_") and k[6:].isdigit())
            out.append(GameResult(
                seed=int(row["seed"]), settings=json.loads(row["settings"] or "{}"), win=row["win"] == "1",
                result=int(row["result"]), steps=int(row["steps"]),
                scalars={k: float(v) for k, v in row.items()
                         if k not in fixed and not (k.startswith("score_") and k[6:].isdigit())},
                error=row["error"] or None, seat=int(row["seat"]), players=int(row["players"]),
                opponent=row["opponent"], score=float(row["score"]),
                scores=[float(row[f"score_{s}"]) for s in range(P) if row[f"score_{s}"] != ""]))
    return out


# ---- seeds and settings -------------------------------------------------------------------------

def _validation_pool(cfg: Config) -> Sequence[int]:
    s = cfg.seeds
    if s.eval_file:
        return load_seed_file(_resolve(cfg, s.eval_file))
    return range(s.eval_start, s.eval_start + s.eval_count)


def _check_training_range(cfg: Config, seeds: Sequence[int]) -> None:
    last = seeds[-1] if isinstance(seeds, range) and seeds else max(seeds, default=None)
    if last is not None and last >= cfg.seeds.train_start:
        raise ValueError(f"evaluation seeds overlap the training range (>= seeds.train_start = "
                         f"{cfg.seeds.train_start})")


def _check_test_range(seeds: Sequence[int], reserved: range, label: str) -> None:
    if not seeds or not reserved:
        return
    if isinstance(seeds, range) and seeds.step == 1:
        overlap = seeds.start < reserved.stop and reserved.start < seeds.stop
    else:
        overlap = any(seed in reserved for seed in seeds)
    if overlap:
        raise ValueError(f"{label} overlap the reserved test seed range")


def reserved_test_range(cfg: Config, validation: Sequence[int] | None = None) -> range:
    s = cfg.seeds
    if s.test_count < 0:
        raise ValueError("seeds.test_count must be nonnegative")
    reserved = range(s.test_start, s.test_start + s.test_count)
    if reserved:
        if reserved[-1] >= s.train_start:
            raise ValueError("reserved test seeds overlap the training range")
        if validation is None:
            validation = _validation_pool(cfg)
        _check_test_range(validation, reserved, "validation seeds")
    return reserved


def heldout_seeds(cfg: Config, n: int | None = None) -> list[int]:
    """Return the configured validation seeds, limited to the first n when given."""
    seeds = _validation_pool(cfg)
    reserved = reserved_test_range(cfg, seeds)
    _check_training_range(cfg, seeds)
    if n is None:
        return list(seeds)
    if n < 0:
        raise ValueError("requested held-out seed count must be nonnegative")
    if isinstance(seeds, range):
        requested = range(seeds.start, seeds.start + n)
        _check_training_range(cfg, requested)
        _check_test_range(requested, reserved, "requested validation seeds")
        return list(requested)
    return list(seeds[:n])


def check_non_test_seeds(cfg: Config, seeds: Sequence[int]) -> None:
    _check_training_range(cfg, seeds)
    _check_test_range(seeds, reserved_test_range(cfg), "evaluation seeds")


def _resolve(cfg: Config, path: str) -> str:
    p = Path(os.path.expanduser(path))
    if not p.is_absolute() and not p.exists() and cfg.path:
        q = Path(cfg.path).parent / p
        if q.exists():
            return str(q)
    return str(p)


def load_seed_file(path: str | os.PathLike) -> list[int]:
    """A JSON list of seeds (or {"seeds": [...]}), or text with one seed per line."""
    text = Path(path).read_text()
    try:
        obj = json.loads(text)
        if isinstance(obj, dict):
            obj = obj["seeds"]
        return [int(x) for x in obj]
    except (json.JSONDecodeError, KeyError, TypeError):
        return [int(x) for x in text.split() if x.strip()]


def settings_for(seeds: Sequence[int], settings: Mapping[str, Any] | Sequence[Mapping[str, Any]] | None) -> list[dict]:
    from ..train.actor import game_settings
    if settings is None or isinstance(settings, Mapping):
        return [game_settings(dict(settings or {}), EVAL_SALT, s) for s in seeds]
    if len(settings) != len(seeds):
        raise ValueError(f"{len(settings)} settings for {len(seeds)} seeds")
    return [dict(x) for x in settings]


# ---- players ------------------------------------------------------------------------------------

class Player:
    """Chooses one action index for each of a set of games stepped together. `start` is called when games
    are reset; `act(env_ids, bufs, rows)` returns the actions for the frames in buffer rows `rows` (row
    rows[i] is env_ids[i]'s current frame, for the seat that is to play)."""
    name = "player"

    def bind(self, sim, cfg: Config) -> None:
        self.sim = sim

    def start(self, env_ids: np.ndarray, seeds: np.ndarray) -> None:
        pass

    def act(self, env_ids: np.ndarray, bufs: dict[str, np.ndarray], rows: np.ndarray) -> np.ndarray:
        raise NotImplementedError

    def describe(self) -> dict:
        return {"player": self.name}

    @property
    def label(self) -> str:
        """Short name for result rows (the `opponent` column)."""
        return self.name


class RandomPlayer(Player):
    """Uniform over legal actions; each game's RNG is seeded from its seed (reproducible, batch-independent)."""
    name = "random"

    def __init__(self, salt: int = 0):
        self.salt = int(salt)
        self.rngs: dict[int, np.random.Generator] = {}

    def start(self, env_ids, seeds):
        for e, s in zip(env_ids.tolist(), seeds.tolist()):
            self.rngs[e] = np.random.default_rng((self.salt, int(s)))

    def act(self, env_ids, bufs, rows):
        counts = bufs["actions.count"][rows]
        return np.array([self.rngs[e].integers(max(1, c)) for e, c in zip(env_ids.tolist(), counts.tolist())], np.int32)


class ReferencePlayer(Player):
    """The simulator's scripted bot (`reference_bot` capability)."""
    name = "reference"

    def bind(self, sim, cfg):
        super().bind(sim, cfg)
        if not sim.schema.has("reference_bot"):
            raise ValueError(f"{sim.schema.game!r} has no reference bot (capability reference_bot)")

    def act(self, env_ids, bufs, rows):
        return self.sim.reference_actions(env_ids)


class ModelPlayer(Player):
    """A network: greedy (argmax) or sampled at `temperature`."""
    name = "model"

    def __init__(self, net, spec, *, greedy: bool = True, temperature: float = 1.0, device: str | torch.device = "cpu",
                 provider=None, seed: int = 0, info: dict | None = None, label: str | None = None):
        if not greedy and (not math.isfinite(temperature) or temperature <= 0):
            raise ValueError("sampling temperature must be finite and positive")
        self.net, self.spec, self.greedy, self.temperature = net, spec, greedy, temperature
        self.device = torch.device(device)
        self.provider = provider
        self.seed = int(seed)
        self.rngs = {}
        self.repeat_column = None
        self.info = info or {}
        self._label = label

    def bind(self, sim, cfg):
        super().bind(sim, cfg)
        self.repeat_column = None
        self.info.pop("repeat_penalty", None)
        if cfg.eval.repeat_penalty:
            self.repeat_column = next((j for j, f in enumerate(sim.schema.action_fields)
                                       if f.name == "repeats" and not f.privileged), None)
            if self.repeat_column is None:
                raise ValueError("eval.repeat_penalty needs a public repeats action field")
            self.penalty = cfg.eval.repeat_penalty
            self.info["repeat_penalty"] = self.penalty

    def start(self, env_ids, seeds):
        if not self.greedy:
            for e, seed in zip(env_ids, seeds, strict=True):
                self.rngs[int(e)] = np.random.default_rng((int(seed), self.seed))

    @torch.no_grad()
    def act(self, env_ids, bufs, rows):
        from ..hints import compute_hints
        from ..model.batch import pack_rows
        extra = compute_hints(self.provider, self.sim, env_ids, bufs, rows)
        packed = pack_rows(self.spec, bufs, rows, extra)
        b = self.net.make_batch(packed, self.device)
        logits, _ = self.net(b)
        choice, _ = self.choose(env_ids, packed, b, logits)
        return choice.to("cpu", torch.int32).numpy()

    def choose(self, env_ids, packed, b, logits):
        """Return the chosen action and the policy logits before sampling noise."""
        from ..model.net import segment_argmax, segment_max
        if self.repeat_column is not None:
            counts = torch.as_tensor(packed.act_fields[:, self.repeat_column], device=self.device)
            logits = logits - self.penalty * counts
        if not self.greedy:
            noise = np.concatenate([self.rngs[int(e)].gumbel(size=int(n))
                                    for e, n in zip(env_ids, np.diff(packed.act_off), strict=True)])
            logits = logits.float() - segment_max(logits.float(), b).index_select(0, b.act_step)
            logits = logits / self.temperature
            scores = logits + torch.as_tensor(noise, device=self.device, dtype=logits.dtype)
        else:
            scores = logits
        return segment_argmax(scores, b), logits

    def describe(self):
        d = {"player": "model", "greedy": self.greedy, "temperature": None if self.greedy else self.temperature, **self.info}
        if self.provider is not None:       # the hints' cost so far (hints.cost_summary of provider.stats())
            from ..hints import cost_summary
            d["hints"] = cost_summary(self.provider.stats())
        return d

    @property
    def label(self) -> str:
        return self._label or str(self.info.get("checkpoint", "model"))


def load_model_player(cfg: Config, path: str | os.PathLike, *, schema: Schema | None = None, greedy: bool | None = None,
                      use_ema: bool | None = None, device: str | None = None, temperature: float = 1.0,
                      seed: int = 0) -> ModelPlayer:
    """A checkpoint (or a run directory: its checkpoints/latest.pt) as a player. The network takes the
    checkpoint's shape; its inputs come from the current schema and config (weights matched by name, M3)."""
    from ..config import _build, ModelConfig
    from ..hints import hint_fields, make_hint_provider
    from ..model.checkpoint import load_into, read_checkpoint
    from ..model.device import pick_device
    from ..model.inputs import InputSpec
    from ..model.net import PolicyValueNet
    from ..sim import load_schema
    p = Path(path)
    if p.is_dir():
        p = p / "checkpoints" / "latest.pt"
    ck = read_checkpoint(p)
    schema = schema or load_schema(cfg)
    provider = make_hint_provider(cfg, schema)
    spec = InputSpec.build(schema, cfg, extra_action_fields=hint_fields(provider))
    mc = _build(ModelConfig, dict(ck.get("model_config") or {}), "model")
    mc.compile = False
    dev = pick_device(device or cfg.eval.device)
    net = PolicyValueNet(spec, mc)
    rep = load_into(net, spec, ck)
    use_ema = cfg.eval.use_ema if use_ema is None else use_ema
    ema = use_ema and rep.ema is not None
    if ema:
        net.load_state_dict(rep.ema)
    net = net.to(dev).eval()
    greedy = cfg.eval.greedy if greedy is None else greedy
    info = {"checkpoint": str(p), "version": rep.extra.get("version"), "ema": ema, "schema_hash": schema.hash}
    if rep.schema_changed or rep.new_params or rep.dropped_params:
        info["load_report"] = rep.to_dict()
    return ModelPlayer(net, spec, greedy=greedy, temperature=temperature, device=dev, provider=provider, seed=seed,
                       info=info, label=str(path))


def load_player(cfg: Config, name: str, **kw) -> Player:
    """`random`, `reference`, or a checkpoint path / run directory (keyword arguments go to load_model_player)."""
    if name == "random":
        return RandomPlayer()
    if name == "reference":
        return ReferencePlayer()
    if not Path(name).exists():
        raise ValueError(f"player {name!r}: not random, reference, or an existing checkpoint / run directory")
    return load_model_player(cfg, name, **kw)


def default_opponent(schema: Schema) -> Player:
    """The reference bot when the simulator has one, else random play."""
    return ReferencePlayer() if schema.has("reference_bot") else RandomPlayer(salt=1)


def load_opponent(cfg: Config, name: str, schema: Schema, **kw) -> Player:
    """A player for the other seats: like `load_player`, but a random opponent draws from its own stream (salt 1,
    not the same moves as a random evaluated player on the same seed)."""
    if name == "random":
        return RandomPlayer(salt=1)
    return load_player(cfg, name, **({} if name == "reference" else {"schema": schema, **kw}))


def fixed_opponents(cfg: Config, schema: Schema, names: Sequence[str] | None = None, **kw) -> list[Player]:
    """The fixed opponents of `[eval] opponents` (S3) for a multiplayer game, in order (the first is the one
    results are ranked by): `reference` (left out when the simulator has no reference bot), `random`, or a
    checkpoint. Never empty: random play when nothing else is left. Keyword arguments go to checkpoints."""
    out: list[Player] = []
    for n in (cfg.eval.opponents if names is None else names):
        if n == "reference" and not schema.has("reference_bot"):
            continue
        if any(p.label == n for p in out):
            continue
        out.append(load_opponent(cfg, n, schema, **kw))
    return out or [RandomPlayer(salt=1)]


def seed_split(text: str | int | None) -> str:
    if text == "test":
        return "test"
    if text is None or text == "held-out" or isinstance(text, int) or str(text).isdigit():
        return "validation"
    return "custom"


def seeds_arg(cfg: Config, text: str | int | None) -> list[int]:
    """Resolve a validation subset, the reserved test split, or a custom seed file."""
    split = seed_split(text)
    if split == "test":
        reserved = reserved_test_range(cfg)
        if not reserved:
            raise ValueError("reserved test seeds are disabled (seeds.test_count = 0)")
        return list(reserved)
    if split == "validation":
        return heldout_seeds(cfg, None if text in (None, "held-out") else int(text))
    seeds = load_seed_file(text)
    check_non_test_seeds(cfg, seeds)
    return seeds


# ---- playing ------------------------------------------------------------------------------------

def seats_for(seeds: Sequence[int], players: Sequence[int], seats: int | Sequence[int] | None) -> list[int]:
    """The evaluated player's seat in each game: `seed % players` by default (rotating with the seed), a
    fixed seat, or one per seed."""
    if seats is None:
        return [int(s) % int(p) for s, p in zip(seeds, players)]
    if isinstance(seats, (int, np.integer)):
        seats = [int(seats)] * len(seeds)
    seats = [int(s) for s in seats]
    if len(seats) != len(seeds):
        raise ValueError(f"{len(seats)} seats for {len(seeds)} seeds")
    bad = [(s, p) for s, p in zip(seats, players) if not 0 <= s < p]
    if bad:
        raise ValueError(f"seat {bad[0][0]} is not a seat of a {bad[0][1]}-player game")
    return seats


def play(cfg: Config, player: Player, seeds: Sequence[int],
         settings: Mapping[str, Any] | Sequence[Mapping[str, Any]] | None = None, *, opponent: Player | None = None,
         seats: int | Sequence[int] | None = None, envs: int | None = None, max_steps: int | None = None, sim=None,
         progress: Callable[[int, int], None] | None = None) -> list[GameResult]:
    """Play one game per seed with `player` (in one seat of multiplayer games, `opponent` in the others);
    results in seed order. `settings` default: `[settings.eval]`. `seats`: see `seats_for`. `sim`: an existing
    VecSim to use (its env count bounds the games run together)."""
    from ..schema import allocate_buffers
    from ..sim import make_sim, players_of, validate_settings
    seeds = [int(s) for s in seeds]
    sets = settings_for(seeds, cfg.settings.get("eval", {}) if settings is None else settings)
    n_total = len(seeds)
    if n_total == 0:
        return []
    max_steps = int(max_steps if max_steps is not None else cfg.eval.max_steps)
    own = sim is None
    n_env = min(int(envs or cfg.eval.envs), n_total) if own else min(sim.n_envs, n_total)
    if own:
        from ..hints import scratch_envs
        sim = make_sim(cfg, n_env, scratch=scratch_envs(cfg, n_env))
    try:
        schema = sim.schema
        if cfg.eval.repeat_penalty and schema.game == "klondike" and any(s.get("memory") != 1 for s in sets):
            raise ValueError("eval.repeat_penalty requires settings.eval.memory=1 for Solitaire")
        players = [players_of(schema, validate_settings(schema, s)) for s in sets]
        seat_of_game = seats_for(seeds, players, seats)
        multi = schema.multiplayer
        if multi and opponent is None:
            opponent = default_opponent(schema)
        player.bind(sim, cfg)
        if multi:
            opponent.bind(sim, cfg)
        opp_label = opponent.label if multi else ""
        names = schema.outcome_scalars
        out: list[GameResult | None] = [None] * n_total
        game_of = np.full(sim.n_envs, -1, np.int64)     # index into seeds of the game each env plays
        hero = np.zeros(sim.n_envs, np.int64)           # the evaluated seat of each env's game
        steps = np.zeros(sim.n_envs, np.int64)
        nxt = 0
        bufs = sim.bufs
        scratch = allocate_buffers(schema, n_env)

        def start(envs_: np.ndarray) -> np.ndarray:
            nonlocal nxt
            k = min(len(envs_), n_total - nxt)
            envs_ = envs_[:k].astype(np.int32)
            if k == 0:
                return envs_
            idx = np.arange(nxt, nxt + k)
            nxt += k
            sd = np.array([seeds[i] for i in idx], np.uint64)
            sim.reset(envs_, sd, [sets[i] for i in idx])
            game_of[envs_] = idx
            hero[envs_] = [seat_of_game[i] for i in idx]
            steps[envs_] = 0
            player.start(envs_, sd)
            if multi:
                opponent.start(envs_, sd)
            return envs_

        active = start(np.arange(n_env))
        sim.observe(active)                              # row i = active[i]
        rows_env = active.copy()
        done_count = 0
        while len(rows_env):
            m = len(rows_env)
            acts = np.zeros(m, np.int32)
            mine = bufs["to_play"][:m] == hero[rows_env] if multi else np.ones(m, bool)
            for who, sel in ((player, mine), (opponent, ~mine)):
                rows = np.flatnonzero(sel)
                if len(rows):
                    acts[rows] = np.asarray(who.act(rows_env[rows], bufs, rows), np.int32)
            res, _ = sim.step_observe(rows_env, acts)
            steps[rows_env] += 1
            cut = ~res.done & (steps[rows_env] >= max_steps)
            ended = res.done | cut
            if ended.any():
                msgs = dict(res.errors)
                for i in np.flatnonzero(ended).tolist():
                    e = int(rows_env[i])
                    g = int(game_of[e])
                    p, h = players[g], int(hero[e])
                    ok = bool(res.finished[i])
                    score = float(res.scores[i, h]) if ok else 0.0
                    r = (1 if score >= 1.0 else 0) if ok else -1
                    err = None if ok else (msgs.get(e, "unknown error") if res.done[i] else f"cut off after {max_steps} steps")
                    out[g] = GameResult(seed=seeds[g], settings=sets[g], win=r == 1, result=r, steps=int(steps[e]),
                                        scalars={k: float(res.scalars[i, h, j]) for j, k in enumerate(names)},
                                        error=err, seat=h, players=p, opponent=opp_label, score=score,
                                        scores=[float(x) for x in res.scores[i, :p]] if ok else [])
                    game_of[e] = -1
                done_count += int(ended.sum())
                if progress is not None:
                    progress(done_count, n_total)
                fresh = start(rows_env[ended])
                keep = rows_env[~ended]
                # keep rows of continuing games in place (compact them), then add the new games' frames
                if len(keep):
                    src = np.flatnonzero(~ended)
                    for a in bufs.values():
                        a[:len(keep)] = a[src]
                if len(fresh):
                    sim.observe(fresh, scratch)
                    for k_, a in bufs.items():
                        a[len(keep):len(keep) + len(fresh)] = scratch[k_][:len(fresh)]
                rows_env = np.concatenate([keep, fresh]).astype(np.int32)
        return [r for r in out if r is not None]
    finally:
        if own:
            sim.close()


# ---- command ------------------------------------------------------------------------------------

def _parse_settings(items: list[str]) -> dict:
    from ..cli import parse_value
    out = {}
    for it in items or []:
        k, sep, v = it.partition("=")
        if not sep or not k:
            raise SystemExit(f"--settings expects key=value, got {it!r}")
        out[k.strip()] = parse_value(v)
    return out


def summary_line(rec: dict, summ: dict) -> str:
    lo, hi = summ["ci95"]
    wr = summ["win_rate"] or 0.0
    who = rec["player"] if rec["player"] != "model" else f"model {rec.get('checkpoint')}"
    line = f"{who}: {summ['wins']}/{summ['games']} wins = {wr:.3f} [{lo:.3f}, {hi:.3f}]"
    if "by_seat" in summ:
        s, (slo, shi) = summ["score"] or 0.0, summ["score_ci95"]
        line += (f", score {s:.3f} [{slo or 0:.3f}, {shi or 0:.3f}] (fair share {summ['fair_share']:.3f}) "
                 f"against {rec['opponent']['label']}")
    line += (f", errors {summ['errors']}, mean steps {summ['mean_steps'] or 0:.1f}"
             + "".join(f", {k} {v:.2f}" for k, v in summ["scalars"].items()))
    h = rec.get("hints")
    if h:
        line += (f"\n  hints: {h['ms_per_decision']:.3f} ms, {h['lookaheads_per_decision']:.2f} lookaheads and "
                 f"{h['sim_steps_per_decision']:.2f} simulator steps per decision ({h['decisions']} decisions, "
                 f"{h['skipped']} frames skipped, {h['errors']} errors)")
    for title in ("by_settings", "by_seat"):
        if title in summ:
            line += "\n  " + "\n  ".join(f"{k}: {v['wins']}/{v['games']} wins = {v['win_rate']:.3f}, score {v['score']:.3f}"
                                         for k, v in summ[title].items())
    return line


def main(argv: list[str] | None = None) -> int:
    from ..cli import add_config_args, load_config_args
    ap = argparse.ArgumentParser(prog="alphaarena eval", description="Play a checkpoint or a baseline on fixed seeds.")
    add_config_args(ap)
    ap.add_argument("--player", required=True, help="a checkpoint file or run directory, `random` or `reference`")
    ap.add_argument("--opponent", help="multiplayer: who plays the other seats: `reference` (default when the "
                                       "simulator has a reference bot), `random`, or a checkpoint / run directory")
    ap.add_argument("--seat", type=int, help="multiplayer: the evaluated player's seat in every game (default: "
                                             "seed %% players, rotating through the seats)")
    ap.add_argument("--seeds", default="held-out",
                    help="`held-out` ([seeds]: eval_file or eval_start/eval_count), N (the first N held-out seeds), "
                         "`test` (reserved final evaluation seeds), or a file (JSON list or one seed per line)")
    ap.add_argument("--settings", action="append", default=[], metavar="KEY=VALUE",
                    help="override [settings.eval] (repeatable); a JSON list is sampled per seed, e.g. players=[3,4]")
    ap.add_argument("--csv", help="write per-seed results here")
    ap.add_argument("--json", help="write the summary and per-seed results here (`-` = stdout)")
    ap.add_argument("--sample", action="store_true", help="sample actions instead of greedy (checkpoints)")
    ap.add_argument("--temperature", type=float, default=1.0, help="sampling temperature with --sample")
    ap.add_argument("--no-ema", action="store_true", help="use the raw weights even if the checkpoint has EMA weights")
    ap.add_argument("--device", help="device for checkpoints (default eval.device)")
    ap.add_argument("--envs", type=int, help="games played together (default eval.envs)")
    ap.add_argument("--max-steps", type=int, help="cut a game off after this many decisions (default eval.max_steps)")
    ap.add_argument("--quiet", action="store_true")
    args = ap.parse_args(argv)
    cfg = load_config_args(args)
    try:
        from ..sim import load_schema
        schema = load_schema(cfg)
        seeds = seeds_arg(cfg, args.seeds)
        settings = {**cfg.settings.get("eval", {}), **_parse_settings(args.settings)}

        def model_kw(name):
            if name in ("random", "reference"):
                return {}
            return {"greedy": False if args.sample else None, "use_ema": False if args.no_ema else None, "device": args.device,
                    "temperature": args.temperature, "schema": schema}
        player = load_player(cfg, args.player, **model_kw(args.player))
        opponent = None
        if schema.multiplayer:
            opponent = (load_player(cfg, args.opponent, **model_kw(args.opponent)) if args.opponent
                        else default_opponent(schema))
            if isinstance(opponent, RandomPlayer):
                opponent.salt = 1                   # not the same stream as a random evaluated player
        elif args.opponent or args.seat not in (None, 0):
            raise ValueError(f"{schema.game!r} is single-player: --opponent and --seat do not apply")
        t0 = time.time()
        last = [0.0]

        def progress(k, n):
            if not args.quiet and (time.time() - last[0] > 5 or k == n):
                last[0] = time.time()
                print(f"  {k}/{n} games", file=sys.stderr, flush=True)
        results = play(cfg, player, seeds, settings, opponent=opponent, seats=args.seat, envs=args.envs,
                       max_steps=args.max_steps, progress=progress)
    except (OSError, ValueError) as e:
        print(f"alphaarena eval: {e}", file=sys.stderr)
        return 1
    summ = summarize(results)
    rec = {"config": cfg.path, "game": schema.game, "schema_hash": schema.hash, **player.describe(),
           "settings": settings, "seeds": args.seeds, "seed_split": seed_split(args.seeds), "elapsed_s": round(time.time() - t0, 2), **summ}
    if opponent is not None:
        rec["opponent"] = {"label": opponent.label, **opponent.describe()}
    if args.csv:
        write_csv(args.csv, results, schema.outcome_scalars, schema.max_players)
    if args.json:
        text = json.dumps({**rec, "games_detail": [r.to_dict() for r in results]}, indent=1, default=str)
        if args.json == "-":
            print(text)
        else:
            Path(args.json).parent.mkdir(parents=True, exist_ok=True)
            Path(args.json).write_text(text)
    if args.json != "-":
        print(summary_line(rec, summ))
    return 0
