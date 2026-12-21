"""League manifest: the frozen benchmark definition (TOML) and its fingerprint."""

from __future__ import annotations

import hashlib
import json
import re
import tomllib
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any

from benchmarks.lib import overrides_from_run

from . import SCHEMA_VERSION

REPO_ROOT = Path(__file__).resolve().parents[2]
LABEL = re.compile(r"^[A-Za-z0-9][A-Za-z0-9._-]*$")
BOTS = ("reference", "random")


class ManifestError(ValueError):
    pass


def sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1 << 20), b""):
            digest.update(chunk)
    return digest.hexdigest()


@dataclass(frozen=True)
class RosterEntry:
    """A frozen reference player: a built-in bot or planner spec, or a checkpoint file."""

    label: str
    spec: str
    sha256: str = ""  # optional pin for a checkpoint file, verified when the roster is frozen

    @property
    def is_checkpoint(self) -> bool:
        """A checkpoint file, as opposed to a bot (`reference`, `random`) or a planner spec (`mcts:...`)."""
        return ":" not in self.spec and (self.spec.endswith(".aa") or "/" in self.spec)


@dataclass(frozen=True)
class Run:
    """A tracked training run directory, or a folder of numbered checkpoints."""

    label: str
    path: str
    steps_offset: int = 0  # environment steps spent before this run started (pretraining, a resumed parent)
    seconds_offset: float = 0.0


@dataclass(frozen=True)
class Manifest:
    league_id: str
    config: str
    path: Path
    root: Path
    set: tuple[str, ...] = ()
    settings: tuple[str, ...] = ()
    # [schedule]
    every_updates: int = 1
    include_latest: bool = True
    include_pool: bool = True
    max_per_tick: int = 0
    # [evaluation]
    eval_games: int = 60
    opponents: tuple[str, ...] = ()
    # [league]
    league_games: int = 30
    bootstrap: int = 200
    anchor: str = "auto"
    max_players: int = 6
    # [promotion]
    promotion_opponent: str = ""
    promotion_max_games: int = 400
    promotion_batch: int = 100
    delta: float = 0.03
    alpha: float = 0.05
    beta: float = 0.05
    regression_tolerance: float = 0.05
    block_on: str = "regressed"
    roster: tuple[RosterEntry, ...] = ()
    runs: tuple[Run, ...] = field(default=())

    def resolve(self, relative: str) -> Path:
        return (self.root / relative).resolve()

    def eval_opponents(self) -> list[str | None]:
        """Opponents for scheduled evaluation. A single-player game has one unnamed entry."""
        return list(self.opponents) if self.opponents else [None]

    def primary_opponent(self) -> str | None:
        return self.promotion_opponent or (self.opponents[0] if self.opponents else None)

    def seeds(self) -> dict[str, int]:
        """The config's `[seeds]` table merged with any `seeds.*` overrides in `set`."""
        with self.resolve(self.config).open("rb") as handle:
            table = tomllib.load(handle).get("seeds", {})
        out = {"eval_start": 0, "eval_count": 500, "train_start": 100000, "test_start": 90000, "test_count": 0}
        out.update({k: v for k, v in table.items() if k in out and isinstance(v, int)})
        for item in self.set:
            key, _, value = item.partition("=")
            if key.startswith("seeds.") and key[6:] in out:
                out[key[6:]] = int(value)
        return out

    def promotion_seeds(self) -> list[int]:
        """Validation seeds for promotion, after the ones scheduled evaluation uses, so the checkpoint
        picked on its scheduled score is tested on games it has not been selected on."""
        seeds = self.seeds()
        first = seeds["eval_start"] + self.eval_games
        last = first + self.promotion_max_games
        for low, count in ((seeds["test_start"], seeds["test_count"]), (seeds["train_start"], 1 << 62)):
            if count and first < low + count and last > low:
                raise ManifestError(
                    f"promotion seeds {first}..{last - 1} would enter the training or reserved test range; "
                    "lower evaluation.games or promotion.max_games"
                )
        return list(range(first, last))

    def fingerprint(self, roster_pins: list[dict[str, str]]) -> dict[str, Any]:
        """Everything that must stay fixed for results to be comparable across evaluations."""
        body = {
            "schema_version": SCHEMA_VERSION,
            "config": self.config,
            "config_sha256": sha256_file(self.resolve(self.config)),
            "set": list(self.set),
            "settings": list(self.settings),
            "eval_games": self.eval_games,
            "opponents": list(self.opponents),
            "league_games": self.league_games,
            "anchor": self.anchor,
            "roster": roster_pins,
        }
        digest = hashlib.sha256(json.dumps(body, sort_keys=True).encode()).hexdigest()
        return {"hash": digest, "body": body}


def _table(data: dict[str, Any], name: str, allowed: set[str]) -> dict[str, Any]:
    table = data.get(name, {})
    if not isinstance(table, dict):
        raise ManifestError(f"[{name}] must be a table")
    unknown = set(table) - allowed
    if unknown:
        raise ManifestError(f"unknown key(s) in [{name}]: {', '.join(sorted(unknown))}")
    return table


def _strings(value: Any, name: str) -> tuple[str, ...]:
    if not isinstance(value, list) or not all(isinstance(v, str) for v in value):
        raise ManifestError(f"{name} must be a list of strings")
    return tuple(value)


def _positive(value: Any, name: str, minimum: int = 1) -> int:
    if not isinstance(value, int) or isinstance(value, bool) or value < minimum:
        raise ManifestError(f"{name} must be an integer >= {minimum}")
    return value


def load_manifest(path: Path | str, root: Path | None = None) -> Manifest:
    path = Path(path).resolve()
    root = (root or REPO_ROOT).resolve()
    try:
        with path.open("rb") as handle:
            data = tomllib.load(handle)
    except (OSError, tomllib.TOMLDecodeError) as error:
        raise ManifestError(f"cannot read manifest {path}: {error}") from error
    top = {"schema_version", "league_id", "config", "set", "settings", "schedule", "evaluation", "league",
           "promotion", "roster", "run"}  # fmt: skip
    if set(data) - top:
        raise ManifestError(f"unknown top-level key(s): {', '.join(sorted(set(data) - top))}")
    if data.get("schema_version") != SCHEMA_VERSION:
        raise ManifestError(f"schema_version must be {SCHEMA_VERSION}")
    league_id = data.get("league_id", "")
    if not isinstance(league_id, str) or not LABEL.match(league_id):
        raise ManifestError("league_id must be letters, digits, '.', '_' or '-'")
    config = data.get("config")
    if not isinstance(config, str) or not (root / config).is_file():
        raise ManifestError(f"config not found: {config!r} (relative to {root})")

    schedule = _table(data, "schedule", {"every_updates", "include_latest", "include_pool", "max_per_tick"})
    evaluation = _table(data, "evaluation", {"games", "opponents"})
    league = _table(data, "league", {"games", "bootstrap", "anchor", "max_players"})
    promotion = _table(
        data,
        "promotion",
        {"opponent", "max_games", "batch", "delta", "alpha", "beta", "regression_tolerance", "block_on"},
    )

    roster: list[RosterEntry] = []
    for item in data.get("roster", []):
        if set(item) - {"label", "spec", "sha256"} or "label" not in item or "spec" not in item:
            raise ManifestError("each [[roster]] needs label and spec (optional sha256)")
        entry = RosterEntry(str(item["label"]), str(item["spec"]), str(item.get("sha256", "")))
        if not LABEL.match(entry.label):
            raise ManifestError(f"invalid roster label {entry.label!r}")
        if (root / entry.spec).is_dir():
            raise ManifestError(f"roster {entry.label}: spec must be a bot or one checkpoint file, not a directory")
        roster.append(entry)
    runs: list[Run] = []
    for item in data.get("run", []):
        if set(item) - {"label", "path", "steps_offset", "seconds_offset"} or "label" not in item or "path" not in item:
            raise ManifestError("each [[run]] needs label and path (optional steps_offset, seconds_offset)")
        run = Run(str(item["label"]), str(item["path"]), int(item.get("steps_offset", 0)),
                  float(item.get("seconds_offset", 0.0)))  # fmt: skip
        if not LABEL.match(run.label):
            raise ManifestError(f"invalid run label {run.label!r}")
        runs.append(run)
    labels = [e.label for e in roster] + [r.label for r in runs]
    if len(set(labels)) != len(labels):
        raise ManifestError("roster and run labels must be unique")
    if len(roster) + len(runs) < 1:
        raise ManifestError("manifest needs at least one [[roster]] or [[run]]")

    opponents = _strings(evaluation.get("opponents", []), "evaluation.opponents")
    anchor = str(league.get("anchor", "auto"))
    if anchor not in ("auto", "mean") and anchor not in [e.label for e in roster]:
        raise ManifestError("league.anchor must be auto, mean or a roster label")
    max_players = _positive(league.get("max_players", 6), "league.max_players", 2)
    if len(roster) >= max_players and runs:
        raise ManifestError("league.max_players must exceed the roster size to leave room for checkpoints")
    block_on = str(promotion.get("block_on", "regressed"))
    if block_on not in ("regressed", "suspect", "never"):
        raise ManifestError("promotion.block_on must be regressed, suspect or never")
    manifest = Manifest(
        league_id=league_id,
        config=config,
        path=path,
        root=root,
        set=_strings(data.get("set", []), "set"),
        settings=_strings(data.get("settings", []), "settings"),
        every_updates=_positive(schedule.get("every_updates", 1), "schedule.every_updates"),
        include_latest=bool(schedule.get("include_latest", True)),
        include_pool=bool(schedule.get("include_pool", True)),
        max_per_tick=_positive(schedule.get("max_per_tick", 0), "schedule.max_per_tick", 0),
        eval_games=_positive(evaluation.get("games", 60), "evaluation.games"),
        opponents=opponents,
        league_games=_positive(league.get("games", 30), "league.games"),
        bootstrap=_positive(league.get("bootstrap", 200), "league.bootstrap", 0),
        anchor=anchor,
        max_players=max_players,
        promotion_opponent=str(promotion.get("opponent", "")),
        promotion_max_games=_positive(promotion.get("max_games", 400), "promotion.max_games"),
        promotion_batch=_positive(promotion.get("batch", 100), "promotion.batch"),
        delta=float(promotion.get("delta", 0.03)),
        alpha=float(promotion.get("alpha", 0.05)),
        beta=float(promotion.get("beta", 0.05)),
        regression_tolerance=float(promotion.get("regression_tolerance", 0.05)),
        block_on=block_on,
        roster=tuple(roster),
        runs=tuple(runs),
    )
    if not (manifest.delta > 0 and 0 < manifest.alpha < 1 and 0 < manifest.beta < 1):
        raise ManifestError("promotion needs delta > 0 and 0 < alpha, beta < 1")
    manifest.promotion_seeds()
    return manifest


def scaffold(league_id: str, config: str, runs: list[str], root: Path, roster: list[str], opponents: list[str]) -> str:
    """Text of a new manifest for the given runs, with model overrides taken from the first run."""
    overrides: list[str] = []
    for run in runs:
        found = overrides_from_run(root / run)
        if found and not overrides:
            overrides = found
        elif found and found != overrides:
            raise ManifestError(f"{run} was trained with a different model shape; one league needs one shape")
    lines = [
        f"schema_version = {SCHEMA_VERSION}",
        f'league_id = "{league_id}"',
        f'config = "{config}"',
        "set = [" + ", ".join(json.dumps(o) for o in overrides) + "]",
        "",
        "[schedule]",
        "every_updates = 1",
        "",
        "[evaluation]",
        "games = 60",
        "opponents = [" + ", ".join(json.dumps(o) for o in opponents) + "]",
        "",
        "[league]",
        "games = 30",
        f'anchor = "{roster[0] if roster else "mean"}"',
        "",
        "[promotion]",
        "max_games = 400",
        "",
    ]
    for spec in roster:
        label = spec if LABEL.match(spec) else re.sub(r"[^A-Za-z0-9._-]+", "-", Path(spec).stem).strip("-")
        lines += ["[[roster]]", f'label = "{label}"', f'spec = "{spec}"', ""]
    seen: set[str] = set()
    for run in runs:
        parts = [p for p in Path(run).parts if p not in ("runs", "run", "checkpoints", "/")]
        label = re.sub(r"[^A-Za-z0-9._-]+", "-", "-".join(parts[-2:]) or "run").strip("-")
        while label in seen:
            label += "x"
        seen.add(label)
        lines += ["[[run]]", f'label = "{label}"', f'path = "{run}"', ""]
    return "\n".join(lines)
