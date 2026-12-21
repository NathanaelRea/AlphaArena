//! The exact oracle: the game-theoretic result of a position and of every legal move, the tactical
//! facts about it, and the fixed split of positions into train, validation and test.

use serde_json::{Value, json};

use crate::board::{Position, WIDTH};
use crate::solver;

/// What the oracle knows about one position, for the side to move.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Verdict {
    /// The result with best play: 1 win, 0 draw, -1 loss.
    pub value: i8,
    /// The result after each column; `None` when the column is full.
    pub moves: [Option<i8>; WIDTH],
    /// Columns that win at once (a bit per column).
    pub wins: u8,
    /// Columns after which the opponent can win at once.
    pub allows: u8,
}

/// How one move compares with the oracle.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Grade {
    /// The move keeps the position's result (a won position stays won, a drawn one is not lost).
    pub optimal: bool,
    /// Result given away, in score units: 0, 0.5 (win to draw, draw to loss) or 1 (win to loss).
    pub value_loss: f32,
    /// An immediate win was available and not played.
    pub missed_win: bool,
    /// The move lets the opponent win at once although some move did not.
    pub allowed_loss: bool,
}

impl Verdict {
    /// Solves `p`, which must not be over.
    pub fn of(p: &Position) -> Verdict {
        let mut v = Verdict { value: -1, moves: [None; WIDTH], wins: 0, allows: 0 };
        for col in p.legal() {
            let next = p.after(col);
            let result = if p.wins(col) {
                v.wins |= 1 << col;
                1
            } else if next.full() {
                0
            } else {
                if next.can_win_next() {
                    v.allows |= 1 << col;
                }
                -solver::outcome(&next)
            };
            v.moves[col] = Some(result);
            v.value = v.value.max(result);
        }
        v
    }

    fn legal_mask(&self) -> u8 {
        (0..WIDTH).filter(|&c| self.moves[c].is_some()).fold(0, |m, c| m | 1 << c)
    }

    /// A move can be a tactical error here: there is a win in one, or a loss in one that some moves
    /// allow and others prevent.
    pub fn tactical(&self) -> bool {
        self.wins != 0 || (self.allows != 0 && self.allows != self.legal_mask())
    }

    /// Some legal move gives the result away.
    pub fn decisive(&self) -> bool {
        self.moves.iter().flatten().any(|&m| m != self.value)
    }

    pub fn grade(&self, col: usize) -> Grade {
        let result = self.moves[col].expect("a legal column");
        let bit = 1u8 << col;
        Grade {
            optimal: result == self.value,
            value_loss: (self.value - result) as f32 / 2.0,
            missed_win: self.wins != 0 && self.wins & bit == 0,
            allowed_loss: self.allows & bit != 0 && self.allows != self.legal_mask(),
        }
    }
}

/// Which part of the fixed three-way split a position belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Split {
    Train,
    Validation,
    Test,
}

impl Split {
    pub const NAMES: [&'static str; 3] = ["train", "validation", "test"];

    pub fn name(self) -> &'static str {
        Split::NAMES[self as usize]
    }

    pub fn parse(name: &str) -> Option<Split> {
        [Split::Train, Split::Validation, Split::Test].into_iter().find(|s| s.name() == name)
    }

    /// The split of `p`: a fixed hash of the position, the same for its mirror image, so a held-out
    /// position never has a twin in another split. Two tenths are test, two validation, six train. The
    /// empty board, where every game starts, is train.
    pub fn of(p: &Position) -> Split {
        if p.moves == 0 {
            return Split::Train;
        }
        match mix(p.canonical_key()) % 10 {
            0 | 1 => Split::Test,
            2 | 3 => Split::Validation,
            _ => Split::Train,
        }
    }
}

/// splitmix64's finalizer.
pub fn mix(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^ (x >> 31)
}

fn score(result: i8) -> f64 {
    (result as f64 + 1.0) / 2.0
}

fn columns(mask: u8) -> Vec<String> {
    (0..WIDTH).filter(|c| mask >> c & 1 == 1).map(|c| (c + 1).to_string()).collect()
}

/// The oracle's answer for the position after `key` (columns `1`..`7`), as the JSON record of
/// docs/oracles.md. Values are scores for the side to move: 1 win, 0.5 draw, 0 loss.
pub fn record(key: &str, solve: bool) -> Result<Value, String> {
    let p = Position::parse(key)?;
    let mut out = json!({
        "game": "connect_four", "key": key, "ply": p.moves,
        "to_move": if p.moves % 2 == 0 { "x" } else { "o" },
        "terminal": p.is_over(), "split": Split::of(&p).name(),
        "canonical": format!("{:x}", p.canonical_key()),
        "legal": if p.is_over() { vec![] } else { p.legal().map(|c| (c + 1).to_string()).collect::<Vec<_>>() },
    });
    if p.is_over() {
        out["value"] = json!(if p.lost() { 0.0 } else { 0.5 });
    } else if solve {
        let v = Verdict::of(&p);
        out["exact"] = json!(true);
        out["value"] = json!(score(v.value));
        out["action_values"] = p
            .legal()
            .map(|c| ((c + 1).to_string(), json!(score(v.moves[c].unwrap()))))
            .collect::<serde_json::Map<_, _>>()
            .into();
        out["wins"] = json!(columns(v.wins));
        out["allows_win"] = json!(columns(v.allows));
        out["tactical"] = json!(v.tactical());
        out["decisive"] = json!(v.decisive());
    }
    Ok(out)
}
