//! The exact solution, the oracle's grading and the position splits.

use std::collections::{HashMap, HashSet};

use aa_tic_tac_toe::board::{CELLS, Position};
use aa_tic_tac_toe::oracle::{Split, Verdict, record};
use aa_tic_tac_toe::{perfect_move, split_position};

/// Every position reachable from the empty board.
fn reachable() -> Vec<Position> {
    let (mut seen, mut stack) = (HashSet::new(), vec![Position::default()]);
    let mut all = vec![];
    while let Some(p) = stack.pop() {
        if !seen.insert(p.cells) {
            continue;
        }
        all.push(p);
        if !p.is_over() {
            stack.extend(p.legal().map(|c| p.after(c)));
        }
    }
    all
}

/// Minimax written out again, independent of the table in `board`.
fn brute(p: &Position) -> i8 {
    if p.lost() {
        -1
    } else if p.moves() == CELLS {
        0
    } else {
        p.legal().map(|c| -brute(&p.after(c))).max().unwrap()
    }
}

#[test]
fn the_whole_game_is_solved_correctly() {
    let all = reachable();
    // Known counts: 5478 legal positions, 765 up to symmetry, 958 of them finished games.
    assert_eq!(all.len(), 5478);
    assert_eq!(all.iter().map(|p| p.canonical_key()).collect::<HashSet<_>>().len(), 765);
    assert_eq!(all.iter().filter(|p| p.is_over()).count(), 958);
    assert_eq!(Position::default().outcome(), 0, "tic-tac-toe is a draw");
    for p in &all {
        assert_eq!(p.outcome(), brute(p), "{}", p.key());
        assert_eq!(Position::parse(&p.key()).unwrap(), *p);
    }
}

#[test]
fn symmetric_positions_share_a_split() {
    let mut by_class: HashMap<u64, Split> = HashMap::new();
    let mut counts = [0usize; 3];
    for p in reachable().iter().filter(|p| !p.is_over()) {
        let split = Split::of(p);
        assert_eq!(*by_class.entry(p.canonical_key()).or_insert(split), split, "{}", p.key());
        counts[split as usize] += 1;
    }
    assert_eq!(Split::of(&Position::default()), Split::Train);
    // Corner openings are one class.
    let corner = |i: usize| Position::default().after(i).canonical_key();
    assert!(corner(0) == corner(2) && corner(2) == corner(6) && corner(6) == corner(8));
    assert_ne!(corner(0), Position::default().after(4).canonical_key());
    assert!(counts.iter().all(|&n| n > 400), "every split has positions: {counts:?}");
}

#[test]
fn grades_name_missed_wins_and_allowed_losses() {
    // X to move can win at cell 2.
    let p = Position::parse("xx.oo....").unwrap();
    let v = Verdict::of(&p);
    assert_eq!((v.value, v.wins, v.tactical()), (1, 1 << 2, true));
    assert!(v.grade(2).optimal && !v.grade(2).missed_win);
    let slip = v.grade(8);
    assert!(slip.missed_win && slip.allowed_loss && !slip.optimal);
    assert_eq!(slip.value_loss, 1.0, "a won position turned into a lost one");
    assert!(v.grade(5).missed_win && !v.grade(5).allowed_loss, "blocking instead of winning");

    // O to move must block cell 8.
    let p = Position::parse("x.o.x....").unwrap();
    let v = Verdict::of(&p);
    assert_eq!((v.value, v.wins), (0, 0));
    assert_eq!(v.allows, 0b0_1110_1010);
    assert!(v.grade(8).optimal && !v.grade(8).allowed_loss);
    assert!(v.grade(1).allowed_loss && v.grade(1).value_loss == 0.5);

    // A fork cannot be parried: no move is a tactical error, every move keeps the (lost) result.
    let p = Position::parse("x.x.o.x.o").unwrap();
    assert_eq!(p.side(), 2);
    let v = Verdict::of(&p);
    assert_eq!((v.value, v.tactical(), v.decisive()), (-1, false, false));
}

#[test]
fn the_reference_bot_never_loses_and_takes_wins() {
    for p in reachable().iter().filter(|p| !p.is_over()) {
        let v = Verdict::of(p);
        for salt in 0..3 {
            let grade = v.grade(perfect_move(p, salt));
            assert!(grade.optimal && !grade.missed_win && !grade.allowed_loss, "{}", p.key());
        }
    }
    let first: HashSet<usize> = (0..50).map(|salt| perfect_move(&Position::default(), salt)).collect();
    assert!(first.len() > 3, "seeds vary the perfect opening: {first:?}");
}

#[test]
fn split_positions_are_seeded_and_in_range() {
    let mut keys = [HashSet::new(), HashSet::new(), HashSet::new()];
    for seed in 0..500u64 {
        for split in [Split::Train, Split::Validation, Split::Test] {
            let p = split_position(seed, split, 1, 7);
            assert_eq!(Split::of(&p), split);
            assert!((1..=7).contains(&p.moves()) && !p.is_over());
            assert_eq!(split_position(seed, split, 1, 7), p);
            keys[split as usize].insert(p.canonical_key());
        }
    }
    assert!(keys[1].is_disjoint(&keys[2]) && keys[0].is_disjoint(&keys[1]) && keys[0].is_disjoint(&keys[2]));
    assert!(keys[2].len() > 60, "{} distinct test classes", keys[2].len());
}

#[test]
fn records_carry_the_oracle_answer() {
    let r = record("x.o.x....", true).unwrap();
    assert_eq!((r["to_move"].as_str(), r["ply"].as_u64()), (Some("o"), Some(3)));
    assert_eq!(r["value"], 0.5);
    assert_eq!(r["action_values"]["8"], 0.5);
    assert_eq!(r["action_values"]["1"], 0.0);
    assert_eq!(r["allows_win"].as_array().unwrap().len(), 5);
    assert!(record("x.o.x....", false).unwrap().get("value").is_none());
    let over = record("xxxoo....", true).unwrap();
    assert_eq!((over["terminal"].as_bool(), over["value"].as_f64()), (Some(true), Some(0.0)));
    for bad in ["xx", "xxx......", "xxxooo...", "x.q......", "o........"] {
        assert!(record(bad, true).is_err(), "{bad}");
    }
}
