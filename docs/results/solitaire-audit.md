# Solitaire training audit, 16 December 2026

The [follow-up experiments](solitaire-improvements.md) cover the fixes and new experiments.
The expected failures below refer to the original revision.

The baseline is revision 715400e and the v791 checkpoint in
`runs/m3-20261216-110518/solitaire`. The original run used 12,975,808 decisions in
95,780 games. Its summary records no stale steps, skipped updates, simulator errors or cut-off games.
Inactivity is a simulator loss with a terminal reward, distinct from a trainer timeout.

## Independent checks

Run from the repository root with the experiment flags unset.

```bash
OMP_NUM_THREADS=1 MKL_NUM_THREADS=1 uv run pytest -q tests/test_audit_*.py tests/test_train_{rollout,actor,learner,selfplay}.py tests/test_solitaire.py tests/test_model_{batch,net}.py -rx
```

The original code and rebuilt Rust extension produced 89 passes and seven expected failures.
Use `--runxfail` on the audit tests to surface the failures directly. The checks cover the following.

* **Policy and optimizer.** Compare ragged legal actions to individual PyTorch categorical distributions, including forced moves and empty segments. Verify sampled frequencies, temperature, selected log probabilities, entropy and gradients. Compare a real learner update with fixed logits, identity inputs, independent hand-selected clipping branches, MSE, gradient clipping and a known SGD step. Check fresh-only advantage normalization separately. This isolates the objective from Adam and the encoder.
* **Returns.** Compare backward GAE with an explicit mixture of multi-step returns, including empty, cut and terminal segments. Follow actual multiplayer actors across cuts into the update buffer. Verify next-seat value and frame alignment, potential shaping, terminal scores, timeouts and stale-step filtering. Discounting uses each seat's decisions. At a segment cut the bootstrap value continues the return estimate, but no later TD residual propagates back through that cut.
* **Encoding.** Compare dense simulator rows with packed references and singleton forwards. Swap card and action order while remapping references. Permute hidden ranks and suits at fixed public observations. The critic changes and the logits are identical. The default train and eval modes agree at fixed weights. The simulator check separately passed 13,713 frames over 64 games. These checks sample states and cannot prove absence of all leakage.
* **GPU spot check.** On the original raw weights, 128 Draw 3 opening boards (50000–50127), compare packed log probabilities against separate float64 log-softmax calls. Maximum absolute error was 3.01e-6 in FP32 and 1.92e-6 with bf16 autocast. Maximum absolute deviation of the greedy-action likelihood ratio from one across eval and train mode was 1.85e-6 and zero respectively. Both backward passes produced finite gradients. This checks matching weights on the same batch, not actor lag or every GPU kernel.

## Confirmed defects

Ranked by likely relevance to the baseline. None has been shown to account for the large Draw 3 gap.

1. The public `exposes_playable` hint misses a known king that could move to an empty tableau. Draw 3 seed 100073 reproduces this after 17 reference actions. The legal move itself exists. Correct the hint and retest against a matched old-encoding branch.
2. Nonzero dropout creates a same-weight policy mismatch because actors use eval mode and the learner uses training mode. The test uses 0.5. The baseline uses zero. Guard against enabling dropout until collection and update agree.
3. A log ratio of +100 can overflow before clipping. Even a clipped positive-advantage sample with a finite theoretical objective can spoil the gradient and skip the minibatch. Guard the clipped branch before exponentiation and explicitly handle genuinely unbounded cases.
4. Gumbel sampling loses randomness at a common logit offset of 1e8. The finite maximum floor also breaks normalization at -1e31. Center before adding noise and use actual segment maxima. These are two separate stress failures. Observed opening logits ranged from about -1.16 to 60.9.
5. Batch-wide prefix summation loses a unit field following a 1e20 field in an unrelated frame. Use local reductions. Solitaire uses bounded scalar shaping, so this path was inactive.
6. Repeated terms for the same shaping key overwrite component metrics while rewards sum all contributions. Accumulate by key. The baseline uses one term.

## Learning risks and interpretation

1. **Earlier irreversible choices and inaccessible stock.** The feed-forward policy sees remembered cards, order, piles and a current-pass accessibility hint. It lacks explicit access changes on the next pass and a record of failed choices. The historical maximum foundation count and previous action are implicit only through some effects on progress and legal actions. The same board can have different histories. A public next-pass feature is worth testing after the hint correction. Never use the current exact-snapshot rollout hints as a fair hidden-card baseline. Simulated continuations can depend on the actual unseen deal.
2. **Credit and objective.** Default gamma 0.997 gives a reward 75 steps away a multiplier of 0.798. Lambda 0.95 gives a TD residual 31 steps away a multiplier of about 0.186, and segments cap direct traces at 32 decisions, often fewer. The critic must carry value across boundaries. The 0.005 per foundation card is paid only at termination. It changes preferences among losses and can reward losing sooner with the same number of foundation cards. It supplies no immediate feedback for unlocking the stock. Measure win-only and potential shaping independently before adding further rewards.
3. **Inactivity and exploration.** The simulator closes the stock after two unproductive passes and ends play after 75 consecutive idle decisions or 300 total decisions. These rules restrict possible play. Repetitions alone do not establish that a winning continuation exists. Compare progress reachability before extending limits. Separate greedy EMA evaluation from sampled raw actor play. A high critic explained variance alone does not certify good policy decisions.
4. **Capacity.** A three-layer width-128 transformer can relate public cards within a frame. Without recurrence it cannot distinguish histories omitted by the simulator. A single short continuation is weak evidence about model size. Compare multiple independent training seeds before promoting any architecture.

## Paired validation

The initial screen used seeds starting at zero. For confirmation we used previously unused validation seeds 40000–42999 for Draw 3 and 40000–41999 for Draw 1. Each comparison used identical deals within a mode and one greedy EMA policy per arm, 256 environments per batch. Modes share seeds, so they are reported separately. The reserved final test range was untouched. Intervals below are approximate 95% paired intervals on win differences, calculated as 1.96 times the sample standard deviation of per-deal differences divided by the square root of the number of deals. They describe deal uncertainty only. We have one training run per arm and no multiplicity correction.

The baseline won 485/3000 and 1058/2000 respectively. The fresh deal replays used only visible card IDs and pile descriptors to identify a board. This key ignores turn, pass counters and legal undo restrictions. A repeated layout does not necessarily mean an identical game state.

* **Inactivity.** Of 2515 Draw 3 losses, 2326 ended at the idle limit. Of 942 Draw 1 losses, 931 did. Every idle ending had a repeated layout during its final 75 decisions. The share of decisions in those windows revisiting an earlier layout was 81.1% and 77.5%. No decision in those windows offered an action the simulator marked as immediate progress. This relies on the progress field and does not rule out a multi-move escape. Those windows alone account for 174450 Draw 3 decisions, giving a reason to investigate wasted training effort separately from win rate.
* **Repeat penalty.** Subtract 10 from an action logit per previous selection of that action on the same visible layout, using type and slots as action identity. No extra simulator calls or hidden information. Same frozen v791 weights. Draw 3 gained 21 wins and lost 2, a net +0.63 percentage points (±0.31). Draw 1 gained 16 and lost 2, +0.70 points (±0.41). The repeated-decision rates fell to 62.6% and 53.2%. This is a small inference-time intervention, not a learned policy improvement.
* **King correction.** Changing only the false-negative hint on a draw that exposes a remembered king when a tableau pile is empty flipped 1 loss to a win and 4 wins to losses on Draw 3, and 1 loss to a win on Draw 1. This tests sensitivity of frozen weights, not the effect of retraining with corrected inputs.

All continuations started at v791, trained on Draw 3 only with bf16, 16384 steps per update for 120 updates, fixed training start and config except as described. Actor scheduling is asynchronous. The baseline was trained in FP32 on both modes. Therefore comparisons to v791 cannot isolate specialization from extra training and precision. The EMA decay is 0.99, so about 30% of the starting EMA remains after 120 updates.

* **Continuation.** The unchanged training recipe with the above overrides won 478 and 1041 games, changes of -0.23 (±0.55) and -0.85 (±0.69) points versus v791. No evidence of a Draw 3 gain.
* **Action attention.** Adding a zero-initialized residual head that attends to entities and competing actions reset Adam. A matched Adam-reset-only control won 472 and 1038 games. The experimental head won 474 and 1049, differences of +0.07 (±0.51) and +0.55 (±0.67) points. No convincing gain. The untrained stock-access prototype was excluded from all arms.
* **Longer traces.** Lambda 0.99 and segment length 64 versus the regular continuation changed Draw 3 by 0.00 points (30 wins gained and 30 lost, ±0.51) and Draw 1 by +0.05 points (29 gained and 28 lost, ±0.74). We tested the pair together. Extending both did not rescue this checkpoint in 120 updates. The longer run discarded 405 stale steps out of about two million new decisions.
* **Collection versus evaluation.** On the same 3000 Draw 3 deals with v791, raw greedy won 455, EMA greedy 485, raw sampling 514 and EMA sampling 517. EMA sampling versus EMA greedy gained 77 wins and lost 45 (+1.07 points ±0.72). Sampling is stochastic and changes the benchmark. The raw sampled replay spent 172500 of 356500 decisions (48.4%) in the final 75 moves of 2300 idle endings, compared with 52.3% for greedy EMA. Draw 1 raw sampled spent 24.1% in such tails. These are proxies for collection at a fixed checkpoint, not measurements across all of training. Automatically discarding those tails could bias returns. First check for a provable dead end, and preserve the time and terminal reward semantics if compressing any transitions.

### Local reproduction

The scratch directory `runs/spikes-d3/` contains the CSVs, traces, training commands, audit scripts and reversible prototype patches. It is ignored by git. The original model code is restored. The relational checkpoint requires the saved relational patch and `AA_POLICY_RELATIONAL=1`. The stock patch was tested for leakage only. The training script starts from the locally saved v791 checkpoint and writes new run directories. Use unused names for replications. The commands below rerun the frozen policy comparisons without training.

```bash
r=runs/spikes-d3
ck=runs/m3-20261216-110518/solitaire
mkdir -p "$r/replay-base" "$r/replay-revisit"
uv run python "$r/audit.py" "$ck" "$r/replay-base" 0
uv run python "$r/audit.py" "$ck" "$r/replay-revisit" 10
uv run python "$r/paired.py" replay-base
uv run python "$r/gpu.py"
```

The paired script matches seeds within a draw mode and prints mode, arm, wins, total, gains, losses, change in percentage points and interval half-width. Only compare rows with the same seed set.

## Independent confirmation of the combined policy

A second validation block used 60000–62999 for Draw 3 and 60000–61999 for Draw 1. All arms used v791 EMA. Sampling used temperature one, independent NumPy Gumbel noise keyed by deal and a fixed salt, and the same noise sequence for both sampling variants. The combined policy applies the repeat penalty before sampling. There was one play per deal per arm. This experiment tests a deployment choice, not a training change.

| Mode | Greedy | Sample | Sample + penalty | Sample vs greedy, points | Combined vs sample, points |
|---|---:|---:|---:|---:|---:|
| Draw 3 | 527/3000 | 574/3000 | 575/3000 | +1.57 ±0.77 | +0.03 ±0.15 |
| Draw 1 | 1063/2000 | 1068/2000 | 1069/2000 | +0.25 ±0.83 | +0.05 ±0.10 |

Sampling improved Draw 3 again. There is no persuasive incremental benefit from combining the two interventions, or a clear Draw 1 sampling gain. Keep greedy EMA as the reported benchmark. Use sampling as a secondary diagnostic. The first training priority is measuring how many idle tails are provably dead versus escapable and how often consequential choices arise before the stall. A larger network is not justified by these trials.

To repeat, use the same shell variables as above and create three empty output directories. Run `uv run python "$r/combine.py" "$ck" OUTPUT PENALTY MODE` with parameters `0 greedy`, `0 sample` and `10 sample` respectively. The local result directories are named `confirm-greedy`, `confirm-sample` and `confirm-both`.
