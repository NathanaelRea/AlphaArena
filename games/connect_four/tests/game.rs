//! The simulator through `aa_sim::Sim`: full games, seeded openings and oracle-graded probe games.

use aa_connect_four::oracle::{Split, Verdict};
use aa_connect_four::{ConnectFour, SCALARS};
use aa_sim::sim::EnvState;
use aa_sim::{Rng, Sim};

const K: usize = SCALARS.len();

struct Step {
    done: bool,
    scores: [f32; 2],
    scalars: [f32; 2 * K],
}

fn step(sim: &mut Sim<ConnectFour>, env: i32, action: i32) -> Step {
    let (mut d, mut st, mut sc, mut sl) = ([0u8], [0i8], [0f32; 2], [0f32; 2 * K]);
    sim.step_many(&[env], &[action], &mut d, &mut st, &mut sc, &mut sl).unwrap();
    assert_eq!(st[0], 0, "{:?}", sim.last_error(env).unwrap());
    Step { done: d[0] == 1, scores: sc, scalars: sl }
}

fn scalar(s: &Step, seat: usize, name: &str) -> f32 {
    s.scalars[seat * K + SCALARS.iter().position(|&n| n == name).unwrap()]
}

#[test]
fn full_games_are_valid_and_scored() {
    let mut sim = Sim::<ConnectFour>::new(1, r#"{"validate": true}"#).unwrap();
    let mut rng = Rng::new(1);
    let (mut wins, mut draws) = ([0; 2], 0);
    for seed in 0..300u64 {
        let opening = [0, 3, 8][seed as usize % 3];
        sim.reset_many(&[0], &[seed], &format!(r#"{{"opening_plies": {opening}}}"#)).unwrap();
        let start = sim.game(0).unwrap().unwrap().clone();
        assert_eq!(start.pos.moves, opening);
        assert_eq!(Split::of(&start.pos), Split::Train, "openings come from the train split");
        loop {
            let g = sim.game(0).unwrap().unwrap().clone();
            let f = sim.frame(0).unwrap();
            assert_eq!(f.to_play(), g.pos.moves as usize % 2, "seat 0 moves at even plies");
            let n = f.n_actions() as u32;
            let mut bot = [0i32];
            sim.reference_actions(&[0], &mut bot).unwrap();
            let action = if rng.below(3) == 0 { rng.below(n) as i32 } else { bot[0] };
            let mover = g.seat_to_play();
            let s = step(&mut sim, 0, action);
            if !s.done {
                assert_eq!(s.scores, [0.0; 2]);
                continue;
            }
            let end = sim.game(0).unwrap().unwrap();
            assert_eq!(scalar(&s, 0, "plies"), end.pos.moves as f32);
            assert_eq!(scalar(&s, 1, "probe"), 0.0);
            if end.pos.lost() {
                assert_eq!(s.scores[mover], 1.0);
                assert_eq!(s.scores[1 - mover], 0.0);
                wins[mover] += 1;
            } else {
                assert!(end.pos.full());
                assert_eq!(s.scores, [0.5; 2]);
                draws += 1;
            }
            break;
        }
        assert_eq!(sim.state(0).unwrap(), EnvState::Over);
    }
    assert!(wins[0] > 30 && wins[1] > 30, "{wins:?} {draws}");
}

#[test]
fn probe_games_are_one_decision_graded_by_the_oracle() {
    let mut sim = Sim::<ConnectFour>::new(1, r#"{"validate": true}"#).unwrap();
    let mut rng = Rng::new(9);
    let (mut optimal, mut decisive) = (0, 0);
    for seed in 0..120u64 {
        let split = ["validation", "test"][(seed / 2) as usize % 2];
        let settings = format!(r#"{{"probe": "{split}", "probe_min_plies": 14, "probe_max_plies": 30}}"#);
        sim.reset_many(&[0], &[seed], &settings).unwrap();
        let g = sim.game(0).unwrap().unwrap().clone();
        assert_eq!(Split::of(&g.pos).name(), split);
        assert!((14..=30).contains(&g.pos.moves));
        let seat = (seed % 2) as usize;
        assert_eq!(sim.frame(0).unwrap().to_play(), seat, "the probed seat is seed % 2");
        let verdict = Verdict::of(&g.pos);
        let legal: Vec<usize> = g.pos.legal().collect();
        let action = rng.below(legal.len() as u32) as usize;
        let grade = verdict.grade(legal[action]);

        let s = step(&mut sim, 0, action as i32);
        assert!(s.done, "a probe game ends after one move");
        assert_eq!(s.scores[seat], grade.optimal as u8 as f32);
        assert_eq!(s.scores[1 - seat], 0.0);
        assert_eq!(scalar(&s, seat, "probe"), 1.0);
        assert_eq!(scalar(&s, 1 - seat, "probe"), 0.0);
        assert_eq!(scalar(&s, 1 - seat, "probe_optimal"), 0.0);
        assert_eq!(scalar(&s, seat, "probe_optimal"), grade.optimal as u8 as f32);
        assert_eq!(scalar(&s, seat, "probe_value"), (verdict.value as f32 + 1.0) / 2.0);
        assert_eq!(scalar(&s, seat, "probe_value_loss"), grade.value_loss);
        assert_eq!(scalar(&s, seat, "probe_decisive"), verdict.decisive() as u8 as f32);
        assert_eq!(scalar(&s, seat, "probe_tactical"), verdict.tactical() as u8 as f32);
        assert_eq!(scalar(&s, seat, "probe_missed_win"), grade.missed_win as u8 as f32);
        assert_eq!(scalar(&s, seat, "probe_allowed_loss"), grade.allowed_loss as u8 as f32);
        assert_eq!(scalar(&s, seat, "probe_ply"), g.pos.moves as f32);
        assert_eq!(scalar(&s, seat, "probe_action"), legal[action] as f32);
        assert_eq!(grade.optimal, grade.value_loss == 0.0);
        optimal += grade.optimal as usize;
        decisive += verdict.decisive() as usize;
    }
    assert!(decisive > 20 && optimal > 40 && optimal < 120, "{optimal} optimal, {decisive} decisive");
}

#[test]
fn probes_hide_nothing_and_planning_calls_keep_the_position() {
    let mut sim = Sim::<ConnectFour>::new(2, r#"{"validate": true}"#).unwrap();
    sim.reset_many(&[0, 1], &[7, 7], r#"{"probe": "test"}"#).unwrap();
    assert_eq!(sim.encode_frames(&[0]).unwrap(), sim.encode_frames(&[1]).unwrap());
    let before = sim.encode_frames(&[0]).unwrap();
    let (mut keys, mut obs) = ([0u64; 2], [0u64; 2]);
    sim.state_keys(&[0, 1], &mut keys).unwrap();
    sim.observation_keys(&[0, 1], &mut obs).unwrap();
    assert_eq!(keys[0], keys[1]);
    assert_eq!(keys, obs, "perfect information: the observation is the state");
    let mut sampled = [0u8];
    sim.sample_many(&[0], &[123], &mut sampled).unwrap();
    assert_eq!(sampled[0], 1);
    assert_eq!(sim.encode_frames(&[0]).unwrap(), before);
    // The world is an ordinary game from the same position; the real game stays a probe.
    assert!(!sim.describe(0).unwrap().contains("probe"));
    assert!(sim.describe(1).unwrap().contains("probe"));
    // The hint fields say what the oracle's tactical flags say.
    let g = sim.game(0).unwrap().unwrap().clone();
    let v = Verdict::of(&g.pos);
    let f = sim.frame(0).unwrap();
    for (i, col) in g.pos.legal().enumerate() {
        assert_eq!(f.action_fields(i)[0] == 1.0, v.wins >> col & 1 == 1);
        assert_eq!(f.action_fields(i)[1] == 1.0, v.allows >> col & 1 == 1);
    }
    // A planner plays out its candidate moves in worlds like this one: the move must not end the
    // game with the oracle's grade, as it does in the real probe game.
    let mut after = g.pos;
    after.play(g.pos.legal().next().unwrap());
    assert!(!after.is_over(), "the test needs a move that does not end the game");
    let s = step(&mut sim, 0, 0);
    assert!(!s.done);
    assert_eq!(scalar(&s, 0, "probe") + scalar(&s, 1, "probe"), 0.0);
    assert!(step(&mut sim, 1, 0).done, "the real game still ends after the probed move");
}
