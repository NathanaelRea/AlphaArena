//! Out-of-process server for Hextrade (protocol section 6):
//!
//! ```text
//! hextrade-server --stdio              talk on stdin/stdout (nothing else is written to stdout)
//! hextrade-server --socket PATH        listen on a Unix socket; each connection is one simulator
//! hextrade-server --socket PATH --once exit after the first connection closes
//! ```

fn main() {
    aa_sim::server::main::<aa_hextrade::Hextrade>("hextrade-server");
}
