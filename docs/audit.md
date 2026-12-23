# Investigate a near-perfect result

A high win rate is a reason to inspect a run. It can reflect an easy task, a weak
opponent, a scoring error, a shortcut, hidden information, or a strong policy.
Native `eval` marks `near_perfect` in its JSON and prints a review note in
its human-readable summary at 99% outright wins or above.
Multiplayer panels also report `near_perfect_seats` with wins and games
for every qualifying seat, grouped by player count. The auditor recomputes
these as `review_seats`, including for old traces. A 50% average can mean
one player wins every game that starts in their favor. Small groups can
qualify after just one win, so check the denominator before interpreting a
flag. The [Skirmish investigation](results/skirmish-search.md#audit-every-sweep)
shows how to challenge a sweep against different optimal opponents.

The 99% review threshold is a reporting convention. Results on either side of it
can need review.

## Check the denominator and the recorded game

```bash
./alphaarena eval configs/skirmish.toml --player reference --opponent reference \
  --record-actions --seeds 128 --json runs/moves.json
python3 -m benchmarks.audit runs/moves.json --replay configs/skirmish.toml
```

Use a writable output directory. Without `--replay` the audit also accepts older
native evaluation JSON with per-game rows. It checks duplicate seeds, error counts,
roster sizes, seat scores, outright wins, totals and mean scores. It fails on
unfinished or errored games. Keep those in the attempted-game denominator when
reporting raw counts. A split pot is a score and does not count as an outright win.
The printed Wilson interval assumes independent Bernoulli games. For mirrored
openings use the blocked intervals in the [strength ladder](ladder.md).

With `--record-actions`, native JSON includes every legal action index taken by
every seat, in move order. These traces can be large. The verifier opens a new
simulator process using the supplied configuration, verifies the schema hash, resets each seed with the
recorded game settings, checks legal indices and deterministic reference decisions,
and applies all moves through the simulator protocol. Terminal step, scores for all
seats and outcome scalars of the measured player must agree. Use the original
simulator version and options. Custom or stochastic reference bots can require a
separate check of their randomness.

This independently checks the evaluation accounting against the same simulator.
It cannot establish that the rules are correct or that a particular neural network
chose the recorded actions. Run the frozen checkpoint again and compare the traces
to check provenance. Repeated initial observations can be legitimate. The number
of distinct public views is descriptive and cannot establish seed independence.

## Diagnose cutoffs

Native evaluation prints the count of errors and unfinished games alongside
the win count. The ordinary audit rejects these results. To investigate an
explicit decision limit, replay with the diagnostic option.

```bash
python3 -m benchmarks.audit runs/moves.json --replay configs/skirmish.toml --allow-cutoffs
```

The native JSON records the effective decision limit in `max_steps`.
The audit checks that each cutoff reached this limit when the field is
present. Older traces lack this information. This mode still rejects
simulator errors, incomplete action lists, illegal
moves and premature termination. It requires a nonterminal final position and
the native cutoff record with no terminal scores. Every attempt stays in the
denominator. The report lists cutoff seeds and the longest repeated sequence
of move labels at the end of each trace, searching periods up to 16 moves.
Labels include seat, action type, action ID and named slot targets. The count
is in decisions. A single move means no repeating suffix was detected.
Distinct public views help distinguish revisiting the same position from
repeating the same move while the game changes. Labels can merge two
differently upgraded cards or targets with the same name. Confirm the rule
interaction in the simulator before concluding a sequence can continue
forever. The [Deckbuilder audit](results/deckbuilder-audit.md) illustrates
both kinds of repetition.

### Find repetition in completed games

Add `--repetitions 33` to any replay to scan the whole game for runs of
at least 33 decisions. For example, a player can draw the same two cards
dozens of times and eventually choose to stop. Looking only at the last
moves misses this behavior.

```bash
python3 -m benchmarks.audit runs/moves.json --replay configs/deckbuilder.toml \
    --allow-cutoffs --repetitions 33
```

The output records the longest qualifying run per seed. The scan requires
at least two complete cycles, allows a partial final cycle and tests periods
of 1–16 decisions. Ties favor the shortest period and then the earliest
start. Decisions are numbered from 1. If available, `final_description`
shows the simulator's text after the last recorded move. Repetition alone
does not fail the audit. Forced waits, normal turn structure and effective
strategies can all repeat. The 33-decision example screens for more than
two cycles even at the longest period.

### Compare rules after a cutoff

To compare a frozen player's traces on two builds sharing the same schema,
replay each one under its original config. The output separates resolved,
new and persistent cutoffs and counts changes among completed games.
Use matching evaluation limits and the same policy weights. Keep the
simulator builds available separately, since a schema can be compatible
across rule changes.

```bash
python3 -m benchmarks.audit.compare runs/original.json runs/cap.json \
    --cutoff-replay configs/deckbuilder.toml target/turn-cap/deckbuilder.toml
```

## Check what the player learned

1. Freeze a checkpoint and record model hash, action selection mode, seat, game
   settings, available hints and opponent. A 1.000 in a table can be a scalar in
   game units. Check the raw win count first.
2. Inspect [seed boundaries](config.md) and rerun on unused validation seeds.
   Keep reserved test games for final scoring. Rotate seats and include a competent
   reference, then stress the same policy with harder settings.
3. Remove privileged inputs or alter only the suspected cue. Test whether actions
   change when hidden state changes with the public view fixed. Review both direct
   and search paths. A repeated win on fresh seeds can still exploit an information
   leak or a deterministic rule.
4. Inspect failures and repeated action patterns. Watch for timeouts, invalid moves,
   automatic passes and non-progressing loops. Repeat with independent training seeds
   before claiming a robust recipe.

[Solver](solve.md) audit panels retain action traces and flag selected players and baselines at
99% wins overall or within a seat. The [ladder](ladder.md) flags individual players and levels, and accepts
`--record-actions`. The [transfer report](transfer.md) flags each opponent and
training replica separately. The flag does not select or reject a policy.

## What the first audit found

- [Deckbuilder](results/deckbuilder-audit.md) had strong direct play, a separate
  pair of leaks in search, and two zero-cost card cycles.
- [Opponent checks](results/opponent-audit.md) showed how changing the opponent
  reversed the impression from a near-perfect Skirmish result.
- [Diagnostic checks](results/diagnostic-audit.md) isolated the public action
  history that permitted perfect recall.

## Test whether planning can distinguish secrets

```bash
./alphaarena eval configs/deckbuilder.toml --player reference --seeds 2048 \
  --set seeds.eval_start=5000 --set seeds.eval_count=2048 --json runs/public-views.json
python3 -m benchmarks.audit runs/public-views.json --worlds configs/deckbuilder.toml --draws 4
```

The probe resets each game and matches initial frames by public observation and
settings, independently of the simulator's search keys. For pairs with distinct
state keys, it compares observation keys and resamples the hidden state using
the same sampling seed on each side. Both views should stay fixed. Resampled
states should agree. A mismatch requests review and returns exit code 1. No
successful pairs means inconclusive. Identical state keys, refusal counts and
numbers of tested pairs are reported separately.

This tests initial states only. It assumes identical public starting frames
represent identical knowledge. Some games convey information during setup or
preserve private history across a reset. Inspect flagged pairs manually and add
game-specific tests of later decisions. Equal results on the sampled pairs
cannot exclude every leak.

[Further simulator checks](results/hidden-world-audit.md) cover later decisions
in Hextrade and Solitaire. They include a fix for a Solitaire observation key
that depended on unused storage after cards left the waste pile.

## Does a direct player act consistently?

Add `--public-actions` to a replay of a greedy model. This checks the measured
seat whenever at least two moves are available. The probe groups decisions
by a hash of the acting seat, public entities and legal actions, comparing
each later occurrence to the first in replay order. It also hashes the full
frame to identify cases in which private fields differ. It keeps a record
per distinct view, so memory use increases with the size of the evaluation.
The first ten disagreements include the seeds, decision numbers and action
indices. A disagreement requests review and exits with status 1.

```bash
python3 -m benchmarks.audit runs/model.json --replay configs/deckbuilder.toml \
    --public-actions --worlds configs/deckbuilder.toml
```

This test rejects sampling, retained history, repeat penalties, lookahead
and planning. Such players can reasonably take different actions on the
same frame. A clean result only covers observed matches. The probe cannot
detect a secret accidentally labelled public or a policy that changes
probabilities without changing the chosen move. A different action is a
reason to investigate the feature pipeline and numerical stability.
A lack of matched views with different private fields is inconclusive.

## Compare two evaluations

```bash
python3 -m benchmarks.audit.compare runs/cpu.json runs/gpu.json
```

Use the same frozen checkpoint path, inference settings, ordered seeds, seats
and opponents. The command checks both ledgers and returns changed rows and
win flips even when total wins agree. With `--record-actions` on both runs,
it also returns the first different step in each changed game, counting from
one. A missing trace comparison is reported as null. Match the checkpoint hash
separately if its file could have changed. Use [replay](#check-the-denominator-and-the-recorded-game)
to check the actions against the simulator.

## Compare independent training seeds

```bash
python3 -m benchmarks.audit.replicas runs/reference.json \
  runs/model-1.json runs/model-2.json runs/model-3.json --looks 2
```

Use a reference panel and final native model evaluations with their original
run directories available. The tool checks for clean runs, distinct training
seeds, matching recipes except for time caps, environment steps within 10%,
consistent assistance and identical validation games. It pairs each model
with the fixed reference on every opening. The interval accounts for variation
across training seeds and openings. Use `--looks` for the number of planned
comparisons, such as the two player counts in [Hextrade](results/hextrade-micro.md).
Three runs give limited information about training variance. Inspect the
individual results alongside the interval.

## Which public features does a frozen policy use?

For an explicit input ablation, record two greedy validation panels for
the same checkpoint. Disable one or more public hint groups in the second.
Use a solo game or fixed reference or random opponents. A learned opponent
could lose the same inputs and confound the comparison.

```bash
python3 -m benchmarks.audit.compare runs/full.json runs/no-threat.json --hint-change
```

The option permits changes to the enabled and disabled sets within the
same available hint groups. Other assistance must match, and search and
lookahead must be off. Ordinary comparisons still require identical
assistance. The output lists seeds that changed from wins to non-wins in
`lost_wins`, and the opposite in `gained_wins`. These count binary wins
regardless of how a game scores a tie. Input removal can change the policy's
decisions even on seeds where the final result agrees. To estimate how much
training can compensate, retrain with the group disabled and use a
[matched comparison](results/hextrade-size.md).
