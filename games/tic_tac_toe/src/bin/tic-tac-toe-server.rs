//! Out-of-process server for tic-tac-toe (protocol section 6):
//!
//! ```text
//! tic-tac-toe-server --stdio              talk on stdin/stdout (nothing else is written to stdout)
//! tic-tac-toe-server --socket PATH        listen on a Unix socket; each connection is one simulator
//! tic-tac-toe-server --socket PATH --once exit after the first connection closes
//! ```

fn main() {
    aa_sim::server::main::<aa_tic_tac_toe::TicTacToe>("tic-tac-toe-server");
}
