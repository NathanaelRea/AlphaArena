# Relay Skirmish under perfect play

On **all 2,400 standard layouts** the first player can force a win within
eight turns, against every legal defense. A near-perfect first-seat score is
therefore possible. Which moves a particular network gets right requires
a separate [trace check](#find-the-first-costly-action).

## Full-game outcomes

Each row covers the same layouts with the standard opening and one scoring rule.
First and second count forced wins. Draw means either player can guarantee
at least a draw but neither can guarantee a win. First-seat score awards half
a point for a draw. These are exhaustive results for the implemented game.

| Scoring | First | Second | Draw | First-seat score |
|---|---:|---:|---:|---:|
| standard | 2,400 | 0 | 0 | 100.0% |
| grounded | 1,740 | 0 | 660 | 86.25% |
| fresh_brace | 1,602 | 448 | 350 | 74.04% |
| contested | 1,716 | 380 | 304 | 77.83% |
| circuit | 504 | 904 | 992 | 41.67% |
| channel | 72 | 1,696 | 632 | 16.17% |
| exposed | 1,386 | 734 | 280 | 63.58% |
| arrival | 16 | 612 | 1,772 | 37.58% |

Circuit came closest to equal scores on this panel. It still gives the
second pilot 400 more winning layouts than the first. Under arrival scoring
almost three quarters of layouts are draws. Even fresh brace, which removed
all forced wins through seven turns, gives the first pilot 1,602 winning
layouts by the end.

A score near 50% can hide layouts which are individually decided at setup.
A high draw rate can also depress the gap. Inspect both columns of forced
wins and compare the [retraining study](skirmish-adaptation.md) before
choosing a rule. Optimal strategies can be beyond the reach of a network
or human player.

## How the proof works

The [solver](../../games/skirmish/src/solver.rs) asks whether a particular
pilot can force victory by a given action number. At that pilot's turn one
successful continuation suffices. At the opponent's turn every legal
continuation must succeed. Terminal positions use the game's own ranking,
including points and HP at the action limit. At a shorter horizon, live
positions remain unresolved. A short search can also stop when even
scoring every turn or dealing three damage every turn falls short.

The table indexes both pilots' cells, energy, brace status, HP, points and
the absolute action count. Walls, cover, scoring rule and deadline remain
fixed for each search. Separate bits store results for each attacking seat.
The table uses about 198 MiB of address space per active search. Move menus
are precomputed from the simulator for the two cell positions and whether
the acting pilot has enough energy to dash or burst. Ordering changes which
branch is explored first. Every transition uses the simulator's own rules.

The solver reproduces the [independent shorter search](skirmish-adaptation.md)
on standard boards at 14 actions, with 2,160 first wins, zero second wins and
240 unresolved. All 240 become first wins by action 15. Searching to action
32 confirms all 2,400. Unit tests also compare 256 late-game cases against
unpruned minimax using ordinary game steps. Both checks share the simulator
implementation, so defects in the game rules can affect both.

## Reproduce

From the repository root, build the engine and Skirmish examples. The layout
utility finds one representative seed per distinct frame. It checks the expected
count of five starts × four wall pairs × 120 cover arrangements. Seeds are
identifiers for the finite board set, and do not constitute an independent
generalization test.

```bash
uv run --locked aa build
cargo test --locked -p aa-skirmish --lib solver::
cargo test --locked -p aa-skirmish --example regret
cargo build --release --locked -p aa-skirmish --examples
mkdir -p runs/solved
python3 -m benchmarks.rules.layouts configs/skirmish.toml \
  --out runs/solved/layouts.json --start 10000
for rule in standard grounded exposed channel circuit fresh_brace contested arrival; do
  target/release/examples/exact "{\"scoring\":\"$rule\"}" 32 runs/solved/layouts.json \
    > "runs/solved/$rule.jsonl"
done
for deadline in 14 15; do
  target/release/examples/exact '{}' "$deadline" runs/solved/layouts.json \
    > "runs/solved/standard-$deadline.jsonl"
done
```

The example accepts a JSON settings object, an absolute action deadline
and a JSON array of unique layout seeds. It writes one JSON object per
layout and reports counts in first, second, draw-or-unresolved order on
stderr. Add `--line` to include legal action indices for one optimal
continuation. Where all moves lose it uses the first legal move. A line
demonstrates play against one reply sequence. The branching search is what
establishes the guarantee.

## Find the first costly action

```bash
./alphaarena eval configs/skirmish.toml --player reference --opponent reference \
  --seeds 8 --record-actions --json runs/solved/sample.json
jq -c '.games_detail[]' runs/solved/sample.json | target/release/examples/regret \
  > runs/solved/decisions.jsonl
jq '{seed, first_drop: ([.steps[] | select(.alternative != null)] | first)}' \
  runs/solved/decisions.jsonl
```

The [trace tool](../../games/skirmish/examples/regret.rs) requires complete
games with seed, settings and actions. It checks legality, completion and
any recorded step count and scores. Each action has a before and after
value from the acting player's perspective, assuming perfect play thereafter.
Values are 1 for a win, 0.5 for a draw and 0 for a loss. A drop provides
an alternative index retaining the earlier value. An already lost position
has no further value to lose. The opponent can still make a mistake and
restore the player's chances. A drop measures vulnerability to optimal
punishment, even when the actual opponent misses it. In the example above,
on seed 2 the reply bot's first drop changes a forced win to a loss. It
chooses legal index 4 where index 5 preserves a win.

Both examples include `expanded`, the number of uncached position and
attacking-seat queries where search inspected a successor. The trace tool
shares a table across decisions in one game. Expansions exclude terminal
positions, menu construction and cache hits. One expansion can inspect
multiple successors, so it is distinct from a simulator step count.
