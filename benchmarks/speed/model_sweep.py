#!/usr/bin/env python3
"""Per-frame model time by width and token count, on the CPU and with the batched GPU engine.

Usage: python3 benchmarks/speed/model_sweep.py --out FILE.jsonl [--games a,b] [--widths 64,128,256,512]
           [--devices cpu,gpu] [--reps 3] [--lock FILE]

Runs target/release/model-speed (`uv run aa model-speed`) on each game's frames with a 3-layer,
4-head network of each width (head_hidden = 2 x d_model) and appends one row per run: predict
(forward) and forward+backward milliseconds per frame on one CPU thread. A `gpu` run passes
`--gpu`, which adds `gpu_train_us`: the batched engine's forward+backward microseconds per frame.
The games differ in token and action counts, which is what the sweep is for.

Rows written before the batched engine (benchmarks/speed/results/2026-12-21-device-profile) have
no `gpu_train_us`; their `gpu` rows time the per-frame offload it replaced.
"""
import argparse, fcntl, json, os, re, subprocess, sys

GAMES = ["kuhn_poker", "connect_four", "chess", "solitaire", "hextrade"]


def main() -> int:
    p = argparse.ArgumentParser()
    p.add_argument("--bin", default="target/release/model-speed")
    p.add_argument("--games", default=",".join(GAMES))
    p.add_argument("--widths", default="64,128,256,512")
    p.add_argument("--devices", default="cpu,gpu")
    p.add_argument("--reps", type=int, default=3)
    p.add_argument("--lock", default="")
    p.add_argument("--out", required=True)
    a = p.parse_args()
    done = {}
    if os.path.exists(a.out):  # resume: runs already in the file are not repeated
        for line in open(a.out):
            row = json.loads(line)
            key = (row["game"], row["d_model"], row["device"])
            done[key] = done.get(key, 0) + int(row["ok"])
    for game in a.games.split(","):
        for width in [int(w) for w in a.widths.split(",")]:
            for device in a.devices.split(","):
                for rep in range(done.get((game, width, device), 0), a.reps):
                    argv = [a.bin, f"configs/{game}.toml", f"model.d_model={width}", "model.n_layers=3",
                            "model.n_heads=4", f"model.head_hidden={2 * width}"]
                    if device == "gpu":
                        argv.append("--gpu")
                    handle = open(a.lock, "w") if a.lock else None
                    if handle:
                        fcntl.flock(handle, fcntl.LOCK_EX)
                    try:
                        proc = subprocess.run(argv, capture_output=True, text=True)
                    finally:
                        if handle:
                            handle.close()
                    row = {"game": game, "d_model": width, "device": device, "rep": rep,
                           "ok": proc.returncode == 0}
                    if row["ok"]:
                        text = proc.stdout
                        row["params"] = int(re.search(r"params (\d+)", text).group(1))
                        row["tokens"] = float(re.search(r"mean tokens ([\d.]+)", text).group(1))
                        row["actions"] = float(re.search(r"mean actions ([\d.]+)", text).group(1))
                        row["forward_ms"] = float(re.search(r"predict ms/frame ([\d.e-]+)", text).group(1))
                        row["train_ms"] = float(re.search(r"fwd\+bwd ms/frame ([\d.e-]+)", text).group(1))
                        batched = re.search(r"gpu fwd\+bwd us/frame ([\d.e-]+)", text)
                        if batched:
                            row["gpu_train_us"] = float(batched.group(1))
                    else:
                        row["error"] = (proc.stderr or proc.stdout).strip()[-300:]
                    with open(a.out, "a") as f:
                        f.write(json.dumps(row) + "\n")
                    print(json.dumps(row), flush=True)
    return 0


if __name__ == "__main__":
    sys.exit(main())
