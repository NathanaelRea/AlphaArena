//! Hextrade: an original hex trading game for 3 or 4 players (README.md has the rulebook), and a
//! complete multiplayer simulator for the AlphaArena protocol (docs/protocol.md) built on the shared
//! crate `aa_sim`. It is the test bed for multiplayer self-play: every frame is encoded from the acting
//! seat's perspective, and decisions move between seats (answers to trade proposals).
//!
//! - `board`: the fixed board graph and the layout rolled per game.
//! - `game`, `bot`: the rules and the scripted reference bot.
//! - `schema`, `encode`, `describe`: the schema, the frame of a decision point and readable text.
//! - Bindings (all from `aa_sim`): the PyO3 module `aa_hextrade._native` (feature `python`), the C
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
}

aa_sim::export_c_abi!(Hextrade);

#[cfg(feature = "python")]
aa_sim::python_module!(Hextrade, _native);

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
