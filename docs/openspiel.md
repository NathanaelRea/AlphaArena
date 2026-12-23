# OpenSpiel games

`games/openspiel/` serves [OpenSpiel](https://github.com/google-deepmind/open_spiel) games over the
AlphaArena simulator protocol ([protocol.md](protocol.md)). AlphaArena starts it as a pipe simulator and
then trains, evaluates, checks and plans on it like on any other game. Five games have hand-written
encoders and a config; any other turn-based OpenSpiel game can be served through a tensor fallback.

| Config | Game | Seats | Hidden information | Reward |
|---|---|---|---|---|
| `configs/kuhn_poker.toml` | Kuhn poker | 2 | the opponent's card | chips |
| `configs/leduc_poker.toml` | Leduc poker | 2 | the opponent's card | chips × 0.2 |
| `configs/othello.toml` | Othello 8×8 | 2 | none | win 1, draw 0.5, loss 0 |
| `configs/checkers.toml` | Checkers 8×8 | 2 | none | win 1, draw 0.5, loss 0 |
| `configs/blackjack.toml` | Blackjack, hit or stand | 1 | the dealer's hole card, the deck | result in bets |

## Setup

OpenSpiel is an optional dependency. It is installed only in the adapter's own environment,
`games/openspiel/.venv`, from `games/openspiel/pyproject.toml` and `uv.lock` (OpenSpiel 2.0.2, Python
3.12). The native engine and optimizer do not import OpenSpiel. The root Cargo workspace excludes
the adapter. Use `uv run aa test-openspiel` to build AlphaArena and run the optional suite separately
from `uv run aa test`.

```bash
uv run aa build                                        # AlphaArena itself, as usual
games/openspiel/run --game kuhn_poker --schema    # first use builds games/openspiel/.venv (needs uv and network)
```

`games/openspiel/run` is the launcher the configs name. It builds the environment if it is missing, then
runs `python -m aa_openspiel` with its arguments (`run -m MODULE ...` runs another module in the same
environment). Run every command below from the repository root: the configs name the launcher by a
relative path.

## Commands

```bash
# AlphaArena's protocol check: frames, JSON/binary parity, determinism, snapshots, error isolation, bot
./alphaarena check configs/leduc_poker.toml --games 200 --json -
./alphaarena bench configs/othello.toml --envs 32 --seconds 2 --json -

# Baselines
./alphaarena eval configs/othello.toml --player reference --opponent random --seeds 200 --json -
./alphaarena eval configs/blackjack.toml --player reference --seeds 4000 --json -

# Train, then evaluate on the validation seeds (the test seeds 90000.. are for final scoring only)
./alphaarena train configs/kuhn_poker.toml --run-dir runs/kuhn
./alphaarena eval configs/kuhn_poker.toml --player runs/kuhn --sample --seeds 2000 --json -

# Exploitability (Kuhn and Leduc)
games/openspiel/run -m aa_openspiel.exploit configs/kuhn_poker.toml --player runs/kuhn --samples 1000
games/openspiel/run -m aa_openspiel.exploit configs/kuhn_poker.toml --player uniform

# Adapter tests include AlphaArena integration checks when the CLI is built
games/openspiel/run -m unittest discover -s games/openspiel/tests
```

`--game`, `--encoder` and `--param KEY=VALUE` (an OpenSpiel game parameter) go in the config's
`command`. `[simulator.options]` takes `reference_iterations` for the poker games. The server also listens
on a Unix socket: `games/openspiel/run --game othello --socket /tmp/othello.sock [--once]` with
`kind = "socket"`.

## How a game is mapped

- **Chance.** OpenSpiel's chance nodes are played inside the adapter from a random stream seeded by the
  reset seed, so the same seed, settings and actions give byte-identical frames (`deterministic_seed`).
  The reference bot draws from a second stream, so asking it for a move does not change the deal.
- **Scores.** The protocol wants a win, a loss or a tie share, so the seats with the highest OpenSpiel
  return share 1 (a draw gives 0.5 each). Alone, a positive return scores 1; a blackjack push scores 0.
- **Returns.** The OpenSpiel return is the outcome scalar `return` of each seat. The poker and blackjack
  configs make it the reward (`[reward] win = 0, loss = 0` and a `scalar = "return"` term), because a
  policy that maximizes wins plays a different game from one that maximizes chips. `alphaarena eval`
  reports its mean under `scalars.return`.
- **Actions.** A frame lists OpenSpiel's legal actions in OpenSpiel's order.
- **Errors.** An invalid action index, a step on a finished game or an exception inside OpenSpiel ends
  that game with `status = -1` and a message; the other envs keep running.
- **Capabilities.** `deterministic_seed`, `snapshot_restore`, `json_frames`, `describe`, `state_key`,
  `observation_key`; `reference_bot` and `sample_hidden` for the five games below. `terminal_proof` and
  `heuristic_value` are not implemented.

### Observations and hidden information

Every frame is encoded for the seat to play. What that seat cannot see is either left out or sent in a
`privileged` field, which only the value head reads.

| Game | Entities the policy sees | Privileged | Actions |
|---|---|---|---|
| Kuhn, Leduc | `table` (seat, round, pot, both stakes), `hand` (own card), `board` (public card, once dealt), one `bet` per past action (move, whose, round, order) | `table.opponent_rank`, `table.opponent_suit` | `act` (pass, bet / fold, call, raise) |
| Othello | `table` (seat, disc counts), 64 `square` (row, col, owner relative to the acting seat) | none | `place` → a square, `pass` |
| Checkers | `table` (seat, men and kings of both sides, moves played, moves since the last capture), 32 dark `square` (rank, file, piece relative to the acting seat) | none | `move` → from square, to square |
| Blackjack | `table` (best total, soft, dealer's upcard), one `card` per own card | `table.dealer_hole` | `act` (hit, stand) |

In checkers seat 1 sees the board turned half a turn, so for both seats rank 0 is their own back row and
their men move up. A multi-jump is one `move` per jump, as in OpenSpiel. OpenSpiel draws a game after 40
moves without a capture; `table.quiet` is that count, so the draw is visible in the frame.

For Kuhn and Leduc the tests enumerate every decision state and check that the policy-visible part of
the frame is the same for two states exactly when OpenSpiel puts them in the same information set (12
and 936 of them). So the frame leaks nothing and forgets nothing, and the policy needs no memory. For
blackjack they check that the frame is a function of what the player has seen.

`sample_hidden` (for `--player rollout:CKPT` and the other planners): in poker the opponent's card is
redrawn from the states of the acting seat's information set, weighted by the deal's probability; in
blackjack the hole card is redrawn from the cards the player has not seen; later chance is reseeded from
the sampling seed. In Othello and checkers nothing changes. The poker weights ignore how likely the
opponent was to bet that way with each card, which a planner would have to model itself.

### Other OpenSpiel games

```toml
[simulator]
kind = "pipe"
command = ["games/openspiel/run", "--stdio", "--game", "liars_dice", "--encoder", "tensor"]
```

The tensor encoder sends OpenSpiel's own information-state tensor (or its observation tensor when the
game has no information-state tensor) as one `obs` entity with a float field per element, and one `act`
action per legal move. It works for turn-based games with at most 4096 tensor elements and distinct
actions, has no reference bot and no `sample_hidden`, and gives the model no structure to attend over.
An observation tensor may not include past moves, so a policy on an imperfect-information game can lack
what it should remember. To do better, add a `GameSpec` in `games/openspiel/src/aa_openspiel/games/` (a
schema and an `encode(state, player)`), and register it in `games/__init__.py`.

## Exploitability

`aa_openspiel.exploit` reports NashConv (what best responses gain against the policy, summed over
seats) and exploitability (NashConv / 2) in chips per game, computed exactly on the game tree by
OpenSpiel. Both are 0 at a Nash equilibrium.

```
games/openspiel/run -m aa_openspiel.exploit CONFIG --player uniform|reference|first|CKPT|RUN_DIR
    [--samples K] [--temperature T] [--set KEY=VALUE] [--alphaarena PATH] [--json OUT|-]
```

AlphaArena has no call that returns a checkpoint's action probabilities, so a checkpoint is read out
through the game. With the setting `probe = 1` a game starts at one information set and ends after one
action, and the outcome scalars `probe_infoset` and `probe_action` say which action was taken. The tool
runs `alphaarena eval --settings probe=1` on a seed list that visits every information set, in the seat
that owns it, and builds the policy from `games_detail`. A probe frame is byte-identical to the frame of
a real game at that information set.

A probe seed deals no cards: it names an information set and seeds the policy's sampling. Many samples
need more seeds than a config leaves free (200 samples of Leduc use seeds 0 to 187,199), and AlphaArena
refuses evaluation seeds inside the test and training ranges. For the probe call only, the tool moves
those two ranges past the probe seeds with `--set seeds.test_start=... --set seeds.train_start=...`.

- `--samples 1` (default): the checkpoint plays greedily. The number is exact for the greedy policy,
  which is how `alphaarena eval` plays by default.
- `--samples K`: the checkpoint samples K actions per information set (`--sample --temperature T`). The
  number estimates the stochastic policy and is biased upward, because the best response also exploits
  the sampling noise. Use 1000 for Kuhn (12,000 probe games, 2 s) and 200 or more for Leduc.

A deterministic policy is always exploitable in these games, so report the sampled number for a policy
that is meant to mix, and evaluate it with `--sample`.

### Measured

| Policy | Kuhn | Leduc |
|---|---|---|
| `uniform` (random legal play) | 0.4583 | 2.3736 |
| `first` (always pass / fold or call) | 1.0000 | 1.0000 |
| `reference` (CFR+, 1000 / 300 iterations) | 0.0001 | 0.0023 |
| trained, sampled (`--samples 1000` / `200`) | 0.0384 | 0.8484 |
| trained, greedy | 0.2500 | 0.9000 |

These measurements use one CPU training run per game with the shipped configs and training seed 0.
Kuhn took 150 updates (416,723 environment steps, 41 seconds) and Leduc took 400 updates
(2,232,197 steps, 736 seconds). Both configs include the reference bot in the self-play opponent
pool. These runs measure game-specific training and do not establish transfer to an unseen game.
The probes covered all 12 Kuhn and 936 Leduc information sets. The sampled policies used temperature 1.

Against the CFR+ reference, the sampled Kuhn model averaged −0.0445 chips over 2,000 validation
hands. The sampled Leduc model averaged −0.0153 chips over 4,000 hands. Each model played half the
hands in each seat. Leduc illustrates why a fixed opponent alone can be misleading. The model
nearly broke even against that opponent but remained exploitable by a best response.

Other baselines, from `alphaarena eval`: the Othello bot scores 0.78 against random play and the
checkers bot 0.97 (200 games each); in blackjack basic strategy returns −0.02 bets per hand and random
play −0.38 (2000 hands).

## Limits

- **Speed.** The adapter is Python, one process per simulator, and AlphaArena's pipe client sends one env
  per request: 22,000 (Othello) to 40,000 (Leduc) env-steps per second on one core (`alphaarena bench
  --envs 32`), against about 400,000 for the native `hextrade`. The Othello and checkers configs are
  sized for long runs and were only checked, benchmarked and played by the bots here, not trained.
- **Exploitability** is for two-player Kuhn and Leduc. It needs the whole tree in memory and one
  `alphaarena eval` game per information set and sample; larger poker games need a sampled best response.
  It reads the policy as AlphaArena plays it with history and lookahead off, which is how the configs
  ship; with `history.enabled = true` a probe game has no history to show.
- **Poker with more players** and OpenSpiel's `universal_poker` are not covered by the entity encoder.
- **Blackjack** is OpenSpiel's game: one player, hit or stand only (no double, split, surrender or
  insurance), a fresh single deck every hand.
- **Scores** drop the size of a win. Use `scalars.return` for chips; leagues and Elo see only who won.
- **Simultaneous-move and mean-field games** do not fit the protocol and are refused.
- **`reference_bot` in Leduc** solves CFR+ on its first move (about 2 s at 300 iterations).
  The shipped config sets `simulator.options.cache_reference = true` to reuse that policy in
  later processes. The cache lives in `games/openspiel/target/reference/` and is keyed by the
  OpenSpiel version, game and parameters, adapter version and iteration count. Each game still
  samples its own reference moves. Set `cache_reference = false` to solve in each process.
- **Checkpoints** identify a schema by hash; the hash covers the adapter's `game_version`, not the
  OpenSpiel version, so keep `uv.lock` with a run.
