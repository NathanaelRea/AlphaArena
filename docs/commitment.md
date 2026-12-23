# Mist Run

Mist Run is a two-player simultaneous-choice diagnostic for hidden information
and mixed strategies. A courier and an inspector privately pick a route. If they
meet, visibility determines whether the inspector catches the courier. Otherwise
the courier escapes. Each player wins or loses. There are no draws.

| Inspector’s catch probability | Courier clear | Courier haze | Courier fog |
|---|---:|---:|---:|
| Clear | 100% | 0% | 0% |
| Haze | 0% | 50% | 0% |
| Fog | 0% | 0% | 25% |

## Exact comparison

Both players can guarantee their equilibrium score by choosing clear, haze and
fog in proportions **1:2:4**. Against this mix, any pure reply gives the
inspector a catch probability of 1/7. This holds for either role, establishing
a game value of 1/7 to the inspector and 6/7 to the courier.

Consequently a match against the equilibrium reference cannot distinguish a
weak policy from a strong one in expectation. Neither can averaging both seats
of a winner-takes-all self-play match. This diagnostic instead asks how much
the policy concedes when its opponent knows its strategy but cannot see its
current choice.

Let `q = (1, 1/2, 1/4)` be catch probabilities on the diagonal and `i`, `c`
the policy probabilities for the two roles. Its inspector score against the
worst courier is `min(i × q)`, multiplying elementwise. Its courier score
against the worst inspector is `1 − max(c × q)`. A best response can simply
choose the corresponding lane. Average these scores to weight both roles
equally. We call the shortfall from 50% exploitability. Predictable play has
a cost even for a perfectly trained network. Any deterministic strategy
scores at most 37.5% against the best response.

## Information boundary

The [simulator](../games/commitment/src/lib.rs) serializes a simultaneous
choice into two commitments. The `first` setting assigns either role to seat
zero. Each seat acts once. Its frame contains only the acting seat, the
role and the same ordered list of three moves. The pending choice, reference
random draws and eventual visibility roll remain private. Equal role-specific
random streams let us reverse the order on the same seed. Terminal scalars
report each player's role and route, whether they met and whether the courier
was caught.

The reference draws independently for each role from the equilibrium mix.
Hidden-world sampling redraws all chance and, if applicable, the other player's
commitment from that same prior. An actual opponent can deviate from the
prior. A value computed by playing out the real hidden state could expose
both the pending choice and the visibility roll. Keep exact-state lookahead
disabled. The audit reads model probabilities from native `report` and ignores
the report's retrospective lookahead and regret labels.

## Reproduce

Run from the repository root after building the engine. Training uses one CPU
learner thread, one actor and a 16-wide model with one layer. No hints, history,
teacher, search or private fields are provided to the policy.

```bash
cargo test --locked -p aa-commitment
cargo build --locked --release -p aa-commitment
python3 -m unittest games.commitment.test_audit
./alphaarena check configs/commitment.toml
bash games/commitment/experiment.sh runs/mist
```

Use a fresh experiment directory. To recheck saved runs, use
`python3 games/commitment/audit.py runs/mist` and
`python3 games/commitment/audit.py runs/mist/replication --replication`.
Each writes `audit.json` with exact scores and probabilities for each training
seed. Native eval traces are retained in the run directories.

## Experiment

Training seeds 9000–9007 used 150 PPO updates each. The current policy played
both seats in the first arm. The second arm used 25% current and 75% past
snapshot opponents with a pool size of 15. The third trained against uniform
random play. The arms used approximately equal numbers of policy decisions
but different numbers of game steps. Their respective means were 153,600,
156,141 and 153,600 policy decisions, and 153,600, 249,917 and 307,200
environment decisions.

| Training opponent | Greedy vs best response | Sampled vs best response | Mixture vs best response | Sampled vs uniform |
|---|---:|---:|---:|---:|
| Current policy | 35.94% | 43.37% | 47.69% | 50.82% |
| Snapshot pool | 26.56% | 29.32% | 40.39% | 47.00% |
| Uniform random | 37.50% | 37.52% | 38.77% | 62.49% |

The first two columns use the final EMA checkpoint. The mixture column
computes the exact score for a private uniform draw among all 15 EMA
checkpoints, sampled at updates 10, 20, …, 150, followed by sampling a
move. In this single-decision game this equals averaging action distributions.
The audit computes the result analytically. It does not average network weights
or assume that independently averaging moves in a multi-turn game would
produce the same behavior. It computes each training run's best response
separately before averaging the resulting scores.

Every current-policy run improved against the best response when using the
mixture in place of the final sampled policy. The random-opponent arm learned
to exploit uniform play, which the rightmost column rewards. The same policy
lost much of that advantage against a targeted response.

## Leakage and replay checks

The [Rust tests](../games/commitment/src/tests.rs) exhaust both orders,
all nine action pairs and four visibility outcomes. They vary the pending
choice and the visibility roll independently. Frame bytes, legal moves,
descriptions, observation keys, reference actions and equal-seed samples must
remain consistent. The independent [worlds probe](audit.md) also found no
mismatch in 30,128 samples from 7,532 pairs of distinct hidden initial states
sharing the same public view on seeds 0–8191. The probe covers the opening.
Rust tests additionally cover the second seat.

For each of the 24 trained checkpoints, the [audit](../games/commitment/audit.py)
ran 4,096 validation seeds with each role in each seat against the equilibrium
reference. It replayed both moves in every game. Reversing the commitment
order while preserving roles reproduced the policy's action, the reference
action and the result on every paired seed. Throughout training, all 15
saved checkpoints per run produced identical probabilities for each role
across the 16 probe seeds and both orderings. These checks cover the direct
policies and configured observation path. They do not certify arbitrary
planners or modifications of the simulator.

The three arms' average sampled scores against the equilibrium reference
were 50.65%, 50.38% and 50.72%, respectively. These figures reuse seeds
and random streams across policies. Their similar values conceal very
different losses to a best response. Score against uniform play, best
response score and exploitability were computed analytically from the move
probabilities without Monte Carlo noise.

## Replication on new training seeds

After the eight-seed result I fixed the current-self-play recipe and repeated
the sampled-versus-mixture comparison on seeds 9100–9115. Against an exact
best response, final greedy play averaged 31.25%, final sampled play 41.35%
and the uniform snapshot mixture 48.00%. The mixture improved all 16 runs.
The mean paired gain was 6.65 percentage points (approximate 95% paired t
interval across training seeds, 4.13 to 9.16 points). Individual gains ranged
from 0.23 to 17.32 points. This result motivates testing private checkpoint
mixtures in other games with hidden decisions. It does not show they help
against every opponent or generalize to other games.

The same replay and order checks passed in replication. Together the two
experiments covered 40 complete training runs and 655,360 native evaluations
with 1,310,720 replayed actions. The unit for the replication interval is
the training run.

The [native mixture experiment](mixture.md) tests the analytical prediction
by assigning one model per game and replaying against each policy's best reply.
