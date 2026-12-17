//! Stock and waste tops that can come up without another play from the waste.

use crate::encode::draws_to_top;
use crate::game::{Solitaire, bit, builds_on, rank, suit};

/// Tops in the next pass if the waste can be turned over.
pub fn next_pass(g: &Solitaire) -> u64 {
    if g.stock_closed() {
        return 0;
    }
    let n = g.waste.len() + g.stock.len();
    let k = g.draw as usize;
    let mut tops = 0;
    // The waste is turned over, so its bottom card is drawn first, then the rest of the stock follows.
    let order = g.waste.as_slice().iter().chain(g.stock.as_slice().iter().rev());
    for (i, &c) in order.enumerate() {
        if draws_to_top(i, n, k) >= 0.0 {
            tops |= bit(c);
        }
    }
    tops
}

/// Tops in the rest of this pass (including the current waste top) or the next pass.
pub fn reach(g: &Solitaire) -> u64 {
    let mut tops = next_pass(g) | g.waste.top().map_or(0, bit);
    for (depth, &c) in g.stock.as_slice().iter().rev().enumerate() {
        if draws_to_top(depth, g.stock.len(), g.draw as usize) >= 0.0 {
            tops |= bit(c);
        }
    }
    tops
}

/// Tops that would come up if the current waste top were played.
pub(crate) fn top_if_played(g: &Solitaire) -> u64 {
    if g.waste.is_empty() {
        return 0;
    }
    let mut h = g.without_actions();
    h.waste.pop();
    h.pass_progress = true;
    reach(&h)
}

/// Whether `c` has a place on a foundation, a known tableau top, or an empty pile.
pub fn fits(g: &Solitaire, c: u8, seen: u64) -> bool {
    g.found[suit(c) as usize] + 1 == rank(c)
        || g.tab.iter().any(|pile| match pile.top() {
            Some(t) => seen & bit(t) != 0 && builds_on(c, t),
            None => rank(c) == 13,
        })
}

/// Reachable cards that the player already knows and that have a place.
pub fn useful(g: &Solitaire, seen: u64) -> u64 {
    let mut candidates = reach(g) & seen;
    let mut useful = 0;
    while candidates != 0 {
        let c = candidates.trailing_zeros() as u8;
        candidates &= !bit(c);
        if fits(g, c, seen) {
            useful |= bit(c);
        }
    }
    useful
}
