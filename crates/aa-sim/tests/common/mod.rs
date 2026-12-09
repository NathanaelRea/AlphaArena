//! Test helpers: `Race`, a tiny multiplayer game, and decoders that read binary and JSON frames back
//! into `Buffers`, so the three frame formats can be compared.
#![allow(dead_code)]

use aa_sim::frame::{FRAME_MAGIC, HEADER_WORDS};
use aa_sim::schema::{ActionType, EntityType, Field, Schema, Setting};
use aa_sim::{Buffers, Frame, Game, Outcome, Rng, Settings, Spec};
use serde_json::Value;

/// Race to a target: seats take turns adding 1 or 2 to a shared total; the seat that reaches the target
/// loses and the others share the win. After `max_moves` moves without that, every seat shares the
/// result (a tie). Each seat holds a secret number only it sees (the others' are privileged).
///
/// Test hooks: setting `panic_at` panics in `step` on that move; action `spill` (available when setting
/// `spill` is 1) adds a `mark` entity, and the third one overflows the frame.
#[derive(Clone, Debug)]
pub struct Race {
    pub players: usize,
    pub target: i32,
    pub max_moves: u32,
    pub panic_at: u32,
    pub spill: bool,
    pub total: i32,
    pub to_play: usize,
    pub moves: Vec<u32>,
    pub pokes: Vec<u32>,
    pub secret: Vec<i32>,
    pub marks: u32,
    pub loser: Option<usize>,
    pub n_moves: u32,
    pub rng: Rng,
    acts: Vec<Act>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Act {
    Add(i32),
    Poke(usize),
    Spill,
}

pub const T_SEAT: usize = 0;
pub const T_TOTAL: usize = 1;
pub const T_MARK: usize = 2;
pub const A_ADD: usize = 0;
pub const A_POKE: usize = 1;
pub const A_SPILL: usize = 2;

impl Race {
    fn refresh(&mut self) {
        self.acts.clear();
        if self.is_over() {
            return;
        }
        self.acts.push(Act::Add(1));
        self.acts.push(Act::Add(2));
        for r in 1..self.players {
            self.acts.push(Act::Poke(r));
        }
        if self.spill {
            self.acts.push(Act::Spill);
        }
    }

    pub fn seat_of(&self, rel: usize) -> usize {
        (self.to_play + rel) % self.players
    }
}

impl Game for Race {
    fn schema() -> Value {
        Schema::new("race", "1")
            .all_capabilities()
            .name_list("amount", ["one", "two"])
            .players(2, 3)
            .setting(Setting::int("target", 3, 60, 10))
            .setting(Setting::int("panic_at", 0, 1000, 0))
            .setting(Setting::int("spill", 0, 1, 0))
            .entity(EntityType::new("seat", 3).fields([
                Field::cat_size("rel", 3).describe("0 = the acting seat, 1 = next in turn order, ..."),
                Field::float("moves").no_norm(),
                Field::float("secret").no_norm().privileged(),
            ]))
            .entity(EntityType::new("total", 1).field(Field::float("value").scale(10.0)))
            .entity(EntityType::new("mark", 2).field(Field::boolean("on")))
            .action_field(Field::float("new_total").hint("previews"))
            .action(ActionType::new("add").names("amount"))
            .action(ActionType::new("poke").slot("seat", "seat"))
            .action(ActionType::new("spill"))
            .max_actions(6)
            .scalars(["moves", "final_total"])
            .build()
    }

    fn new(seed: u64, s: &Settings) -> Race {
        let players = s.players();
        let mut rng = Rng::new(seed);
        let secret = (0..players).map(|_| rng.range(1, 9)).collect();
        let mut g = Race {
            players,
            target: s.int("target") as i32,
            max_moves: 40,
            panic_at: s.int("panic_at") as u32,
            spill: s.int("spill") == 1,
            total: 0,
            to_play: rng.below(players as u32) as usize,
            moves: vec![0; players],
            pokes: vec![0; players],
            secret,
            marks: 0,
            loser: None,
            n_moves: 0,
            rng,
            acts: Vec::new(),
        };
        g.refresh();
        g
    }

    fn n_actions(&self) -> usize {
        self.acts.len()
    }

    fn step(&mut self, action: usize) {
        self.n_moves += 1;
        if self.n_moves == self.panic_at {
            panic!("rules bug on move {}", self.n_moves);
        }
        let me = self.to_play;
        self.moves[me] += 1;
        match self.acts[action] {
            Act::Add(k) => {
                self.total += k;
                if self.total >= self.target {
                    self.loser = Some(me);
                }
            }
            Act::Poke(r) => {
                let s = self.seat_of(r);
                self.pokes[s] += 1;
            }
            Act::Spill => self.marks += 1,
        }
        self.to_play = (self.to_play + 1) % self.players;
        self.refresh();
    }

    fn is_over(&self) -> bool {
        self.loser.is_some() || self.n_moves >= self.max_moves
    }

    fn to_play(&self) -> usize {
        self.to_play
    }

    fn outcome(&self, out: &mut Outcome) {
        let winners: Vec<usize> = (0..self.players).filter(|&s| Some(s) != self.loser).collect();
        out.share(&winners);
        for s in 0..self.players {
            out.set_scalars(s, &[self.moves[s] as f32, self.total as f32]);
        }
    }

    fn encode(&self, f: &mut Frame) {
        for rel in 0..self.players {
            let s = self.seat_of(rel);
            f.entity(T_SEAT, 0, &[rel as f32, self.moves[s] as f32, self.secret[s] as f32]);
        }
        f.entity(T_TOTAL, 0, &[self.total as f32]);
        for _ in 0..self.marks {
            f.entity(T_MARK, 0, &[1.0]);
        }
        for a in &self.acts {
            match *a {
                Act::Add(k) => f.action(A_ADD, k - 1, &[], &[(self.total + k) as f32]),
                Act::Poke(r) => f.action(A_POKE, 0, &[r as i32], &[self.total as f32]),
                Act::Spill => f.action(A_SPILL, 0, &[], &[]),
            }
        }
    }

    fn reference_action(&self) -> Option<usize> {
        // Add 2 unless that loses; then poke the next seat.
        Some(if self.total + 2 >= self.target { 2 } else { 1 })
    }

    fn describe(&self) -> String {
        format!("seat {} to play, total {}/{}\n", self.to_play, self.total, self.target)
    }
}

// ---- decoding frames back into buffers ------------------------------------------------------------

fn u32_at(d: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(d[o..o + 4].try_into().unwrap())
}

/// Decodes one binary frame at `offset` into row `row`; returns the offset after it.
pub fn decode_binary(spec: &Spec, d: &[u8], offset: usize, b: &mut Buffers, row: usize) -> usize {
    assert_eq!(u32_at(d, offset), FRAME_MAGIC);
    let len = u32_at(d, offset + 4) as usize;
    let nt = u32_at(d, offset + 8) as usize;
    assert_eq!(nt, spec.entity_types.len());
    let na = u32_at(d, offset + 12) as usize;
    b.to_play[row] = u32_at(d, offset + 16) as i32;
    let mut p = offset + 4 * HEADER_WORDS;
    let counts: Vec<usize> = (0..nt).map(|t| u32_at(d, p + 4 * t) as usize).collect();
    p += 4 * nt;
    let i32s = |p: &mut usize, n: usize| -> Vec<i32> {
        let v = (0..n).map(|k| i32::from_le_bytes(d[*p + 4 * k..*p + 4 * k + 4].try_into().unwrap())).collect();
        *p += 4 * n;
        v
    };
    let f32s = |p: &mut usize, n: usize| -> Vec<f32> {
        let v = (0..n).map(|k| f32::from_le_bytes(d[*p + 4 * k..*p + 4 * k + 4].try_into().unwrap())).collect();
        *p += 4 * n;
        v
    };
    for (t, et) in spec.entity_types.iter().enumerate() {
        let (c, cap, nf) = (counts[t], et.capacity, et.n_fields());
        b.count[t][row] = c as i32;
        let ids = i32s(&mut p, c);
        b.ids[t][row * cap..row * cap + c].copy_from_slice(&ids);
        let fs = f32s(&mut p, c * nf);
        b.fields[t][row * cap * nf..row * cap * nf + c * nf].copy_from_slice(&fs);
    }
    let (a, s, g) = (spec.max_actions, spec.n_slots, spec.n_action_fields());
    b.action_count[row] = na as i32;
    let ty = i32s(&mut p, na);
    b.action_type[row * a..row * a + na].copy_from_slice(&ty);
    let id = i32s(&mut p, na);
    b.action_id[row * a..row * a + na].copy_from_slice(&id);
    let sl = i32s(&mut p, na * s);
    b.action_slots[row * a * s..row * a * s + na * s].copy_from_slice(&sl);
    let fl = f32s(&mut p, na * g);
    b.action_fields[row * a * g..row * a * g + na * g].copy_from_slice(&fl);
    assert_eq!(p - offset, len, "frame length");
    p
}

/// Decodes a frame batch into rows 0..n.
pub fn decode_batch(spec: &Spec, d: &[u8], b: &mut Buffers) -> usize {
    let n = u32_at(d, 0) as usize;
    let mut p = 4;
    for row in 0..n {
        p = decode_binary(spec, d, p, b, row);
    }
    assert_eq!(p, d.len());
    n
}

/// Writes a JSON frame into row `row`.
pub fn json_into(spec: &Spec, v: &Value, b: &mut Buffers, row: usize) {
    b.to_play[row] = v.get("to_play").and_then(Value::as_i64).unwrap_or(0) as i32;
    for (t, et) in spec.entity_types.iter().enumerate() {
        let e = &v["entities"][&et.name];
        let ids = e["ids"].as_array().map_or(&[][..], |x| x.as_slice());
        let (cap, nf) = (et.capacity, et.n_fields());
        b.count[t][row] = ids.len() as i32;
        for (k, id) in ids.iter().enumerate() {
            b.ids[t][row * cap + k] = id.as_i64().unwrap() as i32;
            for (j, x) in e["fields"][k].as_array().unwrap().iter().enumerate() {
                b.fields[t][(row * cap + k) * nf + j] = x.as_f64().unwrap() as f32;
            }
        }
    }
    let (a, s, g) = (spec.max_actions, spec.n_slots, spec.n_action_fields());
    let acts = v["actions"].as_array().unwrap();
    b.action_count[row] = acts.len() as i32;
    for (k, x) in acts.iter().enumerate() {
        let ty = spec.action_type_index(x["type"].as_str().unwrap()).unwrap();
        b.action_type[row * a + k] = ty as i32;
        b.action_id[row * a + k] = x["id"].as_i64().unwrap() as i32;
        for (j, v) in x["slots"].as_array().unwrap().iter().enumerate() {
            b.action_slots[(row * a + k) * s + j] = v.as_i64().unwrap() as i32;
        }
        for (j, v) in x["fields"].as_array().unwrap().iter().enumerate() {
            b.action_fields[(row * a + k) * g + j] = v.as_f64().unwrap() as f32;
        }
    }
}

/// Differences between rows `0..n` of two buffers, within the counts.
pub fn rows_differ(spec: &Spec, x: &Buffers, y: &Buffers, n: usize) -> Vec<String> {
    let mut bad = Vec::new();
    for row in 0..n {
        if x.to_play[row] != y.to_play[row] {
            bad.push(format!("row {row}: to_play"));
        }
        for (t, et) in spec.entity_types.iter().enumerate() {
            let c = x.count[t][row] as usize;
            if c != y.count[t][row] as usize {
                bad.push(format!("row {row}: {}.count", et.name));
                continue;
            }
            let (cap, nf) = (et.capacity, et.n_fields());
            if x.ids[t][row * cap..row * cap + c] != y.ids[t][row * cap..row * cap + c] {
                bad.push(format!("row {row}: {}.ids", et.name));
            }
            let r = row * cap * nf..row * cap * nf + c * nf;
            if x.fields[t][r.clone()] != y.fields[t][r] {
                bad.push(format!("row {row}: {}.fields", et.name));
            }
        }
        let na = x.action_count[row] as usize;
        if na != y.action_count[row] as usize {
            bad.push(format!("row {row}: actions.count"));
            continue;
        }
        let (a, s, g) = (spec.max_actions, spec.n_slots, spec.n_action_fields());
        if x.action_type[row * a..row * a + na] != y.action_type[row * a..row * a + na]
            || x.action_id[row * a..row * a + na] != y.action_id[row * a..row * a + na]
            || x.action_slots[row * a * s..(row * a + na) * s] != y.action_slots[row * a * s..(row * a + na) * s]
            || x.action_fields[row * a * g..(row * a + na) * g] != y.action_fields[row * a * g..(row * a + na) * g]
        {
            bad.push(format!("row {row}: actions"));
        }
    }
    bad
}
