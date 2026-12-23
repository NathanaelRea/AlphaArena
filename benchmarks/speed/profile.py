#!/usr/bin/env python3
"""Where one training update's wall time goes, per game.

Usage: python3 benchmarks/speed/profile.py --out FILE.jsonl [--games a,b] [--reps 3] [--updates 2]
           [--set KEY=VALUE ...] [--label NAME] [--eval] [--lock FILE] [--hold SECONDS] [--timeout SECONDS]

Runs from the repository root. Each repetition trains `--updates` updates of the game's config with
background evaluation off and appends one row for the last update (the first also pays for starting
the actors and, for the Python games, their interpreters). The row splits `update_s` with the
`actor_timing` and `ppo_timing` records of metrics.jsonl:

  engine     simulator calls in the actors (reset, frame, step, reference bot), mean per actor
  hints      lookahead hints in the actors
  infer      the actors' forward passes (wall time of each round's batch, on actor_threads threads)
  actor      the rest of the actors' job: loading weights, sampling, bookkeeping
  transfer   t_collect less the mean actor job: waiting for the slowest actor, encoding the batch,
             the pipe to the learner and decoding it
  prepare    rewards, GAE and advantage normalization
  gradient   forward and backward passes of every minibatch, with `forward_share` the forward
             pass's part of their thread time (with `train.device=gpu`, of the batched passes'
             wall time)
  optimizer  gradient clipping and Adam, once per minibatch
  ppo_other  the rest of t_ppo (the moving average, imitation)
  publish    writing the checkpoint

With --eval the run instead trains one update with `eval.every=1`, so the background evaluator
runs once on an idle machine, and the row holds its `eval_s`. The low-priority process uses
`eval.envs`, `eval.background_device` and `eval.background_threads`.

Rows already in the output file for the same label count as done, so an interrupted sweep
resumes. With --lock every run holds that file's lock (flock), so other work on the machine can interleave
between runs. `summary()` prints medians with the min-max spread.
"""
import argparse, fcntl, json, os, shutil, signal, statistics, subprocess, sys, tempfile, time
from pathlib import Path

GAMES = ["tic_tac_toe", "connect_four", "kuhn_poker", "solitaire", "hextrade", "checkers",
         "othello", "leduc_poker", "deckbuilder", "catanatron", "chess", "blackjack"]
PARTS = ["engine", "hints", "infer", "actor", "transfer", "prepare", "gradient", "optimizer",
         "ppo_other", "publish"]


def split(m: dict) -> dict:
    a, p = m["actor_timing"], m["ppo_timing"]
    row = {
        "engine": a["sim"], "hints": a["hints"], "infer": a["infer"],
        "actor": a["job"] - a["sim"] - a["hints"] - a["infer"],
        "transfer": m["t_collect"] - a["job"],
        "prepare": p["prepare"], "gradient": p["gradient"], "optimizer": p["optimizer"],
        "ppo_other": m["t_ppo"] - p["prepare"] - p["gradient"] - p["optimizer"],
        "publish": m["t_publish"],
    }
    busy = p["forward_thread_s"] + p["backward_thread_s"]
    row["forward_share"] = p["forward_thread_s"] / busy if busy else 0.0
    # How many threads' worth of work the gradient kept busy.
    row["gradient_cores"] = busy / p["gradient"] if p["gradient"] else 0.0
    row["learner_threads"] = p["threads"]
    for key in ("update_s", "t_collect", "t_ppo", "env_steps_update", "fresh_steps", "games",
                "ep_len", "minibatches", "epochs", "loss_pi", "loss_v", "entropy"):
        row[key] = m.get(key)
    return row


class Lock:
    """The machine lock, kept across consecutive runs for up to `hold` seconds, so a sweep of short
    runs does not queue behind other work before every one of them."""

    def __init__(self, path: str, hold: float):
        self.path, self.hold, self.handle, self.since = path, hold, None, 0.0

    def acquire(self) -> None:
        if self.path and self.handle is None:
            self.handle = open(self.path, "w")
            fcntl.flock(self.handle, fcntl.LOCK_EX)
            self.since = time.time()

    def release(self, force: bool = False) -> None:
        if self.handle and (force or time.time() - self.since >= self.hold):
            self.handle.close()
            self.handle = None


def run(argv: list, lock: Lock, timeout: float) -> tuple:
    lock.acquire()
    try:
        start = time.time()
        # Trainers ignore SIGTERM, so a stuck one is killed with its whole process group.
        proc = subprocess.Popen(argv, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True,
                                stdin=subprocess.DEVNULL, start_new_session=True)
        try:
            out, _ = proc.communicate(timeout=timeout)
        except subprocess.TimeoutExpired:
            os.killpg(proc.pid, signal.SIGKILL)
            out, _ = proc.communicate()
            return 124, out, time.time() - start
        return proc.returncode, out, time.time() - start
    finally:
        lock.release()


def main() -> int:
    p = argparse.ArgumentParser()
    p.add_argument("--bin", default="target/release/alphaarena")
    p.add_argument("--games", default=",".join(GAMES))
    p.add_argument("--reps", type=int, default=3)
    p.add_argument("--updates", type=int, default=2)
    p.add_argument("--set", action="append", default=[])
    p.add_argument("--label", default="default")
    p.add_argument("--eval", action="store_true")
    p.add_argument("--lock", default="")
    p.add_argument("--hold", type=float, default=0)
    p.add_argument("--timeout", type=float, default=1500)
    p.add_argument("--out", required=True)
    a = p.parse_args()
    lock = Lock(a.lock, a.hold)
    done = {}
    if os.path.exists(a.out):  # resume: repetitions already in the file are not run again
        for line in open(a.out):
            row = json.loads(line)
            if row.get("ok") and row.get("label") == a.label:
                done[row["game"]] = done.get(row["game"], 0) + 1
    for game in a.games.split(","):
        for rep in range(done.get(game, 0), a.reps):
            tmp = Path(tempfile.mkdtemp(prefix=f"profile-{game}-"))
            argv = [a.bin, "train", f"configs/{game}.toml", "--run-dir", str(tmp / "run"),
                    "--set", "train.time_limit_minutes=0"]
            if a.eval:
                argv += ["--set", "train.total_updates=1", "--set", "eval.background=true",
                         "--set", "eval.every=1"]
            else:
                argv += ["--set", f"train.total_updates={a.updates}", "--set", "eval.background=false"]
            for s in a.set:
                argv += ["--set", s]
            code, out, wall = run(argv, lock, a.timeout)
            row = {"game": game, "label": a.label, "rep": rep, "set": a.set, "wall_s": wall,
                   "ok": code == 0}
            try:
                if code != 0:
                    raise RuntimeError(out.strip().splitlines()[-1] if out.strip() else f"exit {code}")
                metrics = [json.loads(line) for line in (tmp / "run" / "metrics.jsonl").read_text().splitlines()]
                last = metrics[-1]
                before = metrics[-2]["env_steps"] if len(metrics) > 1 else 0
                last["env_steps_update"] = last["env_steps"] - before
                if a.eval:
                    evals = [json.loads(line) for line in (tmp / "run" / "eval.jsonl").read_text().splitlines()]
                    row.update({"eval_s": evals[-1]["eval_s"], "eval_games": last and evals[-1].get("games"),
                                "update_s": last["update_s"]})
                else:
                    row.update(split(last))
            except Exception as error:  # a failed run is a row, not the end of the sweep
                row["ok"] = False
                row["error"] = str(error)[-400:]
            with open(a.out, "a") as f:
                f.write(json.dumps(row) + "\n")
            print(json.dumps(row), flush=True)
            shutil.rmtree(tmp, ignore_errors=True)
    lock.release(True)
    return 0


def summary(path: str, label: str = "") -> None:
    """Print medians (min-max) of update_s and each part's share, per game and label."""
    groups = {}
    for line in open(path):
        row = json.loads(line)
        if row.get("ok") and "update_s" in row and "engine" in row and (not label or row["label"] == label):
            groups.setdefault((row["game"], row["label"]), []).append(row)
    for (game, name), rows in groups.items():
        times = [r["update_s"] for r in rows]
        cells = [f"{game:13} {name:12} n={len(rows)} update {statistics.median(times):7.2f}s "
                 f"({min(times):.2f}-{max(times):.2f})"]
        for part in PARTS:
            share = statistics.median(100 * r[part] / r["update_s"] for r in rows)
            cells.append(f"{part} {share:4.1f}%")
        print("  ".join(cells))


if __name__ == "__main__":
    if len(sys.argv) > 2 and sys.argv[1] == "summary":
        summary(*sys.argv[2:4])
        sys.exit(0)
    sys.exit(main())
