# AlphaArena

**Playtest your turn-based game. Look for dominant strategies and measure the impact of rule changes.**

Connect your game’s simulator and let agents learn through self-play. You supply the rules, the moves each player can make and how to score a game. AlphaArena builds and trains the model for you.

[Run a playtest](#run-a-playtest) · [Connect your game](#connect-your-game) · [Run a balance test](#run-a-balance-test) · [Original AlphaDefect paper](https://arxiv.org/abs/2611.31076)

## Run a playtest

On Linux with [uv](https://docs.astral.sh/uv/), try the repeated sealed-bid auction.

```bash
uv run aa build
uv run alphaarena playtest configs/auction.toml --budget 5m --out runs/auction
cat runs/auction/playtest.md
```

The [playtest report](docs/automated-playtesting.md) links the trained player, records failures by opening
and seat, and replays alternative moves. If the simulator exposes adjustable rules, AlphaArena screens changes
and tests them with existing and retrained players. The report flags incomplete work when the budget runs out.
Use [your own simulator](#connect-your-game) or try one of the [ten experimental games](games/lab).
See the [Deckbuilder results](docs/results/playtesting.md) for a case where a promising rescue cost wins overall.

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

## Test an idle economy

[Idle Factory](games/idle_factory/README.md) lets an agent save for a purchase in one decision,
unlock research and choose when to reset for a permanent multiplier. Compare strategies over a
fixed simulated deadline with `uv run alphaarena eval configs/idle_factory.toml --player reference`.

[Universal Paperclips](games/paperclips/README.md) measures how quickly policies reach 100% space
exploration. Run `uv run python benchmarks/paperclips.py --player reference --games 8` after building
the simulator. See the [model and human time comparison](benchmarks/summaries/paperclips.md).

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

## Measure playing strength

The [playtesting guide](docs/playtesting.md) covers which games fit, how to choose a model size and what evidence supports a rule change.
Use the [audit guide](docs/audit.md) to investigate unusually high win rates and replay individual moves.
The [experiment results](docs/results/generalization-v1.md) include comparisons against
Deckbuilder bots, Hextrade opponents and Stockfish.
The [Hextrade CPU recipe](docs/results/hextrade-micro.md) includes training and
move-by-move verification against the reference bot. [Matched budgets](docs/results/hextrade-size.md)
separate training experience from network size. The [mixed league](docs/results/hexleague.md)
tests whether those results hold at tables of independently trained policies.

Run a [budgeted training comparison](docs/solve.md) to compare training settings, export a player
and check it against random and reference play on fresh validation games.

```bash
./alphaarena solve configs/diagnostic_recall.toml --budget 5m --out runs/recall
cat runs/recall/solve.md
```

Start with the [learning diagnostics](docs/diagnostics.md) to test memory, delayed rewards
and exploration. [Mist Run](docs/commitment.md) tests unpredictable play against
an exact best response. [Sampling checkpoints](docs/mixture.md) helped there and
hurt Hextrade. The [transfer benchmark](docs/transfer.md#timed-strength-runs) freezes
a training recipe and compares greedy, sampled, teacher-assisted and search-assisted play
on new games. Use the [strength ladder](docs/ladder.md) to evaluate a checkpoint against
different opponents or the [optimizer](docs/optimizer.md#automatic-size-selection) to compare
network sizes. The [scaling experiment](docs/scaling.md) compares sample efficiency
and training time. Test [learning from search](docs/iteration.md) against continued
PPO and use [matchups](docs/matchups.md) to identify weaknesses against particular opponents.

The [Deckbuilder investigation](docs/results/deckbuilder-rules.md) traces two
ways to stall a turn and tests fixes with frozen and retrained players.
The [training study](docs/results/deckbuilder-training.md) shows how a model
that wins 99.2% can share a recipe with one that wins zero games.

The [Hextrade exploit experiment](docs/balance.md) shows how to screen ten opening choices,
confirm the strongest on fresh boards and measure what changes when the faulty rule is removed.
The [rule comparison tool](docs/rules.md) tests whether a change to your simulator's
settings reduces the starting player's advantage.
The [Skirmish case study](docs/results/skirmish-adaptation.md) shows how a rule
can improve average balance while giving the other player a forced win.
The [full search](docs/results/skirmish-search.md) compares opening and scoring rules
across every layout. The [learning study](docs/results/skirmish-learning.md) uses
perfect play to identify mistakes, improve labels and challenge the trained players.

## How it works

AlphaArena adapts [*AlphaDefect: Expert-Level AI for Slay the Spire 2*](https://arxiv.org/abs/2611.31076) to other turn-based games. The [Mojo engine](docs/architecture.md) builds a transformer from your game’s description and trains it with proximal policy optimization (PPO). In multiplayer games, one model can play every seat using only the information available to that player.

The project uses code adapted from Qiyue Chen’s [AlphaDefect](https://github.com/hmty-CHEN/AlphaDefect-Public). See [NOTICE.md](NOTICE.md) for the adapted components and [LICENSE](LICENSE) for the MIT license with both copyright notices.

The [technical report](docs/technical-report.md) shows the architecture, how fast each game trains on one desktop, where the time goes, example learning curves and which parts came from AlphaDefect.
