# Catanatron: an optional external benchmark

[Catanatron](https://github.com/bcollazo/catanatron) is an open-source simulator of a well-known
hex-and-dice resource trading game, with a set of bots written by its own authors. AlphaArena can train
and evaluate on it through an adapter, `games/catanatron/`, that speaks Protocol v1
([protocol.md](protocol.md)) over a pipe.

It is a second, independent opinion next to Hextrade, not a replacement for it. Hextrade
([games/hextrade](../games/hextrade/README.md)) is AlphaArena's own game with its own reference bot,
built in-process and always present. Catanatron's rules and bots were written by other people with no
knowledge of AlphaArena, so a result there cannot have been shaped by this project's choices.

**Nothing of Catanatron is in this repository.** The adapter imports the library at run time from its
own environment; there is no copy of its code, no reimplementation of its rules, and no board art,
card text or other assets. Without the optional install below, everything else in AlphaArena builds,
tests and runs exactly as before.

## Install (optional, isolated)

The library lives in a virtual environment of its own, `games/catanatron/.venv`, described by
`games/catanatron/pyproject.toml` and locked in `games/catanatron/uv.lock`. It is separate from the root
environment (`uv sync`), which it neither reads nor changes.

```bash
uv sync --locked --project games/catanatron        # creates games/catanatron/.venv (Python 3.12)
rm -rf games/catanatron/.venv                      # uninstall
```

This installs `catanatron` 3.3.0 from a pinned upstream commit (`ecf9311`) with its dependencies
(`networkx`, `click`, `rich`), and needs network access to GitHub and PyPI. The PyPI release (3.2.1) is
too old: it has neither player-to-player trading nor the bundled bots. `uv run aa build` is still needed for
AlphaArena itself.

**License.** Catanatron is GPL-3.0-or-later. AlphaArena talks to it only across a process boundary, but
the adapter in `games/catanatron/aa_catanatron/` imports it, so anyone who redistributes the adapter
together with Catanatron should treat that combination under the GPL's terms. Installing and running it
locally, as above, distributes nothing.

## Use

`configs/catanatron.toml` starts the adapter with `games/catanatron/run.sh --stdio`; run commands from the
repository root.

```bash
./alphaarena schema configs/catanatron.toml
./alphaarena check configs/catanatron.toml --games 32          # frames, parity, determinism, snapshots, errors, bots
./alphaarena bench configs/catanatron.toml --envs 16 --seconds 2
./alphaarena eval configs/catanatron.toml --player random --seeds 64
./alphaarena eval configs/catanatron.toml --player reference --seeds 64
./alphaarena train configs/catanatron.toml --run-dir runs/catanatron
./alphaarena eval configs/catanatron.toml --player runs/catanatron --seeds 200
./alphaarena league configs/catanatron.toml --players runs/catanatron reference random

bash games/catanatron/tests/smoke.sh                           # all of the above in small, plus the adapter's tests
games/catanatron/.venv/bin/python -m unittest discover -s games/catanatron/tests -v
```

### Settings (`[settings.*]`)

| Setting | Values | Default | Meaning |
|---|---|---|---|
| `players` | 2 to 4 | 4 | Seats. |
| `vps_to_win` | 3 to 10 | 10 | Victory points that end the game. |
| `map` | `base`, `mini`, `tournament` | `base` | The library's random 19-tile board, its 7-tile board without ports, or its fixed tournament board. |
| `trade_offers` | 0 to 4 | 2 | Trade offers a seat may make per turn. 0 switches player trading off. |
| `turn_limit` | 20 to 1000 | 1000 | Turns (setup turns included) after which the game ends with no winner. 1000 is the library's own limit. |

### Opponents (`[simulator.options]`)

`bot` chooses the Catanatron bot behind `--player reference`, behind `reference` in `eval.opponents` and
`[selfplay]`, and behind the league's anchor:

| `bot` | Catanatron class | Notes |
|---|---|---|
| `random` | `RandomPlayer` | Uniform over the library's legal actions. |
| `weighted` | `WeightedRandomPlayer` | Random, biased towards building. Fast. |
| `victory_point` | `VictoryPointPlayer` | Greedy on points one move ahead. |
| `value` | `ValueFunctionPlayer` | Hand-tuned value function one move ahead. The default: wins every game against random play here. |
| `alphabeta` | `AlphaBetaPlayer` | Search over the value function, `alphabeta_depth` 1 to 4 (default 2). Seconds per move. |

For example, `--set simulator.options.bot=alphabeta --set simulator.options.alphabeta_depth=2`. One
simulator has one bot, so a table with several different library bots needs separate runs.

The bots are used exactly as the library ships them. In particular they are handed the library's whole
game object, as they are upstream, so they are strong opponents but not audited for hidden information:
treat them as a yardstick, not as a fair-play reference.

## What the adapter does

`aa_catanatron/sim.py` wraps `catanatron.Game`; `schema.py` declares the frames; `server.py` is the wire
protocol.

**Seats.** Seat `s` is the library's `state.colors[s]`, its turn order, which the library shuffles from
the seed. `to_play` is the library's `current_player_index`: the seat asked to decide, which is not
always the seat whose turn it is. Discarding after a seven and answering a trade offer are decision
points of other seats, each asked in turn, and the frame says so (`game.my_turn`, `seat.turn`,
`seat.to_discard`, `game.prompt`). Every frame is encoded for the seat that decides: `seat` entities are
ordered and numbered relative to it, and owners of buildings and roads are `1` for the acting seat, `2`
for the next seat, and so on.

**Actions.** The library's legal actions, in a fixed sorted order (the library builds some of them from
sets, whose order is not stable between processes). The pieces an action is about are slots that point
at entities: a node, an edge, a tile and the seat robbed, a resource.

**Trading.** Bank and port trades are the library's `MARITIME_TRADE` actions. For trades between seats
the library accepts any offer at all, which is not a finite action list, so the adapter offers a menu,
as Hextrade does: give 1 for 1, 2 for 1 or 1 for 2 cards of two different resources (up to 60 offers),
at most `trade_offers` times a turn, only after the roll, only what the seat can pay, and only if some
other seat holds enough cards (hand sizes are public). An offer is then the library's own sequence:
each other seat accepts or rejects (`accept_trade`, `reject_trade`), and the proposer confirms with one
of those who accepted or cancels (`confirm_trade` with a seat slot, `cancel_trade`). Two answers are
given by the adapter instead of becoming decision points, because they are not decisions: a seat that
cannot pay may only reject, and the library also asks the proposer about its own offer. Nothing is
revealed by this: to the table a rejection looks the same either way.

**Hidden information.** The policy sees what a player at the table sees:

| Information | In the frame |
|---|---|
| Board, buildings, roads, robber, ports, bank, dice, awards, public points, knights played | Public fields. |
| How many resource and development cards each seat holds | Public counts (`seat.cards`, `seat.dev_cards`). |
| The acting seat's own cards | `resource.held`, `devcard.held`, `devcard.playable`: entities that describe the acting seat only. |
| Which cards other seats hold, and their victory-point cards | `seat.hand_*`, `seat.dev_*`, `seat.actual_points`: **privileged**, value estimate only. |
| Order of the development deck, future dice, what a steal will take | Not in the frame at all. |

The action list is built from the same public information. `describe` prints the acting seat's view and
puts other seats' cards on a separate last line, as the other games do.

**Chance and snapshots.** The same seed, settings and actions give byte-identical frames
(`deterministic_seed`). A snapshot holds the game and a private copy of its random stream (in the
library, copies of a game share one stream), so a restore replays the same dice. Asking the reference
bot never changes the game: the bot draws from a stream of its own, derived from the seed and the move
number.

**Result.** The first seat to reach `vps_to_win` scores 1, the others 0. A game cut at `turn_limit` has
no winner (every score 0), as in the library. Outcome scalars per seat: `points`, `turns`, `truncated`.

**Errors.** An invalid action index, a step on a finished game or an exception inside the library or a
bot ends that game with `status = -1` and a message, and leaves the other games alone.

## Limitations

- **No fair planning.** The adapter does not declare `sample_hidden` (nor the other planning
  capabilities), so `--player rollout:CHECKPOINT`, `mcts` and the benchmark suite's planning policy do
  not run on it. An honest sampler would have to track what each seat has seen of every other hand
  (production is public, steals and purchases are not); that bookkeeping is not written.
  Exact-snapshot lookahead (`hints.lookahead.enabled`) works mechanically but reads the real dice,
  steals and deck, and must not be used for a reported number. It is off in the config.
- **No memory in the frame.** A frame shows the present. Much of an opponent's hand can be worked out by
  watching production; the policy is not given that count, only the hand sizes. With two seats, the
  bank counts and its own hand do determine the opponent's hand exactly; that is true at a real table
  too.
- **Trade menu.** Only the 60 one-resource-for-one-resource offers above, two per turn by default. The
  library's bots never propose trades (the library gives them no offer to choose); they do answer
  offers made to them and choose among those who accept theirs.
- **Speed.** One Python process per simulator, single-threaded: about 10,000 random decisions per second
  per process through the pipe (`alphaarena bench`), and AlphaArena sends one env per request. The
  `value` bot takes a few milliseconds per move, `alphabeta` seconds. Use several actors rather than many
  envs per actor.
- **Game length.** Random games take about 2,300 decisions at four seats (up to about 6,000), games of the
  `value` bot about 330; `eval.max_steps` is 12,000.
- **Reproducibility of bots.** `run.sh` fixes `PYTHONHASHSEED`, because some library bots break ties in
  set order. Started any other way, frames and random play are still reproducible, bot choices may not be.
- **Not in the suites.** There is no `benchmarks/cases/catanatron.toml` and it is not part of `uv run aa test`
  or the cross-game validation, because it needs an optional install.
  [simulator-onboarding.md](simulator-onboarding.md) section 5 describes how to register it locally.
- **Workspace.** `games/*` is a Cargo workspace glob, so the root `Cargo.toml` excludes
  `games/catanatron`, which is not a Rust crate.
