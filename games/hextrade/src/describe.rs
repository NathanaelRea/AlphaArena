//! A readable text of the state (capability `describe`): the board, the market, the contracts, every
//! seat's public state, the acting seat's own cards and its legal actions. Other seats' cards, which the
//! acting seat cannot see, are listed at the end on a line of their own.

use std::fmt::Write as _;

use crate::board::*;
use crate::game::*;

const ABBREV: [&str; N_RES] = ["Ma", "Sa", "Co", "Gr"];

fn cost_text(c: &Cost) -> String {
    let parts: Vec<String> = (0..N_RES).filter(|&r| c[r] > 0).map(|r| format!("{} {}", c[r], RESOURCES[r])).collect();
    if parts.is_empty() { "nothing".into() } else { parts.join(" + ") }
}

fn hand_text(c: &Cost) -> String {
    (0..N_RES).map(|r| format!("{} {}", RESOURCES[r], c[r])).collect::<Vec<_>>().join(", ")
}

fn hex_text(g: &Hextrade, h: usize) -> String {
    let flood = if g.number[h] == g.flood { " flooded" } else { "" };
    format!("h{h} {} {}{flood}", TERRAINS[g.terrain[h] as usize], g.number[h])
}

fn site_text(g: &Hextrade, s: usize) -> String {
    let hexes: Vec<String> = topo().site_hexes[s].iter().map(|&h| hex_text(g, h as usize)).collect();
    format!("site {s} ({})", hexes.join(", "))
}

pub fn act_text(g: &Hextrade, a: Act) -> String {
    match a {
        Act::Post(s) => format!("post at {}", site_text(g, s as usize)),
        Act::Trail(e) => {
            let [x, y] = topo().edge_sites[e as usize];
            format!("trail on edge {e} (sites {x}-{y})")
        }
        Act::Workshop(h) => format!("workshop on {}", hex_text(g, h as usize)),
        Act::Fulfil(k) => {
            let c = &contracts()[g.face_up[k as usize] as usize];
            format!("fulfil {} ({} -> {} points)", c.name, cost_text(&c.cost), c.points)
        }
        Act::Market { buy, pay } => {
            format!(
                "market: buy 1 {} for {} {}",
                RESOURCES[buy as usize], g.price[buy as usize], RESOURCES[pay as usize]
            )
        }
        Act::Propose(o) => {
            let x = offer(o);
            format!("propose: give {} {} for {} {}", x.give_n, RESOURCES[x.give], x.get_n, RESOURCES[x.get])
        }
        Act::Accept => "accept".into(),
        Act::Refuse => "refuse".into(),
        Act::TradeWith(s) => format!("trade with seat {s}"),
        Act::Cancel => "cancel the trade".into(),
        Act::Provisions(p) => {
            let (a, b) = provisions(p);
            format!("provisions: {} + {}", RESOURCES[a], RESOURCES[b])
        }
        Act::EndTurn => "end turn".into(),
    }
}

pub fn describe(g: &Hextrade) -> String {
    let mut s = String::new();
    let n = g.n;
    if g.is_over() {
        let pts: Vec<String> = (0..n).map(|k| format!("seat {k}: {}", g.seats[k].points)).collect();
        let how = if g.seats[..n].iter().any(|x| x.points >= TARGET) { "reached the target" } else { "round cap" };
        let _ =
            writeln!(s, "Game over in round {} ({how}). Winners: {:?}. Points: {}", g.round, g.winners, pts.join(", "));
    } else {
        let phase = match g.phase {
            Phase::SetupPost => "setup: place a post",
            Phase::SetupTrail => "setup: place a trail",
            Phase::Provisions => "setup: pick provisions",
            Phase::Main => "turn",
            Phase::Answer => "answering a trade proposal",
            Phase::Choose => "settling a trade",
            Phase::Over => unreachable!(),
        };
        let _ = writeln!(
            s,
            "Hextrade, {n} seats, round {}/{MAX_ROUNDS}. Seat {} to play ({phase}); seat {}'s turn.",
            g.round, g.to_play, g.cur
        );
    }
    if g.roll.0 > 0 {
        let (hi, lo) = g.roll;
        if hi == lo {
            let _ = writeln!(s, "Last roll: {hi}-{lo}, a storm.");
        } else {
            let _ = writeln!(s, "Last roll: {hi}-{lo}, hexes numbered {hi} produced.");
        }
    }
    if g.flood > 0 {
        let _ = writeln!(s, "Flooded: the hexes numbered {} (until the next storm).", g.flood);
    }
    let _ = writeln!(s, "Board (terrain + number, * flooded, w<seat> workshop):");
    for r in 0..ROWS {
        let mut line = String::from(if r % 2 == 1 { "     " } else { "  " });
        for c in 0..COLS {
            let h = r * COLS + c;
            let mut cell = format!("{}{}", ABBREV[g.terrain[h] as usize], g.number[h]);
            if g.number[h] == g.flood {
                cell.push('*');
            }
            if g.workshop[h] >= 0 {
                let _ = write!(cell, "w{}", g.workshop[h]);
            }
            let _ = write!(line, "{cell:<10}");
        }
        let _ = writeln!(s, "{}", line.trim_end());
    }
    let prices: Vec<String> = (0..N_RES).map(|r| format!("{} {}", RESOURCES[r], g.price[r])).collect();
    let _ = writeln!(s, "Market prices: {}", prices.join(", "));
    let contracts_up: Vec<String> = g
        .face_up
        .iter()
        .filter(|&&c| c != NO_CONTRACT)
        .map(|&c| {
            let d = &contracts()[c as usize];
            format!("{} ({} -> {} pt)", d.name, cost_text(&d.cost), d.points)
        })
        .collect();
    let _ = writeln!(s, "Contracts: {} ({} in the deck)", contracts_up.join("; "), g.deck.len());
    let _ = writeln!(s, "Seats:");
    for k in 0..n {
        let st = &g.seats[k];
        let mark = if k == g.to_play && !g.is_over() { '*' } else { ' ' };
        let posts: Vec<String> = (0..N_SITES).filter(|&v| g.site_owner[v] == k as i8).map(|v| v.to_string()).collect();
        let shops: Vec<String> = (0..N_HEXES).filter(|&h| g.workshop[h] == k as i8).map(|h| format!("h{h}")).collect();
        let _ = writeln!(
            s,
            " {mark}seat {k}: {} points, {} cards, posts at sites [{}], workshops [{}], {} trails, {} contracts, {} trades",
            st.points,
            st.cards(),
            posts.join(" "),
            shops.join(" "),
            st.trails,
            st.contracts,
            st.trades
        );
    }
    if !g.is_over() {
        let me = g.to_play;
        let _ = writeln!(s, "Your cards (seat {me}): {}", hand_text(&g.seats[me].hand));
        if matches!(g.phase, Phase::Answer | Phase::Choose) {
            let x = offer(g.offer);
            let answers: Vec<String> = (1..n)
                .map(|rel| {
                    let q = g.seat_after(g.cur, rel);
                    let a = ["not asked yet", "being asked", "accepted", "refused"][g.answers[q] as usize];
                    format!("seat {q} {a}")
                })
                .collect();
            let _ = writeln!(
                s,
                "Proposal by seat {}: give {} {} for {} {}. Answers: {}",
                g.cur,
                x.give_n,
                RESOURCES[x.give],
                x.get_n,
                RESOURCES[x.get],
                answers.join(", ")
            );
        }
        let _ = writeln!(s, "Actions:");
        for (i, &a) in g.acts.iter().enumerate() {
            let _ = writeln!(s, "  [{i}] {}", act_text(g, a));
        }
    }
    let hidden: Vec<String> = (0..n)
        .filter(|&k| g.is_over() || k != g.to_play)
        .map(|k| format!("seat {k}: {}", hand_text(&g.seats[k].hand)))
        .collect();
    let _ = writeln!(s, "Hidden cards (not shown to the acting seat): {}", hidden.join("; "));
    s
}
