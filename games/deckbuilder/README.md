# deckbuilder: AlphaArena's example game

A small single-player deckbuilder run, written in Rust on the shared simulator crate
[`aa-sim`](../../crates/aa-sim), and a complete simulator for the AlphaArena protocol
([docs/protocol.md](../../docs/protocol.md)). AlphaArena loads it in-process through its C interface
(`target/release/libaa_deckbuilder.so`), and it ships a native out-of-process server. It is small enough to train in minutes and is the template for writing a new simulator.

All cards, enemies and mechanics are original to this game.

```bash
cargo build --release -p aa-deckbuilder                          # the library and deckbuilder-server (or: uv run aa build)
cargo test -p aa-deckbuilder                                     # rules, bot, every frame through aa-sim
cargo test -p aa-deckbuilder balance_table -- --ignored --nocapture    # bot win rates, quick, in Rust
./alphaarena check configs/deckbuilder.toml --games 1000         # the framework's protocol check
uv run aa tools                                                       # builds the two below
target/release/deckbuilder-balance                               # win rates: random vs reference bot
target/release/deckbuilder-bench                                 # env-steps per second
```

## Rules

A warden with a hook and a lantern crosses the Hollowmere, a drowned marsh of bog creatures, hedge
witches and old clockwork.

**The run.** Nine floors, fixed in shape; which fights appear is rolled from the seed:

| Floor | 0 | 1 | 2 | 3 | 4 | 5 | 6 | 7 | 8 |
|---|---|---|---|---|---|---|---|---|---|
| Node | fight (easy) | fight (easy) | fight | path: fight or **elite** | rest | fight | path: fight or **elite** | rest | **boss** |

- You start with 70 HP and 10 cards (5 slash, 4 guard, 1 hook). HP carries over between fights; you
  heal 4 HP after each fight won.
- After each fight: a **card reward**, pick one of three cards or skip. Elites drop upgraded cards with
  better rarity, and each elite beaten gives **+1 strength at the start of every later fight**.
- **Path choice** (floors 3 and 6): a normal fight or an elite.
- **Rest sites**: heal 30% of max HP, upgrade a card, or remove a card.
- The boss (mire mother or iron colossus) is rolled at the start and shown from the first decision.
  Beating it wins the run; dying anywhere loses it.

**Combat.** 3 energy and 5 cards each turn (hand limit 10; the discard pile is reshuffled when the draw
pile runs out). Play cards, then end the turn; the enemies then do what their **intents** showed.
Block absorbs damage and is removed at the start of your turn. Statuses: strength (+damage per hit),
dexterity (+block per block card), vulnerable (take 50% more attack damage), weak (deal 25% less),
brittle (2 less block from each block card), poison (lose HP each turn, then it drops by 1). Debuffs
count down at the end of each round. Exhausted cards are gone for the combat; fleeting cards are
exhausted if still in hand at the end of the turn. A fight that reaches turn 40 is lost.

**Cards (34).** Each card's numbers and text are in `src/content.rs` (upgraded values in parentheses).

| Rarity | Cards |
|---|---|
| Starter | slash (6 damage), guard (5 block), hook (4 damage, 2 vulnerable; cost 1) |
| Junk (enemies, ascension) | bruise (unplayable), muck (cost 1: 2 block, exhaust), haze (unplayable, fleeting; while in hand your attack hits deal 2 less) |
| Common | sweep (6 to all), flurry (3 x3), riposte (6, twice if the target intends to attack), parry (6 block; 1 weak if the target intends to attack), maul (14 for 2; +1 energy if it kills), toxin_dart (3 damage, 3 poison), sidestep (0 cost: 3 block, draw 1), rummage (draw 2, then discard a card), flare (0 cost: 1 weak to all, exhaust), brace (5 block now and 5 next turn), pin (4 damage; the next hit on the target deals 6 more) |
| Uncommon | ember_ward (power: 3 damage to all at the end of your turn), sharpen (power: +1 strength, +1 more after each turn with 3+ attacks), stonehide (power: 2 block per skill played), fester (power: poisoned enemies gain 2 poison each turn), rupture (damage = poison + 3, then halve the poison), miasma (3 poison to all), stockpile (2 energy next turn, exhaust), cull (0 cost: exhaust a card from hand, gain 4 + 3 per energy it costs), recall (a card from the discard pile to hand), brand (9 damage, 2 vulnerable, 2 weak if the target intends to attack), lunge (0 cost: 4 damage, draw 1) |
| Rare | overdrive (power: +1 energy per turn, draw 1 fewer), reap (12 damage, tripled against an enemy at or below 30% HP), spiked_shell (power: an enemy hit your block fully absorbs costs it 6), blight (power: poison no longer decreases), sunder (remove the target's block, then 12 damage), last_stand (block = twice your missing HP, at most 20, exhaust) |

The choices a card asks for mid-play (rummage: which card to discard; cull: which card to exhaust;
recall: which card to take back) are their own decision points.

**Enemies (13)**, each showing its next move:

| Class | Enemy | What it does |
|---|---|---|
| Normal | bog_lurker | lunges, drags (weak), or submerges for 10 block, after which it always lunges |
| | drummer | beats a war drum (all enemies +2 strength), then strikes twice, and again |
| | gnat | small; bites for 5-7, +1 per other living gnat (swarm), or buzzes (vulnerable) |
| | mire_toad | its bloat grows every turn; when it dies it bursts for its bloat in damage to you |
| | smog_crawler | belches haze into your discard pile, sears, or oozes two muck into it |
| | thorn_creeper | lashes or makes you brittle; regrows 5 HP on any turn it was not hurt |
| | scrap_golem | grinds (brittle), smashes, or patches itself |
| Elite | bog_hag | hexes (two bruises shuffled into your draw pile); drains (heals the HP it takes from you); withers (-1 dexterity) |
| | stone_warden | its rune shield makes the first attack hit each turn deal nothing; pounds, quakes, fortifies |
| | spark_wisp (x3) | zaps or flickers (block, haze); when one dies the others heal 8 and gain 2 strength |
| Boss | mire_mother | spit (weak), crush, brood: two hatchlings join and each makes her hit 1 harder; they scatter when she falls |
| | iron_colossus | hammer, slam, stoke: each move adds heat (+3 damage per hit); then it vents and takes double attack damage until its next move |

Most normal enemies roll their moves at random with no-repeat rules; the next move is rolled in advance
and sent as a privileged field.

**Hidden information and chance**: the draw pile order, the enemies' rolled next moves, shuffles,
enemy HP rolls, card rewards and the encounters of the run.

**Ascension** (setting `ascension`, 0..5, cumulative): 1 elites and bosses +5% HP; 2 normal enemies
start with 1 strength; 3 max HP 65; 4 heal 2 after fights and 25% at rest sites; 5 normal enemies +10%
HP and a bruise in the starting deck.

**Reference bot** (`reference_actions`): blocks what the intents will deal, takes kills, otherwise
spends energy on the best immediate damage. It plans nothing across turns (powers get a flat value),
takes the highest card on a fixed damage-first list, never skips, never fights elites, heals below half
HP and otherwise upgrades, and never removes cards.

**Balance** (4000 seeds per row, measured with `tools/balance.py`, the Python predecessor of
`deckbuilder-balance`):

| Ascension | 0 | 1 | 2 | 3 | 4 | 5 |
|---|---|---|---|---|---|---|
| Random legal play | 0.0% | 0.0% | 0.0% | 0.0% | 0.0% | 0.0% |
| Reference bot | 32.3% | 24.3% | 16.2% | 9.2% | 2.9% | 0.8% |

Random games last about 40 decisions (30 at ascension 5) and rarely get past floor 2; reference-bot games about 103 (78 at ascension 5).
The bot reaches the boss in about 95% of runs at ascension 0 (with 43 HP on average) and beats each
boss about a third of the time (mire mother 33.5%, iron colossus 34.4%). Small planning changes beat it:
fighting elites at 80% HP or more and playing powers early in a fight together raise its win rate from
32.3% to 40.2% (`cargo test -p aa-deckbuilder headroom -- --ignored --nocapture`;
`encounter_stats` and `elite_stats` there print what each fight costs it).

## Schema in brief

`./alphaarena schema configs/deckbuilder.toml --raw FILE` writes the full schema, with a description on
every field.

| Entity type | Capacity | Id from | Fields |
|---|---|---|---|
| `player` | 1 | — | hp, max_hp, block, energy, strength, dexterity, vulnerable, weak, brittle, phase, select_mode, floor, fight, turn, fights_won, elites_won, ascension, boss, deck_size, draw_count, discard_count, **incoming_damage**, **unblocked_damage** (hint group `threat`) |
| `card` | 40 | `card` | zone (hand, draw, discard, exhaust, limbo, deck, offer), cost, upgraded, card_kind, rarity, damage, hits, block, magic, exhaust, fleeting, targeted, playable, *draw_position* (privileged) |
| `enemy` | 4 | `enemy` | hp, max_hp, block, strength, vulnerable, weak, poison, intent, intent_damage, intent_hits, *next_intent* (privileged) |
| `power` | 32 | `power` | amount, owner_player (ref → player), owner_enemy (ref → enemy) |

In combat the cards are the combat piles; outside combat they are the deck and the reward offer. The
draw pile is sent sorted by card, so its order shows only in the privileged `draw_position`. Powers
cover the less common effects: pinned, bloat, swarm, regrow, drain, rune_shield, link, brood, heat and
exposed on enemies; ember_ward, sharpen, stonehide, fester, overdrive, spiked_shell, blight, braced
(next turn's block) and stockpile (next turn's energy) on you.

| Action type | Slots | Used for |
|---|---|---|
| `end_turn` | — | combat |
| `play_card` | card, target (enemy, optional) | combat; identical cards in hand give one action |
| `select_card` | card | the choice a card asks for (rummage, cull, recall) |
| `pick_card`, `skip_reward` | card / — | card reward |
| `choose_path` | — (id from name list `path`: normal, elite) | path choice |
| `rest`, `upgrade_card`, `remove_card` | — / card / card | rest site |

Action fields: damage, block, poison, kills, heal (hint group `previews`) and cost; damage and kills
account for block, the rune shield, pinned and exposed. `max_actions` is 64. Single-player: `to_play`
is always 0, `scores[:, 0]` is 1 for a win and 0 for a loss, and the outcome scalars `scalars[:, 0, :]`
are floor, fights_won, elites_won, hp_left, decisions. Capabilities: the five base ones, and for
planning ([docs/planning.md](../../docs/planning.md)) `sample_hidden` (the draw pile is shuffled again,
unseen encounters and hidden next intents are resampled, and future chance is reseeded).
A gnat opening with Buzz has yet to show its Bite strength. The sampler rerolls that
strength until the first Bite is visible. The hand, discard pile and everything
already shown stay fixed. Other capabilities include `state_key`, `observation_key` and `heuristic_value`. It has no
`terminal_proof`.

For tests of infinite card loops, see the [rule comparison](../../docs/results/deckbuilder-rules.md).
Its optional builds use separate Cargo target directories. Building this game
with all features enables experimental card and turn rules.

## Bindings

Both come from `aa-sim`, so this crate contains only the game (`src/lib.rs` implements `aa_sim::Game`
and invokes `aa_sim::export_c_abi!`):

- **C interface** (protocol 5.3): the `aa_*` functions of `target/release/libaa_deckbuilder.so`, which
  `configs/deckbuilder.toml` loads (`kind = "capi"`). Options (`[simulator.options]`): `{"threads": N}`
  runs batched calls on N threads; `{"validate": true}` checks every frame against all of section 3.2.
  `scores` are `[n, 1]` and `scalars` `[n, 1, 5]`. Text and bytes come back with the "returns the length
  needed" convention, followed by a NUL when there is room. `aa_last_error(NULL, -1, ...)` says why
  `aa_new` returned NULL.
- **Server** (`src/bin/deckbuilder-server.rs`, protocol 6): `deckbuilder-server --stdio` or
  `deckbuilder-server --socket PATH [--once]`, opcodes 1 to 19, one simulator per connection.

Speed (256 envs, random legal actions, measured with `tools/bench.py`, the predecessor of
`deckbuilder-bench`): about 2.8 million env-steps per second on one core for `step_many` + `encode_into`
(0.35 µs per step), and about 8.5 million with `{"threads": 4}` and 2048 envs. Each step encodes the new decision point
once (so capacity and action errors are caught at the step) and `encode_into` copies it out.

## Use this as a template for a new simulator

Read [crates/aa-sim/README.md](../../crates/aa-sim/README.md) first. A new game supplies:

1. **Rules** (`content.rs`, `game.rs`): a `Clone` game state with its own seeded `aa_sim::Rng` (no global
   randomness, no hash-map iteration order), the legal actions at each decision point, and a step that
   advances to the next decision point. A clone is a snapshot.
2. **Schema** (`schema.rs`): entity types, fields, action types and name lists, written once with
   `aa_sim::schema`. Keep the type and action constants next to it and test them against the spec.
3. **Frame** (`encode.rs`): one function writes the decision point into an `aa_sim::Frame`: entities by
   type in schema order, then the actions. Send hidden information only in `privileged` fields, and make
   sure entity order does not leak it.
4. **`impl aa_sim::Game`** and `aa_sim::export_c_abi!` (`lib.rs`), plus a one-line server binary.
5. **Check it**: a Rust test that plays many seeds through `aa_sim::Sim` with `{"validate": true}`, then
   `./alphaarena check CONFIG`, which validates every frame, compares binary and JSON frames, and checks
   determinism, snapshots, `describe` and errors through the built library (and through the server with
   a `pipe` config).
