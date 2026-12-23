//! Frames (protocol section 3): one walk over the game state writes the frame of the current decision
//! point into an `aa_sim::Frame`, which the crate turns into buffer rows, binary and JSON frames.

use aa_sim::Frame;

use crate::content::*;
use crate::game::*;
use crate::schema::*;

fn b(x: bool) -> f32 {
    x as i32 as f32
}

const ZONE_HAND: f32 = 0.0;
const ZONE_DRAW: f32 = 1.0;
const ZONE_DISCARD: f32 = 2.0;
const ZONE_EXHAUST: f32 = 3.0;
const ZONE_LIMBO: f32 = 4.0;
const ZONE_DECK: f32 = 5.0;
const ZONE_OFFER: f32 = 6.0;

fn card_entity(g: &Deckbuilder, s: &mut Frame, c: Card, zone: f32, playable: bool, draw_position: f32) {
    let d = c.def();
    let u = c.u();
    s.entity(
        T_CARD,
        c.id as i32,
        &[
            zone,
            d.cost[u] as f32,
            b(c.up),
            d.kind as i32 as f32,
            d.rarity as i32 as f32,
            d.damage[u] as f32,
            d.hits[u] as f32,
            d.block[u] as f32,
            d.magic[u] as f32,
            b(g.exhausts(c)),
            b(d.fleeting),
            b(d.target),
            b(playable),
            draw_position,
        ],
    );
}

/// Writes the frame of the current decision point (`aa_sim` never calls it for a finished game).
pub fn encode(g: &Deckbuilder, s: &mut Frame) {
    let p = &g.player;
    let incoming = g.incoming_damage();
    let fight = match g.fight_class() {
        None => 0.0,
        Some(Class::Normal) => 1.0,
        Some(Class::Elite) => 2.0,
        Some(Class::Boss) => 3.0,
    };
    s.entity(
        T_PLAYER,
        0,
        &[
            p.hp as f32,
            p.max_hp as f32,
            p.block as f32,
            g.energy as f32,
            p.strength as f32,
            p.dexterity as f32,
            p.vulnerable as f32,
            p.weak as f32,
            p.brittle as f32,
            g.phase as i32 as f32,
            g.select as i32 as f32,
            g.floor as f32,
            fight,
            g.turn as f32,
            g.fights_won as f32,
            g.elites_won as f32,
            g.ascension as f32,
            g.boss as f32,
            g.deck.len() as f32,
            g.draw.len() as f32,
            g.discard.len() as f32,
            incoming as f32,
            (incoming - p.block).max(0) as f32,
        ],
    );

    if g.in_combat() {
        let can_play = g.can_play_cards();
        for &c in &g.hand {
            let cost = c.cost();
            card_entity(g, s, c, ZONE_HAND, can_play && cost >= 0 && cost <= g.energy, -1.0);
        }
        if let Some(c) = g.limbo {
            card_entity(g, s, c, ZONE_LIMBO, false, -1.0);
        }
        // The draw pile goes out sorted by card, so its order shows only in the privileged field.
        let n = g.draw.len().min(CAP_CARDS);
        let mut keys = [0u32; CAP_CARDS];
        for (k, c) in g.draw.iter().rev().take(n).enumerate() {
            keys[k] = (c.id as u32) << 16 | (c.up as u32) << 8 | k as u32;
        }
        keys[..n].sort_unstable();
        for &key in &keys[..n] {
            let c = Card { id: (key >> 16) as u8, up: (key >> 8) & 1 == 1 };
            card_entity(g, s, c, ZONE_DRAW, false, (key & 0xff) as f32);
        }
        for &c in &g.discard {
            card_entity(g, s, c, ZONE_DISCARD, false, -1.0);
        }
        for &c in &g.exhaust {
            card_entity(g, s, c, ZONE_EXHAUST, false, -1.0);
        }
    } else {
        for &c in &g.deck {
            card_entity(g, s, c, ZONE_DECK, false, -1.0);
        }
        for &c in &g.offer {
            card_entity(g, s, c, ZONE_OFFER, false, -1.0);
        }
    }

    for (i, e) in g.enemies.iter().enumerate() {
        let (intent, _, _) = move_info(e.intent, e.param);
        let (next, _, _) = move_info(e.next, e.param);
        let (dmg, hits) = g.intent_damage(i);
        let c = &e.c;
        s.entity(
            T_ENEMY,
            e.kind as i32,
            &[
                c.hp as f32,
                c.max_hp as f32,
                c.block as f32,
                c.strength as f32,
                c.vulnerable as f32,
                c.weak as f32,
                c.poison as f32,
                intent as i32 as f32,
                dmg as f32,
                hits as f32,
                next as i32 as f32,
            ],
        );
    }

    for (k, &v) in p.powers.iter().enumerate() {
        if v != 0 {
            s.entity(T_POWER, k as i32, &[v as f32, 0.0, -1.0]);
        }
    }
    for (j, e) in g.enemies.iter().enumerate() {
        for (k, &v) in e.c.powers.iter().enumerate() {
            if v != 0 {
                s.entity(T_POWER, k as i32, &[v as f32, -1.0, j as f32]);
            }
        }
    }

    for a in &g.actions {
        s.action(a.ty as usize, a.id, &a.slots, &a.fields);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redealing_preserves_public_entities_and_action_previews() {
        let spec = aa_sim::spec::<Deckbuilder>();
        let (mut real, mut sample) = (Frame::new(spec), Frame::new(spec));
        let mut rng = aa_sim::Rng::new(44);
        let mut changed = 0;
        for seed in 12000..12012 {
            let mut g = Deckbuilder::start(seed, 0);
            while !g.is_done() {
                let mut world = g.redeal(Some(&mut rng));
                // Recompute actions too, so copying a cached preview cannot hide a leak.
                world.refresh_actions();
                real.clear();
                sample.clear();
                encode(&g, &mut real);
                encode(&world, &mut sample);
                for (t, entity) in spec.entity_types.iter().enumerate() {
                    assert_eq!(real.ids(t), sample.ids(t));
                    for row in 0..real.count(t) {
                        for (k, field) in entity.fields.iter().enumerate() {
                            let a = real.row(t, row)[k];
                            let b = sample.row(t, row)[k];
                            if field.privileged {
                                changed += usize::from(a != b);
                            } else {
                                assert_eq!(a, b, "{}.{}", entity.name, field.name);
                            }
                        }
                    }
                }
                assert_eq!(real.n_actions(), sample.n_actions());
                for i in 0..real.n_actions() {
                    assert_eq!(real.action_type(i), sample.action_type(i));
                    assert_eq!(real.action_id(i), sample.action_id(i));
                    assert_eq!(real.action_slots(i), sample.action_slots(i));
                    assert_eq!(real.action_fields(i), sample.action_fields(i));
                }
                g.apply(crate::bot::choose(&g));
            }
        }
        assert!(changed > 0);
    }

    #[test]
    fn draw_order_is_hidden_except_in_the_privileged_field() {
        let g = Deckbuilder::start(8, 0);
        let mut f = Frame::new(aa_sim::spec::<Deckbuilder>());
        encode(&g, &mut f);
        let draw: Vec<(i32, f32)> = (0..f.count(T_CARD))
            .filter(|&k| f.row(T_CARD, k)[0] == ZONE_DRAW)
            .map(|k| (f.ids(T_CARD)[k], f.row(T_CARD, k)[13]))
            .collect();
        assert_eq!(draw.len(), g.draw.len());
        let ids: Vec<i32> = draw.iter().map(|d| d.0).collect();
        let mut sorted = ids.clone();
        sorted.sort();
        assert_eq!(ids, sorted);
        // The privileged position points back at the real order.
        for (id, pos) in draw {
            assert_eq!(g.draw[g.draw.len() - 1 - pos as usize].id as i32, id);
        }
    }
}
