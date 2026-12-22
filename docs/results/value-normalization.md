# Value normalization and PPO epochs, 21 December 2026

Zero-knowledge PPO players were weak at the protocol's budgets even on the smallest development
games. After one million environment steps the Connect Four player lost every evaluation game to
the reference bot on all three seeds, and the tic-tac-toe player lost most games to a reference bot
that never loses. This note records which general training changes helped on tic-tac-toe, Connect
Four and Kuhn poker, which did not, and what is still unmeasured. None of them is a default yet.

- Four PPO epochs instead of two raised tic-tac-toe oracle accuracy from 0.711 to 0.917 (three
  seeds, paired difference +0.205 ± 0.098) and Connect Four from 0.753 to 0.775 (+0.021 ± 0.032,
  not significant).
- A larger value-loss share on top of four epochs, through value normalization
  (`train.value_norm=true`) or a value loss weight of 2.0, gave the best Connect Four players:
  0.848 and 0.830 on seed 1, where four epochs alone scored 0.770. One seed.
- No recipe changed Kuhn poker, because evaluation plays greedily (see
  [measurement problems](#measurement-problems-found)).
- Learning-rate schedules, a relational attention bias and network-valued search leaves did not help
  and are not in the code.

## Setup

- `benchmarks/transfer/explore.py` with the zero-knowledge track's overrides: no hints, no
  privileged critic inputs, the declared metric as the reward, greedy evaluation with EMA weights.
- Each game's own config at 1,000,000 environment steps, half the full profile. The 60-minute limit
  was never reached. With two epochs an update takes 8 gradient steps on tic-tac-toe and Kuhn poker
  (2,048 steps, minibatch 512) and 16 on Connect Four (8,192 steps, minibatch 1,024).
- Training seeds 1–3, outside the protocol's selection and transfer ranges. Each run used 4 learner
  threads and 2 actor threads, three runs at a time on a 16-thread Ryzen 7 9800X3D, so training
  times are rough.
- Each final checkpoint played 240 games against the reference bot and 240 against random play on
  the validation seeds. Tic-tac-toe and Connect Four add the [oracle probe](../oracles.md) on
  validation positions: outcome-preserving move accuracy, and the same over decisive positions,
  where some legal move gives the result away. Kuhn poker adds the exploitability of greedy play
  (exact) and of sampled play (an upper estimate).
- Arms: `base` is the config unchanged, `ep4` and `ep8` set `train.epochs`, `+norm` adds
  `train.value_norm=true`, `+coef2` adds `train.value_coef=2.0`, `mb512` sets `train.minibatch=512`.
- The runs used builds of this branch that still had the options under
  [negative results](#negative-results). An arm that does not set those options computes what this
  branch computes.

## Results

Mean ± standard deviation over seeds. Arms with one seed ran seed 1.

### Tic-tac-toe

On the test split, random play preserves 50% of outcomes (31% of decisive ones) and the reference
bot 100%.

| Arm | Seeds | Oracle | Decisive | vs reference | vs random | Training time |
|---|---|---|---|---|---|---|
| base | 3 | 0.711 ± 0.020 | 0.609 ± 0.027 | 0.074 ± 0.081 | 0.769 ± 0.067 | 84 s |
| ep4 | 3 | 0.917 ± 0.020 | 0.887 ± 0.027 | 0.459 ± 0.039 | 0.924 ± 0.033 | 140 s |
| ep4 +norm | 2 | 0.925 ± 0.030 | 0.898 ± 0.040 | 0.433 ± 0.094 | 0.921 ± 0.006 | 133 s |
| ep4 +coef2 | 1 | 0.966 | 0.954 | 0.496 | 0.923 | 201 s |
| ep8 | 1 | 0.972 | 0.962 | 0.431 | 0.944 | 321 s |
| ep8 +norm | 1 | 0.972 | 0.962 | 0.500 | 0.952 | 394 s |

On seed 1, `base` scored 0.700 and `ep4` 0.932. A score of 0.5 against the reference bot means every
game was drawn. In 240 games between the seed-1 checkpoints of `base` and `ep4`, starting from two
random opening plies with seats alternating, `ep4` scored 0.806 (standard error 0.019).

### Connect Four

On the test split, random play preserves 69% of outcomes (39% of decisive ones) and the reference
bot 92% (84%).

| Arm | Seeds | Oracle | Decisive | vs reference | vs random | Training time |
|---|---|---|---|---|---|---|
| base | 3 | 0.753 ± 0.016 | 0.514 ± 0.031 | 0.000 ± 0.000 | 0.891 ± 0.058 | 619 s |
| mb512 | 3 | 0.763 ± 0.008 | 0.533 ± 0.016 | 0.060 ± 0.068 | 0.914 ± 0.016 | 644 s |
| ep4 | 3 | 0.775 ± 0.012 | 0.556 ± 0.023 | 0.360 ± 0.314 | 0.938 ± 0.029 | 1,080 s |
| ep4 +norm | 1 | 0.848 | 0.701 | 0.250 | 0.967 | 1,041 s |
| ep4 +coef2 | 1 | 0.830 | 0.665 | 0.500 | 0.946 | 2,179 s |

On seed 1, `base` scored 0.736 and `ep4` 0.770. `ep4 +coef2` trained while six runs shared the
machine. Paired differences from `base` over three seeds (mean ± 95% t interval): `ep4` oracle
+0.021 ± 0.032 and decisive +0.042 ± 0.064, `mb512` oracle +0.009 ± 0.050. Scores against the
reference bot swing between seeds (`ep4`: 0.000, 0.579, 0.500), so compare the oracle columns.

### Kuhn poker

Every arm's greedy player is the same on every seed: 0.113 against the reference bot, 0.375 against
random play, greedy exploitability 0.167. Sampled exploitability is 0.066 ± 0.003 for `base` and
0.067 ± 0.005 for `ep4` over three seeds, and 0.064–0.072 for the other arms on seed 1.

## Interpretation

Two epochs give an update 8 to 16 gradient steps. More passes over each batch help most where the
network is small and data cheap: four epochs fixed most of tic-tac-toe and little of Connect Four.

On Connect Four the value loss's share of the update mattered more. PPO normalizes advantages per
batch, so the policy loss has the same scale in every game, but the value loss scales with the
returns. With value normalization the network predicts the return in units of its standard
deviation. At the same function this multiplies the value loss's gradient through the shared
layers by 1/std²: the targets' standard deviation was 0.40–0.42 on Connect Four (about 6×) and
0.25–0.43 on tic-tac-toe (5–16×). Kuhn poker's chip returns had a standard deviation of 1.36–1.46,
so there normalization halves the value loss's pull. A value loss weight of 2.0 instead of 0.5
multiplies it by 4 in every game. On Connect Four the two arms finished close together. They also
ended with less collapsed policies: a final entropy of 0.81 and 0.74, against 0.50 for `base` and
0.66 for `ep4` (seed 1). The case for value normalization over a larger fixed weight is that it
sets the balance per game from the returns themselves. It still has to be shown on games with
other reward scales.

## Negative results

None of these is in the code.

- **Learning-rate schedules** on top of four epochs, seed 1: linear decay to zero scored 0.826 on
  tic-tac-toe and 0.764 on Connect Four, a KL-adaptive rate 0.674 and 0.772, against 0.932 and
  0.770 for `ep4`.
- **Relational attention bias** (`model.relation_dim=16`: a learned bias per head and layer from
  pairwise features for entity types, differences of shared categorical fields such as a board
  cell's row and column, and reference links). With four epochs and value normalization,
  tic-tac-toe seed 1 fell from 0.946 to 0.890. With four epochs alone, Connect Four seed 1 rose from
  0.770 to 0.792. It made Connect Four inference 50–90% slower and hextrade's about twice as slow.
- **Network value at search leaves.** On Connect Four against the reference bot, depth-8 rollouts
  that score their cut-off positions with the checkpoint's value scored 0.150 over 120 games, plain
  rollouts 0.108 and the checkpoint alone 0.050. MCTS with the network's priors and value lost every
  game in a spot check: the policy was nearly deterministic, so PUCT spent almost every visit on the
  top prior move.
- **Smaller minibatches** on Connect Four (512 instead of 1,024): +0.009 ± 0.050.

## Measurement problems found

- **The oracle probe leaked the answer to planners.** A probe game ends right after the probed move
  and reports its grade as the score, and the worlds a planner searched were copies of the probe
  game, so a planner that played out candidate moves saw the grades. Both planner variants scored
  100%. Model players were unaffected. Fixed since: sampled worlds play on as ordinary games.
- **Evaluation is greedy.** Kuhn poker's equilibrium is mixed, but evaluation plays each player's
  most likely action, so every recipe produced the same deterministic player. Recipes differ only in
  sampled exploitability, which no recipe here changed.

## Not yet measured

- Value normalization with two epochs, which costs no extra training time. Four epochs took about
  1.7 times as long as two at equal steps.
- More seeds for the one-seed arms.
- Solitaire and hextrade. Their time limits bind, so extra epochs cost environment steps there, and
  solitaire's sparse returns give value normalization its largest rescaling.
- Every held-out and additional game. No recipe here has been run on them.

## Reproduce

Raw results are in `runs/exp/g1` and `runs/exp/g2`, which git ignores. A spec for the main arms:

```json
{"games": ["tic_tac_toe", "connect_four", "kuhn_poker"], "seeds": [1, 2, 3],
 "budget": {"env_steps": 1000000, "minutes": 60}, "eval_games": 240, "threads": 4,
 "train": ["train.actor_threads=2"],
 "arms": {"base": [], "ep4": ["train.epochs=4"],
          "ep4_norm": ["train.epochs=4", "train.value_norm=true"],
          "ep4_coef2": ["train.epochs=4", "train.value_coef=2.0"]}}
```

```bash
python3 benchmarks/transfer/explore.py grid spec.json --out runs/explore/value-norm --jobs 3
python3 benchmarks/transfer/explore.py table runs/explore/value-norm --baseline base
python3 benchmarks/transfer/explore.py arena runs/explore/value-norm --arms base,ep4 --games tic_tac_toe
```
