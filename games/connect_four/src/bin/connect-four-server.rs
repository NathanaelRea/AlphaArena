//! Out-of-process server for Connect Four (protocol section 6):
//!
//! ```text
//! connect-four-server --stdio              talk on stdin/stdout (nothing else is written to stdout)
//! connect-four-server --socket PATH        listen on a Unix socket; each connection is one simulator
//! connect-four-server --socket PATH --once exit after the first connection closes
//! ```

fn main() {
    aa_sim::server::main::<aa_connect_four::ConnectFour>("connect-four-server");
}
