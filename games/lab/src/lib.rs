//! Small independent adapters for playtesting. All policy input, including the
//! reference's view, is obtained before stepping the private state.
use aa_sim::schema::{ActionType, EntityType, Field, Schema, Setting};
use aa_sim::{Frame, Game, Key, Outcome, Rng, Settings};
use serde_json::{Value, json};
use std::fmt::Debug;

mod auction;
mod dice;
mod dungeon;
pub use auction::Auction;
pub use dice::Dice;
pub use dungeon::Dungeon;

#[derive(Clone, Debug)]
pub struct Adapter<T>(pub T);

pub trait Scenario: Clone + Debug + Send + Sync + 'static {
    const GAME: &'static str;
    const PLAYERS: usize;
    const FEATURES: &'static [&'static str];
    const MOVES: &'static [&'static str];
    const SHARED: bool = false;
    const PRIVATE: bool = false;
    fn settings(schema: Schema) -> Schema {
        schema
    }
    fn start(seed: u64, s: &Settings) -> Self;
    fn actor(&self) -> usize {
        0
    }
    fn view(&self) -> Vec<i32>;
    fn legal(&self) -> Vec<usize> {
        (0..Self::MOVES.len()).collect()
    }
    fn apply(&mut self, action: usize);
    fn finished(&self) -> bool;
    fn points(&self, seat: usize) -> i32;
    fn bot(&self) -> usize;
    fn sample(&self, _rng: &mut Rng) -> Option<Self> {
        None
    }
}

impl<T: Scenario> Game for Adapter<T> {
    fn schema() -> Value {
        let mut schema = Schema::new(T::GAME, "1.0")
            .all_capabilities()
            .players(T::PLAYERS, T::PLAYERS)
            .planning(&["state_key", "observation_key"])
            .setting(Setting::int("difficulty", 1, 3, 1))
            .entity(
                EntityType::new("board", 1)
                    .fields(T::FEATURES.iter().map(|name| Field::float(name).symlog())),
            )
            .max_actions(T::MOVES.len())
            .scalars(["points"]);
        if T::PRIVATE {
            schema = schema.planning(&["sample_hidden"]);
        }
        for name in T::MOVES {
            schema = schema.action(ActionType::new(name));
        }
        let mut result = T::settings(schema).build();
        if T::SHARED {
            result["outcome"]["scoring"] = json!("shared");
        }
        result
    }
    fn new(seed: u64, s: &Settings) -> Self {
        Self(T::start(seed, s))
    }
    fn to_play(&self) -> usize {
        self.0.actor()
    }
    fn n_actions(&self) -> usize {
        if self.is_over() {
            0
        } else {
            self.0.legal().len()
        }
    }
    fn step(&mut self, a: usize) {
        assert!(!self.is_over());
        self.0.apply(self.0.legal()[a]);
    }
    fn is_over(&self) -> bool {
        self.0.finished()
    }
    fn outcome(&self, out: &mut Outcome) {
        let points: Vec<_> = (0..T::PLAYERS).map(|i| self.0.points(i)).collect();
        for (i, &p) in points.iter().enumerate() {
            out.set_scalars(i, &[p as f32]);
        }
        if T::SHARED || T::PLAYERS == 1 {
            assert!(points.iter().all(|p| p == &points[0]));
            if points[0] >= 0 {
                for seat in 0..T::PLAYERS {
                    out.win(seat);
                }
            }
        } else {
            let best = points.iter().max().unwrap();
            out.share(
                &(0..T::PLAYERS)
                    .filter(|&i| points[i] == *best)
                    .collect::<Vec<_>>(),
            );
        }
    }
    fn encode(&self, f: &mut Frame) {
        f.set_to_play(self.to_play());
        f.entity(
            0,
            0,
            &self
                .0
                .view()
                .into_iter()
                .map(|v| v as f32)
                .collect::<Vec<_>>(),
        );
        for a in self.0.legal() {
            f.action(a, 0, &[], &[]);
        }
    }
    fn reference_action(&self) -> Option<usize> {
        if self.is_over() {
            return None;
        }
        self.0.legal().iter().position(|&a| a == self.0.bot())
    }
    fn describe(&self) -> String {
        format!(
            "{} seat {} {:?}",
            T::GAME,
            self.to_play(),
            T::FEATURES.iter().zip(self.0.view()).collect::<Vec<_>>()
        )
    }
    fn sample_hidden(&self, r: &mut Rng) -> Option<Self> {
        self.0.sample(r).map(Self)
    }
    fn state_key(&self) -> u64 {
        Key::new().debug(self).finish()
    }
    fn observation_key(&self) -> u64 {
        Key::new()
            .debug(&(self.to_play(), self.0.view(), self.0.legal()))
            .finish()
    }
}
mod social;
pub use social::{Council, Draft, Workers};
mod frontier;
pub use frontier::{Arena, Expedition, Supply, Territory};
