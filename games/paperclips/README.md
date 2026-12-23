# Universal Paperclips speed benchmark

How quickly can a policy reach 100% space exploration? This headless Rust adaptation uses the
[local source supplied for the project](NOTICE.md). It runs business, planetary production and
space exploration on a seeded simulation clock. See the [measured results](../../benchmarks/summaries/paperclips.md).

## Run from the repository root

```sh
cargo build --release -p aa-paperclips
uv run alphaarena check configs/paperclips.toml --games 8 --max-steps 48000
uv run python benchmarks/paperclips.py --player reference --player random --seeds held-out --games 8
```

Use `--seeds held-out` for validation (0–127). Reserve the default `--seeds test` (90000–90255)
for final comparisons. Training starts at 100000. Each policy plays identical seed numbers with
the same rules. Different actions can consume different random draws.

* The first input starts the clock. The first 10 ms tick reaching the exploration threshold stops it,
  including during long orders. Set `--settings finish=ending` for the longer dismantling and final
  manual production route. That route has no human comparison.
* Policies rank by mean simulated seconds, charging each timeout the full six-hour deadline.
  Higher finish rate breaks ties. The fastest finish gives a personal best. Medians and p90s exclude
  failures. Wall time measures evaluation cost only.
* The suite maximizes the equivalent mean speed score. Each finish earns
  `1 - elapsed / deadline`, each failure earns zero. PPO also receives a progress delta and uses
  an undiscounted return so additional decisions alone do not change the value of a finish.
* The [Any% Patch 2 board](https://www.speedrun.com/upc?h=any-patch-2&x=jdz8wx6d)
  ranks real time. The report compares simulated seconds to the real-time leader's recorded
  in-game time and separately to the lowest in-game time listed. [Category rules](https://www.speedrun.com/api/v1/games/upc/categories)
  prohibit automation. These comparisons are illustrative and cannot establish a leaderboard place.
  Append `--refresh-leaders` to update the bundled offline snapshot from Speedrun.com.

## Speed training

Run the commands below from the repository root. Choose a fresh output directory when repeating the experiment. The elite config uses fresh final seeds
91000–91255 because earlier experiments already examined the regular suite's test seeds.
The personal-best target is 4,500 simulated seconds. Change it with `--goal-seconds`.
It does not change the six-hour episode deadline.

```sh
d=runs/paperclips/final
bash games/paperclips/train_elite.sh "$d"
bash games/paperclips/train_spatial.sh "$d" elite
c=configs/paperclips_elite.toml
uv run python benchmarks/paperclips.py --config "$c" --seeds test \
  --player reference --player "elite=forest:$d/elite.json" \
  --player "corrected=forest:$d/corrected.json" --player "robust=forest:$d/robust.json" \
  --player "specialist=forest:$d/specialist.json" --player "mixed=forest:$d/mixed.json" \
  --player "adaptive=forest:$d/adaptive.json" \
  --out-json "$d/test.json" --out-md "$d/test.md" --out-html "$d/test.html"
uv run python benchmarks/paperclips.py --config "$c" --seeds test --games 16 \
  --settings combat=spatial --player reference --player "specialist=forest:$d/specialist.json" \
  --player "robust=forest:$d/robust.json" --player "adaptive=forest:$d/adaptive.json" \
  --player "mixed=forest:$d/mixed.json" --out-json "$d/spatial.json" --out-md "$d/spatial.md" \
  --html-panel "$d/test.json" --out-html "$d/comparison.html"
```

The elite script also accepts a single stage as its second argument.

1. `collect` plays 96 training seeds. The Rust selector replays the action labels and keeps the
   fastest 32 complete runs. This selects for both good routes and favorable random events.
2. `forest` fits a 32-tree classifier and adds two rounds of 48,000 teacher labels on states
   reached by sampling the preceding student's votes. The models see public fields, legal
   actions and action features. The native `forest:` evaluator requires one entity and distinct
   action IDs below the action limit. It masks illegal votes.
3. `specialist` adds 80,000 queries concentrated on error-prone decisions. It trains separate
   48-tree forests for business, Earth and space. Each exported tree first checks the phase
   and then traverses only the appropriate subtree.
4. `neural` trains a 128-wide, three-layer, eight-head transformer for 40 imitation epochs.
   PPO continues from that checkpoint for 128 updates with a decaying imitation loss. The
   elapsed-time potential charges each decision for its duration and reverses the accumulated
   charges at termination, preserving the speed objective. Evaluate these checkpoints with
   `--player "transformer=$d/transformer" --player "ppo=$d/ppo"`.
5. `validate` compares the models on the first 32 validation seeds.

The optional spatial training script adds reference and student examples using ship-level battles
to the first three forest datasets. It produces `mixed.json` and, in elite mode, `adaptive.json`, which also uses the specialist training examples and separates the phases. The older `train.sh` uses all its
initial demonstrations and the smaller network. Model artifacts stay under `runs/`.

The separate personal-best challenge uses 4,096 new attempts per policy. Its results are
reported separately because the number of attempts affects personal bests.

```sh
sed 's/test_start = 91000/test_start = 92000/;s/test_count = 256/test_count = 4096/' \
  configs/paperclips_elite.toml > "$d/attempts.toml"
uv run python benchmarks/paperclips.py --config "$d/attempts.toml" --seeds test \
  --player reference --player "robust=forest:$d/robust.json" \
  --player "specialist=forest:$d/specialist.json" --player "adaptive=forest:$d/adaptive.json" \
  --out-json "$d/attempts.json" --out-md "$d/attempts.md"
```

For the neural recovery experiment, run `bash games/paperclips/correct_neural.sh "$d"`.
This adds 24,000 labels from the cloned network's trajectories, trains for 12 epochs, then adds
32,000 examples from the resulting student and trains for another 12 epochs. The following
command compares the neural runs and connects the three other result panels to the HTML report
once they have been generated.

```sh
uv run python benchmarks/paperclips.py --config "$c" --seeds test --games 32 \
  --player reference --player "adaptive=forest:$d/adaptive.json" \
  --player "transformer=$d/transformer" --player "retrained=$d/retrained" \
  --player "recovery=$d/recovery" --player "ppo=$d/ppo" \
  --out-json "$d/neural.json" --out-md "$d/neural.md" \
  --html-panel "$d/test.json" --html-panel "$d/spatial.json" --html-panel "$d/attempts.json" \
  --out-html "$d/results.html"
```

## Search experiments

```sh
cargo run --release -p aa-paperclips --example evolve -- 25
cargo test --release -p aa-paperclips search_earth -- --ignored --nocapture
cargo test --release -p aa-paperclips evolve_probes -- --ignored --nocapture
```

The first search mutates thresholds for processors, memory and tournament entries. Its four numbers
are mean seconds at Earth, at space launch and at exploration, then the completion fraction.
The other two searches vary construction and resource priorities, probe designs and the timing
of fleet changes. All use simulated time. Results depend on the other phases' current policies.
The searches print candidates without changing the code or any checkpoint.

## Decisions and fidelity

The engine advances time without sleeping. Business controls take one second for ordinary orders and five seconds for batches. Earth orders
take half a second. Short waits cost five seconds. Long waits and cruises compress repeated input.
A player can change the computing schedule once during business before Volition. This sets future
allocation thresholds without refunding existing purchases. The default repeat rate is 30 Hz for
holding Make Paperclip and pulsing positive quantum waves. Use `--settings repeat_hz=10` to test the
slower rate. The rate is a simulator assumption, not a measurement of a specific runner. Forced waits skip policy inference.
Up to 4,096 distinct probe allocations are accessible through a row and a design, with at most 64 of
each. Opening a row costs no simulation time. The order itself consumes time.

```sh
cargo run --release -p aa-paperclips --example trace -- 0 100
cargo run --release -p aa-paperclips --example frontier
cargo test --release -p aa-paperclips
```

The frontier experiment changes one probe design for 65 seconds on 16 seeds, then returns control to
the reference policy. Timings measure heuristic selection including menu traversal, excluding rollouts.
They do not estimate neural inference latency or how well a model learns the whole catalog.

The simulator automates some trust allocation, tournament play and quantum pulses. It uses discrete
swarm controls, simplified power handling and ideal timers. Aggregate combat approximates fleet losses
for training speed. Spatial combat models individual ships on a 16 ms timer before coincident production
ticks. Five seeded battle fixtures check results against the supplied JavaScript. Browser scheduling,
human input limits and whole-game equivalence remain unverified. See [credits and provenance](NOTICE.md).

## Inspect a model run

Use the seed from the fastest-finish table. For example, replay the robust forest's run on 91239
and count the actions by label. The trace verifies the recorded action count and final clock.

```sh
./alphaarena eval configs/paperclips_elite.toml --player "forest:$d/robust.json" \
  --seeds test --set seeds.test_start=91239 --set seeds.test_count=1 \
  --record-actions --json "$d/best.json"
cargo run --release -p aa-paperclips --example trace -- 91239 100 "$d/best.json"
```
