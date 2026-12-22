# aa-sim: writing a Rust simulator for AlphaArena

`aa-sim` is everything a Rust simulator needs except its rules: the schema checks, the frame formats,
batched calls over many envs, snapshots, error handling (P7), threads, and both bindings of
[docs/protocol.md](../../docs/protocol.md): the C interface (5.3), which AlphaArena loads in-process,
and the socket / stdio server (6). A game supplies its rules, its schema and how it encodes a decision
point. [games/deckbuilder](../../games/deckbuilder) is a complete single-player example;
`tests/common/mod.rs` has `Race`, a small multiplayer one.

## 1. The crate layout

```
games/mygame/
  Cargo.toml          name = "aa-mygame"; [lib] crate-type = ["cdylib", "rlib"];
                      aa-sim = { path = "../../crates/aa-sim" }
  src/lib.rs          the rules, `impl aa_sim::Game`, and the macro below
  src/bin/mygame-server.rs         fn main() { aa_sim::server::main::<aa_mygame::MyGame>("mygame-server") }
```

The root `Cargo.toml` already includes `games/*`. `cargo build --release -p aa-mygame` (or `uv run aa build`)
writes the library to `target/release/libaa_mygame.so` and the server to `target/release/mygame-server`.
Point a config at the library:

```toml
[simulator]
kind = "capi"
library = "target/release/libaa_mygame.so"
```

## 2. The schema

Write it with the helpers in `aa_sim::schema`. Entity types, action types and fields are numbered by
their order here; keep constants (`T_CARD = 1`, ...) next to the schema and test them against
`aa_sim::spec::<MyGame>()`.

```rust
use aa_sim::schema::{ActionType, EntityType, Field, Schema, Setting};

fn schema() -> serde_json::Value {
    Schema::new("mygame", "1.0")
        .all_capabilities()                         // snapshots, determinism, bot, JSON, describe
        .name_list("card", ["ace", "two", "three"])
        .players(3, 4)                              // multiplayer: also declares the `players` setting
        .setting(Setting::int("difficulty", 0, 3, 0))
        .entity(EntityType::new("seat", 4).fields([
            Field::cat_size("rel", 4).describe("0 = the acting seat, 1 = next in turn order, ..."),
            Field::float("points").no_norm(),
            Field::float("hand_size").scale(10.0),
            Field::float("gold").privileged(),      // hidden information: value head only
        ]))
        .entity(EntityType::new("card", 20).names("card").field(Field::boolean("playable")))
        .action_field(Field::float("gain").hint("previews"))
        .action(ActionType::new("pass"))
        .action(ActionType::new("play").slot("card", "card").optional_slot("target", "seat"))
        .max_actions(32)
        .scalars(["points"])                        // reported per seat at the end
        .build()
}
```

`aa_sim::spec::<G>()` validates it once per process with the protocol's rules (the same ones AlphaArena's
`validate_schema` applies), so a mistake fails your first `cargo test`.

## 3. The game

```rust
#[derive(Clone)]                       // a clone is a snapshot: keep all state, RNGs included, inside
pub struct MyGame { /* ... */ rng: aa_sim::Rng }

impl aa_sim::Game for MyGame {
    fn schema() -> serde_json::Value { schema() }
    fn new(seed: u64, s: &aa_sim::Settings) -> Self { /* s.players(), s.int("difficulty") */ }
    fn n_actions(&self) -> usize { /* legal actions now; 0 once over */ }
    fn step(&mut self, action: usize) { /* apply it for the seat to play; advance to the next decision */ }
    fn is_over(&self) -> bool { /* ... */ }
    fn to_play(&self) -> usize { /* the acting seat; leave the default 0 in single-player games */ }
    fn outcome(&self, out: &mut aa_sim::Outcome) {
        out.share(&winners);                         // 1 / len(winners) each; or out.win(seat)
        out.set_scalars(seat, &[points]);            // for every seat
    }
    fn encode(&self, f: &mut aa_sim::Frame) {
        f.entity(T_SEAT, 0, &[rel, points, hand_size, gold]);   // fields in schema order
        f.action(A_PLAY, 0, &[card_index, -1], &[gain]);        // in the order `step` numbers them
    }
    fn reference_action(&self) -> Option<usize> { Some(bot(self)) }
    fn describe(&self) -> String { /* what the acting seat sees */ }
}

aa_sim::export_c_abi!(MyGame);                       // the C interface (aa_schema, aa_new, ...) of the .so
```

Rules of thumb:

- **Determinism.** All chance comes from `aa_sim::Rng` streams seeded in `new`; no global randomness,
  no hash-map iteration order. Same seed, settings and actions give byte-identical frames.
- **Perspective.** In multiplayer games encode every frame for `to_play`: number other seats relative
  to it (`rel`), leave out what it cannot see or mark it `privileged`, and do not let entity order
  leak hidden information (sort hidden piles).
- **Errors.** Panic on a rules bug. The crate catches every panic (in `new`, `step`, `encode`,
  `outcome`, the bot) and ends that game with `status = -1` and a message for `last_error`.

## 4. What the crate does for you

- **Frames** (`frame`): `encode` writes into a `Frame` once per decision point (right after each reset,
  step and restore). `encode_into` rows, binary frames (section 3.1) and JSON frames (7) are all read
  from it, so the three formats agree by construction. A finished game has the empty frame.
- **Checks on every frame**: capacities, 1 to `max_actions` actions, `to_play` a seat of this game, slot
  indices in range, `n_actions()` equal to the frame's action count. Any failure ends the game (P7).
  The option `{"validate": true}` adds every rule of section 3.2 (ids, field kinds, finite values); use it
  in tests.
- **Batching** (`Sim<G>`): reset/step/encode/snapshot/restore/release/reference/describe over env ids;
  call errors (bad ids, lengths, settings) are returned before anything changes. Snapshots are clones
  behind handles, restorable into any env any number of times until released. `{"threads": N}` steps,
  encodes and resets on N threads.
- **Settings**: parsed and range-checked against the schema (unknown settings are errors); read them
  in `new` with `Settings::int/float/cat/players`.
- **Outcome**: `scores [n, P]` and `scalars [n, P, K]`; seats past the game's player count and running
  games stay 0; failed games report 0 with `status = -1`.
- **Server**: `aa_sim::server::main::<G>(name)` serves `--stdio` or `--socket PATH [--once]`; or call
  `server::serve::<G>(reader, writer)` yourself.

## 5. Testing

- `cargo test -p aa-sim`: the crate on the protocol's worked example (byte for byte) and on `Race`, a 2-3
  seat test game (`to_play`, perspective, shared scores, scalars per seat, empty final frames, errors,
  snapshots, threads, the C interface and the server).
- In your game: a `Sim::<MyGame>::new(n, r#"{"validate": true}"#)` test that plays many seeds to the end
  with random and bot actions.
- Through AlphaArena: `./alphaarena check CONFIG --games 1000` loads the built library as AlphaArena does
  and checks every frame, JSON against binary frames, determinism, snapshots, `describe` and that an
  invalid action ends only its own game. Run it again with `kind = "pipe"` and
  `command = ["target/release/mygame-server", "--stdio"]` to check the server.

## 6. Planning capabilities (optional)

Planners search worlds the acting seat cannot tell from the real game
([docs/protocol.md](../../docs/protocol.md) section 5.4, [docs/planning.md](../../docs/planning.md)).
A game opts in per capability: implement the `Game` method and list the capability in the schema.
A game that does neither is unchanged; the crate answers the calls with an error.

```rust
fn schema() -> serde_json::Value {
    Schema::new("mygame", "1.0")
        .planning(&["sample_hidden", "state_key", "observation_key", "heuristic_value"])
        // or .planning(&aa_sim::spec::PLANNING_CAPABILITIES) for all five
        ...
}

impl Game for MyGame {
    // sample_hidden: redraw everything `to_play` has not seen, future chance included, from `rng`.
    // Use the real hidden state only to keep what that seat already knows. None declines.
    fn sample_hidden(&self, rng: &mut Rng) -> Option<Self> { ... }
    // state_key: the full state. observation_key: only what `to_play` knows.
    fn state_key(&self) -> u64 { let mut k = Key::new(); k.debug(&self.piles); k.finish() }
    fn observation_key(&self) -> u64 { ... }
    // terminal_proof: write the certain result and return true; false means unknown.
    fn proof(&self, out: &mut Outcome) -> bool { false }
    // heuristic_value: each seat's estimated score in [0, 1], from what `to_play` knows.
    fn heuristic(&self, scores: &mut [f32]) { ... }
}
```

What the crate does: batches the calls (`Sim::sample_many`, `state_keys`, `observation_keys`,
`proof_many`, `heuristic_values`), exports them in the C interface and serves them as opcodes 15 to 19,
refuses calls for capabilities the schema does not declare, answers 0 for finished games, and checks
every sample: the sampled state's frame must equal the original in every non-privileged value, or the
sample is discarded and reported as declined (the env keeps the real game). A panic inside
`sample_hidden` also declines. `Key` is a small stable hasher (`bytes`, `u64`, `i64`, `debug`).

Rules a game must keep, which `tests/planning.rs` shows on the fixture game `Peek`:

- sample from what the seat to play knows: a seat that peeked at a card keeps it, another seat does not;
- the result depends on that knowledge and the seed only, so reseed the game's own RNG from `rng`;
- decline rather than return a state that contradicts something the seat has seen;
- the observation key must not change under sampling, the state key normally does.
