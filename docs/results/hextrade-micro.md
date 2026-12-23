# How much training does Hextrade need?

The [one-hour attempt](generalization-v1.md#longer-deckbuilder-and-hextrade-runs)
finished 1.97 million decisions with a 1,060,981-parameter model on GPU. To
reach the historical PyTorch budget of 10,881,792 decisions, I tried a
61,717-parameter model on CPU. I kept the same multiplayer game, public hints,
privileged training critic and self-play settings. The first CPU run took
25 minutes 51 seconds, with 62,577 completed training games.

## Learning curve

These are wins in 480 validation games per column on seeds 0–479. Each
evaluation rotates one measured seat against reference bots. A reference
in the measured seat won 180 three-player games and 122 four-player games.

| Model, training seed 2000 | Update | Decisions | Seconds | Three players | Four players |
|---|---:|---:|---:|---:|---:|
| Original GPU | 32 | 1,968,155 | 3,622 | 134 | 148 |
| Small CPU | 30 | 1,888,281 | 293 | 131 | 95 |
| Small CPU | 80 | 4,097,906 | 618 | 206 | 196 |
| Small CPU | 239 | 10,887,239 | 1,551 | 270 | 226 |

At roughly two million decisions the smaller model was behind in four-player
games. By four million it beat reference in both formats. The archived PyTorch
checkpoint won 285 three-player games at about 10.9 million decisions.
The device, model size, training time and machine load changed together.
This experiment supports trying the smaller recipe when time is limited.
It cannot establish which architecture is stronger at equal experience.

The two repeat runs showed the same pattern on these 480 games. At update 30
(seeds 2001 and 2002, 1.88–1.90 million decisions), the models won 115 and 103
three-player games and 81 and 98 four-player games. At update 80 (4.08–4.12
million decisions), they won 212 and 240 three-player games and 185 and 186
four-player games. These are descriptive checks on a reused panel.

The plot uses a separate, cheaper sweep over 120 of the 480 games. The dashed
lines show the measured reference score on that subset.

![Three-seat and four-seat results by time and decisions](../images/hextrade-cpu.svg)

## Fresh validation games

I used seeds 5000–6199, with 400 games per seat for three players and 300 per
seat for four. All players used direct greedy play where applicable. Every other
seat used the reference bot. The reserved test panel remains untouched.

| Player | Training decisions | Three-player wins | Four-player wins |
|---|---:|---:|---:|
| Reference | — | 395 (32.9%) | 307 (25.6%) |
| Original GPU, seed 2000 | 1,968,155 | 360 (30.0%) | 311 (25.9%) |
| Small CPU, seed 2000 | 10,887,239 | 683 (56.9%) | 522 (43.5%) |
| Small CPU, seed 2001 | 10,892,563 | 649 (54.1%) | 551 (45.9%) |
| Small CPU, seed 2002 | 10,903,367 | 626 (52.2%) | 534 (44.5%) |

Across three training seeds the smaller recipe averaged **54.4%** and **44.6%**.
The paired advantages over reference were 21.5 percentage points (16.1 to
26.9) and 19.1 points (15.6 to 22.5). These are approximate 97.5% intervals
per format, adjusting for two comparisons. The [replica analysis](../audit.md#compare-independent-training-seeds)
accounts for shared validation games and training variation. Only three training
seeds inform that variation. I saw the first model's result before running the
other two, so treat this as exploratory evidence.

Every small model outscored the reference in each seat. The narrowest observed
gap was in four-player seat 3, where seed 2000 won 112/300 against the
reference's 86/300. Seat results are descriptive. A different opponent pool
could produce a different ranking.

The two concurrent repeats took 1,927 and 1,925 seconds. All three runs ended
at the step budget with zero errors, skipped updates or truncations. Replay
checked 1,794,400 actions across 12,000 games and reproduced every terminal
result. It independently requested all 1,359,961 reference moves through
the simulator protocol. Both paths use the same game implementation.

## Reproduce the smaller runs

Run from the repository root after building the native engine and simulators.
The first training run used a 60-minute cap, the repeats 110 minutes. The
trainer stops at an update boundary so the step budget can overshoot slightly.

```bash
set -eu
out=runs/hex-replication
mkdir -p "$out"
for seed in 2000 2001 2002; do
  minutes=110
  if [ "$seed" = 2000 ]; then minutes=60; fi
  ./alphaarena train configs/hextrade.toml --run-dir "$out/$seed" \
    --set train.seed="$seed" --set train.device=cpu --set train.actor_device=cpu \
    --set train.learner_threads=6 --set train.actor_threads=1 \
    --set model.d_model=32 --set model.n_layers=1 --set model.n_heads=2 \
    --set model.head_hidden=64 --set train.time_limit_minutes="$minutes" \
    --set train.total_env_steps=10881792 --set eval.background=false \
    --set train.checkpoint_every=10
done
for seats in 3 4; do
  for name in reference 2000 2001 2002; do
    player=reference
    if [ "$name" != reference ]; then player="$out/$name/checkpoints/latest.aa"; fi
    file="$out/$name-$seats.json"
    ./alphaarena eval configs/hextrade.toml --player "$player" --opponent reference \
      --set settings.eval.players="$seats" --set seeds.eval_start=5000 \
      --set seeds.eval_count=1200 --seeds 1200 --record-actions --json "$file"
    python3 -m benchmarks.audit "$file" --replay configs/hextrade.toml
  done
  python3 -m benchmarks.audit.replicas "$out/reference-$seats.json" \
    "$out/2000-$seats.json" "$out/2001-$seats.json" "$out/2002-$seats.json" --looks 2
done
```

## Timing the original network

I also ran the original GPU learner with CPU and GPU actors in succession.
Both started at seed 2000. The CPU actor run finished 15 updates. The GPU
actor process terminated with status 143 after 13, so the figures below
include only the first 13 of each. The step counts matched through update 11.

| Actors | Decisions | Elapsed seconds | Median collection seconds | Median PPO seconds |
|---|---:|---:|---:|---:|
| CPU | 1,003,594 | 1,000 | 33.8 | 48.5 |
| GPU | 1,003,830 | 810 | 11.0 | 47.5 |

GPU actors collected games faster on this machine. Their slowest update took
127 seconds, including 99 in the forward timer and 19 in backward. Neither
short run reproduced the earlier 996-second update, which spent 968 seconds
in the backward timer. Neither reached update 28 where the original stall
occurred. The cause remains open. Other jobs ran on the same machine, and
these [timers](../config.md#diagnosing-a-slow-gpu-update) include host overhead.

```bash
for device in cpu gpu; do
  ./alphaarena train configs/hextrade.toml --run-dir "runs/profile-$device" \
    --set train.seed=2000 --set train.device=gpu --set train.actor_device="$device" \
    --set train.learner_threads=2 --set train.actor_threads=1 \
    --set train.total_updates=15 --set train.time_limit_minutes=60 --set eval.background=false
done
python3 -m benchmarks.speed.stalls --first 13 runs/profile-cpu runs/profile-gpu
```

## Follow-up at matched experience

The [network size and public features study](hextrade-size.md) compares two
CPU models at about 4.1 million decisions against the reference bot and a
trained opponent. It also checks how much of the score depends on public
hints. For full-budget performance against different combinations of learned
opponents, see the [mixed league](hexleague.md).
