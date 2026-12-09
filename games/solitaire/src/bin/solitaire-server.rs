//! Out-of-process server for Klondike solitaire (protocol section 6):
//!
//! ```text
//! solitaire-server --stdio              talk on stdin/stdout (nothing else is written to stdout)
//! solitaire-server --socket PATH        listen on a Unix socket; each connection is one simulator
//! solitaire-server --socket PATH --once exit after the first connection closes
//! ```

fn main() {
    aa_sim::server::main::<aa_solitaire::Solitaire>("solitaire-server");
}
