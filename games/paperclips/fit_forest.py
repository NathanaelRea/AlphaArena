# /// script
# requires-python = ">=3.11"
# dependencies = ["scikit-learn==1.10.0"]
# ///
"""Fit a hard-voting decision forest on AlphaArena's public training demonstrations."""

import argparse
import json
from pathlib import Path

import numpy as np
from sklearn.ensemble import RandomForestClassifier

CONTROLS = 128
WIDTH = 4


def load_samples(sources):
    schema_hash = None
    chunks = []
    labels = []
    n_state = None
    chunk = None
    pos = 0
    chunk_size = 4096
    for source in sources:
        with source.open() as f:
            header = json.loads(next(f))
            if (
                header["game"] != "paperclips"
                or header["format"] != "alphaarena-demonstrations"
                or header["channel"] != "public"
                or header["split"] != "train"
                or header["input_hash"] != header["schema_hash"]
            ):
                raise ValueError(
                    "expected public Paperclips demonstrations without hints or history"
                )
            h = header["schema_hash"]
            if schema_hash is None:
                schema_hash = h
            elif schema_hash != h:
                raise ValueError("mixed simulator schemas")
            train_start = header["train_start"]
            for line in f:
                record = json.loads(line)
                if (
                    record["seed"] < train_start
                    or record["observation"] != "public"
                ):
                    raise ValueError("expected public training records")
                target = record["target"]["action"]
                if target is None:
                    continue
                frame = record["frame"]
                (state,) = frame["entities"]["production"]["fields"]
                s_len = len(state)
                if n_state is None:
                    n_state = s_len
                    chunk = np.zeros(
                        (chunk_size, n_state + CONTROLS * (1 + WIDTH)),
                        dtype=np.float32,
                    )
                elif pos == chunk_size:
                    chunks.append(chunk)
                    chunk = np.zeros(
                        (chunk_size, n_state + CONTROLS * (1 + WIDTH)),
                        dtype=np.float32,
                    )
                    pos = 0
                assert chunk is not None
                row = chunk[pos]
                row[:s_len] = state
                actions = frame["actions"]
                for action in actions:
                    code = action["id"]
                    if not 0 <= code < CONTROLS or row[s_len + code]:
                        raise ValueError("invalid or duplicate action id")
                    row[s_len + code] = 1
                    offset = s_len + CONTROLS + WIDTH * code
                    row[offset : offset + WIDTH] = action["fields"]
                labels.append(actions[target]["id"])
                pos += 1
    if chunk is None:
        raise ValueError("no labeled samples found")
    chunks.append(chunk[:pos])
    x = chunks[0] if len(chunks) == 1 else np.concatenate(chunks, axis=0)
    return schema_hash, x, np.array(labels)


def serialize(estimator, classes):
    tree = estimator.tree_
    labels = classes[tree.value[:, 0, :].argmax(axis=1)]
    return [
        [max(-1, int(col)), float(t), int(left), int(right), int(label)]
        for col, t, left, right, label in zip(
            tree.feature,
            tree.threshold,
            tree.children_left,
            tree.children_right,
            labels,
        )
    ]


def phase_forest(x, y, trees, seed, jobs):
    """Train each phase independently. Route by production.phase at inference."""
    rows = []
    for phase in (1, 2, 3):
        mask = x[:, 0] == phase
        if not mask.any():
            raise ValueError(f"missing examples for phase {phase}")
        features = x[mask]
        # The three phases reuse action IDs. Drop constant columns before
        # fitting to avoid spending split searches on unrelated controls.
        columns = np.flatnonzero(features.min(axis=0) != features.max(axis=0))
        forest = RandomForestClassifier(
            n_estimators=trees, max_features=0.75, random_state=seed, n_jobs=jobs
        ).fit(features[:, columns], y[mask])
        rows.append((forest, columns))
    for i in range(trees):
        nodes = [[0, 1.5, 2, 1, 0], [0, 2.5, 0, 0, 0]]
        for phase, (forest, columns) in enumerate(rows):
            offset = len(nodes)
            if phase:
                nodes[1][phase + 1] = offset
            for col, threshold, left, right, label in serialize(
                forest.estimators_[i], forest.classes_
            ):
                if col >= 0:
                    col = int(columns[col])
                    left += offset
                    right += offset
                nodes.append([col, threshold, left, right, label])
        yield nodes


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("data", nargs="+", type=Path)
    parser.add_argument("--out", required=True, type=Path)
    parser.add_argument("--trees", type=int, default=15)
    parser.add_argument("--seed", type=int, default=42)
    parser.add_argument("--jobs", type=int, default=-1)
    parser.add_argument("--phase-split", action="store_true")
    args = parser.parse_args()
    schema_hash, x, y = load_samples(args.data)
    if args.phase_split:
        trees = list(phase_forest(x, y, args.trees, args.seed, args.jobs))
    else:
        forest = RandomForestClassifier(
            n_estimators=args.trees,
            max_features=0.5,
            random_state=args.seed,
            n_jobs=args.jobs,
        ).fit(x, y)
        trees = [serialize(tree, forest.classes_) for tree in forest.estimators_]
    model = {
        "format": "aa-tabular-1",
        "schema_hash": schema_hash,
        "trees": trees,
    }
    args.out.parent.mkdir(exist_ok=True, parents=True)
    args.out.write_text(json.dumps(model, separators=(",", ":"), allow_nan=False))
    print(f"Saved {args.trees} trees from {len(y)} labels to {args.out}")


if __name__ == "__main__":
    main()
