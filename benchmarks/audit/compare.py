"""Compare two evaluations of the same checkpoint, including optional action traces."""

import argparse
import json
from pathlib import Path

from optimizer.discovery import SimulatorError
from optimizer.runner import BINARY

from . import check, replay


def comparable_assistance(data, hint_change):
    if not hint_change:
        return data.get("assistance")
    if (
        data["player"] != "model"
        or not data.get("checkpoint")
        or not data["greedy"]
        or data["seed_split"] != "validation"
        or any(
            r["opponent"] not in ("", "reference", "random")
            for r in data["games_detail"]
        )
    ):
        raise ValueError(
            "hint ablations need a greedy validation model and fixed non-model opponents"
        )
    manifest = data["assistance"].copy()
    hints = manifest["hints"].copy()
    if hints["lookahead"] or manifest["search"]["enabled"]:
        raise ValueError("disable lookahead and search for a direct ablation")
    groups = hints.pop("groups")
    disabled = hints.pop("disabled")
    if set(groups) & set(disabled) or hints.pop("enabled") != bool(groups):
        raise ValueError("inconsistent hint manifest")
    hints["available"] = sorted(groups + disabled)
    manifest["hints"] = hints
    return manifest


def compare(first, second, *, hint_change=False, cutoff_replay=None):
    panels = (first, second)
    if cutoff_replay is None:
        for panel in panels:
            check(panel)
    else:
        if hint_change:
            raise ValueError("keep inference inputs fixed for cutoff comparisons")
        for panel, cfg in zip(panels, cutoff_replay, strict=True):
            replay(panel, cfg, BINARY, allow_cutoffs=True)
    for key in ("game", "schema_hash", "player", "seed_split"):
        if first[key] != second[key]:
            raise ValueError(f"mismatched {key}")
    if comparable_assistance(first, hint_change) != comparable_assistance(
        second, hint_change
    ):
        raise ValueError("mismatched assistance")
    for key in ("checkpoint", "version", "ema", "greedy", "temperature"):
        if first.get(key) != second.get(key):
            raise ValueError(f"mismatched {key}")
    rows = first["games_detail"]
    lost, gained = [], []
    traced = "actions" in rows[0]
    changed, flips, moves = [], [], []
    recovered, introduced, unresolved, collateral = [], [], [], []
    for a, b in zip(rows, second["games_detail"], strict=True):
        if any(
            a[k] != b[k] for k in ("seed", "seat", "players", "opponent", "settings")
        ):
            raise ValueError("unmatched games")
        seed = a["seed"]
        if a["error"]:
            (unresolved if b["error"] else recovered).append(seed)
        elif b["error"]:
            introduced.append(seed)
        elif a != b:
            collateral.append(seed)
        if a != b:
            changed.append(seed)
        if a["win"] != b["win"]:
            flips.append(seed)
            (lost if a["win"] else gained).append(seed)
        for row in (a, b):
            if ("actions" in row) != traced or (
                traced and len(row["actions"]) != row["steps"]
            ):
                raise ValueError("need complete traces on both panels or neither")
        if traced and a["actions"] != b["actions"]:
            index = next(
                (
                    i
                    for i, (x, y) in enumerate(zip(a["actions"], b["actions"]))
                    if x != y
                ),
                min(a["steps"], b["steps"]),
            )
            moves.append({"seed": seed, "first_different_step": index + 1})
    return {
        "games": len(rows),
        "wins": [first["wins"], second["wins"]],
        "changed_rows": len(changed),
        "cutoff_review": {
            "resolved": recovered,
            "introduced": introduced,
            "unresolved": unresolved,
            "changed_completed_games": len(collateral),
        }
        if cutoff_replay is not None
        else None,
        "changed_seeds": changed,
        "win_flips": len(flips),
        "flipped_seeds": flips,
        "lost_wins": lost,
        "gained_wins": gained,
        "disabled_groups": [
            r["assistance"]["hints"]["disabled"] for r in (first, second)
        ]
        if hint_change
        else None,
        "changed_traces": len(moves) if traced else None,
        "divergences": moves if traced else None,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("first", type=Path)
    parser.add_argument("second", type=Path)
    parser.add_argument(
        "--hint-change",
        action="store_true",
        help="allow a change in disabled public hint groups",
    )
    parser.add_argument(
        "--cutoff-replay",
        type=Path,
        metavar=("ORIGINAL_CONFIG", "CANDIDATE_CONFIG"),
        nargs=2,
        help="replay under two rulesets and report resolved, remaining and new cutoffs",
    )
    args = parser.parse_args()
    try:
        result = compare(
            json.loads(args.first.read_text()),
            json.loads(args.second.read_text()),
            hint_change=args.hint_change,
            cutoff_replay=args.cutoff_replay,
        )
    except (
        OSError,
        KeyError,
        IndexError,
        TypeError,
        ValueError,
        SimulatorError,
    ) as error:
        parser.error(str(error))
    print(json.dumps(result, indent=2, allow_nan=False))


if __name__ == "__main__":
    main()
