//! Helpers shared by the simulator tests.
#![allow(dead_code)]

use aa_chess::{Chess, SCALARS};
use aa_sim::Sim;

pub const K: usize = SCALARS.len();

pub struct Step {
    pub done: bool,
    pub status: i8,
    pub scores: [f32; 2],
    pub scalars: [f32; 2 * K],
}

impl Step {
    pub fn scalar(&self, seat: usize, name: &str) -> f32 {
        self.scalars[seat * K + SCALARS.iter().position(|&n| n == name).unwrap()]
    }
}

pub fn sim(n_envs: i64) -> Sim<Chess> {
    Sim::new(n_envs, r#"{"validate": true}"#).unwrap()
}

/// Steps one env, whatever the result.
pub fn try_step(sim: &mut Sim<Chess>, env: i32, action: i32) -> Step {
    let (mut done, mut status, mut scores, mut scalars) = ([0u8], [0i8], [0f32; 2], [0f32; 2 * K]);
    sim.step_many(&[env], &[action], &mut done, &mut status, &mut scores, &mut scalars).unwrap();
    Step { done: done[0] == 1, status: status[0], scores, scalars }
}

/// Steps one env and requires the game to accept the action.
pub fn step(sim: &mut Sim<Chess>, env: i32, action: i32) -> Step {
    let result = try_step(sim, env, action);
    assert_eq!(result.status, 0, "{:?}", sim.last_error(env).unwrap());
    result
}

pub fn game(sim: &Sim<Chess>, env: i32) -> Chess {
    sim.game(env).unwrap().unwrap().clone()
}

/// Plays moves given in UCI notation; returns the last step.
pub fn play(sim: &mut Sim<Chess>, env: i32, moves: &str) -> Step {
    let mut last = None;
    for uci in moves.split_whitespace() {
        let action = game(sim, env).action_of(uci).unwrap_or_else(|| panic!("{uci} is not legal"));
        last = Some(step(sim, env, action as i32));
    }
    last.expect("at least one move")
}

pub fn reference(sim: &mut Sim<Chess>, env: i32) -> i32 {
    let mut action = [0i32];
    sim.reference_actions(&[env], &mut action).unwrap();
    action[0]
}
