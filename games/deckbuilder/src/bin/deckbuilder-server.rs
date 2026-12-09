//! Out-of-process server for the deckbuilder (protocol section 6):
//!
//! ```text
//! deckbuilder-server --stdio              talk on stdin/stdout (nothing else is written to stdout)
//! deckbuilder-server --socket PATH        listen on a Unix socket; each connection is one simulator
//! deckbuilder-server --socket PATH --once exit after the first connection closes
//! ```

fn main() {
    aa_sim::server::main::<aa_deckbuilder::Deckbuilder>("deckbuilder-server");
}
