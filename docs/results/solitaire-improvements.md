# Solitaire follow-up, 16 December 2026

This follows the [independent training audit](solitaire-audit.md). The baseline is the v791
EMA checkpoint from revision 715400e. All results here use the corrected king hint and new
code. No run used the reserved test deals. Draw 3 and Draw 1 share deal seeds where indicated
and should be interpreted separately. A paired margin is 1.96 times the sample standard
deviation of per-deal win differences divided by the square root of the number of deals.
These are approximate 95% intervals over deals. They exclude training randomness and
variation across alternative search seeds.

## Findings in order of practical impact

1. **Search was the largest improvement in play.** The eight-world rollout player won 36/100
   Draw 3 deals on seeds 75000–75099 against 16/100 for the checkpoint. The separate confirmation
   on 76000–76499 was 169/500 (33.8%) versus 77/500 (15.4%). Search gained 112 wins and lost
   20 for a difference of +18.4 ±4.2 percentage points. On the same deals the reference bot
   won 78/500. Search gained 112 wins and lost 21 against it (+18.2 ±4.2 points).
   This is a standalone search policy
   with considerably more computation per move. It uses the reference bot, random exploration
   and public progress tie-breakers. The network does not receive the search decisions during
   training. Do not attribute this gain to PPO or compare the players as equal-cost inference.
2. **Proofs remove substantial idle play.** On 77000–77999 the frozen checkpoint won 175/1000.
   Of 825 losses, 744 hit inactivity. Replaying the same moves with early termination proved 398 of
   those 744 losses (53.5%) and saved 22,220 of 109,486 decisions (20.3%) without cutting off
   a win. This measures saved steps. Actual throughput also depends on the cost of checking
   each position. The remaining 346 idle losses are unresolved. The proof gives no estimate
   of how many of those are winnable.
3. **Single-pass interventions were much smaller.** On 79000–79499 greedy won 86/500.
   A logit penalty of 10 per repeat gained two wins and lost none (+0.4 ±0.55 points).
   Temperature-one sampling gained 12 and lost 10 (+0.4 ±1.84 points). Each uses the same
   frozen checkpoint and CPU inference. Keep greedy EMA as an explicit reference.
4. **The seven reproduced defects have regression tests.** The king hint now recognizes
   empty columns. PPO rejects dropout and clips the appropriate log-ratio branch before
   exponentiating. The unbounded adverse branch still skips a nonfinite update. Packed
   normalization handles very negative finite logits and sampling centers logits before
   adding noise. Shaping uses local sums and accumulates repeated component keys.
   None of these tests establishes that a defect explains the win-rate gap.

### Draw 1 follow-up

On 500 fresh Draw 1 deals (86500–86999), the reference bot won 249 (49.8%), v791 greedy EMA
won 267 (53.4%) and eight-world search won 294 (58.8%). Search gained 68 wins and lost 41
relative to the network, a difference of +5.4 ±4.1 percentage points. The proof preserved all
wins and saved 5,579 of 64,202 checkpoint decisions. To reproduce, use the 500-game search
command below with `--draw 1 --seed-start 86500`. The reference comparison uses
`uv run alphaarena eval configs/solitaire.toml --player reference --settings draw=1 --set seeds.eval_start=86500 --seeds 500`.

### Local decisions versus full games

On the initial 100 deals, every tenth non-forced checkpoint decision was analyzed.
The search choice differed at 466 of 950 positions. On 16 separate holdout worlds per
position with shared continuation noise, search alone won 101 pairs and the model alone
won 74. On the actual deals with a reference continuation, the corresponding counts were
9 and 2. These are correlated positions along the checkpoint's own games. They cannot
be counted as independent deals or used to predict the effect of replacing the policy
for a full game. The actual hidden deal is used for post-hoc diagnostics only.

## Training comparisons

Each continuation starts from the same v791 weights and EMA with Adam reset, next training
seed 196832, 120 PPO updates on Draw 3 only, 16,384 fresh decisions per update, bf16,
two asynchronous actors with 128 environments each. New feature weights start at zero.
The greedy EMA evaluation uses 2,000 games per draw mode on seeds 70000–71999 with standard
termination. There is one training run per recipe. Scheduling can change training data.

- **Control** keeps the original inputs, terminal foundation bonus and discount.
- **Public** adds stock accessibility, peak foundation count and a bounded record of past choices.
- **Combined** also enables proof-based termination during training, sets gamma to one, replaces
  the terminal foundation bonus with a potential of −0.005 times face-down cards and decays the
  entropy coefficient linearly from 0.02 to 0.005 over updates 792–911. Potential is zero at
  terminal states, so every complete episode gets the same additional 0.105 return from its
  initial 21 hidden tableau cards. Individual step rewards and critic targets change.
  This tests the package and cannot separate its ingredients.

| Recipe | Draw 3 wins | Gained / lost | Difference in points | Draw 1 wins | Gained / lost | Difference in points |
|---|---:|---:|---:|---:|---:|---:|
| Control | 356 | — | — | 1050 | — | — |
| Public | 359 | 31 / 28 | +0.15 ±0.75 | 1051 | 21 / 20 | +0.05 ±0.63 |
| Combined | 373 | 34 / 17 | +0.85 ±0.70 | 1056 | 26 / 20 | +0.30 ±0.67 |

Control, public and combined completed 16,463, 16,447 and 19,770 new games in 241, 245
and 239 seconds respectively. Each collected about 1.97 million decisions. There were no
simulator errors, cutoffs, stale steps or skipped minibatches. The combined branch completed
20.1% more games than control at this budget. Machine load varied and the experiment changed
several settings, so time differences cannot be attributed to a single change.

**The Draw 3 gain did not replicate.** After observing the initial result, we evaluated the
same control and combined checkpoints on 4,000 further paired deals (82000–85999).
Control won 686 (17.15%) and combined won 682 (17.05%). Combined gained 56 and lost 60,
a difference of −0.10 ±0.53 points. Keep the optional inputs and training recipe off by
default. The evidence supports more games per training budget and a stronger standalone
search policy. There is no demonstrated improvement to greedy model play.

## Verification

The CPU suite passed 394 tests with six skips. The separate device and optimizer suite passed
11 with the ROCm variable-length attention test skipped. Rust passed 47 with two ignored.
The simulator checked 27,710 frames on 128 games with memory and early termination enabled,
including parity between buffer, JSON and binary encodings.

## Reproduction

Run from the repository root. Choose a fresh output directory per branch. The baseline checkpoint
is local and excluded from version control. The script creates a copy without optimizer state.

```bash
uv sync --reinstall-package aa-solitaire
cargo test -p aa-solitaire
uv run alphaarena check configs/solitaire.toml --games 128 --seed 78000 \
  --set settings.train.memory=1 --set settings.train.dead_position_detection=1
cargo build --release -p aa-solitaire --bin solitaire-search
ck=runs/m3-20261216-110518/solitaire/checkpoints/latest.pt
uv run python games/solitaire/tools/search.py "$ck" --device cpu --draw 3 --games 100 \
  --seed-start 75000 --worlds 8 --holdout-worlds 16 --stride 10 --play-search
uv run python games/solitaire/tools/search.py "$ck" --device cpu --draw 3 --games 500 \
  --seed-start 76000 --worlds 8 --play-search --skip-counterfactuals
uv run python games/solitaire/tools/search.py "$ck" --device cpu --draw 3 --games 1000 \
  --seed-start 77000 --skip-counterfactuals
for arm in control public combined; do
  bash games/solitaire/tools/ablate.sh "$ck" "runs/replay/$arm" "$arm"
done
uv run alphaarena eval configs/solitaire.toml --player runs/replay/control --settings draw=3 \
  --set seeds.eval_start=82000 --seeds 4000 --envs 256 --csv runs/replay/control/confirm.csv
uv run alphaarena eval configs/solitaire.toml --player runs/replay/combined --settings draw=3 \
  --set seeds.eval_start=82000 --seeds 4000 --envs 256 --csv runs/replay/combined/confirm.csv \
  --set 'hints.disable_groups=[]' --set settings.eval.memory=1
```

For isolated follow-ups use `stock`, `history` or `entropy` against `control`. Compare `proof`
and `potential` separately against the undiscounted `win` branch. The script accepts
`UPDATES`, `GAMES` and `FIRST_SEED`. Use a new validation range for a new hypothesis.
For longer traces use `train.segment_steps=64` with `train.gae_lambda=0.99`. The earlier
paired test found no clear benefit. A larger transformer requires training from scratch
with matched training seeds and budgets. Existing `model.d_model`, `model.n_layers` and
`model.n_heads` settings allow this without a new model format. No recurrent model or
search distillation was tested. The [game guide](../../games/solitaire/README.md) explains
the information boundary, feature switches and search policy.
