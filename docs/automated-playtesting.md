# Automated playtesting

Build once from the repository root. Each example expects a fresh output directory.

```sh
uv run aa build
uv run alphaarena playtest configs/auction.toml --budget 5m --out runs/auction
cat runs/auction/playtest.md
```

For an [adapter](simulator-onboarding.md) of your own, the short form is
`uv run alphaarena playtest my_game.toml --budget 8h`. It writes to `runs/playtest`.
Use the evaluation command in the report to play the exported checkpoint. For a multiplayer
game, add `--opponent reference` or a path to a compatible independent checkpoint.

## Reading the evidence

1. The [solver](solve.md) profiles the simulator, compares recipes, confirms finalists from independent
   seeds, exports a checkpoint and audits fresh validation games. Its flags also work with `playtest`.
   For a small smoke test try `--games 8 --updates 2 --strategies none --replicas 2`. Use larger panels
   and longer training for strength claims.
2. Inspect `decision.md` for selection, `solve.md` for strength and baselines, and `playtest.md` for
   failures, reproducers and rule effects. The JSON counterparts retain complete tables. A collapse
   alert requires a low score of 0.10 or less and a spread of at least 0.50 across completed replicas.
   Failed jobs count toward failure rates. An evaluator cutoff counts as a non-win and remains marked
   separately from a terminal loss. A simulator error invalidates the evaluation.
3. `inspection.json` gives move counts per seat, opportunities at non-forced choices, every first
   move and result, repeated suffixes, exact state recurrences where supported and privacy findings.
   A repeated move can be rational. A strategy taken on 90% of opportunities may simply be good play.
   Review the traces and the opposing lineup before interpreting an alert as a defect.
4. The default eight branches take the first eligible policy choice on each of the first eight
   audit openings, move to the next legal index and continue with the same policies. Adjust with
   `--branches N`. A separate retrospective panel tries changing the first non-forced hero move in
   repeated cutoff suffixes. It measures possible rescues with hindsight. Selection for the first
   panel never uses the outcome.
5. `rules.json` lists changes tried, failures, matched opening and seat results, length, strategy
   frequencies, replacement concentrations and comparisons after retraining. The training manifests
   record which model, assistance and seeds each player used. A passed screen is a hypothesis for a
   designer to test.

The budget meters elapsed job seconds, including simulator processes, training, evaluation and the
inspection and design subprocesses. It excludes installation, builds and outer report formatting.
The solver can spend up to 62% of the budget, or 85% with `--rules off`. Remaining time covers
inspection and rule trials. `ledger.jsonl` and per-job logs include failures. Inner ledgers detail
work already charged to the parent. Avoid adding them a second time. Use `--resume` with the same
inputs and a larger budget after interruption. An incomplete solve writes `incomplete.json`. Later
interruptions appear in the playtest report. Receipts protect completed artifacts against changes.

The command needs three disjoint validation panels of `--games` openings each. A fourth panel is
required for rule confirmation. Configure a sufficiently large validation pool. Test seeds remain
reserved. For games using related deals, preserve entire groups when setting panel sizes.

## Reproduce and vary a move

```sh
uv run python -m benchmarks.audit.reproduce runs/auction/replay/traces.json configs/auction.toml
uv run python -m benchmarks.audit.branches configs/dice.toml --player reference \
    --start 100 --games 12 --out runs/branches
```

Specify `--games 1 --step N --action A` to force a **zero-based** global decision and legal-list
index. Use an opening on which the player has a choice at that step. For multiplayer add
`--opponent SPEC`. Supply the original simulator `--set` overrides explicitly when verifying.
The verifier replays both complete action lists from their seeds, checks the branch prefix,
acting seat, public fields, legal menu, termination, scores and scalars. It never executes the
command stored in the trace. The recorded charge includes the alternative panel. The baseline
cost is in the control run or original audit.

For the Deckbuilder experiment and reproduction commands see [results](results/playtesting.md).
The native evaluator accepts `--intervene FILE` with a plan such as
`{"mode":"branch","branches":{"12":{"step":0,"action":1}}}`.
All other decisions still use the running policy. Deckbuilder v2 also accepts
`{"mode":"one-fight","turns":5}` and `{"mode":"permanent","turn":10}`.

## Privacy and hidden worlds

```sh
uv run python -m benchmarks.audit runs/auction/audit/selected.json \
    --worlds configs/auction.toml --pairs games/lab/auction-pairs.json --draws 4
```

The audit matches opening and later public frames from recorded play. A caller can also designate
pairs known to be equivalent, which catches changes to the legal menu or public view itself.
[The auction fixture](../games/lab/auction-pairs.json) changes a sealed bid before the opponent
commits, then separately checks a permitted reveal. A reveal flag allows divergence at the supplied
prefix. Always include the pre-reveal pair too. For equal views, compare reference moves, observation
keys and complete sampled states under the same sampling seed. Check sampled frames and menus against
the original. No successful matched redraws means inconclusive. A clean probe covers only the
tested positions. Randomized reference moves may need manual review.

## Defect controls and rule search

```sh
uv run python -m benchmarks.defects --replicas 10 --out runs/defects.json
printf '%s\n' '[{"refund":4},{"cost":3},{"cost":3,"refund":4}]' > runs/patches.json
uv run alphaarena playtest configs/dice.toml --budget 5m --out runs/design \
    --rules runs/patches.json --target-score 0.6 --adapt-updates 12
```

The synthetic benchmark shuffles eight sites and randomizes the move or opening. The detector gets
a public query function and a seed. A separate scorer knows the planted card, resource loop, seat
bias, dominant move, useless ability, privacy leak, stalled progress or unwinnable deal. Each has
a clean paired control. The report separates time and queries to discovery from replay and repair.
A known inverse is available only at the correctly diagnosed site, kind and location. The tiny
agents use empirical returns or regret matching where learning is needed. Repair success here
measures localization and a known repair. Real-game change generation uses the separate rule search.

`--rules auto` explores neighboring declared integer, float and categorical settings and pairs of
mechanics. It skips player count, curriculum lessons and list-valued evaluation settings. Use
`--max-changes` to limit the automatic proposals (default 6). A JSON file specifies an explicit list
of patches for other experiments. Keep player count fixed. The automatic score to minimize is

```text
seat score range + fraction cut off + 0.25 × highest eligible selection frequency
    + absolute distance to desired score, when --target-score is supplied
```

Seat range is zero for shared outcomes. Frequencies require at least four opportunities and at least
half as many opportunities as games. Concentrated moves reach 90%, neglected moves at most 5%.
The leading patch plus every other improvement without a new concentration are frozen in
`rules/frozen.json` before using the fourth panel. The same boards rotate through every seat.
Unchanged players, ordinary bots and paired independent retraining runs play both rules.
Multiplayer challengers train against the corresponding adapted player. Success requires a reduction
during screening, on unchanged players and on every adapted pair, with no new concentration, no
increase in confirmation cutoffs and no ordinary-player score loss above five percentage points.
The reported paired score interval accounts for training seeds, boards and the number of candidates.
The screen itself is exploratory. A different design goal may need a different metric.

## Human sessions

```sh
uv run python -m benchmarks.human runs/design --candidate 0 --participant study-code
uv run python -m benchmarks.human runs/design --candidate 0
```

Explain the rules to a consenting participant first. Use a distinct pseudonymous code for each
person, reusing it for their additional pairs. Run sessions one at a time. The CLI displays named
public fields and legal moves, with reference partners or opponents when supported. It alternates
condition order and repeats the same board and seat for each pair. It asks for an enjoyment rating
from 1 to 5 and a comment after each game. A repeated board can teach a player about the second
condition. Counterbalancing reduces this bias. Settings visible in the game may reveal the condition.
Keep the local records private. The summary averages paired changes per participant and counts ties
and preferences. Without participants there is no estimate of enjoyment.

## Training experiments

Use a new output directory for each trial. Native trial budgets are job seconds, with
`--budget 3600` by default. Inspect `report.json`, `ledger.jsonl`, the individual evaluation
files and any failed runs. Do not select on the confirmation results.

```sh
uv run python -m benchmarks.trials population configs/dungeon.toml \
    --rounds 2 --updates 12 --games 32 --replicas 3 --out runs/partners
uv run python -m benchmarks.trials curriculum configs/deckbuilder.toml \
    --updates 60 --games 64 --replicas 3 --out runs/curriculum
uv run python -m benchmarks.iteration configs/pushbox.toml --out runs/search \
    --steps 32768 --rounds 2 --replicas 3 --ablate --select corrections \
    --candidate-games 20 --labels 96
uv run python -m benchmarks.trials size configs/auction.toml --out runs/size \
    --steps 8192 --seconds 10 --quality 0.4 --latency 10 --replicas 3 --historical
```

- **Population.** Keep past champions, train counters to the current champion, increase entropy
  for a diversity arm, specialize against random players and train a learner on the hard pool.
  Development results against the counter choose the next champion. A separate self-play model
  and any additional `--opponent PATH` entries stay out of training and selection. Compare with
  the initial generalist on every seat and on mixed tables, preserving boards across rotations.
  In cooperative games these are partner tests. Inspect `crossed` for separate standard errors
  across boards and training seeds. The roster and raw rotated tables are saved per replica.
- **Curriculum.** Six stages cover an encounter, a randomized deck, early drafting, resource
  management, a complete run withholding two cards and full play with unfamiliar starter cards.
  The direct arm trains on the last condition throughout. Both play stock and unfamiliar-card
  panels. Unequal actual experience beyond 10% suppresses the verdict. Check wall cost too.
- **Selective search.** Options are `all`, `uncertainty`, `mistakes` and `corrections`. The last
  samples by uncertainty and only imitates a planner that changes the move. Search calls that
  agree are still charged. The reduced PPO arm deducts each round's search and demonstration
  steps. Inspect the job logs and generation costs for wall time, queries and simulator work.
  Increase the collection budget if no corrections are found. See [benchmarks](benchmarks.md).
- **Hardware and size.** Run `hardware` alone for the game profile, GPU numerical check and
  local CPU, mixed and GPU pilots. The `size` study includes these pilots, then compares
  width × layers of 32×1, 48×2, 96×3 and 128×4. `--historical` adds a micro network with 16
  history slots. Separate step and time targets are per training job. Check actual steps,
  elapsed seconds, peak memory, parameters, failures and p95 batch-one latency. Selection
  prefers the smallest candidate with every replicate meeting both score and latency (ms)
  targets. No qualifying model means no selection. Use `--set train.device=cpu` and similar
  overrides to pin hardware. A quick throughput pilot is machine and workload specific.

## Shared weights, memory and inference

These experiments use an optional NumPy policy with shared projections on hashed public
entity, action, field and slot features. Its checkpoints are `.npz` files for this harness.
The native PPO player uses `.aa` checkpoints. The experiments learn from legal reference moves
and record that assistance. They require a public reference bot and configured seed ranges.

```sh
uv run --extra research python -m benchmarks.intelligence memory configs/auction.toml \
    --examples 64 --epochs 4 --games 48 --out runs/memory
uv run --extra research python -m benchmarks.intelligence transfer configs/expedition.toml \
    --source configs/dice.toml configs/dungeon.toml configs/draft.toml \
    --examples 80 --epochs 4 --games 96 --shots 8 --replicas 5 \
    --change '{"difficulty":3}' --out runs/transfer
uv run --extra research python -m benchmarks.intelligence eval configs/expedition.toml \
    --checkpoint runs/transfer/seed-73/unfamiliar-pretrained.npz --out runs/new-eval
uv run --extra research python -m benchmarks.intelligence performance configs/dice.toml \
    --examples 48 --games 64 --out runs/inference
```

Memory modes cover a stateless baseline, the last four observations, recurrence, an exponential
summary of learned features, a learned embedding of the most frequent rival bid, a Dirichlet
predictive distribution and an auxiliary bid prediction loss. Compare resets every game with
continuation against the same opponent. A third condition trains on groups of up to four consecutive
encounters. Compare Brier scores only on revealed bids. A lower score indicates better predictions.

Transfer pretrains on pooled procedural source episodes. Each fresh and pretrained pair sees
identical target examples, training order, epochs and boards. `--shots` counts **games**. The
report counts actual labels separately. For a rule shift both arms first train on the base task.
Positive forgetting is a loss on a source game after adaptation. The multi-seed summary includes
paired score differences and the count of negative transfers. Pretraining costs are separate.

The performance experiment trains two policies serially and concurrently and checks their weights
for equality. It then compares packed and padded projections on requests from both policies. The mixed path casts projections to float16 and returns to float32 for
aggregation and softmax. Check maximum error, greedy agreement and the paired score vectors.
A second test runs both jobs together on live games and verifies all results against sequential
play. Cache entries are local to one model, version, observation, memory and evaluation settings.
These CPU research measurements do not imply native GPU speedups.

## Register a blind evaluation

```sh
key=$(uv run python -m benchmarks.transfer.blind freeze runs/registration \
    --games unseen --seconds 120 --steps 16384 --replicas 3 --panel 96)
uv run python -m benchmarks.transfer.blind run runs/registration \
    --key "$key" --adapter unseen=configs/supply.toml
```

For a genuinely blind run, keep the registration key before obtaining the adapter and have
an independent party supply a previously unseen game. The example uses a repository game to
exercise the procedure. Freeze fixes the native binary, procedure, game IDs, budgets, training
seeds and overrides. The run consumes the registration once, records missing games, retains
failed replicas and reports costs, assistance and model hashes. Check the resolved adapter
configuration for game-specific settings and inputs before interpreting the result.

## Regression checks

```sh
uv run --locked --extra research aa -j 3 test
uv run --locked aa test-learning
uv run --locked aa test-gpu
```

The last suite needs a supported local accelerator. The workspace Rust tests include the
experimental adapters. Python tests exercise evidence integrity, midgame reveals, cutoff
accounting, memory gradients, caching and policy equivalence. See [pilot results](results/playtesting.md)
for sample sizes and limitations.
