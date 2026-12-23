use super::*;

fn start(first: &str, seed: u64) -> Commitment {
    let params = aa_sim::spec::<Commitment>()
        .parse_settings(&format!(r#"{{"first":"{first}"}}"#))
        .unwrap();
    Commitment::new(seed, &params)
}

fn frame(g: &Commitment) -> Vec<u8> {
    let mut f = Frame::new(aa_sim::spec::<Commitment>());
    g.encode(&mut f);
    f.validate().unwrap();
    assert_eq!(f.to_play(), g.turn);
    assert_eq!(f.n_actions(), 3);
    assert_eq!(f.row(0, 0), &[(g.turn == g.inspector) as u8 as f32]);
    for action in 0..3 {
        assert_eq!(f.action_type(action), action);
    }
    let mut bytes = Vec::new();
    f.write_binary(&mut bytes);
    bytes
}

#[test]
fn exhaustive_payoffs_and_minimax() {
    for first in ["courier", "inspector"] {
        let mut matrix = [[0_u32; 3]; 3];
        for (row, hits) in matrix.iter_mut().enumerate() {
            for (col, total) in hits.iter_mut().enumerate() {
                for roll in 0..4 {
                    let mut g = start(first, 0);
                    g.roll = roll;
                    let i = g.inspector;
                    let actions = if i == 0 { [row, col] } else { [col, row] };
                    for a in actions {
                        assert!(!g.is_over());
                        assert_eq!(g.n_actions(), 3);
                        g.step(a);
                    }
                    assert!(g.is_over());
                    assert_eq!(g.n_actions(), 0);
                    assert_eq!(g.reference_action(), None);
                    assert!(g.sample_hidden(&mut Rng::new(0)).is_none());
                    let mut scores = [0.; 2];
                    let mut scalars = [0.; 12];
                    g.outcome(&mut Outcome::new(&mut scores, &mut scalars, 2));
                    assert_eq!(scores[0] + scores[1], 1.);
                    assert_eq!(scalars[6 * i], 1.);
                    assert_eq!(scalars[6 * i + 1 + row], 1.);
                    assert_eq!(scalars[6 * (1 - i) + 1 + col], 1.);
                    assert_eq!(scalars[4], (row == col) as u8 as f32);
                    assert_eq!(scalars[11], scores[i]);
                    *total += scores[i] as u32;
                }
            }
        }
        assert_eq!(matrix, [[4, 0, 0], [0, 2, 0], [0, 0, 1]]);
        // Against a 1:2:4 mix every pure response wins the inspector 4/28.
        for k in 0..3 {
            let mix = [1, 2, 4];
            assert_eq!((0..3).map(|j| matrix[k][j] * mix[j]).sum::<u32>(), 4);
            assert_eq!((0..3).map(|j| matrix[j][k] * mix[j]).sum::<u32>(), 4);
        }
    }
}

#[test]
fn no_trace_of_commitment_or_future_roll() {
    for first in ["courier", "inspector"] {
        for turn in 0..2 {
            let mut base = start(first, 0);
            if turn == 1 {
                base.step(0);
            }
            for lane in 0..3 {
                for roll in 0..4 {
                    let mut other = start(first, 0);
                    other.roll = roll;
                    if turn == 1 {
                        other.step(lane);
                    }
                    assert_eq!(other.reference_action(), base.reference_action());
                    assert_eq!(other.describe(), base.describe());
                    assert_eq!(frame(&other), frame(&base));
                    assert_eq!(other.observation_key(), base.observation_key());
                    if turn == 1 && lane != 0 {
                        assert_ne!(other.state_key(), base.state_key());
                    }
                    for draw in 0..32 {
                        let sample = other.sample_hidden(&mut Rng::new(draw)).unwrap();
                        let expected = base.sample_hidden(&mut Rng::new(draw)).unwrap();
                        assert_eq!(sample.state_key(), expected.state_key());
                        assert_eq!(frame(&sample), frame(&base));
                        assert_eq!(sample.observation_key(), base.observation_key());
                    }
                }
            }
        }
    }
}

#[test]
fn reference_streams_follow_roles_and_are_independent() {
    let mut joint = [[0_usize; 3]; 3];
    for seed in 0..32768 {
        let mut a = start("inspector", seed);
        let mut b = start("courier", seed);
        assert_eq!(a.roll, b.roll);
        let inspector = a.reference_action().unwrap();
        let courier = b.reference_action().unwrap();
        a.step(inspector);
        b.step(courier);
        assert_eq!(a.reference_action(), Some(courier));
        assert_eq!(b.reference_action(), Some(inspector));
        joint[inspector][courier] += 1;
    }
    for (i, row) in joint.iter().enumerate() {
        for (j, n) in row.iter().enumerate() {
            let expected = (1 << (i + j)) as f64 / 49.;
            assert!((*n as f64 / 32768. - expected).abs() < 0.01);
        }
    }
}
