# Native STS2 simulator for AlphaArena

Full runs support all five characters at ascensions 0–10. The default is Ironclad at
ascension 10. The training config samples `character` and `ascension` independently.
For a single evaluation use e.g. `--settings character=SILENT --settings ascension=0`.
Combat practice uses the saved character, deck and relics. The selected character
is the fallback when neither the spec nor the player snapshot names one.
The training process loads a Rust library directly. Only the differential tests need
the installed game and the .NET host.

The [AlphaDefect paper, section 4](https://arxiv.org/html/2611.31076v2#S4) describes
divergence on real Act 3 boss positions. The [vendored simulator](../../games/sts2/UPSTREAM.md) is based on the authors'
[public Rust engine](https://github.com/hmty-CHEN/AlphaDefect-Public/tree/51b6ccba61d181740a040be0d76874a8f72ad544/rust-engine),
which incorporates [Spire Mentor](https://github.com/tfriedel/spire-mentor). The pinned engine
targets v0.111.0. The local verification below used v0.111.1.

## Build and run

Run these commands from the AlphaArena checkout root on Linux with Rust 1.99+
and curl available. Build the AlphaArena CLI with `uv sync --locked` and
`.venv/bin/aa build` before the last two commands.

```bash
benchmarks/sts2/prepare.sh
cargo build --release --locked --manifest-path benchmarks/sts2/Cargo.toml
cargo test --release --locked --manifest-path benchmarks/sts2/Cargo.toml
python3 benchmarks/sts2/checks.py
target/release/alphaarena check benchmarks/speed/sts2.toml
target/release/alphaarena bench benchmarks/speed/sts2.toml --envs 8 --seconds 20
```

The [preparation script](prepare.sh) fetches four files from AlphaDefect at
`51b6ccb` into the ignored directory `runs/sts2-data`. It checks each SHA-256
before use. The vocabulary, automatic relic list and observation tables are
compile-time inputs. Only the tests use the boss exam. A warm cache works
offline. For a first offline setup, pass a local checkout as the script's
first argument or set `ALPHADEFECT_ROOT`.

Edit the [engine source](../../games/sts2/) directly. Cargo rebuilds changed
crates without rerunning setup. The optional simulator and its adapter use
standalone Cargo workspaces, so the root workspace builds without STS2 data.
See the [import and security notes](../../games/sts2/UPSTREAM.md) for the
source revisions, dependency checks and test limitations.

The 35 Rust tests include deterministic branches, all six boss orders, 128 randomized
training episodes, and exact intermediate and terminal states from regression fights.
The 14 Python checks cover data preparation, the probe, case generation, comparison and four
seeded Rust traces. Both run offline after preparation and a release build.

The [default training config](../speed/sts2.toml) uses four actors with eight
games each, immediate resets, grouped BF16 inputs, and overlapping collection
and training. See the [GPU benchmark](../speed/sts2.md) for a longer run. For
a small CPU smoke test with random initial weights, run

```bash
target/release/alphaarena train benchmarks/speed/sts2.toml \
  --run-dir "runs/sts2-rust-$(date +%s)" \
  --set train.device=cpu --set train.actor_device=cpu --set train.gpu_optimizer=false \
  --set train.gpu_loss=false --set train.overlap=false --set model.bf16=false \
  --set model.gpu_embeddings=false --set model.gpu_value=false \
  --set train.n_actors=1 --set train.envs_per_actor=2 --set train.total_updates=1 \
  --set train.steps_per_update=128 --set train.minibatch=64 \
  --set model.d_model=32 --set model.head_hidden=32 --set model.n_layers=1
```

For the long run over all ascensions, `train_loop.sh RUN_DIR` (from the repository
root) trains [train.toml](train.toml) and keeps it running. It takes the ascension
mix from `curriculum.py`, which reads the run's own win rates. The frontier is the
highest ascension won at least 20% of the time. Games are spread over it and every
harder ascension, most just above the frontier, and easier ascensions keep 4-5% each.
`RUN_DIR/curriculum.json` records when the frontier moved. The loop checks every 10 minutes and restarts the trainer from
its checkpoint when the mix changes. `python3 curriculum.py RUN_DIR --report` shows
the win rates and shares; `touch RUN_DIR/STOP` ends the loop.

The long-run recipe uses four logical actors in two processes. Each process
shares inference across two sets of 32 games. Keep `n_actors` even, or set
`train.pair_actors=false` to run one process per actor. The
[performance log](../../docs/performance-log.md) tracks throughput, memory
costs and rejected experiments across all three training comparisons.

For practice, set `AA_STS2_PRACTICE` to an absolute path to a training JSON file
and add `--set settings.train.mode=practice`. The file has the shape
`{"items":[{"spec":{...}}]}` with AlphaDefect combat specs. Each reset selects the
item by seed modulo item count and sets its seed to `AA{seed}`. Keep evaluation
snapshots separate. The simulator never loads an exam automatically.

A spec can contain a serialized `player_snapshot` string and `next_encounter`
for a second fight, or `prev_encounter` to start at the second boss. Winning the
first fight processes end-of-combat effects and carries the player, deck, potions,
relic counters and RNG forward directly. Losing ends practice. For diagnostics the
executable `benchmarks/sts2/target/release/aa-sts2 --probe` accepts JSON lines with
`{"op":"reset","spec":{...}}` for combat, `{"op":"reset","mode":"run","seed":"AA0"}`
for a run, and `{"op":"step","action":0}` to advance. It accepts up to 8 MiB per line, preserves the
spec seed, bypasses training loop limits and exposes private state. Use the normal
C ABI, `--stdio` or `--socket` for policies.

## Check against the installed game

Set `AA_STS2_ROOT` to the [format-28 pilot directory](../speed/sts2.md#run-the-net-reference).
Its .NET 9 host loads the installed game's managed assembly and replaces UI and
timing services for headless execution. On Linux the verifier reports the mapped
`sts2.dll` path, SHA-256, version and build commit on stderr. Use a host built for
the installed game version.

```bash
export AA_STS2_ROOT="$PWD/runs/sts2-pilot"
exam="runs/sts2-data/boss3_exam.json"
python3 benchmarks/sts2/verify.py
python3 benchmarks/sts2/verify.py --exam "$exam"
python3 benchmarks/sts2/verify.py --exam "$exam" --action-seed 42
python3 benchmarks/sts2/verify.py --exam "$exam" --action-seed 12345
python3 benchmarks/sts2/verify.py --exam "$exam" --suite regression
python3 benchmarks/sts2/verify.py --exam "$exam" --suite fresh
python3 benchmarks/sts2/verify.py --exam "$exam" --suite fresh --action-seed 777
python3 benchmarks/sts2/verify.py --exam "$exam" --suite stress
python3 benchmarks/sts2/verify.py --exam "$exam" --suite stress --action-seed 888
python3 benchmarks/sts2/verify.py --exam "$exam" --suite matrix
python3 benchmarks/sts2/verify.py --replays "$AA_STS2_ROOT/out/iron_plus/A10/replays"
python3 benchmarks/sts2/verify.py --replays "$AA_STS2_ROOT/out/iron/A10/replays"
python3 benchmarks/sts2/verify.py --runs 128 --action-seed 99
python3 benchmarks/sts2/verify.py --runs 128 --action-seed 314159
```

The default cases cover all six ordered boss pairs with deliberately high HP to
exercise the transition and both victories. The replay option replays local Ironclad
A10 pilot runs to the map before the first Act 3 boss, takes a player snapshot and
starts both simulators in practice mode. The `--runs` option instead starts Ironclad
at Neow with run seeds `AA0` through `AA(N-1)`. The simulator automatically takes
the pilot's listed relics and keeps optional relics such as Petrified Toad selectable.

The default policy chooses legal action zero. An explicit `--action-seed` overrides
the suite policy and samples uniformly from all legal actions, using the supplied
number plus the original case index.

| Suite | Cases derived from the pinned 175 snapshots |
|---|---|
| `regression` | The seven original fresh and stress failures |
| `fresh` | One new combat seed per snapshot |
| `stress` | The first six snapshots for each ordered pair with 600 current and maximum HP |
| `matrix` | Six new seeds per snapshot for original order, reversed order, second boss only, two high-HP orders and a 1 HP start |

The matrix prefers a random playable card or potion when possible on reversed
and second-boss starts. It chooses action zero in the other variants. To replay
the four last failing cases, add `--case 645 --case 775 --case 997 --case 1000`
to the matrix command. To split work across processes, use `--shards 7 --shard N`
with N from 0 through 6. Both options preserve case indices and action seeds.

Use `--openings-only` to check just the resets. A mismatch prints the case, first
differing step and values as JSON. A difference, empty suite, host error or
reaching the 2,000-position limit produces a nonzero exit. Change the limit
with `--max-steps`.

### Local results on v0.111.1, build cc1f9462

| Cases | Complete matching traces | Positions including terminal states |
|---|---:|---:|
| Controlled boss pairs | 6 / 6 | 513 |
| Published Defect boss exam, action zero | 175 / 175 | 11,566 |
| Same exam, random actions with seeds 42 and 12345 | 350 / 350 | 9,327 |
| Fresh combat seeds, action zero and random actions with seed 777 | 350 / 350 | 15,938 |
| 600 HP, action zero and random actions with seed 888 | 72 / 72 | 9,288 |
| Six variations per snapshot | 1,050 / 1,050 | 87,822 |
| Local Ironclad snapshots from both pilot directories | 21 / 21 | 1,071 |
| Ironclad runs from Neow, action seeds 99 and 314159 | 256 / 256 | 11,636 |
| **Total** | **2,280 / 2,280** | **147,161** |

The separate seven-case regression run repeats inputs from the fresh and stress
suites and is excluded from the total. These traces share starting snapshots.
All 256 runs from Neow ended in defeat. The controlled pairs guarantee victories
in both orders for every matchup. Random legal actions give limited coverage
of late-game maps, shops and events.

The unmodified public engine matched 102 of the 175 action-zero Defect traces
using the normalized state and ordered choices. It rejected the initial nine zero-orb
Ironclad snapshots and stopped each controlled pair after one boss. The patched
engine also passed the header and form checks. A matching loss counts as a match.
The action-zero Defect policy reached the second boss 50 times and won four pairs.
These are local regression tests using the published exam and pilot data. They
do not reproduce the authors' original evaluation or measure playing strength.

A separate single-threaded comparison of the public `sts2-core` and `sts2-content` unit tests
found the same 96 failures on the pinned source and the patched source, with
5,263 passing and three ignored in each. The public checkout omits `sts2_mcts`.
The import excludes the two tests that require it. The vendored unit suites
reproduced the same 96 failures by name.
These counts are separate from the adapter tests above.

### Campaign regressions

Four seeded [training-path tests](tests/regressions.rs) cover differences found
while timing batches of eight and twelve games. They check calculated block in
the Self Help Book selection, physical slot order after Entropic Brew, the damage
on a Strike upgraded by Molten Egg, and Cauldron rewards before returning to the
shop. The expected values came from the installed game. After these fixes, nine
seeded batches matched the saved .NET checksums for action counts, chosen indices
and finished game indices across 103,800 timed decisions per backend. This checks
the workload separately from the normalized state comparison above.

Run these four regressions offline with
`cargo test --release --locked --manifest-path benchmarks/sts2/Cargo.toml --test regressions campaign_`.

### What is covered

The verifier uses the [imported comparison helpers](normalization.py) for HP, block, energy,
powers, orbs, ordered card piles, attack intents, choices and outcomes. It also
checks potion slots including gaps, action order, shared headers, boss IDs and stage, bosses
remaining, and Test Subject's live forms. Each live position must encode as a
valid AlphaArena training frame. Fixes include snapshot counters, enemy
and player trigger order, nested attacks, hand and orb limits, and victory during
turn-start effects.

The comparison excludes exact move names, non-attack intent labels, complete relic
and RNG internals, and most numerical policy previews. The Rust projection has
its own schema `sts2_rust/0.111-aa2` with 26 public and two critic-only token
features plus eight action previews. Format 28 has 22 public features and 14
previews. Use fresh weights with this backend. The format-28 Python configuration
remains available. The run comparison checks normalized out-of-combat choices
and player state. It does not establish exhaustive campaign parity or cover newer
game versions.

### Parity checks, automatic fixes and the dashboard

`parity_loop.sh RUN_DIR PARITY_DIR [HOURS] [AUTOFIX_DIR]` runs `parity.py` on a schedule: it records games
with the run's latest checkpoint across all five characters at every ascension (by default,
30 greedy and 30 sampled games per character per level), replays them on the real game with `verify.py`
(every game that reached Act 3 or won, plus a sample of the rest), and writes a summary per cycle.
With an `AUTOFIX_DIR` it then runs `autofix.py`, which starts one headless agent per kind of difference in
its own worktree and cherry-picks a fix onto the current branch only if it builds, passes the adapter
tests, fixes its game and leaves no other game of the cycle newly different; rejected fixes stay on their
`autofix/...` branch. `dashboard.py RUN_DIR --parity PARITY_DIR --autofix AUTOFIX_DIR` serves one page
with the run's progress and all of the above.

### Reading the live dashboard

Run `python3 benchmarks/sts2/dashboard.py RUN_DIR --parity PARITY_DIR --autofix AUTOFIX_DIR`
and open `http://127.0.0.1:8377/`. The last two flags are optional. The server reads the run
and serves its own HTML plus `/data.json`. A visible page checks for changes every 15 seconds.
It never loads a checkpoint or starts a GPU job.

- **Overview** shows the last 1,000 updates by ascension and character, with the history of
  each over the run. Select a level to highlight it among the others. The curriculum makes
  its decisions on its own 500-update window.
- **Learning** plots full 100-update windows against updates or cumulative fresh decisions.
  The headline figures use a rolling 100 updates. Losses, entropy, approximate KL, clip
  fraction and gradient norm weight each update by accepted minibatches. Speed divides total
  fresh steps by total update time, including pauses inside updates. The latest learning rate
  is the last logged setting. Discarded steps and skipped minibatches are separate counts.
- **Generalization** shows optional, dated offline evaluations. The matched games chart
  compares familiar and unseen seeds with identical character and ascension. The teacher
  transfer chart measures student error on familiar and held-out teacher positions. Check
  the held-out curve alongside the gap. A small gap also occurs when both scores are poor.
- **Parity** retains replay coverage, mismatches, automatic fixes and the last 12 cycles.

The matched-games study of the long run refreshes without help. `generalization.py`
plays a fixed panel of 512 game pairs, greedily, with the untrained model, updates 500
and 1000 and then every 2,000th checkpoint, and rewrites that study in
`RUN_DIR/diagnostics.json`. Every checkpoint is played on the simulator copy in the study
directory; delete the directory to start again on the current build. It needs NumPy:

```sh
systemd-run --user --unit=sts2-generalization --collect --same-dir -p Restart=on-failure \
  -E PATH="$PWD/.venv/bin:$PATH" PYTHON_WITH_NUMPY benchmarks/sts2/generalization.py \
  runs/sts2-train/v3 runs/sts2-train/generalization
```

For any other diagnostic refresh, run the exporter with NumPy installed. Supply the directory of
paired `vNNNNNN.json` game panels from the STS2 seen-start probe and/or the JSONL log from
the teacher-transfer probe. Each study needs initialization and at least one complete later
snapshot. The exporter validates matching cohorts and atomically replaces the previous
aggregate only if all inputs pass. List every study you want to keep on each refresh.

```sh
python3 benchmarks/speed/sts2_diagnostics.py \
  --seen 'Long run' runs/bench/seen-v3 \
  --transfer 'Teacher positions' runs/transfer/strong.log \
  --output RUN_DIR/diagnostics.json
```

The dashboard reads the new aggregate on its next refresh. Raw game records and checkpoint
paths stay in the offline workspace. Omit the diagnostic file for live training metrics alone.
