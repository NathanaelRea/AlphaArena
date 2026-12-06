//! Frames (protocol section 3): one walk over the game state (`emit`) feeds three sinks: rows of the
//! caller's buffers (`encode_into`, section 4), the binary layout (3.1) and JSON (7).

use std::fmt::Write as _;

use crate::content::*;
use crate::game::*;
use crate::schema::*;

/// Receives one frame. Entities arrive grouped by type in schema order.
pub trait Sink {
    fn entity(&mut self, t: usize, id: i32, fields: &[f32]);
    fn action(&mut self, a: &Action);
}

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

fn card_entity<S: Sink>(s: &mut S, c: Card, zone: f32, playable: bool, draw_position: f32) {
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
            b(d.exhaust[u]),
            b(d.ethereal),
            b(d.target),
            b(playable),
            draw_position,
        ],
    );
}

/// Writes the frame of the current decision point (nothing for a finished game).
pub fn emit<S: Sink>(g: &Game, s: &mut S) {
    if g.is_done() {
        return;
    }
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
            p.frail as f32,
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
        let can_play = g.phase == Phase::Combat;
        for &c in &g.hand {
            let cost = c.cost();
            card_entity(s, c, ZONE_HAND, can_play && cost >= 0 && cost <= g.energy, -1.0);
        }
        if let Some(c) = g.limbo {
            card_entity(s, c, ZONE_LIMBO, false, -1.0);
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
            card_entity(s, c, ZONE_DRAW, false, (key & 0xff) as f32);
        }
        for &c in &g.discard {
            card_entity(s, c, ZONE_DISCARD, false, -1.0);
        }
        for &c in &g.exhaust {
            card_entity(s, c, ZONE_EXHAUST, false, -1.0);
        }
    } else {
        for &c in &g.deck {
            card_entity(s, c, ZONE_DECK, false, -1.0);
        }
        for &c in &g.offer {
            card_entity(s, c, ZONE_OFFER, false, -1.0);
        }
    }

    for e in &g.enemies {
        let (intent, _, _) = move_info(e.intent, e.param);
        let (next, _, _) = move_info(e.next, e.param);
        let (dmg, hits) = g.intent_damage(e);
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
        s.action(a);
    }
}

// ---- encode_into: rows of the caller's buffers --------------------------------------------------

#[derive(Clone, Copy)]
pub struct RawEntity {
    pub count: *mut i32,
    pub ids: *mut i32,
    pub fields: *mut f32,
}

/// Base pointers of the section 4 buffers. Row `r` of `{type}.ids` starts at `ids + r * capacity`, and
/// so on: the arrays are C-contiguous with the shapes of `schema.allocate_buffers`.
#[derive(Clone, Copy)]
pub struct RawBuffers {
    pub ents: [RawEntity; N_TYPES],
    pub a_count: *mut i32,
    pub a_type: *mut i32,
    pub a_id: *mut i32,
    pub a_slots: *mut i32,
    pub a_fields: *mut f32,
}

// Each call writes disjoint rows, so buffers can be shared across the threads of one call.
unsafe impl Send for RawBuffers {}
unsafe impl Sync for RawBuffers {}

struct RowSink<'a> {
    b: &'a RawBuffers,
    row: usize,
    counts: [usize; N_TYPES],
    n_actions: usize,
}

impl Sink for RowSink<'_> {
    fn entity(&mut self, t: usize, id: i32, fields: &[f32]) {
        let (cap, nf, k) = (CAPS[t], N_FIELDS[t], self.counts[t]);
        debug_assert_eq!(fields.len(), nf);
        if k >= cap {
            return; // never happens: steps that would overflow end the game (check_capacity)
        }
        let e = &self.b.ents[t];
        // SAFETY: the caller guarantees the buffers hold this row with the schema's shapes.
        unsafe {
            *e.ids.add(self.row * cap + k) = id;
            std::ptr::copy_nonoverlapping(fields.as_ptr(), e.fields.add((self.row * cap + k) * nf), nf);
        }
        self.counts[t] += 1;
    }

    fn action(&mut self, a: &Action) {
        let k = self.n_actions;
        if k >= MAX_ACTIONS {
            return;
        }
        let i = self.row * MAX_ACTIONS + k;
        // SAFETY: as above.
        unsafe {
            *self.b.a_type.add(i) = a.ty;
            *self.b.a_id.add(i) = a.id;
            std::ptr::copy_nonoverlapping(a.slots.as_ptr(), self.b.a_slots.add(i * N_SLOTS), N_SLOTS);
            std::ptr::copy_nonoverlapping(a.fields.as_ptr(), self.b.a_fields.add(i * N_ACTION_FIELDS), N_ACTION_FIELDS);
        }
        self.n_actions += 1;
    }
}

/// Writes `g`'s frame into row `row` of the buffers.
///
/// # Safety
/// Every pointer in `b` must point to a C-contiguous array with at least `row + 1` rows of the shape
/// given in protocol section 4 for this schema, and no other thread may write that row.
pub unsafe fn encode_row(g: &Game, b: &RawBuffers, row: usize) {
    let mut s = RowSink { b, row, counts: [0; N_TYPES], n_actions: 0 };
    emit(g, &mut s);
    unsafe {
        for t in 0..N_TYPES {
            *b.ents[t].count.add(row) = s.counts[t] as i32;
        }
        *b.a_count.add(row) = s.n_actions as i32;
    }
}

// ---- binary and JSON ---------------------------------------------------------------------------

/// One frame collected in memory (for the binary and JSON encoders).
#[derive(Default)]
pub struct FrameData {
    ids: [Vec<i32>; N_TYPES],
    fields: [Vec<f32>; N_TYPES],
    a_type: Vec<i32>,
    a_id: Vec<i32>,
    a_slots: Vec<i32>,
    a_fields: Vec<f32>,
}

impl Sink for FrameData {
    fn entity(&mut self, t: usize, id: i32, fields: &[f32]) {
        self.ids[t].push(id);
        self.fields[t].extend_from_slice(fields);
    }
    fn action(&mut self, a: &Action) {
        self.a_type.push(a.ty);
        self.a_id.push(a.id);
        self.a_slots.extend_from_slice(&a.slots);
        self.a_fields.extend_from_slice(&a.fields);
    }
}

pub const FRAME_MAGIC: u32 = 0x3146_4141; // b"AAF1" little-endian

fn put_u32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes());
}
fn put_i32s(out: &mut Vec<u8>, v: &[i32]) {
    for x in v {
        out.extend_from_slice(&x.to_le_bytes());
    }
}
fn put_f32s(out: &mut Vec<u8>, v: &[f32]) {
    for x in v {
        out.extend_from_slice(&x.to_le_bytes());
    }
}

impl FrameData {
    pub fn of(g: &Game) -> FrameData {
        let mut f = FrameData::default();
        emit(g, &mut f);
        f
    }

    /// Appends the binary frame (section 3.1).
    pub fn write_binary(&self, out: &mut Vec<u8>) {
        let start = out.len();
        put_u32(out, FRAME_MAGIC);
        put_u32(out, 0); // byte_length, patched below
        put_u32(out, N_TYPES as u32);
        put_u32(out, self.a_type.len() as u32);
        for ids in &self.ids {
            put_u32(out, ids.len() as u32);
        }
        for t in 0..N_TYPES {
            put_i32s(out, &self.ids[t]);
            put_f32s(out, &self.fields[t]);
        }
        put_i32s(out, &self.a_type);
        put_i32s(out, &self.a_id);
        put_i32s(out, &self.a_slots);
        put_f32s(out, &self.a_fields);
        let len = (out.len() - start) as u32;
        out[start + 4..start + 8].copy_from_slice(&len.to_le_bytes());
    }

    /// Appends the JSON frame (section 7). Floats use Rust's shortest round-trip formatting.
    pub fn write_json(&self, out: &mut String) {
        fn floats(out: &mut String, v: &[f32]) {
            out.push('[');
            for (i, x) in v.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                let _ = write!(out, "{x:?}");
            }
            out.push(']');
        }
        fn ints(out: &mut String, v: &[i32]) {
            out.push('[');
            for (i, x) in v.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                let _ = write!(out, "{x}");
            }
            out.push(']');
        }
        out.push_str("{\"entities\":{");
        for t in 0..N_TYPES {
            if t > 0 {
                out.push(',');
            }
            let _ = write!(out, "\"{}\":{{\"ids\":", TYPE_NAMES[t]);
            ints(out, &self.ids[t]);
            out.push_str(",\"fields\":[");
            for (k, row) in self.fields[t].chunks(N_FIELDS[t]).enumerate() {
                if k > 0 {
                    out.push(',');
                }
                floats(out, row);
            }
            out.push_str("]}");
        }
        out.push_str("},\"actions\":[");
        for k in 0..self.a_type.len() {
            if k > 0 {
                out.push(',');
            }
            let _ = write!(
                out,
                "{{\"type\":\"{}\",\"id\":{},\"slots\":",
                ACTION_TYPE_NAMES[self.a_type[k] as usize], self.a_id[k]
            );
            ints(out, &self.a_slots[k * N_SLOTS..(k + 1) * N_SLOTS]);
            out.push_str(",\"fields\":");
            floats(out, &self.a_fields[k * N_ACTION_FIELDS..(k + 1) * N_ACTION_FIELDS]);
            out.push('}');
        }
        out.push_str("]}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rng::Rng;

    #[test]
    fn row_binary_and_json_agree() {
        let mut g = Game::new(4, 1);
        let mut r = Rng::new(4);
        let n = 1usize;
        let mut count = vec![vec![0i32; n]; N_TYPES];
        let mut ids: Vec<Vec<i32>> = (0..N_TYPES).map(|t| vec![0; n * CAPS[t]]).collect();
        let mut fields: Vec<Vec<f32>> = (0..N_TYPES).map(|t| vec![0.0; n * CAPS[t] * N_FIELDS[t]]).collect();
        let (mut ac, mut aty, mut aid) = (vec![0i32; n], vec![0i32; n * MAX_ACTIONS], vec![0i32; n * MAX_ACTIONS]);
        let (mut asl, mut afl) = (vec![0i32; n * MAX_ACTIONS * N_SLOTS], vec![0f32; n * MAX_ACTIONS * N_ACTION_FIELDS]);
        for _ in 0..200 {
            if g.is_done() {
                break;
            }
            let raw = RawBuffers {
                ents: std::array::from_fn(|t| RawEntity {
                    count: count[t].as_mut_ptr(),
                    ids: ids[t].as_mut_ptr(),
                    fields: fields[t].as_mut_ptr(),
                }),
                a_count: ac.as_mut_ptr(),
                a_type: aty.as_mut_ptr(),
                a_id: aid.as_mut_ptr(),
                a_slots: asl.as_mut_ptr(),
                a_fields: afl.as_mut_ptr(),
            };
            unsafe { encode_row(&g, &raw, 0) };
            let f = FrameData::of(&g);
            for t in 0..N_TYPES {
                let c = count[t][0] as usize;
                assert_eq!(f.ids[t], ids[t][..c]);
                assert_eq!(f.fields[t], fields[t][..c * N_FIELDS[t]]);
            }
            assert_eq!(ac[0] as usize, g.actions.len());
            assert_eq!(f.a_slots, asl[..g.actions.len() * N_SLOTS]);
            let mut bin = Vec::new();
            f.write_binary(&mut bin);
            assert_eq!(u32::from_le_bytes(bin[4..8].try_into().unwrap()) as usize, bin.len());
            let mut js = String::new();
            f.write_json(&mut js);
            let v: serde_json::Value = serde_json::from_str(&js).unwrap();
            assert_eq!(v["actions"].as_array().unwrap().len(), g.actions.len());
            let k = g.actions.len() as u32;
            g.apply(r.below(k) as usize);
        }
    }

    #[test]
    fn draw_order_is_hidden_except_in_the_privileged_field() {
        let g = Game::new(8, 0);
        let f = FrameData::of(&g);
        let rows: Vec<&[f32]> = f.fields[T_CARD].chunks(F_CARD).collect();
        let draw: Vec<(i32, f32)> =
            f.ids[T_CARD].iter().zip(&rows).filter(|(_, r)| r[0] == ZONE_DRAW).map(|(&id, r)| (id, r[13])).collect();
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
