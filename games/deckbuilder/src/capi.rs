//! The C interface (protocol section 5.3), exported from the same shared library as the Python module,
//! so `ctypes.CDLL(aa_deckbuilder._native.__file__)` can call it.
//!
//! Every function returns 0 on success (or a length, for the text/bytes ones) and a nonzero value
//! (negative for the length-returning ones) on a call error, whose message `aa_last_error(sim, -1, ...)`
//! then holds. Functions that write text or bytes return the full length needed; if that exceeds `cap`
//! nothing is written. When there is room, text is followed by a NUL byte (not counted in the length).
//! No panic crosses this boundary.
//!
//! Safety (every function): pointers must be valid for the lengths the protocol gives (`n` elements,
//! `cap` bytes, buffers with the shapes of section 4), and `sim` must come from `aa_new` and not be
//! used from two threads at once.
#![allow(clippy::missing_safety_doc)]

use std::cell::RefCell;
use std::ffi::{CStr, c_char, c_void};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::slice;

use crate::encode::{RawBuffers, RawEntity};
use crate::game::N_SCALARS;
use crate::schema::{N_TYPES, schema_json};
use crate::sim::{CallResult, Sim, panic_message};

#[repr(C)]
pub struct AaEntityBuffers {
    pub count: *mut i32,
    pub ids: *mut i32,
    pub fields: *mut f32,
}

#[repr(C)]
pub struct AaBuffers {
    pub entities: *const AaEntityBuffers,
    pub action_count: *mut i32,
    pub action_type: *mut i32,
    pub action_id: *mut i32,
    pub action_slots: *mut i32,
    pub action_fields: *mut f32,
}

struct CSim {
    sim: Sim,
    call_error: Option<String>,
}

thread_local! {
    /// Why the last `aa_new` on this thread failed (read with `aa_last_error(NULL, -1, ...)`).
    static NEW_ERROR: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// Copies `bytes` into `out` if it fits (plus a NUL when there is room); returns the length needed.
unsafe fn write_out(bytes: &[u8], out: *mut u8, cap: i64) -> i64 {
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

unsafe fn arr<'a, T>(p: *const T, n: i32) -> CallResult<&'a [T]> {
    if n < 0 {
        return Err(format!("n = {n} is negative"));
    }
    if n == 0 {
        return Ok(&[]);
    }
    if p.is_null() {
        return Err("null array pointer".into());
    }
    Ok(unsafe { slice::from_raw_parts(p, n as usize) })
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

/// Runs `f` on the simulator, turning call errors and panics into an error code and a kept message.
unsafe fn with_sim<T>(sim: *mut c_void, err: T, f: impl FnOnce(&mut Sim) -> CallResult<T>) -> T {
    if sim.is_null() {
        return err;
    }
    let cs = unsafe { &mut *(sim as *mut CSim) };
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

#[unsafe(no_mangle)]
pub unsafe extern "C" fn aa_schema(out: *mut c_char, cap: i64) -> i64 {
    catch_unwind(|| unsafe { write_out(schema_json().as_bytes(), out as *mut u8, cap) }).unwrap_or(-1)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn aa_new(n_envs: i32, options_json: *const c_char) -> *mut c_void {
    let r = catch_unwind(|| -> CallResult<Sim> { Sim::new(n_envs as i64, unsafe { str_arg(options_json) }?) });
    match r {
        Ok(Ok(sim)) => Box::into_raw(Box::new(CSim { sim, call_error: None })) as *mut c_void,
        Ok(Err(m)) => {
            NEW_ERROR.with(|e| *e.borrow_mut() = Some(m));
            std::ptr::null_mut()
        }
        Err(p) => {
            NEW_ERROR.with(|e| *e.borrow_mut() = Some(panic_message(&*p)));
            std::ptr::null_mut()
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn aa_free(sim: *mut c_void) {
    if !sim.is_null() {
        let _ = catch_unwind(AssertUnwindSafe(|| drop(unsafe { Box::from_raw(sim as *mut CSim) })));
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn aa_reset_many(
    sim: *mut c_void,
    n: i32,
    env_ids: *const i32,
    seeds: *const u64,
    settings_json: *const c_char,
) -> i32 {
    unsafe {
        with_sim(sim, 1, |s| {
            s.reset_many(arr(env_ids, n)?, arr(seeds, n)?, str_arg(settings_json)?)?;
            Ok(0)
        })
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn aa_step_many(
    sim: *mut c_void,
    n: i32,
    env_ids: *const i32,
    actions: *const i32,
    done: *mut u8,
    result: *mut i8,
    scalars: *mut f32,
) -> i32 {
    unsafe {
        with_sim(sim, 1, |s| {
            let ids = arr(env_ids, n)?;
            let m = ids.len();
            s.step_many(
                ids,
                arr(actions, n)?,
                arr_mut(done, m)?,
                arr_mut(result, m)?,
                arr_mut(scalars, m * N_SCALARS)?,
            )?;
            Ok(0)
        })
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn aa_encode_into(
    sim: *mut c_void,
    n: i32,
    env_ids: *const i32,
    buffers: *const AaBuffers,
) -> i32 {
    unsafe {
        with_sim(sim, 1, |s| {
            let ids = arr(env_ids, n)?;
            if buffers.is_null() {
                return Err("null buffers".into());
            }
            let b = &*buffers;
            let ents = arr(b.entities, N_TYPES as i32)?;
            let raw = RawBuffers {
                ents: std::array::from_fn(|t| RawEntity {
                    count: ents[t].count,
                    ids: ents[t].ids,
                    fields: ents[t].fields,
                }),
                a_count: b.action_count,
                a_type: b.action_type,
                a_id: b.action_id,
                a_slots: b.action_slots,
                a_fields: b.action_fields,
            };
            let ptrs_ok = ents.iter().all(|e| !e.count.is_null() && !e.ids.is_null() && !e.fields.is_null())
                && ![b.action_count, b.action_type, b.action_id, b.action_slots].iter().any(|p| p.is_null())
                && !b.action_fields.is_null();
            if !ptrs_ok && !ids.is_empty() {
                return Err("null buffer pointer".into());
            }
            s.encode_into(ids, &raw)?;
            Ok(0)
        })
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn aa_encode_frames(
    sim: *mut c_void,
    n: i32,
    env_ids: *const i32,
    out: *mut u8,
    cap: i64,
) -> i64 {
    unsafe { with_sim(sim, -1, |s| Ok(write_out(&s.encode_frames(arr(env_ids, n)?)?, out, cap))) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn aa_encode_json(
    sim: *mut c_void,
    n: i32,
    env_ids: *const i32,
    out: *mut c_char,
    cap: i64,
) -> i64 {
    unsafe { with_sim(sim, -1, |s| Ok(write_out(s.encode_json(arr(env_ids, n)?)?.as_bytes(), out as *mut u8, cap))) }
}

/// `env_id = -1`: the last call error (or, with `sim = NULL`, why `aa_new` failed). Returns 0 when there
/// is no error.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aa_last_error(sim: *mut c_void, env_id: i32, out: *mut c_char, cap: i64) -> i64 {
    let r = catch_unwind(AssertUnwindSafe(|| {
        let msg: Option<String> = if sim.is_null() {
            NEW_ERROR.with(|e| e.borrow().clone())
        } else {
            let cs = unsafe { &mut *(sim as *mut CSim) };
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

#[unsafe(no_mangle)]
pub unsafe extern "C" fn aa_snapshot_many(sim: *mut c_void, n: i32, env_ids: *const i32, handles: *mut u64) -> i32 {
    unsafe {
        with_sim(sim, 1, |s| {
            let ids = arr(env_ids, n)?;
            s.snapshot_many(ids, arr_mut(handles, ids.len())?)?;
            Ok(0)
        })
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn aa_restore_many(sim: *mut c_void, n: i32, env_ids: *const i32, handles: *const u64) -> i32 {
    unsafe {
        with_sim(sim, 1, |s| {
            s.restore_many(arr(env_ids, n)?, arr(handles, n)?)?;
            Ok(0)
        })
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn aa_release_many(sim: *mut c_void, n: i32, handles: *const u64) -> i32 {
    unsafe {
        with_sim(sim, 1, |s| {
            s.release_many(arr(handles, n)?)?;
            Ok(0)
        })
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn aa_reference_actions(sim: *mut c_void, n: i32, env_ids: *const i32, out: *mut i32) -> i32 {
    unsafe {
        with_sim(sim, 1, |s| {
            let ids = arr(env_ids, n)?;
            s.reference_actions(ids, arr_mut(out, ids.len())?)?;
            Ok(0)
        })
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn aa_describe(sim: *mut c_void, env_id: i32, out: *mut c_char, cap: i64) -> i64 {
    unsafe { with_sim(sim, -1, |s| Ok(write_out(s.describe(env_id)?.as_bytes(), out as *mut u8, cap))) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::{CAP_CARDS, MAX_ACTIONS, N_ACTION_FIELDS, N_SLOTS};
    use crate::schema::{CAPS, N_FIELDS};

    #[test]
    fn c_interface_round_trip() {
        unsafe {
            let need = aa_schema(std::ptr::null_mut(), 0);
            let mut buf = vec![0u8; need as usize + 1];
            assert_eq!(aa_schema(buf.as_mut_ptr() as *mut c_char, buf.len() as i64), need);
            assert_eq!(&buf[..need as usize], schema_json().as_bytes());

            assert!(aa_new(0, std::ptr::null()).is_null());
            let mut msg = [0u8; 256];
            let len = aa_last_error(std::ptr::null_mut(), -1, msg.as_mut_ptr() as *mut c_char, 256);
            assert!(len > 0 && std::str::from_utf8(&msg[..len as usize]).unwrap().contains("n_envs"));

            let sim = aa_new(2, c"{}".as_ptr());
            assert!(!sim.is_null());
            let ids = [0i32, 1];
            assert_eq!(aa_reset_many(sim, 2, ids.as_ptr(), [5u64, 6].as_ptr(), c"{\"ascension\": 1}".as_ptr()), 0);
            assert_ne!(aa_reset_many(sim, 2, ids.as_ptr(), [5u64, 6].as_ptr(), c"{\"nope\": 1}".as_ptr()), 0);
            assert!(aa_last_error(sim, -1, msg.as_mut_ptr() as *mut c_char, 256) > 0);

            let n = 2usize;
            let mut count = vec![vec![0i32; n]; N_TYPES];
            let mut eids: Vec<Vec<i32>> = (0..N_TYPES).map(|t| vec![0; n * CAPS[t]]).collect();
            let mut fields: Vec<Vec<f32>> = (0..N_TYPES).map(|t| vec![0.0; n * CAPS[t] * N_FIELDS[t]]).collect();
            let ents: Vec<AaEntityBuffers> = (0..N_TYPES)
                .map(|t| AaEntityBuffers {
                    count: count[t].as_mut_ptr(),
                    ids: eids[t].as_mut_ptr(),
                    fields: fields[t].as_mut_ptr(),
                })
                .collect();
            let (mut ac, mut aty, mut aid) = (vec![0i32; n], vec![0i32; n * MAX_ACTIONS], vec![0i32; n * MAX_ACTIONS]);
            let (mut asl, mut afl) =
                (vec![0i32; n * MAX_ACTIONS * N_SLOTS], vec![0f32; n * MAX_ACTIONS * N_ACTION_FIELDS]);
            let bufs = AaBuffers {
                entities: ents.as_ptr(),
                action_count: ac.as_mut_ptr(),
                action_type: aty.as_mut_ptr(),
                action_id: aid.as_mut_ptr(),
                action_slots: asl.as_mut_ptr(),
                action_fields: afl.as_mut_ptr(),
            };
            assert_eq!(aa_encode_into(sim, 2, ids.as_ptr(), &bufs), 0);
            assert_eq!(count[0], vec![1, 1]);
            assert!(count[1][0] > 0 && count[1][0] as usize <= CAP_CARDS);
            assert!(ac[0] >= 1);

            let (mut done, mut res, mut sc) = ([0u8; 2], [0i8; 2], [0f32; 2 * N_SCALARS]);
            assert_eq!(
                aa_step_many(
                    sim,
                    2,
                    ids.as_ptr(),
                    [0, 500].as_ptr(),
                    done.as_mut_ptr(),
                    res.as_mut_ptr(),
                    sc.as_mut_ptr()
                ),
                0
            );
            assert_eq!((done[1], res[1]), (1, -1));
            assert!(aa_last_error(sim, 1, msg.as_mut_ptr() as *mut c_char, 256) > 0);
            assert_eq!(aa_last_error(sim, 0, msg.as_mut_ptr() as *mut c_char, 256), 0);

            let mut h = [0u64; 1];
            assert_eq!(aa_snapshot_many(sim, 1, ids.as_ptr(), h.as_mut_ptr()), 0);
            assert_eq!(aa_restore_many(sim, 1, [1].as_ptr(), h.as_ptr()), 0);
            assert_eq!(aa_release_many(sim, 1, h.as_ptr()), 0);
            assert_ne!(aa_release_many(sim, 1, h.as_ptr()), 0);
            let mut out = [0i32; 2];
            assert_eq!(aa_reference_actions(sim, 2, ids.as_ptr(), out.as_mut_ptr()), 0);
            let need = aa_encode_frames(sim, 2, ids.as_ptr(), std::ptr::null_mut(), 0);
            assert!(need > 0);
            let need = aa_describe(sim, 0, std::ptr::null_mut(), 0);
            assert!(need > 0);
            assert!(aa_describe(sim, 7, std::ptr::null_mut(), 0) < 0);
            aa_free(sim);
        }
    }
}
