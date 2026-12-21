//! Connect Four (7 columns, 6 rows) as an AlphaArena simulator (docs/protocol.md) with an exact
//! oracle. Two seats, perfect information, one action per playable column.
//!
//! - `board`, `solver`: bitboard rules and the exact solver.
//! - `oracle`: the result of every move, tactical facts, and the train / validation / test split of
//!   positions.
//! - this file: the game (full games, seeded openings and one-move **probe** games that the oracle
//!   grades), the schema, the frame, the reference bot and the bindings.
//!
//! README.md has the rules, settings and outcome scalars; docs/oracles.md the evaluation built on it.

pub mod board;
pub mod oracle;
pub mod solver;

use aa_sim::schema::{ActionType, EntityType, Field, Schema, Setting};
use aa_sim::{Frame, Key, Outcome, Rng, Settings};
use board::{CELLS, HEIGHT, Position, WIDTH};
use oracle::{Grade, Split, Verdict};

pub const T_BOARD: usize = 0;
pub const T_CELL: usize = 1;
pub const A_DROP: usize = 0;
/// Outcome scalars, per seat. The `probe_*` ones are 0 outside probe games and for the seat that did
/// not make the probed decision.
pub const SCALARS: [&str; 11] = [
    "plies",
    "probe",
    "probe_optimal",
    "probe_decisive",
    "probe_value",
    "probe_value_loss",
    "probe_tactical",
    "probe_missed_win",
    "probe_allowed_loss",
    "probe_ply",
    "probe_action",
];
pub const MAX_OPENING: i64 = 16;

/// A probe: one decision in a held-out position, graded by the oracle.
#[derive(Clone, Copy, Debug)]
pub struct Probe {
    pub verdict: Verdict,
    /// The column played and its grade, once the decision is made.
    pub played: Option<(usize, Grade)>,
}

#[derive(Clone, Debug)]
pub struct ConnectFour {
    pub pos: Position,
    /// The columns played so far, 0-based, openings included.
    pub history: Vec<u8>,
    /// The seat that moves at even plies. 0 in ordinary games.
    pub first_seat: usize,
    pub probe: Option<Probe>,
    seed: u64,
}

/// A position after `plies` moves, half of them the reference bot's and half uniformly random, or
/// `None` if the game ended on the way.
fn random_position(rng: &mut Rng, plies: u32) -> Option<(Position, Vec<u8>)> {
    let (mut p, mut history) = (Position::default(), Vec::with_capacity(plies as usize));
    for _ in 0..plies {
        let legal: Vec<usize> = p.legal().collect();
        let col = if rng.below(2) == 0 { tactical_move(&p, 0) } else { legal[rng.below(legal.len() as u32) as usize] };
        p.play(col);
        history.push(col as u8);
        if p.is_over() {
            return None;
        }
    }
    Some((p, history))
}

/// A seeded position in `split` with `min..=max` stones. Panics (ending the game with an error) when
/// the range holds no such position.
pub fn split_position(seed: u64, split: Split, min: u32, max: u32) -> (Position, Vec<u8>) {
    assert!(min <= max, "probe_min_plies exceeds probe_max_plies");
    let mut rng = Rng::stream(seed, 0xC4);
    for _ in 0..100_000 {
        let plies = min + rng.below(max - min + 1);
        if let Some(found) = random_position(&mut rng, plies).filter(|(p, _)| Split::of(p) == split) {
            return found;
        }
    }
    panic!("no {} position with {min}..={max} stones", split.name());
}

/// The reference bot's move: win, else block, else avoid handing over a win, and among what is left
/// the move that makes the most threats, nearest the centre. `salt` breaks exact ties.
pub fn tactical_move(p: &Position, salt: u64) -> usize {
    if let Some(col) = p.legal().find(|&c| p.wins(c)) {
        return col;
    }
    let safe = p.non_losing();
    let forced = p.possible() & p.their_winning_cells();
    let candidates = if safe != 0 {
        safe
    } else if forced != 0 {
        forced
    } else {
        p.possible()
    };
    p.legal()
        .filter(|&c| candidates & p.landing(c) != 0)
        .max_by_key(|&c| {
            let centre = 3 - (c as i32 - 3).abs();
            (p.threats_after(p.landing(c)), centre, oracle::mix(p.key() ^ salt ^ c as u64))
        })
        .expect("a legal move")
}

impl ConnectFour {
    pub fn new(seed: u64, s: &Settings) -> ConnectFour {
        let mut g = ConnectFour { pos: Position::default(), history: vec![], first_seat: 0, probe: None, seed };
        let (min, max) = (s.int("probe_min_plies") as u32, s.int("probe_max_plies") as u32);
        match s.cat_name("probe") {
            "off" => {
                let plies = s.int("opening_plies") as u32;
                if plies > 0 {
                    (g.pos, g.history) = split_position(seed, Split::Train, plies, plies);
                }
            }
            name => {
                (g.pos, g.history) = split_position(seed, Split::parse(name).unwrap(), min, max);
                // The seat AlphaArena's evaluation gives a player by default is `seed % 2`.
                g.first_seat = ((seed + g.pos.moves as u64) % 2) as usize;
                g.probe = Some(Probe { verdict: Verdict::of(&g.pos), played: None });
            }
        }
        g
    }

    pub fn seat_to_play(&self) -> usize {
        (self.first_seat + self.pos.moves as usize) % 2
    }

    pub fn is_over(&self) -> bool {
        self.pos.is_over() || self.probe.is_some_and(|p| p.played.is_some())
    }

    pub fn apply(&mut self, action: usize) {
        let col = self.pos.legal().nth(action).expect("a legal action");
        if let Some(probe) = &mut self.probe {
            probe.played = Some((col, probe.verdict.grade(col)));
        }
        self.pos.play(col);
        self.history.push(col as u8);
    }

    /// The moves so far in solver notation (columns `1`..`7`).
    pub fn key(&self) -> String {
        self.history.iter().map(|&c| char::from(b'1' + c)).collect()
    }

    pub fn describe(&self) -> String {
        let mut text = String::new();
        let stone = |owner: u8| match (owner, self.pos.moves % 2) {
            (0, _) => '.',
            (1, 0) | (2, 1) => 'X',
            _ => 'O',
        };
        for row in (0..HEIGHT).rev() {
            text.extend((0..WIDTH).flat_map(|col| [stone(self.pos.owner(col, row)), ' ']));
            text.push('\n');
        }
        text.push_str("1 2 3 4 5 6 7\n");
        text.push_str(&format!("moves: {}\n", self.key()));
        if self.is_over() {
            text.push_str("game over\n");
        } else {
            let side = if self.pos.moves.is_multiple_of(2) { 'X' } else { 'O' };
            text.push_str(&format!("to move: {side} (seat {})\n", self.seat_to_play()));
        }
        if self.probe.is_some() {
            text.push_str("probe: one move, graded by the oracle\n");
        }
        text
    }
}

impl aa_sim::Game for ConnectFour {
    fn schema() -> serde_json::Value {
        Schema::new("connect_four", "1.0")
            .all_capabilities()
            .planning(&["sample_hidden", "state_key", "observation_key"])
            .players(2, 2)
            .setting(Setting::int("opening_plies", 0, MAX_OPENING, 0))
            .setting(Setting::cat("probe", &["off", "train", "validation", "test"], "off"))
            .setting(Setting::int("probe_min_plies", 1, CELLS as i64 - 2, 10))
            .setting(Setting::int("probe_max_plies", 1, CELLS as i64 - 2, 36))
            .entity(EntityType::new("board", 1).fields([
                Field::float("ply").scale(CELLS as f64).describe("stones on the board"),
                Field::boolean("first").describe("the acting seat plays the first stone of the game"),
            ]))
            .entity(EntityType::new("cell", WIDTH * HEIGHT).fields([
                Field::cat_size("col", WIDTH),
                Field::cat_size("row", HEIGHT).describe("0 = bottom"),
                Field::cat_size("owner", 3).describe("0 empty, 1 the acting seat, 2 the other seat"),
                Field::boolean("playable").describe("the next stone in this column lands here"),
            ]))
            .action_fields([
                Field::boolean("win").hint("tactics").describe("this move completes four in a row"),
                Field::boolean("loses").hint("tactics").describe("after this move the other seat can win at once"),
            ])
            .action(ActionType::new("drop").slot("cell", "cell").describe("drop a stone; the slot is its landing cell"))
            .max_actions(WIDTH)
            .scalars(SCALARS)
            .build()
    }

    fn new(seed: u64, settings: &Settings) -> Self {
        ConnectFour::new(seed, settings)
    }

    fn n_actions(&self) -> usize {
        if self.is_over() { 0 } else { self.pos.legal().count() }
    }

    fn step(&mut self, action: usize) {
        self.apply(action);
    }

    fn is_over(&self) -> bool {
        ConnectFour::is_over(self)
    }

    fn to_play(&self) -> usize {
        self.seat_to_play()
    }

    /// A full game: the seat with four in a row scores 1, a full board 0.5 each. A probe game: the
    /// probed seat scores 1 when its move keeps the oracle's result, and nobody scores otherwise.
    fn outcome(&self, out: &mut Outcome) {
        let plies = self.pos.moves as f32;
        // The seat that made the last move.
        let last = (self.first_seat + self.pos.moves as usize + 1) % 2;
        let mut scalars = [[0f32; SCALARS.len()]; 2];
        scalars[0][0] = plies;
        scalars[1][0] = plies;
        if let Some(Probe { verdict, played: Some((col, grade)) }) = self.probe {
            if grade.optimal {
                out.win(last);
            }
            scalars[last] = [
                plies,
                1.0,
                grade.optimal as u8 as f32,
                verdict.decisive() as u8 as f32,
                (verdict.value as f32 + 1.0) / 2.0,
                grade.value_loss,
                verdict.tactical() as u8 as f32,
                grade.missed_win as u8 as f32,
                grade.allowed_loss as u8 as f32,
                plies - 1.0,
                col as f32,
            ];
        } else if self.pos.lost() {
            out.win(last);
        } else {
            out.share(&[0, 1]);
        }
        out.set_scalars(0, &scalars[0]);
        out.set_scalars(1, &scalars[1]);
    }

    fn encode(&self, f: &mut Frame) {
        let p = &self.pos;
        f.set_to_play(self.seat_to_play());
        f.entity(T_BOARD, 0, &[p.moves as f32, p.moves.is_multiple_of(2) as u8 as f32]);
        for col in 0..WIDTH {
            let height = p.height(col);
            for row in 0..HEIGHT {
                f.entity(T_CELL, 0, &[col as f32, row as f32, p.owner(col, row) as f32, (row == height) as u8 as f32]);
            }
        }
        for col in p.legal() {
            let win = p.wins(col);
            let loses = !win && p.after(col).can_win_next();
            f.action(A_DROP, 0, &[(col * HEIGHT + p.height(col)) as i32], &[win as u8 as f32, loses as u8 as f32]);
        }
    }

    fn reference_action(&self) -> Option<usize> {
        let col = tactical_move(&self.pos, self.seed);
        self.pos.legal().position(|c| c == col)
    }

    fn describe(&self) -> String {
        ConnectFour::describe(self)
    }

    /// Nothing is hidden and there is no chance after the reset: the only world is this one, played
    /// on as an ordinary game. A probe ends only the real game, so a planner that plays out its
    /// candidate moves in sampled worlds cannot read the oracle's grade of them.
    fn sample_hidden(&self, _rng: &mut Rng) -> Option<Self> {
        Some(ConnectFour { probe: None, ..self.clone() })
    }

    fn state_key(&self) -> u64 {
        Key::new().u64(self.pos.key()).u64(self.first_seat as u64).u64(self.probe.is_some() as u64).finish()
    }

    fn observation_key(&self) -> u64 {
        aa_sim::Game::state_key(self)
    }
}

aa_sim::export_c_abi!(ConnectFour);
