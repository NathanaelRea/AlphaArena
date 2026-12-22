# AlphaArena

**Playtest your turn-based game. Look for dominant strategies and measure the impact of rule changes.**

Connect your game’s simulator and let agents learn through self-play. You supply the rules, the moves each player can make and how to score a game. AlphaArena builds and trains the model for you.

[Connect your game](#connect-your-game) · [Run a balance test](#run-a-balance-test) · [Original AlphaDefect paper](https://arxiv.org/abs/2611.31076)

## Does going first give you an advantage?

In [Hextrade](games/hextrade#balance), a trading game for three or four players, the same bot played every seat. In four-player games, the first player took **35% of the score**. An even split would be 25%.

Two changes brought that share down to **25.4%**. The last player placed their trading post first, and everyone except the first player received an extra starting card.

![Hextrade board detail and first-player score before and after the setup change. The revised score is 0.4 percentage points above an even split.](docs/images/hextrade.svg)

## Run a balance test

On Linux, install [uv](https://docs.astral.sh/uv/) and run this from the repository root.
The first run downloads the toolchains and builds the simulator and balance tool.

```bash
uv run hextrade-balance --games 4000 --players 4 --rows ref_vs_ref
```

Read the `per seat` column from left to right. Over 4,000 games, the four seats scored **25.4%, 25.1%, 25.0% and 24.6%**. Repeat with `--players 3` to see how the opening advantage changes with fewer players.

## Connect your game

If your game can already run without a UI, keep its rules in place. Write an [adapter](docs/simulator-onboarding.md) that starts a game from a seed, shows the current player’s view and legal moves, applies a chosen move and reports the final scores.

Use the [Rust interface](crates/aa-sim/README.md) or implement the [simulator protocol](docs/protocol.md) in your language. If your adapter runs as a command, the [configuration](docs/config.md) can be this short.

```toml
[simulator]
kind = "pipe"
command = ["./my-game", "--stdio"]
```

Save the configuration as `configs/my-game.toml`. Check that the simulator gives consistent results, then train your first agent.

```bash
uv run alphaarena check configs/my-game.toml
uv run alphaarena train configs/my-game.toml --run-dir runs/my-game --set train.total_updates=20
uv run alphaarena eval configs/my-game.toml --player runs/my-game
```

## Test a strategy

Suppose players keep winning by hoarding resources. Is hoarding too strong, or have their opponents missed a counter?

1. **Vary the opposition.** Play the strategy against several opponents and rotate seats. Check whether the advantage survives a change in turn order.
2. **Change one rule.** Try a lower hand limit. Replay the same starting positions with the same opponents to isolate the effect.
3. **Train again.** Give agents a chance to adapt to the new rule, then test on fresh games. A strategy that beats every bot you tried may still have a counter.

Try a [round robin](docs/cli.md#train-and-evaluate-a-policy) in Gem Market or [track a league](docs/league-history.md) as agents improve.

## Tune difficulty

In the [card duel](configs/toy.toml), each difficulty level gives enemies more health and damage. At level 1, a trained agent and a scripted bot both won about three games in four.

![Three cards from the duel and win rates over 200 games. The trained agent won 75.5%, the scripted bot 74.5% and random play 15%.](docs/images/duel.svg)

At level 2, the same agent won **50%** of games and the bot won **47%**. Both tests used the same 200 starting seeds and [one training run](https://github.com/NathanaelRea/AlphaArena/commit/66427a0ce7db33f51ec1f1bbebe333d68ee09755). Training results can vary.

```bash
uv run alphaarena train configs/toy.toml --run-dir runs/toy --set train.total_updates=20
for level in 1 2; do
  for player in runs/toy reference random; do
    uv run alphaarena eval configs/toy.toml --player "$player" --settings difficulty="$level"
  done
done
```

[CLI guide](docs/cli.md) · [Configuration](docs/config.md) · [Benchmarks](docs/benchmarks.md) · [Solitaire search results](docs/cli.md#how-much-does-search-help-in-solitaire)

## How it works

AlphaArena adapts [*AlphaDefect: Expert-Level AI for Slay the Spire 2*](https://arxiv.org/abs/2611.31076) to other turn-based games. The [Mojo engine](docs/architecture.md) builds a transformer from your game’s description and trains it with proximal policy optimization (PPO). In multiplayer games, one model can play every seat using only the information available to that player.

The project uses code adapted from Qiyue Chen’s [AlphaDefect](https://github.com/hmty-CHEN/AlphaDefect-Public). See [NOTICE.md](NOTICE.md) for the adapted components and [LICENSE](LICENSE) for the MIT license with both copyright notices.

The [technical report](docs/technical-report.md) shows the architecture, how fast each game trains on one desktop, where the time goes, example learning curves and which parts came from AlphaDefect.
