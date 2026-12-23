//! `Sim<G>`: many games side by side, addressed by env id, with the batched calls of protocol section 5.
//! The C interface and the server are thin wrappers around it.
//!
//! Each env keeps its game and the frame of its current decision point, encoded once right after every
//! reset, step and restore; `encode_into`, `encode_frames` and `encode_json` copy that frame out.
//!
//! **Call errors** (misuse: an unknown env id, mismatched lengths, an env id twice in one call, an
//! unknown handle, bad settings or options) return `Err` before anything changes. **Game errors** (an
//! invalid action index, stepping a finished or never-reset env, a panic in the rules, a frame over
//! capacity or with no actions, a reference bot that fails) end that game with `done = 1, status = -1`
//! and a message for `last_error`, and never cross the boundary (P7).

#![allow(clippy::needless_range_loop)] // batched calls index several arrays by row

use std::collections::HashMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;

use serde_json::Value;

use crate::frame::{Frame, RawBuffers};
use crate::spec::{Spec, try_spec};
use crate::{Game, Outcome, Rng};

pub type CallResult<T> = Result<T, String>;

pub fn panic_message(p: &(dyn std::any::Any + Send)) -> String {
    if let Some(s) = p.downcast_ref::<&str>() {
        s.to_string()
    } else if let Some(s) = p.downcast_ref::<String>() {
        s.clone()
    } else {
        "unknown panic".into()
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum EnvState {
    /// Never reset: stepping it is a game error, its frame is empty.
    Fresh,
    Running,
    /// Ended normally.
    Over,
    /// Ended by a game error (`last_error` says why).
    Failed,
}

struct Env<G> {
    game: Option<G>,
    state: EnvState,
    error: Option<String>,
    n_players: usize,
    frame: Frame,
}

struct Snapshot<G> {
    game: Option<G>,
    state: EnvState,
    error: Option<String>,
    n_players: usize,
}

impl<G: Game> Env<G> {
    fn fail(&mut self, msg: String) {
        self.state = EnvState::Failed;
        if self.error.is_none() {
            self.error = Some(msg);
        }
        self.frame.clear();
    }

    /// After the game changed: either it is over (empty frame) or its new decision point is encoded
    /// and checked. Any problem fails the game.
    fn settle(&mut self, validate: bool) {
        let Some(game) = self.game.as_ref() else { return };
        let (frame, n_players) = (&mut self.frame, self.n_players);
        let r = catch_unwind(AssertUnwindSafe(|| -> Result<bool, String> {
            frame.clear();
            if game.is_over() {
                return Ok(true);
            }
            frame.set_to_play(game.to_play());
            game.encode(frame);
            frame.check(n_players)?;
            if game.n_actions() != frame.n_actions() {
                return Err(format!(
                    "n_actions() is {} but the frame has {} actions",
                    game.n_actions(),
                    frame.n_actions()
                ));
            }
            if validate {
                frame.validate()?;
            }
            Ok(false)
        }));
        match r {
            Ok(Ok(over)) => self.state = if over { EnvState::Over } else { EnvState::Running },
            Ok(Err(m)) => self.fail(m),
            Err(p) => self.fail(format!("error in the rules: {}", panic_message(&*p))),
        }
    }

    /// One step. Writes this env's row of `scores` (`P`) and `scalars` (`P * K`); returns (done, status).
    fn step(&mut self, action: i32, validate: bool, scores: &mut [f32], scalars: &mut [f32]) -> (u8, i8) {
        scores.fill(0.0);
        scalars.fill(0.0);
        match self.state {
            EnvState::Fresh => self.fail("step on an env that was never reset".into()),
            EnvState::Over | EnvState::Failed => self.fail("step on a finished game".into()),
            EnvState::Running => {
                let n = self.frame.n_actions();
                if action < 0 || action as usize >= n {
                    self.fail(format!("invalid action index {action}: the frame has {n} actions"));
                } else {
                    let game = self.game.as_mut().expect("a running env has a game");
                    match catch_unwind(AssertUnwindSafe(|| game.step(action as usize))) {
                        Err(p) => self.fail(format!("error in the rules: {}", panic_message(&*p))),
                        Ok(()) => self.settle(validate),
                    }
                    if self.state == EnvState::Over {
                        let (game, np) = (self.game.as_ref().unwrap(), self.n_players);
                        let r = catch_unwind(AssertUnwindSafe(|| game.outcome(&mut Outcome::new(scores, scalars, np))));
                        if let Err(p) = r {
                            self.fail(format!("error in the outcome: {}", panic_message(&*p)));
                        }
                    }
                }
            }
        }
        match self.state {
            EnvState::Running => (0, 0),
            EnvState::Over => (1, 0),
            _ => {
                scores.fill(0.0);
                scalars.fill(0.0);
                (1, -1)
            }
        }
    }
}

/// Whether two frames show the acting seat the same thing: everything but `privileged` fields.
fn same_observation(a: &Frame, b: &Frame) -> bool {
    let spec = a.spec();
    if a.to_play() != b.to_play() || a.n_actions() != b.n_actions() {
        return false;
    }
    for (t, ty) in spec.entity_types.iter().enumerate() {
        if a.ids(t) != b.ids(t) {
            return false;
        }
        let width = ty.fields.len();
        for (i, (x, y)) in a.fields(t).iter().zip(b.fields(t)).enumerate() {
            if !ty.fields[i % width].privileged && x.to_bits() != y.to_bits() {
                return false;
            }
        }
    }
    (0..a.n_actions()).all(|i| {
        a.action_type(i) == b.action_type(i)
            && a.action_id(i) == b.action_id(i)
            && a.action_slots(i) == b.action_slots(i)
            && a.action_fields(i)
                .iter()
                .zip(b.action_fields(i))
                .zip(&spec.action_fields)
                .all(|((x, y), f)| f.privileged || x.to_bits() == y.to_bits())
    })
}

/// A pointer that may cross the threads of one call; every thread touches disjoint elements.
struct SyncPtr<T>(*mut T);
impl<T> Clone for SyncPtr<T> {
    fn clone(&self) -> Self {
        *self
    }
}
impl<T> Copy for SyncPtr<T> {}
unsafe impl<T: Send> Send for SyncPtr<T> {}
unsafe impl<T: Send> Sync for SyncPtr<T> {}

impl<T> SyncPtr<T> {
    fn new(s: &mut [T]) -> Self {
        SyncPtr(s.as_mut_ptr())
    }
    /// SAFETY: `i` in range of the original slice, and no other reference to element `i` is live.
    unsafe fn at<'a>(self, i: usize) -> &'a mut T {
        unsafe { &mut *self.0.add(i) }
    }
    /// SAFETY: as `at`, for every element of `lo..lo + len`.
    unsafe fn slice<'a>(self, lo: usize, len: usize) -> &'a mut [T] {
        unsafe { std::slice::from_raw_parts_mut(self.0.add(lo), len) }
    }
}

/// Lightweight persistent worker pool created only when `threads > 1 && n_envs > 1`.
/// Eliminates per-call OS thread creation overhead on multi-env step/reference loops.
type ChunkFn = unsafe fn(*const (), usize, usize);

struct Job {
    func: ChunkFn,
    data: *const (),
    n: usize,
    active: usize,
}
// SAFETY: `Job` is only executed while the caller is blocked inside `Pool::run` waiting for
// `remaining` to reach 0, and `data` points to an `impl Fn(usize, usize) + Sync`.
unsafe impl Send for Job {}
unsafe impl Sync for Job {}

struct PoolState {
    generation: u64,
    job: Option<Job>,
    shutdown: bool,
}

struct PoolShared {
    state: Mutex<PoolState>,
    wake: Condvar,
    remaining: AtomicUsize,
    done_lock: Mutex<()>,
    done: Condvar,
}

struct Pool {
    threads: usize,
    shared: Arc<PoolShared>,
    workers: Vec<JoinHandle<()>>,
}

impl Pool {
    fn new(threads: usize) -> Self {
        let shared = Arc::new(PoolShared {
            state: Mutex::new(PoolState {
                generation: 0,
                job: None,
                shutdown: false,
            }),
            wake: Condvar::new(),
            remaining: AtomicUsize::new(0),
            done_lock: Mutex::new(()),
            done: Condvar::new(),
        });
        let mut workers = Vec::with_capacity(threads - 1);
        for tid in 1..threads {
            let s = Arc::clone(&shared);
            workers.push(std::thread::spawn(move || {
                let mut seen = 0u64;
                loop {
                    let (func, data, n, active) = {
                        let mut st = s.state.lock().unwrap();
                        loop {
                            if st.shutdown {
                                return;
                            }
                            if st.generation != seen {
                                seen = st.generation;
                                if let Some(job) = st.job.as_ref()
                                    && tid < job.active
                                {
                                    break (job.func, job.data, job.n, job.active);
                                }
                                continue;
                            }
                            st = s.wake.wait(st).unwrap();
                        }
                    };
                    let base = n / active;
                    let rem = n % active;
                    let lo = tid * base + tid.min(rem);
                    let hi = lo + base + usize::from(tid < rem);
                    // SAFETY: caller stays blocked until `remaining == 0`.
                    let _ = catch_unwind(AssertUnwindSafe(|| unsafe { func(data, lo, hi) }));
                    if s.remaining.fetch_sub(1, Ordering::AcqRel) == 1 {
                        let _g = s.done_lock.lock().unwrap();
                        s.done.notify_one();
                    }
                }
            }));
        }
        Self { threads, shared, workers }
    }

    fn run<F: Fn(usize, usize) + Sync>(&self, n: usize, f: F) {
        if n <= 1 {
            f(0, n);
            return;
        }
        unsafe fn invoke<F: Fn(usize, usize) + Sync>(ptr: *const (), lo: usize, hi: usize) {
            unsafe { (&*(ptr as *const F))(lo, hi) };
        }
        let active = self.threads.min(n);
        self.shared.remaining.store(active - 1, Ordering::Release);
        {
            let mut st = self.shared.state.lock().unwrap();
            st.job = Some(Job {
                func: invoke::<F>,
                data: (&f as *const F).cast(),
                n,
                active,
            });
            st.generation += 1;
            self.shared.wake.notify_all();
        }
        let base = n / active;
        let rem = n % active;
        let hi0 = base + usize::from(0 < rem);
        let res = catch_unwind(AssertUnwindSafe(|| f(0, hi0)));
        if self.shared.remaining.load(Ordering::Acquire) > 0 {
            let mut g = self.shared.done_lock.lock().unwrap();
            while self.shared.remaining.load(Ordering::Acquire) > 0 {
                g = self.shared.done.wait(g).unwrap();
            }
        }
        {
            let mut st = self.shared.state.lock().unwrap();
            st.job = None;
        }
        if let Err(payload) = res {
            std::panic::resume_unwind(payload);
        }
    }
}

impl Drop for Pool {
    fn drop(&mut self) {
        {
            let mut st = self.shared.state.lock().unwrap();
            st.shutdown = true;
            self.shared.wake.notify_all();
        }
        for w in self.workers.drain(..) {
            let _ = w.join();
        }
    }
}

/// Many games of type `G` side by side (protocol section 5).
pub struct Sim<G: Game> {
    spec: &'static Spec,
    envs: Vec<Env<G>>,
    snapshots: HashMap<u64, Snapshot<G>>,
    next_handle: u64,
    pool: Option<Pool>,
    validate: bool,
}

impl<G: Game> Sim<G> {
    fn chunked(&self, n: usize, f: impl Fn(usize, usize) + Sync) {
        match &self.pool {
            Some(pool) if n > 1 => pool.run(n, f),
            _ => f(0, n),
        }
    }

    /// `options` (JSON object): `{"threads": N}` runs batched calls on N threads (default 1);
    /// `{"validate": true}` checks every frame against all the rules of protocol section 3.2.
    pub fn new(n_envs: i64, options: &str) -> CallResult<Sim<G>> {
        let spec = try_spec::<G>()?;
        if !(1..=1 << 22).contains(&n_envs) {
            return Err(format!("n_envs = {n_envs} must be in [1, 4194304]"));
        }
        let text = if options.trim().is_empty() { "{}" } else { options };
        let v: Value = serde_json::from_str(text).map_err(|e| format!("options are not valid JSON: {e}"))?;
        let obj = v.as_object().ok_or("options must be a JSON object")?;
        let (mut threads, mut validate) = (1usize, false);
        for (k, val) in obj {
            match k.as_str() {
                "threads" => {
                    threads = val
                        .as_u64()
                        .filter(|&t| (1..=256).contains(&t))
                        .ok_or("option threads must be an integer in [1, 256]")? as usize
                }
                "validate" => validate = val.as_bool().ok_or("option validate must be true or false")?,
                _ => return Err(format!("unknown option {k:?} (options: threads, validate)")),
            }
        }
        let envs = (0..n_envs)
            .map(|_| Env {
                game: None,
                state: EnvState::Fresh,
                error: None,
                n_players: spec.max_players,
                frame: Frame::new(spec),
            })
            .collect();
        let avail = std::thread::available_parallelism().map_or(1, |n| n.get());
        let workers = threads.min(avail).min(n_envs as usize);
        let pool = (workers > 1).then(|| Pool::new(workers));
        Ok(Sim { spec, envs, snapshots: HashMap::new(), next_handle: 1, pool, validate })
    }

    pub fn spec(&self) -> &'static Spec {
        self.spec
    }

    pub fn n_envs(&self) -> usize {
        self.envs.len()
    }

    // ---- argument checks (call errors) -----------------------------------------------------------

    pub fn check_ids(&self, env_ids: &[i32]) -> CallResult<()> {
        if let Some(e) = env_ids.iter().find(|&&e| e < 0 || e as usize >= self.envs.len()) {
            return Err(format!("env id {e} is outside [0, {})", self.envs.len()));
        }
        Ok(())
    }

    fn check_unique(env_ids: &[i32]) -> CallResult<()> {
        let dup = if env_ids.len() <= 32 {
            (1..env_ids.len()).find_map(|i| env_ids[..i].contains(&env_ids[i]).then_some(env_ids[i]))
        } else {
            let mut s = env_ids.to_vec();
            s.sort_unstable();
            s.windows(2).find(|w| w[0] == w[1]).map(|w| w[0])
        };
        match dup {
            Some(e) => Err(format!("env id {e} appears twice in one call")),
            None => Ok(()),
        }
    }

    fn check_len(what: &str, got: usize, want: usize) -> CallResult<()> {
        if got != want {
            return Err(format!("{what} has length {got}, expected {want}"));
        }
        Ok(())
    }

    fn env(&self, env_id: i32) -> CallResult<&Env<G>> {
        self.check_ids(&[env_id])?;
        Ok(&self.envs[env_id as usize])
    }

    // ---- reading one env (for Rust callers, bots and tests) --------------------------------------

    /// The env's game (None before its first reset, or if its reset failed).
    pub fn game(&self, env_id: i32) -> CallResult<Option<&G>> {
        Ok(self.env(env_id)?.game.as_ref())
    }

    pub fn state(&self, env_id: i32) -> CallResult<EnvState> {
        Ok(self.env(env_id)?.state)
    }

    /// The frame of the env's current decision point (empty when it is not running).
    pub fn frame(&self, env_id: i32) -> CallResult<&Frame> {
        Ok(&self.env(env_id)?.frame)
    }

    pub fn n_snapshots(&self) -> usize {
        self.snapshots.len()
    }

    // ---- the calls of protocol section 5 ---------------------------------------------------------

    pub fn reset_many(&mut self, env_ids: &[i32], seeds: &[u64], settings: &str) -> CallResult<()> {
        self.check_ids(env_ids)?;
        Self::check_unique(env_ids)?;
        Self::check_len("seeds", seeds.len(), env_ids.len())?;
        let settings = self.spec.parse_settings(settings)?;
        let (envs, validate) = (SyncPtr::new(&mut self.envs), self.validate);
        self.chunked(env_ids.len(), |lo, hi| {
            for i in lo..hi {
                // SAFETY: ids are in range and unique, and each index is handled by one thread.
                let env = unsafe { envs.at(env_ids[i] as usize) };
                env.error = None;
                env.n_players = settings.players();
                env.frame.clear();
                match catch_unwind(AssertUnwindSafe(|| G::new(seeds[i], &settings))) {
                    Ok(g) => {
                        env.game = Some(g);
                        env.state = EnvState::Running;
                        env.settle(validate);
                    }
                    Err(p) => {
                        env.game = None;
                        env.fail(format!("error in the rules at reset: {}", panic_message(&*p)));
                    }
                }
            }
        });
        Ok(())
    }

    /// Steps each env with its action. `done`, `status`: `[n]`; `scores`: `[n, P]`; `scalars`:
    /// `[n, P, K]` (row-major).
    pub fn step_many(
        &mut self,
        env_ids: &[i32],
        actions: &[i32],
        done: &mut [u8],
        status: &mut [i8],
        scores: &mut [f32],
        scalars: &mut [f32],
    ) -> CallResult<()> {
        let n = env_ids.len();
        let (p, pk) = (self.spec.max_players, self.spec.max_players * self.spec.n_scalars());
        self.check_ids(env_ids)?;
        Self::check_unique(env_ids)?;
        Self::check_len("actions", actions.len(), n)?;
        Self::check_len("done", done.len(), n)?;
        Self::check_len("status", status.len(), n)?;
        Self::check_len("scores", scores.len(), n * p)?;
        Self::check_len("scalars", scalars.len(), n * pk)?;
        let envs = SyncPtr::new(&mut self.envs);
        let (d, st, sc, sl) = (SyncPtr::new(done), SyncPtr::new(status), SyncPtr::new(scores), SyncPtr::new(scalars));
        let validate = self.validate;
        self.chunked(n, |lo, hi| {
            for i in lo..hi {
                // SAFETY: ids are in range and unique; row i of every output belongs to this thread.
                unsafe {
                    let env = envs.at(env_ids[i] as usize);
                    let (dd, ss) = env.step(actions[i], validate, sc.slice(i * p, p), sl.slice(i * pk, pk));
                    *d.at(i) = dd;
                    *st.at(i) = ss;
                }
            }
        });
        Ok(())
    }

    /// Writes each env's frame into rows `0..env_ids.len()` of the buffers.
    ///
    /// # Safety
    /// `buffers` must point to C-contiguous arrays with at least `env_ids.len()` rows, shaped as in
    /// protocol section 4 for this game's schema, and nothing else may access them during the call.
    pub unsafe fn encode_into(&self, env_ids: &[i32], buffers: &RawBuffers) -> CallResult<()> {
        self.check_ids(env_ids)?;
        Self::check_len("buffers.entities", buffers.entities.len(), self.spec.entity_types.len())?;
        if env_ids.len() <= 64 {
            for (i, &e) in env_ids.iter().enumerate() {
                // SAFETY: the caller's guarantee; each row is written by one thread.
                unsafe { self.envs[e as usize].frame.write_row(buffers, i) };
            }
            return Ok(());
        }
        self.chunked(env_ids.len(), |lo, hi| {
            for i in lo..hi {
                // SAFETY: the caller's guarantee; each row is written by one thread.
                unsafe { self.envs[env_ids[i] as usize].frame.write_row(buffers, i) };
            }
        });
        Ok(())
    }

    /// A binary frame batch (section 3.1).
    pub fn encode_frames(&self, env_ids: &[i32]) -> CallResult<Vec<u8>> {
        self.check_ids(env_ids)?;
        let mut out = Vec::with_capacity(4 + env_ids.len() * 1024);
        out.extend_from_slice(&(env_ids.len() as u32).to_le_bytes());
        for &e in env_ids {
            self.envs[e as usize].frame.write_binary(&mut out);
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
            self.envs[e as usize].frame.write_json(&mut out);
        }
        out.push(']');
        Ok(out)
    }

    /// Why the env's game ended with an error (None if it did not).
    pub fn last_error(&self, env_id: i32) -> CallResult<Option<String>> {
        Ok(self.env(env_id)?.error.clone())
    }

    pub fn snapshot_many(&mut self, env_ids: &[i32], handles: &mut [u64]) -> CallResult<()> {
        self.check_ids(env_ids)?;
        Self::check_len("handles", handles.len(), env_ids.len())?;
        for (&e, h) in env_ids.iter().zip(handles.iter_mut()) {
            let env = &self.envs[e as usize];
            *h = self.next_handle;
            self.next_handle += 1;
            let snap = Snapshot {
                game: env.game.clone(),
                state: env.state,
                error: env.error.clone(),
                n_players: env.n_players,
            };
            self.snapshots.insert(*h, snap);
        }
        Ok(())
    }

    /// Puts saved states into envs (any env, any number of times until released).
    pub fn restore_many(&mut self, env_ids: &[i32], handles: &[u64]) -> CallResult<()> {
        self.check_ids(env_ids)?;
        Self::check_len("handles", handles.len(), env_ids.len())?;
        if let Some(h) = handles.iter().find(|h| !self.snapshots.contains_key(h)) {
            return Err(format!("unknown snapshot handle {h}"));
        }
        for (&e, h) in env_ids.iter().zip(handles) {
            let (snap, env) = (&self.snapshots[h], &mut self.envs[e as usize]);
            env.game.clone_from(&snap.game);
            env.state = snap.state;
            env.error.clone_from(&snap.error);
            env.n_players = snap.n_players;
            env.frame.clear();
            if env.state == EnvState::Running {
                env.settle(self.validate);
            }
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

    /// The reference bot's action index for each env, for the seat that is to play: -1 for an env that
    /// is not running. A bot that panics or answers out of range fails that game (and writes -1).
    pub fn reference_actions(&mut self, env_ids: &[i32], out: &mut [i32]) -> CallResult<()> {
        if !self.spec.has("reference_bot") {
            return Err(format!("{} has no reference bot (capability reference_bot)", self.spec.game));
        }
        self.check_ids(env_ids)?;
        Self::check_unique(env_ids)?;
        Self::check_len("out", out.len(), env_ids.len())?;
        let (envs, o) = (SyncPtr::new(&mut self.envs), SyncPtr::new(out));
        self.chunked(env_ids.len(), |lo, hi| {
            for i in lo..hi {
                // SAFETY: ids are in range and unique; out[i] belongs to this thread.
                let (env, o) = unsafe { (envs.at(env_ids[i] as usize), o.at(i)) };
                *o = -1;
                if env.state != EnvState::Running {
                    continue;
                }
                let game = env.game.as_ref().unwrap();
                match catch_unwind(AssertUnwindSafe(|| game.reference_action())) {
                    Ok(Some(a)) if a < env.frame.n_actions() => *o = a as i32,
                    Ok(Some(a)) => env.fail(format!("reference bot chose action {a} of {}", env.frame.n_actions())),
                    Ok(None) => env.fail("the reference bot made no choice".into()),
                    Err(p) => env.fail(format!("error in the reference bot: {}", panic_message(&*p))),
                }
            }
        });
        Ok(())
    }

    pub fn describe(&self, env_id: i32) -> CallResult<String> {
        let env = self.env(env_id)?;
        let mut s = match (&env.game, env.state) {
            (_, EnvState::Fresh) => return Ok("env not reset".into()),
            (None, _) => String::new(),
            (Some(g), _) => catch_unwind(AssertUnwindSafe(|| g.describe()))
                .unwrap_or_else(|p| format!("describe failed: {}\n", panic_message(&*p))),
        };
        if let (EnvState::Failed, Some(e)) = (env.state, &env.error) {
            s.push_str(&format!("ERROR (the game ended here): {e}\n"));
        }
        Ok(s)
    }

    // ---- planning capabilities (protocol section 5.4) --------------------------------------------

    fn need(&self, capability: &str) -> CallResult<()> {
        if !self.spec.has(capability) {
            return Err(format!("{} does not declare capability {capability}", self.spec.game));
        }
        Ok(())
    }

    /// Replaces each env's game with a world its acting seat cannot tell from the current one, drawn
    /// with `seeds[i]`. `sampled[i]` is 1 when that happened and 0 when the env was left exactly as it
    /// was: the env is not running, the game declined, or the sample failed the check that the acting
    /// seat's frame (all but privileged fields) is unchanged. The real hidden state is never passed
    /// off as a sample.
    pub fn sample_many(&mut self, env_ids: &[i32], seeds: &[u64], sampled: &mut [u8]) -> CallResult<()> {
        self.need("sample_hidden")?;
        self.check_ids(env_ids)?;
        Self::check_unique(env_ids)?;
        Self::check_len("seeds", seeds.len(), env_ids.len())?;
        Self::check_len("sampled", sampled.len(), env_ids.len())?;
        let (envs, out, validate) = (SyncPtr::new(&mut self.envs), SyncPtr::new(sampled), self.validate);
        let spec = self.spec;
        self.chunked(env_ids.len(), |lo, hi| {
            for i in lo..hi {
                // SAFETY: ids are in range and unique; sampled[i] belongs to this thread.
                let (env, out) = unsafe { (envs.at(env_ids[i] as usize), out.at(i)) };
                *out = 0;
                if env.state != EnvState::Running {
                    continue;
                }
                let game = env.game.as_ref().unwrap();
                let world = catch_unwind(AssertUnwindSafe(|| game.sample_hidden(&mut Rng::new(seeds[i]))));
                let Ok(Some(world)) = world else { continue };
                let mut trial = Env {
                    game: Some(world),
                    state: EnvState::Running,
                    error: None,
                    n_players: env.n_players,
                    frame: Frame::new(spec),
                };
                trial.settle(validate);
                if trial.state == EnvState::Running && same_observation(&env.frame, &trial.frame) {
                    *env = trial;
                    *out = 1;
                }
            }
        });
        Ok(())
    }

    fn keys(&self, capability: &str, env_ids: &[i32], out: &mut [u64], f: impl Fn(&G) -> u64) -> CallResult<()> {
        self.need(capability)?;
        self.check_ids(env_ids)?;
        Self::check_len("keys", out.len(), env_ids.len())?;
        for (&e, k) in env_ids.iter().zip(out.iter_mut()) {
            let env = &self.envs[e as usize];
            *k = match (&env.game, env.state) {
                (Some(g), EnvState::Running) => catch_unwind(AssertUnwindSafe(|| f(g)))
                    .map_err(|p| format!("error in {capability}: {}", panic_message(&*p)))?,
                _ => 0,
            };
        }
        Ok(())
    }

    /// A hash of each env's full state (0 for an env that is not running).
    pub fn state_keys(&self, env_ids: &[i32], out: &mut [u64]) -> CallResult<()> {
        self.keys("state_key", env_ids, out, G::state_key)
    }

    /// A hash of what each env's acting seat knows (0 for an env that is not running).
    pub fn observation_keys(&self, env_ids: &[i32], out: &mut [u64]) -> CallResult<()> {
        self.keys("observation_key", env_ids, out, G::observation_key)
    }

    /// `proven[i]` is 1 when the env's final scores are already certain from what its acting seat
    /// knows; `scores` (`[n, P]`) then holds them. 0 means unknown (scores 0).
    pub fn proof_many(&self, env_ids: &[i32], proven: &mut [u8], scores: &mut [f32]) -> CallResult<()> {
        self.need("terminal_proof")?;
        let (n, p, k) = (env_ids.len(), self.spec.max_players, self.spec.n_scalars());
        self.check_ids(env_ids)?;
        Self::check_len("proven", proven.len(), n)?;
        Self::check_len("scores", scores.len(), n * p)?;
        scores.fill(0.0);
        let mut scalars = vec![0f32; p * k];
        for (i, &e) in env_ids.iter().enumerate() {
            let env = &self.envs[e as usize];
            proven[i] = 0;
            let (Some(game), EnvState::Running) = (&env.game, env.state) else { continue };
            let row = &mut scores[i * p..(i + 1) * p];
            let r = catch_unwind(AssertUnwindSafe(|| game.proof(&mut Outcome::new(row, &mut scalars, env.n_players))));
            match r {
                Ok(true) if row.iter().all(|s| (0.0..=1.0).contains(s)) => proven[i] = 1,
                Ok(_) => row.fill(0.0),
                Err(p) => return Err(format!("error in terminal_proof: {}", panic_message(&*p))),
            }
        }
        Ok(())
    }

    /// Each seat's estimated final score in `[0, 1]` (`values`: `[n, P]`; 0 for an env not running).
    pub fn heuristic_values(&self, env_ids: &[i32], values: &mut [f32]) -> CallResult<()> {
        self.need("heuristic_value")?;
        let (n, p) = (env_ids.len(), self.spec.max_players);
        self.check_ids(env_ids)?;
        Self::check_len("values", values.len(), n * p)?;
        values.fill(0.0);
        for (i, &e) in env_ids.iter().enumerate() {
            let env = &self.envs[e as usize];
            let (Some(game), EnvState::Running) = (&env.game, env.state) else { continue };
            let row = &mut values[i * p..i * p + env.n_players];
            catch_unwind(AssertUnwindSafe(|| game.heuristic(row)))
                .map_err(|p| format!("error in heuristic_value: {}", panic_message(&*p)))?;
            if let Some(v) = row.iter().find(|v| !(0.0..=1.0).contains(*v)) {
                return Err(format!("heuristic_value {v} is outside [0, 1]"));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pool_handles_shrinking_and_varying_batches() {
        let pool = Pool::new(8);
        let mut out = vec![0usize; 32];
        for round in 0..2000 {
            let n = match round % 7 {
                0 => 1,
                1 => 2,
                2 => 3,
                3 => 5,
                4 => 8,
                5 => 16,
                _ => 32,
            };
            out[..n].fill(0);
            let ptr = SyncPtr(out.as_mut_ptr());
            pool.run(n, |lo, hi| {
                for i in lo..hi {
                    unsafe { *ptr.at(i) = i + round + 1 };
                }
            });
            for (i, &v) in out[..n].iter().enumerate() {
                assert_eq!(v, i + round + 1);
            }
        }
    }
}
