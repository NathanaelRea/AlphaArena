//! Frames (protocol section 3), always from the acting seat's perspective: seats are written in turn
//! order starting with the acting seat (so a seat entity's index is its `rel`), ownership of board
//! pieces is relative to the acting seat, and other seats' cards appear only in the privileged seat
//! fields. The acting seat's own cards are the `held` field of the `resource` entities.

use aa_sim::Frame;

use crate::board::*;
use crate::game::*;
use crate::schema::*;

fn b(x: bool) -> f32 {
    x as i32 as f32
}

/// (owner category, owner seat ref) of a piece owned by `o` (-1 = nobody), seen from `me`.
fn owner(g: &Hextrade, me: usize, o: i8) -> (f32, f32) {
    if o < 0 {
        (0.0, -1.0)
    } else {
        let r = g.rel(me, o as usize) as f32;
        (1.0 + r, r)
    }
}

/// Action fields: points, cards paid, cards gained, income gained.
pub fn action_preview(g: &Hextrade, act: Act) -> (usize, i32, [i32; N_SLOTS], [f32; N_ACTION_FIELDS]) {
    let me = g.to_play;
    let setup = g.in_setup();
    let card_count = |c: &Cost| c.iter().sum::<u8>() as f32;
    match act {
        Act::Post(s) => {
            let paid = if setup { 0.0 } else { card_count(&POST_COST) };
            (at::POST, 0, [s as i32, -1], [1.0, paid, 0.0, g.site_production(s as usize)])
        }
        Act::Trail(e) => {
            let paid = if setup { 0.0 } else { card_count(&TRAIL_COST) };
            (at::TRAIL, 0, [e as i32, -1], [0.0, paid, 0.0, 0.0])
        }
        Act::Workshop(h) => {
            (at::WORKSHOP, 0, [h as i32, -1], [1.0, card_count(&WORKSHOP_COST), 0.0, g.hex_chance(h as usize)])
        }
        Act::Fulfil(k) => {
            let c = &contracts()[g.face_up[k as usize] as usize];
            // Contract entities are the non-empty face-up slots, in slot order.
            let idx = g.face_up[..k as usize].iter().filter(|&&c| c != NO_CONTRACT).count();
            (at::FULFIL, 0, [idx as i32, -1], [c.points as f32, card_count(&c.cost), 0.0, 0.0])
        }
        Act::Market { buy, pay } => {
            (at::MARKET, 0, [buy as i32, pay as i32], [0.0, g.price[buy as usize] as f32, 1.0, 0.0])
        }
        Act::Propose(o) => {
            let x = offer(o);
            (at::PROPOSE, o as i32, [-1, -1], [0.0, x.give_n as f32, x.get_n as f32, 0.0])
        }
        Act::Accept => {
            let x = offer(g.offer);
            (at::ACCEPT, 0, [0, -1], [0.0, x.get_n as f32, x.give_n as f32, 0.0])
        }
        Act::Refuse => (at::REFUSE, 0, [0, -1], [0.0; 4]),
        Act::TradeWith(s) => {
            let x = offer(g.offer);
            (at::TRADE_WITH, 0, [g.rel(me, s as usize) as i32, -1], [0.0, x.give_n as f32, x.get_n as f32, 0.0])
        }
        Act::Cancel => (at::CANCEL, 0, [-1, -1], [0.0; 4]),
        Act::Provisions(p) => (at::PROVISIONS, p as i32, [-1, -1], [0.0, 0.0, 2.0, 0.0]),
        Act::EndTurn => (at::END_TURN, 0, [-1, -1], [0.0; 4]),
    }
}

/// Writes the frame of the current decision point (`aa_sim` never calls it for a finished game).
pub fn encode(g: &Hextrade, f: &mut Frame) {
    let t = topo();
    let me = g.to_play;
    let n = g.n;
    let answering = matches!(g.phase, Phase::Answer | Phase::Choose);

    let phase = match g.phase {
        Phase::SetupPost => 0,
        Phase::SetupTrail => 1,
        Phase::Provisions => 2,
        Phase::Main => 3,
        Phase::Answer => 4,
        Phase::Choose => 5,
        Phase::Over => unreachable!("finished games have empty frames"),
    };
    let storm = g.roll.0 != 0 && g.roll.0 == g.roll.1;
    f.entity(
        T_GAME,
        0,
        &[
            phase as f32,
            g.round as f32,
            MAX_ROUNDS.saturating_sub(g.round.max(1)) as f32,
            n as f32,
            TARGET as f32,
            if g.phase == Phase::Main || answering { (MAX_PROPOSALS - g.proposals) as f32 } else { 0.0 },
            g.roll.0 as f32,
            g.roll.1 as f32,
            b(storm),
            g.flood as f32,
            g.deck.len() as f32,
        ],
    );

    for rel in 0..n {
        let s = g.seat_after(me, rel);
        let st = &g.seats[s];
        let answer = if answering { g.answers[s] } else { ANSWER_NONE };
        let income: f32 = g.income(s).iter().sum();
        f.entity(
            T_SEAT,
            0,
            &[
                rel as f32,
                st.points as f32,
                st.cards() as f32,
                st.posts as f32,
                st.workshops as f32,
                st.trails as f32,
                st.contracts as f32,
                st.trades as f32,
                st.market_buys as f32,
                b(s == g.cur),
                answer as f32,
                income,
                TARGET.saturating_sub(st.points) as f32,
                st.hand[REED] as f32,
                st.hand[SALT] as f32,
                st.hand[COPPER] as f32,
                st.hand[SILK] as f32,
            ],
        );
    }

    let my_income = g.income(me);
    let mut supply = [0.0f32; N_RES];
    let mut flooded = [0u8; N_RES];
    for h in 0..N_HEXES {
        let r = g.terrain[h] as usize;
        let k =
            t.hex_sites[h].iter().filter(|&&v| g.site_owner[v as usize] >= 0).count() + (g.workshop[h] >= 0) as usize;
        supply[r] += g.hex_chance(h) * k as f32;
        flooded[r] += (g.number[h] == g.flood) as u8;
    }
    let mut demand = [0u8; N_RES];
    for &c in g.face_up.iter().filter(|&&c| c != NO_CONTRACT) {
        for (d, x) in demand.iter_mut().zip(contracts()[c as usize].cost) {
            *d += x;
        }
    }
    for r in 0..N_RES {
        f.entity(
            T_RESOURCE,
            r as i32,
            &[
                g.seats[me].hand[r] as f32,
                g.price[r] as f32,
                my_income[r],
                supply[r],
                flooded[r] as f32,
                demand[r] as f32,
            ],
        );
    }

    for h in 0..N_HEXES {
        let (w, ws) = owner(g, me, g.workshop[h]);
        let (row, col) = t.hex_rc[h];
        let mine = t.hex_sites[h].iter().filter(|&&v| g.site_owner[v as usize] == me as i8).count();
        let all = t.hex_sites[h].iter().filter(|&&v| g.site_owner[v as usize] >= 0).count();
        f.entity(
            T_HEX,
            g.terrain[h] as i32,
            &[
                g.number[h] as f32,
                g.hex_chance(h),
                b(g.number[h] == g.flood),
                w,
                ws,
                row as f32,
                col as f32,
                mine as f32,
                (all - mine) as f32,
                b(g.workshop_ok(h, me)),
            ],
        );
    }

    for s in 0..N_SITES {
        let hx = &t.site_hexes[s];
        let hex = |k: usize| hx.get(k).map_or(-1.0, |&h| h as f32);
        let (o, os) = owner(g, me, g.site_owner[s]);
        let open = g.site_open(s);
        let reachable = open
            && (g.phase == Phase::SetupPost || t.site_edges[s].iter().any(|&e| g.edge_owner[e as usize] == me as i8));
        f.entity(T_SITE, 0, &[hex(0), hex(1), hex(2), o, os, b(open), b(reachable), g.site_production(s)]);
    }

    for e in 0..N_EDGES {
        let [a, c] = t.edge_sites[e];
        let (o, os) = owner(g, me, g.edge_owner[e]);
        let buildable = match g.phase {
            Phase::SetupTrail => g.edge_owner[e] < 0 && (a == g.setup_site || c == g.setup_site),
            Phase::SetupPost | Phase::Provisions => false,
            _ => g.trail_ok(e, me),
        };
        f.entity(T_EDGE, 0, &[a as f32, c as f32, o, os, b(buildable)]);
    }

    let hand = g.seats[me].hand;
    for &c in g.face_up.iter().filter(|&&c| c != NO_CONTRACT) {
        let def = &contracts()[c as usize];
        let k = def.cost;
        f.entity(
            T_CONTRACT,
            c as i32,
            &[k[0] as f32, k[1] as f32, k[2] as f32, k[3] as f32, def.points as f32, missing(&hand, &k) as f32],
        );
    }

    if answering {
        let x = offer(g.offer);
        let accepted = g.answers.iter().filter(|&&a| a == ANSWER_ACCEPTED).count();
        f.entity(
            T_PROPOSAL,
            g.offer as i32,
            &[
                x.give as f32,
                x.give_n as f32,
                x.get as f32,
                x.get_n as f32,
                g.rel(me, g.cur) as f32,
                accepted as f32,
                b(me == g.cur),
            ],
        );
    }

    for &a in &g.acts {
        let (ty, id, slots, fields) = action_preview(g, a);
        f.action(ty, id, &slots, &fields);
    }
}

#[cfg(test)]
mod tests {
    use aa_sim::Frame;

    use super::*;
    use crate::Hextrade;
    use crate::bot;
    use crate::game::tests::after_setup;

    /// The non-privileged contents of a frame: everything the policy sees.
    fn public_view(f: &Frame) -> Vec<Vec<u32>> {
        let spec = f.spec();
        let mut out = Vec::new();
        for (t, et) in spec.entity_types.iter().enumerate() {
            out.push(f.ids(t).iter().map(|&x| x as u32).collect());
            for k in 0..f.count(t) {
                let row = f.row(t, k);
                out.push(
                    et.fields.iter().zip(row).filter(|(fs, _)| !fs.privileged).map(|(_, x)| x.to_bits()).collect(),
                );
            }
        }
        for a in 0..f.n_actions() {
            let mut v = vec![f.action_type(a) as u32, f.action_id(a) as u32];
            v.extend(f.action_slots(a).iter().map(|&x| x as u32));
            v.extend(f.action_fields(a).iter().map(|x| x.to_bits()));
            out.push(v);
        }
        out
    }

    fn frame(g: &Hextrade) -> Frame {
        let mut f = Frame::new(aa_sim::spec::<Hextrade>());
        f.set_to_play(g.to_play);
        encode(g, &mut f);
        f
    }

    /// Changing what another seat holds (same total) never changes what the acting seat's policy sees;
    /// changing the acting seat's own cards does.
    #[test]
    fn other_seats_cards_are_hidden_from_the_policy() {
        let mut checked = 0;
        for seed in 0..40u64 {
            let mut g = Hextrade::new(seed, 3 + (seed % 2) as usize);
            let mut r = aa_sim::Rng::new(seed);
            while !g.is_over() {
                let me = g.to_play;
                let base = public_view(&frame(&g));
                for other in (0..g.n).filter(|&s| s != me) {
                    let mut h = g.clone();
                    let hand = &mut h.seats[other].hand;
                    hand.rotate_left(1 + (seed as usize % 3));
                    if *hand == g.seats[other].hand {
                        continue;
                    }
                    assert_eq!(public_view(&frame(&h)), base, "seed {seed}: seat {other}'s cards leak to seat {me}");
                    checked += 1;
                }
                let mut h = g.clone();
                h.seats[me].hand[0] += 1;
                assert_ne!(public_view(&frame(&h)), base, "the acting seat must see its own cards");
                let a = if r.below(2) == 0 { bot::choose(&g) } else { r.below(g.acts.len() as u32) as usize };
                g.apply(a);
            }
        }
        assert!(checked > 1000);
    }

    /// Construct twins by playing different secret choices, independently of the sampler.
    /// Seat zero sees the same history, including the other players' answers to its offer.
    #[test]
    fn hidden_provisions_contract_order_and_future_rolls_do_not_influence_search() {
        use crate::game::tests::find;
        use aa_sim::Rng;

        for n in [3, 4] {
            let mut a = after_setup(31, n, 0);
            let mut b = Hextrade::new(31, n);
            while b.in_setup() {
                let action =
                    if b.phase == Phase::Provisions && b.to_play != 0 { find(&b, Act::Provisions(1)) } else { 0 };
                b.apply(action);
            }
            assert_ne!(a.seats[1].hand, b.seats[1].hand);
            b.deck.reverse();
            b.dice = Rng::new(875);
            for phase in [Phase::Main, Phase::Choose] {
                assert_eq!((a.phase, b.phase), (phase, phase));
                assert_eq!((a.to_play, b.to_play), (0, 0));
                assert_ne!(a.state_key(), b.state_key());
                assert_eq!(public_view(&frame(&a)), public_view(&frame(&b)));
                assert_eq!(bot::choose(&a), bot::choose(&b));
                assert_eq!(a.observation_key(), b.observation_key());
                for seed in 0..12 {
                    let x = a.redeal(&mut Rng::new(seed)).unwrap();
                    let y = b.redeal(&mut Rng::new(seed)).unwrap();
                    assert_eq!(x.state_key(), y.state_key());
                    assert_eq!(public_view(&frame(&x)), public_view(&frame(&a)));
                    if phase == Phase::Choose {
                        let trade = offer(x.offer);
                        for seat in &x.seats[1..n] {
                            assert!(seat.hand[trade.get] >= trade.get_n);
                        }
                    }
                }
                if phase == Phase::Main {
                    for g in [&mut a, &mut b] {
                        // Ask for two reed. Both secret choices include at least one extra reed.
                        g.apply(find(g, Act::Propose(27)));
                        while g.phase == Phase::Answer {
                            g.apply(find(g, Act::Accept));
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn ownership_is_relative_to_the_acting_seat() {
        let g = after_setup(31, 4, 0);
        let f = frame(&g);
        let me = g.to_play;
        let nf = aa_sim::spec::<Hextrade>().entity_types[T_SITE].n_fields();
        assert_eq!(f.count(T_SITE), N_SITES);
        for s in 0..N_SITES {
            let row = &f.fields(T_SITE)[s * nf..(s + 1) * nf];
            match g.site_owner[s] {
                -1 => assert_eq!((row[3], row[4]), (0.0, -1.0)),
                o => {
                    let rel = (o as usize + 4 - me) % 4;
                    assert_eq!((row[3], row[4]), (1.0 + rel as f32, rel as f32));
                }
            }
        }
        // Seat entities run in turn order from the acting seat.
        let sf = aa_sim::spec::<Hextrade>().entity_types[T_SEAT].n_fields();
        for rel in 0..4 {
            let row = &f.fields(T_SEAT)[rel * sf..(rel + 1) * sf];
            let s = (me + rel) % 4;
            assert_eq!(row[0], rel as f32);
            assert_eq!(row[1], g.seats[s].points as f32);
            assert_eq!(&row[13..17], &g.seats[s].hand.map(|x| x as f32));
        }
    }
}
