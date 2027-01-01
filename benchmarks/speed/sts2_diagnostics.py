r"""Publish aggregate STS2 probes for the ascension dashboard (offline NumPy).

    python benchmarks/speed/sts2_diagnostics.py \
        --seen 'Long run' runs/bench/seen-v3 \
        --transfer 'First eight chunks' runs/transfer/strong.log \
        --output RUN/diagnostics.json

Repeat either input flag for independent studies. A refresh replaces the whole
file only after every supplied study passes validation. Leave unfinished probes
out until they have both splits, initialization and at least one checkpoint.

Triples are [estimate, lower 95%, upper 95%]. Wilson intervals cover win
percentages. All other intervals are pointwise bootstrap percentiles over
games, conditional on the model and training run. Seen gaps are familiar
minus fresh floors. Gains compare fresh floors to the same games at version
zero. Transfer gaps are validation minus train, weighted by decision count.
"""

import argparse
import json
import math
import os
import tempfile
import time
from collections import defaultdict, deque
from pathlib import Path

os.environ["OPENBLAS_NUM_THREADS"] = os.environ["OMP_NUM_THREADS"] = "1"
import numpy as np

REPS = 4000
METRICS = ("kl", "nll", "value_mse", "top1_agreement")
TEACHER = ("teacher_entropy", "teacher_nll")


def require(condition, message):
    if not condition:
        raise ValueError(message)


def integer(value, minimum=0):
    require(type(value) is int and value >= minimum, f"expected integer >= {minimum}")
    return value


def estimate(mean, samples):
    lo, hi = np.quantile(samples, [0.025, 0.975])
    return [round(float(x), 8) for x in (mean, lo, hi)]


def wilson(wins):
    n, p, z = len(wins), wins.mean(), 1.96
    scale = 1 + z**2 / n
    center = (p + z**2 / (2 * n)) / scale
    half = z * math.sqrt((p * (1 - p) + z**2 / (4 * n)) / n) / scale
    return [
        round(float(x) * 100, 6)
        for x in (p, max(0, center - half), min(1, center + half))
    ]


def bootstrap(rng, totals, counts=None):
    """Reuse each seed draw across all snapshots and metrics in this panel."""
    n = len(totals)
    require(n >= 2, "need at least two complete seed clusters")
    raw = totals.reshape(n, -1)
    samples = np.empty((REPS, raw.shape[1]))
    for start in range(0, REPS, 200):
        batch = samples[start : start + 200]
        # Preserve the exact seeded draws from each reference analysis.
        if counts is None:
            ids = rng.integers(n, size=(len(batch), n), dtype=np.int32)
            weights = np.stack([np.bincount(row, minlength=n) for row in ids])
            batch[:] = (weights @ raw) / n
        else:
            weights = rng.multinomial(n, np.full(n, 1 / n), size=len(batch))
            batch[:] = (weights @ raw) / (weights @ counts)[:, None]
    mean = totals.sum(axis=0) / (n if counts is None else counts.sum())
    return mean, samples.reshape(REPS, *totals.shape[1:])


def sampled_settings(spec, seed):
    """Mirror eval/play.mojo sample_settings and data.mojo SplitMix64."""
    state, mask = seed ^ 0x5EEDE7A1, (1 << 64) - 1
    settings = {}
    for key, value in sorted(spec.items()):
        if isinstance(value, list):
            require(value, f"empty {key} choices")
            state = (state + 0x9E3779B97F4A7C15) & mask
            z = ((state ^ (state >> 30)) * 0xBF58476D1CE4E5B9) & mask
            z = ((z ^ (z >> 27)) * 0x94D049BB133111EB) & mask
            value = value[(z ^ (z >> 31)) % len(value)]
        settings[key] = value
    return settings


def matched_pairs(request):
    """Reconstruct the original schedule, including the first unused match."""
    count = integer(request["pairs"], 2)
    require(count <= integer(request["verified_prefix"]), "unverified familiar seeds")
    spec = request["settings"]
    require({"ascension", "character"} <= spec.keys(), "missing STS2 settings")
    for key in ("run", "library", "schema_hash", "created"):
        require(request[key], f"missing {key}")
    pool = defaultdict(deque)
    for seed in range(72000, 80000):
        pool[tuple(sampled_settings(spec, seed).items())].append(seed)
    pairs = []
    for seed in range(100000, 100000 + count):
        settings = sampled_settings(spec, seed)
        matches = pool[tuple(settings.items())]
        require(matches, "validation pool exhausted")
        pairs.append((seed, matches.popleft(), settings))
    return pairs


def read_games(data, pairs):
    require(len(data["games"]) == 2 * len(pairs), "incomplete game panel")
    values = np.full((len(pairs), 4), np.nan)
    errors = 0
    for index, game in enumerate(data["games"]):
        pair, side = divmod(index, 2)
        require(
            integer(game["pair"]) == pair
            and game["split"] == ("seen", "validation")[side]
            and integer(game["seed"]) == pairs[pair][side]
            and game["settings"] == pairs[pair][2],
            f"unexpected seed, order or settings at pair {pair}",
        )
        result = integer(game["result"], -1)
        require(
            result <= 1
            and game["win"] is (result == 1)
            and bool(game["error"]) == (result < 0),
            f"inconsistent outcome at pair {pair}",
        )
        if result < 0:
            errors += 1
            continue
        floor = game["scalars"]["floor"]
        require(
            type(floor) in (int, float) and math.isfinite(floor) and floor >= 0,
            "invalid floor",
        )
        values[pair, side] = floor
        values[pair, side + 2] = result
    require(errors == integer(data["errors"]), "game error count mismatch")
    return values


def seen_panel(path):
    files = sorted(path.glob("v[0-9]*.json"), key=lambda p: int(p.stem[1:]))
    require(len(files) >= 2, "need initialization and a trained checkpoint")
    snapshots, games = [], []
    for file in files:
        data = json.loads(file.read_text())
        version = integer(data["version"])
        require(file.stem == f"v{version:06d}", f"wrong checkpoint in {file.name}")
        if not snapshots:
            require(version == 0, "missing initialization")
            request = data["request"]
            pairs = matched_pairs(request)
        require(request == data["request"], f"request changed at version {version}")
        snapshots.append({"version": version, "errors": data["errors"]})
        games.append(read_games(data, pairs))

    # A failed game drops its entire pair from every checkpoint, including v0.
    games = np.stack(games, axis=1)
    games = games[np.isfinite(games).all(axis=(1, 2))]
    familiar, fresh = games[:, :, 0], games[:, :, 1]
    totals = np.stack((familiar, fresh, familiar - fresh, fresh - fresh[:, :1]), axis=2)
    means, draws = bootstrap(np.random.default_rng(182), totals)
    for i, point in enumerate(snapshots):
        for side, split in enumerate(("seen", "validation")):
            point[split] = {
                "floor": estimate(means[i, side], draws[:, i, side]),
                "win": wilson(games[:, i, side + 2]),
            }
        point["gap"] = estimate(means[i, 2], draws[:, i, 2])
        point["gain"] = estimate(means[i, 3], draws[:, i, 3])
    return {
        "pairs": len(games),
        "excluded": len(pairs) - len(games),
        "series": snapshots,
    }


def read_split(rows, rng):
    """Check fixed teacher rollouts and recompute decision-weighted means."""
    first = rows[0]
    start, end = integer(first["start_seed"]), integer(first["next_seed"])
    if first["split"] == "validation":
        require(start == 83000 and end <= 89000, "invalid validation range")
    else:
        require(start >= 100000, "invalid training range")
    cursors = [integer(x, start) for x in first["cursors"]]
    require(
        cursors and sorted(cursors) == cursors and cursors[-1] == end, "invalid cursors"
    )
    n = integer(first["unique_seeds"], 2)
    count = integer(first["decisions"], 1)
    require(
        integer(first["completed"]) <= n == len(first["seeds"])
        and count % len(cursors) == 0,
        "inconsistent panel size",
    )
    fields = (
        "start_seed",
        "next_seed",
        "cursors",
        "completed",
        "unique_seeds",
        "decisions",
    )
    totals = np.empty((n, len(rows), len(METRICS)))
    for j, row in enumerate(rows):
        require(all(row[k] == first[k] for k in fields), "changed teacher rollout")
        seeds = sorted(row["seeds"], key=lambda s: integer(s["seed"]))
        require(
            len(seeds) == len({s["seed"] for s in seeds}) == n,
            "missing or duplicate seeds",
        )
        require(
            start <= seeds[0]["seed"] <= seeds[-1]["seed"] < end, "seed outside panel"
        )
        keys = [
            (s["seed"], s["character"], s["ascension"], integer(s["decisions"], 1))
            for s in seeds
        ]
        raw = np.array(
            [[s[m + "_sum"] for m in METRICS + TEACHER] for s in seeds], dtype=float
        )
        if j == 0:
            cohort, teacher = keys, raw[:, len(METRICS) :]
            counts = np.array([k[-1] for k in keys])
            require(counts.sum() == count, "wrong decision count")
        require(
            keys == cohort and np.array_equal(raw[:, len(METRICS) :], teacher),
            "changed seed panel or teacher",
        )
        require(
            np.isfinite(raw).all()
            and (raw >= -1e-9).all()
            and (raw[:, 3] <= counts).all()
            and (raw[:, 3] == np.floor(raw[:, 3])).all(),
            "invalid per-seed scores",
        )
        require(
            np.allclose(
                raw.sum(axis=0) / count,
                [row[m] for m in METRICS + TEACHER],
                rtol=1e-10,
                atol=1e-12,
            ),
            "per-seed sums disagree with reported means",
        )
        totals[:, j] = raw[:, : len(METRICS)]
    return bootstrap(rng, totals, counts)


def transfer_panel(path):
    panels = {"train": {}, "validation": {}}
    with path.open() as file:
        for line in file:
            # Allow wrapper headers. Once data starts, reject malformed records.
            if not line.strip() or (
                not any(panels.values()) and not line.lstrip().startswith("{")
            ):
                continue
            row = json.loads(line)
            panel = panels[row["split"]]
            key = (integer(row["clone_chunks"]), integer(row["ppo_version"]))
            require(key not in panel, "duplicate transfer snapshot")
            panel[key] = row
    train, valid = panels.values()
    keys = sorted(train)
    require(
        keys == sorted(valid) and len(keys) >= 2 and keys[0] == (0, 0),
        "incomplete transfer panel",
    )
    teacher = integer(train[keys[0]]["teacher_version"])
    ema = train[keys[1]]["ema"]
    chunks = len(train[keys[0]]["cursors"])
    decisions = train[keys[0]]["decisions"]
    last_clone = max(c for c, p in keys if p == 0)
    require(type(ema) is bool and 0 < chunks <= last_clone, "missing trained clone")
    require(
        len({row["checkpoint"] for row in train.values()}) == len(keys),
        "repeated checkpoint",
    )
    for key in keys:
        c, p = key
        require(not p or c == last_clone, "PPO continuation from a different clone")
        require(not c or c >= chunks, "checkpoint precedes measured chunks")
        for panel in panels.values():
            row = panel[key]
            require(
                row["teacher_version"] == teacher
                and row["ema"] is (ema if c else False)
                and row["decisions"] == decisions
                and len(row["cursors"]) == chunks
                and row["checkpoint"] == train[key]["checkpoint"]
                and bool(row["checkpoint"])
                and (row["checkpoint"] == "initial") == (c == 0),
                "incomparable transfer snapshots",
            )
    rng = np.random.default_rng(47)
    a, a_draws = read_split([train[k] for k in keys], rng)
    b, b_draws = read_split([valid[k] for k in keys], rng)
    series = []
    for j, (clone, ppo) in enumerate(keys):
        point = {"clone_chunks": clone, "ppo_version": ppo}
        for i, metric in enumerate(METRICS):
            x, y = a_draws[:, j, i], b_draws[:, j, i]
            point[metric] = {
                "train": estimate(a[j, i], x),
                "validation": estimate(b[j, i], y),
                "gap": estimate(b[j, i] - a[j, i], y - x),
            }
        series.append(point)
    return {
        "teacher_version": teacher,
        "ema": ema,
        "probe_chunks": chunks,
        "decisions": decisions,
        "train_seeds": train[keys[0]]["unique_seeds"],
        "validation_seeds": valid[keys[0]]["unique_seeds"],
        "series": series,
    }


def studies(inputs, summarize):
    result = []
    for label, source in inputs:
        require(
            label.strip()
            and label.isprintable()
            and not {"/", "\\"}.intersection(label),
            "invalid label",
        )
        require(
            all(item["label"] != label for item in result), f"duplicate label {label}"
        )
        try:
            result.append(dict(label=label, **summarize(Path(source))))
        except (
            KeyError,
            TypeError,
            IndexError,
            AttributeError,
            OverflowError,
            ValueError,
        ) as error:
            raise ValueError(
                f"{source} — invalid or incomplete probe ({error})"
            ) from error
    return result


def publish(output, result):
    payload = json.dumps(result, allow_nan=False, separators=(",", ":")) + "\n"
    require(
        len(payload) <= 1024 * 1024, "diagnostics exceed the dashboard's 1 MiB limit"
    )
    with tempfile.TemporaryDirectory(dir=output.parent) as folder:
        temp = Path(folder) / output.name
        temp.write_text(payload, encoding="utf-8")
        temp.replace(output)


def main():
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    parser.add_argument(
        "--seen", action="append", nargs=2, metavar=("LABEL", "DIR"), default=[]
    )
    parser.add_argument(
        "--transfer", action="append", nargs=2, metavar=("LABEL", "LOG"), default=[]
    )
    parser.add_argument("--output", required=True, type=Path)
    args = parser.parse_args()
    if not (args.seen or args.transfer):
        parser.error("supply at least one --seen or --transfer study")
    try:
        seen = studies(args.seen, seen_panel)
        transfer = studies(args.transfer, transfer_panel)
        publish(
            args.output,
            {
                "schema": 1,
                "generated_at": int(time.time()),
                "bootstrap_reps": REPS,
                "seen": seen,
                "transfer": transfer,
            },
        )
    except (ValueError, OSError) as error:
        parser.error(str(error))


if __name__ == "__main__":
    main()
