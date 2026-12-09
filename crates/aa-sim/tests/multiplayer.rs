//! The crate on a multiplayer game (`Race`, 2-3 seats): `to_play`, per-seat perspective, scores and
//! scalars, the empty final frame, the three frame formats, snapshots, P7 errors, threads, the C
//! interface and the server.

#![allow(clippy::needless_range_loop)]

mod common;

use std::ffi::c_char;

use aa_sim::sim::EnvState;
use aa_sim::{Buffers, Game, Rng, Sim, spec};
use common::*;

fn sim(n: usize, options: &str) -> Sim<Race> {
    Sim::new(n as i64, options).unwrap()
}

struct Step {
    done: Vec<u8>,
    status: Vec<i8>,
    scores: Vec<f32>,
    scalars: Vec<f32>,
}

fn step(s: &mut Sim<Race>, ids: &[i32], actions: &[i32]) -> Step {
    let n = ids.len();
    let (p, k) = (s.spec().max_players, s.spec().n_scalars());
    let mut o = Step { done: vec![9; n], status: vec![9; n], scores: vec![9.0; n * p], scalars: vec![9.0; n * p * k] };
    s.step_many(ids, actions, &mut o.done, &mut o.status, &mut o.scores, &mut o.scalars).unwrap();
    o
}

#[test]
fn schema_declares_players_and_validates() {
    let sp = spec::<Race>();
    assert_eq!((sp.min_players, sp.max_players, sp.n_scalars(), sp.n_slots, sp.n_action_fields()), (2, 3, 2, 1, 1));
    assert_eq!(
        sp.settings.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(),
        ["players", "target", "panic_at", "spill"]
    );
    let v: serde_json::Value = serde_json::from_str(&sp.json).unwrap();
    assert_eq!(v["players"], serde_json::json!({"min": 2, "max": 3}));
    assert_eq!(v["protocol_version"], 2);
    // Settings: players picks the seat count; unknown settings and values out of range are call errors.
    let mut s = sim(2, "{}");
    s.reset_many(&[0, 1], &[1, 2], r#"{"players": 2}"#).unwrap();
    assert_eq!(s.game(0).unwrap().unwrap().players, 2);
    s.reset_many(&[0], &[1], "").unwrap();
    assert_eq!(s.game(0).unwrap().unwrap().players, 3);
    for bad in [r#"{"players": 4}"#, r#"{"players": 2.5}"#, r#"{"colour": 1}"#, "[1]", "{"] {
        assert!(s.reset_many(&[0], &[1], bad).is_err(), "{bad}");
    }
    assert!(s.reset_many(&[0, 0], &[1, 2], "{}").unwrap_err().contains("twice"));
}

#[test]
fn to_play_rotates_and_frames_are_from_the_acting_seat() {
    let mut s = sim(1, r#"{"validate": true}"#);
    s.reset_many(&[0], &[7], r#"{"target": 60}"#).unwrap();
    let mut seen = [false; 3];
    for _ in 0..12 {
        let g = s.game(0).unwrap().unwrap().clone();
        let f = s.frame(0).unwrap();
        assert_eq!(f.to_play(), g.to_play);
        seen[g.to_play] = true;
        // Seat rows are relative to the acting seat; row 0 carries its own secret.
        assert_eq!(f.count(T_SEAT), 3);
        for rel in 0..3 {
            let row = f.row(T_SEAT, rel);
            assert_eq!(row[0], rel as f32);
            assert_eq!(row[2], g.secret[g.seat_of(rel)] as f32);
        }
        // Poke slots point at seat rows 1 and 2 (the other seats).
        let pokes: Vec<i32> =
            (0..f.n_actions()).filter(|&a| f.action_type(a) == A_POKE).map(|a| f.action_slots(a)[0]).collect();
        assert_eq!(pokes, [1, 2]);
        let o = step(&mut s, &[0], &[2]); // poke the next seat
        assert_eq!((o.done[0], o.status[0]), (0, 0));
        assert!(o.scores.iter().chain(&o.scalars).all(|&x| x == 0.0), "outcomes are 0 while the game runs");
        let after = s.game(0).unwrap().unwrap();
        assert_eq!(after.pokes[(g.to_play + 1) % 3], g.pokes[(g.to_play + 1) % 3] + 1);
    }
    assert_eq!(seen, [true; 3]);
}

/// Plays every env to the end with random legal actions, comparing encode_into, binary and JSON
/// frames at every step. Returns (done, status, scores, scalars) per env at its end.
fn play_out(s: &mut Sim<Race>, ids: &[i32], seed: u64) -> Vec<(u8, i8, Vec<f32>, Vec<f32>)> {
    let sp = s.spec();
    let (p, k) = (sp.max_players, sp.n_scalars());
    let n = ids.len();
    let mut r = Rng::new(seed);
    let mut finals = vec![(0u8, 0i8, vec![], vec![]); n];
    let mut live: Vec<usize> = (0..n).collect();
    let (mut a, mut b, mut c) = (Buffers::new(sp, n), Buffers::new(sp, n), Buffers::new(sp, n));
    while !live.is_empty() {
        let lids: Vec<i32> = live.iter().map(|&i| ids[i]).collect();
        let m = lids.len();
        unsafe { s.encode_into(&lids, &a.raw()).unwrap() };
        decode_batch(sp, &s.encode_frames(&lids).unwrap(), &mut b);
        let js: serde_json::Value = serde_json::from_str(&s.encode_json(&lids).unwrap()).unwrap();
        for row in 0..m {
            json_into(sp, &js[row], &mut c, row);
        }
        assert_eq!(rows_differ(sp, &a, &b, m), Vec::<String>::new());
        assert_eq!(rows_differ(sp, &a, &c, m), Vec::<String>::new());
        let acts: Vec<i32> = (0..m).map(|i| r.below(a.action_count[i] as u32) as i32).collect();
        let o = step(s, &lids, &acts);
        let mut next = Vec::new();
        for (j, &i) in live.iter().enumerate() {
            if o.done[j] == 1 {
                finals[i] = (
                    1,
                    o.status[j],
                    o.scores[j * p..(j + 1) * p].to_vec(),
                    o.scalars[j * p * k..(j + 1) * p * k].to_vec(),
                );
            } else {
                next.push(i);
            }
        }
        live = next;
    }
    finals
}

#[test]
fn scores_and_scalars_per_seat_and_the_empty_final_frame() {
    let n = 300;
    let mut s = sim(n, r#"{"validate": true}"#);
    let ids: Vec<i32> = (0..n as i32).collect();
    let (two, three): (Vec<i32>, Vec<i32>) = ids.iter().partition(|&&e| e % 2 == 0);
    s.reset_many(&two, &two.iter().map(|&e| e as u64).collect::<Vec<_>>(), r#"{"players": 2, "target": 25}"#).unwrap();
    s.reset_many(&three, &three.iter().map(|&e| e as u64).collect::<Vec<_>>(), r#"{"target": 25}"#).unwrap();
    let finals = play_out(&mut s, &ids, 11);
    let (mut ties, mut losses) = (0, 0);
    for (i, (done, status, scores, scalars)) in finals.iter().enumerate() {
        assert_eq!((*done, *status), (1, 0));
        let g = s.game(i as i32).unwrap().unwrap();
        let np = g.players;
        assert_eq!(scores[np..].iter().sum::<f32>(), 0.0, "seats past the player count are 0");
        assert!((scores.iter().sum::<f32>() - 1.0).abs() < 1e-6, "{scores:?}");
        match g.loser {
            Some(l) => {
                losses += 1;
                assert_eq!(scores[l], 0.0);
                let share = 1.0 / (np - 1) as f32;
                assert!((0..np).filter(|&x| x != l).all(|x| scores[x] == share), "{scores:?}");
            }
            None => {
                ties += 1;
                assert!(scores[..np].iter().all(|&x| x == 1.0 / np as f32));
            }
        }
        for seat in 0..3 {
            let row = &scalars[seat * 2..seat * 2 + 2];
            if seat < np {
                assert_eq!(row, [g.moves[seat] as f32, g.total as f32]);
            } else {
                assert_eq!(row, [0.0, 0.0]);
            }
        }
        assert_eq!(s.state(i as i32).unwrap(), EnvState::Over);
    }
    assert!(ties > 0 && losses > 0, "ties {ties}, losses {losses}");

    // Finished games have empty frames in every format: to_play 0, no entities, no actions.
    let sp = s.spec();
    let mut b = Buffers::new(sp, n);
    b.to_play.fill(5);
    unsafe { s.encode_into(&ids, &b.raw()).unwrap() };
    assert!(b.to_play.iter().all(|&x| x == 0) && b.action_count.iter().all(|&x| x == 0));
    assert!(b.count.iter().all(|c| c.iter().all(|&x| x == 0)));
    let bin = s.encode_frames(&[0]).unwrap();
    let nt = sp.entity_types.len();
    assert_eq!(bin.len(), 4 + 4 * (5 + nt));
    assert_eq!(&bin[4 + 12..4 + 20], &[0u8; 8], "n_actions and to_play are 0");
    assert_eq!(
        s.encode_json(&[0]).unwrap(),
        r#"[{"to_play":0,"entities":{"seat":{"ids":[],"fields":[]},"total":{"ids":[],"fields":[]},"mark":{"ids":[],"fields":[]}},"actions":[]}]"#
    );
}

#[test]
fn game_errors_end_only_that_game() {
    let mut s = sim(6, "{}");
    s.reset_many(&[0, 1, 2], &[1, 2, 3], "{}").unwrap();
    s.reset_many(&[3], &[4], r#"{"panic_at": 2}"#).unwrap();
    s.reset_many(&[4], &[5], r#"{"spill": 1}"#).unwrap();
    // 0: index past the end; 1: fine; 2: negative; 3: fine (panics next move); 5: never reset.
    let o = step(&mut s, &[0, 1, 2, 3, 5], &[99, 0, -1, 0, 0]);
    assert_eq!(o.done, [1, 0, 1, 0, 1]);
    assert_eq!(o.status, [-1, 0, -1, 0, -1]);
    assert!(s.last_error(0).unwrap().unwrap().contains("invalid action index 99"));
    assert!(s.last_error(2).unwrap().unwrap().contains("invalid action index -1"));
    assert!(s.last_error(5).unwrap().unwrap().contains("never reset"));
    assert_eq!(s.last_error(1).unwrap(), None);
    // A panic in the rules.
    let o = step(&mut s, &[3], &[0]);
    assert_eq!((o.done[0], o.status[0]), (1, -1));
    assert!(s.last_error(3).unwrap().unwrap().contains("rules bug on move 2"));
    // A frame over capacity: the third mark does not fit (capacity 2).
    let spill = s.frame(4).unwrap().n_actions() as i32 - 1;
    for k in 0..3 {
        let o = step(&mut s, &[4], &[spill]);
        assert_eq!((o.done[0], o.status[0]), if k < 2 { (0, 0) } else { (1, -1) });
    }
    assert!(s.last_error(4).unwrap().unwrap().contains("more than 2 \"mark\" entities"));
    // Stepping a finished game; the first error is kept.
    let o = step(&mut s, &[0, 4], &[0, 0]);
    assert_eq!((o.done, o.status), (vec![1, 1], vec![-1, -1]));
    assert!(s.last_error(0).unwrap().unwrap().contains("invalid action index 99"));
    assert!(s.describe(3).unwrap().contains("ERROR"));
    assert!(s.describe(5).unwrap().contains("never reset"));
    assert_eq!(Sim::<Race>::new(1, "{}").unwrap().describe(0).unwrap(), "env not reset");
    // Failed games have empty frames; a reset clears the error.
    assert!(s.frame(0).unwrap().is_empty());
    s.reset_many(&[0], &[1], "{}").unwrap();
    assert_eq!(s.last_error(0).unwrap(), None);
    // Call errors change nothing.
    let mut d = [0u8; 1];
    let mut st = [0i8; 1];
    assert!(s.step_many(&[9], &[0], &mut d, &mut st, &mut [0.0; 3], &mut [0.0; 6]).is_err());
    assert!(s.step_many(&[1], &[0], &mut d, &mut st, &mut [0.0; 2], &mut [0.0; 6]).unwrap_err().contains("scores"));
    assert!(Sim::<Race>::new(0, "{}").is_err() && Sim::<Race>::new(1, r#"{"x": 1}"#).is_err());
}

#[test]
fn snapshots_restore_into_any_env_many_times() {
    let mut s = sim(4, "{}");
    s.reset_many(&[0], &[42], r#"{"target": 20}"#).unwrap();
    for _ in 0..5 {
        step(&mut s, &[0], &[2]);
    }
    let mut h = [0u64];
    s.snapshot_many(&[0], &mut h).unwrap();
    assert_ne!(h[0], 0);
    let at = s.encode_frames(&[0]).unwrap();
    let script = [0, 1, 0, 0, 1, 1, 0, 1, 1, 1, 1, 0, 1, 1, 1, 1, 1, 1];
    let run = |s: &mut Sim<Race>, e: i32| -> Vec<(Vec<u8>, Vec<f32>)> {
        let mut out = vec![];
        for &a in &script {
            if s.state(e).unwrap() != EnvState::Running {
                break;
            }
            let o = step(s, &[e], &[a]);
            out.push((s.encode_frames(&[e]).unwrap(), o.scores));
        }
        out
    };
    let want = run(&mut s, 0);
    assert_eq!(s.state(0).unwrap(), EnvState::Over);
    for e in [1, 2, 0, 1, 3] {
        s.restore_many(&[e], &h).unwrap();
        assert_eq!(s.encode_frames(&[e]).unwrap(), at);
        assert_eq!(run(&mut s, e), want);
    }
    s.release_many(&h).unwrap();
    assert!(s.restore_many(&[0], &h).unwrap_err().contains("unknown snapshot handle"));
    assert!(s.release_many(&h).is_err());
    assert_eq!(s.n_snapshots(), 0);
}

#[test]
fn deterministic_across_instances_and_threads() {
    let n = 400;
    let ids: Vec<i32> = (0..n).collect();
    let seeds: Vec<u64> = (0..n as u64).map(|x| x * 3 + 1).collect();
    let mut a = sim(n as usize, "{}");
    let mut b = sim(n as usize, r#"{"threads": 4}"#);
    a.reset_many(&ids, &seeds, r#"{"target": 30}"#).unwrap();
    b.reset_many(&ids, &seeds, r#"{"target": 30}"#).unwrap();
    let mut r = Rng::new(5);
    for _ in 0..40 {
        let acts: Vec<i32> = (0..n).map(|_| r.below(2) as i32).collect();
        let (x, y) = (step(&mut a, &ids, &acts), step(&mut b, &ids, &acts));
        assert_eq!((x.done, x.status, x.scores, x.scalars), (y.done, y.status, y.scores, y.scalars));
        assert_eq!(a.encode_frames(&ids).unwrap(), b.encode_frames(&ids).unwrap());
        let (mut ra, mut rb) = (vec![0; n as usize], vec![0; n as usize]);
        a.reference_actions(&ids, &mut ra).unwrap();
        b.reference_actions(&ids, &mut rb).unwrap();
        assert_eq!(ra, rb);
    }
    let sp = a.spec();
    let (mut ba, mut bb) = (Buffers::new(sp, n as usize), Buffers::new(sp, n as usize));
    unsafe {
        a.encode_into(&ids, &ba.raw()).unwrap();
        b.encode_into(&ids, &bb.raw()).unwrap();
    }
    assert_eq!(ba, bb);
}

#[test]
fn reference_bot_plays_for_the_seat_to_play() {
    let mut s = sim(50, "{}");
    let ids: Vec<i32> = (0..50).collect();
    s.reset_many(&ids, &(0..50).collect::<Vec<u64>>(), "{}").unwrap();
    let mut out = vec![0i32; 50];
    for _ in 0..60 {
        s.reference_actions(&ids, &mut out).unwrap();
        let live: Vec<usize> = (0..50).filter(|&i| s.state(i as i32).unwrap() == EnvState::Running).collect();
        for i in 0..50 {
            assert_eq!(out[i] == -1, !live.contains(&i));
        }
        if live.is_empty() {
            break;
        }
        let l: Vec<i32> = live.iter().map(|&i| i as i32).collect();
        let a: Vec<i32> = live.iter().map(|&i| out[i]).collect();
        step(&mut s, &l, &a);
    }
    assert!(ids.iter().all(|&e| s.state(e).unwrap() == EnvState::Over));
}

// ---- C interface ---------------------------------------------------------------------------------

aa_sim::export_c_abi!(Race);

fn c_text(f: impl Fn(*mut c_char, i64) -> i64) -> Option<String> {
    let need = f(std::ptr::null_mut(), 0);
    assert!(need >= 0);
    if need == 0 {
        return None;
    }
    let mut buf = vec![0u8; need as usize + 1];
    assert_eq!(f(buf.as_mut_ptr() as *mut c_char, buf.len() as i64), need);
    Some(String::from_utf8(buf[..need as usize].to_vec()).unwrap())
}

#[test]
fn c_interface_round_trip() {
    use aa_sim::capi::{AaBuffers, AaEntityBuffers};
    unsafe {
        assert_eq!(c_text(|o, c| aa_schema(o, c)).unwrap(), spec::<Race>().json);
        assert!(aa_new(0, std::ptr::null()).is_null());
        assert!(c_text(|o, c| aa_last_error(std::ptr::null_mut(), -1, o, c)).unwrap().contains("n_envs"));
        let sim = aa_new(3, c"{}".as_ptr());
        assert!(!sim.is_null());
        let ids = [0i32, 1, 2];
        assert_eq!(aa_reset_many(sim, 3, ids.as_ptr(), [5u64, 6, 7].as_ptr(), c"{\"players\": 2}".as_ptr()), 0);
        assert_ne!(aa_reset_many(sim, 1, ids.as_ptr(), [5u64].as_ptr(), c"{\"nope\": 1}".as_ptr()), 0);
        assert!(c_text(|o, c| aa_last_error(sim, -1, o, c)).unwrap().contains("unknown setting"));

        let sp = spec::<Race>();
        let mut b = Buffers::new(sp, 3);
        let ents: Vec<AaEntityBuffers> = (0..sp.entity_types.len())
            .map(|t| AaEntityBuffers {
                count: b.count[t].as_mut_ptr(),
                ids: b.ids[t].as_mut_ptr(),
                fields: b.fields[t].as_mut_ptr(),
            })
            .collect();
        let cb = AaBuffers {
            to_play: b.to_play.as_mut_ptr(),
            entities: ents.as_ptr(),
            action_count: b.action_count.as_mut_ptr(),
            action_type: b.action_type.as_mut_ptr(),
            action_id: b.action_id.as_mut_ptr(),
            action_slots: b.action_slots.as_mut_ptr(),
            action_fields: b.action_fields.as_mut_ptr(),
        };
        assert_eq!(aa_encode_into(sim, 3, ids.as_ptr(), &cb), 0);
        assert_eq!(b.count[T_SEAT], [2, 2, 2]);
        assert!(b.action_count.iter().all(|&c| c == 3)); // add 1, add 2, poke the other seat

        let (mut done, mut status, mut scores, mut scalars) = ([0u8; 3], [0i8; 3], [0f32; 9], [0f32; 18]);
        let r = aa_step_many(
            sim,
            3,
            ids.as_ptr(),
            [0, 500, 1].as_ptr(),
            done.as_mut_ptr(),
            status.as_mut_ptr(),
            scores.as_mut_ptr(),
            scalars.as_mut_ptr(),
        );
        assert_eq!(r, 0);
        assert_eq!((done, status), ([0, 1, 0], [0, -1, 0]));
        assert!(c_text(|o, c| aa_last_error(sim, 1, o, c)).unwrap().contains("invalid action index 500"));
        assert_eq!(c_text(|o, c| aa_last_error(sim, 0, o, c)), None);
        let frames = c_text(|o, c| aa_encode_json(sim, 3, ids.as_ptr(), o, c)).unwrap();
        assert!(frames.starts_with("[{\"to_play\":"));
        assert!(aa_encode_frames(sim, 3, ids.as_ptr(), std::ptr::null_mut(), 0) > 0);

        let mut h = [0u64; 1];
        assert_eq!(aa_snapshot_many(sim, 1, ids.as_ptr(), h.as_mut_ptr()), 0);
        assert_eq!(aa_restore_many(sim, 1, [2].as_ptr(), h.as_ptr()), 0);
        assert_eq!(aa_release_many(sim, 1, h.as_ptr()), 0);
        assert_ne!(aa_release_many(sim, 1, h.as_ptr()), 0);
        let mut out = [0i32; 3];
        assert_eq!(aa_reference_actions(sim, 3, ids.as_ptr(), out.as_mut_ptr()), 0);
        assert_eq!(out[1], -1);
        assert!(c_text(|o, c| aa_describe(sim, 0, o, c)).unwrap().contains("to play"));
        assert!(aa_describe(sim, 7, std::ptr::null_mut(), 0) < 0);
        aa_free(sim);
    }
}

// ---- server ----------------------------------------------------------------------------------------

struct Client {
    input: Vec<u8>,
}

impl Client {
    fn call(&mut self, op: u32, payload: &[u8]) {
        self.input.extend_from_slice(&(4 + payload.len() as u32).to_le_bytes());
        self.input.extend_from_slice(&op.to_le_bytes());
        self.input.extend_from_slice(payload);
    }
}

fn responses(mut out: &[u8]) -> Vec<(u32, Vec<u8>)> {
    let mut r = vec![];
    while !out.is_empty() {
        let len = u32::from_le_bytes(out[..4].try_into().unwrap()) as usize;
        let status = u32::from_le_bytes(out[4..8].try_into().unwrap());
        r.push((status, out[8..4 + len].to_vec()));
        out = &out[4 + len..];
    }
    r
}

fn le<T: Copy>(v: &[T], f: impl Fn(T) -> [u8; 4]) -> Vec<u8> {
    v.iter().flat_map(|&x| f(x)).collect()
}

#[test]
fn server_speaks_protocol_6() {
    use aa_sim::server::op;
    let mut c = Client { input: vec![] };
    let n = 2u32;
    let ids = le(&[0i32, 1], i32::to_le_bytes);
    c.call(op::SCHEMA, &[]);
    c.call(op::ENCODE, &[1, 0, 0, 0, 0, 0, 0, 0]); // before NEW: an error
    c.call(op::NEW, &[&n.to_le_bytes()[..], b"{}"].concat());
    let seeds: Vec<u8> = [3u64, 4].iter().flat_map(|x| x.to_le_bytes()).collect();
    c.call(op::RESET, &[&n.to_le_bytes()[..], &seeds, &ids, br#"{"players": 3}"#].concat());
    c.call(op::STEP, &[&n.to_le_bytes()[..], &ids, &le(&[0i32, 77], i32::to_le_bytes)].concat());
    c.call(op::STEP_ENCODE, &[&n.to_le_bytes()[..], &ids, &le(&[1i32, 0], i32::to_le_bytes)].concat());
    c.call(op::LAST_ERROR, &le(&[1i32], i32::to_le_bytes));
    c.call(op::SNAPSHOT, &[&1u32.to_le_bytes()[..], &le(&[0i32], i32::to_le_bytes)].concat());
    c.call(op::REFERENCE, &[&n.to_le_bytes()[..], &ids].concat());
    c.call(op::ENCODE_JSON, &[&1u32.to_le_bytes()[..], &le(&[0i32], i32::to_le_bytes)].concat());
    c.call(op::DESCRIBE, &le(&[0i32], i32::to_le_bytes));
    c.call(99, &[]);
    c.call(op::CLOSE, &[]);
    c.call(op::SCHEMA, &[]); // after CLOSE: never answered
    let mut out = Vec::new();
    aa_sim::server::serve::<Race>(&c.input[..], &mut out).unwrap();
    let r = responses(&out);
    assert_eq!(r.len(), 13);
    assert_eq!(r[0], (0, spec::<Race>().json.clone().into_bytes()));
    assert_eq!(r[1].0, 1);
    assert!(String::from_utf8_lossy(&r[1].1).contains("NEW"));
    assert_eq!((r[2].0, r[3].0), (0, 0));
    // STEP: i32 done[2], i32 status[2], f32 scores[2*3], f32 scalars[2*3*2]
    let step = &r[4].1;
    assert_eq!(step.len(), 4 * (2 + 2 + 6 + 12));
    let words: Vec<i32> = step.chunks(4).map(|w| i32::from_le_bytes(w.try_into().unwrap())).collect();
    assert_eq!(&words[..4], &[0, 1, 0, -1]);
    // STEP_ENCODE: the STEP response, then a frame batch of 2 frames (env 1 is empty).
    let se = &r[5].1;
    let batch = &se[4 * (2 + 2 + 6 + 12)..];
    assert_eq!(u32::from_le_bytes(batch[..4].try_into().unwrap()), 2);
    let mut b = Buffers::new(spec::<Race>(), 2);
    decode_batch(spec::<Race>(), batch, &mut b);
    assert_eq!(b.count[T_SEAT], [3, 0]);
    assert!(String::from_utf8_lossy(&r[6].1).contains("invalid action index 77"));
    assert_eq!(&r[7].1[..4], &1u32.to_le_bytes());
    assert_ne!(u64::from_le_bytes(r[7].1[4..12].try_into().unwrap()), 0);
    assert_eq!(i32::from_le_bytes(r[8].1[4..8].try_into().unwrap()), -1);
    assert!(String::from_utf8_lossy(&r[9].1).starts_with("[{\"to_play\":"));
    assert!(String::from_utf8_lossy(&r[10].1).contains("to play"));
    assert_eq!(r[11].0, 1);
    assert_eq!(r[12], (0, vec![]));
}

#[test]
fn race_is_a_game() {
    // The trait's defaults and helpers used directly.
    let s = spec::<Race>();
    let settings = s.parse_settings(r#"{"players": 2, "target": 3}"#).unwrap();
    let mut g = Race::new(1, &settings);
    assert_eq!((g.players, g.target), (2, 3));
    while !g.is_over() {
        g.step(1);
    }
    let (mut sc, mut sl) = ([0f32; 3], [0f32; 6]);
    g.outcome(&mut aa_sim::Outcome::new(&mut sc, &mut sl, 2));
    assert_eq!(sc.iter().sum::<f32>(), 1.0);
}
