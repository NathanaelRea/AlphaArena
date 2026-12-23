# What can AlphaArena learn about a game?

See [automated playtesting](automated-playtesting.md) for the end-to-end `playtest` command,
counterfactuals, paired rule trials, populations, hardware selection and transfer studies.


The long-term goal is a playtest a designer can act on. Supply a simulator and a
compute budget. Get a playable agent, its measured strengths and weaknesses,
a reproducible example of an exploit if one was found, and evidence about whether
a proposed rule change helps after the players adapt.

An agent can expose a problem well before it beats every opponent. A weak agent's
failure to find a problem provides little assurance that the rules are balanced.

## When a result looks too good

Start with the [audit](audit.md) and follow the failure back to a game
a designer can replay. Three examples show why a win-rate threshold alone
cannot tell us what to fix.

- **Difficulty and training stability.** One [Deckbuilder policy](results/deckbuilder-training.md)
  won 1,984 of 2,000 easy games and 1,215 on the hardest difficulty. A
  different training seed for the same network won none. Report the spread
  across training runs as well as the best checkpoint.
- **Starting advantage.** In [Relay Skirmish](results/skirmish-search.md)
  a policy won all 1,024 games from the first seat against itself, then
  missed forced wins against other opponents. Even an aggregate close to
  50% can hide entire groups of one-sided openings.
- **Opponent quality.** Three [Hextrade players](results/hexleague.md)
  averaged 47.5% in four-player games against ordinary bots. Against
  copies of an independently trained opponent on the same boards, that
  fell to 25.4%. Include both tables when describing strength.

A useful finding can be rare. Two [card loops](results/deckbuilder-rules.md)
stalled 13 of 32,000 games in a confirmation test. An experimental limit
finished all 13 without changing the other 31,987 recorded games. That
result held for win outcomes across [32 more trained players](results/deckbuilder-rules.md#stress-test-with-32-more-policies).
One earlier win changed its moves. The player voluntarily stopped after
58 consecutive Sidesteps under the original rules. Human playtests can
now check whether the limit also interrupts combinations people enjoy.

Check every proposed intervention on games that already go well.
A [reference bot takeover](results/deckbuilder-rules.md#could-a-different-player-save-those-fights)
could win 32 of 76 turn-limit losses when allowed to pick its starting
turn in hindsight. Switching whenever a fight reached turn 10 cost
2,579 wins across the full 64,000-game panel.

## What fits

| Game characteristic | Fit and test |
|---|---|
| Sequential turns, explicit legal moves, fast seeded resets | Natural fit for the [simulator protocol](protocol.md). Check determinism and throughput before training. |
| Short, fully observed puzzles or board games | Compare with exact or near-exact play. [Pushbox](pushbox.md) controls minimum solution length and separately counts irreversible mistakes. |
| Stochastic cards, dice and hidden hands | Train from acting-seat observations. Validate hidden-world sampling and the information available to each reference bot before using [search](planning.md). |
| Trading and multiplayer interaction | Rotate seats and change opponent lineups. [Matchups](matchups.md) tests whether an apparent advantage depends on a particular opponent. The [Hextrade league](results/hexleague.md) replaces one player while holding the other seats fixed. |
| Delayed consequences, sparse wins or a cue seen many moves ago | Start with the [learning diagnostics](diagnostics.md). Distinguish missing information from a policy that sees the cue but rarely earns feedback. |
| High branching factors or many entities | Measure inference latency and realized decisions per second. Compare smaller networks and shorter candidate lists only when the latter preserve all legal choices. |
| Simultaneous choices or real-time play | The native interface has one decision maker at a time. A simultaneous turn needs a faithful hidden commitment and joint resolution. Continuous controls require a separate action representation or a justified discretization. |
| Human enjoyment, diplomacy, bluffing or negotiation | Match outcomes measure the specified scoring rules. Human playtests are still needed for enjoyment and social behavior. A high score against one policy gives no equilibrium guarantee. |

## A practical decision process

1. Check the [adapter](simulator-onboarding.md), seed partitions and observation
   privacy. Compare random and reference play. If their scores overlap, seek a
   stronger anchor or an exact metric before interpreting normalized gains.
2. Run a [budgeted solve](solve.md). Inspect the selected policy on the audit
   games. Check seat effects and whether it used demonstrations, shaping, hints,
   privileged training features or reference opponents.
3. If the policy struggles, change one factor that could explain the failure.
   If no training episodes win, try a shorter task or an explicitly assisted track.
   If a critical event has fallen out of view, adjust memory. If tougher opponents
   exploit the policy, hold training steps fixed and vary the opponent pool.
4. Choose model size by comparing immediate neighbors at equal environment steps
   and equal training time. The [scaling tool](scaling.md) reports actual parameters
   and scores. Prefer a smaller network if its independently measured quality is
   sufficient for the intended use and it meets the decision latency budget.
   Width squared times depth only chooses candidates. Confirm any change across
   training seeds. Larger models cannot recover observations that never reach them.
5. Look for repeatable failures on several [difficulty levels](ladder.md). Freeze
   hypotheses before opening fresh validation data. Test an intervention first with
   fixed policies using [paired rule evaluation](rules.md), then retrain both sides
   on each ruleset to check adaptation. Measure any tradeoff in game length,
   draws, other seats and strategies. The [Hextrade experiment](balance.md)
   supplies a known exploit and a negative control. The [Skirmish study](results/skirmish-adaptation.md)
   tests four proposed changes against exhaustive search and retrained policies.
   The [follow-up](results/skirmish-search.md) checks all 56 rule combinations and
   shows why it matters to break down scores by starting position.
6. Where possible, replay a mistake against an independent standard of strength.
   [Skirmish](results/skirmish-learning.md) measures the value lost on each move.
   [Mist Run](mixture.md) measures how much a best response can exploit predictable
   choices. Both provide information a random opponent can miss.

## When to extend the suite

Keep the [17-game suite](transfer.md) as a set of different failure modes. Add a
game when it isolates an unanswered question and has a repeatable baseline. [Mist Run](commitment.md) adds a separate simultaneous hidden commitment test
with an exact equilibrium. Remaining gaps include long-horizon opponent modeling
and cooperative play with unfamiliar partners. For each, specify the information
boundary, a deliberately failing player, a strong comparison, a difficulty control
and a held-out evaluation before using it to tune the learner.

The strongest generalization test is prospective. Freeze the recipe and compute
allocation on development games, then evaluate an adapter nobody used to build
the recipe. Report all missing games, costs, assistance and negative results.
The existing transfer harness trains separate weights for each game. Sharing a
successful training procedure across games is a different claim from transferring
one trained network to a new game.

See the [initial controls](results/strength-pilot.md) and
[larger experiments](results/generalization-v1.md).
