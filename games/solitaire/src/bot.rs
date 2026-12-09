//! The scripted reference bot: common priority rules for Klondike, one decision at a time, using only
//! what the player can see (never an unseen card).
//!
//! In order of priority:
//! 1. safe foundation moves (aces, twos, and cards nothing can build on any more);
//! 2. moves that turn up a face-down card, from the pile with the most face-down cards first;
//! 3. a waste card to the tableau, or to its foundation;
//! 4. a foundation card back onto the tableau when the waste card can then go on it;
//! 5. a tableau move that uncovers a card that can then go to its foundation;
//! 6. emptying a tableau pile only when a king is waiting for it (on face-down cards, or on the waste);
//! 7. draw, or turn the waste over;
//! 8. any other foundation move (from the tableau);
//! 9. anything else (only when nothing above is left: a pointless move).

use crate::game::*;

fn score(g: &Solitaire, a: &Action) -> i32 {
    let f = |k: usize| a.fields[k] != 0.0;
    match a.kind {
        Kind::Draw => 100,
        Kind::Recycle => 90,
        Kind::Move { from, index, to } => {
            let c = g.pile_card(from, index as usize);
            let down_from = if is_tableau(from) { g.down[(from - TABLEAU) as usize] as i32 } else { 0 };
            let down_to = if is_tableau(to) { g.down[(to - TABLEAU) as usize] as i32 } else { 0 };
            if is_foundation(to) && f(af::SAFE) {
                return 1000 + 10 * down_from;
            }
            if f(af::REVEALS) {
                return 900 + 10 * down_from - down_to + 5 * is_foundation(to) as i32;
            }
            if from == WASTE {
                return 800 - down_to;
            }
            if is_foundation(from) {
                // Back onto the tableau, if the waste card then fits on it.
                return match g.waste.top() {
                    Some(w) if builds_on(w, c) => 700,
                    _ => -100,
                };
            }
            // From the tableau, revealing nothing.
            let uncovered = (index > 0).then(|| g.pile_card(from, index as usize - 1));
            if let Some(u) = uncovered
                && g.found[suit(u) as usize] + 1 == rank(u)
                && !is_foundation(to)
            {
                return 600;
            }
            if f(af::EMPTIES) && rank(c) != 13 && king_waiting(g) {
                return 500;
            }
            if is_foundation(to) {
                return 50;
            }
            -10
        }
    }
}

/// A king that could use an empty pile: on top of the waste, or at the bottom of a face-up run that
/// lies on face-down cards.
fn king_waiting(g: &Solitaire) -> bool {
    g.waste.top().is_some_and(|w| rank(w) == 13)
        || (0..N_TABLEAU).any(|j| g.down[j] > 0 && rank(g.tab[j].get(g.down[j] as usize)) == 13)
}

/// The bot's choice: the legal action with the highest priority (the first one on ties).
pub fn choose(g: &Solitaire) -> usize {
    assert!(!g.actions.is_empty(), "no legal actions");
    let mut best = (i32::MIN, 0);
    for (i, a) in g.actions.iter().enumerate() {
        let s = score(g, a);
        if s > best.0 {
            best = (s, i);
        }
    }
    best.1
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::tests::{layout, texts};

    fn pick(g: &Solitaire) -> String {
        texts(g)[choose(g)].clone()
    }

    #[test]
    fn priorities() {
        // A safe foundation move first, then a move that turns up a card, then the waste, then a draw.
        let g = layout(1, "AS", "5D", [1, 0, 0, 0], ["2C", "3D | 6S", "7H", "", "", "", "KD"]);
        assert_eq!(pick(&g), "move 2C from tableau 1 to foundation clubs");
        let g = layout(1, "AS", "5D", [2, 0, 0, 0], ["3H", "3D | 6S", "7H", "", "", "", "KD"]);
        assert_eq!(pick(&g), "move 6S from tableau 2 to tableau 3");
        let g = layout(1, "AS", "5D", [2, 0, 0, 0], ["3H", "3D | 6S", "QD", "", "", "", "KD"]);
        assert_eq!(pick(&g), "move 5D from waste to tableau 2");
        let g = layout(1, "AS", "8D", [2, 0, 0, 0], ["3H", "3D | 6S", "QD", "", "", "", "KD"]);
        assert_eq!(pick(&g), "draw 1");
    }

    #[test]
    fn prefers_the_pile_with_the_most_face_down_cards() {
        let g = layout(1, "AS", "", [0; 4], ["2C | 9S", "2S 3S 4S | 9C", "10H", "", "", "", "KD"]);
        assert_eq!(pick(&g), "move 9C from tableau 2 to tableau 3");
    }

    #[test]
    fn keeps_empty_piles_for_kings() {
        // Emptying tableau 1 is pointless without a king waiting: draw instead.
        let g = layout(1, "AS", "", [0; 4], ["9S", "10H", "2C | 3H", "", "", "", "QC"]);
        assert_eq!(pick(&g), "draw 1");
        let g = layout(1, "AS", "", [0; 4], ["9S", "10H", "2C | KH", "2D | 3H", "4D | 5H", "6D | 7H", "8D | 9H"]);
        assert_eq!(pick(&g), "move 9S from tableau 1 to tableau 2");
    }

    #[test]
    fn plays_whole_games_legally() {
        let mut wins = 0;
        for seed in 0..400 {
            let mut g = Solitaire::start(seed, 1);
            while !g.is_over() {
                let k = choose(&g);
                g.apply(k);
            }
            wins += g.won() as u32;
        }
        assert!(wins > 40, "the bot won only {wins}/400 draw-1 games");
    }
}
