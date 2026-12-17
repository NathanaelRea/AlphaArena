//! The C interface (protocol section 5.3). The functions here are generic over the game; a game crate
//! exports them from its shared library with one line, `aa_sim::export_c_abi!(MyGame);`, so
//! a native client can call `aa_schema`, `aa_new`, ... directly.
//!
//! Every function returns 0 on success (or a length, for the text/bytes ones) and a nonzero value
//! (negative for the length-returning ones) on a call error, whose message `aa_last_error(sim, -1, ...)`
//! then holds; with `sim = NULL` it says why `aa_new` failed. Functions that write text or bytes return
//! the full length needed; if that exceeds `cap` nothing is written. When there is room, text is
//! followed by a NUL byte (not counted in the length). No panic crosses this boundary.
//!
//! Safety (every function): pointers must be valid for the lengths the protocol gives (`n` elements,
//! `cap` bytes, buffers with the shapes of section 4), and `sim` must come from `aa_new` of the same
//! library and not be used from two threads at once.
#![allow(clippy::missing_safety_doc)]

use std::cell::RefCell;
use std::ffi::{CStr, c_char, c_void};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::slice;

use crate::frame::{RawBuffers, RawEntity};
use crate::sim::{CallResult, Sim, panic_message};
use crate::{Game, spec::try_spec};

/// `aa_entity_buffers`: one per entity type.
#[repr(C)]
pub struct AaEntityBuffers {
    pub count: *mut i32,
    pub ids: *mut i32,
    pub fields: *mut f32,
}

/// `aa_buffers`: rows packed with the strides of protocol section 4.
#[repr(C)]
pub struct AaBuffers {
    pub to_play: *mut i32,
    pub entities: *const AaEntityBuffers,
    pub action_count: *mut i32,
    pub action_type: *mut i32,
    pub action_id: *mut i32,
    pub action_slots: *mut i32,
    pub action_fields: *mut f32,
}

/// What `aa_new` returns: the simulator and the message of its last call error.
pub struct CSim<G: Game> {
    pub sim: Sim<G>,
    pub call_error: Option<String>,
}

thread_local! {
    /// Why the last `aa_new` on this thread failed (read with `aa_last_error(NULL, -1, ...)`).
    static NEW_ERROR: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// Copies `bytes` into `out` if it fits (plus a NUL when there is room); returns the length needed.
pub unsafe fn write_out(bytes: &[u8], out: *mut u8, cap: i64) -> i64 {
    let n = bytes.len() as i64;
    if !out.is_null() && n <= cap {
        unsafe {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), out, bytes.len());
            if n < cap {
                *out.add(bytes.len()) = 0;
            }
        }
    }
    n
}

unsafe fn str_arg<'a>(p: *const c_char) -> CallResult<&'a str> {
    if p.is_null() {
        return Ok("{}");
    }
    unsafe { CStr::from_ptr(p) }.to_str().map_err(|_| "string argument is not UTF-8".to_string())
}

unsafe fn arr<'a, T>(p: *const T, n: usize) -> CallResult<&'a [T]> {
    if n == 0 {
        return Ok(&[]);
    }
    if p.is_null() {
        return Err("null array pointer".into());
    }
    Ok(unsafe { slice::from_raw_parts(p, n) })
}

unsafe fn arr_mut<'a, T>(p: *mut T, n: usize) -> CallResult<&'a mut [T]> {
    if n == 0 {
        return Ok(&mut []);
    }
    if p.is_null() {
        return Err("null array pointer".into());
    }
    Ok(unsafe { slice::from_raw_parts_mut(p, n) })
}

fn count(n: i32) -> CallResult<usize> {
    usize::try_from(n).map_err(|_| format!("n = {n} is negative"))
}

/// Runs `f` on the simulator, turning call errors and panics into `err` and a kept message.
unsafe fn with_sim<G: Game, T>(sim: *mut c_void, err: T, f: impl FnOnce(&mut Sim<G>) -> CallResult<T>) -> T {
    if sim.is_null() {
        return err;
    }
    let cs = unsafe { &mut *(sim as *mut CSim<G>) };
    match catch_unwind(AssertUnwindSafe(|| f(&mut cs.sim))) {
        Ok(Ok(v)) => {
            cs.call_error = None;
            v
        }
        Ok(Err(m)) => {
            cs.call_error = Some(m);
            err
        }
        Err(p) => {
            cs.call_error = Some(format!("internal error: {}", panic_message(&*p)));
            err
        }
    }
}

pub unsafe fn schema<G: Game>(out: *mut c_char, cap: i64) -> i64 {
    catch_unwind(|| match try_spec::<G>() {
        Ok(s) => unsafe { write_out(s.json.as_bytes(), out as *mut u8, cap) },
        Err(_) => -1,
    })
    .unwrap_or(-1)
}

pub unsafe fn new<G: Game>(n_envs: i32, options_json: *const c_char) -> *mut c_void {
    let r = catch_unwind(|| -> CallResult<Sim<G>> { Sim::new(n_envs as i64, unsafe { str_arg(options_json) }?) });
    let msg = match r {
        Ok(Ok(sim)) => return Box::into_raw(Box::new(CSim { sim, call_error: None })) as *mut c_void,
        Ok(Err(m)) => m,
        Err(p) => panic_message(&*p),
    };
    NEW_ERROR.with(|e| *e.borrow_mut() = Some(msg));
    std::ptr::null_mut()
}

pub unsafe fn free<G: Game>(sim: *mut c_void) {
    if !sim.is_null() {
        let _ = catch_unwind(AssertUnwindSafe(|| drop(unsafe { Box::from_raw(sim as *mut CSim<G>) })));
    }
}

pub unsafe fn reset_many<G: Game>(
    sim: *mut c_void,
    n: i32,
    env_ids: *const i32,
    seeds: *const u64,
    settings_json: *const c_char,
) -> i32 {
    unsafe {
        with_sim::<G, _>(sim, 1, |s| {
            let n = count(n)?;
            s.reset_many(arr(env_ids, n)?, arr(seeds, n)?, str_arg(settings_json)?)?;
            Ok(0)
        })
    }
}

#[allow(clippy::too_many_arguments)]
pub unsafe fn step_many<G: Game>(
    sim: *mut c_void,
    n: i32,
    env_ids: *const i32,
    actions: *const i32,
    done: *mut u8,
    status: *mut i8,
    scores: *mut f32,
    scalars: *mut f32,
) -> i32 {
    unsafe {
        with_sim::<G, _>(sim, 1, |s| {
            let n = count(n)?;
            let (p, k) = (s.spec().max_players, s.spec().n_scalars());
            s.step_many(
                arr(env_ids, n)?,
                arr(actions, n)?,
                arr_mut(done, n)?,
                arr_mut(status, n)?,
                arr_mut(scores, n * p)?,
                arr_mut(scalars, n * p * k)?,
            )?;
            Ok(0)
        })
    }
}

pub unsafe fn encode_into<G: Game>(sim: *mut c_void, n: i32, env_ids: *const i32, buffers: *const AaBuffers) -> i32 {
    unsafe {
        with_sim::<G, _>(sim, 1, |s| {
            let ids = arr(env_ids, count(n)?)?;
            if buffers.is_null() {
                return Err("null buffers".into());
            }
            let b = &*buffers;
            let n_types = s.spec().entity_types.len();
            let ents = arr(b.entities, n_types)?;
            let ptrs_ok = !b.to_play.is_null()
                && ents.iter().all(|e| !e.count.is_null() && !e.ids.is_null() && !e.fields.is_null())
                && ![b.action_count, b.action_type, b.action_id, b.action_slots].iter().any(|p| p.is_null())
                && !b.action_fields.is_null();
            if !ptrs_ok && !ids.is_empty() {
                return Err("null buffer pointer".into());
            }
            let raw = RawBuffers {
                to_play: b.to_play,
                entities: ents.iter().map(|e| RawEntity { count: e.count, ids: e.ids, fields: e.fields }).collect(),
                action_count: b.action_count,
                action_type: b.action_type,
                action_id: b.action_id,
                action_slots: b.action_slots,
                action_fields: b.action_fields,
            };
            s.encode_into(ids, &raw)?;
            Ok(0)
        })
    }
}

pub unsafe fn encode_frames<G: Game>(sim: *mut c_void, n: i32, env_ids: *const i32, out: *mut u8, cap: i64) -> i64 {
    unsafe { with_sim::<G, _>(sim, -1, |s| Ok(write_out(&s.encode_frames(arr(env_ids, count(n)?)?)?, out, cap))) }
}

pub unsafe fn encode_json<G: Game>(sim: *mut c_void, n: i32, env_ids: *const i32, out: *mut c_char, cap: i64) -> i64 {
    unsafe {
        with_sim::<G, _>(sim, -1, |s| {
            Ok(write_out(s.encode_json(arr(env_ids, count(n)?)?)?.as_bytes(), out as *mut u8, cap))
        })
    }
}

/// `env_id = -1`: the last call error (with `sim = NULL`: why `aa_new` failed). Returns 0 when there is
/// no error.
pub unsafe fn last_error<G: Game>(sim: *mut c_void, env_id: i32, out: *mut c_char, cap: i64) -> i64 {
    let r = catch_unwind(AssertUnwindSafe(|| {
        let msg: Option<String> = if sim.is_null() {
            NEW_ERROR.with(|e| e.borrow().clone())
        } else {
            let cs = unsafe { &mut *(sim as *mut CSim<G>) };
            if env_id == -1 {
                cs.call_error.clone()
            } else {
                match cs.sim.last_error(env_id) {
                    Ok(m) => m,
                    Err(m) => {
                        cs.call_error = Some(m);
                        return -1;
                    }
                }
            }
        };
        match msg {
            None => 0,
            Some(m) => unsafe { write_out(m.as_bytes(), out as *mut u8, cap) },
        }
    }));
    r.unwrap_or(-1)
}

pub unsafe fn snapshot_many<G: Game>(sim: *mut c_void, n: i32, env_ids: *const i32, handles: *mut u64) -> i32 {
    unsafe {
        with_sim::<G, _>(sim, 1, |s| {
            let n = count(n)?;
            s.snapshot_many(arr(env_ids, n)?, arr_mut(handles, n)?)?;
            Ok(0)
        })
    }
}

pub unsafe fn restore_many<G: Game>(sim: *mut c_void, n: i32, env_ids: *const i32, handles: *const u64) -> i32 {
    unsafe {
        with_sim::<G, _>(sim, 1, |s| {
            let n = count(n)?;
            s.restore_many(arr(env_ids, n)?, arr(handles, n)?)?;
            Ok(0)
        })
    }
}

pub unsafe fn release_many<G: Game>(sim: *mut c_void, n: i32, handles: *const u64) -> i32 {
    unsafe {
        with_sim::<G, _>(sim, 1, |s| {
            s.release_many(arr(handles, count(n)?)?)?;
            Ok(0)
        })
    }
}

pub unsafe fn reference_actions<G: Game>(sim: *mut c_void, n: i32, env_ids: *const i32, out: *mut i32) -> i32 {
    unsafe {
        with_sim::<G, _>(sim, 1, |s| {
            let n = count(n)?;
            s.reference_actions(arr(env_ids, n)?, arr_mut(out, n)?)?;
            Ok(0)
        })
    }
}

pub unsafe fn describe<G: Game>(sim: *mut c_void, env_id: i32, out: *mut c_char, cap: i64) -> i64 {
    unsafe { with_sim::<G, _>(sim, -1, |s| Ok(write_out(s.describe(env_id)?.as_bytes(), out as *mut u8, cap))) }
}

pub unsafe fn sample_many<G: Game>(
    sim: *mut c_void,
    n: i32,
    env_ids: *const i32,
    seeds: *const u64,
    sampled: *mut u8,
) -> i32 {
    unsafe {
        with_sim::<G, _>(sim, 1, |s| {
            let n = count(n)?;
            s.sample_many(arr(env_ids, n)?, arr(seeds, n)?, arr_mut(sampled, n)?)?;
            Ok(0)
        })
    }
}

pub unsafe fn state_keys<G: Game>(sim: *mut c_void, n: i32, env_ids: *const i32, keys: *mut u64) -> i32 {
    unsafe {
        with_sim::<G, _>(sim, 1, |s| {
            let n = count(n)?;
            s.state_keys(arr(env_ids, n)?, arr_mut(keys, n)?)?;
            Ok(0)
        })
    }
}

pub unsafe fn observation_keys<G: Game>(sim: *mut c_void, n: i32, env_ids: *const i32, keys: *mut u64) -> i32 {
    unsafe {
        with_sim::<G, _>(sim, 1, |s| {
            let n = count(n)?;
            s.observation_keys(arr(env_ids, n)?, arr_mut(keys, n)?)?;
            Ok(0)
        })
    }
}

pub unsafe fn proof_many<G: Game>(
    sim: *mut c_void,
    n: i32,
    env_ids: *const i32,
    proven: *mut u8,
    scores: *mut f32,
) -> i32 {
    unsafe {
        with_sim::<G, _>(sim, 1, |s| {
            let n = count(n)?;
            let p = s.spec().max_players;
            s.proof_many(arr(env_ids, n)?, arr_mut(proven, n)?, arr_mut(scores, n * p)?)?;
            Ok(0)
        })
    }
}

pub unsafe fn heuristic_values<G: Game>(sim: *mut c_void, n: i32, env_ids: *const i32, values: *mut f32) -> i32 {
    unsafe {
        with_sim::<G, _>(sim, 1, |s| {
            let n = count(n)?;
            let p = s.spec().max_players;
            s.heuristic_values(arr(env_ids, n)?, arr_mut(values, n * p)?)?;
            Ok(0)
        })
    }
}

/// Exports the C interface of protocol section 5.3 for game type `$game` from the crate that invokes
/// it (once per shared library).
#[macro_export]
macro_rules! export_c_abi {
    ($game:ty) => {
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn aa_schema(out: *mut ::std::ffi::c_char, cap: i64) -> i64 {
            unsafe { $crate::capi::schema::<$game>(out, cap) }
        }
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn aa_new(
            n_envs: i32,
            options_json: *const ::std::ffi::c_char,
        ) -> *mut ::std::ffi::c_void {
            unsafe { $crate::capi::new::<$game>(n_envs, options_json) }
        }
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn aa_free(sim: *mut ::std::ffi::c_void) {
            unsafe { $crate::capi::free::<$game>(sim) }
        }
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn aa_reset_many(
            sim: *mut ::std::ffi::c_void,
            n: i32,
            env_ids: *const i32,
            seeds: *const u64,
            settings_json: *const ::std::ffi::c_char,
        ) -> i32 {
            unsafe { $crate::capi::reset_many::<$game>(sim, n, env_ids, seeds, settings_json) }
        }
        #[unsafe(no_mangle)]
        #[allow(clippy::too_many_arguments)]
        pub unsafe extern "C" fn aa_step_many(
            sim: *mut ::std::ffi::c_void,
            n: i32,
            env_ids: *const i32,
            actions: *const i32,
            done: *mut u8,
            status: *mut i8,
            scores: *mut f32,
            scalars: *mut f32,
        ) -> i32 {
            unsafe { $crate::capi::step_many::<$game>(sim, n, env_ids, actions, done, status, scores, scalars) }
        }
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn aa_encode_into(
            sim: *mut ::std::ffi::c_void,
            n: i32,
            env_ids: *const i32,
            buffers: *const $crate::capi::AaBuffers,
        ) -> i32 {
            unsafe { $crate::capi::encode_into::<$game>(sim, n, env_ids, buffers) }
        }
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn aa_encode_frames(
            sim: *mut ::std::ffi::c_void,
            n: i32,
            env_ids: *const i32,
            out: *mut u8,
            cap: i64,
        ) -> i64 {
            unsafe { $crate::capi::encode_frames::<$game>(sim, n, env_ids, out, cap) }
        }
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn aa_encode_json(
            sim: *mut ::std::ffi::c_void,
            n: i32,
            env_ids: *const i32,
            out: *mut ::std::ffi::c_char,
            cap: i64,
        ) -> i64 {
            unsafe { $crate::capi::encode_json::<$game>(sim, n, env_ids, out, cap) }
        }
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn aa_last_error(
            sim: *mut ::std::ffi::c_void,
            env_id: i32,
            out: *mut ::std::ffi::c_char,
            cap: i64,
        ) -> i64 {
            unsafe { $crate::capi::last_error::<$game>(sim, env_id, out, cap) }
        }
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn aa_snapshot_many(
            sim: *mut ::std::ffi::c_void,
            n: i32,
            env_ids: *const i32,
            handles: *mut u64,
        ) -> i32 {
            unsafe { $crate::capi::snapshot_many::<$game>(sim, n, env_ids, handles) }
        }
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn aa_restore_many(
            sim: *mut ::std::ffi::c_void,
            n: i32,
            env_ids: *const i32,
            handles: *const u64,
        ) -> i32 {
            unsafe { $crate::capi::restore_many::<$game>(sim, n, env_ids, handles) }
        }
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn aa_release_many(sim: *mut ::std::ffi::c_void, n: i32, handles: *const u64) -> i32 {
            unsafe { $crate::capi::release_many::<$game>(sim, n, handles) }
        }
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn aa_reference_actions(
            sim: *mut ::std::ffi::c_void,
            n: i32,
            env_ids: *const i32,
            out: *mut i32,
        ) -> i32 {
            unsafe { $crate::capi::reference_actions::<$game>(sim, n, env_ids, out) }
        }
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn aa_describe(
            sim: *mut ::std::ffi::c_void,
            env_id: i32,
            out: *mut ::std::ffi::c_char,
            cap: i64,
        ) -> i64 {
            unsafe { $crate::capi::describe::<$game>(sim, env_id, out, cap) }
        }
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn aa_sample_many(
            sim: *mut ::std::ffi::c_void,
            n: i32,
            env_ids: *const i32,
            seeds: *const u64,
            sampled: *mut u8,
        ) -> i32 {
            unsafe { $crate::capi::sample_many::<$game>(sim, n, env_ids, seeds, sampled) }
        }
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn aa_state_keys(
            sim: *mut ::std::ffi::c_void,
            n: i32,
            env_ids: *const i32,
            keys: *mut u64,
        ) -> i32 {
            unsafe { $crate::capi::state_keys::<$game>(sim, n, env_ids, keys) }
        }
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn aa_observation_keys(
            sim: *mut ::std::ffi::c_void,
            n: i32,
            env_ids: *const i32,
            keys: *mut u64,
        ) -> i32 {
            unsafe { $crate::capi::observation_keys::<$game>(sim, n, env_ids, keys) }
        }
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn aa_proof_many(
            sim: *mut ::std::ffi::c_void,
            n: i32,
            env_ids: *const i32,
            proven: *mut u8,
            scores: *mut f32,
        ) -> i32 {
            unsafe { $crate::capi::proof_many::<$game>(sim, n, env_ids, proven, scores) }
        }
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn aa_heuristic_values(
            sim: *mut ::std::ffi::c_void,
            n: i32,
            env_ids: *const i32,
            values: *mut f32,
        ) -> i32 {
            unsafe { $crate::capi::heuristic_values::<$game>(sim, n, env_ids, values) }
        }
    };
}
