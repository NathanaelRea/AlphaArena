//! Frames (protocol section 3): one walk over the game state writes the frame of the current decision
//! point into an `aa_sim::Frame`, which the crate turns into buffer rows, binary and JSON frames.
//!
//! Hidden information: a card the player has not seen (face down in the tableau, or in the stock before
//! the waste is first turned over) goes out with the id `hidden`, suit and colour `unknown`, rank 0 and
//! no hints; only its place (location, pile, depth) is shown. Its true suit and rank are in the
//! privileged fields. Cards go out in pile order, so the entity order says nothing either.

use aa_sim::Frame;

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
            f.entity(T_CARD, id, &v);
        }
    }

    let off = g.pile_offsets();
    for a in &g.actions {
        match a.kind {
            Kind::Draw => f.action(at::DRAW, 0, &[], &a.fields),
            Kind::Recycle => f.action(at::RECYCLE, 0, &[], &a.fields),
            Kind::Move { from, index, to } => {
                f.action(at::MOVE, 0, &[(off[from as usize] + index as usize) as i32, to as i32], &a.fields)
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
        for row in cards.chunks_mut(cf::N) {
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
}
