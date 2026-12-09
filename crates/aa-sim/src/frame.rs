//! `Frame`: one decision point (protocol section 3), written once by `Game::encode` and turned into
//! all three formats: rows of the caller's buffers (`encode_into`, section 4), binary frames (3.1) and
//! JSON frames (7). They agree by construction.
//!
//! The game writes entities grouped by type in schema order (any order within the frame works, but
//! the order within a type is what the frame shows) and the legal actions in the order `Game::step`
//! numbers them.

use std::fmt::Write as _;

use crate::spec::{FieldKind, Spec};

/// Bytes "AAF2" read as a little-endian u32 (protocol version 2).
pub const FRAME_MAGIC: u32 = 0x3246_4141;
/// Header words: magic, byte_length, n_entity_types, n_actions, to_play.
pub const HEADER_WORDS: usize = 5;

#[derive(Clone, Debug)]
pub struct Frame {
    spec: &'static Spec,
    to_play: u32,
    ids: Vec<Vec<i32>>,
    fields: Vec<Vec<f32>>,
    a_type: Vec<i32>,
    a_id: Vec<i32>,
    a_slots: Vec<i32>,
    a_fields: Vec<f32>,
    overflow: Option<String>,
}

impl Frame {
    /// An empty frame (the frame of a finished game).
    pub fn new(spec: &'static Spec) -> Frame {
        let n = spec.entity_types.len();
        Frame {
            spec,
            to_play: 0,
            ids: vec![Vec::new(); n],
            fields: vec![Vec::new(); n],
            a_type: Vec::new(),
            a_id: Vec::new(),
            a_slots: Vec::new(),
            a_fields: Vec::new(),
            overflow: None,
        }
    }

    pub fn spec(&self) -> &'static Spec {
        self.spec
    }

    /// Empties the frame, keeping its allocations.
    pub fn clear(&mut self) {
        self.to_play = 0;
        self.ids.iter_mut().for_each(Vec::clear);
        self.fields.iter_mut().for_each(Vec::clear);
        self.a_type.clear();
        self.a_id.clear();
        self.a_slots.clear();
        self.a_fields.clear();
        self.overflow = None;
    }

    /// The acting seat. `Sim` sets it from `Game::to_play` before calling `Game::encode`.
    pub fn to_play(&self) -> usize {
        self.to_play as usize
    }

    pub fn set_to_play(&mut self, seat: usize) {
        self.to_play = seat as u32;
    }

    /// Adds an entity of type `t` (index in the schema's `entity_types`) with its id and its field
    /// values in schema order. Past the type's capacity the entity is dropped and the frame is marked
    /// as overflowing, which ends the game with an error (P7). A wrong number of fields panics.
    pub fn entity(&mut self, t: usize, id: i32, fields: &[f32]) {
        let et = &self.spec.entity_types[t];
        assert!(
            fields.len() == et.fields.len(),
            "entity type {:?} has {} fields, the game wrote {}",
            et.name,
            et.fields.len(),
            fields.len()
        );
        if self.ids[t].len() >= et.capacity {
            if self.overflow.is_none() {
                self.overflow = Some(format!("frame would hold more than {} {:?} entities", et.capacity, et.name));
            }
            return;
        }
        self.ids[t].push(id);
        self.fields[t].extend_from_slice(fields);
    }

    /// Adds a legal action: its type (index in the schema's `action_types`), id, slots (entity indices
    /// within each slot's target type; missing trailing slots are -1) and action fields (missing
    /// trailing fields are 0).
    pub fn action(&mut self, ty: usize, id: i32, slots: &[i32], fields: &[f32]) {
        let (s, g) = (self.spec.n_slots, self.spec.n_action_fields());
        assert!(ty < self.spec.action_types.len(), "action type {ty} is not in the schema");
        assert!(slots.len() <= s, "action has {} slots, the schema allows {s}", slots.len());
        assert!(fields.len() <= g, "action has {} fields, the schema has {g}", fields.len());
        if self.a_type.len() >= self.spec.max_actions {
            if self.overflow.is_none() {
                self.overflow =
                    Some(format!("frame would hold more than max_actions = {} actions", self.spec.max_actions));
            }
            return;
        }
        self.a_type.push(ty as i32);
        self.a_id.push(id);
        self.a_slots.extend_from_slice(slots);
        self.a_slots.resize(self.a_slots.len() + s - slots.len(), -1);
        self.a_fields.extend_from_slice(fields);
        self.a_fields.resize(self.a_fields.len() + g - fields.len(), 0.0);
    }

    // ---- reading ---------------------------------------------------------------------------------

    pub fn count(&self, t: usize) -> usize {
        self.ids[t].len()
    }

    pub fn ids(&self, t: usize) -> &[i32] {
        &self.ids[t]
    }

    /// Fields of every entity of type `t`, row-major (`count(t) * n_fields`).
    pub fn fields(&self, t: usize) -> &[f32] {
        &self.fields[t]
    }

    /// Fields of entity `k` of type `t`.
    pub fn row(&self, t: usize, k: usize) -> &[f32] {
        let nf = self.spec.entity_types[t].fields.len();
        &self.fields[t][k * nf..(k + 1) * nf]
    }

    pub fn n_actions(&self) -> usize {
        self.a_type.len()
    }

    pub fn action_type(&self, a: usize) -> usize {
        self.a_type[a] as usize
    }

    pub fn action_id(&self, a: usize) -> i32 {
        self.a_id[a]
    }

    pub fn action_slots(&self, a: usize) -> &[i32] {
        let s = self.spec.n_slots;
        &self.a_slots[a * s..(a + 1) * s]
    }

    pub fn action_fields(&self, a: usize) -> &[f32] {
        let g = self.spec.n_action_fields();
        &self.a_fields[a * g..(a + 1) * g]
    }

    pub fn is_empty(&self) -> bool {
        self.a_type.is_empty() && self.ids.iter().all(Vec::is_empty)
    }

    // ---- checks ----------------------------------------------------------------------------------

    /// The structural checks `Sim` runs on every frame of a running game: no overflow, between 1 and
    /// `max_actions` actions, `to_play` a seat of this game, every slot in range.
    pub fn check(&self, n_players: usize) -> Result<(), String> {
        if let Some(m) = &self.overflow {
            return Err(m.clone());
        }
        if self.a_type.is_empty() {
            return Err("no legal actions in a running game".into());
        }
        if self.to_play as usize >= n_players {
            return Err(format!("to_play {} is not a seat of this {n_players}-player game", self.to_play));
        }
        let s = self.spec.n_slots;
        for (a, &ty) in self.a_type.iter().enumerate() {
            let at = &self.spec.action_types[ty as usize];
            for (k, &v) in self.a_slots[a * s..(a + 1) * s].iter().enumerate() {
                let ok = match at.slots.get(k) {
                    None => v == -1,
                    Some(sl) => (v == -1 && sl.optional) || (v >= 0 && (v as usize) < self.ids[sl.target].len()),
                };
                if !ok {
                    let slot = at.slots.get(k).map_or("unused", |sl| sl.name.as_str());
                    return Err(format!("action {a} ({}): slot {k} ({slot}) = {v} is out of range", at.name));
                }
            }
        }
        Ok(())
    }

    /// Every rule of protocol section 3.2 (`alphaarena.frames.validate_row`), on top of `check`: ids
    /// within their name lists, fields finite and within their kinds, action ids in range. Slower;
    /// `Sim` runs it with the option `{"validate": true}`, and tests should.
    pub fn validate(&self) -> Result<(), String> {
        for (t, et) in self.spec.entity_types.iter().enumerate() {
            let nf = et.fields.len();
            for (k, &id) in self.ids[t].iter().enumerate() {
                if id < 0 || id as usize >= et.n_ids {
                    return Err(format!("{} {k}: id {id} outside [0, {})", et.name, et.n_ids));
                }
                for (j, f) in et.fields.iter().enumerate() {
                    let x = self.fields[t][k * nf + j];
                    let ok = x.is_finite()
                        && match f.kind {
                            FieldKind::Float => true,
                            FieldKind::Bool => x == 0.0 || x == 1.0,
                            FieldKind::Cat(n) => x == x.round() && x >= 0.0 && (x as usize) < n,
                            FieldKind::Ref(target) => x == x.round() && x >= -1.0 && x < self.ids[target].len() as f32,
                        };
                    if !ok {
                        return Err(format!("{} {k}: field {} = {x} is invalid for {:?}", et.name, f.name, f.kind));
                    }
                }
            }
        }
        for a in 0..self.a_type.len() {
            let at = &self.spec.action_types[self.a_type[a] as usize];
            if self.a_id[a] < 0 || self.a_id[a] as usize >= at.n_ids {
                return Err(format!("action {a} ({}): id {} outside [0, {})", at.name, self.a_id[a], at.n_ids));
            }
            if let Some(x) = self.action_fields(a).iter().find(|x| !x.is_finite()) {
                return Err(format!("action {a} ({}): non-finite field {x}", at.name));
            }
        }
        Ok(())
    }

    // ---- outputs ---------------------------------------------------------------------------------

    /// Writes the frame into row `row` of the caller's buffers.
    ///
    /// # Safety
    /// `b` must hold C-contiguous arrays with more than `row` rows, shaped as in protocol section 4 for
    /// this frame's schema, and no other thread may write that row.
    pub unsafe fn write_row(&self, b: &RawBuffers, row: usize) {
        unsafe {
            *b.to_play.add(row) = self.to_play as i32;
            for (t, et) in self.spec.entity_types.iter().enumerate() {
                let (cap, nf, n) = (et.capacity, et.fields.len(), self.ids[t].len());
                let e = &b.entities[t];
                *e.count.add(row) = n as i32;
                std::ptr::copy_nonoverlapping(self.ids[t].as_ptr(), e.ids.add(row * cap), n);
                std::ptr::copy_nonoverlapping(self.fields[t].as_ptr(), e.fields.add(row * cap * nf), n * nf);
            }
            let (a, s, g, n) =
                (self.spec.max_actions, self.spec.n_slots, self.spec.n_action_fields(), self.a_type.len());
            *b.action_count.add(row) = n as i32;
            std::ptr::copy_nonoverlapping(self.a_type.as_ptr(), b.action_type.add(row * a), n);
            std::ptr::copy_nonoverlapping(self.a_id.as_ptr(), b.action_id.add(row * a), n);
            std::ptr::copy_nonoverlapping(self.a_slots.as_ptr(), b.action_slots.add(row * a * s), n * s);
            std::ptr::copy_nonoverlapping(self.a_fields.as_ptr(), b.action_fields.add(row * a * g), n * g);
        }
    }

    /// Appends the binary frame (section 3.1).
    pub fn write_binary(&self, out: &mut Vec<u8>) {
        let start = out.len();
        let n_types = self.ids.len();
        out.reserve(4 * (HEADER_WORDS + n_types + self.fields.iter().map(Vec::len).sum::<usize>()));
        put_u32(out, FRAME_MAGIC);
        put_u32(out, 0); // byte_length, patched below
        put_u32(out, n_types as u32);
        put_u32(out, self.a_type.len() as u32);
        put_u32(out, self.to_play);
        for ids in &self.ids {
            put_u32(out, ids.len() as u32);
        }
        for t in 0..n_types {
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

    /// Appends the JSON frame (section 7). Every entity type is present; floats use Rust's shortest
    /// round-trip formatting, so they read back as the same float32.
    pub fn write_json(&self, out: &mut String) {
        let (s, g) = (self.spec.n_slots, self.spec.n_action_fields());
        let _ = write!(out, "{{\"to_play\":{},\"entities\":{{", self.to_play);
        for (t, et) in self.spec.entity_types.iter().enumerate() {
            if t > 0 {
                out.push(',');
            }
            let _ = write!(out, "\"{}\":{{\"ids\":", et.name);
            json_ints(out, &self.ids[t]);
            out.push_str(",\"fields\":[");
            let nf = et.fields.len();
            for k in 0..self.ids[t].len() {
                if k > 0 {
                    out.push(',');
                }
                json_floats(out, &self.fields[t][k * nf..(k + 1) * nf]);
            }
            out.push_str("]}");
        }
        out.push_str("},\"actions\":[");
        for a in 0..self.a_type.len() {
            if a > 0 {
                out.push(',');
            }
            let name = &self.spec.action_types[self.a_type[a] as usize].name;
            let _ = write!(out, "{{\"type\":\"{name}\",\"id\":{},\"slots\":", self.a_id[a]);
            json_ints(out, &self.a_slots[a * s..(a + 1) * s]);
            out.push_str(",\"fields\":");
            json_floats(out, &self.a_fields[a * g..(a + 1) * g]);
            out.push('}');
        }
        out.push_str("]}");
    }
}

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

fn json_ints(out: &mut String, v: &[i32]) {
    out.push('[');
    for (i, x) in v.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        let _ = write!(out, "{x}");
    }
    out.push(']');
}

fn json_floats(out: &mut String, v: &[f32]) {
    out.push('[');
    for (i, x) in v.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        let _ = write!(out, "{x:?}");
    }
    out.push(']');
}

/// Base pointers of one entity type's buffers (protocol section 4): `count [n]`, `ids [n, capacity]`,
/// `fields [n, capacity, F]`.
#[derive(Clone, Copy, Debug)]
pub struct RawEntity {
    pub count: *mut i32,
    pub ids: *mut i32,
    pub fields: *mut f32,
}

/// Base pointers of the buffers `encode_into` writes (protocol section 4), C-contiguous with the shapes
/// of `alphaarena.schema.allocate_buffers`.
#[derive(Clone, Debug)]
pub struct RawBuffers {
    pub to_play: *mut i32,
    pub entities: Vec<RawEntity>,
    pub action_count: *mut i32,
    pub action_type: *mut i32,
    pub action_id: *mut i32,
    pub action_slots: *mut i32,
    pub action_fields: *mut f32,
}

// Each call writes disjoint rows, so the buffers can be shared by the threads of one call.
unsafe impl Send for RawBuffers {}
unsafe impl Sync for RawBuffers {}

/// Owned buffers with the protocol's layout, for Rust callers and tests (what `allocate_buffers` gives
/// in Python).
#[derive(Clone, Debug, PartialEq)]
pub struct Buffers {
    pub n: usize,
    pub to_play: Vec<i32>,
    pub count: Vec<Vec<i32>>,
    pub ids: Vec<Vec<i32>>,
    pub fields: Vec<Vec<f32>>,
    pub action_count: Vec<i32>,
    pub action_type: Vec<i32>,
    pub action_id: Vec<i32>,
    pub action_slots: Vec<i32>,
    pub action_fields: Vec<f32>,
}

impl Buffers {
    pub fn new(spec: &Spec, n: usize) -> Buffers {
        let (a, s, g) = (spec.max_actions, spec.n_slots, spec.n_action_fields());
        Buffers {
            n,
            to_play: vec![0; n],
            count: spec.entity_types.iter().map(|_| vec![0; n]).collect(),
            ids: spec.entity_types.iter().map(|t| vec![0; n * t.capacity]).collect(),
            fields: spec.entity_types.iter().map(|t| vec![0.0; n * t.capacity * t.n_fields()]).collect(),
            action_count: vec![0; n],
            action_type: vec![0; n * a],
            action_id: vec![0; n * a],
            action_slots: vec![0; n * a * s],
            action_fields: vec![0.0; n * a * g],
        }
    }

    /// Pointers into these buffers. They stay valid while `self` is neither moved nor resized.
    pub fn raw(&mut self) -> RawBuffers {
        RawBuffers {
            to_play: self.to_play.as_mut_ptr(),
            entities: (0..self.count.len())
                .map(|t| RawEntity {
                    count: self.count[t].as_mut_ptr(),
                    ids: self.ids[t].as_mut_ptr(),
                    fields: self.fields[t].as_mut_ptr(),
                })
                .collect(),
            action_count: self.action_count.as_mut_ptr(),
            action_type: self.action_type.as_mut_ptr(),
            action_id: self.action_id.as_mut_ptr(),
            action_slots: self.action_slots.as_mut_ptr(),
            action_fields: self.action_fields.as_mut_ptr(),
        }
    }
}
