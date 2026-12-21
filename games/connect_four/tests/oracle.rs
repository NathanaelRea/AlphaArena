//! The solver against brute force and known theory, the oracle's grading, and the position splits.

use aa_connect_four::board::{HEIGHT, Position, WIDTH};
use aa_connect_four::oracle::{Split, Verdict, record};
use aa_connect_four::{solver, split_position, tactical_move};
use aa_sim::Rng;

/// Plain minimax without any pruning or table.
fn brute(p: &Position) -> i8 {
    if p.lost() {
        return -1;
    }
    if p.full() {
        return 0;
    }
    p.legal().map(|c| -brute(&p.after(c))).max().unwrap()
}

fn random_line(rng: &mut Rng, plies: u32) -> Option<Position> {
    let mut p = Position::default();
    for _ in 0..plies {
        let legal: Vec<usize> = p.legal().collect();
        p.play(legal[rng.below(legal.len() as u32) as usize]);
        if p.is_over() {
            return None;
        }
    }
    Some(p)
}

#[test]
fn rules_detect_every_direction_and_reject_bad_input() {
    for (moves, won) in [
        ("1212121", true), // vertical
        ("1122334", true), // horizontal
        ("1223343446", false),
        ("12233434464", true), // rising diagonal
        ("76655454424", true), // falling diagonal
        ("112233", false),
    ] {
        let p = Position::parse(moves).unwrap();
        assert_eq!(p.lost(), won, "{moves}");
    }
    assert!(Position::parse("1111111").unwrap_err().contains("full"));
    assert!(Position::parse("8").unwrap_err().contains("not a column"));
    assert!(Position::parse("12121212").unwrap_err().contains("already over"));
    let p = Position::parse("4455").unwrap();
    assert_eq!((p.height(3), p.owner(3, 0), p.owner(3, 1), p.owner(0, 0)), (2, 1, 2, 0));
    assert_eq!(p.legal().count(), WIDTH);
    assert_eq!(Position::parse("444444").unwrap().height(3), HEIGHT);
}

#[test]
fn mirror_images_share_a_key_and_a_split() {
    let mut rng = Rng::new(3);
    for _ in 0..500 {
        let plies = 1 + rng.below(30);
        let Some(p) = random_line(&mut rng, plies) else { continue };
        let m = p.mirrored();
        assert_eq!(m.mirrored(), p);
        assert_eq!(p.canonical_key(), m.canonical_key());
        assert_eq!(Split::of(&p), Split::of(&m));
        assert_eq!(p.can_win_next(), m.can_win_next());
    }
    assert_eq!(Split::of(&Position::default()), Split::Train);
}

#[test]
fn solver_matches_brute_force_on_late_positions() {
    let mut rng = Rng::new(11);
    let (mut checked, mut seen) = (0, [0; 3]);
    while checked < 300 {
        let plies = 30 + rng.below(10);
        let Some(p) = random_line(&mut rng, plies) else { continue };
        let truth = brute(&p);
        assert_eq!(solver::outcome(&p), truth, "{p:?}");
        assert_eq!(solver::score(&p).signum() as i8, truth, "{p:?}");
        let v = Verdict::of(&p);
        assert_eq!(v.value, truth);
        for (col, &result) in v.moves.iter().enumerate() {
            assert_eq!(result, p.can_play(col).then(|| -brute(&p.after(col))), "{p:?} column {col}");
        }
        seen[(truth + 1) as usize] += 1;
        checked += 1;
    }
    assert!(seen.iter().all(|&n| n > 10), "wins, draws and losses should all occur: {seen:?}");
}

/// Known results (J. Allis, J. Tromp): after the centre opening the second player loses; after a
/// first move in column 1 or 2 the first player loses; column 3 draws. These are 1-ply positions,
/// so the test runs only on request: `cargo test --release -- --ignored`.
#[test]
#[ignore = "solves near-empty boards; minutes in a release build"]
fn opening_theory() {
    assert_eq!(solver::outcome(&Position::parse("4").unwrap()), -1);
    assert_eq!(solver::outcome(&Position::parse("3").unwrap()), 0);
    assert_eq!(solver::outcome(&Position::parse("2").unwrap()), 1);
    assert_eq!(solver::outcome(&Position::parse("1").unwrap()), 1);
    assert_eq!(solver::score(&Position::default()), 1);
}

#[test]
fn exact_scores_count_moves_to_the_end() {
    // X has three in the bottom row and wins with its fourth stone.
    assert_eq!(solver::score(&Position::parse("112233").unwrap()), 18);
    // X has an open three in the bottom row: O cannot stop X's fourth stone.
    assert_eq!(solver::score(&Position::parse("44335").unwrap()), -18);
    assert!(solver::nodes() > 0);
}

#[test]
fn grades_name_missed_wins_and_allowed_losses() {
    // X to move with three in the bottom row: column 4 wins.
    let p = Position::parse("112233").unwrap();
    let v = Verdict::of(&p);
    assert_eq!((v.value, v.wins, v.tactical()), (1, 1 << 3, true));
    let win = v.grade(3);
    assert!(win.optimal && !win.missed_win && !win.allowed_loss && win.value_loss == 0.0);
    assert!(v.grade(6).missed_win);

    // O to move must block column 4; every other move loses at once.
    let p = Position::parse("17273").unwrap();
    let v = Verdict::of(&p);
    assert_eq!(v.wins, 0);
    assert_eq!(v.allows, 0b111_0111);
    assert!(v.tactical() && v.decisive());
    assert!(!v.grade(3).allowed_loss);
    let slip = v.grade(0);
    assert!(slip.allowed_loss && !slip.optimal && !slip.missed_win);
    assert_eq!(v.moves[0], Some(-1));
    assert_eq!(slip.value_loss, (v.value + 1) as f32 / 2.0);
    assert_eq!(tactical_move(&p, 5), 3, "the reference bot blocks");
    assert_eq!(tactical_move(&Position::parse("112233").unwrap(), 5), 3, "and wins");

    // A double threat cannot be parried: every move allows the win, so none is a tactical error.
    let p = Position::parse("44335").unwrap();
    let v = Verdict::of(&p);
    assert_eq!((v.value, v.tactical(), v.decisive()), (-1, false, false));
    assert!(p.legal().all(|c| v.grade(c).optimal && !v.grade(c).allowed_loss));
}

#[test]
fn split_positions_are_seeded_disjoint_and_in_range() {
    let mut counts = [0usize; 3];
    for seed in 0..600u64 {
        for split in [Split::Train, Split::Validation, Split::Test] {
            let (p, history) = split_position(seed, split, 8, 30);
            assert_eq!(Split::of(&p), split);
            assert!((8..=30).contains(&p.moves) && !p.is_over());
            let key: String = history.iter().map(|&c| char::from(b'1' + c)).collect();
            assert_eq!(Position::parse(&key).unwrap(), p);
            assert_eq!(split_position(seed, split, 8, 30).0, p, "the same seed gives the same position");
        }
        let mut rng = Rng::new(seed);
        if let Some(p) = random_line(&mut rng, 12) {
            counts[Split::of(&p) as usize] += 1;
        }
    }
    let total: usize = counts.iter().sum();
    let share = |n: usize| n as f64 / total as f64;
    assert!((share(counts[0]) - 0.6).abs() < 0.08, "{counts:?}");
    assert!((share(counts[1]) - 0.2).abs() < 0.06 && (share(counts[2]) - 0.2).abs() < 0.06, "{counts:?}");
}

#[test]
fn records_carry_the_oracle_answer() {
    let r = record("17273", true).unwrap();
    assert_eq!(r["to_move"], "o");
    assert_eq!(r["legal"].as_array().unwrap().len(), 7);
    assert_eq!(r["action_values"]["1"], 0.0);
    assert_eq!(r["value"], r["action_values"]["4"]);
    assert_eq!(r["allows_win"].as_array().unwrap().len(), 6);
    assert_eq!((r["tactical"].as_bool(), r["exact"].as_bool()), (Some(true), Some(true)));
    let r = record("17273", false).unwrap();
    assert!(r.get("value").is_none() && r.get("action_values").is_none());
    let over = record("1212121", true).unwrap();
    assert_eq!((over["terminal"].as_bool(), over["value"].as_f64()), (Some(true), Some(0.0)));
    assert!(record("9", true).is_err());
}
