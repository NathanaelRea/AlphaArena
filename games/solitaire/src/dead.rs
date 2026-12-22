//! A sufficient condition for a loss, using only information visible to the player.

use crate::game::{N_TABLEAU, Solitaire, af, bit, card, is_red, rank, suit};

/// Relax tableau movement until no more original cards can leave their piles.
/// Cards outside these original prefixes can be positioned freely. In particular, any stock or
/// waste card is accessible regardless of draw order, and a reached face-down pile gives access
/// to all otherwise unknown cards and an empty column. Both relaxations can only help.
/// Each actual move that first takes a card from a remaining prefix needs one of the destinations
/// tested here. At the fixed point, therefore, no prefix can ever get shorter in actual play.
pub(crate) fn is_dead_position(g: &Solitaire) -> bool {
    let face_up = std::array::from_fn::<_, N_TABLEAU, _>(|j| &g.tab[j].as_slice()[g.down[j] as usize..]);
    let mut remaining = face_up.map(<[u8]>::len);
    let mut free = 0;
    let mut can_supply_unknown = g.unseen_stock() > 0;
    let stock_and_waste = g.stock.as_slice().iter().chain(g.waste.as_slice()).filter(|&&c| g.seen & bit(c) != 0);
    for &c in stock_and_waste.clone() {
        free |= bit(c);
    }
    for (s, &top) in g.found.iter().enumerate() {
        for r in 1..=top {
            free |= bit(card(s as u8, r));
        }
    }
    let tableau_cards = face_up.iter().flat_map(|cards| cards.iter()).fold(0, |mask, &c| mask | bit(c));
    let unknown = !(tableau_cards | free);
    loop {
        let accessible = free | if can_supply_unknown { unknown } else { 0 };
        let has_empty = remaining.contains(&0);
        let tops = std::array::from_fn::<_, N_TABLEAU, _>(|j| remaining[j].checked_sub(1).map(|i| face_up[j][i]));
        let mut changed = false;
        for j in 0..N_TABLEAU {
            let prefix = &face_up[j][..remaining[j]];
            let available_tops = tops
                .iter()
                .enumerate()
                .filter_map(|(k, &top)| if k != j { top } else { None })
                .fold(accessible, |mask, c| mask | bit(c));
            if let Some(i) = prefix.iter().enumerate().position(|(i, &c)| {
                (i + 1 == prefix.len() && can_build_foundation(c, accessible))
                    || can_build_tableau(c, available_tops, has_empty)
            }) {
                free = prefix[i..].iter().fold(free, |mask, &c| mask | bit(c));
                remaining[j] = i;
                can_supply_unknown |= i == 0 && g.down[j] != 0;
                changed = true;
            }
        }
        if !changed {
            if (0..N_TABLEAU).any(|j| remaining[j] != 0 && g.down[j] != 0) {
                return true;
            }
            let available_tops = tops.into_iter().flatten().fold(accessible, |mask, c| mask | bit(c));
            return stock_and_waste
                .clone()
                .any(|&c| !can_build_foundation(c, accessible) && !can_build_tableau(c, available_tops, has_empty));
        }
    }
}

/// With stock closed and empty, the position can only be won after a progress move.
/// Explore no-progress moves with undo suppression relaxed. Progress and the search limit
/// both mean the result is inconclusive. An exhausted frontier proves no progress exists.
pub(crate) fn closed_stock_has_no_progress(g: &Solitaire) -> bool {
    const LIMIT: usize = 64;
    if !g.idle.is_multiple_of(8)
        || !g.stock.is_empty()
        || !g.stock_closed()
        || g.actions.iter().any(|a| a.fields[af::PROGRESS] != 0.0)
    {
        return false;
    }
    let mut layouts = vec![(g.found, g.tab)];
    let mut cursor = 0;
    let mut position = g.without_actions();
    while cursor < layouts.len() {
        (position.found, position.tab) = layouts[cursor];
        position.refresh_actions_allowing_undo();
        for action in &position.actions {
            if action.fields[af::PROGRESS] != 0.0 {
                return false;
            }
            let next = position.after(action.kind);
            // Non-progress moves have left the waste, face-down prefixes, and record foundation
            // count unchanged. Ignoring the previous action also ignores its undo suppression.
            let layout = (next.found, next.tab);
            if layouts.contains(&layout) {
                continue;
            }
            if layouts.len() == LIMIT {
                return false;
            }
            layouts.push(layout);
        }
        cursor += 1;
    }
    true
}

fn can_build_foundation(c: u8, accessible: u64) -> bool {
    let lower = bit(c) - bit(card(suit(c), 1));
    accessible & lower == lower
}

fn can_build_tableau(c: u8, tops: u64, has_empty: bool) -> bool {
    let r = rank(c);
    if r == 13 {
        return has_empty;
    }
    let suits = if is_red(c) { [0, 3] } else { [1, 2] };
    suits.into_iter().any(|s| tops & bit(card(s, r + 1)) != 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::{
        End,
        tests::{find, layout},
    };

    #[test]
    fn a_shuffle_that_cannot_uncover_anything_ends_only_when_enabled() {
        let g = layout(1, "", "", [0; 4], ["2C | QH JS", "2S | QD", "", "", "", "", ""]);
        assert_eq!(g.end, End::Running);
        let mut g = g.with_dead_position_detection(true);
        assert_eq!(g.end, End::Running);
        g.apply(0);
        assert_eq!(g.end, End::DeadPosition);
        assert!(g.actions.is_empty());
    }

    #[test]
    fn active_stock_can_supply_a_tableau_destination() {
        let g = layout(1, "3H", "", [0; 4], ["AC | 2C", "", "", "", "", "", ""]).with_dead_position_detection(true);
        assert_eq!(g.end, End::Running);
    }

    #[test]
    fn a_known_waste_card_can_be_permanently_blocked() {
        let g = layout(1, "", "2C", [0; 4], ["", "", "", "", "", "", ""]);
        assert!(is_dead_position(&g));
    }

    #[test]
    fn auto_complete_takes_precedence_over_the_dead_position_check() {
        let mut g = layout(1, "", "AS", [0; 4], ["2C", "", "", "", "", "", ""]).with_dead_position_detection(true);
        g.apply(find(&g, "move AS from waste to foundation spades"));
        assert_eq!(g.end, End::Won);
    }

    #[test]
    fn closed_stock_cannot_supply_a_buried_waste_card_without_progress() {
        let mut g = layout(3, "", "3H 7S", [0; 4], ["AC | 2C", "", "", "", "", "", ""]);
        g.pass_progress = false;
        g.last_pass_progress = false;
        g.idle = 8;
        g.refresh_actions();
        assert!(!is_dead_position(&g));
        assert!(closed_stock_has_no_progress(&g));
    }

    #[test]
    fn closed_stock_search_finds_progress_after_a_neutral_move() {
        let mut g = layout(3, "", "JC", [0, 0, 0, 10], ["2C | QH JS", "", "", "", "", "", ""]);
        g.pass_progress = false;
        g.last_pass_progress = false;
        g.max_found = 11;
        g.idle = 8;
        g.refresh_actions();
        assert!(g.actions.iter().all(|a| a.fields[af::PROGRESS] == 0.0));
        assert!(!closed_stock_has_no_progress(&g));
    }

    #[test]
    fn early_termination_preserves_reference_wins() {
        for draw in [1, 3] {
            let mut early_losses = 0;
            for seed in 0..100 {
                let mut normal = Solitaire::start(seed, draw);
                let mut checked = normal.clone().with_dead_position_detection(true);
                while !normal.is_over() {
                    let action = crate::bot::choose(&normal);
                    normal.apply(action);
                    if !checked.is_over() {
                        checked.apply(action);
                    }
                }
                assert_eq!(normal.won(), checked.won(), "draw {draw}, seed {seed}");
                early_losses += usize::from(checked.end == End::DeadPosition);
            }
            assert!(early_losses > 0, "draw {draw}");
        }
    }

    #[test]
    fn a_hidden_permutation_keeps_the_same_proof_result() {
        let first = layout(1, "", "7S", [0; 4], ["AC | 2C", "AH | 2H", "", "", "", "", ""]);
        let second = layout(1, "", "7S", [0; 4], ["AH | 2C", "AC | 2H", "", "", "", "", ""]);
        assert!(is_dead_position(&first));
        assert!(is_dead_position(&second));
    }
}
