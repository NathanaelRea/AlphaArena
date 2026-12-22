//! Out-of-process server for chess (protocol section 6):
//!
//! ```text
//! chess-server --stdio              talk on stdin/stdout (nothing else is written to stdout)
//! chess-server --socket PATH        listen on a Unix socket; each connection is one simulator
//! chess-server --socket PATH --once exit after the first connection closes
//! ```

fn main() {
    aa_sim::server::main::<aa_chess::Chess>("chess-server");
}
