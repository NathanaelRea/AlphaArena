//! Planning capabilities (docs/protocol.md section 5.4): sampled deals, keys, loss proofs and a
//! heuristic value, all from what the player has seen.

use aa_sim::{Key, Rng};

use crate::dead;
use crate::game::*;

/// The same game with every card the player has not seen dealt again: unseen stock cards and face-down
/// tableau cards trade places, drawn from `rng` (or in card order without one, the canonical deal that
/// `observation_key` hashes). Uses the set of unseen cards and the places they lie in, never which
/// unseen card lies where, so two deals the player cannot tell apart give the same result.
pub fn redeal(g: &Solitaire, rng: Option<&mut Rng>) -> Solitaire {
    // In a full deal this is every card not seen; sorting forgets the true arrangement.
    let stock = g.stock.as_slice().iter().copied().filter(|&c| g.seen & bit(c) == 0);
    let down = (0..N_TABLEAU).flat_map(|j| g.tab[j].as_slice()[..g.down[j] as usize].iter().copied());
    let mut unseen: Vec<u8> = stock.chain(down).collect();
    unseen.sort_unstable();
    if let Some(rng) = rng {
        rng.shuffle(&mut unseen);
    }
    let mut unseen = unseen.into_iter();
    let mut deal = |cards: &[u8], hidden: &dyn Fn(usize, u8) -> bool| {
        let dealt: Vec<u8> = cards
            .iter()
            .enumerate()
            .map(|(i, &c)| if hidden(i, c) { unseen.next().expect("more hidden places than unseen cards") } else { c })
            .collect();
        Stack::from_slice(&dealt)
    };
    let mut world = g.clone();
    world.stock = deal(g.stock.as_slice(), &|_, c| g.seen & bit(c) == 0);
    for j in 0..N_TABLEAU {
        world.tab[j] = deal(g.tab[j].as_slice(), &|i, _| i < g.down[j] as usize);
    }
    assert!(unseen.next().is_none(), "expected a complete Klondike deal");
    // Counters, the undo rule and move memory are public and stay; action fields are recomputed.
    world.refresh_actions();
    world
}

pub fn state_key(g: &Solitaire) -> u64 {
    Key::new().debug(g).finish()
}

pub fn observation_key(g: &Solitaire) -> u64 {
    state_key(&redeal(g, None))
}

/// True when the position is lost in every deal the player considers possible.
pub fn proven_lost(g: &Solitaire) -> bool {
    !g.is_over() && (dead::is_dead_position(g) || dead::closed_stock_has_no_progress(g))
}

/// A crude public estimate of the chance to win: cards on the foundations count fully, turned-up
/// tableau cards half.
pub fn heuristic(g: &Solitaire) -> f32 {
    let turned = (N_DEALT - N_TABLEAU) as f32 - g.face_down() as f32;
    ((g.foundation_cards() as f32 + 0.5 * turned) / (N_CARDS as f32 + 0.5 * (N_DEALT - N_TABLEAU) as f32))
        .clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use aa_sim::Sim;

    use super::*;
    use crate::describe::describe;

    /// A deal the player cannot tell from `g`.
    fn alternative(g: &Solitaire, seed: u64) -> Solitaire {
        redeal(g, Some(&mut Rng::new(seed)))
    }

    fn cards(g: &Solitaire) -> Vec<u8> {
        let mut deck: Vec<u8> = (0..N_PILES as u8)
            .flat_map(|p| (0..g.pile_len(p)).map(move |i| (p, i)))
            .map(|(p, i)| g.pile_card(p, i))
            .collect();
        deck.sort_unstable();
        deck
    }

    /// Real deals at several points of real play, draw 1 and draw 3.
    fn positions() -> Vec<Solitaire> {
        let mut out = Vec::new();
        for (seed, draw) in [(3, 1), (19, 3), (40, 3), (77, 1)] {
            let mut g = Solitaire::start(seed, draw);
            let mut r = Rng::new(seed);
            for step in 0..60 {
                if g.is_over() {
                    break;
                }
                if step % 7 == 0 {
                    out.push(g.clone());
                }
                let a = if r.below(4) == 0 { r.below(g.actions.len() as u32) as usize } else { crate::bot::choose(&g) };
                g.apply(a);
            }
        }
        out
    }

    #[test]
    fn samples_keep_every_known_fact_and_change_the_rest() {
        let mut moved = 0;
        for g in positions() {
            let w = alternative(&g, 5);
            assert_eq!(describe(&g), describe(&w));
            assert_eq!(cards(&w), (0..N_CARDS as u8).collect::<Vec<_>>());
            assert_eq!((g.seen, g.down, g.waste, g.found), (w.seen, w.down, w.waste, w.found));
            for j in 0..N_TABLEAU {
                assert_eq!(g.tab[j].as_slice()[g.down[j] as usize..], w.tab[j].as_slice()[w.down[j] as usize..]);
            }
            for (a, b) in g.stock.as_slice().iter().zip(w.stock.as_slice()) {
                assert!(g.seen & bit(*a) == 0 || a == b, "a seen stock card moved");
            }
            moved += usize::from(state_key(&g) != state_key(&w));
            assert_eq!(observation_key(&g), observation_key(&w));
        }
        assert!(moved > 10);
    }

    #[test]
    fn identical_observations_sample_identical_worlds_whatever_the_true_cards() {
        for g in positions() {
            let other = alternative(&g, 11);
            for seed in 0..4 {
                let (a, b) = (alternative(&g, seed), alternative(&other, seed));
                assert_eq!(state_key(&a), state_key(&b));
                assert_eq!((a.stock, a.tab), (b.stock, b.tab));
            }
        }
    }

    #[test]
    fn stale_stack_storage_cannot_split_equivalent_search_nodes() {
        let mut g = Solitaire::start(12, 3).with_memory(true);
        while g.passes == 0 {
            g.apply(0);
        }
        assert!(g.waste.is_empty());
        let mut compact = g.clone();
        compact.waste = Stack::default();
        assert_eq!(g.waste, compact.waste);
        assert_eq!(observation_key(&g), observation_key(&compact));
        assert_eq!(state_key(&g), state_key(&compact));
        assert_eq!(state_key(&alternative(&g, 5)), state_key(&alternative(&compact, 5)));
    }

    #[test]
    fn sampled_face_down_cards_are_uniform_over_unseen_cards() {
        let g = Solitaire::start(8, 1);
        let unseen = (N_CARDS - N_TABLEAU) as u32;
        let mut counts = [0u32; N_CARDS];
        let n = 9000;
        for seed in 0..n {
            counts[alternative(&g, seed).tab[6].get(0) as usize] += 1;
        }
        let expect = n as f64 / unseen as f64;
        for (c, &k) in counts.iter().enumerate() {
            if g.seen & bit(c as u8) != 0 {
                assert_eq!(k, 0);
            } else {
                assert!((k as f64 - expect).abs() < 5.0 * expect.sqrt(), "card {c}: {k} of {n}");
            }
        }
    }

    #[test]
    fn the_simulator_samples_through_the_protocol_and_never_passes_off_the_real_deal() {
        let mut sim = Sim::<Solitaire>::new(3, r#"{"validate": true}"#).unwrap();
        sim.reset_many(&[0, 1], &[19, 19], r#"{"draw": 3}"#).unwrap();
        let before = sim.encode_frames(&[0]).unwrap();
        let mut sampled = [9u8; 3];
        sim.sample_many(&[0, 2], &[1, 1], &mut sampled[..2]).unwrap();
        assert_eq!(sampled[..2], [1, 0], "a running env samples; one never reset declines");
        let json = |s: &Sim<Solitaire>, e: i32| s.encode_json(&[e]).unwrap();
        // The player's frame differs from the real deal's only in privileged fields.
        assert_ne!(sim.game(0).unwrap().unwrap().stock, sim.game(1).unwrap().unwrap().stock);
        assert_eq!(describe(sim.game(0).unwrap().unwrap()), describe(sim.game(1).unwrap().unwrap()));
        assert_eq!(sim.encode_frames(&[0]).unwrap().len(), before.len());
        assert!(!json(&sim, 0).is_empty());
        let mut keys = [0u64; 3];
        sim.observation_keys(&[0, 1, 2], &mut keys).unwrap();
        assert_eq!(keys[0], keys[1]);
        assert_eq!(keys[2], 0);
        sim.state_keys(&[0, 1], &mut keys[..2]).unwrap();
        assert_ne!(keys[0], keys[1]);
        let mut values = [0f32; 2];
        sim.heuristic_values(&[0, 1], &mut values).unwrap();
        assert_eq!(values[0], values[1]);
        assert!((0.0..0.2).contains(&values[0]));
    }

    #[test]
    fn proofs_never_fire_on_a_winning_replay_and_do_fire_on_lost_games() {
        let (mut wins, mut proofs) = (0, 0);
        for draw in [1, 3] {
            for seed in 0..120 {
                let mut g = Solitaire::start(seed, draw);
                let mut proven_at = None;
                while !g.is_over() {
                    if proven_at.is_none() && proven_lost(&g) {
                        proven_at = Some(g.decisions);
                    }
                    g.apply(crate::bot::choose(&g));
                }
                if g.won() {
                    wins += 1;
                    assert_eq!(proven_at, None, "draw {draw}, seed {seed}: a won game was proved lost");
                }
                proofs += usize::from(proven_at.is_some());
            }
        }
        assert!(wins > 10 && proofs > 10, "{wins} wins, {proofs} proofs");
    }

    #[test]
    fn a_proof_is_a_fact_about_the_observation_and_unknown_is_not_a_loss() {
        use crate::game::tests::layout;
        let lost = layout(1, "", "7S", [0; 4], ["AC | 2C", "AH | 2H", "", "", "", "", ""]);
        let same = layout(1, "", "7S", [0; 4], ["AH | 2C", "AC | 2H", "", "", "", "", ""]);
        assert!(proven_lost(&lost) && proven_lost(&same));
        assert_eq!(observation_key(&lost), observation_key(&same));
        // A fresh deal is unknown: most are lost in fact, none is proved so.
        assert!((0..50).all(|seed| !proven_lost(&Solitaire::start(seed, 3))));
    }
}
