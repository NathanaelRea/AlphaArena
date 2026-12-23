//! Training episode limits from the timing pilot. Observe once per decision,
//! never on a read, replay of an observation, or snapshot restore.
use std::collections::HashMap;

use sts2_core::{CombatState, card_by_uid, creature_by_id};
use sts2_serve::obs::{self, Tok, Zone, vocab};

use super::Sts2;

#[derive(Clone, Default)]
pub(super) struct Limits {
    turn: Option<u16>,
    low: i64,
    foes: Vec<(u32, i32)>,
    turns_without_progress: u8,
    seen: HashMap<Position, Visit>,
    pub stalled: bool,
    pub end_turn: Option<usize>,
}

#[derive(Clone, Hash, PartialEq, Eq)]
struct Position {
    hand: Vec<(i32, bool)>,
    hp: i32,
    foes: usize,
    belt: Vec<(u8, i32)>,
}

#[derive(Clone)]
struct Visit {
    durability: i64,
    energy: i32,
    stars: i8,
    block: i32,
    count: u32,
    grew: bool,
}

impl Limits {
    fn update(&mut self, st: &CombatState) -> Option<bool> {
        let mut hp = 0_i64;
        let mut block = 0_i64;
        let mut foes = Vec::new();
        for uid in &st.enemy_uids {
            if let Some(c) = creature_by_id(&st.creatures, uid.0).filter(|c| c.current_hp > 0) {
                foes.push((uid.0.get(), c.max_hp));
                hp += i64::from(c.current_hp);
                block += i64::from(c.block);
            }
        }
        if self.turn != Some(st.turn_number()) {
            self.seen.clear();
            let died = self
                .foes
                .iter()
                .any(|(id, _)| !foes.iter().any(|(now, _)| now == id));
            if self.turn.is_none() || died || hp < self.low {
                self.turns_without_progress = 0;
                self.low = hp;
            } else {
                self.turns_without_progress += 1;
                if self.foes != foes {
                    self.low = hp;
                }
            }
            self.stalled = self.turns_without_progress >= 8;
            self.foes = foes.clone();
            self.turn = Some(st.turn_number());
        }

        let p = &st.player;
        let mut hand: Vec<_> = p
            .hand
            .iter()
            .map(|&uid| {
                let card = card_by_uid(&st.cards, uid).unwrap();
                (vocab::card(card.card_id), card.upgraded)
            })
            .collect();
        hand.sort_unstable();
        let belt = p
            .potions
            .iter()
            .enumerate()
            .map(|(i, &kind)| {
                (
                    p.potion_slot_indices.get(i).copied().unwrap_or(i as u8),
                    vocab::potion(kind),
                )
            })
            .collect();
        let key = Position {
            hand,
            hp: p.current_hp,
            foes: foes.len(),
            belt,
        };
        let mut visit = Visit {
            durability: hp + block,
            energy: p.energy,
            stars: p.stars,
            block: p.block,
            count: 1,
            grew: false,
        };
        if let Some(prev) = self.seen.get(&key)
            && (visit.durability - prev.durability).abs() * 100 < prev.durability.max(100)
            && visit.energy >= prev.energy
            && visit.stars >= prev.stars
            && visit.block >= prev.block
        {
            visit.count = prev.count + 1;
            visit.grew = prev.grew || visit.block > prev.block;
        }
        let repeated = (visit.count >= 4).then_some(visit.grew);
        self.seen.insert(key, visit);
        repeated
    }
}

impl Sts2 {
    pub(super) fn check_limits(&mut self) {
        let mut limits = std::mem::take(&mut self.limits);
        if let Some(st) = self.combat().filter(|s| s.pending_choice.is_none())
            && let Some(grew) = limits.update(st)
        {
            let view = self.observation();
            let frame = &view.frame;
            let safe = frame
                .ti
                .as_chunks::<{ obs::TOK_INTS }>()
                .0
                .iter()
                .enumerate()
                .any(|(i, t)| {
                    t[0] == Tok::Creature as i32
                        && t[2] == Zone::Ally as i32
                        && frame.tf[i * obs::TOK_FEATS + 17] <= 0.0
                });
            if !grew || safe {
                limits.end_turn = frame
                    .ci
                    .as_chunks::<{ obs::CAND_INTS }>()
                    .0
                    .iter()
                    .position(|a| a[0] == 1);
            }
        }
        self.limits = limits;
    }
}
