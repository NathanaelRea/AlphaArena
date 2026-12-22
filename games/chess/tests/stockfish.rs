//! The Stockfish reference bot and move analysis. Every test passes without doing anything when no
//! Stockfish binary is found (games/chess/tools/fetch-stockfish.sh installs one).

mod common;

use std::process::Command;

use aa_chess::engine::{self, Stockfish};
use aa_chess::{Bot, BotKind, openings};
use common::{game, reference, sim, step};

fn stockfish() -> Option<std::path::PathBuf> {
    let found = engine::find_stockfish().ok();
    if found.is_none() {
        eprintln!("skipped: no Stockfish binary (games/chess/tools/fetch-stockfish.sh)");
    }
    found
}

/// A game the reference bot plays against itself: its actions and the final scores and scalars.
fn reference_game(seed: u64, settings: &str) -> (Vec<i32>, [f32; 2], Vec<f32>) {
    let mut sim = sim(1);
    sim.reset_many(&[0], &[seed], settings).unwrap();
    let mut actions = Vec::new();
    loop {
        actions.push(reference(&mut sim, 0));
        let s = step(&mut sim, 0, actions[actions.len() - 1]);
        if s.done {
            return (actions, s.scores, s.scalars.to_vec());
        }
    }
}

#[test]
fn fixed_node_searches_repeat_exactly() {
    if stockfish().is_none() {
        return;
    }
    let settings = r#"{"opening":"heldout","reference":"stockfish","reference_nodes":300,"max_plies":40}"#;
    assert_eq!(reference_game(2, settings), reference_game(2, settings));
}

#[test]
fn a_search_does_not_depend_on_earlier_searches() {
    let Some(path) = stockfish() else { return };
    let mut engine = Stockfish::open(&path, 16).unwrap();
    assert!(engine.name.starts_with("Stockfish"), "{}", engine.name);
    let line = |book: usize, i: usize| -> Vec<_> { openings::book_moves(book, i).to_vec() };
    let position = engine::position(None, &line(openings::HELDOUT, 0));
    let first = engine.analyse(&position, 500).unwrap();
    engine.analyse(&engine::position(None, &[]), 2000).unwrap();
    engine.analyse(&engine::position(None, &line(openings::TRAIN, 3)), 2000).unwrap();
    assert_eq!(engine.analyse(&position, 500).unwrap(), first);
    assert!(first.wdl.is_some() && !first.pv.is_empty() && first.pv[0] == first.best_move);
}

#[test]
fn stockfish_beats_the_greedy_bot_and_analysis_scores_moves() {
    if stockfish().is_none() {
        return;
    }
    let greedy = Bot { kind: BotKind::Greedy, nodes: 0, random_pct: 0 };
    let settings = r#"{"opening":"heldout","reference":"stockfish","reference_nodes":200,"analysis_nodes":200}"#;
    let mut sim = sim(1);
    let mut total = 0.0;
    for seed in 0..4u64 {
        let hero = (seed % 2) as usize;
        sim.reset_many(&[0], &[seed], settings).unwrap();
        let end = loop {
            let g = game(&sim, 0);
            let action = if g.to_play() == hero { reference(&mut sim, 0) } else { g.bot_action(greedy) as i32 };
            let s = step(&mut sim, 0, action);
            if s.done {
                break s;
            }
        };
        total += end.scores[hero];
        assert!(end.scalar(hero, "analysed_moves") > 0.0);
        // Stockfish loses fewer centipawns per move than the greedy bot.
        assert!(end.scalar(hero, "acpl") < end.scalar(1 - hero, "acpl"), "{:?}", end.scalars);
    }
    assert_eq!(total, 4.0);
}

#[test]
fn the_evaluate_tool_scores_a_position() {
    if stockfish().is_none() {
        return;
    }
    let out = Command::new(env!("CARGO_BIN_EXE_chess-tool"))
        .args(["evaluate", "--nodes", "2000", "--fen", "6k1/5ppp/8/8/8/8/5PPP/R5K1 w - - 0 1"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let row: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(row["budget_nodes"], 2000);
    assert!(row["white_cp"].as_i64().unwrap() > 300, "{row}");
    assert!(row["expected_score"].as_f64().unwrap() > 0.9, "{row}");
    assert_eq!(row["side_to_move"], "white");
}
