# Mojo evaluation and training timings

These runs compare release builds of `067a075` and the optimized code on a Ryzen 7 9800X3D
(8 cores, 16 threads) and a Radeon RX 9070 XT. They use the same model shapes and float32.
Both tables show median seconds over three runs. Speedups use the unrounded times.

## Evaluating a checkpoint

The old evaluator predicted one frame at a time on the CPU, even with `--device gpu`.
The new evaluator gathers the primary player's turns each round, predicts them in parallel on
CPU or in batches on GPU, then samples and steps the games in environment order. Both paths
skip the value head. The simulator and each game's random stream stay on the calling thread.

| Solitaire, 256 seeds and 128 environments | CLI wall time | Speedup | Evaluation only (`elapsed_s`) |
|---|---:|---:|---:|
| Original CPU | 21.21 | 1.00× | 21.19 |
| Parallel CPU | 2.78 | 7.64× | 2.75 |
| Batched GPU | 1.74 | 12.19× | 1.60 |

Wall time includes process startup, checkpoint loading and JSON output. The order of the
three commands rotated across trials. All nine runs produced the same `games_detail`,
including 42,593 actions. The GPU result compares two different devices. On other
checkpoints, rounding differences can change which action wins a close decision.

GPU startup and batch overhead matter more on smaller workloads. In a separate single run
of Toy with 200 seeds and 32 environments, `elapsed_s` was 0.014 on the parallel CPU path
and 0.068 on the GPU path. CPU remains the default.

To reproduce, build the original and updated binaries with `uv run --locked aa build`.
Save the original binary as `target/before` before rebuilding. Create one checkpoint with
the original binary and reuse that directory for every evaluation.

```sh
target/before train configs/solitaire.toml --run-dir runs/eval-timing \
  --set train.device=cpu --set train.actor_device=cpu --set eval.background=false \
  --set train.total_updates=1 --set train.steps_per_update=128 --set train.epochs=1 \
  --set train.n_actors=1 --set train.envs_per_actor=4
for variant in before cpu gpu; do
  binary=target/release/alphaarena
  device=cpu
  if [ "$variant" = before ]; then binary=target/before; fi
  if [ "$variant" = gpu ]; then device=gpu; fi
  time "$binary" eval configs/solitaire.toml --player runs/eval-timing \
    --envs 128 --seeds 256 --record-actions --device "$device" --json - >"eval-$variant.json"
done
jq -se '.[0].games_detail as $ref | all(.[]; .games_detail == $ref)' \
  eval-before.json eval-cpu.json eval-gpu.json
```

## Training

The CPU changes block matrix multiplication for cache reuse, vectorize gradient accumulation
and reduce allocations for input features and intermediate values. The GPU reuses attention
probabilities during backpropagation, shares reference indices between projection directions
and avoids a second upload of the input embeddings.

Each training run uses one CPU actor and three PPO updates. Compare each learner device to
its own baseline. The total is the last `elapsed_s` in `metrics.jsonl`, including collection and
checkpoint publication. PPO time is the sum of `t_ppo` across the three updates.

| Game | Learner | Total before | Total after | Speedup | PPO before | PPO after |
|---|---|---:|---:|---:|---:|---:|
| Deckbuilder | CPU | 0.776 | 0.653 | 1.19× | 0.585 | 0.476 |
| Deckbuilder | GPU | 0.863 | 0.729 | 1.18× | 0.674 | 0.562 |
| Solitaire | CPU | 4.418 | 2.896 | 1.53× | 3.551 | 2.241 |
| Solitaire | GPU | 3.818 | 3.143 | 1.21× | 2.977 | 2.406 |
| Hextrade | CPU | 21.011 | 15.907 | 1.32× | 16.328 | 12.527 |
| Hextrade | GPU | 9.775 | 8.246 | 1.19× | 5.482 | 4.850 |

For all six game and device combinations, the final weights, moving averages, optimizer and
random state matched the original bit for bit. These short runs measure throughput.
The speedups can change with batch size, actor configuration and game length.

Use a fresh run directory for each trial and compare `checkpoints/latest.aa` with
[`checkpoint_hash.py`](../../benchmarks/speed/checkpoint_hash.py) on the same learner device.
The actor finishes games in progress, so the 1,024-step collection target is a minimum.

```sh
game=hextrade
device=gpu
./alphaarena train "configs/$game.toml" --run-dir "runs/timing-$game-$device" \
  --set train.device="$device" --set train.actor_device=cpu --set eval.background=false \
  --set train.total_updates=3 --set train.steps_per_update=1024 --set train.epochs=2 \
  --set train.minibatch=1024 --set train.n_actors=1 --set train.envs_per_actor=8 \
  --set train.actor_threads=8 --set train.learner_threads=8
```
