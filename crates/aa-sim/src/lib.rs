//! Shared plumbing for AlphaArena simulators written in Rust (docs/protocol.md).
//!
//! A game implements [`Game`]: its rules, its schema and how it encodes a decision point into a
//! [`Frame`]. This crate does the rest:
//!
//! - [`spec`]: validates the schema once and derives the layout (capacities, `S`, `G`, `P`, `K`);
//!   [`schema`] has helpers that write the schema JSON.
//! - [`frame`]: one frame written once, read out as `encode_into` buffer rows, binary frames and JSON
//!   frames, so the three agree by construction.
//! - [`sim::Sim`]: many games side by side with the batched calls of section 5: snapshot handles, P7
//!   game errors (`catch_unwind`, invalid actions, finished or never-reset envs) and optional threads.
//! - Bindings: [`export_c_abi!`] (the C interface of
//!   section 5.3) and [`server::main`] (the socket / stdio server of section 6).
//! - Planning capabilities (protocol section 5.4): the optional `Game` methods `sample_hidden`,
//!   `state_key`, `observation_key`, `proof` and `heuristic`, bound by `Sim` to all three transports.
//! - [`Rng`]: a small seeded generator whose state is part of the game (so snapshots restore it).
//!
//! See README.md for writing a new simulator.

pub mod capi;
pub mod frame;
pub mod rng;
pub mod schema;
pub mod server;
pub mod sim;
pub mod spec;

pub use frame::{Buffers, Frame, RawBuffers, RawEntity};
pub use rng::Rng;
pub use sim::Sim;
pub use spec::{Settings, Spec, spec, try_spec};

pub const PROTOCOL_VERSION: u32 = 1;

/// The rules of one game, from reset to the end. A value of the type is one game in progress.
///
/// `Clone` is the snapshot: a clone must hold the full state, random generators included. All chance
/// must come from generators seeded in `new` (no global randomness, no hash-map iteration order), so a
/// game is a pure function of its seed, settings and actions.
///
/// A panic in any method is caught and ends that game with an error (protocol P7); it never crosses a
/// binding.
pub trait Game: Clone + Send + Sync + 'static {
    /// The schema (protocol section 2), usually written with [`schema::Schema`]. Called once per
    /// process; [`spec`] validates and keeps it.
    fn schema() -> serde_json::Value;

    /// A new game from a seed and reset settings (already checked against the schema).
    fn new(seed: u64, settings: &Settings) -> Self;

    /// Number of legal actions at the current decision point (0 once the game is over). Must equal the
    /// number of actions `encode` writes.
    fn n_actions(&self) -> usize;

    /// Applies legal action `action` (`0..n_actions()`, already checked) for the seat that is to play,
    /// and advances to the next decision point.
    fn step(&mut self, action: usize);

    fn is_over(&self) -> bool;

    /// The seat that acts at the current decision point (`0..players`). Single-player games keep 0.
    fn to_play(&self) -> usize {
        0
    }

    /// The result once the game is over: a score per seat (1 win, 0 loss, a share for a tie) and each
    /// seat's outcome scalars. Everything starts at 0.
    fn outcome(&self, out: &mut Outcome);

    /// Writes the current decision point, from `to_play`'s perspective: entities by type, then the
    /// legal actions in the order `step` numbers them. Not called once the game is over.
    fn encode(&self, f: &mut Frame);

    /// The scripted reference bot's choice for the seat that is to play (capability `reference_bot`).
    fn reference_action(&self) -> Option<usize> {
        None
    }

    /// A human-readable text of the state (capability `describe`), showing what the acting seat sees.
    fn describe(&self) -> String {
        String::new()
    }

    // ---- planning capabilities (protocol section 5.4); every one is optional ----------------------

    /// Capability `sample_hidden`: a world the acting seat cannot tell from this one, with everything
    /// that seat has not observed drawn again from `rng`, future chance included. The result must be a
    /// function of the acting seat's information and `rng` alone: it may read hidden state only to
    /// keep what that seat already knows. `None` declines (this state cannot be sampled fairly); the
    /// caller then gets no world at all, never the real one.
    fn sample_hidden(&self, _rng: &mut Rng) -> Option<Self> {
        None
    }

    /// Capability `state_key`: a hash of the full state, hidden parts included. Equal states (same
    /// frames and outcomes for every continuation) have equal keys. See [`Key`].
    fn state_key(&self) -> u64 {
        0
    }

    /// Capability `observation_key`: a hash of what the acting seat knows (its information set). Two
    /// states that seat cannot tell apart have equal keys, whatever the hidden cards are.
    fn observation_key(&self) -> u64 {
        0
    }

    /// Capability `terminal_proof`: when the final result is already certain in every world the acting
    /// seat considers possible, writes it (as `outcome` would at the end) and returns true. False
    /// means unknown, never "probably lost".
    fn proof(&self, _out: &mut Outcome) -> bool {
        false
    }

    /// Capability `heuristic_value`: each seat's estimated final score in `[0, 1]`, from what the
    /// acting seat knows only (`scores` has one entry per seat of this game, all 0 on entry).
    fn heuristic(&self, _scores: &mut [f32]) {}
}

/// A small, stable 64-bit hash for `state_key` and `observation_key` (FNV-1a with a final mix). Feed
/// it every part of the state in a fixed order; keys compare only within one game version.
#[derive(Clone, Copy, Debug)]
pub struct Key(u64);

impl Default for Key {
    fn default() -> Key {
        Key::new()
    }
}

impl std::fmt::Write for Key {
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        for &b in s.as_bytes() {
            self.0 = (self.0 ^ b as u64).wrapping_mul(0x0000_0100_0000_01B3);
        }
        Ok(())
    }
}

impl Key {
    pub fn new() -> Key {
        Key(0xCBF2_9CE4_8422_2325)
    }

    pub fn bytes(mut self, bytes: &[u8]) -> Key {
        for &b in bytes {
            self.0 = (self.0 ^ b as u64).wrapping_mul(0x0000_0100_0000_01B3);
        }
        // A length marker keeps adjacent variable-length parts apart.
        self.u64(bytes.len() as u64 ^ 0xA5A5)
    }

    pub fn u64(mut self, v: u64) -> Key {
        for b in v.to_le_bytes() {
            self.0 = (self.0 ^ b as u64).wrapping_mul(0x0000_0100_0000_01B3);
        }
        self
    }

    pub fn i64(self, v: i64) -> Key {
        self.u64(v as u64)
    }

    /// Hashes a value's `Debug` text: the simplest complete key for a game whose state derives `Debug`
    /// (every field is covered, also ones added later). Do not use it on hash maps or pointers.
    pub fn debug(mut self, value: &impl std::fmt::Debug) -> Key {
        use std::fmt::Write;
        let _ = write!(self, "{value:?}");
        self.u64(0x5A5A)
    }

    /// The key: never 0 for a running game, so 0 can mean "no key".
    pub fn finish(self) -> u64 {
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        (z ^ (z >> 31)).max(1)
    }
}

/// Where `Game::outcome` writes its result: one row of `scores [n, P]` and of `scalars [n, P, K]`.
pub struct Outcome<'a> {
    scores: &'a mut [f32],
    scalars: &'a mut [f32],
    n_players: usize,
}

impl<'a> Outcome<'a> {
    /// `scores` has `P` entries and `scalars` `P * K` (seat-major); seats `>= n_players` stay 0.
    pub fn new(scores: &'a mut [f32], scalars: &'a mut [f32], n_players: usize) -> Outcome<'a> {
        Outcome { scores, scalars, n_players }
    }

    pub fn n_players(&self) -> usize {
        self.n_players
    }

    fn seat(&self, seat: usize) -> usize {
        assert!(seat < self.n_players, "seat {seat} is not a seat of this {}-player game", self.n_players);
        seat
    }

    pub fn set_score(&mut self, seat: usize, score: f32) {
        let s = self.seat(seat);
        self.scores[s] = score;
    }

    /// Seat `seat` won alone.
    pub fn win(&mut self, seat: usize) {
        self.set_score(seat, 1.0);
    }

    /// The seats in `winners` share the win equally (two winners get 0.5 each); everyone else scores 0.
    pub fn share(&mut self, winners: &[usize]) {
        for &w in winners {
            self.set_score(w, 1.0 / winners.len() as f32);
        }
    }

    /// Seat `seat`'s outcome scalars, in schema order (`K` values).
    pub fn set_scalars(&mut self, seat: usize, values: &[f32]) {
        let s = self.seat(seat);
        let k = self.scalars.len() / self.scores.len().max(1);
        assert!(values.len() == k, "the schema has {k} outcome scalars, the game wrote {}", values.len());
        self.scalars[s * k..(s + 1) * k].copy_from_slice(values);
    }
}
