//! Chess as an AlphaArena simulator (docs/protocol.md), on the shared crate `aa-sim`. Two seats,
//! perfect information, one action per legal move.
//!
//! - `board`: the rules (legal moves, attacks, draw material, position keys, FEN and SAN).
//! - `openings`: the training and held-out opening books and the seed-to-opening rule.
//! - `game`: one game (openings, automatic draws, the frame, the built-in bots).
//! - `engine`: optional Stockfish over UCI, for the `stockfish` reference bot and move analysis.
//! - this file: the schema and the bindings.
//!
//! docs/chess.md has the schema, the settings, the bot ladder and the limits.

pub mod board;
pub mod engine;
pub mod game;
pub mod openings;

use aa_sim::schema::{ActionType, EntityType, Field, Schema, Setting};
use aa_sim::{Frame, Outcome, Rng, Settings};

pub use game::{Bot, BotKind, Chess, Config, End};

pub const GAME_VERSION: &str = "1.1";
pub const PIECES: [&str; 6] = ["pawn", "knight", "bishop", "rook", "queen", "king"];
pub const PROMOTIONS: [&str; 5] = ["none", "knight", "bishop", "rook", "queen"];
pub const REFERENCES: [&str; 2] = ["greedy", "stockfish"];
/// No legal chess position has more than 218 moves.
pub const MAX_ACTIONS: usize = 256;
/// Outcome scalars, per seat.
pub const SCALARS: [&str; 6] = ["plies", "checkmate", "draw", "capped", "acpl", "analysed_moves"];

fn schema() -> serde_json::Value {
    Schema::new("chess", GAME_VERSION)
        .all_capabilities()
        .planning(&["sample_hidden", "state_key", "observation_key", "heuristic_value"])
        .name_list("piece", PIECES)
        .name_list("promotion", PROMOTIONS)
        .players(2, 2)
        .setting(Setting::cat("opening", &openings::BOOK_NAMES, "startpos"))
        .setting(Setting::int("random_plies", 0, 16, 0))
        .setting(Setting::int("max_plies", 2, 1000, 300))
        .setting(Setting::cat("reference", &REFERENCES, "greedy"))
        .setting(Setting::int("reference_nodes", 1, 100_000_000, 1000))
        .setting(Setting::int("reference_random_pct", 0, 100, 0))
        .setting(Setting::int("analysis_nodes", 0, 100_000_000, 0))
        .entity(
            EntityType::new("board", 1).fields([
                Field::boolean("is_white").describe("the seat to play has the white pieces"),
                Field::float("ply").scale(100.0).describe("plies played since the opening position"),
                Field::float("plies_left")
                    .scale(100.0)
                    .describe("plies until the game is adjudicated a draw (setting max_plies)"),
                Field::float("halfmove_clock")
                    .scale(100.0)
                    .describe("plies since the last capture or pawn move; the game is drawn at 100"),
                Field::cat_size("repetitions", 3)
                    .describe("earlier occurrences of this position; the game is drawn at the third occurrence"),
                Field::boolean("in_check"),
                Field::boolean("own_castle_k").describe("the seat to play may still castle kingside"),
                Field::boolean("own_castle_q"),
                Field::boolean("opp_castle_k"),
                Field::boolean("opp_castle_q"),
                Field::cat_size("ep_file", 9)
                    .describe("0 = no en passant capture is legal, else 1 + file of the capture square"),
                Field::float("material")
                    .scale(10.0)
                    .hint("material")
                    .describe("own minus opponent material in pawns (1, 3, 3, 5, 9)"),
            ]),
        )
        .entity(
            EntityType::new("piece", 32).names("piece").fields([
                Field::boolean("own").describe("belongs to the seat to play"),
                Field::cat_size("file", 8).describe("0 = a-file"),
                Field::cat_size("rank", 8).describe("0 = the back rank of the seat to play"),
                Field::float("attackers")
                    .no_norm()
                    .hint("attacks")
                    .describe("pieces of the other colour that attack this piece's square"),
                Field::float("defenders")
                    .no_norm()
                    .hint("attacks")
                    .describe("pieces of the same colour that defend this piece's square"),
                Field::float("mobility")
                    .scale(10.0)
                    .hint("attacks")
                    .describe("legal moves of this piece (0 for the opponent's pieces)"),
            ]),
        )
        .action_fields([
            Field::cat_size("to_file", 8),
            Field::cat_size("to_rank", 8).describe("0 = the back rank of the seat to play"),
            Field::cat("promotion", "promotion"),
            Field::boolean("gives_check").hint("previews"),
            Field::boolean("to_attacked")
                .hint("previews")
                .describe("the destination square is attacked by the opponent before the move"),
        ])
        .action(ActionType::new("move").slot("piece", "piece").optional_slot("captured", "piece"))
        .max_actions(MAX_ACTIONS)
        .scalars(SCALARS)
        .build()
}

impl From<&Settings> for Config {
    fn from(s: &Settings) -> Config {
        let kind = if s.cat_name("reference") == "stockfish" { BotKind::Stockfish } else { BotKind::Greedy };
        Config {
            book: s.cat("opening"),
            random_plies: s.int("random_plies") as u32,
            max_plies: s.int("max_plies") as u32,
            bot: Bot { kind, nodes: s.int("reference_nodes") as u32, random_pct: s.int("reference_random_pct") as u32 },
            analysis_nodes: s.int("analysis_nodes") as u32,
        }
    }
}

impl aa_sim::Game for Chess {
    fn schema() -> serde_json::Value {
        schema()
    }

    fn new(seed: u64, settings: &Settings) -> Self {
        Chess::new(seed, Config::from(settings))
    }

    fn n_actions(&self) -> usize {
        self.moves.len()
    }

    fn step(&mut self, action: usize) {
        Chess::step(self, action);
    }

    fn is_over(&self) -> bool {
        self.end.is_some()
    }

    fn to_play(&self) -> usize {
        Chess::to_play(self)
    }

    fn outcome(&self, out: &mut Outcome) {
        let scores = self.result().expect("the game is over");
        for (seat, &score) in scores.iter().enumerate() {
            out.set_score(seat, score);
            out.set_scalars(seat, &self.scalars(seat));
        }
    }

    fn encode(&self, f: &mut Frame) {
        Chess::encode(self, f);
    }

    fn reference_action(&self) -> Option<usize> {
        Some(self.bot_action(self.config.bot))
    }

    fn describe(&self) -> String {
        Chess::describe(self)
    }

    /// Chess hides nothing from the seat to play: the only world it considers possible is the real one.
    fn sample_hidden(&self, _rng: &mut Rng) -> Option<Self> {
        Some(self.clone())
    }

    fn state_key(&self) -> u64 {
        self.key()
    }

    fn observation_key(&self) -> u64 {
        self.key()
    }

    fn heuristic(&self, scores: &mut [f32]) {
        scores.copy_from_slice(&self.heuristic());
    }
}

aa_sim::export_c_abi!(Chess);
