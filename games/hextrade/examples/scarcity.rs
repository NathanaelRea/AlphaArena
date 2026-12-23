//! Evaluation-only server. The ordinary reference bot plays the measured seat
//! (seed modulo player count) if asked. Every other seat uses scarcity weighting.
//! Use with native eval's default seat rotation and direct players only.
use aa_hextrade::{Hextrade, bot};
use aa_sim::{Frame, Game, Outcome, Rng, Settings};

const CHALLENGER: bot::Style = bot::Style { scarcity: 1.0, ..bot::Style::REFERENCE };

#[derive(Clone)]
struct Table {
    game: Hextrade,
    measured: usize,
}

impl Game for Table {
    fn schema() -> serde_json::Value {
        Hextrade::schema()
    }

    fn new(seed: u64, settings: &Settings) -> Self {
        let n = settings.players();
        Self { game: Hextrade::new(seed, n), measured: (seed % n as u64) as usize }
    }

    fn reference_action(&self) -> Option<usize> {
        if self.game.to_play == self.measured {
            self.game.reference_action()
        } else {
            Some(bot::choose_with(&self.game, &CHALLENGER))
        }
    }

    fn n_actions(&self) -> usize {
        self.game.n_actions()
    }

    fn step(&mut self, index: usize) {
        self.game.step(index);
    }

    fn is_over(&self) -> bool {
        self.game.is_over()
    }

    fn to_play(&self) -> usize {
        self.game.to_play
    }

    fn outcome(&self, out: &mut Outcome) {
        self.game.outcome(out);
    }

    fn encode(&self, frame: &mut Frame) {
        self.game.encode(frame);
    }

    fn describe(&self) -> String {
        self.game.describe()
    }

    fn sample_hidden(&self, rng: &mut Rng) -> Option<Self> {
        self.game.redeal(rng).map(|game| Self { game, measured: self.measured })
    }

    fn state_key(&self) -> u64 {
        aa_sim::Key::new().u64(self.measured as u64).u64(self.game.state_key()).finish()
    }

    fn observation_key(&self) -> u64 {
        self.game.observation_key()
    }

    fn heuristic(&self, scores: &mut [f32]) {
        self.game.heuristic(scores);
    }
}

fn main() {
    aa_sim::server::main::<Table>("scarcity");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_other_seats_change_and_hidden_cards_do_not_affect_decisions() {
        let mut rng = Rng::new(441);
        for n in [3, 4] {
            let mut differences = 0;
            for seed in 0..24 {
                let mut table = Table { game: Hextrade::new(seed, n), measured: seed as usize % n };
                while !table.is_over() {
                    let action = table.reference_action().unwrap();
                    let sampled = table.sample_hidden(&mut rng).unwrap();
                    assert_eq!(sampled.reference_action(), Some(action));
                    if Some(action) != table.game.reference_action() {
                        assert_ne!(table.to_play(), table.measured);
                        differences += 1;
                    }
                    table.step(action);
                }
            }
            assert!(differences > 0);
        }
    }
}
