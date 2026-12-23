use aa_lab::*;
use aa_sim::{Game, Outcome, Rng, spec};

fn exercise<T: Scenario>() {
    let mut rng = Rng::new(99);
    for seed in 0..90 {
        let settings = spec::<Adapter<T>>()
            .parse_settings(&format!("{{\"difficulty\":{}}}", seed % 3 + 1))
            .unwrap();
        let mut g = Adapter::<T>::new(seed, &settings);
        for _ in 0..128 {
            assert_eq!(g.0.view().len(), T::FEATURES.len());
            assert!(g.to_play() < T::PLAYERS);
            assert!((1..=T::MOVES.len()).contains(&g.n_actions()));
            let reference = g.reference_action().unwrap();
            assert!(reference < g.n_actions());
            if T::PRIVATE {
                let sampled = g.sample_hidden(&mut rng).unwrap();
                assert_eq!(sampled.observation_key(), g.observation_key());
                assert_eq!(sampled.reference_action(), Some(reference));
                assert_eq!(sampled.0.legal(), g.0.legal());
            }
            let mut copy = g.clone();
            let action = if seed % 2 == 0 {
                reference
            } else {
                rng.below(g.n_actions() as u32) as usize
            };
            g.step(action);
            copy.step(action);
            assert_eq!(g.state_key(), copy.state_key());
            if g.is_over() {
                break;
            }
        }
        assert!(g.is_over() && g.n_actions() == 0 && g.reference_action().is_none());
        let mut scores = vec![0.; T::PLAYERS];
        let mut scalars = scores.clone();
        g.outcome(&mut Outcome::new(&mut scores, &mut scalars, T::PLAYERS));
        if T::SHARED {
            assert!(
                scores
                    .iter()
                    .all(|&v| v == scores[0] && (v == 0. || v == 1.))
            );
        } else if T::PLAYERS > 1 {
            assert_eq!(scores.iter().sum::<f32>(), 1.);
        }
    }
}
#[test]
fn legal_traces() {
    exercise::<Auction>();
    exercise::<Dungeon>();
    exercise::<Dice>();
    exercise::<Council>();
    exercise::<Workers>();
    exercise::<Draft>();
    exercise::<Territory>();
    exercise::<Expedition>();
    exercise::<Supply>();
    exercise::<Arena>();
}
#[test]
fn bid_secret_until_resolution() {
    let s = spec::<Adapter<Auction>>().parse_settings("{}").unwrap();
    let mut a = Adapter::<Auction>::new(6, &s);
    let mut b = a.clone();
    a.step(0);
    b.step(2);
    assert_ne!(a.state_key(), b.state_key());
    assert_eq!(a.observation_key(), b.observation_key());
    assert_eq!(a.reference_action(), b.reference_action());
    for i in 0..32 {
        assert_eq!(
            a.sample_hidden(&mut Rng::new(i)).unwrap().state_key(),
            b.sample_hidden(&mut Rng::new(i)).unwrap().state_key()
        );
    }
    a.step(0);
    b.step(0);
    assert_ne!(a.observation_key(), b.observation_key());
}
#[test]
fn role_rotation() {
    for rotation in 0..4 {
        let s = spec::<Adapter<Dungeon>>()
            .parse_settings(&format!("{{\"rotation\":{rotation}}}"))
            .unwrap();
        let mut g = Adapter::<Dungeon>::new(2, &s);
        for seat in 0..4 {
            assert_eq!(g.0.view()[6], (seat + rotation) % 4);
            g.step(0);
        }
    }
}

#[test]
fn simultaneous_arena_attacks_and_guard() {
    let settings = spec::<Adapter<Arena>>().parse_settings("{}").unwrap();
    let mut tied = (0..100)
        .map(|seed| Adapter::<Arena>::new(seed, &settings))
        .find(|g| g.0.view()[2] == g.0.view()[3])
        .unwrap();
    let mut defended = tied.clone();
    tied.step(1);
    defended.step(2);
    assert_eq!(tied.observation_key(), defended.observation_key());
    assert_ne!(tied.state_key(), defended.state_key());
    tied.step(1);
    defended.step(1);
    assert_eq!(&tied.0.view()[..2], &[13, 13]);
    assert_eq!(&defended.0.view()[..2], &[20, 20]);
}

#[test]
fn dice_refunds_expose_the_bad_economy() {
    // The same legal build and recycle actions generate income under the bad rule.
    for (refund, expected) in [(2, 3), (16, 17)] {
        let settings = spec::<Adapter<Dice>>()
            .parse_settings(&format!(r#"{{"refund":{refund}}}"#))
            .unwrap();
        let mut g = Adapter::<Dice>::new(31, &settings);
        g.step(1);
        let sell = g.0.legal().iter().position(|&m| m == 3).unwrap();
        g.step(sell);
        assert_eq!(&g.0.view()[..2], &[expected, 0]);
    }
}

#[test]
fn supply_quantity_is_delayed_two_weeks() {
    let settings = spec::<Adapter<Supply>>().parse_settings("{}").unwrap();
    let mut a = Adapter::<Supply>::new(84, &settings);
    let mut b = a.clone();
    a.step(4);
    b.step(0);
    assert_eq!(a.0.view()[0], b.0.view()[0]);
    a.step(0);
    b.step(0);
    assert_eq!(a.0.view()[0], b.0.view()[0]);
    a.step(0);
    b.step(0);
    assert_eq!(a.0.view()[0] - b.0.view()[0], 400);
}
