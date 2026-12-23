# Sample one checkpoint per game

`python3 -m benchmarks.mixture` compares a single final policy to a uniform
draw from a run's saved policies. A private draw selects the checkpoint once
at the start. The selected model controls the measured seat for the entire
game, sampling its legal moves at temperature one with EMA weights. The
opponent receives no checkpoint index. In a multi-turn game it might infer
the chosen strategy from play.

This is an offline evaluation driver for the native engine. It groups seeds
by model, runs a native `eval` per nonempty group and rejoins games in seed
order. It does not average weights, vote among legal moves or switch models
mid-game. It uses a full run archive, so measure storage and model-loading
costs separately before considering interactive deployment.

## Run and verify

Run in the repository root after building AlphaArena. Use a finished training
run with at least two versioned checkpoints, no training errors, skipped
updates or truncations, and a fresh output directory.

```bash
args=(configs/hextrade.toml runs/audit/hex-micro --games 1200 --start 71000
      --draw-seed 4500 --opponent reference --last 5 --out runs/mixture-demo)
python3 -m benchmarks.mixture "${args[@]}"
python3 -m benchmarks.mixture "${args[@]}" --verify
```

Multiplayer games require `--opponent reference` or `--opponent random`. Omit
this flag in single-player games. Seats rotate by seed. The seed range must
fit before the reserved test and training ranges. The driver accepts contiguous
panels only. Chess and Skirmish need even starts and complete opening pairs.
Native JSON calls these panels `custom` because each subgroup uses a seed list.
Both arms disable exact lookahead and repeat penalties. The remaining settings,
including history and hints, come from the supplied config.

Omit `--last` to include every available versioned checkpoint or use a positive
count to select the newest N. Checkpoint frequency determines the population,
so two saved models can receive equal weight despite unequal training time.
Plan this choice before inspecting evaluation scores.

- `plan.json` freezes the ordered checkpoint paths, versions, hashes, config,
  engine digest, game seeds and index chosen per game before evaluation.
  Each draw uses the first 64 bits of SHA-256 over a versioned domain,
  independent draw key, zero-based game index and retry counter. Rejection
  sampling avoids modulo bias. Changing simulator seeds leaves assignments
  unchanged. Never use simulator outcomes to choose the draw key.
- `final.json` and `member-*.json` retain the native traces. A missing member
  file is normal for a checkpoint drawn zero times. The raw `seeds` label may
  name a temporary list. The plan and per-game rows retain the actual seeds.
  The [auditor](audit.md) checks every legal move, terminal result and
  deterministic reference decision. Whenever both arms use the final
  checkpoint their full game rows must agree.
- `report.json` compares scores on paired games, including scores by seat,
  win counts and flags at 99% outright wins. Its interval reflects one run
  on the supplied games under these draws. A zero standard error yields
  an inconclusive decision. Use `--verify` with the original arguments to
  regenerate the assignment and rerun every native batch. It checks exact
  per-game reproduction, including model moves, and never overwrites results.
  Retain the same simulator and engine builds.

To combine runs, first verify each one, then run
`python3 -m benchmarks.mixture.replicas RUN1 RUN2 RUN3 --looks 2`.
The reader checks the saved reports against individual games, distinct
training seeds, comparable step counts, the same recipe except for time
limits, common evaluation design and consecutive archived update schedules.
It accepts different numbers of checkpoints when all are used and the
stopping update differs. The [paired analysis](validation.md) accounts for
training variation and shared boards. Use the number of planned comparisons
for `--looks`.

## Mist Run against an exact best response

In [Mist Run](commitment.md) every role makes a single decision. A uniform draw
among checkpoints followed by action sampling gives exactly the mean of the
checkpoint distributions. A best response knows that distribution but cannot
see the actual draw. The script computes both arms' best replies separately
from model probabilities before running the games.

```bash
python3 -m benchmarks.mixture.mist runs/mist/replication --out runs/mixture-mist
python3 -m benchmarks.mixture.mist runs/mist/replication --out runs/mixture-mist --verify
```

The native engine samples each policy against its standard reference.
A second simulator pass replaces only the opponent's move with the
precomputed best reply. It replays the original alongside the intervention
and verifies byte-identical inputs before each decision and exact original
terminal scores. Reusing the actor's sampled move is valid here because
no role sees the other's commitment and each acts only once. This method
cannot substitute a new opponent into arbitrary multi-turn traces.

| Deployment | Exact expected score | Observed score | Inspector | Courier |
|---|---:|---:|---:|---:|
| Final sampled policy | 41.35% | 41.54% | 6.56% | 76.52% |
| Uniform mixture | 48.00% | 48.03% | 12.18% | 83.89% |

The 16 training runs used seeds 9100–9115 and their 15 saved checkpoints
each. Every run played both strategies on seeds 20000–28191. Draw keys
were 100000 plus the training seed. The mixture improved in all 16 runs.
Its observed gain was 6.49 percentage points (approximate paired 95%
interval +4.02 to +8.97). Adjacent seeds contribute one trial of each role
before computing the interval. The best response changed in at least one
role for 14 of the runs. These are the same training runs as the earlier
analytical replication, so this checks implementation and finite sampling.

In the native games against the equilibrium reference, the corresponding
scores were 50.02% and 50.10%. Exact theory predicts 50% for both policies.
The difference of 0.08 points would have hidden the improvement against
targeted replies. All 262,144 native games and the separate interventions
reproduced under `--verify`. The simulation and replay implementations
share the same game rules.

## Three-player Hextrade

Use the [three trained CPU runs](results/hextrade-micro.md), naming their
directories `runs/hex-replication/2000` through `2002`. This comparison
rotates one measured seat among two reference bots on seeds 71000–72199.
We tested the entire archive and the last five saved checkpoints against
the same final sampled player on the same boards.

```bash
for last in 0 5; do
    folders=()
    for seed in 2000 2001 2002; do
        out="runs/hex-mixture-$seed-$last"
        folders+=("$out")
        args=(configs/hextrade.toml "runs/hex-replication/$seed" --start 71000
              --games 1200 --draw-seed 4500 --last "$last" --opponent reference --out "$out")
        python3 -m benchmarks.mixture "${args[@]}"
        python3 -m benchmarks.mixture "${args[@]}" --verify
    done
    python3 -m benchmarks.mixture.replicas "${folders[@]}" --looks 2
done
```

The draw seed is shared between training runs, pairing checkpoint ranks
within each archive size. Unlike Mist Run this measures a fixed opponent,
without an exact best response. Each comparison has an approximate 97.5%
interval to account for the two planned archive sizes. Only three independent
training seeds inform variation across runs.

| Deployed policy | Seed 2000 | Seed 2001 | Seed 2002 | Mean | Paired change from final |
|---|---:|---:|---:|---:|---:|
| Final sampled | 52.92% | 52.00% | 49.33% | 51.42% | — |
| All 24 snapshots | 38.67% | 40.75% | 36.58% | 38.67% | −12.75 points (−16.38 to −9.12) |
| Newest five | 50.33% | 53.00% | 49.17% | 50.83% | −0.58 points (−7.13 to +5.96) |

All six comparisons reproduced move for move under verification. The
14,400 evaluation rows included 1,892,267 actions. Each control panel
was repeated once for the two archive sizes, so those rows contribute
no additional independent information.

The full archive included policies from early in training, when play was
weak. Every run lost score with that mixture. The newest five gave an
inconclusive comparison. Keep final sampled play as the baseline for this
matchup. Test checkpoint mixtures against a named opponent or a best response
before adopting them. The two games answer different questions about
opponent adaptation.
