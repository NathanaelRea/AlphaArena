# deckbuilder: AlphaArena's example game

A small single-player deckbuilder run, written in Rust, and a complete simulator for the AlphaArena
protocol ([docs/protocol.md](../../docs/protocol.md)). It is loaded in-process through PyO3
(`aa_deckbuilder`), exposes the same calls as a C interface from the same library, and ships a native
out-of-process server. It is small enough to train in minutes and is the template for writing a new
simulator.

```bash
uv sync --reinstall-package aa-deckbuilder                       # build + install the Python module
uv run pytest tests/test_deckbuilder.py                          # protocol tests (all three bindings)
cd games/deckbuilder && cargo test --release                     # rules, RNG, snapshots, C interface
uv run python games/deckbuilder/tools/balance.py --seeds 4000    # win rates: random vs reference bot
uv run python games/deckbuilder/tools/bench.py --envs 256        # env-steps per second
cargo build --release --bin deckbuilder-server                   # the out-of-process server
```

## Rules

**The run.** Nine floors, fixed in shape; which fights appear is rolled from the seed:

| Floor | 0 | 1 | 2 | 3 | 4 | 5 | 6 | 7 | 8 |
|---|---|---|---|---|---|---|---|---|---|
| Node | fight (easy) | fight (easy) | fight | path: fight or **elite** | rest | fight | path: fight or **elite** | rest | **boss** |

- You start with 70 HP and 10 cards (5 Strike, 4 Defend, 1 Bash). HP carries over between fights; you
  heal 4 HP after each fight won.
- After each fight: a **card reward**, pick one of three cards or skip. Elites drop upgraded cards with
  better rarity, and each elite beaten gives **+1 strength at the start of every later fight**.
- **Path choice** (floors 3 and 6): a normal fight or an elite.
- **Rest sites**: heal 30% of max HP, upgrade a card, or remove a card.
- The boss (slime boss or guardian) is rolled at the start and shown from the first decision. Beating it
  wins the run; dying anywhere loses it.

**Combat.** 3 energy and 5 cards each turn (hand limit 10; the discard pile is reshuffled when the draw
pile runs out). Play cards, then end the turn; the enemies then do what their **intents** showed.
Block absorbs damage and is removed at the start of your turn. Statuses: strength (+damage per hit),
dexterity (+block), vulnerable (take 50% more attack damage), weak (deal 25% less), frail (25% less
block from cards), poison (lose HP each turn, then it drops by 1). Debuffs count down at the end of
each round. Exhausted cards are gone for the combat; ethereal cards exhaust if still in hand at the
end of the turn. A fight that reaches turn 40 is lost.

**Cards (35).** Starter: strike, defend, bash. Status cards enemies add: wound, slimed, dazed.
Common: cleave, iron_wave, pommel_strike, shrug_it_off, twin_strike, clothesline, headbutt (choose a
discard to put on top of the draw pile), sword_boomerang (random targets), deadly_poison, neutralize,
backflip. Uncommon: inflame, metallicize, uppercut, carnage, noxious_fumes, bouncing_flask, catalyst,
burning_pact (choose a card to exhaust), armaments (choose a card to upgrade), disarm, seeing_red,
feel_no_pain. Rare: demon_form, impervious, limit_break, offering, bludgeon, barricade. Each card's
numbers and text are in `src/content.rs`.

**Enemies (12)**, each showing its next move: jaw_worm, cultist (ritual), louse (curls up when hit),
acid_slime and spike_slime (add slimed cards, weak, frail), fungi_beast (vulnerable on death), slaver;
elites gremlin_nob (gains strength whenever you play a skill), lagavulin (asleep with metallicize;
wakes up stunned if hurt), three sentries (artifact, dazed); bosses slime_boss (splits into two slimes
at half HP) and guardian (shifts into a thorny defensive mode after taking enough damage). Most normal
enemies roll their moves at random with no-repeat rules; the next move is rolled in advance and sent as
a privileged field.

**Hidden information and chance**: the draw pile order, the enemies' rolled next moves, shuffles,
random targets, enemy HP rolls, card rewards and the encounters of the run.

**Ascension** (setting `ascension`, 0..5, cumulative): 1 elites and bosses +5% HP; 2 normal enemies
start with 1 strength; 3 max HP 65; 4 heal 2 after fights and 25% at rest sites; 5 normal enemies +10%
HP and a wound in the starting deck.

**Reference bot** (`reference_actions`): blocks what the intents will deal, takes kills, otherwise
spends energy on the best immediate damage. It plans nothing across turns (powers get a flat value), takes
the highest card on a fixed damage-first list, never skips, never fights elites, heals below half HP
and otherwise upgrades, and never removes cards.

**Balance** (`tools/balance.py`, 4000 seeds per row):

| Ascension | 0 | 1 | 2 | 3 | 4 | 5 |
|---|---|---|---|---|---|---|
| Random legal play | 0.0% | 0.0% | 0.0% | 0.0% | 0.0% | 0.0% |
| Reference bot | 33.8% | 26.1% | 15.9% | 9.7% | 3.4% | 0.8% |

Random games last about 30 decisions; reference-bot games about 94 (75 at ascension 5). The bot reaches
the boss in about 98% of runs at ascension 0 and wins 37% against the slime boss and 30% against the
guardian. A quarter of its guardian losses leave the boss under 18 HP, and small planning changes beat
it: fighting elites at 80% HP or more and playing powers early in a fight together raise its win rate
from 33.8% to 40.0% (`cargo test --release headroom -- --ignored --nocapture`).

## Schema in brief

`aa_deckbuilder.schema()` returns the full schema with a description on every field.

| Entity type | Capacity | Id from | Fields |
|---|---|---|---|
| `player` | 1 | — | hp, max_hp, block, energy, strength, dexterity, vulnerable, weak, frail, phase, select_mode, floor, fight, turn, fights_won, elites_won, ascension, boss, deck_size, draw_count, discard_count, **incoming_damage**, **unblocked_damage** (hint group `threat`) |
| `card` | 40 | `card` | zone (hand, draw, discard, exhaust, limbo, deck, offer), cost, upgraded, card_kind, rarity, damage, hits, block, magic, exhaust, ethereal, targeted, playable, *draw_position* (privileged) |
| `enemy` | 4 | `enemy` | hp, max_hp, block, strength, vulnerable, weak, poison, intent, intent_damage, intent_hits, *next_intent* (privileged) |
| `power` | 24 | `power` | amount, owner_player (ref → player), owner_enemy (ref → enemy) |

In combat the cards are the combat piles; outside combat they are the deck and the reward offer. The
draw pile is sent sorted by card, so its order shows only in the privileged `draw_position`.

| Action type | Slots | Used for |
|---|---|---|
| `end_turn` | — | combat |
| `play_card` | card, target (enemy, optional) | combat; identical cards in hand give one action |
| `select_card` | card | the choice a card asks for (burning_pact, armaments, headbutt) |
| `pick_card`, `skip_reward` | card / — | card reward |
| `choose_path` | — (id from name list `path`: normal, elite) | path choice |
| `rest`, `upgrade_card`, `remove_card` | — / card / card | rest site |

Action fields: damage, block, poison, kills, heal (hint group `previews`) and cost. `max_actions` is
64. Outcome scalars: floor, fights_won, elites_won, hp_left, decisions. Capabilities: all five.

## Bindings

- **PyO3** (`src/python.rs`, protocol 5.1): `aa_deckbuilder.schema()`, `aa_deckbuilder.Simulator(n_envs,
  options="{}")`, `PROTOCOL_VERSION`. Options: `{"threads": N}` runs batched calls on N threads. Arrays
  must have exactly the protocol's dtypes and be C-contiguous; batched calls release the GIL.
- **C interface** (`src/capi.rs`, protocol 5.3): the `aa_*` functions, exported from the same library:
  `ctypes.CDLL(aa_deckbuilder._native.__file__)`. Text and bytes come back with the "returns the length
  needed" convention, followed by a NUL when there is room. `aa_last_error(NULL, -1, ...)` says why
  `aa_new` returned NULL.
- **Server** (`src/bin/deckbuilder-server.rs`, protocol 6): `deckbuilder-server --stdio` or
  `deckbuilder-server --socket PATH [--once]`, all 14 opcodes, one simulator per connection.

Speed (one core, 256 envs, random legal actions): about 5 million env-steps per second for
`step_many` + `encode_into` (0.2 µs per step), about 4 million end to end including the Python loop
(`tools/bench.py`).

## Use this as a template for a new simulator

The layers are separate, so a new game replaces the rules and keeps the plumbing:

1. **Rules** (`content.rs`, `game.rs`): a `Clone` game state with its own seeded RNG (no global
   randomness, no hash-map iteration order), a list of legal actions at each decision point, and
   `apply(index)` that advances to the next decision point. A clone is a snapshot.
2. **Schema** (`schema.rs`): entity types, fields, action types and name lists, written once as JSON.
   Keep the field order in one place and test the counts against the encoder.
3. **Frames** (`encode.rs`): one function walks the state and emits entities (grouped by type, in schema
   order) and actions to a `Sink`. Three sinks give `encode_into` rows, binary frames and JSON frames,
   so the formats cannot drift apart. Send hidden information only in `privileged` fields, and make sure
   the entity order does not leak it.
4. **Batching and errors** (`sim.rs`): envs, snapshots by handle, call errors versus game errors. A game
   error (invalid action, stepping a finished game, a panic in the rules, a frame over capacity) ends
   that game with result -1 and a message, and never crosses the boundary.
5. **Bindings** (`python.rs`, `capi.rs`, the server): thin wrappers over `Sim`. A simulator in another
   language (C#, C++) can implement only the server's message loop (protocol 6) or the C functions
   (5.3) and get the same behaviour.
6. **Check it**: `tests/test_deckbuilder.py` plays 1,000 seeds and compares `encode_into`, binary and
   JSON frames on every frame with `alphaarena.frames.validate_row`, and checks determinism, snapshots,
   errors and all three bindings. `alphaarena check CONFIG` runs the generic version for any simulator.
