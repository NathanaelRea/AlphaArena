//! A Stockfish binary that cannot be found. This file is its own test process because the choice of
//! binary is process-wide.

mod common;

use aa_chess::engine;
use aa_sim::sim::EnvState;
use common::sim;

#[test]
fn a_missing_binary_is_a_clear_error_and_the_builtin_bot_needs_none() {
    engine::configure(Some("/nonexistent/stockfish".into()), None);
    let mut sim = sim(1);
    for settings in [r#"{"reference":"stockfish"}"#, r#"{"analysis_nodes":100}"#] {
        sim.reset_many(&[0], &[0], settings).unwrap();
        assert_eq!(sim.state(0).unwrap(), EnvState::Failed);
        let error = sim.last_error(0).unwrap().unwrap();
        assert!(error.contains("not found or not executable: /nonexistent/stockfish"), "{error}");
    }
    sim.reset_many(&[0], &[0], r#"{"reference":"greedy"}"#).unwrap();
    assert_eq!(sim.state(0).unwrap(), EnvState::Running);
}
