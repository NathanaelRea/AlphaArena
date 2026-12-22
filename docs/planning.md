# Planning: search players and teachers

A planner chooses an action by searching ahead in the simulator. AlphaArena has three: `rollout`,
`beam` and `mcts`. All three

- search **sampled worlds**, never the real hidden state (section 1);
- share one budget: worlds, simulator steps, seconds, depth (section 3);
- continue games with the same continuation policy: the reference bot, random play or a checkpoint;
- can be used as a player (`eval --player`) and as a teacher (`docs/teachers.md`).

```
uv run alphaarena eval configs/solitaire.toml --player rollout
uv run alphaarena eval configs/solitaire.toml --player mcts:random --set plan.worlds=16
uv run alphaarena eval configs/toy.toml --player beam:runs/toy --set plan.sim_steps=300
```

A player name is `KIND` or `KIND:CONTINUATION`. `KIND` is `rollout`, `beam` or `mcts`.
`CONTINUATION` is `reference` (the simulator's scripted bot; the default when the simulator has one),
`random` (uniform over legal actions; the default otherwise) or the path of a checkpoint or run
directory (its greedy policy). The same names work for `--opponent` and in `league --players`.

## 1. Fairness: what a planner may see

A planner acts for the seat that is to play and may use only what that seat knows. The simulator's
snapshot holds more: the face-down cards, the order of the draw pile, the other players' hands. Rolling
out from that snapshot would let the search read the future, and its results would say nothing about
play under real rules.

So every search starts by asking the simulator for worlds the acting seat cannot tell from the real
one (`sample_hidden`, `docs/protocol.md` section 5.4). Each world keeps everything the seat has seen
and replaces the rest, including future chance, from a seed the planner picks.

- **No `sample_hidden`, no planner.** Building a planner for a simulator without the capability fails
  with `planner rollout refuses GAME: without the sample_hidden capability every rollout would replay
  the true hidden state`. There is no silent fallback to the real snapshot.
- **Declined samples.** A simulator may decline to sample a state. That world is skipped and counted
  (`cost.declined`). If no world could be sampled the search has no result: a player plays the
  continuation policy's move (counted in `fallbacks`), a teacher abstains (`"abstained": true`, no
  label). The real state is not searched instead.
- **Other seats** in a sampled world are played by the continuation policy, each from its own frame.
- **Checkpoint continuations** see sampled frames only. Planning refuses configurations in which the
  checkpoint would need exact-snapshot lookahead hints or `history.enabled`.
- **Capabilities.** Each planner works only where the simulator supports what it needs:

| Planner | Needs | Uses when present |
|---|---|---|
| `rollout` | `snapshot_restore`, `sample_hidden` | `terminal_proof`, `heuristic_value`, `reference_bot` |
| `mcts` | `snapshot_restore`, `sample_hidden`, `observation_key` | `state_key`, `terminal_proof`, `heuristic_value`, `reference_bot` |
| `beam` | `snapshot_restore`, `sample_hidden`, `heuristic_value` | `state_key`, `terminal_proof`, `reference_bot` |

A missing requirement is an error when the planner is built, naming the capability.

### The exact-deal diagnostic

`plan.diagnostic_true_deal = true` builds a planner that searches the true hidden state. It exists to
measure how much hidden knowledge is worth (the gap between it and the fair planner). It cannot play
and cannot teach: `act` and `teach` raise, only `Planner.diagnose` works, and its report is marked
`"diagnostic": "true hidden state: not a fair estimate"`. `describe()` reports `"fair": false`.

## 2. The planners

**`rollout`.** For each sampled world, every legal action is played and the game is continued by the
continuation policy. All actions meet the same worlds, and within a world the same continuation
randomness (common random numbers), so two actions differ only by the action itself. The value of an
action is its mean score over the worlds. The visit distribution is the share of worlds in which the
action was best (ties split).

**`mcts`.** Information-set tree search. A node is what the seat to play knows (`observation_key`),
not one hidden world, so worlds that look the same to that seat share statistics. Selection is PUCT
(`plan.c_puct`) with priors from the continuation policy (a checkpoint's policy; half the weight on
the reference bot's move; or uniform). Each node belongs to the seat to play there and is updated with
that seat's score, so opponents in the tree play for themselves. A new node is evaluated by a
continuation rollout, or by the simulator's estimate with `plan.leaf = "value"`. Terminal states give
exact scores, proofs (`terminal_proof`) end a path early, and a state met twice on one path (a loop,
by `state_key`) is evaluated instead of followed. The visit distribution is the root's visit counts.

*Worlds in `mcts`.* `plan.worlds` is the number of sampled worlds, exactly as for `rollout`. The
search runs `plan.worlds × (number of legal actions)` iterations and visits the worlds in turn, so
each world is searched once per legal action: the same number of evaluations a rollout planner makes.
`cost.worlds` counts sampled worlds, `cost.evaluations` counts iterations. Chance inside a world is
fixed when the world is sampled; averaging over chance comes from the number of worlds.

**`beam`.** In each world, the planning seat's next decisions are expanded level by level
(`plan.depth` levels, 4 when depth is 0), other seats answering with the continuation policy. Lines
are scored for the planning seat by `heuristic_value` (final scores and proofs when the line is
decided), and the best `plan.beam_width` lines survive each level. Lines that reach the same state
from the same first move are merged. An action's value is its best line at the deepest level reached,
averaged over worlds.

**Ties** between actions go to the continuation policy's own move, so a planner that learns nothing
plays like its continuation policy.

**Forced moves.** A decision with one legal action is not searched: no world, no step,
`"forced": true`, visits `[1.0]`.

## 3. Limits and cost

| Key (`[plan]`) | Default | Meaning |
|---|---|---|
| `worlds` | `8` | Sampled worlds per decision. |
| `holdout_worlds` | `0` | Extra worlds for the holdout check of a teacher label (section 4). |
| `depth` | `0` | Decisions played after the first action before a rollout ends in an estimate; levels for `beam`. `0`: to the end of the game (`eval.max_steps`). |
| `sim_steps` | `0` | Hard cap on simulator steps per decision. `0`: none. |
| `seconds` | `0.0` | Time limit per decision. `0`: none. |
| `beam_width` | `4` | Lines kept per level (`beam`). |
| `c_puct` | `1.5` | Exploration constant (`mcts`). |
| `leaf` | `"rollout"` | `mcts` leaf evaluation: `"rollout"` or `"value"`. |
| `proof_every` | `8` | Ask for a terminal proof every N rollout steps (`0`: never). |
| `diagnostic_true_deal` | `false` | Section 1. |

Set them in the config or with `--set plan.worlds=16`.

**The step cap is hard.** With `plan.sim_steps = N`, no decision of any planner takes more than `N`
simulator steps (`step_many` calls for one env). Sampling, snapshots, proofs and estimates are not
steps. When the cap would cut a search short, the truncation is fair to the actions being compared:

- `rollout`: a world is started only if every action can still take its step. Inside a world the
  actions share the steps that are left equally; a rollout that uses up its share stops and its state
  is valued by an estimate (below). So with a small cap the planner compares all actions on fewer
  worlds and shallower rollouts, never some actions on more evidence than others.
- `mcts`: every root action is tried once before any is tried twice, and those first tries share the
  remaining steps equally. An iteration that reaches the cap is valued where it stands.
- `beam`: a level is expanded for every line or not at all. If the cap falls inside a level, that level
  is dropped and the world counts with the levels before it; a world whose first level is incomplete
  is discarded.
- If the cap is too small to look at every legal action once (fewer steps than actions), there is no
  result: the player falls back to the continuation policy's move, the teacher abstains.

**Estimates.** A rollout that stops before the end of the game (depth, step cap, time) is valued by a
terminal proof if the simulator has one, else by `heuristic_value`, else as an even result (`0.5`, or
`1/players`). All three use only what the seat to play knows. `cost.cutoffs` counts them.

**Time.** `plan.seconds` is checked between worlds and inside rollouts. A search always finishes its
first look at every action, with rollouts cut to one step once the time is up, so a time limit alone
never leaves a planner without a result. Time limits make results depend on the machine; use
`sim_steps` for reproducible comparisons.

**Cost** is reported per decision in a label (`"cost": {"worlds", "evaluations", "declined",
"sim_steps", "cutoffs", "seconds"}`) and in total by `Planner.stats()` (`decisions`, `forced`,
`fallbacks`, `worlds`, `declined`, `sim_steps`, `holdout_sim_steps`, `seconds`,
`sim_steps_per_search`, `ms_per_search`), which `eval` prints in the player's description.

## 4. Teacher labels and the holdout

`Planner.teach` runs the same search as `act` and returns

```json
{"action": 2, "visits": [0.1, 0.2, 0.7], "values": [0.31, 0.35, 0.52], "counts": [8, 8, 8],
 "forced": false, "abstained": false,
 "holdout": {"worlds": 8, "action": 2, "baseline": 0, "value": 0.5, "baseline_value": 0.375,
             "difference": 0.125, "better": 2, "worse": 1, "sim_steps": 412},
 "cost": {"worlds": 8, "evaluations": 24, "declined": 0, "sim_steps": 655, "cutoffs": 0, "seconds": 0.002}}
```

The action that looks best on the selection worlds looks better than it is: it was picked because its
noisy mean came out on top. With `plan.holdout_worlds > 0` the label therefore carries a second
measurement on worlds the selection never saw: the chosen action against a baseline (the continuation
policy's move, or the runner-up when they agree), paired on each holdout world. `difference` is an
unbiased estimate of the gain; `better` and `worse` count worlds. The holdout does not change the
choice. It runs outside the search budget (`plan.sim_steps` and `plan.seconds` do not apply) and its
steps are reported separately (`holdout.sim_steps`, `holdout_sim_steps`). `act` never runs it.

## 5. What the games support

| Game | Sampling | Proof | Notes |
|---|---|---|---|
| Solitaire | Face-down tableau cards and unseen stock cards are redealt; cards the player has seen in the stock keep their place. | Proven losses (dead positions). No proof means unknown. | `games/solitaire/src/plan.rs` |
| Deckbuilder | Draw pile order and the enemies' hidden next intents; future draws are reseeded. | none | |
| Hextrade | Other seats' hands, consistent with every public payment, trade and refusal so far; future dice. | none | Declines when no hand fits the public history. |
| `toy` (duel) | Draw pile order and hidden next intents. | Loss when the remaining turns cannot kill the enemies. | |
| `toy_mp` (market) | Other seats' gems within the bounds their public actions showed. | none | |

A new simulator opts in per capability; `crates/aa-sim/README.md` section 6 shows the Rust hooks.

## 6. Comparison at equal budgets

`target/tests/plan --compare` plays the same games with each planner under the same limit (the test
binary is built by `uv run aa test` or `uv run aa test-plan`). Scores are the mean result of seat 0;
the continuation policy is the reference bot. One run on one machine:

| Game | Budget per decision | Planner | Score | Steps per search | ms per search |
|---|---|---|---|---|---|
| toy duel, 400 games | 300 steps | `rollout` | 0.945 | 299 | 0.18 |
| toy duel, 400 games | 300 steps | `beam` | 0.907 | 299 | 0.69 |
| toy duel, 400 games | 300 steps | `mcts` | 0.955 | 300 | 0.37 |
| toy duel, 400 games | 3000 steps | `rollout` | 0.970 | 2999 | 1.71 |
| toy duel, 400 games | 3000 steps | `beam` | 0.917 | 2997 | 6.87 |
| toy duel, 400 games | 3000 steps | `mcts` | 0.958 | 2999 | 3.54 |
| toy duel, 400 games | 1 ms | `rollout` | 0.965 | 1721 | 1.00 |
| toy duel, 400 games | 1 ms | `beam` | 0.917 | 449 | 1.00 |
| toy duel, 400 games | 1 ms | `mcts` | 0.955 | 864 | 1.04 |
| Klondike draw 1, 100 games | 2000 steps, depth 80 | `rollout` | 0.610 | 1999 | 5.02 |
| Klondike draw 1, 100 games | 2000 steps, depth 80 | `beam` | 0.280 | 1999 | 23.17 |
| Klondike draw 1, 100 games | 2000 steps, depth 80 | `mcts` | 0.560 | 2000 | 8.18 |
| Klondike draw 1, 100 games | 4 ms, depth 80 | `rollout` | 0.490 | 1764 | 4.02 |
| Klondike draw 1, 100 games | 4 ms, depth 80 | `beam` | 0.440 | 344 | 4.01 |
| Klondike draw 1, 100 games | 4 ms, depth 80 | `mcts` | 0.550 | 1250 | 4.03 |

For scale: on the evaluation seeds the reference bot alone scores about 0.67 on the duel and wins
about half of draw-1 Klondike deals (0.53 over 30 games). The duel is the deterministic fixture (fixed
seeds, sampled draw order); Klondike is the hidden-information example. What the table shows:

- At equal simulator steps the tree search and plain rollouts are close on both games; `mcts` costs
  about twice the time per step (keys, priors, tree bookkeeping).
- `beam` depends on the heuristic. It is the weakest planner here, and on Klondike with 80 levels it
  is worse than the reference bot it uses for ties: the heuristic counts foundation progress and
  rewards lines that look good early. It is also the most expensive per step (a snapshot per line).
- At equal time `rollout` gets the most steps into a millisecond and `beam` the fewest. On the duel
  the scores match the equal-step rows; on Klondike the three are within noise of each other.
- The Klondike rows are 100 games each: one standard error is about 0.05, so 0.61 against 0.56 is
  not a reliable difference.

To repeat a single cell through the CLI:

```
uv run alphaarena eval configs/solitaire.toml --player mcts --set plan.worlds=1000 \
    --set plan.sim_steps=2000 --set plan.depth=80
```

## 7. API

```mojo
from alphaarena.plan import Planner, PlanResult, is_planner, planner_names

var planner = Planner("mcts:random", sim.schema, cfg)   # raises if the game cannot support it
planner.rng = Rng(seed)
var action = planner.act(sim, env)         # player: env is left exactly as it was
var label = planner.teach(sim, env)        # teacher: the JSON label above
var result = planner.plan(sim, env, False) # PlanResult: action, visits, values, counts, cost fields
```

`alphaarena.plan.conformance.check_planning(sim, settings)` checks a simulator's planning promises on
a few games without knowing the game (frames unchanged by sampling, seed independence, declined
samples, snapshot lifetime, key rules) and returns a list of failures.

Tests: `tests/plan.mojo` (planners), `tests/sim_planning.mojo` (bindings and transports),
`crates/aa-sim/tests/planning.rs` (Rust conformance fixtures), and the `plan` and `planning_tests`
modules of the three games.
