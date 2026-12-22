//! Opening books: a training book and a held-out book that share no position.
//!
//! A game's opening is chosen by `seed / 2`, so seeds `2k` and `2k + 1` start from the same position.
//! AlphaArena evaluates seat `seed % 2`, and seat 0 is always White: the two seeds of a pair give the
//! evaluated player the same opening once as White and once as Black (an **opening pair**).

use std::sync::OnceLock;

use crate::board::{Board, Move};

/// The values of the `opening` setting; an index into `BOOKS`.
pub const BOOK_NAMES: [&str; 3] = ["startpos", "train", "heldout"];
pub const STARTPOS: usize = 0;
pub const TRAIN: usize = 1;
pub const HELDOUT: usize = 2;

/// A named line of moves in standard algebraic notation from the starting position.
pub type Line = (&'static str, &'static str);

const START_LINES: [Line; 1] = [("Starting position", "")];

const TRAIN_LINES: [Line; 24] = [
    ("Ruy Lopez, Morphy Defence", "e4 e5 Nf3 Nc6 Bb5 a6 Ba4 Nf6"),
    ("Giuoco Piano", "e4 e5 Nf3 Nc6 Bc4 Bc5 c3 Nf6"),
    ("Sicilian Najdorf", "e4 c5 Nf3 d6 d4 cxd4 Nxd4 Nf6 Nc3 a6"),
    ("Sicilian Dragon", "e4 c5 Nf3 d6 d4 cxd4 Nxd4 Nf6 Nc3 g6"),
    ("French Winawer", "e4 e6 d4 d5 Nc3 Bb4"),
    ("French Advance", "e4 e6 d4 d5 e5 c5"),
    ("Caro-Kann Classical", "e4 c6 d4 d5 Nc3 dxe4 Nxe4 Bf5"),
    ("Queen's Gambit Declined", "d4 d5 c4 e6 Nc3 Nf6 Bg5 Be7"),
    ("Slav Defence", "d4 d5 c4 c6 Nf3 Nf6 Nc3 dxc4"),
    ("King's Indian Defence", "d4 Nf6 c4 g6 Nc3 Bg7 e4 d6"),
    ("Nimzo-Indian Defence", "d4 Nf6 c4 e6 Nc3 Bb4"),
    ("Queen's Indian Defence", "d4 Nf6 c4 e6 Nf3 b6"),
    ("English, Symmetrical", "c4 c5 Nc3 Nc6 g3 g6"),
    ("English, Four Knights", "c4 e5 Nc3 Nf6 Nf3 Nc6"),
    ("Scotch Game", "e4 e5 Nf3 Nc6 d4 exd4 Nxd4 Nf6"),
    ("Petrov Defence", "e4 e5 Nf3 Nf6 Nxe5 d6 Nf3 Nxe4"),
    ("Pirc Defence", "e4 d6 d4 Nf6 Nc3 g6"),
    ("Scandinavian Defence", "e4 d5 exd5 Qxd5 Nc3 Qa5"),
    ("Dutch Leningrad", "d4 f5 g3 Nf6 Bg2 g6"),
    ("Gruenfeld Defence", "d4 Nf6 c4 g6 Nc3 d5"),
    ("Catalan Opening", "d4 Nf6 c4 e6 g3 d5"),
    ("London System", "d4 d5 Bf4 Nf6 e3 e6"),
    ("Reti Opening", "Nf3 d5 c4 e6 g3 Nf6"),
    ("Queen's Gambit Accepted", "d4 d5 c4 dxc4 Nf3 Nf6 e3 e6"),
];

const HELDOUT_LINES: [Line; 18] = [
    ("Sicilian Sveshnikov", "e4 c5 Nf3 Nc6 d4 cxd4 Nxd4 Nf6 Nc3 e5"),
    ("Sicilian Taimanov", "e4 c5 Nf3 e6 d4 cxd4 Nxd4 Nc6"),
    ("Sicilian Alapin", "e4 c5 c3 Nf6 e5 Nd5"),
    ("Ruy Lopez, Berlin Defence", "e4 e5 Nf3 Nc6 Bb5 Nf6 O-O Nxe4"),
    ("Two Knights, Modern", "e4 e5 Nf3 Nc6 Bc4 Nf6 d3 Be7"),
    ("King's Gambit Accepted", "e4 e5 f4 exf4 Nf3 g5"),
    ("Vienna Gambit", "e4 e5 Nc3 Nf6 f4 d5"),
    ("French Tarrasch", "e4 e6 d4 d5 Nd2 Nf6"),
    ("Caro-Kann Advance", "e4 c6 d4 d5 e5 Bf5"),
    ("Alekhine Defence", "e4 Nf6 e5 Nd5 d4 d6"),
    ("Modern Benoni", "d4 Nf6 c4 c5 d5 e6 Nc3 exd5 cxd5 d6"),
    ("Semi-Slav Defence", "d4 d5 c4 c6 Nf3 Nf6 Nc3 e6"),
    ("Benko Gambit", "d4 Nf6 c4 c5 d5 b5"),
    ("Bogo-Indian Defence", "d4 Nf6 c4 e6 Nf3 Bb4+"),
    ("English, Reversed Dragon", "c4 Nf6 Nc3 e5 g3 d5"),
    ("Bird Opening", "f4 d5 Nf3 Nf6 e3 g6"),
    ("Nimzo-Larsen Attack", "b3 e5 Bb2 Nc6 e3 Nf6"),
    ("Trompowsky Attack", "d4 Nf6 Bg5 e6 e4 h6"),
];

pub const BOOKS: [&[Line]; 3] = [&START_LINES, &TRAIN_LINES, &HELDOUT_LINES];

/// The moves of a line, and the board after each of them. An illegal move panics.
pub fn line_boards(line: &str) -> Vec<(Move, Board)> {
    let mut board = Board::start();
    line.split_whitespace()
        .map(|san| {
            let m = board.parse_san(san).unwrap_or_else(|e| panic!("opening line {line:?}: {e}"));
            board.play(m);
            (m, board)
        })
        .collect()
}

/// The board after a line.
pub fn line_board(line: &str) -> Board {
    line_boards(line).last().map_or_else(Board::start, |&(_, board)| board)
}

/// The moves of line `index` of a book, parsed once per process.
pub fn book_moves(book: usize, index: usize) -> &'static [Move] {
    static PARSED: OnceLock<Vec<Vec<Vec<Move>>>> = OnceLock::new();
    let parsed = PARSED.get_or_init(|| {
        let moves = |line: &Line| line_boards(line.1).into_iter().map(|(m, _)| m).collect();
        BOOKS.iter().map(|lines| lines.iter().map(moves).collect()).collect()
    });
    &parsed[book][index]
}

pub fn opening_index(book: usize, seed: u64) -> usize {
    ((seed / 2) % BOOKS[book].len() as u64) as usize
}
