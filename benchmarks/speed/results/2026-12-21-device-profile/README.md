Raw rows behind docs/results/training-time-profile.md (Ryzen 7 9800X3D, RX 9070 XT, 21 December 2026).

- `split.jsonl`: `profile.py`, labels `epochs2` and `epochs4`, each game's default config.
- `thread_scaling.jsonl`: `profile.py` with `train.learner_threads` and `train.actor_threads` set
  (`threadsN`), with only the learner at 8 threads (`learner8`), and the same on a reduced batch
  (`small-...`: `train.envs_per_actor=2`, `train.steps_per_update=512`).
- `gpu_path.jsonl`: `profile.py` on the reduced batch on the CPU (`small-cpu`), with
  `train.actor_device=gpu` and with `train.device=gpu`; Connect Four also at its full batch.
- `evaluation.jsonl`: `profile.py --eval`.
- `model_sweep.jsonl`: `model_sweep.py`.
- `gpu_ceiling.{a,b,c}.jsonl`: three runs of `target/release/gpu-ceiling 0` (`uv run aa gpu-ceiling`).

Measured on d8d2407. The GPU rows of `gpu_path.jsonl` and `model_sweep.jsonl` are of the per-frame GPU
path that `perf/gpu-training` replaced; rerunning the harnesses measures the batched engine instead.
GPU runs set `MODULAR_DEVICE_CONTEXT_MEMORY_MANAGER_SIZE` (512 MiB; 4 GiB for `gpu-ceiling`), which
the engine and `gpu-ceiling` now set themselves.
