# Hextrade: AlphaArena's multiplayer example game

An original hex trading game for 3 or 4 players, written in Rust on the shared simulator crate
[`aa-sim`](../../crates/aa-sim), and a complete multiplayer simulator for the AlphaArena protocol
([docs/protocol.md](../../docs/protocol.md)). AlphaArena loads it in-process through its C interface
(`target/release/libaa_hextrade.so`), and it ships a native out-of-process server
(`target/release/hextrade-server`). It is the test bed for multiplayer self-play (PRD P8, section 5.7): one network
plays every seat, every frame is encoded from the acting seat's perspective, and decisions move between
seats (other seats answer trade proposals).

The rules, names, resources, buildings and mechanics are original to this game.

```bash
cargo build --release -p aa-hextrade                              # the library and hextrade-server (or: uv run aa build)
cargo test -p aa-hextrade                                         # rules, perspective, every frame through aa-sim
cargo test -p aa-hextrade balance_table -- --ignored --nocapture  # quick balance table in Rust
cargo test -p aa-hextrade room_above -- --ignored --nocapture     # bot variants against the reference bot
./alphaarena check configs/hextrade.toml --games 500             # the framework's protocol check
uv run aa tools                                                        # builds the two below
target/release/hextrade-balance                                   # scores by seat and policy, 3 and 4 seats
target/release/hextrade-bench                                     # env-steps per second
```

## Rules

Merchants race to build trading posts on a river delta and to fill the guilds' contracts.

**The board.** 20 hexes in 4 rows of 5 (odd rows shifted half a hex right). Four terrains, 5 hexes each,
each yielding one resource: **marsh** gives **reed**, **saltpan** gives **salt**, **copperhill** gives
**copper**, **grove** gives **silk**. Each hex carries a number from 2 to 6 (four hexes of each). Terrains
and numbers are dealt at random for every game, with no two neighboring hexes sharing a number, so how
much of each resource a board yields differs from game to game. Posts stand on hex corners (58 **sites**),
trails run along hex sides (77 **edges**).

**Dice.** At the start of every turn the seat whose turn it is rolls two dice.
- If they differ, the **higher die** names the producing number: every hex with that number that is not
  flooded gives one card of its resource to the owner of each post on its corners, and one more to the
  owner of its workshop. A hex numbered n produces with chance 2(n-1)/36 per roll (6: 10/36, 2: 2/36).
- **Doubles are a storm**: nothing produces. The old flood recedes and the hexes with the doubled number
  **flood**; they produce nothing until the next storm. The market price of every resource whose land
  just flooded rises by 1. (Double ones only make the flood recede.)

**Setup.** In a snake that starts with the last seat (seats n-1 ... 0, then 0 ... n-1), each seat places a
post on any open site (one with no post on it or next to it) and a trail on an edge at that post. Then
each seat, in turn order, picks its **provisions in secret**: two cards of its choice (10 choices). Every
seat starts with one card of each resource; every seat after the first is also dealt one extra card at
random, in secret, to make up for moving later. Cards in hand are hidden; how many a seat holds is public.

**A turn.** After the roll the seat may do any of these, in any order and as often as it can pay:

| Action | Cost | Effect |
|---|---|---|
| Trail | 1 reed + 1 copper | On a free edge that continues the seat's network (from one of its posts, or from an end of one of its trails that has no other seat's post on it). At most 12. |
| Post | 1 reed + 1 salt + 1 silk | On an open site at one of the seat's trails. **1 point.** At most 6. |
| Workshop | 2 salt + 2 copper + 1 silk | On a hex with no workshop that has one of the seat's posts on a corner: its owner gets one extra card each time the hex produces. **1 point.** At most 3. |
| Fulfil a contract | the contract's cards | Score its points; the next contract from the deck takes its place. |
| Market | the price, in cards of one other resource | Buy one card. Its price then rises by 1. |
| Propose a trade | — | At most 2 proposals a turn (below). |
| End the turn | | |

**Contracts.** Three contracts lie face up, from a deck of 24: for every ordered pair of resources
(a, b), an *order* (3 a + 1 b, 1 point) and a *charter* (4 a + 2 b, 2 points). Anyone may fulfil a face-up
contract on their turn.

**Market.** Each resource has a price from 2 to 5 (start 3): the number of cards of one other resource
paid for one card of it. A purchase raises the price by 1, a storm that floods the resource's land raises
it by 1, and at the start of each round every price moves one step back towards 3.

**Trading.** On its turn a seat may propose a trade from a fixed menu of 36 offers: give 1 X for 1 Y,
2 X for 1 Y, or 1 X for 2 Y (X and Y different resources; the proposer must hold what it gives). Every
other seat that holds what is asked answers in turn order, each its own decision: accept or refuse (a
seat that cannot pay refuses without being asked). If any accepted, the proposer then trades with one of
them or cancels. Answers are public.

**End.** The first seat to reach **10 points** wins at once (score 1, the others 0). Points only come on
a seat's own turn (posts, workshops, contracts). If nobody has 10 points after **25 rounds**, the seats
with the most points share the win equally.

**How it differs from the commercial game it resembles.** It is in the genre of dice-driven hex resource
games, but none of its parts are copied: four resources of its own; a rectangular 20-hex board with
numbers 2-6 rolled per game; production by the *higher* of two dice with doubles as storms that flood a
number and move market prices (no robber, no discarding); workshops built on hexes rather than upgraded
settlements; public contracts instead of development cards or longest-road / largest-army bonuses; a
market with prices that move with demand instead of fixed bank rates and harbours; a fixed trade menu
with answers in turn order; secret provisions; and an immediate win at 10 points.

## The reference bot

A greedy player for any seat (`src/bot.rs`): setup posts by expected production plus a small bonus for
resources it lacks, trails towards the best open site, provisions for what it produces least. On its
turn: a post if it can (best site), else a contract (most points), else a workshop (best hex), else a
trail when no site is in reach. Otherwise it picks its cheapest goal, proposes a 1:1 trade of a spare card
for a missing one when 2 or fewer cards are missing (then 2:1 when 1 is missing), and uses the market
when 2 or fewer are missing or it holds 10 cards. It accepts a trade that pays with a spare card for one
it needs (or 2 for 1), never from a seat within 2 points of winning, and picks the accepting seat with the
fewest points. It is a pure function of the state, fast (about half a microsecond per call) and never
stalls: every move spends cards or one of the limited proposals.

Its knobs are in `bot::Style`; `room_above` plays variants in one seat against reference bots. Simple
changes to its own knobs do not beat it, and taking a skill away costs a lot (no trading: 0.26 at three
seats; no market: 0.25; naive setup: 0.00), but a better setup heuristic does: weighting each resource's
production by its scarcity on the board scores **0.376 ± 0.009 at three seats** (fair 0.333) and
**0.285 ± 0.008 at four** (fair 0.25), 3000 games each. So a learned policy has room above it.

## Balance

4000 games per row (seeds 0-3999), measured with `tools/balance.py`, the Python predecessor of
`hextrade-balance`:

| Row | Seats | Score of the bot seat | Score by seat (0, 1, ...) | Decisions / game | / seat | Rounds | Round cap | Trades / seat | Contracts / seat |
|---|---|---|---|---|---|---|---|---|---|
| bot vs random | 3 | 1.000 (fair 0.333) | 1.000 in every seat | 131 | 43.6 | 7.7 | 0% | 2.7 | 1.1 |
| bot vs bot | 3 | | 0.354, 0.333, 0.314 | 130 | 43.3 | 8.1 | 0% | 1.7 | 2.2 |
| random vs random | 3 | | 0.301, 0.343, 0.356 | 404 | 134.8 | 23.0 | 53.5% | 9.2 | 0.9 |
| bot vs random | 4 | 1.000 (fair 0.250) | 1.000 in every seat | 176 | 44.0 | 6.0 | 0% | 3.1 | 1.0 |
| bot vs bot | 4 | | 0.254, 0.251, 0.250, 0.246 | 170 | 42.6 | 6.5 | 0% | 1.9 | 2.2 |
| random vs random | 4 | | 0.244, 0.242, 0.245, 0.269 | 575 | 143.8 | 19.1 | 11.9% | 11.2 | 1.1 |

(4000 games give a standard error of about 0.007 per seat.) In bot-vs-bot games a seat ends with about
8 points: 3.8-4.1 posts, 1.1 workshops and 2.2 contracts, from about 34 cards of production.

- **Reference bot vs random play** (one seat, rotating): it wins every game.
- **Reference bot in every seat**: each seat near its fair share; the first-player advantage is +0.02 at
  three seats (seat 0: 0.354) and none to speak of at four. The snake starting from the last seat and
  the extra card for seats after the first are what even it out: with a plain snake from seat 0 and no
  extra card, seat 0 scored 0.42 of the 3-seat games and 0.35 of the 4-seat games.
- **Random play**: half the 3-seat games and an eighth of the 4-seat games run to the round cap; the
  rest still reach 10 points through random building and contracts. Games take 400-575 decisions (at
  most about 900).

Throughput (measured with `tools/bench.py`, the predecessor of `hextrade-bench`; step_many +
encode_into, random actions): about 330,000 env-steps per
second on one thread with 256 envs (3 us per step and frame), about 2 million with 8 threads and 1024
envs; `reference_actions` adds about 0.5 us per call.

## Planning

The game declares `sample_hidden`, `state_key`, `observation_key` and `heuristic_value`
([docs/planning.md](../../docs/planning.md)); it has no `terminal_proof`. The only hidden information
is which resources the other seats hold (their card totals are public). Every seat's public history
puts bounds on its hand: paying a cost shows it held at least that, an accepted or offered trade shows
the cards involved, a refusal for lack of cards shows it held fewer. The game keeps these bounds per
seat, and `sample_hidden` deals each other seat a hand of its public size within them, from the seed;
the acting seat's own hand, the board and the bounds are unchanged, and the dice to come are reseeded.
When no hand fits the bounds the sample is declined. `heuristic_value` is each seat's share of the
public points.

## Schema

`./alphaarena schema configs/hextrade.toml --raw FILE` writes it in full. Every frame is from the acting
seat's perspective (`to_play`).

| Entity type | Count | Id | Fields |
|---|---|---|---|
| `game` | 1 | | phase (setup_post, setup_trail, provisions, main, answer, choose), round, rounds_left, players, target, proposals_left, high_die, low_die, storm, flood (the flooded number), deck |
| `seat` | 3-4 | | `rel` (0 = the acting seat, 1 = next in turn order, ...), points, cards (total), posts, workshops, trails, contracts, trades, market_buys, to_move, answer (to the current proposal: not asked, being asked, accepted, refused), income *(hint `production`)*, points_to_go *(hint `race`)*, **reed, salt, copper, silk (privileged)** |
| `resource` | 4 | resource | held (the acting seat's own cards), price, income *(production)*, supply *(production)*, flooded, demand *(hint `plans`)* |
| `hex` | 20 | terrain | number, chance *(production)*, flooded, workshop (owner), workshop_seat (ref seat), row, col, my_posts, other_posts, can_workshop |
| `site` | 58 | | hex_a, hex_b, hex_c (ref hex), owner, owner_seat (ref seat), open, reachable, production *(production)* |
| `edge` | 77 | | site_a, site_b (ref site), owner, owner_seat (ref seat), buildable |
| `contract` | 0-3 | contract | reed, salt, copper, silk (cost), points, missing *(plans)* |
| `proposal` | 0-1 | offer | give, give_count, get, get_count, proposer (ref seat), accepted, mine — only while a proposal is answered or settled |

- **Board graph** as refs: a site points at the (up to three) hexes around it, an edge at its two sites.
  Seat entities are written in turn order from the acting seat, so a seat entity's index is its `rel`;
  every owner is both a category (`0` nobody, `1 + rel`) and a ref to that seat entity.
- **Hidden information**: other seats' cards appear only in the privileged `seat.reed/salt/copper/silk`
  fields (the value head sees them, the policy does not); the acting seat's own cards are
  `resource.held`. Provisions and the catch-up card are secret, so cards are not deducible from public
  play. Tests change a seat's cards (same total) and check that no other seat's non-privileged inputs
  change.
- **Hint groups**: `production` (expected cards per roll of seats, resources, hexes, sites, and of an
  action), `race` (points to go), `plans` (cards missing for each contract, demand), `previews` (action
  fields: points, income gain).

| Action type | Slots / id | |
|---|---|---|
| `post` | site | setup and play |
| `trail` | edge | setup and play |
| `workshop` | hex | |
| `fulfil` | contract | |
| `market` | buy: resource, pay: resource | |
| `propose` | id: offer (36 names, e.g. `give_2_salt_for_1_silk`) | |
| `accept`, `refuse` | proposal | asked of a seat whose turn it is not |
| `trade_with` | seat | the proposer picks one accepting seat |
| `cancel` | | |
| `provisions` | id: provisions (10 names, e.g. `reed_silk`) | |
| `end_turn` | | |

Action fields: points, cards_paid, cards_gained, income_gain. `max_actions` = 207 (every site, edge and
hex, plus contracts, market pairs, offers and end_turn; real frames hold far fewer).

Outcome scalars, per seat: points, posts, workshops, trails, contracts, trades, market_buys, produced,
decisions, rounds.

Settings: `players` (3 or 4, default 4), echoed as `game.players`.
