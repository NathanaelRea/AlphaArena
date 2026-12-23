//! Frames (protocol section 3): one walk over the game state writes the frame of the current decision
//! point into an `aa_sim::Frame`, which the crate turns into buffer rows, binary and JSON frames.
//!
//! Hidden information: a card the player has not seen (face down in the tableau, or in the stock before
//! the waste is first turned over) goes out with the id `hidden`, suit and colour `unknown`, rank 0 and
//! no identity-based hints. Its position and positional hints are shown. Its true suit and rank are in
//! the privileged fields. Cards go out in pile order, so the entity order says nothing either.

use aa_sim::Frame;

use crate::access;
use crate::game::*;
use crate::schema::*;

fn b(x: bool) -> f32 {
    x as i32 as f32
}

fn location(p: u8) -> f32 {
    match p {
        STOCK => 0.0,
        WASTE => 1.0,
        p if is_foundation(p) => 2.0,
        _ => 3.0,
    }
}

/// Draws until the stock card at `depth` (0 = top) of `n` is the top of the waste, or -1 if a draw of
/// `k` cards turns it over under others.
pub fn draws_to_top(depth: usize, n: usize, k: usize) -> f32 {
    let g = depth / k;
    if depth == (g * k + k - 1).min(n - 1) { (g + 1) as f32 } else { -1.0 }
}

/// Writes the frame of the current decision point (`aa_sim` never calls it for a finished game).
pub fn encode(g: &Solitaire, f: &mut Frame) {
    let next_pass = access::next_pass(g);
    let if_played = access::top_if_played(g);
    let before = access::useful(g, g.seen);
    let face_down = g.face_down();
    let unseen_stock = g.unseen_stock();
    let mut t = [0.0f32; tf::N];
    t[tf::DRAW] = (g.draw - 1) as f32;
    t[tf::DECISIONS] = g.decisions as f32;
    t[tf::IDLE] = g.idle as f32;
    t[tf::PASSES] = g.passes as f32;
    t[tf::PASS_PROGRESS] = b(g.pass_progress);
    t[tf::LAST_PASS_PROGRESS] = b(g.last_pass_progress);
    t[tf::FOUNDATION_CARDS] = g.foundation_cards() as f32;
    t[tf::FACE_DOWN] = face_down as f32;
    t[tf::UNSEEN] = (face_down as usize + unseen_stock) as f32;
    t[tf::MAX_FOUND] = g.max_found as f32;
    f.entity(T_TABLE, 0, &t);

    for p in 0..N_PILES as u8 {
        let n = g.pile_len(p);
        let (down, unknown, top) = match p {
            STOCK => (n, unseen_stock, 0),
            WASTE => (0, 0, g.waste.top().map_or(0, rank)),
            p if is_foundation(p) => (0, 0, n as u8),
            p => {
                let d = g.down[(p - TABLEAU) as usize] as usize;
                (d, d, g.tab[(p - TABLEAU) as usize].top().map_or(0, rank))
            }
        };
        f.entity(T_PILE, p as i32, &[location(p), n as f32, down as f32, unknown as f32, top as f32]);
    }

    let mut movable = 0u64;
    for a in &g.actions {
        if let Kind::Move { from, index, .. } = a.kind {
            movable |= bit(g.pile_card(from, index as usize));
        }
    }
    for p in 0..N_PILES as u8 {
        let n = g.pile_len(p);
        for i in 0..n {
            let c = g.pile_card(p, i);
            let depth = n - 1 - i;
            let known = g.seen & bit(c) != 0;
            let to_top = match p {
                STOCK => draws_to_top(depth, n, g.draw as usize),
                WASTE if depth == 0 => 0.0,
                _ => -1.0,
            };
            let mut v = [0.0f32; cf::N];
            v[cf::LOCATION] = location(p);
            v[cf::PILE] = p as f32;
            v[cf::DEPTH] = depth as f32;
            v[cf::FACE_UP] = b(g.face_up(p, i));
            v[cf::KNOWN] = b(known);
            v[cf::DRAWS_TO_TOP] = to_top;
            v[cf::TRUE_SUIT] = suit(c) as f32;
            v[cf::TRUE_RANK] = rank(c) as f32;
            let id = if known {
                v[cf::SUIT] = suit(c) as f32;
                v[cf::COLOUR] = b(is_red(c));
                v[cf::RANK] = rank(c) as f32;
                v[cf::MOVABLE] = b(movable & bit(c) != 0);
                v[cf::FOUNDATION_NEXT] = b(!is_foundation(p) && g.found[suit(c) as usize] + 1 == rank(c));
                c as i32
            } else {
                v[cf::SUIT] = UNKNOWN_SUIT;
                v[cf::COLOUR] = UNKNOWN_COLOUR;
                HIDDEN as i32
            };
            v[cf::NEXT_PASS_TOP] = b(next_pass & bit(c) != 0);
            v[cf::TOP_IF_PLAYED] = b(if_played & bit(c) != 0);
            f.entity(T_CARD, id, &v);
        }
    }

    let off = g.pile_offsets();
    for (index, a) in g.actions.iter().enumerate() {
        let mut extended = [0.0; N_ACTION_FIELDS_ACCESS];
        // Evaluate the new position with the player's knowledge before the action.
        let after = access::useful(&g.after(a.kind), g.seen);
        let moved = match a.kind {
            Kind::Move { from: WASTE, index, .. } => bit(g.waste.get(index as usize)),
            _ => 0,
        };
        extended[..N_ACTION_FIELDS].copy_from_slice(&a.fields);
        extended[af::ACCESS_PLAYABLE] = after.count_ones() as f32;
        extended[af::ACCESS_GAIN] = (after & !before).count_ones() as f32;
        extended[af::ACCESS_LOSS] = (before & !after & !moved).count_ones() as f32;
        extended[af::REPEATS] = g.repeats(index) as f32;
        let fields = &extended;
        match a.kind {
            Kind::Draw => f.action(at::DRAW, 0, &[], fields),
            Kind::Recycle => f.action(at::RECYCLE, 0, &[], fields),
            Kind::Move { from, index, to } => {
                f.action(at::MOVE, 0, &[(off[from as usize] + index as usize) as i32, to as i32], fields)
            }
        }
    }
}

#[cfg(test)]
mod tests {

    use super::*;
    use crate::game::tests::{find, layout};
    use aa_sim::Rng;

    fn frame(g: &Solitaire) -> Frame {
        let mut f = Frame::new(aa_sim::spec::<Solitaire>());
        encode(g, &mut f);
        f.check(1).unwrap();
        f.validate().unwrap();
        f
    }

    /// The frame with the privileged columns blanked: what the policy sees.
    fn public(f: &Frame) -> (Vec<i32>, Vec<f32>, Vec<f32>, Vec<f32>) {
        let mut cards = f.fields(T_CARD).to_vec();
        for row in cards.chunks_mut(f.spec().entity_types[T_CARD].n_fields()) {
            row[cf::TRUE_SUIT] = 0.0;
            row[cf::TRUE_RANK] = 0.0;
        }
        let actions: Vec<f32> = (0..f.n_actions())
            .flat_map(|a| {
                let mut v: Vec<f32> = f.action_slots(a).iter().map(|&x| x as f32).collect();
                v.push(f.action_type(a) as f32);
                v.extend_from_slice(f.action_fields(a));
                v
            })
            .collect();
        let mut rest = f.fields(T_TABLE).to_vec();
        rest.extend_from_slice(f.fields(T_PILE));
        (f.ids(T_CARD).to_vec(), cards, rest, actions)
    }

    /// The same game with the cards the player has not seen dealt differently.
    fn shuffle_hidden(g: &Solitaire, r: &mut Rng) -> Solitaire {
        let mut slots: Vec<(u8, usize)> = Vec::new();
        for p in 0..N_PILES as u8 {
            for i in 0..g.pile_len(p) {
                if g.seen & bit(g.pile_card(p, i)) == 0 {
                    slots.push((p, i));
                }
            }
        }
        let mut hidden: Vec<u8> = slots.iter().map(|&(p, i)| g.pile_card(p, i)).collect();
        r.shuffle(&mut hidden);
        let mut h = g.clone();
        for (&(p, i), &c) in slots.iter().zip(&hidden) {
            match p {
                STOCK => {
                    let mut s = h.stock.as_slice().to_vec();
                    s[i] = c;
                    h.stock = Stack::from_slice(&s);
                }
                p => {
                    let j = (p - TABLEAU) as usize;
                    let mut s = h.tab[j].as_slice().to_vec();
                    s[i] = c;
                    h.tab[j] = Stack::from_slice(&s);
                }
            }
        }
        h.refresh_actions();
        h
    }

    #[test]
    fn memory_proofs_and_search_keys_ignore_unseen_cards() {
        use crate::plan::{heuristic, observation_key, proven_lost, redeal, state_key};
        let mut rng = Rng::new(44);
        for draw in 1..=3 {
            let mut g = Solitaire::start(19, draw).with_memory(true).with_dead_position_detection(true);
            for step in 0..60 {
                if g.is_over() {
                    break;
                }
                let twin = shuffle_hidden(&g, &mut rng);
                assert_eq!(public(&frame(&g)), public(&frame(&twin)));
                assert_eq!(observation_key(&g), observation_key(&twin));
                assert_eq!(heuristic(&g), heuristic(&twin));
                assert_eq!(proven_lost(&g), proven_lost(&twin));
                let a = crate::bot::choose(&g);
                assert_eq!(a, crate::bot::choose(&twin));
                let sample = |deal| state_key(&redeal(deal, Some(&mut Rng::new(step))));
                assert_eq!(sample(&g), sample(&twin));
                g.apply(a);
            }
        }
    }

    #[test]
    fn unseen_cards_never_leak() {
        let mut r = Rng::new(11);
        let mut checked = 0;
        for seed in 0..60 {
            let mut g = Solitaire::start(seed, 1 + 2 * (seed % 2) as u8);
            while !g.is_over() {
                let f = frame(&g);
                let h = shuffle_hidden(&g, &mut r);
                let fh = frame(&h);
                assert_eq!(public(&f), public(&fh), "seed {seed}: the frame depends on unseen cards");
                if g.stock.len() + g.face_down() as usize > 4 {
                    // The hidden cards differ, and the privileged fields say so.
                    let tr = |f: &Frame| {
                        f.fields(T_CARD).chunks(cf::N).map(|x| (x[cf::TRUE_SUIT], x[cf::TRUE_RANK])).collect::<Vec<_>>()
                    };
                    if g.stock.as_slice() != h.stock.as_slice() || g.tab != h.tab {
                        assert_ne!(tr(&f), tr(&fh));
                    }
                }
                // And every unseen card looks the same.
                for (k, &id) in f.ids(T_CARD).iter().enumerate() {
                    let row = f.row(T_CARD, k);
                    if row[cf::KNOWN] == 0.0 {
                        assert_eq!(id, HIDDEN as i32);
                        assert_eq!(
                            (row[cf::FACE_UP], row[cf::SUIT], row[cf::COLOUR], row[cf::RANK], row[cf::MOVABLE]),
                            (0.0, UNKNOWN_SUIT, UNKNOWN_COLOUR, 0.0, 0.0)
                        );
                        assert_eq!(row[cf::FOUNDATION_NEXT], 0.0);
                    }
                }
                checked += 1;
                let k = r.below(g.actions.len() as u32) as usize;
                g.apply(k);
            }
        }
        assert!(checked > 1000, "{checked}");
    }

    #[test]
    fn slots_point_at_the_moved_card_and_the_destination_pile() {
        let g = layout(1, "AS 2S", "4H", [0; 4], ["2C | 9S 8H", "10D", "5C", "", "", "", "KC"]);
        let f = frame(&g);
        let a = find(&g, "move 9S (+1 on it) from tableau 1 to tableau 2");
        let s = f.action_slots(a);
        assert_eq!(f.ids(T_CARD)[s[0] as usize], parse("9S") as i32);
        assert_eq!(f.ids(T_PILE)[s[1] as usize], (TABLEAU + 1) as i32);
        let a = find(&g, "move 4H from waste to tableau 3");
        assert_eq!(f.ids(T_CARD)[f.action_slots(a)[0] as usize], parse("4H") as i32);
        assert_eq!(f.action_type(0), at::DRAW);
        // Pile counts and the deal shape.
        assert_eq!(f.count(T_PILE), N_PILES);
        assert_eq!(f.count(T_CARD), 9);
        let stock_row = f.row(T_PILE, STOCK as usize);
        assert_eq!((stock_row[pf::COUNT], stock_row[pf::FACE_DOWN], stock_row[pf::UNKNOWN]), (2.0, 2.0, 2.0));
        // Unseen stock cards: hidden ids, positions shown.
        assert_eq!(&f.ids(T_CARD)[..2], &[HIDDEN as i32, HIDDEN as i32]);
        assert_eq!(f.row(T_CARD, 1)[cf::DRAWS_TO_TOP], 1.0);
        let movable: Vec<i32> =
            (0..f.count(T_CARD)).filter(|&k| f.row(T_CARD, k)[cf::MOVABLE] == 1.0).map(|k| f.ids(T_CARD)[k]).collect();
        assert_eq!(movable, [parse("4H") as i32, parse("9S") as i32]);
    }

    #[test]
    fn draws_to_top_follows_the_draw_count() {
        // 7 cards, draw 3: groups (top first) [0 1 2] [3 4 5] [6]: the waste tops are depths 2, 5, 6.
        let v: Vec<f32> = (0..7).map(|d| draws_to_top(d, 7, 3)).collect();
        assert_eq!(v, [-1.0, -1.0, 1.0, -1.0, -1.0, 2.0, 3.0]);
        let v: Vec<f32> = (0..3).map(|d| draws_to_top(d, 3, 1)).collect();
        assert_eq!(v, [1.0, 2.0, 3.0]);
    }

    #[test]
    fn registered_spec_has_stock_fields() {
        let f = frame(&Solitaire::start(0, 3));
        let widths = (cf::N, N_ACTION_FIELDS_ACCESS);
        assert_eq!((f.row(T_CARD, 0).len(), f.action_fields(0).len()), widths);
        assert_eq!(f.spec().value, schema());
    }

    #[test]
    fn draw_three_stock_access_follows_pass_order() {
        let g = layout(3, "6C 7C 8C 9C TC", "2C 3C 4C 5C", [0; 4], ["JS", "", "", "", "", "", ""]);
        let f = frame(&g);
        let tops: Vec<_> = (0..f.count(T_CARD))
            .map(|i| {
                let row = f.row(T_CARD, i);
                (row[cf::NEXT_PASS_TOP], row[cf::TOP_IF_PLAYED])
            })
            .collect();
        // Next pass: 4C, 9C, 6C. After removing 5C: 4C, 8C, 6C in either pass.
        assert_eq!(
            tops,
            [
                (1.0, 1.0), // 6C, stock bottom
                (0.0, 0.0), // 7C
                (0.0, 1.0), // 8C
                (1.0, 0.0), // 9C
                (0.0, 0.0), // TC, stock top
                (0.0, 0.0), // 2C, waste bottom
                (0.0, 0.0), // 3C
                (1.0, 1.0), // 4C
                (0.0, 0.0), // 5C, waste top
                (0.0, 0.0), // JS, in the tableau
            ]
        );
        assert_eq!(&f.ids(T_CARD)[..5], &[HIDDEN as i32; 5]);
    }

    #[test]
    fn playing_the_waste_top_makes_a_known_stock_card_reachable() {
        let mut g = layout(3, "9C 8C 7C 6C AS", "4C 5C AD", [0; 4], [""; 7]);
        g.seen |= bit(parse("AS"));
        let f = frame(&g);
        let a = find(&g, "move AD from waste to foundation diamonds");
        assert_eq!(&f.action_fields(a)[N_ACTION_FIELDS..af::REPEATS], &[1.0, 1.0, 0.0]);
    }

    #[test]
    fn drawing_can_bury_a_placeable_waste_top() {
        let g = layout(3, "6C AC 8C 9C", "AD", [0; 4], [""; 7]);
        let f = frame(&g);
        let a = find(&g, "draw 3");
        // AD is buried and AC, the newly exposed waste top, was unseen.
        assert_eq!(&f.action_fields(a)[N_ACTION_FIELDS..af::REPEATS], &[0.0, 0.0, 1.0]);
    }

    #[test]
    fn a_newly_flipped_tableau_top_gives_no_place() {
        let g = layout(3, "", "7D 8D 5H KD", [0; 4], ["6C | 4D", "5S", "8S", "9S", "TS", "JS", "QS"]);
        let f = frame(&g);
        let a = find(&g, "move 4D from tableau 1 to tableau 2");
        // 5H cannot count the unseen 6C as a place, and KD cannot count that pile as empty.
        assert_eq!(&f.action_fields(a)[N_ACTION_FIELDS..af::REPEATS], &[0.0, 0.0, 0.0]);
    }

    #[test]
    fn emptying_a_tableau_pile_gives_a_king_a_place() {
        let g = layout(3, "", "KD", [0; 4], ["4D", "5S", "8S", "9S", "TS", "JS", "QS"]);
        let f = frame(&g);
        let a = find(&g, "move 4D from tableau 1 to tableau 2");
        assert_eq!(&f.action_fields(a)[N_ACTION_FIELDS..af::REPEATS], &[1.0, 1.0, 0.0]);
    }

    #[test]
    fn recycling_keeps_the_next_pass_tops_reachable() {
        let g = layout(3, "", "2C 3C AC 5C", [0; 4], [""; 7]);
        let f = frame(&g);
        let a = find(&g, "turn the waste over (4 cards)");
        assert_eq!(&f.action_fields(a)[N_ACTION_FIELDS..af::REPEATS], &[1.0, 0.0, 0.0]);
        let h = g.after(g.actions[a].kind);
        assert_eq!(h.passes, 1);
        assert!(h.stock_closed());
        assert!(h.actions.is_empty());
    }

    #[test]
    fn closed_stock_has_no_next_pass_until_progress() {
        let mut g = layout(3, "9C 8C 7C 6C AS", "4C 5C AD", [0; 4], [""; 7]);
        g.last_pass_progress = false;
        let f = frame(&g);
        assert!((0..f.count(T_CARD)).all(|i| f.row(T_CARD, i)[cf::NEXT_PASS_TOP] == 0.0));
        // AS is not a top this pass. Playing AD reopens the stock and puts AS at the first draw's top.
        let ace = f.row(T_CARD, 4);
        assert_eq!((ace[cf::DRAWS_TO_TOP], ace[cf::TOP_IF_PLAYED]), (-1.0, 1.0));
    }

    #[test]
    fn draw_one_makes_every_stock_and_waste_card_a_next_pass_top() {
        let g = layout(1, "6C 7C", "2C 3C", [0; 4], [""; 7]);
        let f = frame(&g);
        for i in 0..f.count(T_CARD) {
            let row = f.row(T_CARD, i);
            assert_eq!(row[cf::NEXT_PASS_TOP], 1.0);
            assert_eq!(row[cf::TOP_IF_PLAYED], b(i < f.count(T_CARD) - 1));
        }
    }

    #[test]
    fn stock_access_frames_are_valid_through_random_games() {
        let mut r = Rng::new(29);
        for draw in [1, 3] {
            for seed in 0..60 {
                let mut g = Solitaire::start(seed, draw);
                while !g.is_over() {
                    let f = frame(&g);
                    assert_eq!(f.n_actions(), g.actions.len());
                    for (a, action) in g.actions.iter().enumerate() {
                        let fields = f.action_fields(a);
                        assert!(fields[N_ACTION_FIELDS..].iter().all(|&x| x.is_finite() && x >= 0.0));
                        assert!(fields[af::ACCESS_GAIN] <= fields[af::ACCESS_PLAYABLE]);
                        assert_eq!(&fields[..N_ACTION_FIELDS], &action.fields);
                    }
                    g.apply(r.below(g.actions.len() as u32) as usize);
                }
            }
        }
    }
}
