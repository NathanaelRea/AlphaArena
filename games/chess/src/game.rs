//! One chess game: the opening, the automatic draws, the frame from the seat to play's perspective,
//! and the reference bots.
//!
//! Seat 0 is White, seat 1 is Black. Frames are mirrored for Black (ranks flipped, files kept), so the
//! seat to play always moves "up" the board and kingside stays kingside.
//!
//! Draws are automatic, as in engine matches: stalemate, insufficient material, the third occurrence of
//! a position, 100 plies without a capture or pawn move, and the `max_plies` cap (reported as `capped`).

use aa_sim::{Frame, Key};

use crate::board::{
    BLACK, BLACK_KINGSIDE, BLACK_QUEENSIDE, Board, Move, WHITE, WHITE_KINGSIDE, WHITE_QUEENSIDE, squares,
};
use crate::{engine, openings};

pub const T_BOARD: usize = 0;
pub const T_PIECE: usize = 1;
pub const A_MOVE: usize = 0;
/// Material in pawns, by piece type.
pub const VALUE: [i32; 6] = [1, 3, 3, 5, 9, 0];
/// Analysis scores are clamped to +-10 pawns; mates count as the limit.
pub const CP_LIMIT: i32 = 1000;

/// A 64-bit hash of integers (splitmix64 steps): every seeded choice of a game comes from it.
pub fn mix(values: &[u64]) -> u64 {
    let mut x = 0x9E37_79B9_7F4A_7C15u64;
    for &value in values {
        x = (x ^ value).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        x ^= x >> 31;
    }
    x
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum BotKind {
    /// One ply: mate, else material, safety and checks.
    Greedy,
    /// Stockfish at a fixed node budget.
    Stockfish,
    /// Uniformly random moves (the `chess-tool match` baseline).
    Random,
}

/// A reference bot: its kind, Stockfish's node budget, and the percentage of its moves played
/// uniformly at random (the strength dial).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Bot {
    pub kind: BotKind,
    pub nodes: u32,
    pub random_pct: u32,
}

/// The reset settings of a game (the schema's settings, see `Chess::schema`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Config {
    /// An index into `openings::BOOKS`.
    pub book: usize,
    pub random_plies: u32,
    pub max_plies: u32,
    pub bot: Bot,
    pub analysis_nodes: u32,
}

impl Default for Config {
    fn default() -> Config {
        let bot = Bot { kind: BotKind::Greedy, nodes: 1000, random_pct: 0 };
        Config { book: openings::STARTPOS, random_plies: 0, max_plies: 300, bot, analysis_nodes: 0 }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum End {
    Checkmate,
    Stalemate,
    InsufficientMaterial,
    FiftyMoves,
    Threefold,
    PlyCap,
}

impl End {
    pub fn reason(self) -> &'static str {
        match self {
            End::Checkmate => "checkmate",
            End::Stalemate => "stalemate",
            End::InsufficientMaterial => "insufficient material",
            End::FiftyMoves => "fifty-move rule",
            End::Threefold => "threefold repetition",
            End::PlyCap => "ply cap",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Chess {
    pub seed: u64,
    pub config: Config,
    pub board: Board,
    /// The key of every position since the starting position, the current one last.
    pub keys: Vec<u64>,
    /// Every move since the starting position, the opening included (what the engine is told).
    pub history: Vec<Move>,
    /// Plies played since the opening position.
    pub ply: u32,
    /// The legal moves in action order; empty once the game is over.
    pub moves: Vec<Move>,
    pub end: Option<End>,
    /// Centipawns lost and moves analysed per seat, and the engine's score of the current position for
    /// the side to move (setting `analysis_nodes`).
    pub loss: [i64; 2],
    pub analysed: [u32; 2],
    eval_cp: Option<i32>,
}

/// The order of `uci()` strings: by source and destination file then rank, then promotion letter.
fn uci_order(m: &Move) -> (u8, u8, u8, u8, u8) {
    let letter = [0, 2, 1, 4, 3][m.promotion as usize]; // none, b, n, q, r
    (m.from % 8, m.from / 8, m.to % 8, m.to / 8, letter)
}

impl Chess {
    pub fn new(seed: u64, config: Config) -> Chess {
        if config.bot.kind == BotKind::Stockfish || config.analysis_nodes > 0 {
            // Fail at the reset, with the reason, not at the first search.
            engine::find_stockfish().unwrap_or_else(|e| panic!("{e}"));
        }
        let mut board = Board::start();
        let mut keys = vec![board.key()];
        let mut history = Vec::new();
        for &m in openings::book_moves(config.book, openings::opening_index(config.book, seed)) {
            board.play(m);
            keys.push(board.key());
            history.push(m);
        }
        // Extra random plies depend on seed / 2 only, so both games of an opening pair share them.
        for i in 0..config.random_plies {
            let mut legal = board.legal_moves();
            legal.sort_by_key(uci_order);
            let m = legal[(mix(&[seed / 2, i as u64, 0x0BE1]) % legal.len() as u64) as usize];
            let mut next = board;
            next.play(m);
            let key = next.key();
            let fivefold = keys.iter().rev().take(next.halfmove as usize).filter(|&&k| k == key).count() >= 4;
            if next.legal_moves().is_empty() || next.insufficient_material() || fivefold {
                break;
            }
            board = next;
            keys.push(key);
            history.push(m);
        }
        let mut game = Chess {
            seed,
            config,
            board,
            keys,
            history,
            ply: 0,
            moves: Vec::new(),
            end: None,
            loss: [0; 2],
            analysed: [0; 2],
            eval_cp: None,
        };
        game.set_moves(board.legal_moves());
        game
    }

    fn set_moves(&mut self, mut legal: Vec<Move>) {
        let flip = if self.board.turn == WHITE { 0 } else { 56 };
        legal.sort_by_key(|m| (m.from ^ flip, m.to ^ flip, m.promotion));
        self.moves = legal;
    }

    /// The seat to play: 0 is White.
    pub fn to_play(&self) -> usize {
        self.board.turn
    }

    /// The name of the opening line.
    pub fn opening(&self) -> &'static str {
        openings::BOOKS[self.config.book][openings::opening_index(self.config.book, self.seed)].0
    }

    /// The keys since the last capture or pawn move: the positions that can still repeat.
    fn window(&self) -> &[u64] {
        &self.keys[self.keys.len().saturating_sub(self.board.halfmove as usize + 1)..]
    }

    /// Occurrences of the current position, itself included.
    pub fn repetitions(&self) -> usize {
        let last = self.keys[self.keys.len() - 1];
        self.window().iter().filter(|&&key| key == last).count()
    }

    /// Stockfish's score of the current position in centipawns, for the side to move.
    fn evaluate(&self) -> i32 {
        let position = engine::position(None, &self.history);
        engine::with(|e| e.analyse(&position, self.config.analysis_nodes)).unwrap_or_else(|e| panic!("{e}")).cp
    }

    /// Plays legal move `action`.
    pub fn step(&mut self, action: usize) {
        let (mover, analysis) = (self.to_play(), self.config.analysis_nodes > 0);
        if analysis && self.eval_cp.is_none() {
            self.eval_cp = Some(self.evaluate());
        }
        let m = self.moves[action];
        self.board.play(m);
        self.history.push(m);
        self.ply += 1;
        self.keys.push(self.board.key());
        let legal = self.board.legal_moves();
        self.end = if legal.is_empty() {
            Some(if self.board.in_check() { End::Checkmate } else { End::Stalemate })
        } else if self.board.insufficient_material() {
            Some(End::InsufficientMaterial)
        } else if self.board.halfmove >= 100 {
            Some(End::FiftyMoves)
        } else if self.repetitions() >= 3 {
            Some(End::Threefold)
        } else if self.ply >= self.config.max_plies {
            Some(End::PlyCap)
        } else {
            None
        };
        if analysis {
            // A move's loss is the score before it minus the score after it, for the mover. A capped
            // game is still a position to score; the other endings are decided.
            let after = match self.end {
                Some(End::Checkmate) => -CP_LIMIT,
                None | Some(End::PlyCap) => self.evaluate(),
                Some(_) => 0,
            };
            self.loss[mover] += (self.eval_cp.unwrap_or(0) + after).max(0) as i64;
            self.analysed[mover] += 1;
            self.eval_cp = Some(after);
        }
        self.set_moves(if self.end.is_none() { legal } else { Vec::new() });
    }

    /// Each seat's score once the game is over: 1 for a win, 0.5 each for a draw.
    pub fn result(&self) -> Option<[f32; 2]> {
        self.end.map(|end| match end {
            // The side to move is the one that is mated.
            End::Checkmate if self.board.turn == BLACK => [1.0, 0.0],
            End::Checkmate => [0.0, 1.0],
            _ => [0.5, 0.5],
        })
    }

    /// A seat's outcome scalars, in schema order.
    pub fn scalars(&self, seat: usize) -> [f32; 6] {
        let moves = self.analysed[seat];
        [
            self.ply as f32,
            (self.end == Some(End::Checkmate)) as u8 as f32,
            self.end.is_some_and(|end| end != End::Checkmate) as u8 as f32,
            (self.end == Some(End::PlyCap)) as u8 as f32,
            if moves > 0 { (self.loss[seat] as f64 / moves as f64) as f32 } else { 0.0 },
            moves as f32,
        ]
    }

    // ---- frames -----------------------------------------------------------------------------------

    pub fn encode(&self, f: &mut Frame) {
        let board = &self.board;
        let (us, them) = (board.turn, 1 - board.turn);
        let flip = if us == WHITE { 0 } else { 56 };
        let flag = |on: bool| on as u8 as f32;

        // Pieces in the order the seat to play reads the board: its own back rank first.
        let mut pieces: Vec<usize> = squares(board.occupied()).collect();
        pieces.sort_by_key(|&sq| sq ^ flip);
        let (mut index, mut mobility, mut material) = ([-1i32; 64], [0u8; 64], 0);
        for (i, &sq) in pieces.iter().enumerate() {
            index[sq] = i as i32;
            let (color, piece) = board.piece_at(sq).unwrap();
            material += if color == us { VALUE[piece] } else { -VALUE[piece] };
        }
        for m in &self.moves {
            mobility[m.from as usize] += 1;
        }
        let ep = self.moves.iter().find(|&&m| board.is_en_passant(m)).map_or(0, |m| m.to % 8 + 1);
        let (own_k, own_q, opp_k, opp_q) = if us == WHITE {
            (WHITE_KINGSIDE, WHITE_QUEENSIDE, BLACK_KINGSIDE, BLACK_QUEENSIDE)
        } else {
            (BLACK_KINGSIDE, BLACK_QUEENSIDE, WHITE_KINGSIDE, WHITE_QUEENSIDE)
        };
        f.entity(
            T_BOARD,
            0,
            &[
                flag(us == WHITE),
                self.ply as f32,
                self.config.max_plies as f32 - self.ply as f32,
                board.halfmove as f32,
                (self.repetitions() - 1).min(2) as f32,
                flag(board.in_check()),
                flag(board.castling & own_k != 0),
                flag(board.castling & own_q != 0),
                flag(board.castling & opp_k != 0),
                flag(board.castling & opp_q != 0),
                ep as f32,
                material as f32,
            ],
        );
        for &sq in &pieces {
            let (color, piece) = board.piece_at(sq).unwrap();
            let rel = sq ^ flip;
            f.entity(
                T_PIECE,
                piece as i32,
                &[
                    flag(color == us),
                    (rel % 8) as f32,
                    (rel / 8) as f32,
                    board.attackers(1 - color, sq).count_ones() as f32,
                    board.attackers(color, sq).count_ones() as f32,
                    mobility[sq] as f32,
                ],
            );
        }
        for &m in &self.moves {
            let (from, to) = (m.from as usize, m.to as usize);
            // An en passant capture points at the pawn it takes, not at the empty square it lands on.
            let captured = if board.is_en_passant(m) { index[from / 8 * 8 + to % 8] } else { index[to] };
            let rel = to ^ flip;
            f.action(
                A_MOVE,
                0,
                &[index[from], captured],
                &[
                    (rel % 8) as f32,
                    (rel / 8) as f32,
                    m.promotion as f32,
                    flag(board.gives_check(m)),
                    flag(board.is_attacked(them, to)),
                ],
            );
        }
    }

    pub fn describe(&self) -> String {
        let status = match self.end {
            Some(end) => end.reason().to_string(),
            None => format!("{} to move", if self.board.turn == WHITE { "White" } else { "Black" }),
        };
        let last = self.history.last().map_or("-".into(), |m| m.uci());
        format!(
            "{}\n{}\nopening: {}; ply {}/{}; last move {last}; {status}",
            self.board,
            self.board.fen(),
            self.opening(),
            self.ply,
            self.config.max_plies
        )
    }

    // ---- planning capabilities --------------------------------------------------------------------

    /// Key of the full state. Chess hides nothing, so this is also the observation key.
    pub fn key(&self) -> u64 {
        let mut key = Key::new();
        for &position in self.window() {
            key = key.u64(position);
        }
        key.u64(self.board.halfmove as u64)
            .u64(self.ply as u64)
            .u64(self.config.max_plies as u64)
            .u64(self.config.analysis_nodes as u64)
            .i64(self.loss[0])
            .i64(self.loss[1])
            .finish()
    }

    /// Each seat's estimated score from material alone (no search).
    pub fn heuristic(&self) -> [f32; 2] {
        let material = |color: usize| -> i32 {
            (0..6).map(|p| VALUE[p] * (self.board.pieces[p] & self.board.colors[color]).count_ones() as i32).sum()
        };
        let white = 1.0 / (1.0 + (-0.5 * (material(WHITE) - material(BLACK)) as f64).exp());
        [white as f32, (1.0 - white) as f32]
    }

    // ---- reference bots ---------------------------------------------------------------------------

    /// A uniformly random legal move, as a function of the seed, the ply and the position.
    pub fn random_action(&self) -> usize {
        let key = self.keys[self.keys.len() - 1];
        (mix(&[self.seed, self.ply as u64, key, 0, 0x5EED]) % self.moves.len() as u64) as usize
    }

    /// Whether a bot that plays `percent` % random moves (setting `reference_random_pct`) does so here.
    pub fn blunders(&self, percent: u32) -> bool {
        let key = self.keys[self.keys.len() - 1];
        mix(&[self.seed, self.ply as u64, key, 0xB1]) % 100 < percent as u64
    }

    /// One-ply bot: mate if possible, else win material, avoid attacked squares, prefer checks. Ties
    /// break by a hash of the seed, so different seeds give different games.
    pub fn greedy_action(&self) -> usize {
        let board = &self.board;
        let (mut best, mut best_score) = (0, f64::NEG_INFINITY);
        for (i, &m) in self.moves.iter().enumerate() {
            let (from, to) = (m.from as usize, m.to as usize);
            let moved = if m.promotion != 0 { m.promotion as usize } else { board.piece_at(from).unwrap().1 };
            let mut score = 0.0;
            if board.is_en_passant(m) {
                score += 10.0;
            } else if let Some((_, captured)) = board.piece_at(to) {
                score += 10.0 * VALUE[captured] as f64;
            }
            if m.promotion != 0 {
                score += 10.0 * (VALUE[m.promotion as usize] - 1) as f64;
            }
            if board.is_attacked(1 - board.turn, to) {
                score -= 10.0 * VALUE[moved] as f64;
            }
            let mut next = *board;
            next.play(m);
            if next.in_check() {
                score += 1.0;
                if next.legal_moves().is_empty() {
                    score += 10000.0;
                }
            }
            score += mix(&[self.seed, self.ply as u64, i as u64, 0x71E]) as f64 / 18_446_744_073_709_551_616.0;
            if score > best_score {
                (best, best_score) = (i, score);
            }
        }
        best
    }

    /// The action of a reference bot for the seat to play.
    pub fn bot_action(&self, bot: Bot) -> usize {
        if bot.kind == BotKind::Random || self.blunders(bot.random_pct) {
            return self.random_action();
        }
        if bot.kind == BotKind::Greedy {
            return self.greedy_action();
        }
        let position = engine::position(None, &self.history);
        let best = engine::with(|e| e.analyse(&position, bot.nodes)).unwrap_or_else(|e| panic!("{e}")).best_move;
        let action = self.moves.iter().position(|m| m.uci() == best);
        action.unwrap_or_else(|| panic!("Stockfish played {best}, which is not legal in {}", self.board.fen()))
    }

    /// The legal action that plays a move given in UCI notation.
    pub fn action_of(&self, uci: &str) -> Option<usize> {
        self.moves.iter().position(|m| m.uci() == uci)
    }
}
