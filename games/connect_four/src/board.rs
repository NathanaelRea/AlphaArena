//! The 7x6 board as two bitboards (the layout of Pascal Pons' solver, http://blog.gamesolver.org):
//! one column is 7 bits, the lowest bit its bottom cell and the seventh always empty, so every
//! alignment is a shift and a move is an addition.

pub const WIDTH: usize = 7;
pub const HEIGHT: usize = 6;
pub const CELLS: u32 = (WIDTH * HEIGHT) as u32;

const COLUMN: u64 = (1 << HEIGHT) - 1;
/// The bottom cell of every column.
pub const BOTTOM: u64 = {
    let (mut m, mut c) = (0u64, 0);
    while c < WIDTH {
        m |= 1 << (c * (HEIGHT + 1));
        c += 1;
    }
    m
};
/// Every cell of the board.
pub const BOARD: u64 = BOTTOM * COLUMN;

pub const fn column_mask(col: usize) -> u64 {
    COLUMN << (col * (HEIGHT + 1))
}

const fn bottom_of(col: usize) -> u64 {
    1 << (col * (HEIGHT + 1))
}

const fn top_of(col: usize) -> u64 {
    1 << (HEIGHT - 1 + col * (HEIGHT + 1))
}

/// A position: `current` holds the stones of the side to move, `mask` every stone.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Position {
    pub current: u64,
    pub mask: u64,
    pub moves: u32,
}

/// Whether `stones` contains four in a row.
pub fn aligned(stones: u64) -> bool {
    [1, HEIGHT, HEIGHT + 1, HEIGHT + 2].into_iter().any(|shift| {
        let pairs = stones & (stones >> shift);
        pairs & (pairs >> (2 * shift)) != 0
    })
}

/// The empty cells that would complete four in a row for `stones` (reachable now or not).
fn winning_cells(stones: u64, mask: u64) -> u64 {
    let mut r = (stones << 1) & (stones << 2) & (stones << 3);
    for shift in [HEIGHT, HEIGHT + 1, HEIGHT + 2] {
        let p = (stones << shift) & (stones << (2 * shift));
        r |= p & (stones << (3 * shift));
        r |= p & (stones >> shift);
        let p = (stones >> shift) & (stones >> (2 * shift));
        r |= p & (stones << shift);
        r |= p & (stones >> (3 * shift));
    }
    r & (BOARD ^ mask)
}

impl Position {
    /// The position after `moves`, a string of columns `1`..`7` (the usual solver notation). Errors on
    /// a bad character, a full column, or a move after the game has ended.
    pub fn parse(moves: &str) -> Result<Position, String> {
        let mut p = Position::default();
        for (i, ch) in moves.chars().enumerate() {
            let col = ch
                .to_digit(10)
                .filter(|d| (1..=WIDTH as u32).contains(d))
                .ok_or_else(|| format!("move {}: {ch:?} is not a column 1..{WIDTH}", i + 1))?
                as usize
                - 1;
            if p.is_over() {
                return Err(format!("move {}: the game is already over", i + 1));
            }
            if !p.can_play(col) {
                return Err(format!("move {}: column {ch} is full", i + 1));
            }
            p.play(col);
        }
        Ok(p)
    }

    pub fn can_play(&self, col: usize) -> bool {
        self.mask & top_of(col) == 0
    }

    /// The cell a stone dropped in `col` lands on, as a bit.
    pub fn landing(&self, col: usize) -> u64 {
        (self.mask + bottom_of(col)) & column_mask(col)
    }

    pub fn height(&self, col: usize) -> usize {
        (self.mask & column_mask(col)).count_ones() as usize
    }

    pub fn play(&mut self, col: usize) {
        self.play_bit(self.landing(col));
    }

    pub fn play_bit(&mut self, cell: u64) {
        self.current ^= self.mask;
        self.mask |= cell;
        self.moves += 1;
    }

    pub fn after(&self, col: usize) -> Position {
        let mut p = *self;
        p.play(col);
        p
    }

    /// The landing cells of all playable columns.
    pub fn possible(&self) -> u64 {
        (self.mask + BOTTOM) & BOARD
    }

    pub fn legal(&self) -> impl Iterator<Item = usize> + '_ {
        (0..WIDTH).filter(|&c| self.can_play(c))
    }

    /// Cells that win for the side to move, and for the other side.
    pub fn my_winning_cells(&self) -> u64 {
        winning_cells(self.current, self.mask)
    }

    pub fn their_winning_cells(&self) -> u64 {
        winning_cells(self.current ^ self.mask, self.mask)
    }

    /// Whether the side to move can complete four in a row now.
    pub fn can_win_next(&self) -> bool {
        self.my_winning_cells() & self.possible() != 0
    }

    pub fn wins(&self, col: usize) -> bool {
        self.my_winning_cells() & self.landing(col) != 0
    }

    /// Moves after which the opponent cannot win at once; 0 when every move loses.
    pub fn non_losing(&self) -> u64 {
        let mut possible = self.possible();
        let theirs = self.their_winning_cells();
        let forced = possible & theirs;
        if forced != 0 {
            if forced & (forced - 1) != 0 {
                return 0;
            }
            possible = forced;
        }
        possible & !(theirs >> 1)
    }

    /// How many winning cells the side to move has after playing `cell` (move ordering).
    pub fn threats_after(&self, cell: u64) -> u32 {
        winning_cells(self.current | cell, self.mask).count_ones()
    }

    /// The side that just moved has four in a row.
    pub fn lost(&self) -> bool {
        aligned(self.current ^ self.mask)
    }

    pub fn full(&self) -> bool {
        self.moves == CELLS
    }

    pub fn is_over(&self) -> bool {
        self.full() || self.lost()
    }

    /// A unique key of the position (below 2^49).
    pub fn key(&self) -> u64 {
        self.current + self.mask
    }

    pub fn mirrored(&self) -> Position {
        let flip = |b: u64| {
            (0..WIDTH).fold(0, |m, c| m | ((b >> (c * (HEIGHT + 1))) & 0x7f) << ((WIDTH - 1 - c) * (HEIGHT + 1)))
        };
        Position { current: flip(self.current), mask: flip(self.mask), moves: self.moves }
    }

    /// The same key for a position and its mirror image.
    pub fn canonical_key(&self) -> u64 {
        self.key().min(self.mirrored().key())
    }

    /// 0 empty, 1 the side to move, 2 the other side.
    pub fn owner(&self, col: usize, row: usize) -> u8 {
        let bit = 1u64 << (col * (HEIGHT + 1) + row);
        if self.mask & bit == 0 {
            0
        } else if self.current & bit != 0 {
            1
        } else {
            2
        }
    }
}
