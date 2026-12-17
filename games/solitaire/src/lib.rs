//! Klondike solitaire for AlphaArena (docs/protocol.md), built on the shared crate
//! `aa_sim`: a single-player card game with hidden cards and long games, in draw 1 and draw 3.
//!
//! - `game`, `bot`: the rules (with the rules that keep every game finite) and the scripted reference bot.
//! - `schema`, `encode`, `describe`: the schema, the frame of a decision point and readable text.
//! - Bindings (all from `aa_sim`): the C
//!   interface exported from the same library, and `src/bin/solitaire-server.rs`.

pub mod access;
pub mod bot;
mod dead;
pub mod describe;
pub mod encode;
pub mod game;
pub mod plan;
pub mod schema;
pub mod search;

pub use game::Solitaire;

impl aa_sim::Game for Solitaire {
    fn schema() -> serde_json::Value {
        schema::schema()
    }

    fn new(seed: u64, settings: &aa_sim::Settings) -> Self {
        Solitaire::start(seed, settings.int("draw") as u8)
            .with_dead_position_detection(settings.int("dead_position_detection") != 0)
            .with_memory(settings.int("memory") != 0)
    }

    fn n_actions(&self) -> usize {
        self.actions.len()
    }

    fn step(&mut self, action: usize) {
        self.apply(action);
    }

    fn is_over(&self) -> bool {
        Solitaire::is_over(self)
    }

    /// Single-player: seat 0 scores 1 for a win (all 52 cards on the foundations), 0 otherwise.
    fn outcome(&self, out: &mut aa_sim::Outcome) {
        if self.won() {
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
        Some(plan::redeal(self, Some(rng)))
    }

    fn state_key(&self) -> u64 {
        plan::state_key(self)
    }

    fn observation_key(&self) -> u64 {
        plan::observation_key(self)
    }

    /// A proved loss scores 0 (the only proof Klondike offers).
    fn proof(&self, _out: &mut aa_sim::Outcome) -> bool {
        plan::proven_lost(self)
    }

    fn heuristic(&self, scores: &mut [f32]) {
        scores[0] = plan::heuristic(self);
    }
}

aa_sim::export_c_abi!(Solitaire);

#[cfg(test)]
mod tests {
    use aa_sim::sim::EnvState;
    use aa_sim::{Rng, Sim};

    use super::Solitaire;
    use crate::game::{End, MAX_DECISIONS, N_SCALARS};

    /// Plays every env to the end through `aa_sim::Sim` with every frame fully validated (protocol
    /// section 3.2), mixing random legal actions and the reference bot. Returns (wins, decisions).
    fn play(n: usize, draw: u8, p_bot: f64, seed: u64) -> (usize, usize) {
        let mut sim = Sim::<Solitaire>::new(n as i64, r#"{"validate": true, "threads": 4}"#).unwrap();
        let ids: Vec<i32> = (0..n as i32).collect();
        let seeds: Vec<u64> = (0..n as u64).map(|s| s + seed).collect();
        sim.reset_many(&ids, &seeds, &format!(r#"{{"draw": {draw}}}"#)).unwrap();
        let mut r = Rng::new(seed);
        let mut live = ids.clone();
        let (mut wins, mut decisions) = (0, 0);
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
            let (mut d, mut st, mut sc, mut sl) =
                (vec![0u8; m], vec![0i8; m], vec![0f32; m], vec![0f32; m * N_SCALARS]);
            sim.step_many(&live, &acts, &mut d, &mut st, &mut sc, &mut sl).unwrap();
            decisions += m;
            for i in 0..m {
                assert_eq!(st[i], 0, "seed {}: {:?}", seeds[live[i] as usize], sim.last_error(live[i]).unwrap());
                if d[i] == 1 {
                    let s = &sl[i * N_SCALARS..(i + 1) * N_SCALARS];
                    assert_eq!(sc[i] == 1.0, s[0] == 52.0 && s[4] == End::Won as i32 as f32, "{s:?}");
                    assert!(s[2] >= 1.0 && s[2] <= MAX_DECISIONS as f32);
                }
                wins += (sc[i] == 1.0) as usize;
            }
            live = (0..m).filter(|&i| d[i] == 0).map(|i| live[i]).collect();
        }
        assert!(ids.iter().all(|&e| sim.state(e).unwrap() == EnvState::Over));
        (wins, decisions)
    }

    #[test]
    fn every_frame_is_valid_through_the_crate() {
        for draw in [1, 3] {
            let (wins, _) = play(200, draw, 0.0, 1000 * draw as u64);
            assert!(wins < 6, "random play won {wins}/200 at draw {draw}");
        }
        let (wins, _) = play(300, 1, 1.0, 77);
        assert!(wins > 30, "the bot won only {wins}/300 at draw 1");
        play(200, 2, 0.7, 5);
    }

    /// Win rates and game lengths of random play and the bot, quickly, in Rust:
    /// `cargo test --release -p aa-solitaire balance_table -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn balance_table() {
        for draw in [1u8, 3] {
            for p_bot in [0.0, 1.0] {
                let n = 4000;
                let (wins, decisions) = play(n, draw, p_bot, 0);
                println!(
                    "draw {draw} {:9}: win {:5.1}%  decisions {:6.1}",
                    if p_bot > 0.0 { "reference" } else { "random" },
                    100.0 * wins as f64 / n as f64,
                    decisions as f64 / n as f64
                );
            }
        }
    }
}

#[cfg(test)]
mod limits {
    use crate::Solitaire;
    use crate::bot;
    use aa_sim::Rng;

    /// How the decision and idle limits separate random play from the bot: win rates if the game were
    /// cut at `D` decisions or `I` idle decisions (from games played under the current limits, so only
    /// limits at or below them are meaningful):
    /// `cargo test --release -p aa-solitaire limits_table -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn limits_table() {
        for draw in [1u8, 3] {
            for policy in ["random", "bot"] {
                let n = 4000u64;
                let mut games = Vec::new();
                for seed in 0..n {
                    let mut r = Rng::new(seed ^ 0xabc);
                    let mut g = Solitaire::start(seed, draw);
                    let mut idle_max = 0;
                    while !g.is_over() {
                        let k =
                            if policy == "bot" { bot::choose(&g) } else { r.below(g.actions.len() as u32) as usize };
                        g.apply(k);
                        idle_max = idle_max.max(g.idle);
                    }
                    games.push((g.won(), g.decisions, idle_max));
                }
                let longest =
                    games.iter().filter(|g| g.0).map(|g| (g.1, g.2)).fold((0, 0), |a, b| (a.0.max(b.0), a.1.max(b.1)));
                for d in [200u32, 250, 300] {
                    let row: Vec<String> = [40u32, 50, 60, 75]
                        .iter()
                        .map(|&i| {
                            let w = games.iter().filter(|g| g.0 && g.1 <= d && g.2 < i).count();
                            format!("I{i}:{:5.1}%", 100.0 * w as f64 / n as f64)
                        })
                        .collect();
                    println!(
                        "draw {draw} {policy:6} D{d:4}: {}  (longest win {} decisions, idle {})",
                        row.join(" "),
                        longest.0,
                        longest.1
                    );
                }
            }
        }
    }
}
