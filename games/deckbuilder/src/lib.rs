//! AlphaArena's example game: a small deckbuilder run, and a complete simulator for the AlphaArena
//! protocol (docs/protocol.md) built on the shared crate `aa_sim`. Use it as the template for a new
//! simulator: the game supplies its rules, its schema and how it encodes a decision point; `aa_sim`
//! supplies the batching, snapshots, errors, frame formats and all three bindings.
//!
//! - `content`, `game`, `bot`: the rules, the content tables and the scripted reference bot.
//! - `schema`, `encode`, `describe`: the schema, the frame of a decision point and readable text.
//! - Bindings (all from `aa_sim`): the PyO3 module `aa_deckbuilder._native` (feature `python`), the C
//!   interface exported from the same library, and `src/bin/deckbuilder-server.rs`.

pub mod bot;
pub mod content;
pub mod describe;
pub mod encode;
pub mod game;
pub mod schema;

pub use game::Deckbuilder;

impl aa_sim::Game for Deckbuilder {
    fn schema() -> serde_json::Value {
        schema::schema()
    }

    fn new(seed: u64, settings: &aa_sim::Settings) -> Self {
        Deckbuilder::start(seed, settings.int("ascension") as u8)
    }

    fn n_actions(&self) -> usize {
        self.actions.len()
    }

    fn step(&mut self, action: usize) {
        self.apply(action);
    }

    fn is_over(&self) -> bool {
        self.is_done()
    }

    /// Single-player: seat 0 scores 1 for a win, 0 for a loss.
    fn outcome(&self, out: &mut aa_sim::Outcome) {
        if self.won {
            out.win(0);
        }
        out.set_scalars(0, &self.scalars());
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

aa_sim::export_c_abi!(Deckbuilder);

#[cfg(feature = "python")]
aa_sim::python_module!(Deckbuilder, _native);

#[cfg(test)]
mod tests {
    use aa_sim::sim::EnvState;
    use aa_sim::{Rng, Sim};

    use super::Deckbuilder;

    /// Plays every env to the end through `aa_sim::Sim` with every frame fully validated (protocol
    /// section 3.2), mixing random legal actions and the reference bot. Returns the wins.
    fn play(n: usize, ascension: u8, p_bot: f64, seed: u64) -> usize {
        let mut sim = Sim::<Deckbuilder>::new(n as i64, r#"{"validate": true, "threads": 4}"#).unwrap();
        let ids: Vec<i32> = (0..n as i32).collect();
        let seeds: Vec<u64> = (0..n as u64).map(|s| s + seed).collect();
        sim.reset_many(&ids, &seeds, &format!(r#"{{"ascension": {ascension}}}"#)).unwrap();
        let mut r = Rng::new(seed);
        let mut live = ids.clone();
        let mut wins = 0;
        while !live.is_empty() {
            let m = live.len();
            let mut bot = vec![0i32; m];
            sim.reference_actions(&live, &mut bot).unwrap();
            let acts: Vec<i32> = (0..m)
                .map(|i| {
                    let k = sim.frame(live[i]).unwrap().n_actions() as u32;
                    if (r.below(1000) as f64) < 1000.0 * p_bot { bot[i] } else { r.below(k) as i32 }
                })
                .collect();
            let (mut d, mut st, mut sc, mut sl) = (vec![0u8; m], vec![0i8; m], vec![0f32; m], vec![0f32; m * 5]);
            sim.step_many(&live, &acts, &mut d, &mut st, &mut sc, &mut sl).unwrap();
            for i in 0..m {
                assert_eq!(st[i], 0, "seed {}: {:?}", seeds[live[i] as usize], sim.last_error(live[i]).unwrap());
                wins += (sc[i] == 1.0) as usize;
            }
            live = (0..m).filter(|&i| d[i] == 0).map(|i| live[i]).collect();
        }
        assert!(ids.iter().all(|&e| sim.state(e).unwrap() == EnvState::Over));
        wins
    }

    #[test]
    fn every_frame_is_valid_through_the_crate() {
        for asc in 0..=5 {
            assert!(play(100, asc, 0.0, 1000 * asc as u64) < 10, "random play wins too often");
        }
        let wins = play(300, 0, 0.9, 77);
        assert!(wins > 10, "mostly-bot play won only {wins}/300");
    }
}
