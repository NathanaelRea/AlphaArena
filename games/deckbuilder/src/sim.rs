//! `Sim`: many games side by side, addressed by env id, with the batched calls of protocol section 5.
//! The PyO3 module, the C interface and the native server are thin wrappers around it.
//!
//! Call errors (misuse: an unknown env id, mismatched lengths, an unknown handle, bad settings) are
//! returned as `Err` before anything changes. Game-level errors (an invalid action index, stepping a
//! finished game, a panic inside the rules, a frame over capacity) end that game with result -1 and
//! a message for `last_error`, and never cross the boundary.

use std::collections::HashMap;
use std::panic::{AssertUnwindSafe, catch_unwind};

use serde_json::Value;

use crate::encode::{FrameData, RawBuffers, encode_row};
use crate::game::{Game, MAX_ASCENSION, N_SCALARS};
use crate::{bot, describe};

pub type CallResult<T> = Result<T, String>;

pub struct Sim {
    games: Vec<Game>,
    snapshots: HashMap<u64, Box<Game>>,
    next_handle: u64,
    threads: usize,
}

/// A pointer that may cross threads; each thread touches only the envs of its own chunk.
#[derive(Clone, Copy)]
struct GamesPtr(*mut Game);
unsafe impl Send for GamesPtr {}
unsafe impl Sync for GamesPtr {}

impl GamesPtr {
    /// SAFETY: `i` must be in range and no other thread may use env `i` at the same time.
    unsafe fn get<'a>(self, i: usize) -> &'a mut Game {
        unsafe { &mut *self.0.add(i) }
    }
}

pub fn panic_message(p: &(dyn std::any::Any + Send)) -> String {
    if let Some(s) = p.downcast_ref::<&str>() {
        s.to_string()
    } else if let Some(s) = p.downcast_ref::<String>() {
        s.clone()
    } else {
        "unknown panic".into()
    }
}

/// Parses reset settings (a JSON object; missing settings take their defaults). Returns the ascension.
pub fn parse_settings(text: &str) -> CallResult<u8> {
    let text = if text.trim().is_empty() { "{}" } else { text };
    let v: Value = serde_json::from_str(text).map_err(|e| format!("settings are not valid JSON: {e}"))?;
    let obj = v.as_object().ok_or("settings must be a JSON object")?;
    let mut ascension = 0u8;
    for (k, val) in obj {
        match k.as_str() {
            "ascension" => {
                let a = val
                    .as_i64()
                    .or_else(|| val.as_f64().filter(|f| f.fract() == 0.0).map(|f| f as i64))
                    .ok_or_else(|| format!("setting ascension must be an integer, got {val}"))?;
                if !(0..=MAX_ASCENSION as i64).contains(&a) {
                    return Err(format!("setting ascension = {a} is outside [0, {MAX_ASCENSION}]"));
                }
                ascension = a as u8;
            }
            _ => return Err(format!("unknown setting {k:?} (this game has: ascension)")),
        }
    }
    Ok(ascension)
}

fn step_one(g: &mut Game, action: i32) -> (u8, i8, [f32; N_SCALARS]) {
    if g.is_done() {
        g.fail(if g.started { "step on a finished game".into() } else { "step on an env that was never reset".into() });
    } else if action < 0 || action as usize >= g.actions.len() {
        g.fail(format!("invalid action index {action}: the frame has {} actions", g.actions.len()));
    } else {
        match catch_unwind(AssertUnwindSafe(|| g.apply(action as usize))) {
            Err(p) => g.fail(format!("error in the rules: {}", panic_message(&*p))),
            Ok(()) => {
                if let Err(m) = g.check_capacity() {
                    g.fail(m);
                }
            }
        }
    }
    (g.is_done() as u8, g.result, g.scalars())
}

impl Sim {
    /// `options`: a JSON object; `{"threads": N}` runs batched calls on N threads (default 1).
    pub fn new(n_envs: i64, options: &str) -> CallResult<Sim> {
        if !(1..=1 << 22).contains(&n_envs) {
            return Err(format!("n_envs = {n_envs} must be in [1, 4194304]"));
        }
        let text = if options.trim().is_empty() { "{}" } else { options };
        let v: Value = serde_json::from_str(text).map_err(|e| format!("options are not valid JSON: {e}"))?;
        let obj = v.as_object().ok_or("options must be a JSON object")?;
        let mut threads = 1usize;
        for (k, val) in obj {
            match k.as_str() {
                "threads" => {
                    threads = val
                        .as_u64()
                        .filter(|&t| (1..=256).contains(&t))
                        .ok_or("option threads must be an integer in [1, 256]")? as usize
                }
                _ => return Err(format!("unknown option {k:?} (this simulator has: threads)")),
            }
        }
        Ok(Sim {
            games: (0..n_envs).map(|_| Game::empty()).collect(),
            snapshots: HashMap::new(),
            next_handle: 1,
            threads,
        })
    }

    pub fn n_envs(&self) -> usize {
        self.games.len()
    }

    pub fn check_ids(&self, env_ids: &[i32]) -> CallResult<()> {
        for &e in env_ids {
            if e < 0 || e as usize >= self.games.len() {
                return Err(format!("env id {e} is outside [0, {})", self.games.len()));
            }
        }
        Ok(())
    }

    fn check_unique(&self, env_ids: &[i32]) -> CallResult<()> {
        let mut seen = vec![false; self.games.len()];
        for &e in env_ids {
            if std::mem::replace(&mut seen[e as usize], true) {
                return Err(format!("env id {e} appears twice in one call"));
            }
        }
        Ok(())
    }

    fn check_len(what: &str, got: usize, want: usize) -> CallResult<()> {
        if got != want {
            return Err(format!("{what} has length {got}, expected {want}"));
        }
        Ok(())
    }

    pub fn game(&self, env_id: i32) -> CallResult<&Game> {
        self.check_ids(&[env_id])?;
        Ok(&self.games[env_id as usize])
    }

    fn chunk_size(&self, n: usize) -> usize {
        n.div_ceil(self.threads.max(1)).max(32)
    }

    pub fn reset_many(&mut self, env_ids: &[i32], seeds: &[u64], settings: &str) -> CallResult<()> {
        self.check_ids(env_ids)?;
        Self::check_len("seeds", seeds.len(), env_ids.len())?;
        let ascension = parse_settings(settings)?;
        for (&e, &seed) in env_ids.iter().zip(seeds) {
            let g = &mut self.games[e as usize];
            *g = match catch_unwind(|| Game::new(seed, ascension)) {
                Ok(new) => new,
                Err(p) => {
                    let mut failed = Game::empty();
                    failed.started = true;
                    failed.fail(format!("error in the rules at reset: {}", panic_message(&*p)));
                    failed
                }
            };
        }
        Ok(())
    }

    pub fn step_many(
        &mut self,
        env_ids: &[i32],
        actions: &[i32],
        done: &mut [u8],
        result: &mut [i8],
        scalars: &mut [f32],
    ) -> CallResult<()> {
        let n = env_ids.len();
        self.check_ids(env_ids)?;
        self.check_unique(env_ids)?;
        Self::check_len("actions", actions.len(), n)?;
        Self::check_len("done", done.len(), n)?;
        Self::check_len("result", result.len(), n)?;
        Self::check_len("scalars", scalars.len(), n * N_SCALARS)?;
        let games = GamesPtr(self.games.as_mut_ptr());
        let run = |ids: &[i32], acts: &[i32], done: &mut [u8], result: &mut [i8], scalars: &mut [f32]| {
            for i in 0..ids.len() {
                // SAFETY: ids are in range and unique, and each chunk is handled by one thread.
                let g = unsafe { games.get(ids[i] as usize) };
                let (d, r, s) = step_one(g, acts[i]);
                done[i] = d;
                result[i] = r;
                scalars[i * N_SCALARS..(i + 1) * N_SCALARS].copy_from_slice(&s);
            }
        };
        if self.threads <= 1 || n <= 64 {
            run(env_ids, actions, done, result, scalars);
            return Ok(());
        }
        let c = self.chunk_size(n);
        std::thread::scope(|s| {
            for ((((ids, acts), d), r), sc) in env_ids
                .chunks(c)
                .zip(actions.chunks(c))
                .zip(done.chunks_mut(c))
                .zip(result.chunks_mut(c))
                .zip(scalars.chunks_mut(c * N_SCALARS))
            {
                let run = &run;
                s.spawn(move || run(ids, acts, d, r, sc));
            }
        });
        Ok(())
    }

    /// Writes each env's frame into rows `0..env_ids.len()` of the buffers.
    ///
    /// # Safety
    /// `buffers` must hold at least `env_ids.len()` rows laid out as in protocol section 4.
    pub unsafe fn encode_into(&self, env_ids: &[i32], buffers: &RawBuffers) -> CallResult<()> {
        self.check_ids(env_ids)?;
        let n = env_ids.len();
        let run = |start: usize, ids: &[i32]| {
            for (k, &e) in ids.iter().enumerate() {
                unsafe { encode_row(&self.games[e as usize], buffers, start + k) };
            }
        };
        if self.threads <= 1 || n <= 64 {
            run(0, env_ids);
            return Ok(());
        }
        let c = self.chunk_size(n);
        std::thread::scope(|s| {
            for (j, ids) in env_ids.chunks(c).enumerate() {
                let run = &run;
                s.spawn(move || run(j * c, ids));
            }
        });
        Ok(())
    }

    /// A binary frame batch (section 3.1).
    pub fn encode_frames(&self, env_ids: &[i32]) -> CallResult<Vec<u8>> {
        self.check_ids(env_ids)?;
        let mut out = Vec::with_capacity(4 + env_ids.len() * 2048);
        out.extend_from_slice(&(env_ids.len() as u32).to_le_bytes());
        for &e in env_ids {
            FrameData::of(&self.games[e as usize]).write_binary(&mut out);
        }
        Ok(out)
    }

    /// A JSON list of frames (section 7).
    pub fn encode_json(&self, env_ids: &[i32]) -> CallResult<String> {
        self.check_ids(env_ids)?;
        let mut out = String::from("[");
        for (i, &e) in env_ids.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            FrameData::of(&self.games[e as usize]).write_json(&mut out);
        }
        out.push(']');
        Ok(out)
    }

    pub fn last_error(&self, env_id: i32) -> CallResult<Option<String>> {
        Ok(self.game(env_id)?.error.clone())
    }

    pub fn snapshot_many(&mut self, env_ids: &[i32], handles: &mut [u64]) -> CallResult<()> {
        self.check_ids(env_ids)?;
        Self::check_len("handles", handles.len(), env_ids.len())?;
        for (&e, h) in env_ids.iter().zip(handles.iter_mut()) {
            *h = self.next_handle;
            self.next_handle += 1;
            self.snapshots.insert(*h, Box::new(self.games[e as usize].clone()));
        }
        Ok(())
    }

    pub fn restore_many(&mut self, env_ids: &[i32], handles: &[u64]) -> CallResult<()> {
        self.check_ids(env_ids)?;
        Self::check_len("handles", handles.len(), env_ids.len())?;
        if let Some(h) = handles.iter().find(|h| !self.snapshots.contains_key(h)) {
            return Err(format!("unknown snapshot handle {h}"));
        }
        for (&e, h) in env_ids.iter().zip(handles) {
            self.games[e as usize].clone_from(&self.snapshots[h]);
        }
        Ok(())
    }

    pub fn release_many(&mut self, handles: &[u64]) -> CallResult<()> {
        if let Some(h) = handles.iter().find(|h| !self.snapshots.contains_key(h)) {
            return Err(format!("unknown snapshot handle {h}"));
        }
        for h in handles {
            self.snapshots.remove(h);
        }
        Ok(())
    }

    pub fn n_snapshots(&self) -> usize {
        self.snapshots.len()
    }

    /// The reference bot's action index for each env (-1 for a finished game).
    pub fn reference_actions(&self, env_ids: &[i32], out: &mut [i32]) -> CallResult<()> {
        self.check_ids(env_ids)?;
        Self::check_len("out", out.len(), env_ids.len())?;
        for (&e, o) in env_ids.iter().zip(out.iter_mut()) {
            let g = &self.games[e as usize];
            *o = if g.is_done() {
                -1
            } else {
                catch_unwind(AssertUnwindSafe(|| bot::choose(g))).map_or(0, |a| a as i32)
            };
        }
        Ok(())
    }

    pub fn describe(&self, env_id: i32) -> CallResult<String> {
        Ok(describe::describe(self.game(env_id)?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::N_SCALARS;

    fn play(sim: &mut Sim, ids: &[i32], steps: usize, seed: u64) {
        let mut r = crate::rng::Rng::new(seed);
        let n = ids.len();
        let (mut d, mut res, mut sc) = (vec![0u8; n], vec![0i8; n], vec![0f32; n * N_SCALARS]);
        for _ in 0..steps {
            let acts: Vec<i32> = ids
                .iter()
                .map(|&e| {
                    let g = sim.game(e).unwrap();
                    if g.is_done() { 0 } else { r.below(g.actions.len() as u32) as i32 }
                })
                .collect();
            let live: Vec<usize> = (0..n).filter(|&i| !sim.game(ids[i]).unwrap().is_done()).collect();
            if live.is_empty() {
                return;
            }
            let lids: Vec<i32> = live.iter().map(|&i| ids[i]).collect();
            let lacts: Vec<i32> = live.iter().map(|&i| acts[i]).collect();
            let m = lids.len();
            sim.step_many(&lids, &lacts, &mut d[..m], &mut res[..m], &mut sc[..m * N_SCALARS]).unwrap();
        }
    }

    #[test]
    fn determinism_across_instances_and_threads() {
        let ids: Vec<i32> = (0..100).collect();
        let seeds: Vec<u64> = (0..100).map(|s| s * 7 + 1).collect();
        let mut a = Sim::new(100, "{}").unwrap();
        let mut b = Sim::new(100, r#"{"threads": 4}"#).unwrap();
        a.reset_many(&ids, &seeds, r#"{"ascension": 2}"#).unwrap();
        b.reset_many(&ids, &seeds, r#"{"ascension": 2}"#).unwrap();
        play(&mut a, &ids, 60, 3);
        play(&mut b, &ids, 60, 3);
        assert_eq!(a.encode_frames(&ids).unwrap(), b.encode_frames(&ids).unwrap());
        assert_eq!(a.encode_json(&ids).unwrap(), b.encode_json(&ids).unwrap());
    }

    #[test]
    fn snapshot_restores_into_any_env() {
        let mut s = Sim::new(3, "{}").unwrap();
        s.reset_many(&[0], &[99], "{}").unwrap();
        play(&mut s, &[0], 10, 1);
        let mut h = [0u64];
        s.snapshot_many(&[0], &mut h).unwrap();
        assert_ne!(h[0], 0);
        let before = s.encode_frames(&[0]).unwrap();
        play(&mut s, &[0], 40, 2);
        s.restore_many(&[1, 2], &[h[0], h[0]]).unwrap();
        assert_eq!(s.encode_frames(&[1]).unwrap()[4..], before[4..]);
        play(&mut s, &[1], 40, 5);
        play(&mut s, &[2], 40, 5);
        assert_eq!(s.encode_frames(&[1]).unwrap(), s.encode_frames(&[2]).unwrap());
        s.release_many(&h).unwrap();
        assert!(s.restore_many(&[0], &h).is_err());
        assert_eq!(s.n_snapshots(), 0);
    }

    #[test]
    fn game_errors_stay_in_the_game() {
        let mut s = Sim::new(2, "{}").unwrap();
        s.reset_many(&[0, 1], &[1, 2], "{}").unwrap();
        let (mut d, mut r, mut sc) = ([0u8; 2], [0i8; 2], [0f32; 2 * N_SCALARS]);
        s.step_many(&[0, 1], &[999, 0], &mut d, &mut r, &mut sc).unwrap();
        assert_eq!((d[0], r[0]), (1, -1));
        assert!(s.last_error(0).unwrap().unwrap().contains("invalid action index 999"));
        assert_eq!(s.last_error(1).unwrap(), None);
        assert_eq!(s.encode_frames(&[0]).unwrap().len(), 4 + 16 + 16);
        assert!(s.step_many(&[0, 0], &[0, 0], &mut d, &mut r, &mut sc).is_err());
        assert!(s.step_many(&[5], &[0], &mut d[..1], &mut r[..1], &mut sc[..N_SCALARS]).is_err());
        assert!(s.reset_many(&[0], &[1], r#"{"bogus": 1}"#).is_err());
        assert!(s.reset_many(&[0], &[1], r#"{"ascension": 9}"#).is_err());
    }
}
