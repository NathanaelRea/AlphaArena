use aa_diagnostics::Diagnostic;
use aa_sim::{Frame, Game, Outcome, spec};

fn trial(task: &str, length: usize, seed: u64) -> Diagnostic {
    let settings = spec::<Diagnostic>()
        .parse_settings(&format!(r#"{{"task":"{task}","length":{length}}}"#))
        .unwrap();
    Diagnostic::new(seed, &settings)
}

fn frame(game: &Diagnostic) -> Frame {
    let mut f = Frame::new(spec::<Diagnostic>());
    game.encode(&mut f);
    f.validate().unwrap();
    assert_eq!(game.n_actions(), f.n_actions());
    f
}

fn score(game: &Diagnostic) -> f32 {
    assert!(game.is_over());
    assert_eq!(game.n_actions(), 0);
    let mut scores = [0.0];
    let mut scalars = [0.0; 2];
    game.outcome(&mut Outcome::new(&mut scores, &mut scalars, 1));
    assert_eq!(scores[0] == 1.0, scalars[0] == 1.0);
    scores[0]
}

#[test]
fn exact_horizons_and_reference() {
    for task in ["recall", "delay", "chain"] {
        for length in [1, 2, 6, 64] {
            for seed in 0..16 {
                let mut game = trial(task, length, seed);
                for _ in 0..length {
                    let a = game.reference_action().unwrap();
                    assert!(a < frame(&game).n_actions());
                    game.step(a);
                }
                assert_eq!(score(&game), 1.0);
                assert_eq!(game.describe(), format!("game over at turn {length}"));
            }
        }
    }
}

#[test]
fn recall_cue_is_only_in_the_first_frame() {
    let mut game = trial("recall", 6, 0);
    let mut opposite = (1..100)
        .map(|seed| trial("recall", 6, seed))
        .find(|g| frame(g).action_type(0) != frame(&game).action_type(0))
        .unwrap();
    for _ in 0..5 {
        game.step(0);
        opposite.step(0);
        let encoded = |g: &Diagnostic| {
            let mut bytes = Vec::new();
            frame(g).write_binary(&mut bytes);
            bytes
        };
        assert_eq!(encoded(&game), encoded(&opposite));
        assert_eq!(game.describe(), opposite.describe());
    }
    assert_ne!(game.reference_action(), opposite.reference_action());
}

#[test]
fn exhaustive_paths_have_the_expected_random_baselines() {
    for seed in 0..16 {
        for task in ["recall", "delay", "chain"] {
            let mut wins = 0;
            for bits in 0..64 {
                let mut game = trial(task, 6, seed);
                let correct_first = game.reference_action().unwrap() == bits & 1;
                for i in 0..6 {
                    game.step((bits >> i & 1) % game.n_actions());
                }
                let won = score(&game) == 1.0;
                if task == "delay" {
                    assert_eq!(won, correct_first);
                }
                wins += won as usize;
            }
            assert_eq!(wins, if task == "chain" { 1 } else { 32 });
        }
    }
}

#[test]
fn prior_correctness_does_not_change_future_frames() {
    for task in ["chain", "delay"] {
        let mut correct = trial(task, 18, 100);
        let mut wrong = correct.clone();
        correct.step(correct.reference_action().unwrap());
        wrong.step(1 - wrong.reference_action().unwrap());
        while !correct.is_over() {
            let mut a = Vec::new();
            let mut b = Vec::new();
            frame(&correct).write_binary(&mut a);
            frame(&wrong).write_binary(&mut b);
            assert_eq!(a, b);
            assert_eq!(correct.describe(), wrong.describe());
            let next = correct.reference_action().unwrap();
            correct.step(next);
            wrong.step(next);
        }
        assert_eq!(score(&correct), 1.0);
        assert_eq!(score(&wrong), 0.0);
    }
}

#[test]
fn audit_seed_coverage() {
    let mut recall_counts = [0; 2];
    let mut sequences = std::collections::HashSet::new();
    for seed in 56576..57088 {
        let mut game = trial("chain", 6, seed);
        let mut sequence = 0;
        while !game.is_over() {
            let cue = game.reference_action().unwrap();
            sequence = 2 * sequence + cue;
            game.step(cue);
        }
        sequences.insert(sequence);
        let mut recall = trial("recall", 10, seed);
        let mut types = Vec::new();
        for _ in 0..9 {
            types.push(frame(&recall).action_type(0));
            recall.step(0);
        }
        let cue = recall.reference_action().unwrap();
        recall_counts[cue] += 1;
        assert_eq!(types[0], 2 + cue);
        assert_eq!(types[1..], [4; 8]);
    }
    println!(
        "recall {recall_counts:?}, distinct six-cue sequences {}",
        sequences.len()
    );
    assert!(recall_counts.iter().all(|&n| n > 0));
    assert_eq!(sequences.len(), 64);
}
