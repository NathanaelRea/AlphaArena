//! An exact Connect Four solver: negamax with alpha-beta over bitboards, a transposition table, the
//! "never play under an opponent's winning cell" pruning and threat-count move ordering. This is the
//! standard design of Pascal Pons' solver (http://blog.gamesolver.org), written from that description.
//!
//! Scores are for the side to move: positive for a win and larger the sooner it comes (22 minus the
//! number of stones the winner will have played), 0 for a draw, negative for a loss. The oracle only
//! uses the sign, which a null-window search finds much faster than the exact score.

use std::cell::RefCell;

use crate::board::{BOARD, CELLS, Position, WIDTH, column_mask};

const MIN_SCORE: i32 = -(CELLS as i32) / 2 + 3;
const MAX_SCORE: i32 = (CELLS as i32 + 1) / 2 - 3;
/// Columns from the centre outwards.
const ORDER: [usize; WIDTH] = [3, 2, 4, 1, 5, 0, 6];
/// Table entries (a prime). One table per thread, 8 bytes an entry, allocated on first use.
const TABLE: usize = 8_388_593;

thread_local! {
    static SOLVER: RefCell<Solver> = RefCell::new(Solver::default());
}

/// Bounds on scores by position key: `key << 8 | bound`, where `bound` is nonzero.
#[derive(Default)]
pub struct Solver {
    table: Vec<u64>,
    pub nodes: u64,
}

impl Solver {
    fn get(&self, key: u64) -> i32 {
        let e = self.table[(key % TABLE as u64) as usize];
        if e >> 8 == key { (e & 0xff) as i32 } else { 0 }
    }

    fn put(&mut self, key: u64, bound: i32) {
        self.table[(key % TABLE as u64) as usize] = key << 8 | bound as u64;
    }

    /// The score of `p` clamped to `[alpha, beta]`. `p` is not over and the side to move has no
    /// immediate win.
    fn negamax(&mut self, p: &Position, mut alpha: i32, mut beta: i32) -> i32 {
        self.nodes += 1;
        let possible = p.non_losing();
        let left = (CELLS - p.moves) as i32;
        if possible == 0 {
            return -left / 2;
        }
        if left <= 2 {
            return 0;
        }
        let min = -(left - 2) / 2;
        if alpha < min {
            alpha = min;
            if alpha >= beta {
                return alpha;
            }
        }
        let mut max = (left - 1) / 2;
        let key = p.key();
        let bound = self.get(key);
        if bound != 0 {
            if bound > MAX_SCORE - MIN_SCORE + 1 {
                let lower = bound + 2 * MIN_SCORE - MAX_SCORE - 2;
                if alpha < lower {
                    alpha = lower;
                    if alpha >= beta {
                        return alpha;
                    }
                }
            } else {
                max = bound + MIN_SCORE - 1;
            }
        }
        if beta > max {
            beta = max;
            if alpha >= beta {
                return beta;
            }
        }
        // Most new threats first; ties keep the centre-out order.
        let mut moves = [(0u64, 0u32); WIDTH];
        let mut n = 0;
        for col in ORDER {
            let cell = possible & column_mask(col);
            if cell != 0 {
                let score = p.threats_after(cell);
                let mut at = n;
                while at > 0 && moves[at - 1].1 < score {
                    moves[at] = moves[at - 1];
                    at -= 1;
                }
                moves[at] = (cell, score);
                n += 1;
            }
        }
        for &(cell, _) in &moves[..n] {
            let mut next = *p;
            next.play_bit(cell);
            let score = -self.negamax(&next, -beta, -alpha);
            if score >= beta {
                self.put(key, score + MAX_SCORE - 2 * MIN_SCORE + 2);
                return score;
            }
            alpha = alpha.max(score);
        }
        self.put(key, alpha - MIN_SCORE + 1);
        alpha
    }

    /// The exact score of `p` for the side to move, or with `weak` only its sign (-1, 0, 1), which is
    /// much cheaper. `p` must not be over.
    pub fn solve(&mut self, p: &Position, weak: bool) -> i32 {
        debug_assert!(!p.is_over() && p.mask & !BOARD == 0);
        if self.table.is_empty() {
            self.table = vec![0; TABLE];
        }
        let left = (CELLS - p.moves) as i32;
        if p.can_win_next() {
            return if weak { 1 } else { (left + 1) / 2 };
        }
        let (mut min, mut max) = if weak { (-1, 1) } else { (-left / 2, (left + 1) / 2) };
        while min < max {
            let mut med = min + (max - min) / 2;
            if med <= 0 && min / 2 < med {
                med = min / 2;
            } else if med >= 0 && max / 2 > med {
                med = max / 2;
            }
            let r = self.negamax(p, med, med + 1);
            if r <= med {
                max = r;
            } else {
                min = r;
            }
        }
        min
    }
}

/// The result with best play for the side to move: 1 win, 0 draw, -1 loss.
pub fn outcome(p: &Position) -> i8 {
    SOLVER.with_borrow_mut(|s| s.solve(p, true).signum() as i8)
}

/// The exact score (see the module text).
pub fn score(p: &Position) -> i32 {
    SOLVER.with_borrow_mut(|s| s.solve(p, false))
}

/// Positions searched on this thread so far.
pub fn nodes() -> u64 {
    SOLVER.with_borrow(|s| s.nodes)
}
