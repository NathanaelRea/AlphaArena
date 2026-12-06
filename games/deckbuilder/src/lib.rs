//! AlphaArena's example game: a small deckbuilder run, and a complete simulator for the AlphaArena
//! protocol (docs/protocol.md). Use it as the template for a new simulator.
//!
//! - `content`, `game`, `bot`: the rules, the content tables and the scripted reference bot.
//! - `schema`, `encode`, `describe`: the schema, frames (buffers, binary, JSON) and readable text.
//! - `sim`: many games side by side with the batched calls of section 5; every binding wraps it.
//! - `python` (feature `python`): the PyO3 module `aa_deckbuilder._native` (section 5.1).
//! - `capi`: the C interface (section 5.3), exported from the same shared library.
//! - `src/bin/deckbuilder-server.rs`: the out-of-process server (section 6).

pub mod bot;
pub mod capi;
pub mod content;
pub mod describe;
pub mod encode;
pub mod game;
pub mod rng;
pub mod schema;
pub mod sim;

#[cfg(feature = "python")]
mod python;

pub use schema::{PROTOCOL_VERSION, schema_json};
pub use sim::Sim;
