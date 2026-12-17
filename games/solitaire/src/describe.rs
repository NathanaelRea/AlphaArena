//! Human-readable text of a game state (capability `describe`): the table as the player sees it, with
//! unseen cards as `##` and the stock order once the player has seen it.

use std::fmt::Write as _;

use crate::game::*;
use crate::schema::ACTION_TYPE_NAMES;

fn shown(g: &Solitaire, c: u8) -> String {
    if g.seen & bit(c) != 0 { label(c) } else { "##".into() }
}

pub fn describe(g: &Solitaire) -> String {
    let mut s = String::new();
    let _ = writeln!(
        s,
        "Klondike, draw {} | decisions {}/{MAX_DECISIONS} (idle {}/{MAX_IDLE}) | passes {} | foundations {}/52 | face down {}",
        g.draw,
        g.decisions,
        g.idle,
        g.passes,
        g.foundation_cards(),
        g.face_down()
    );
    if g.is_over() {
        let why = match g.end {
            End::Won => "WON",
            End::Stuck => "LOST (no legal move left)",
            End::IdleLimit => "LOST (too long without progress)",
            End::DecisionLimit => "LOST (decision limit)",
            End::DeadPosition => "LOST (proven dead position)",
            End::Running => unreachable!(),
        };
        let _ = writeln!(
            s,
            "Game over: {why}. {} cards on the foundations, {} turned up.",
            g.foundation_cards(),
            g.revealed
        );
        return s;
    }
    let stock: Vec<String> = g.stock.as_slice().iter().rev().map(|&c| shown(g, c)).collect();
    let _ = writeln!(s, "Stock ({}, next draw first): {}", g.stock.len(), stock.join(" "));
    let waste: Vec<String> = g.waste.as_slice().iter().map(|&c| label(c)).collect();
    let _ = writeln!(s, "Waste ({}, top last): {}", g.waste.len(), waste.join(" "));
    if g.stock_closed() {
        let _ = writeln!(s, "  (two passes without progress: the waste cannot be turned over until something changes)");
    }
    let found: Vec<String> = (0..N_SUITS)
        .map(|k| {
            let top = if g.found[k] == 0 { "-".to_string() } else { label(card(k as u8, g.found[k])) };
            format!("{} {top}", SUIT_NAMES[k])
        })
        .collect();
    let _ = writeln!(s, "Foundations: {}", found.join(" | "));
    let _ = writeln!(s, "Tableau (bottom first):");
    for j in 0..N_TABLEAU {
        let cards: Vec<String> = g.tab[j].as_slice().iter().map(|&c| shown(g, c)).collect();
        let _ = writeln!(s, "  {}: {}", j + 1, cards.join(" "));
    }
    let _ = writeln!(s, "Actions:");
    for (i, a) in g.actions.iter().enumerate() {
        let ty = match a.kind {
            Kind::Draw => at::DRAW,
            Kind::Recycle => at::RECYCLE,
            Kind::Move { .. } => at::MOVE,
        };
        let mut tags = String::new();
        for (k, name) in
            [(af::REVEALS, "reveals"), (af::EMPTIES, "empties"), (af::SAFE, "safe"), (af::PROGRESS, "progress")]
        {
            if a.fields[k] != 0.0 {
                let _ = write!(tags, " {name}");
            }
        }
        let _ = writeln!(s, "  {i}: {} [{}]{tags}", g.action_text(a), ACTION_TYPE_NAMES[ty]);
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shows_what_the_player_sees() {
        let g = Solitaire::start(3, 3);
        let d = describe(&g);
        assert!(d.starts_with("Klondike, draw 3"));
        assert!(d.contains("Stock (24, next draw first): ## ##"));
        assert!(d.contains("  7: ## ## ## ## ## ## "));
        assert!(d.contains("0: draw 3 [draw]"));
        let hidden = g.tab[6].get(0);
        assert!(!d.contains(&label(hidden)) || g.tab.iter().any(|t| t.top() == Some(hidden)));
    }
}
