//! The reference bot (capability `reference_bot`): a greedy player for any seat. It places its setup
//! posts by expected production and variety, picks provisions for what it produces least, and on its
//! turn takes the first of: a post (best site), a contract it can pay (most points), a workshop, a trail
//! towards an open site (only when no site is in reach). Otherwise it works towards its cheapest goal:
//! it proposes a 1:1 trade (then 2:1) of a spare card for a missing one when it is close, and uses the
//! market when that nearly completes the goal or its hand is large. It accepts trades that give it a
//! missing card for a spare one, unless the proposer is close to winning, and trades with the accepting
//! seat that has the fewest points.
//!
//! It is a pure function of the game state (no randomness, no memory), never stalls (every move it
//! makes spends cards or a proposal, both limited) and plans nothing beyond the current goal. Its knobs
//! are in `Style`; the `room` tests play variants against it to show that a learned policy has room
//! above it (a scarcity-aware setup alone beats it clearly).

use crate::board::*;
use crate::game::*;

fn index(g: &Hextrade, act: Act) -> Option<usize> {
    g.acts.iter().position(|&a| a == act)
}

/// The knobs of the bot's heuristics. `Style::REFERENCE` is the reference bot; the others exist to
/// probe how much better play is possible (see the `room` tests).
#[derive(Clone, Copy, Debug)]
pub struct Style {
    /// Bonus per resource a setup or new post adds to the seat's production.
    pub variety: f32,
    /// How much a goal's value counts against the cards it still lacks when picking one.
    pub goal_weight: f32,
    /// Fulfil contracts before building posts.
    pub contracts_first: bool,
    /// Propose a trade only when this many cards or fewer are missing for the goal.
    pub propose_short: u8,
    /// Buy at the market when this many cards or fewer are missing, or the hand has `market_hand` cards.
    pub market_short: u8,
    pub market_hand: u8,
    /// Refuse every proposal from a seat this close to the target.
    pub refuse_near: u8,
    /// Never propose or accept trades with other seats.
    pub no_trades: bool,
    /// Place setup posts at the first open site instead of the best.
    pub naive_setup: bool,
    /// Weight each resource's production by (average board supply / its supply)^scarcity.
    pub scarcity: f32,
    /// Add this times the best open site one trail away to a site's value.
    pub expansion: f32,
}

impl Style {
    pub const REFERENCE: Style = Style {
        variety: 0.06,
        goal_weight: 0.8,
        contracts_first: false,
        propose_short: 2,
        market_short: 2,
        market_hand: 10,
        refuse_near: 2,
        no_trades: false,
        naive_setup: false,
        scarcity: 0.0,
        expansion: 0.0,
    };
}

/// The reference bot's choice (an index into `g.acts`). The game must not be over.
pub fn choose(g: &Hextrade) -> usize {
    choose_with(g, &Style::REFERENCE)
}

/// The choice of a bot with style `st`.
pub fn choose_with(g: &Hextrade, st: &Style) -> usize {
    let a = match g.phase {
        Phase::SetupPost => setup_post(g, st),
        Phase::SetupTrail => setup_trail(g, st),
        Phase::Provisions => pick_provisions(g),
        Phase::Main => main_turn(g, st),
        Phase::Answer => answer(g, st),
        Phase::Choose => choose_partner(g),
        Phase::Over => panic!("the bot was asked to move in a finished game"),
    };
    debug_assert!(a < g.acts.len());
    a.min(g.acts.len() - 1)
}

/// How good a post on site `s` would be for `me`: expected cards per roll, plus a bonus for
/// resources `me` does not produce yet.
fn site_value(g: &Hextrade, s: usize, me: usize, st: &Style) -> f32 {
    let v = site_value_here(g, s, me, st);
    if st.expansion == 0.0 {
        return v;
    }
    let t = topo();
    let next = t.site_neighbors[s]
        .iter()
        .flat_map(|&w| t.site_neighbors[w as usize].iter())
        .filter(|&&x| x as usize != s && g.site_open(x as usize))
        .map(|&x| site_value_here(g, x as usize, me, st))
        .fold(0.0f32, f32::max);
    v + st.expansion * next
}

fn site_value_here(g: &Hextrade, s: usize, me: usize, st: &Style) -> f32 {
    let inc = g.income(me);
    let mut weight = [1.0f32; N_RES];
    if st.scarcity != 0.0 {
        let mut supply = [0.0f32; N_RES];
        for h in 0..N_HEXES {
            supply[g.terrain[h] as usize] += chance(g.number[h]);
        }
        let avg = supply.iter().sum::<f32>() / N_RES as f32;
        weight = std::array::from_fn(|r| (avg / supply[r].max(0.05)).powf(st.scarcity));
    }
    let mut v = 0.0;
    let mut new = [false; N_RES];
    for &h in &topo().site_hexes[s] {
        let p = g.hex_chance(h as usize);
        v += p * weight[g.terrain[h as usize] as usize];
        let r = g.terrain[h as usize] as usize;
        if p > 0.0 && inc[r] == 0.0 && !new[r] {
            new[r] = true;
            v += st.variety;
        }
    }
    v
}

fn best_by(g: &Hextrade, score: impl Fn(Act) -> Option<f32>) -> Option<usize> {
    let mut best: Option<(usize, f32)> = None;
    for (i, &a) in g.acts.iter().enumerate() {
        if let Some(v) = score(a)
            && best.is_none_or(|(_, b)| v > b)
        {
            best = Some((i, v));
        }
    }
    best.map(|(i, _)| i)
}

fn setup_post(g: &Hextrade, st: &Style) -> usize {
    if st.naive_setup {
        return 0;
    }
    let me = g.to_play;
    best_by(g, |a| match a {
        Act::Post(s) => Some(site_value(g, s as usize, me, st)),
        _ => None,
    })
    .unwrap_or(0)
}

/// Value of extending a trail to site `v`: the best open site there (or one more trail away).
fn reach_value(g: &Hextrade, v: usize, me: usize, from: Option<usize>, st: &Style) -> f32 {
    let t = topo();
    let mut best = f32::MIN;
    if g.site_open(v) {
        best = site_value(g, v, me, st);
    }
    if g.site_owner[v] >= 0 && g.site_owner[v] != me as i8 {
        return best; // trails do not pass another seat's post
    }
    for &w in &t.site_neighbors[v] {
        let w = w as usize;
        if Some(w) != from && g.site_open(w) {
            best = best.max(site_value(g, w, me, st) - 0.08);
        }
    }
    best
}

fn setup_trail(g: &Hextrade, st: &Style) -> usize {
    let (me, s) = (g.to_play, g.setup_site as usize);
    best_by(g, |a| match a {
        Act::Trail(e) => {
            let [x, y] = topo().edge_sites[e as usize];
            let v = if x as usize == s { y } else { x } as usize;
            Some(reach_value(g, v, me, Some(s), st))
        }
        _ => None,
    })
    .unwrap_or(0)
}

fn pick_provisions(g: &Hextrade) -> usize {
    let me = g.to_play;
    let inc = g.income(me);
    // Lowest income first, leaning towards what posts and trails use.
    let mut score: [f32; N_RES] = std::array::from_fn(|r| inc[r] - 0.04 * (POST_COST[r] + TRAIL_COST[r]) as f32);
    let mut pick = [0usize; 2];
    for p in pick.iter_mut() {
        let r = (0..N_RES).min_by(|&a, &b| score[a].total_cmp(&score[b])).unwrap();
        *p = r;
        score[r] += 0.2;
    }
    pick.sort();
    let id = (0..N_PROVISIONS as u8).find(|&p| provisions(p) == (pick[0], pick[1])).unwrap();
    index(g, Act::Provisions(id)).unwrap_or(0)
}

/// What the bot is saving for: the cost of its cheapest worthwhile goal.
fn goal(g: &Hextrade, me: usize, st: &Style) -> Cost {
    let seat = &g.seats[me];
    let hand = &seat.hand;
    let mut options: Vec<(Cost, f32)> = Vec::new();
    if seat.posts < MAX_POSTS {
        if g.post_sites(me).next().is_some() {
            options.push((POST_COST, 1.3));
        } else if seat.trails < MAX_TRAILS && (0..N_EDGES).any(|e| g.trail_ok(e, me)) {
            options.push((TRAIL_COST, 0.9));
        }
    }
    if seat.workshops < MAX_WORKSHOPS && (0..N_HEXES).any(|h| g.workshop_ok(h, me)) {
        options.push((WORKSHOP_COST, 1.1));
    }
    for &c in g.face_up.iter().filter(|&&c| c != NO_CONTRACT) {
        let def = &contracts()[c as usize];
        options.push((def.cost, def.points as f32));
    }
    options
        .into_iter()
        .min_by(|a, b| {
            let ka = missing(hand, &a.0) as f32 - st.goal_weight * a.1;
            let kb = missing(hand, &b.0) as f32 - st.goal_weight * b.1;
            ka.total_cmp(&kb)
        })
        .map_or([0; N_RES], |o| o.0)
}

/// (need, spare): cards missing for the goal, and cards beyond it.
fn need_spare(hand: &Cost, goal: &Cost) -> (Cost, Cost) {
    let need = std::array::from_fn(|r| goal[r].saturating_sub(hand[r]));
    let spare = std::array::from_fn(|r| hand[r].saturating_sub(goal[r]));
    (need, spare)
}

fn argmax(v: &Cost) -> usize {
    (0..N_RES).max_by_key(|&r| (v[r], N_RES - r)).unwrap()
}

fn main_turn(g: &Hextrade, st: &Style) -> usize {
    let me = g.to_play;
    let end = g.acts.len() - 1; // EndTurn is always last
    // Posts first (best site), then contracts (most points), workshops, and trails when no site is in reach.
    let post = best_by(g, |a| match a {
        Act::Post(s) => Some(site_value(g, s as usize, me, st)),
        _ => None,
    });
    let contract = best_by(g, |a| match a {
        Act::Fulfil(k) => Some(contracts()[g.face_up[k as usize] as usize].points as f32),
        _ => None,
    });
    let first = if st.contracts_first { contract.or(post) } else { post.or(contract) };
    if let Some(i) = first {
        return i;
    }
    if let Some(i) = best_by(g, |a| match a {
        Act::Workshop(h) => {
            let h = h as usize;
            Some(chance(g.number[h]) + 0.05 * g.price[g.terrain[h] as usize] as f32)
        }
        _ => None,
    }) {
        return i;
    }
    let seat = &g.seats[me];
    if seat.posts < MAX_POSTS
        && g.post_sites(me).next().is_none()
        && let Some(i) = best_by(g, |a| match a {
            Act::Trail(e) => {
                let [x, y] = topo().edge_sites[e as usize];
                let reach = |v: u8| {
                    let v = v as usize;
                    let own = g.site_owner[v] == me as i8
                        || topo().site_edges[v].iter().any(|&f| g.edge_owner[f as usize] == me as i8);
                    if own { f32::MIN } else { reach_value(g, v, me, None, st) }
                };
                let v = reach(x).max(reach(y));
                (v > 0.0).then_some(v)
            }
            _ => None,
        })
    {
        return i;
    }

    // Work towards the goal: trade with the other seats, then the market.
    let hand = seat.hand;
    let target = goal(g, me, st);
    let (need, spare) = need_spare(&hand, &target);
    let short: u8 = need.iter().sum();
    if short == 0 {
        return end;
    }
    let want = argmax(&need);
    let give = argmax(&spare);
    // Propose only when close: 1:1 first, then 2:1 if that fell through and the spare allows.
    let ratio = match g.proposals {
        0 if short <= st.propose_short && spare[give] >= 1 => Some((1, 1)),
        1 if short < st.propose_short && spare[give] >= 2 => Some((2, 1)),
        _ => None,
    };
    if let Some(ratio) = ratio.filter(|_| !st.no_trades) {
        let o = (0..N_OFFERS as u8).find(|&o| {
            let x = offer(o);
            (x.give, x.get, (x.give_n, x.get_n)) == (give, want, ratio)
        });
        if let Some(i) = o.and_then(|o| index(g, Act::Propose(o))) {
            return i;
        }
    }
    let total: u8 = hand.iter().sum();
    if short <= st.market_short || total >= st.market_hand {
        let price = g.price[want];
        let pay = (0..N_RES).filter(|&r| r != want && spare[r] >= price).max_by_key(|&r| (spare[r], N_RES - r));
        if let Some(i) = pay.and_then(|p| index(g, Act::Market { buy: want as u8, pay: p as u8 })) {
            return i;
        }
    }
    end
}

fn answer(g: &Hextrade, st: &Style) -> usize {
    let me = g.to_play;
    let x = offer(g.offer); // the bot would receive x.give and pay x.get
    let refuse = index(g, Act::Refuse).unwrap_or(0);
    if st.no_trades || g.seats[g.cur].points + st.refuse_near >= TARGET {
        return refuse;
    }
    let (need, spare) = need_spare(&g.seats[me].hand, &goal(g, me, st));
    let pays_with_spare = spare[x.get] >= x.get_n;
    let hand = &g.seats[me].hand;
    // Useful: a card it needs, more cards than it pays, or a kind it lacks for a card it has plenty of.
    let useful = need[x.give] > 0 || x.give_n > x.get_n || (hand[x.give] == 0 && spare[x.get] > x.get_n);
    if pays_with_spare && useful { index(g, Act::Accept).unwrap_or(refuse) } else { refuse }
}

fn choose_partner(g: &Hextrade) -> usize {
    best_by(g, |a| match a {
        Act::TradeWith(s) => Some(-(g.seats[s as usize].points as f32)),
        _ => None,
    })
    .unwrap_or(g.acts.len() - 1)
}

/// Quick tables in Rust while tuning: `cargo test --release -p aa-hextrade balance_table -- --ignored --nocapture`.
#[cfg(test)]
mod balance {
    use super::*;
    use aa_sim::Rng;

    /// Plays one game; `bots[s]` says whether seat s is the bot (else random). Returns the game; counts
    /// the decisions by kind into `kinds`.
    pub fn play(seed: u64, n: usize, bots: &[bool], rng: &mut Rng, kinds: &mut [u64; 12]) -> Hextrade {
        let mut g = Hextrade::new(seed, n);
        while !g.is_over() {
            let a = if bots[g.to_play] { choose(&g) } else { rng.below(g.acts.len() as u32) as usize };
            kinds[crate::encode::action_preview(&g, g.acts[a]).0] += 1;
            g.apply(a);
        }
        g
    }

    fn score(g: &Hextrade, s: usize) -> f64 {
        if g.winners.contains(&s) { 1.0 / g.winners.len() as f64 } else { 0.0 }
    }

    #[test]
    #[ignore]
    fn balance_table() {
        let games: u64 = std::env::var("HEXTRADE_GAMES").ok().and_then(|v| v.parse().ok()).unwrap_or(2000);
        let mut rng = Rng::new(1);
        for n in [3usize, 4] {
            // The bot in one seat (rotating) against random players.
            let (mut sc, mut cap, mut dec, mut rounds) = (0.0, 0, 0u64, 0u64);
            for seed in 0..games {
                let seat = seed as usize % n;
                let bots: Vec<bool> = (0..n).map(|s| s == seat).collect();
                let g = play(seed, n, &bots, &mut rng, &mut [0; 12]);
                sc += score(&g, seat);
                cap += (g.seats[..n].iter().all(|s| s.points < TARGET)) as u32;
                dec += g.decisions as u64;
                rounds += g.round as u64;
            }
            println!(
                "{n} seats, bot vs random: bot score {:.3} (fair {:.3}), capped {:.1}%, {:.0} decisions, {:.1} rounds",
                sc / games as f64,
                1.0 / n as f64,
                100.0 * cap as f64 / games as f64,
                dec as f64 / games as f64,
                rounds as f64 / games as f64
            );
            // The bot in every seat.
            let (mut per, mut cap, mut dec, mut rounds, mut trades, mut contracts) =
                (vec![0.0; n], 0, 0u64, 0u64, 0u64, 0u64);
            let (mut pts, mut posts, mut shops, mut produced) = (0u64, 0u64, 0u64, 0u64);
            let mut kinds = [0u64; 12];
            for seed in 0..games {
                let g = play(seed, n, &vec![true; n], &mut rng, &mut kinds);
                for s in 0..n {
                    per[s] += score(&g, s);
                    trades += g.seats[s].trades as u64;
                    contracts += g.seats[s].contracts as u64;
                    pts += g.seats[s].points as u64;
                    posts += g.seats[s].posts as u64;
                    shops += g.seats[s].workshops as u64;
                    produced += g.seats[s].produced as u64;
                }
                cap += (g.seats[..n].iter().all(|s| s.points < TARGET)) as u32;
                dec += g.decisions as u64;
                rounds += g.round as u64;
            }
            let per: Vec<String> = per.iter().map(|x| format!("{:.3}", x / games as f64)).collect();
            println!(
                "{n} seats, bot vs bot: per seat {per:?}, capped {:.1}%, {:.0} decisions, {:.1} rounds, \
                 {:.1} trades/seat, {:.1} contracts/seat, {:.1} points/seat",
                100.0 * cap as f64 / games as f64,
                dec as f64 / games as f64,
                rounds as f64 / games as f64,
                trades as f64 / (games * n as u64) as f64 / 2.0,
                contracts as f64 / (games * n as u64) as f64,
                pts as f64 / (games * n as u64) as f64,
            );
            let per = |x: u64| x as f64 / (games * n as u64) as f64;
            let kinds: Vec<String> = crate::schema::ACTION_TYPE_NAMES
                .iter()
                .zip(kinds)
                .map(|(k, c)| format!("{k} {:.1}", c as f64 / games as f64))
                .collect();
            println!(
                "    posts {:.2}, workshops {:.2}, produced {:.1} per seat; decisions per game: {}",
                per(posts),
                per(shops),
                per(produced),
                kinds.join(", ")
            );
            // Random everywhere.
            let (mut cap, mut dec) = (0, 0u64);
            for seed in 0..games {
                let g = play(seed, n, &vec![false; n], &mut rng, &mut [0; 12]);
                cap += (g.seats[..n].iter().all(|s| s.points < TARGET)) as u32;
                dec += g.decisions as u64;
            }
            println!(
                "{n} seats, random vs random: capped {:.1}%, {:.0} decisions",
                100.0 * cap as f64 / games as f64,
                dec as f64 / games as f64
            );
        }
    }
}

/// Is there room above the bot? Variants of its style, each in one seat (rotating) against reference
/// bots: `cargo test -p aa-hextrade room_above -- --ignored --nocapture`.
#[cfg(test)]
mod room {
    use super::*;

    fn one_seat(st: &Style, n: usize, games: u64) -> (f64, f64) {
        let mut sc = 0.0;
        for seed in 0..games {
            let seat = seed as usize % n;
            let mut g = Hextrade::new(seed + 50_000, n);
            while !g.is_over() {
                let a = if g.to_play == seat { choose_with(&g, st) } else { choose(&g) };
                g.apply(a);
            }
            if g.winners.contains(&seat) {
                sc += 1.0 / g.winners.len() as f64;
            }
        }
        let p = sc / games as f64;
        (p, (p * (1.0 - p) / games as f64).sqrt())
    }

    #[test]
    #[ignore]
    fn room_above() {
        let games: u64 = std::env::var("HEXTRADE_GAMES").ok().and_then(|v| v.parse().ok()).unwrap_or(4000);
        let r = Style::REFERENCE;
        let variants = [
            ("reference", r),
            ("contracts first", Style { contracts_first: true, ..r }),
            ("goal weight 0.4", Style { goal_weight: 0.4, ..r }),
            ("goal weight 1.6", Style { goal_weight: 1.6, ..r }),
            ("propose when 3 short", Style { propose_short: 3, ..r }),
            ("propose when 1 short", Style { propose_short: 1, ..r }),
            ("market when 1 short", Style { market_short: 1, market_hand: 12, ..r }),
            ("market when 3 short", Style { market_short: 3, market_hand: 8, ..r }),
            ("refuse within 4", Style { refuse_near: 4, ..r }),
            ("variety 0.15", Style { variety: 0.15, ..r }),
            ("variety 0", Style { variety: 0.0, ..r }),
            ("scarcity 0.5", Style { scarcity: 0.5, ..r }),
            ("scarcity 1", Style { scarcity: 1.0, ..r }),
            ("expansion 0.2", Style { expansion: 0.2, ..r }),
            ("expansion 0.5", Style { expansion: 0.5, ..r }),
            ("worse: no trades", Style { no_trades: true, ..r }),
            ("worse: no market", Style { market_short: 0, market_hand: 99, ..r }),
            ("worse: naive setup", Style { naive_setup: true, ..r }),
        ];
        let only: Option<String> = std::env::var("HEXTRADE_ONLY").ok();
        for (name, st) in variants.iter().filter(|(n, _)| only.as_ref().is_none_or(|o| n.contains(o.as_str()))) {
            let (p3, e3) = one_seat(st, 3, games);
            let (p4, e4) = one_seat(st, 4, games);
            println!("{name:24} 3 seats {p3:.3} +- {e3:.3} (fair 0.333)   4 seats {p4:.3} +- {e4:.3} (fair 0.250)");
        }
    }
}
