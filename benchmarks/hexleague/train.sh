#!/usr/bin/env bash
# Independent opponent. Keep the architecture, change the training opponents and boards.
set -euo pipefail
./alphaarena train configs/hextrade.toml --run-dir "${1:?provide opponent run directory}" \
  --set train.seed=3010 --set seeds.train_start=500000 \
  --set train.device=cpu --set train.actor_device=cpu --set train.learner_threads=2 \
  --set train.actor_threads=1 --set model.d_model=32 --set model.n_layers=1 \
  --set model.n_heads=2 --set model.head_hidden=64 --set train.time_limit_minutes=0 \
  --set train.total_env_steps=10881792 --set eval.background=false \
  --set train.checkpoint_every=25 --set selfplay.current=0.7 \
  --set selfplay.snapshot=0.3 --set selfplay.reference=0
