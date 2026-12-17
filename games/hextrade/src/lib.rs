//! Hextrade: an original hex trading game for 3 or 4 players (README.md has the rulebook), and a
//! complete multiplayer simulator for the AlphaArena protocol (docs/protocol.md) built on the shared
//! crate `aa_sim`. It is the test bed for multiplayer self-play: every frame is encoded from the acting
//! seat's perspective, and decisions move between seats (answers to trade proposals).
//!
//! - `board`: the fixed board graph and the layout rolled per game.
//! - `game`, `bot`: the rules and the scripted reference bot.
//! - `schema`, `encode`, `describe`: the schema, the frame of a decision point and readable text.
//! - Bindings (all from `aa_sim`): the C
//!   interface exported from the same library, and `src/bin/hextrade-server.rs`.

#![allow(clippy::needless_range_loop)] // boards and hands are indexed by site, edge, hex and resource

pub mod board;
pub mod bot;
pub mod describe;
pub mod encode;
pub mod game;
pub mod schema;

pub use game::Hextrade;

impl aa_sim::Game for Hextrade {
    fn schema() -> serde_json::Value {
        schema::schema()
    }

    fn new(seed: u64, settings: &aa_sim::Settings) -> Self {
        Hextrade::new(seed, settings.players())
    }

    fn n_actions(&self) -> usize {
        self.acts.len()
    }

    fn step(&mut self, action: usize) {
        self.apply(action);
    }

    fn is_over(&self) -> bool {
        Hextrade::is_over(self)
    }

    fn to_play(&self) -> usize {
        self.to_play
    }

    /// The first seat to the target scores 1; at the round cap the seats with the most points share 1.
    fn outcome(&self, out: &mut aa_sim::Outcome) {
        out.share(&self.winners);
        for s in 0..self.n {
            out.set_scalars(s, &self.scalars(s));
        }
    }

    fn encode(&self, f: &mut aa_sim::Frame) {
        encode::encode(self, f);
    }

    fn reference_action(&self) -> Option<usize> {
        Some(bot::choose(self))
    }

    fn describe(&self) -> String {
        describe::describe(self)
    }

    fn sample_hidden(&self, rng: &mut aa_sim::Rng) -> Option<Self> {
        self.redeal(rng)
    }

    fn state_key(&self) -> u64 {
        Hextrade::state_key(self)
    }

    fn observation_key(&self) -> u64 {
        Hextrade::observation_key(self)
    }

    fn heuristic(&self, scores: &mut [f32]) {
        Hextrade::heuristic(self, scores);
    }
}

aa_sim::export_c_abi!(Hextrade);

#[cfg(test)]
mod tests {
    use aa_sim::sim::EnvState;
    use aa_sim::{Rng, Sim};

    use super::Hextrade;
    use crate::game::{N_SCALARS, TARGET};

    /// Plays every env to the end through `aa_sim::Sim` with every frame fully validated (protocol
    /// section 3.2), mixing random legal actions and the reference bot, 3 and 4 seats. Checks the
    /// per-seat scores and scalars at the end. Returns how many games reached the target.
    fn play(n: usize, p_bot: f64, seed: u64) -> usize {
        let mut sim = Sim::<Hextrade>::new(n as i64, r#"{"validate": true, "threads": 4}"#).unwrap();
        let ids: Vec<i32> = (0..n as i32).collect();
        for players in [3, 4] {
            let sel: Vec<i32> = ids.iter().copied().filter(|&e| e as usize % 2 == players - 3).collect();
            let seeds: Vec<u64> = sel.iter().map(|&e| e as u64 + seed).collect();
            sim.reset_many(&sel, &seeds, &format!(r#"{{"players": {players}}}"#)).unwrap();
        }
        let mut r = Rng::new(seed);
        let mut live = ids.clone();
        let mut reached = 0;
        let (p, k) = (4, N_SCALARS);
        while !live.is_empty() {
            let m = live.len();
            let mut bot = vec![0i32; m];
            sim.reference_actions(&live, &mut bot).unwrap();
            let acts: Vec<i32> = (0..m)
                .map(|i| {
                    let f = sim.frame(live[i]).unwrap();
                    let players = 3 + live[i] as usize % 2;
                    assert!(f.to_play() < players);
                    let n_act = f.n_actions() as u32;
                    if (r.below(1000) as f64) < 1000.0 * p_bot { bot[i] } else { r.below(n_act) as i32 }
                })
                .collect();
            let (mut d, mut st, mut sc, mut sl) =
                (vec![0u8; m], vec![0i8; m], vec![0f32; m * p], vec![0f32; m * p * k]);
            sim.step_many(&live, &acts, &mut d, &mut st, &mut sc, &mut sl).unwrap();
            for i in 0..m {
                assert_eq!(st[i], 0, "env {}: {:?}", live[i], sim.last_error(live[i]).unwrap());
                let players = 3 + live[i] as usize % 2;
                let scores = &sc[i * p..(i + 1) * p];
                if d[i] == 0 {
                    assert!(scores.iter().all(|&x| x == 0.0));
                    continue;
                }
                let total: f32 = scores.iter().sum();
                assert!((total - 1.0).abs() < 1e-5, "{scores:?}");
                assert!(scores[players..].iter().all(|&x| x == 0.0));
                let g = sim.game(live[i]).unwrap().unwrap();
                for s in 0..players {
                    assert_eq!(sl[(i * p + s) * k], g.seats[s].points as f32);
                    assert_eq!(scores[s] > 0.0, g.winners.contains(&s));
                }
                if g.seats[..players].iter().any(|s| s.points >= TARGET) {
                    reached += 1;
                    assert_eq!(g.winners.len(), 1);
                    assert_eq!(scores[g.winners[0]], 1.0);
                }
            }
            live = (0..m).filter(|&i| d[i] == 0).map(|i| live[i]).collect();
        }
        assert!(ids.iter().all(|&e| sim.state(e).unwrap() == EnvState::Over));
        reached
    }

    #[test]
    fn every_frame_is_valid_through_the_crate() {
        play(200, 0.0, 1);
        let reached = play(200, 0.9, 1000);
        assert!(reached > 150, "mostly-bot games reached the target only {reached}/200 times");
    }
}

#[cfg(test)]
mod planning_tests {
    use aa_sim::{Rng, Sim};

    use super::Hextrade;
    use crate::game::N_RES;

    fn step(sim: &mut Sim<Hextrade>, env: i32, action: i32) -> bool {
        let (mut d, mut st, mut sc, mut sl) = ([0u8], [0i8], [0f32; 4], [0f32; 4 * crate::game::N_SCALARS]);
        sim.step_many(&[env], &[action], &mut d, &mut st, &mut sc, &mut sl).unwrap();
        assert_eq!(st[0], 0, "{:?}", sim.last_error(env).unwrap());
        d[0] == 1
    }

    fn keys(sim: &Sim<Hextrade>, env: i32) -> (u64, u64) {
        let (mut state, mut obs) = ([0u64], [0u64]);
        sim.state_keys(&[env], &mut state).unwrap();
        sim.observation_keys(&[env], &mut obs).unwrap();
        (state[0], obs[0])
    }

    /// Real games, sampled at many decision points of every seat: each sample keeps the acting seat's
    /// cards, every hand size and all public evidence, changes other hands, and plays on by the rules.
    #[test]
    fn sampled_hands_fit_public_history_from_every_seat() {
        let mut sim = Sim::<Hextrade>::new(3, r#"{"validate": true}"#).unwrap();
        let (mut samples, mut changed, mut bounded) = (0, 0, 0);
        let mut seats_seen = [false; 4];
        for seed in 0..6u64 {
            sim.reset_many(&[0], &[seed], &format!(r#"{{"players": {}}}"#, 3 + seed % 2)).unwrap();
            let mut r = Rng::new(seed);
            let mut turn = 0;
            loop {
                turn += 1;
                if turn % 9 == 0 {
                    let real = sim.game(0).unwrap().unwrap().clone();
                    let me = real.to_play;
                    seats_seen[me] = true;
                    let (state, obs) = keys(&sim, 0);
                    let mut h = [0u64];
                    sim.snapshot_many(&[0], &mut h).unwrap();
                    let mut ok = [0u8; 2];
                    sim.sample_many(&[0], &[seed * 1000 + turn], &mut ok[..1]).unwrap();
                    assert_eq!(ok[0], 1, "seed {seed} turn {turn}: a real position must be sampleable");
                    let world = sim.game(0).unwrap().unwrap().clone();
                    assert_eq!(world.seats[me], real.seats[me]);
                    assert_eq!(keys(&sim, 0).1, obs);
                    changed += usize::from(keys(&sim, 0).0 != state);
                    for s in (0..real.n).filter(|&s| s != me) {
                        let (a, b) = (&real.seats[s], &world.seats[s]);
                        assert_eq!((a.cards(), a.least, a.most, a.points), (b.cards(), b.least, b.most, b.points));
                        for res in 0..N_RES {
                            // The open balance (cards everyone watched arrive and leave) is unchanged.
                            assert_eq!(
                                a.hand[res] as i16 - a.secret[res] as i16,
                                b.hand[res] as i16 - b.secret[res] as i16
                            );
                            assert!(b.secret[res] >= b.least[res] && b.secret[res] <= b.most[res]);
                            bounded += usize::from(a.least[res] > 0 || a.most[res] < 3);
                        }
                    }
                    // Identical observations sample identical worlds, whatever the true hands are.
                    sim.restore_many(&[1], &h).unwrap();
                    sim.sample_many(&[0, 1], &[77, 77], &mut ok).unwrap();
                    assert_eq!(ok, [1, 1]);
                    assert_eq!(keys(&sim, 0), keys(&sim, 1));
                    // The sampled world plays to the end without breaking a rule.
                    let mut w = Rng::new(turn);
                    loop {
                        let n = sim.frame(1).unwrap().n_actions() as u32;
                        if step(&mut sim, 1, w.below(n) as i32) {
                            break;
                        }
                    }
                    sim.restore_many(&[0], &h).unwrap();
                    sim.release_many(&h).unwrap();
                    assert_eq!(keys(&sim, 0).0, state);
                    samples += 1;
                }
                let n = sim.frame(0).unwrap().n_actions() as u32;
                let mut bot = [0i32];
                sim.reference_actions(&[0], &mut bot).unwrap();
                let a = if r.below(5) == 0 { r.below(n) as i32 } else { bot[0] };
                if step(&mut sim, 0, a) {
                    break;
                }
            }
        }
        assert!(samples > 40 && changed > samples / 2, "{samples} samples, {changed} changed");
        assert!(bounded > 0, "public play never constrained a hand");
        assert!(seats_seen[..3].iter().all(|&s| s));
    }

    #[test]
    fn hextrade_has_no_proofs_and_says_so() {
        let mut sim = Sim::<Hextrade>::new(1, "{}").unwrap();
        sim.reset_many(&[0], &[1], "{}").unwrap();
        let e = sim.proof_many(&[0], &mut [0], &mut [0.0; 4]).unwrap_err();
        assert_eq!(e, "hextrade does not declare capability terminal_proof");
        let mut v = [0f32; 4];
        sim.heuristic_values(&[0], &mut v).unwrap();
        assert!((v.iter().sum::<f32>() - 1.0).abs() < 1e-5);
    }
}
