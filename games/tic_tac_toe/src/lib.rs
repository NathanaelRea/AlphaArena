//! Tic-tac-toe as an AlphaArena simulator (docs/protocol.md) with an exact oracle. Two seats, perfect
//! information, one action per empty cell.
//!
//! - `board`: the rules and the exact solution.
//! - `oracle`: the result of every move, tactical facts, and the train / validation / test split of
//!   positions.
//! - this file: the game (full games, seeded openings and one-move **probe** games that the oracle
//!   grades), the schema, the frame, the reference bot and the bindings.
//!
//! README.md has the rules, settings and outcome scalars; docs/oracles.md the evaluation built on it.

pub mod board;
pub mod oracle;

use aa_sim::schema::{ActionType, EntityType, Field, Schema, Setting};
use aa_sim::{Frame, Key, Outcome, Rng, Settings};
use board::{CELLS, Position};
use oracle::{Grade, Split, Verdict};

pub const T_BOARD: usize = 0;
pub const T_CELL: usize = 1;
pub const A_MARK: usize = 0;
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
pub const MAX_OPENING: i64 = 4;

/// A probe: one decision in a held-out position, graded by the oracle.
#[derive(Clone, Copy, Debug)]
pub struct Probe {
    pub verdict: Verdict,
    /// The cell marked and its grade, once the decision is made.
    pub played: Option<(usize, Grade)>,
}

#[derive(Clone, Debug)]
pub struct TicTacToe {
    pub pos: Position,
    /// The seat that plays X. 0 in ordinary games.
    pub first_seat: usize,
    pub probe: Option<Probe>,
    seed: u64,
}

/// A position after `plies` uniformly random moves, or `None` if the game ended on the way.
fn random_position(rng: &mut Rng, plies: u32) -> Option<Position> {
    let mut p = Position::default();
    for _ in 0..plies {
        let legal: Vec<usize> = p.legal().collect();
        p = p.after(legal[rng.below(legal.len() as u32) as usize]);
        if p.is_over() {
            return None;
        }
    }
    Some(p)
}

/// A seeded position in `split` with `min..=max` marks. Panics (ending the game with an error) when
/// the range holds no such position.
pub fn split_position(seed: u64, split: Split, min: u32, max: u32) -> Position {
    assert!(min <= max, "probe_min_plies exceeds probe_max_plies");
    let mut rng = Rng::stream(seed, 0x777);
    for _ in 0..100_000 {
        let plies = min + rng.below(max - min + 1);
        if let Some(p) = random_position(&mut rng, plies).filter(|p| Split::of(p) == split) {
            return p;
        }
    }
    panic!("no {} position with {min}..={max} marks", split.name());
}

/// The reference bot: perfect play. Among the moves that keep the result it takes an immediate win
/// if there is one, does not hand over a win in one when it can be put off, and otherwise picks by
/// `salt`, so different seeds play different perfect games.
pub fn perfect_move(p: &Position, salt: u64) -> usize {
    let v = Verdict::of(p);
    p.legal()
        .filter(|&c| v.moves[c] == Some(v.value))
        .max_by_key(|&c| {
            (p.wins(c), v.allows >> c & 1 == 0, oracle::mix(p.canonical_key() ^ salt.wrapping_mul(31) ^ c as u64))
        })
        .expect("a legal move")
}

impl TicTacToe {
    pub fn new(seed: u64, s: &Settings) -> TicTacToe {
        let mut g = TicTacToe { pos: Position::default(), first_seat: 0, probe: None, seed };
        let (min, max) = (s.int("probe_min_plies") as u32, s.int("probe_max_plies") as u32);
        match s.cat_name("probe") {
            "off" => {
                let plies = s.int("opening_plies") as u32;
                if plies > 0 {
                    g.pos = split_position(seed, Split::Train, plies, plies);
                }
            }
            name => {
                g.pos = split_position(seed, Split::parse(name).unwrap(), min, max);
                // The seat AlphaArena's evaluation gives a player by default is `seed % 2`.
                g.first_seat = ((seed + g.pos.moves() as u64) % 2) as usize;
                g.probe = Some(Probe { verdict: Verdict::of(&g.pos), played: None });
            }
        }
        g
    }

    pub fn seat_to_play(&self) -> usize {
        (self.first_seat + self.pos.moves()) % 2
    }

    pub fn is_over(&self) -> bool {
        self.pos.is_over() || self.probe.is_some_and(|p| p.played.is_some())
    }

    pub fn apply(&mut self, action: usize) {
        let cell = self.pos.legal().nth(action).expect("a legal action");
        if let Some(probe) = &mut self.probe {
            probe.played = Some((cell, probe.verdict.grade(cell)));
        }
        self.pos = self.pos.after(cell);
    }

    pub fn describe(&self) -> String {
        let key = self.pos.key();
        let mut text = String::new();
        for row in key.as_bytes().chunks(3) {
            text.extend(row.iter().flat_map(|&c| [(c as char).to_ascii_uppercase(), ' ']));
            text.push('\n');
        }
        text.push_str(&format!("position: {key}\n"));
        if self.is_over() {
            text.push_str("game over\n");
        } else {
            let side = if self.pos.side() == 1 { 'X' } else { 'O' };
            text.push_str(&format!("to move: {side} (seat {})\n", self.seat_to_play()));
        }
        if self.probe.is_some() {
            text.push_str("probe: one move, graded by the oracle\n");
        }
        text
    }
}

impl aa_sim::Game for TicTacToe {
    fn schema() -> serde_json::Value {
        Schema::new("tic_tac_toe", "1.0")
            .all_capabilities()
            .planning(&["sample_hidden", "state_key", "observation_key"])
            .players(2, 2)
            .setting(Setting::int("opening_plies", 0, MAX_OPENING, 0))
            .setting(Setting::cat("probe", &["off", "train", "validation", "test"], "off"))
            .setting(Setting::int("probe_min_plies", 1, CELLS as i64 - 1, 1))
            .setting(Setting::int("probe_max_plies", 1, CELLS as i64 - 1, 7))
            .entity(EntityType::new("board", 1).fields([
                Field::float("ply").scale(CELLS as f64).describe("marks on the board"),
                Field::boolean("first").describe("the acting seat plays X, who moved first"),
            ]))
            .entity(EntityType::new("cell", CELLS).fields([
                Field::cat_size("col", 3),
                Field::cat_size("row", 3).describe("0 = top"),
                Field::cat_size("owner", 3).describe("0 empty, 1 the acting seat, 2 the other seat"),
            ]))
            .action_fields([
                Field::boolean("win").hint("tactics").describe("this move completes three in a row"),
                Field::boolean("loses").hint("tactics").describe("after this move the other seat can win at once"),
            ])
            .action(ActionType::new("mark").slot("cell", "cell"))
            .max_actions(CELLS)
            .scalars(SCALARS)
            .build()
    }

    fn new(seed: u64, settings: &Settings) -> Self {
        TicTacToe::new(seed, settings)
    }

    fn n_actions(&self) -> usize {
        if self.is_over() { 0 } else { self.pos.legal().count() }
    }

    fn step(&mut self, action: usize) {
        self.apply(action);
    }

    fn is_over(&self) -> bool {
        TicTacToe::is_over(self)
    }

    fn to_play(&self) -> usize {
        self.seat_to_play()
    }

    /// A full game: the seat with three in a row scores 1, a full board 0.5 each. A probe game: the
    /// probed seat scores 1 when its move keeps the oracle's result, and nobody scores otherwise.
    fn outcome(&self, out: &mut Outcome) {
        let plies = self.pos.moves() as f32;
        // The seat that made the last move.
        let last = (self.first_seat + self.pos.moves() + 1) % 2;
        let mut scalars = [[0f32; SCALARS.len()]; 2];
        scalars[0][0] = plies;
        scalars[1][0] = plies;
        if let Some(Probe { verdict, played: Some((cell, grade)) }) = self.probe {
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
                cell as f32,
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
        let side = p.side();
        f.set_to_play(self.seat_to_play());
        f.entity(T_BOARD, 0, &[p.moves() as f32, (side == 1) as u8 as f32]);
        for (i, &c) in p.cells.iter().enumerate() {
            let owner = if c == 0 {
                0
            } else if c == side {
                1
            } else {
                2
            };
            f.entity(T_CELL, 0, &[(i % 3) as f32, (i / 3) as f32, owner as f32]);
        }
        for cell in p.legal() {
            let win = p.wins(cell);
            let next = p.after(cell);
            let loses = !win && !next.is_over() && next.can_win_next();
            f.action(A_MARK, 0, &[cell as i32], &[win as u8 as f32, loses as u8 as f32]);
        }
    }

    fn reference_action(&self) -> Option<usize> {
        let cell = perfect_move(&self.pos, self.seed);
        self.pos.legal().position(|c| c == cell)
    }

    fn describe(&self) -> String {
        TicTacToe::describe(self)
    }

    /// Nothing is hidden and there is no chance after the reset: the only world is this one, played
    /// on as an ordinary game. A probe ends only the real game, so a planner that plays out its
    /// candidate moves in sampled worlds cannot read the oracle's grade of them.
    fn sample_hidden(&self, _rng: &mut Rng) -> Option<Self> {
        Some(TicTacToe { probe: None, ..self.clone() })
    }

    fn state_key(&self) -> u64 {
        Key::new().bytes(&self.pos.cells).u64(self.first_seat as u64).u64(self.probe.is_some() as u64).finish()
    }

    fn observation_key(&self) -> u64 {
        aa_sim::Game::state_key(self)
    }
}

aa_sim::export_c_abi!(TicTacToe);
