#!/usr/bin/env python3
"""Keeps the dashboard's matched-games study up to date with the long run.

    python generalization.py RUN_DIR STUDY_DIR [--every 2000] [--once]

Run from the repository root with a Python that has NumPy. Each pass plays a fixed
panel of 512 game pairs, greedily, with every checkpoint of RUN_DIR that is due and
not yet played: the untrained model, updates 500 and 1000, then every --every
updates. It then rewrites the matched-games study in RUN_DIR/diagnostics.json and
leaves the file's other studies alone. A pair is one start the run trained on in
its first update and one it never trains on, with the same character and ascension.

STUDY_DIR holds what must stay fixed between checkpoints, and is filled on first use:
  libaa_sts2.so   the simulator every checkpoint is played on (a copy of the build)
  untrained.aa    the model before any training
  panels/         one vNNNNNN.json of game results per checkpoint
Delete STUDY_DIR to start the study again on the current simulator. Without --once
it checks every 10 minutes until STUDY_DIR/STOP exists.
"""

import argparse
import json
import re
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "speed"))
import sts2_diagnostics as diagnostics

LABEL = "Long run · 256 × 6"
PAIRS = 512
EARLY = (500, 1000)  # checkpoints played besides the multiples of --every
CONFIG = "benchmarks/sts2/train.toml"
BINARY = "target/release/alphaarena"
BUILD = "benchmarks/sts2/target/release/libaa_sts2.so"
CHARACTERS = ["IRONCLAD", "SILENT", "DEFECT", "REGENT", "NECROBINDER"]
# The ascension list the run trained on in its first update, so a familiar seed is
# replayed as the game the run saw.
ASCENSIONS = [0] * 11 + [1] * 11 + [2] * 10 + [3, 4, 5, 6, 7, 8, 9, 10]


def run(command, log):
    with open(log, "a") as out:
        return subprocess.run(command, stdout=out, stderr=subprocess.STDOUT, check=False).returncode


def prepare(study, run_dir):
    """Fix the simulator, the untrained model and the request the panels are checked against."""
    (study / "panels").mkdir(parents=True, exist_ok=True)
    library = study / "libaa_sts2.so"
    if not library.exists():
        shutil.copy2(BUILD, library)
    untrained = study / "untrained.aa"
    if not untrained.exists():
        # One update at a learning rate of zero leaves the starting weights as they were.
        with tempfile.TemporaryDirectory(dir=study) as scratch:
            code = run([BINARY, "train", CONFIG, "--run-dir", scratch + "/run", "--set", "train.total_updates=1",
                        "--set", "train.lr=0", "--set", "train.steps_per_update=4096",
                        "--set", "train.minibatch=2048"], study / "log")
            made = Path(scratch) / "run" / "checkpoints" / "v000001.aa"
            if code or not made.exists():
                raise SystemExit("could not build the untrained model; see " + str(study / "log"))
            shutil.copy2(made, untrained)
    request_path = study / "request.json"
    if not request_path.exists():
        schema = json.loads((run_dir / "run.json").read_text())["schema_hash"]
        request_path.write_text(json.dumps({
            "pairs": PAIRS, "verified_prefix": PAIRS, "run": str(run_dir), "library": str(library),
            "schema_hash": schema, "created": int(time.time()),
            "settings": {"ascension": ASCENSIONS, "character": CHARACTERS}}))
    request = json.loads(request_path.read_text())
    pairs = diagnostics.matched_pairs(request)
    (study / "seeds.json").write_text(json.dumps([seed for a, b, _ in pairs for seed in (a, b)]))
    return request


def due(run_dir, study, every):
    """(version, checkpoint) for each checkpoint that should be in the study and is not yet."""
    wanted = {0: study / "untrained.aa"}
    for path in (run_dir / "checkpoints").glob("v*.aa"):
        m = re.fullmatch(r"v(\d+)\.aa", path.name)
        if m and (int(m.group(1)) % every == 0 or int(m.group(1)) in EARLY):
            wanted[int(m.group(1))] = path
    return [(v, p) for v, p in sorted(wanted.items()) if not (study / "panels" / f"v{v:06d}.json").exists()]


def play(version, checkpoint, study, request):
    """Play the panel with one checkpoint and store the games in the exporter's layout."""
    result = study / "eval.json"
    result.unlink(missing_ok=True)
    spec = request["settings"]
    code = run(["nice", "-n", "10", BINARY, "eval", CONFIG, "--player", str(checkpoint), "--quiet",
                "--set", f"simulator.library={study / 'libaa_sts2.so'}",
                "--set", f"seeds.eval_file={study / 'seeds.json'}",
                # The familiar half lies in the training range, which eval otherwise refuses.
                "--set", "seeds.train_start=900000000", "--seeds", "held-out",
                "--settings", "ascension=" + json.dumps(spec["ascension"]),
                "--settings", "character=" + json.dumps(spec["character"]),
                "--json", str(result)], study / "log")
    if code or not result.exists():
        return False
    data = json.loads(result.read_text())
    games = [{"pair": i // 2, "split": ("seen", "validation")[i % 2], "seed": g["seed"], "settings": g["settings"],
              "result": g["result"], "win": g["win"], "error": g["error"], "scalars": g["scalars"]}
             for i, g in enumerate(data["games_detail"])]
    panel = {"version": version, "request": request, "errors": sum(g["result"] < 0 for g in games), "games": games}
    target = study / "panels" / f"v{version:06d}.json"
    scratch = target.with_suffix(".tmp")
    scratch.write_text(json.dumps(panel))
    scratch.replace(target)
    result.unlink()
    return True


def publish(run_dir, study):
    """Replace this study in diagnostics.json and keep whatever else the file holds."""
    output = run_dir / "diagnostics.json"
    try:
        current = json.loads(output.read_text())
    except (OSError, ValueError):
        current = {}
    seen = [s for s in current.get("seen") or [] if s.get("label") != LABEL]
    seen.insert(0, dict(label=LABEL, **diagnostics.seen_panel(study / "panels")))
    diagnostics.publish(output, {"schema": 1, "generated_at": int(time.time()),
                                 "bootstrap_reps": diagnostics.REPS, "seen": seen,
                                 "transfer": current.get("transfer") or []})


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("run", type=Path)
    parser.add_argument("study", type=Path)
    parser.add_argument("--every", type=int, default=2000)
    parser.add_argument("--once", action="store_true")
    args = parser.parse_args()
    study = args.study.resolve()
    study.mkdir(parents=True, exist_ok=True)
    request = prepare(study, args.run)
    while not (study / "STOP").exists():
        played = False
        for version, checkpoint in due(args.run, study, args.every):
            if (study / "STOP").exists():
                break
            ok = play(version, checkpoint, study, request)
            print(time.strftime("%F %T"), f"v{version}", "played" if ok else "failed; see " + str(study / "log"),
                  flush=True)
            if not ok:
                break
            played = True
            if len(list((study / "panels").glob("v*.json"))) >= 2:
                publish(args.run, study)
        if args.once:
            break
        if not played:
            time.sleep(600)


if __name__ == "__main__":
    main()
