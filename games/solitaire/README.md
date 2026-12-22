# solitaire: Klondike for AlphaArena

Klondike solitaire, draw 1 and draw 3, written in Rust on the shared simulator crate
[`aa-sim`](../../crates/aa-sim) as a complete simulator for the AlphaArena protocol
([docs/protocol.md](../../docs/protocol.md)). AlphaArena loads it in-process through its C interface
(`target/release/libaa_solitaire.so`), and it ships a native out-of-process server.
Next to the [deckbuilder](../deckbuilder) it adds what the PRD asks of it: hidden cards and long games.

```bash
cargo build --release -p aa-solitaire                             # the library, solitaire-server, solitaire-search (or: uv run aa build)
cargo test -p aa-solitaire                                        # rules, bot, hidden cards, every frame through aa-sim
cargo test --release -p aa-solitaire balance_table -- --ignored --nocapture   # win rates, quickly, in Rust
cargo test --release -p aa-solitaire limits_table -- --ignored --nocapture    # how the limits were chosen
./alphaarena check configs/solitaire.toml --games 1000           # the generic protocol check
uv run aa tools                                                        # builds the three below
target/release/solitaire-balance                                  # win rates: random vs reference bot
target/release/solitaire-bench                                    # env-steps per second
target/release/solitaire-search-report                            # search and proof audit (below)
```

## Rules

Standard Klondike. 52 cards; seven tableau piles of 1 to 7 cards, the top card of each face up; the other
24 cards form the stock.

- **Stock and waste.** `draw` turns the top 1 or 3 cards of the stock (the setting `draw`, 1 to 3;
  1 and 3 are the usual games) onto the waste, fewer if the stock has fewer. Only the top waste card can
  be played. When the stock is empty, `recycle` turns the waste over into a new stock in the same order,
  as often as the rules below allow (unlimited passes otherwise).
- **Foundations** build up by suit from ace to king. A card on a foundation may come back down to the
  tableau.
- **Tableau** piles build down in alternating colours. Any face-up card can move together with all the
  cards on top of it; only kings (with what is on them) go to an empty pile. A face-down card turns up
  when it becomes the top of its pile.
- **Win**: all 52 cards on the foundations. Once the stock and the waste are empty and every tableau card
  is face up, the game is won at once (**auto-complete**): the lowest card left is then always on top of
  its pile and fits its foundation, so the rest cannot fail.

### Pointless moves left out

None of these changes which positions can be reached; they only remove choices that change nothing or
are symmetric to another:

- Each foundation belongs to a suit, so an ace has one foundation move, not one per empty foundation.
- A king that can move to an empty tableau pile is offered the first empty pile only.
- A king at the bottom of a pile with nothing under it is not offered a move to another empty pile.
- The move that would exactly undo the previous move (the same cards straight back, when the move turned
  nothing up and did not come from the waste) is not offered, unless it is the only legal action.

### Keeping every game finite

Solitaire allows endless play (a card moved back and forth, the stock turned over and over). Four rules
end every game. They use **progress**: a face-down tableau card turned up, a card leaving the waste, or
more cards on the foundations than ever before in this game. Each of these can happen only a bounded
number of times (21, 24 and 52).

1. **Closed stock.** After two passes in a row through the stock without progress, the waste cannot be
   turned over again until there is progress. The first pass may be spent learning the stock (it is
   unseen until then); after that the player knows every stock card, and board moves do not depend on
   where the stock stands, so anything a third idle pass could achieve the second could have.
2. **Stuck.** A game with no legal action left is lost.
3. **Idle limit.** A game with 75 decisions in a row without progress is lost. Two whole passes through a
   full stock at draw 1 take 49 decisions; the reference bot's longest stretch in a won game is 53.
4. **Decision limit.** A game reaching 300 decisions is lost. The reference bot's wins take about 117
   decisions at draw 1 and 103 at draw 3, and its longest win in 4,000 games took 281. Random play's
   rare wins mostly take longer: with a 1,000-decision limit random play would win about 13% at draw 1 and
   1.4% at draw 3, mostly in games of 400 decisions or more, while the bot's win rate stays the same
   (`limits_table` prints the trade-off).

The outcome scalar `end_reason` says which ending it was (0 won, 1 stuck, 2 idle limit, 3 decision
limit, 4 proved dead when early detection is enabled).

### Hidden information

The identity of every card the player has not seen: the face-down tableau cards, and the stock cards
until the waste is first turned over. The encoding gives the player **perfect memory**: a card seen once
stays known (every waste card is seen when drawn, even at draw 3, so after the first pass the whole
stock and its order are known). An unseen card goes out with the id `hidden`, suit and colour `unknown`,
rank 0 and only positional information (including projected waste tops); its true suit and rank are in
the privileged fields `true_suit` and `true_rank`, which only the value head sees. Cards go out pile by
pile, so entity order shows nothing either, and no action or action field depends on an unseen card. The
tests check this directly: dealing the unseen cards differently leaves every non-privileged value of the
frame unchanged.

The same boundary drives planning (`src/plan.rs`, [docs/planning.md](../../docs/planning.md)): the game
declares all five planning capabilities. `sample_hidden` deals the unseen cards again from a seed and
keeps every card the player has seen where it is; `observation_key` hashes exactly what the player
knows, `state_key` the true layout; `terminal_proof` reports a loss only when it is certain from the
visible cards (a dead position, or a closed stock with no progress left), and says "unknown"
otherwise; `heuristic_value` is a quick estimate from foundation progress and face-down cards.

## Reference bot

`reference_actions` follows common priority rules, one decision at a time, from what the player sees:

1. safe foundation moves (aces, twos, and cards both lower cards of the other colour are already up for);
2. moves that turn up a face-down card, from the pile with the most face-down cards;
3. the waste card to the tableau or its foundation;
4. a foundation card back to the tableau when the waste card then fits on it;
5. a tableau move that uncovers a card for its foundation;
6. emptying a pile only when a king is waiting for it;
7. draw, or turn the waste over;
8. other foundation moves; anything else only when nothing above is left.

It plans nothing ahead and does not use what it remembers of the stock.

## Balance

4,000 seeds per row (seeds 0 to 3,999; ± is one standard error), measured with `tools/balance.py`, the
Python predecessor of `solitaire-balance`:

| Player | Draw | Win rate | Decisions per game | Decisions per win | Cards on foundations | Face-down cards turned up |
|---|---|---|---|---|---|---|
| Random legal play | 1 | 1.2% ± 0.2 | 276 | 270 | 6.4 | 11.4 |
| Random legal play | 3 | 0.2% ± 0.1 | 184 | 253 | 3.9 | 7.7 |
| Reference bot | 1 | 50.9% ± 0.8 | 139 | 117 | 31.2 | 15.9 |
| Reference bot | 3 | 17.1% ± 0.6 | 118 | 103 | 14.3 | 10.9 |

Most of the bot's lost games end at the idle limit after it runs out of useful moves (draw 1: 1,942 idle
limit, 15 stuck, 8 at the decision limit; draw 3: 3,107, 211 and 0).

**Published figures, for orientation** (approximate; rules differ in details such as foundation
back-moves, partial pile moves, and finishing with a solver once every card is face up):

| Figure | Rules | Source |
|---|---|---|
| About 90.5% (90.480% ± 0.116) of deals winnable at draw 1, about 82% (81.945% ± 0.084) at draw 3 | Thoughtful (all cards known to the solver), unlimited passes, kings only to empty piles, foundation back-moves allowed; exhaustive solver on 10⁶ deals | C. Blake and I. P. Gent, "The Winnability of Klondike Solitaire and Many Other Patience Games", *JAIR* 85 (2026), doi:10.1613/jair.1.17167, [arXiv:1906.12314](https://arxiv.org/abs/1906.12314) |
| Human expert about 36.6%; a priority-rule heuristic about 13% | Thoughtful, draw 3 | X. Yan, P. Diaconis, P. Rusmevichientong and B. Van Roy, "Solitaire: Man Versus Machine", NIPS 17 (2004), [paper](https://papers.nips.cc/paper_files/paper/2004/file/48c3ec5c3a93a9e294a8a6392ccedeb4-Paper.pdf) |
| Random play about 7.1%, a greedy priority player about 13%, the best Monte-Carlo planner about 37% | Hidden cards, draw 3, unlimited passes; finished by a solver once every card is face up | R. Bjarnason, A. Fern and P. Tadepalli, "Lower Bounding Klondike Solitaire with Monte-Carlo Planning", ICAPS 2009, [paper](https://web.archive.org/web/20210924183919/https://www.aaai.org/ocs/index.php/ICAPS/ICAPS09/paper/viewFile/724/1090) |
| Random play that always takes safe moves about 20% (draw 1) and 10% (draw 3); MCTS about 63% and 44% | Hidden cards, unlimited passes (a bachelor's thesis, not peer reviewed) | D. G. Milas, "Playing Klondike Solitaire variants with stochastic simulations", TU Berlin (2025), [thesis](https://doc.neuro.tu-berlin.de/bachelor/2025-BA-DominikMilas.pdf) |

The bot's draw-3 rate sits near the published greedy players; random play wins less here than in the
literature because of the decision and idle limits (and, in Bjarnason et al., the solver finish). The gap
between the bot and the winnable share (about 51% against 90% at draw 1, 17% against 82% at draw 3) is
the room a trained agent has.

## Schema in brief

`./alphaarena schema configs/solitaire.toml --raw FILE` writes the full schema (game `klondike`), with a
description on every field.

| Entity type | Capacity | Id from | Fields |
|---|---|---|---|
| `table` | 1 | — | draw (cat: 1/2/3), decisions, idle, passes, pass_progress, last_pass_progress, foundation_cards, face_down, unseen, **max_found** (history) |
| `pile` | 13 | `pile` (stock, waste, foundation_clubs .. foundation_spades, tableau_1 .. tableau_7) | kind (stock, waste, foundation, tableau), count, face_down, unknown, top_rank |
| `card` | 52 | `card` (`ace_clubs` .. `king_spades`, and `hidden`) | location, pile (ref → pile), depth, face_up, known, suit, colour, rank, **movable**, **foundation_next** (hint group `playable`), **draws_to_top** (hint `stock`), *true_suit*, *true_rank* (privileged), **next_pass_top**, **top_if_played** (stock_access) |

Every pile is always present, so a move can point at an empty pile; every card is always present, pile by
pile from the bottom up.

| Action type | Slots | Used for |
|---|---|---|
| `draw` | — | turn up to `draw` cards from the stock |
| `recycle` | — | turn the waste over (stock empty) |
| `move` | card, to (pile) | move the card and everything on top of it to a foundation or a tableau pile; the card is the bottom of what moves |

Action fields: cards_moved; **reveals**, **empties** (hint group `reveal`); **safe** (hint `foundation`);
**exposes_playable** (hint `playable`: the card the action uncovers is known and can then move on);
**progress** (hint `progress`: the action counts as progress for the limits). `max_actions` is 32 (at most
23 can be legal at once). Single-player: `to_play` is always 0, `scores[:, 0]` is 1 for a win and 0
otherwise, and the outcome scalars `scalars[:, 0, :]` are foundation_cards, revealed, moves, passes,
end_reason. Capabilities: all ten (five base, five planning); `describe` draws the table as text, unseen cards as `##`.

## Bindings

Both come from `aa-sim`; `src/lib.rs` implements `aa_sim::Game` and invokes `aa_sim::export_c_abi!`:

- **C interface** (protocol 5.3): the `aa_*` functions of `target/release/libaa_solitaire.so`, which
  `configs/solitaire.toml` loads (`kind = "capi"`). Options: `{"threads": N}`, `{"validate": true}`.
- **Server** (`src/bin/solitaire-server.rs`, protocol 6): `solitaire-server --stdio` or
  `solitaire-server --socket PATH [--once]`.

Speed (measured with `tools/bench.py`, the predecessor of `solitaire-bench`; random legal actions):
about 0.7 million env-steps per second on one core for `step_many` + `encode_into` with 256 envs (1.4 µs per step, the same at draw 3 and with the reference
bot), and about 2.4 million with `{"threads": 4}` and 2,048 envs. A frame holds 66 entities (52 cards),
so a step costs about four times the deckbuilder's.

### Public information and training experiments

The schema includes two optional hint groups. The shipped config drops both at the model input.
Rebuild with `uv run aa build` after changing Rust. Checkpoints load fields
by name. Use the same hint selection during training and evaluation to retain learned weights.

- `stock_access` marks which cards would top the waste next pass or after playing the current top.
  The action fields `access_playable`, `access_gain` and `access_loss` count known, reachable cards
  with a destination after the move and changes relative to the current board. A newly revealed
  card cannot qualify or supply a destination. These are projections without subsequent waste plays.
- `history` exposes the highest foundation count and the number of times each action was taken on
  this visible layout in the last 75 decisions. Enable `memory=1` for repeat counts. The layout
  ignores timers and undo restrictions. Repetition is evidence of a loop, never proof of a loss.
- `dead_position_detection=1` ends a game early if a relaxed tableau and stock reachability check
  proves a blockage. With an empty, closed stock it also checks every eighth idle move for a way
  to progress, allowing immediate undo. Reaching 64 layouts without exhausting the frontier is
  inconclusive. Ordinary wins and game limits take precedence. Changing termination can change
  discounting and terminal bonuses. Use undiscounted win-only scoring to compare game outcomes.

Enable both input groups with these overrides on train and eval.

```bash
--set 'hints.disable_groups=[]' --set settings.train.memory=1 --set settings.eval.memory=1
```

For an inference-only loop penalty add `--set eval.repeat_penalty=10 --set settings.eval.memory=1`.
It works with history inputs dropped. Keep greedy EMA as a separate benchmark. Use `--sample`
to measure sampled play with reproducible per-deal noise.

### Search and proof audit

```bash
uv run aa tools          # solitaire-search (Rust) and solitaire-search-report
target/release/solitaire-search-report CHECKPOINT --draw 3 --seed-start 75000 \
  --games 100 --worlds 8 --holdout-worlds 16 --stride 10 --play-search --details positions.jsonl
```

`solitaire-search-report` is the report script (formerly `tools/search.py`); `solitaire-search` is the Rust
search binary it drives. The checkpoint is a native `.aa` checkpoint.

The tool replays greedy actions, checks for wins cut off by the proof and counts saved decisions.
Use `--skip-counterfactuals` for just this check, optionally with complete search games.
The checkpoint uses the supplied config and accepts the same `--set` input overrides as eval.
The replay always runs standard termination rules alongside the proof check.
Search samples unseen identities without replacement. Every candidate faces the same sampled deals
and continuation randomness. The bot plays each continuation with 5% random moves. Search maximizes
wins, then cards revealed, peak foundation count, reference preference and finally action order.
Complete search games use this policy alone. Local comparisons use separate holdout worlds and
also replay the actual deal with the reference bot after each candidate. Only the diagnostics see
the actual continuation. Exact snapshot hints are blocked in this config because they can expose
unseen cards. They are unsuitable for fair evaluation.
