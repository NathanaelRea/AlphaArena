//! Mist Run. A simultaneous choice implemented as two private commitments.
//! See docs/commitment.md for the payoff matrix and audit.
use aa_sim::schema::{ActionType, EntityType, Field, Schema, Setting};
use aa_sim::{Frame, Game, Key, Outcome, Rng, Settings};

const LANES: [&str; 3] = ["clear", "haze", "fog"];
// Out of four equally likely outcomes when the courier and inspector meet.
const HITS: [u32; 3] = [4, 2, 1];

#[derive(Clone, Debug)]
pub struct Commitment {
    inspector: usize,
    turn: usize,
    choices: [usize; 2],
    bot: [usize; 2],
    roll: u32,
}

fn mixed(rng: &mut Rng) -> usize {
    rng.weighted(&[1, 2, 4])
}

impl Game for Commitment {
    fn schema() -> serde_json::Value {
        Schema::new("commitment", "1.0")
            .all_capabilities()
            .players(2, 2)
            .planning(&["sample_hidden", "state_key", "observation_key"])
            .setting(Setting::cat(
                "first",
                &["inspector", "courier"],
                "inspector",
            ))
            .entity(EntityType::new("role", 1).fields([Field::boolean("inspector")]))
            .action(ActionType::new(LANES[0]))
            .action(ActionType::new(LANES[1]))
            .action(ActionType::new(LANES[2]))
            .max_actions(3)
            .scalars(["inspector", "clear", "haze", "fog", "met", "caught"])
            .build()
    }

    fn new(seed: u64, s: &Settings) -> Self {
        // Separate streams so reversing the order keeps role-specific draws fixed.
        let inspector = s.cat("first");
        let mut bot = [0; 2];
        bot[inspector] = mixed(&mut Rng::stream(seed, 10));
        bot[1 - inspector] = mixed(&mut Rng::stream(seed, 11));
        Self {
            inspector,
            turn: 0,
            choices: [0; 2],
            bot,
            roll: Rng::stream(seed, 12).below(4),
        }
    }
    fn to_play(&self) -> usize {
        self.turn.min(1)
    }
    fn n_actions(&self) -> usize {
        if self.is_over() { 0 } else { 3 }
    }
    fn step(&mut self, a: usize) {
        self.choices[self.turn] = a;
        self.turn += 1;
    }
    fn is_over(&self) -> bool {
        self.turn == 2
    }
    fn outcome(&self, out: &mut Outcome) {
        let met = self.choices[0] == self.choices[1];
        let caught = met && self.roll < HITS[self.choices[0]];
        out.win(if caught {
            self.inspector
        } else {
            1 - self.inspector
        });
        for (seat, &action) in self.choices.iter().enumerate() {
            let mut fields = [0.; 6];
            fields[0] = (seat == self.inspector) as u8 as f32;
            fields[1 + action] = 1.;
            fields[4] = met as u8 as f32;
            fields[5] = caught as u8 as f32;
            out.set_scalars(seat, &fields);
        }
    }
    fn encode(&self, f: &mut Frame) {
        f.set_to_play(self.to_play());
        f.entity(0, 0, &[(self.to_play() == self.inspector) as u8 as f32]);
        for lane in 0..self.n_actions() {
            f.action(lane, 0, &[], &[]);
        }
    }
    fn reference_action(&self) -> Option<usize> {
        (!self.is_over()).then_some(self.bot[self.to_play()])
    }
    fn describe(&self) -> String {
        let role = if self.to_play() == self.inspector {
            "inspector"
        } else {
            "courier"
        };
        format!("{role} chooses clear, haze or fog")
    }
    fn state_key(&self) -> u64 {
        Key::new().debug(self).finish()
    }
    fn observation_key(&self) -> u64 {
        Key::new().debug(&(self.turn, self.inspector)).finish()
    }
    fn sample_hidden(&self, rng: &mut Rng) -> Option<Self> {
        if self.is_over() {
            return None;
        }
        let mut sampled = self.clone();
        sampled.roll = rng.below(4);
        sampled.bot = [mixed(rng), mixed(rng)];
        // The equilibrium prior is explicit, independent of the actual opponent.
        if self.turn == 1 {
            sampled.choices[0] = mixed(rng);
        }
        Some(sampled)
    }
}

aa_sim::export_c_abi!(Commitment);
#[cfg(test)]
mod tests;
