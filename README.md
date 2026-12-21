# AlphaArena

**Train reinforcement learning agents for turn-based games, from Solitaire to multiplayer self-play.**

AlphaArena adapts the approach in [*AlphaDefect: Expert-Level AI for Slay the Spire 2*](https://arxiv.org/abs/2611.31076) to other games. Describe what a player can see and which moves are legal. AlphaArena builds a transformer from that description and trains it with proximal policy optimization (PPO).

In the [card duel](configs/toy.toml) below, the agent learned to attack and block about as well as the scripted bot after **20 updates on CPU**. You can run the same experiment from the command line.

![Three cards from the duel and win rates over 200 games. The trained agent won 75.5%, the scripted bot 74.5% and random play 15%.](docs/images/duel.svg)

## Quick start

On Linux, install [uv](https://docs.astral.sh/uv/), Rust with edition 2024 support, a C linker and GNU Make. Run these commands from the repository root. The build installs Mojo and its runtime libraries in `.venv`. No GPU is required.

```bash
make setup
make build
./alphaarena check configs/toy.toml
./alphaarena train configs/toy.toml --run-dir runs/toy --set train.total_updates=20
./alphaarena eval configs/toy.toml --player runs/toy
./alphaarena eval configs/toy.toml --player reference
./alphaarena eval configs/toy.toml --player random
```

All three players face the same 200 validation games at difficulty 1. In one run at [`66427a0`](https://github.com/NathanaelRea/AlphaArena/commit/66427a0ce7db33f51ec1f1bbebe333d68ee09755), the agent won 151 games, the scripted bot won 149 and random play won 30. Training results can vary.

Check `runs/toy/eval.jsonl` for the win rate every five updates. When you finish tuning, use `--seeds test` to score the agent on 2,400 fresh games.

[CLI guide](docs/cli.md) · [Configuration](docs/config.md) · [Benchmarks](docs/benchmarks.md)

## Multiplayer self-play

In [Gem Market](configs/toy_mp.toml), two to four players trade gems. Each player can see how many gems the others hold, but the colours stay hidden. One policy can play every seat, and saved versions can return as opponents.

Train a short run, then play a round robin against the scripted and random bots.

```bash
./alphaarena train configs/toy_mp.toml --run-dir runs/market --set train.total_updates=3
./alphaarena league configs/toy_mp.toml --players runs/market reference random --games 12
```

For longer runs, the [league dashboard](docs/league-history.md) tracks Elo over time and tests each challenger against the current champion.

## How much does search help in Solitaire?

On **500 draw-three Klondike deals**, a trained agent won **77** games (15.4%). A separate search player won **169** (33.8%). Each card below represents one deal, grouped by outcome.

![Search alone won 112 deals, both players won 57, the agent alone won 20 and neither won 311.](docs/images/solitaire.svg)

The search player tried moves across eight possible arrangements of the hidden cards, using a scripted bot to play ahead. It spent more computation per move. The [original experiment](docs/results/solitaire-improvements.md) used the earlier Python implementation. Its checkpoint is incompatible with the current Mojo engine.

[Solitaire rules and strategy](games/solitaire/README.md) · [Planning with hidden information](docs/planning.md)

## More games

| Game | What you can measure |
| --- | --- |
| [Deckbuilder](games/deckbuilder) and [Hextrade](games/hextrade) | How card choices affect a run, or how a trading strategy fares against different opponents |
| [Tic-Tac-Toe and Connect Four](docs/oracles.md) | Which moves give up a forced win or turn a draw into a loss |
| [Kuhn and Leduc poker](docs/openspiel.md) | How much a best response can win against your policy |
| [Chess](docs/chess.md) | Results against Stockfish from the same openings with both colours |
| [Catanatron](docs/catanatron.md) | Performance against built-in bots that can see the full game state |

The [OpenSpiel adapter](docs/openspiel.md) also supports Othello, checkers and blackjack. See the [transfer guide](docs/transfer.md) for optional dependencies.

## Add your own game

Start with the [simulator guide](docs/simulator-onboarding.md). A simulator sends the entities in play, their fields and the legal moves at each decision. For example, the [card duel](src/alphaarena/sim/toy.mojo) describes a card by its cost and power and lists each legal target for an attack.

The [Mojo engine](docs/architecture.md) scores each move and estimates the value of the position. The native training loop runs without Python or PyTorch. You can link a [Rust simulator](crates/aa-sim/README.md) directly or connect another language over [standard input and output or a Unix socket](docs/protocol.md).

## Acknowledgements

AlphaArena adapts code from Qiyue Chen’s [AlphaDefect](https://github.com/hmty-CHEN/AlphaDefect-Public). See [NOTICE.md](NOTICE.md) for the adapted components and the [upstream MIT license](third_party/alphadefect/LICENSE).
