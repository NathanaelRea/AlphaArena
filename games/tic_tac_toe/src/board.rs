//! The 3x3 board and its exact solution (a table over all 3^9 colourings, filled on first use).

use std::sync::OnceLock;

pub const CELLS: usize = 9;
const LINES: [[usize; 3]; 8] = [[0, 1, 2], [3, 4, 5], [6, 7, 8], [0, 3, 6], [1, 4, 7], [2, 5, 8], [0, 4, 8], [2, 4, 6]];
/// The eight symmetries of the square, as cell permutations.
const SYMMETRIES: [[usize; CELLS]; 8] = [
    [0, 1, 2, 3, 4, 5, 6, 7, 8],
    [6, 3, 0, 7, 4, 1, 8, 5, 2],
    [8, 7, 6, 5, 4, 3, 2, 1, 0],
    [2, 5, 8, 1, 4, 7, 0, 3, 6],
    [2, 1, 0, 5, 4, 3, 8, 7, 6],
    [6, 7, 8, 3, 4, 5, 0, 1, 2],
    [0, 3, 6, 1, 4, 7, 2, 5, 8],
    [8, 5, 2, 7, 4, 1, 6, 3, 0],
];

/// Cells row by row from the top left: 0 empty, 1 X (who moves first), 2 O.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Position {
    pub cells: [u8; CELLS],
}

impl Position {
    /// Parses nine characters `x`, `o` and `.`; the stone counts must fit X moving first.
    pub fn parse(key: &str) -> Result<Position, String> {
        let mut p = Position::default();
        if key.chars().count() != CELLS {
            return Err(format!("{key:?} is not {CELLS} cells"));
        }
        for (i, ch) in key.chars().enumerate() {
            p.cells[i] = match ch {
                '.' => 0,
                'x' => 1,
                'o' => 2,
                _ => return Err(format!("cell {i}: {ch:?} is not x, o or .")),
            };
        }
        let (x, o) = (p.count(1), p.count(2));
        if x != o && x != o + 1 {
            return Err(format!("{key:?}: {x} x and {o} o cannot arise with x moving first"));
        }
        if p.won(1) && p.won(2) || p.won(1) && x == o || p.won(2) && x != o {
            return Err(format!("{key:?}: play went on after a win"));
        }
        Ok(p)
    }

    pub fn key(&self) -> String {
        self.cells.iter().map(|&c| ['.', 'x', 'o'][c as usize]).collect()
    }

    fn count(&self, side: u8) -> usize {
        self.cells.iter().filter(|&&c| c == side).count()
    }

    pub fn moves(&self) -> usize {
        CELLS - self.count(0)
    }

    /// The side to move: 1 X, 2 O.
    pub fn side(&self) -> u8 {
        1 + (self.moves() % 2) as u8
    }

    pub fn won(&self, side: u8) -> bool {
        LINES.iter().any(|l| l.iter().all(|&i| self.cells[i] == side))
    }

    /// The side that just moved has three in a row.
    pub fn lost(&self) -> bool {
        self.won(3 - self.side())
    }

    pub fn is_over(&self) -> bool {
        self.moves() == CELLS || self.won(1) || self.won(2)
    }

    pub fn legal(&self) -> impl Iterator<Item = usize> + '_ {
        (0..CELLS).filter(|&i| self.cells[i] == 0)
    }

    pub fn after(&self, cell: usize) -> Position {
        let mut p = *self;
        p.cells[cell] = self.side();
        p
    }

    /// The side to move completes three in a row at `cell`.
    pub fn wins(&self, cell: usize) -> bool {
        self.after(cell).lost()
    }

    pub fn can_win_next(&self) -> bool {
        self.legal().any(|c| self.wins(c))
    }

    fn code(cells: &[u8; CELLS]) -> usize {
        cells.iter().fold(0, |n, &c| n * 3 + c as usize)
    }

    /// The same key for the eight rotations and reflections of a position.
    pub fn canonical_key(&self) -> u64 {
        SYMMETRIES.iter().map(|s| Position::code(&std::array::from_fn(|i| self.cells[s[i]]))).min().unwrap() as u64
    }

    /// The result with best play for the side to move: 1 win, 0 draw, -1 loss.
    pub fn outcome(&self) -> i8 {
        static TABLE: OnceLock<Vec<i8>> = OnceLock::new();
        fn solve(p: &Position, table: &mut [i8]) -> i8 {
            let at = Position::code(&p.cells);
            if table[at] == i8::MIN {
                table[at] = if p.lost() {
                    -1
                } else if p.moves() == CELLS {
                    0
                } else {
                    p.legal().map(|c| -solve(&p.after(c), table)).max().unwrap()
                };
            }
            table[at]
        }
        let table = TABLE.get_or_init(|| {
            let mut table = vec![i8::MIN; 3usize.pow(CELLS as u32)];
            solve(&Position::default(), &mut table);
            table
        });
        let value = table[Position::code(&self.cells)];
        assert!(value != i8::MIN, "{} cannot be reached", self.key());
        value
    }
}
