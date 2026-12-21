"""Evaluation routes: built-in policies, AlphaArena players through `alphaarena eval`, and decision
logs. Each route ends in the same grading (`metrics.grade`) and the same report."""

from __future__ import annotations

import json
import subprocess
import tempfile
import tomllib
from dataclasses import dataclass
from pathlib import Path
from typing import Iterable, Sequence

from benchmarks.lib import overrides_from_run, set_override_args

from . import metrics
from .interface import SPLITS, Decision, Graded, Labelled, Oracle, Policy
from .oracles import REPO_ROOT, CommandOracle

CASES_DIR = Path(__file__).resolve().parent / "cases"
REPORT_SCHEMA_VERSION = 1


@dataclass(frozen=True)
class Case:
    """One game set up for oracle evaluation (`cases/*.toml`)."""

    case_id: str
    game: str
    config: str
    manifest: str
    oracle: dict
    min_plies: int
    max_plies: int
    default_count: int
    seeds: dict
    reward: dict

    def make_oracle(self) -> CommandOracle:
        if self.oracle.get("kind") != "command":
            raise ValueError(f"case {self.case_id}: unknown oracle kind {self.oracle.get('kind')!r}")
        args = ["--min-plies", str(self.min_plies), "--max-plies", str(self.max_plies)]
        return CommandOracle(self.game, self.oracle["command"], bool(self.oracle.get("exact", False)), args)

    def seed_start(self, split: str) -> int:
        """The first simulator seed used for probes of `split`: reserved test seeds for the test
        split, held-out evaluation seeds otherwise."""
        return int(self.seeds["test_start" if split == "test" else "eval_start"])

    def seed_limit(self, split: str) -> int:
        if split == "test":
            return int(self.seeds["test_count"])
        return int(self.seeds["test_start"]) - int(self.seeds["eval_start"])


def load_case(name: str) -> Case:
    path = CASES_DIR / f"{name}.toml"
    if not path.exists():
        known = ", ".join(sorted(p.stem for p in CASES_DIR.glob("*.toml")))
        raise ValueError(f"unknown case {name!r} (known: {known})")
    raw = tomllib.loads(path.read_text())
    if raw.get("schema_version") != 1 or raw.get("case_id") != name:
        raise ValueError(f"{path}: schema_version must be 1 and case_id must be {name!r}")
    config = tomllib.loads((REPO_ROOT / raw["config"]).read_text())
    probe = raw["probe"]
    if not 1 <= probe["min_plies"] <= probe["max_plies"]:
        raise ValueError(f"{path}: probe plies must satisfy 1 <= min_plies <= max_plies")
    return Case(
        case_id=name,
        game=raw["game"],
        config=raw["config"],
        manifest=raw["manifest"],
        oracle=raw["oracle"],
        min_plies=probe["min_plies"],
        max_plies=probe["max_plies"],
        default_count=raw.get("counts", {}).get("default", 500),
        seeds=config["seeds"],
        reward=config.get("reward", {}),
    )


def case_names() -> list[str]:
    return sorted(p.stem for p in CASES_DIR.glob("*.toml"))


def _check_request(case: Case, split: str, count: int) -> None:
    if split not in SPLITS:
        raise ValueError(f"unknown split {split!r} (one of {', '.join(SPLITS)})")
    if not 1 <= count <= case.seed_limit(split):
        raise ValueError(f"--count must be between 1 and {case.seed_limit(split)} for the {split} split of {case.case_id}")


def report(case: Case, oracle: Oracle, player: str, source: str, graded: Sequence[Graded], records: bool, **extra) -> dict:
    out = {
        "schema_version": REPORT_SCHEMA_VERSION,
        "case": case.case_id,
        "game": case.game,
        "player": player,
        "source": source,
        "oracle": {"exact": oracle.exact, "summary": case.oracle.get("summary", "")},
        **extra,
        "metrics": metrics.summarize(graded),
    }
    if records:
        out["records"] = [
            {
                "key": g.position.key,
                "seed": g.position.seed,
                "split": g.position.split,
                "ply": g.position.ply,
                "action": g.decision.action,
                "value_estimate": g.decision.value,
                "oracle_value": g.verdict.value,
                "action_value": g.verdict.action_values[g.decision.action],
                "optimal": g.optimal,
                "missed_win": g.missed_win,
                "allowed_loss": g.allowed_loss,
            }
            for g in graded
        ]
    return out


def run_policy(case: Case, policy: Policy, split: str, count: int, records: bool = False, oracle: Oracle | None = None) -> dict:
    """Asks a Python policy for its move in each probe position of `split`."""
    _check_request(case, split, count)
    oracle = oracle or case.make_oracle()
    start = case.seed_start(split)
    labelled = oracle.held_out(split, start, count)
    if hasattr(policy, "prime"):
        policy.prime(labelled)
    graded = [metrics.grade(item, policy.decide(item.position)) for item in labelled]
    return report(case, oracle, policy.name, "policy", graded, records, split=split, seeds={"start": start, "count": count})


def _eval_command(case: Case, player: str, split: str, count: int, extra: Sequence[str]) -> list[str]:
    command = [
        str(REPO_ROOT / "alphaarena"), "eval", case.config, "--player", player, "--json", "-",
        "--settings", f"probe={split}",
        "--settings", f"probe_min_plies={case.min_plies}",
        "--settings", f"probe_max_plies={case.max_plies}",
    ]  # fmt: skip
    if split == "test":
        command += ["--seeds", "test", "--set", f"seeds.test_count={count}"]
    else:
        command += ["--seeds", str(count)]
    return command + list(extra)


def model_values(case: Case, checkpoint: str, split: str, count: int, device: str | None = None,
                 inputs: Sequence[str] = ()) -> dict[int, tuple[int, float]]:
    """A checkpoint's own move and value estimate in the probe positions of `split`, by seed.

    `alphaarena eval` does not report value estimates; `alphaarena report` does, in its trace of
    every decision (`decisions.jsonl`). `report` only plays the held-out evaluation seeds, so the
    positions are those of seeds `eval_start .. eval_start+count-1` whatever the split. Estimates are
    turned into scores with the config's `[reward]` (win 1, loss 0) and clipped to [0, 1].
    """
    with tempfile.TemporaryDirectory(prefix="oracle-values-") as out:
        command = [
            str(REPO_ROOT / "alphaarena"), "report", case.config, "--checkpoint", checkpoint,
            "--games", str(count), "--top", "0", "--out", out, "--quiet",
            "--set", f"settings.eval.probe={split}",
            "--set", f"settings.eval.probe_min_plies={case.min_plies}",
            "--set", f"settings.eval.probe_max_plies={case.max_plies}",
        ]  # fmt: skip
        command.extend(inputs)
        if device:
            command += ["--device", device]
        done = subprocess.run(command, capture_output=True, text=True, cwd=REPO_ROOT)
        if done.returncode:
            raise RuntimeError(f"alphaarena report failed ({done.returncode}): {(done.stderr or done.stdout).strip()[-2000:]}")
        rows = [json.loads(line) for line in (Path(out) / "decisions.jsonl").read_text().splitlines() if line.strip()]
    win, loss = float(case.reward.get("win", 1.0)), float(case.reward.get("loss", 0.0))
    values = {}
    for row in rows:
        if row["step"] != 0 or row["settings"].get("probe") != split:
            raise RuntimeError(f"seed {row['seed']}: the report trace is not a one-move probe of the {split} split")
        values[row["seed"]] = (int(row["action"]["index"]), min(1.0, max(0.0, (float(row["value"]) - loss) / (win - loss))))
    if len(values) != count:
        raise RuntimeError(f"alphaarena report traced {len(values)} probes, expected {count}")
    return values


def _option(extra: Sequence[str], name: str) -> str | None:
    for i, arg in enumerate(extra):
        if arg == name and i + 1 < len(extra):
            return extra[i + 1]
        if arg.startswith(name + "="):
            return arg.split("=", 1)[1]
    return None


def run_alphaarena(
    case: Case,
    player: str,
    split: str,
    count: int,
    extra: Sequence[str] = (),
    records: bool = False,
    oracle: Oracle | None = None,
    values: bool | None = None,
) -> dict:
    """Evaluates any AlphaArena player (`random`, `reference`, a checkpoint or run directory, a
    planner such as `rollout:CHECKPOINT`) on the probe positions of `split`.

    The simulator plays one-move probe games and reports the move in its outcome scalars; the moves
    are then graded here, and the simulator's own grades must agree.

    `values`: also grade the player's value estimates (`model_values`). Only a plain checkpoint has
    them; the default (`None`) collects them whenever the player is one (and `--no-ema` is not given).
    """
    _check_request(case, split, count)
    if any(arg == "--seat" or arg.startswith("--seat=") for arg in extra):
        raise ValueError("--seat cannot be combined with probes: the probed seat is seed % 2, the default seat")
    oracle = oracle or case.make_oracle()
    # A transfer run may use a different model shape from the game's standalone config.
    # Replay the same input settings for both the move and value probes.
    path = REPO_ROOT / player
    if path.suffix == ".aa" and path.parent.name in ("checkpoints", "pool", "best"):
        path = path.parent.parent
    inferred = [v for v in overrides_from_run(path) if not v.startswith("hints.lookahead.")]
    explicit = [extra[i + 1] for i, arg in enumerate(extra[:-1]) if arg == "--set"]
    explicit.extend(arg[6:] for arg in extra if arg.startswith("--set="))
    extra = [*set_override_args(inferred), *extra]
    command = _eval_command(case, player, split, count, extra)
    done = subprocess.run(command, capture_output=True, text=True, cwd=REPO_ROOT)
    if done.returncode:
        raise RuntimeError(f"alphaarena eval failed ({done.returncode}): {(done.stderr or done.stdout).strip()[-2000:]}")
    summary = json.loads(done.stdout[done.stdout.index("{") :])
    is_model = summary.get("player") == "model"
    if values and not is_model:
        raise ValueError(f"{player} is not a model checkpoint: it has no value estimates")
    # `alphaarena report` always uses the EMA weights: its estimates do not describe a --no-ema run.
    ema = "--no-ema" not in extra
    if values and not ema:
        raise ValueError("value estimates are not available with --no-ema")
    estimates: dict[int, tuple[int, float]] = {}
    value_start = case.seed_start("validation")
    if is_model and ema and values is not False:
        inputs = [v for v in inferred + explicit if v.startswith(("model.", "hints.", "history."))]
        estimates = model_values(case, summary["checkpoint"], split, count, _option(extra, "--device"), set_override_args(inputs))

    start = case.seed_start(split)
    by_seed = {item.position.seed: item for item in oracle.held_out(split, start, count)}
    offset = int(case.oracle.get("action_label_offset", 0))
    graded = []
    for row in summary["games_detail"]:
        if row.get("error"):
            raise RuntimeError(f"seed {row['seed']}: simulator error: {row['error']}")
        scalars = row["scalars"]
        if scalars.get("probe") != 1.0:
            raise RuntimeError(f"seed {row['seed']}: the evaluated player did not make the probed decision")
        item = by_seed[row["seed"]]
        # The estimate belongs to this record when both commands played the same seeds.
        estimate = estimates[row["seed"]][1] if estimates and start == value_start else None
        g = metrics.grade(item, Decision(str(int(scalars["probe_action"]) + offset), estimate))
        ours = (float(g.optimal), g.value_loss, float(g.missed_win), float(g.allowed_loss), item.verdict.value, float(item.position.ply))
        theirs = tuple(scalars[f"probe_{k}"] for k in ("optimal", "value_loss", "missed_win", "allowed_loss", "value", "ply"))
        if ours != theirs or row["score"] != float(g.optimal):
            raise RuntimeError(f"seed {row['seed']} ({item.position.key}): simulator grade {theirs} differs from the oracle's {ours}")
        graded.append(g)
    if len(graded) != count:
        raise RuntimeError(f"alphaarena eval played {len(graded)} probes, expected {count}")
    info = {key: summary[key] for key in ("schema_hash", "parameters", "checkpoint", "version", "elapsed_s", "assistance") if key in summary}
    info["command"] = command
    out = report(case, oracle, player, "alphaarena", graded, records, split=split, seeds={"start": start, "count": count}, alphaarena=info)
    if estimates:
        positions = by_seed if start == value_start else {i.position.seed: i for i in oracle.held_out(split, value_start, count)}
        pairs = [(estimates[seed][1], positions[seed].verdict.value) for seed in sorted(estimates)]
        out["metrics"]["value_quality"] = metrics.value_quality(pairs) | {
            "source": "alphaarena report",
            "seeds": {"start": value_start, "count": count},
        }
    return out


def read_decisions(lines: Iterable[str], value_range: str = "unit") -> list[tuple[str, dict]]:
    """Parses a decision log: one JSON object per line with `key`, and `action` (a label) or
    `action_index` (an index into the position's legal moves), and optionally `value`."""
    out = []
    for number, line in enumerate(lines, 1):
        if not line.strip():
            continue
        try:
            entry = json.loads(line)
            key = entry["key"]
        except (json.JSONDecodeError, KeyError, TypeError) as error:
            raise ValueError(f"decision line {number}: {error!r}") from None
        if ("action" in entry) == ("action_index" in entry):
            raise ValueError(f"decision line {number}: give exactly one of action and action_index")
        if entry.get("value") is not None and value_range == "signed":
            entry["value"] = (float(entry["value"]) + 1) / 2
        out.append((str(key), entry))
    return out


def grade_decisions(
    case: Case,
    decisions: Sequence[tuple[str, dict]],
    player: str = "decisions",
    split: str | None = None,
    records: bool = False,
    oracle: Oracle | None = None,
) -> dict:
    """Grades decisions made elsewhere (any agent, any framework). With `split`, decisions on
    positions of other splits are left out and counted."""
    if split is not None and split not in SPLITS:
        raise ValueError(f"unknown split {split!r}")
    oracle = oracle or case.make_oracle()
    labelled = oracle.solve([key for key, _ in decisions])
    graded, by_split, dropped = [], {}, 0
    for item, (key, entry) in zip(labelled, decisions):
        by_split[item.position.split] = by_split.get(item.position.split, 0) + 1
        if split is not None and item.position.split != split:
            dropped += 1
            continue
        if "action_index" in entry:
            index = entry["action_index"]
            if not isinstance(index, int) or not 0 <= index < len(item.position.legal):
                raise ValueError(f"{case.game} {key!r}: action_index {index!r} is out of range")
            action = item.position.legal[index]
        else:
            action = str(entry["action"])
        value = entry.get("value")
        graded.append(metrics.grade(item, Decision(action, None if value is None else float(value))))
    return report(
        case, oracle, player, "decisions", graded, records,
        split=split, positions_by_split=dict(sorted(by_split.items())), dropped_other_split=dropped,
    )  # fmt: skip


def build(case: Case) -> None:
    """Builds the case's standalone Rust package (simulator library, server and oracle)."""
    subprocess.run(["cargo", "build", "--release", "--locked", "--manifest-path", case.manifest], cwd=REPO_ROOT, check=True)
