//! AlphaArena's example game: a small deckbuilder run, and a complete simulator for the AlphaArena
//! protocol (docs/protocol.md) built on the shared crate `aa_sim`. Use it as the template for a new
//! simulator: the game supplies its rules, its schema and how it encodes a decision point; `aa_sim`
//! supplies the batching, snapshots, errors, frame formats and both bindings.
//!
//! - `content`, `game`, `bot`: the rules, the content tables and the scripted reference bot.
//! - `schema`, `encode`, `describe`: the schema, the frame of a decision point and readable text.
//! - Bindings (all from `aa_sim`): the C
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
        let mut game = Deckbuilder::lesson(seed, settings.int("ascension") as u8, settings.int("lesson") as u8);
        game.exhaust_recall = settings.int("exhaust_recall") == 1;
        game.exhaust_sidestep = settings.int("exhaust_sidestep") == 1;
        game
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

    fn sample_hidden(&self, rng: &mut aa_sim::Rng) -> Option<Self> {
        Some(self.redeal(Some(rng)))
    }

    fn state_key(&self) -> u64 {
        Deckbuilder::state_key(self)
    }

    fn observation_key(&self) -> u64 {
        Deckbuilder::observation_key(self)
    }

    fn heuristic(&self, scores: &mut [f32]) {
        scores[0] = Deckbuilder::heuristic(self);
    }
}

aa_sim::export_c_abi!(Deckbuilder);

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

#[cfg(test)]
mod planning_tests {
    use aa_sim::{Rng, Sim};

    use super::Deckbuilder;

    fn step(sim: &mut Sim<Deckbuilder>, env: i32, action: i32) -> bool {
        let (mut d, mut st, mut sc, mut sl) = ([0u8], [0i8], [0f32; 1], [0f32; crate::game::N_SCALARS]);
        sim.step_many(&[env], &[action], &mut d, &mut st, &mut sc, &mut sl).unwrap();
        assert_eq!(st[0], 0, "{:?}", sim.last_error(env).unwrap());
        d[0] == 1
    }

    fn keys(sim: &Sim<Deckbuilder>, env: i32) -> (u64, u64) {
        let (mut state, mut obs) = ([0u64], [0u64]);
        sim.state_keys(&[env], &mut state).unwrap();
        sim.observation_keys(&[env], &mut obs).unwrap();
        (state[0], obs[0])
    }

    /// Real runs, sampled at many decision points: the draw pile keeps its cards and loses its order,
    /// the shown state is untouched, twins sample alike, and the sampled run plays on by the rules.
    #[test]
    fn sampled_draw_order_keeps_everything_the_player_sees() {
        let mut sim = Sim::<Deckbuilder>::new(2, r#"{"validate": true}"#).unwrap();
        let (mut samples, mut reordered, mut futures) = (0, 0, 0);
        for seed in 0..5u64 {
            sim.reset_many(&[0], &[seed], "{}").unwrap();
            let mut r = Rng::new(seed);
            let mut turn = 0;
            loop {
                turn += 1;
                if turn % 6 == 0 {
                    let real = sim.game(0).unwrap().unwrap().clone();
                    let (state, obs) = keys(&sim, 0);
                    let mut h = [0u64];
                    sim.snapshot_many(&[0], &mut h).unwrap();
                    let mut ok = [0u8; 2];
                    sim.sample_many(&[0], &[seed * 1000 + turn], &mut ok[..1]).unwrap();
                    assert_eq!(ok[0], 1, "seed {seed} turn {turn}");
                    let world = sim.game(0).unwrap().unwrap().clone();
                    assert_eq!(crate::describe::describe(&world), crate::describe::describe(&real));
                    let sorted = |g: &Deckbuilder| {
                        let mut d: Vec<(u8, bool)> = g.draw.iter().map(|c| (c.id, c.up)).collect();
                        d.sort_unstable();
                        d
                    };
                    assert_eq!(sorted(&world), sorted(&real));
                    assert_eq!(
                        (&world.hand, &world.discard, world.player.hp),
                        (&real.hand, &real.discard, real.player.hp)
                    );
                    reordered += usize::from(world.draw != real.draw);
                    assert_eq!(keys(&sim, 0).1, obs);
                    futures += usize::from(keys(&sim, 0).0 != state);
                    sim.restore_many(&[1], &h).unwrap();
                    sim.sample_many(&[0, 1], &[9, 9], &mut ok).unwrap();
                    assert_eq!(ok, [1, 1]);
                    assert_eq!(keys(&sim, 0), keys(&sim, 1));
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
                let mut bot = [0i32];
                sim.reference_actions(&[0], &mut bot).unwrap();
                let n = sim.frame(0).unwrap().n_actions() as u32;
                if step(&mut sim, 0, if r.below(6) == 0 { r.below(n) as i32 } else { bot[0] }) {
                    break;
                }
            }
        }
        assert!(samples > 30 && reordered > samples / 3 && futures == samples, "{samples} {reordered} {futures}");
        let mut v = [0f32];
        sim.reset_many(&[0], &[1], "{}").unwrap();
        sim.heuristic_values(&[0], &mut v).unwrap();
        assert!((0.0..=1.0).contains(&v[0]));
        assert!(sim.proof_many(&[0], &mut [0], &mut [0.0]).is_err());
    }
}
