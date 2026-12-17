//! Bindings to serde_json, toml and SHA-256 for Mojo. A read cursor shares
//! its immutable document with its parent. Mutating a view detaches it first.
//! The caller owns every returned cursor and buffer. Strings cross the FFI as
//! UTF-8 byte spans, including embedded zeroes.
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{fs, slice, str, sync::Arc};

pub struct Cursor {
    root: Arc<Value>,
    node: *const Value,
}

impl Cursor {
    fn new(value: Value) -> Box<Self> {
        let root = Arc::new(value);
        Box::new(Self {
            node: Arc::as_ptr(&root),
            root,
        })
    }

    fn view(&self, node: &Value) -> Box<Self> {
        Box::new(Self {
            root: self.root.clone(),
            node,
        })
    }

    fn data(&self) -> &Value {
        // The Arc keeps the entire tree alive. No mutation is possible while shared.
        unsafe { &*self.node }
    }

    fn edit(&mut self) -> &mut Value {
        if self.node != Arc::as_ptr(&self.root) || Arc::strong_count(&self.root) != 1 {
            self.root = Arc::new(self.data().clone());
        }
        self.node = Arc::as_ptr(&self.root);
        Arc::get_mut(&mut self.root).unwrap()
    }
}

// Only called from data.mojo with a valid String's address and byte length.
unsafe fn text<'a>(p: *const u8, n: usize) -> &'a str {
    if n == 0 {
        return "";
    }
    unsafe { str::from_utf8_unchecked(slice::from_raw_parts(p, n)) }
}

fn output(s: String, n: &mut usize) -> *mut u8 {
    *n = s.len();
    Box::into_raw(s.into_bytes().into_boxed_slice()).cast()
}

/// # Safety
/// Pass the pointer and byte count from one call to `aa_json_text` exactly once.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aa_buffer_free(p: *mut u8, n: usize) {
    drop(unsafe { Box::from_raw(std::ptr::slice_from_raw_parts_mut(p, n)) });
}

#[unsafe(no_mangle)]
pub extern "C" fn aa_json_free(_c: Box<Cursor>) {}
#[unsafe(no_mangle)]
pub extern "C" fn aa_json_copy(c: &Cursor) -> Box<Cursor> {
    c.view(c.data())
}
#[unsafe(no_mangle)]
pub extern "C" fn aa_json_new(kind: i32, i: i64, f: f64) -> Box<Cursor> {
    Cursor::new(match kind {
        1 => json!({}),
        2 => json!([]),
        3 => json!(i),
        4 => json!(f),
        5 => json!(i != 0),
        _ => Value::Null,
    })
}

/// # Safety
/// `p` must point to `n` readable bytes of UTF-8 for the duration of the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aa_json_read(
    p: *const u8,
    n: usize,
    mode: i32,
    ok: &mut i32,
) -> Box<Cursor> {
    let s = unsafe { text(p, n) };
    let result = match mode {
        0 => Ok(json!(s)),
        1 => serde_json::from_str(s).map_err(|e| e.to_string()),
        _ => toml::from_str::<toml::Table>(s)
            .map_err(|e| e.to_string())
            .and_then(|t| serde_json::to_value(t).map_err(|e| e.to_string())),
    };
    *ok = i32::from(result.is_ok());
    Cursor::new(result.unwrap_or_else(Value::String))
}

#[unsafe(no_mangle)]
pub extern "C" fn aa_json_kind(c: &Cursor) -> i32 {
    match c.data() {
        Value::Object(_) => 1,
        Value::Array(_) => 2,
        Value::Number(n) if n.is_f64() => 4,
        Value::Number(_) => 3,
        Value::Bool(_) => 5,
        Value::String(_) => 6,
        _ => 0,
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn aa_json_i(c: &Cursor, fallback: i64) -> i64 {
    c.data().as_i64().unwrap_or(fallback)
}
#[unsafe(no_mangle)]
pub extern "C" fn aa_json_f(c: &Cursor, fallback: f64) -> f64 {
    c.data().as_f64().unwrap_or(fallback)
}
#[unsafe(no_mangle)]
pub extern "C" fn aa_json_b(c: &Cursor, fallback: i32) -> i32 {
    c.data().as_bool().map_or(fallback, i32::from)
}
#[unsafe(no_mangle)]
pub extern "C" fn aa_json_len(c: &Cursor) -> usize {
    match c.data() {
        Value::Array(a) => a.len(),
        Value::Object(o) => o.len(),
        _ => 0,
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn aa_json_text(c: &Cursor, mode: i32, n: &mut usize) -> *mut u8 {
    output(
        match mode {
            0 => c.data().to_string(),
            1 => c.data().as_str().unwrap_or_default().to_owned(),
            _ => format!("{:x}", Sha256::digest(c.data().to_string().as_bytes())),
        },
        n,
    )
}

/// # Safety
/// `p` must point to `n` readable bytes of UTF-8 for the duration of the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aa_json_get(c: &Cursor, p: *const u8, n: usize) -> Box<Cursor> {
    c.view(&c.data()[unsafe { text(p, n) }])
}
/// # Safety
/// `p` must point to `n` readable bytes of UTF-8 for the duration of the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aa_json_has(c: &Cursor, p: *const u8, n: usize) -> i32 {
    i32::from(c.data().get(unsafe { text(p, n) }).is_some())
}
#[unsafe(no_mangle)]
pub extern "C" fn aa_json_at(c: &Cursor, i: usize) -> Box<Cursor> {
    c.view(&c.data()[i])
}
#[unsafe(no_mangle)]
pub extern "C" fn aa_json_keys(c: &Cursor) -> Box<Cursor> {
    Cursor::new(Value::Array(
        c.data()
            .as_object()
            .into_iter()
            .flat_map(|o| o.keys().cloned().map(Value::String))
            .collect(),
    ))
}

/// # Safety
/// `p` must point to `n` readable bytes of UTF-8 for the duration of the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aa_json_set(c: &mut Cursor, p: *const u8, n: usize, v: &Cursor) {
    if let Some(obj) = c.edit().as_object_mut() {
        obj.insert(unsafe { text(p, n) }.to_owned(), v.data().clone());
    }
}
#[unsafe(no_mangle)]
pub extern "C" fn aa_json_put(c: &mut Cursor, i: usize, v: &Cursor) {
    if let Some(arr) = c.edit().as_array_mut() {
        if i == arr.len() {
            arr.push(v.data().clone());
        } else if i < arr.len() {
            arr[i] = v.data().clone();
        }
    }
}
/// # Safety
/// `p` must point to `n` readable bytes of UTF-8 for the duration of the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aa_mkdir(p: *const u8, n: usize) -> i32 {
    i32::from(fs::create_dir_all(unsafe { text(p, n) }).is_ok())
}

use std::sync::atomic::{AtomicBool, Ordering};

static INTERRUPTED: AtomicBool = AtomicBool::new(false);

extern "C" fn stop(signum: i32) {
    if INTERRUPTED.swap(true, Ordering::Relaxed) {
        unsafe { libc::_exit(128 + signum) }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn aa_signals(install: i32) -> i32 {
    if install != 0 {
        INTERRUPTED.store(false, Ordering::Relaxed);
        unsafe {
            libc::signal(libc::SIGINT, stop as *const () as usize);
            libc::signal(libc::SIGTERM, stop as *const () as usize);
        }
    }
    i32::from(INTERRUPTED.load(Ordering::Relaxed))
}

#[unsafe(no_mangle)]
pub extern "C" fn aa_run_info() -> Box<Cursor> {
    let git = |args: &[&str]| -> Option<String> {
        let out = std::process::Command::new("git").args(args).output().ok()?;
        out.status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
    };
    Cursor::new(json!({
        "git": {
            "commit": git(&["rev-parse", "HEAD"]),
            "branch": git(&["rev-parse", "--abbrev-ref", "HEAD"]),
            "dirty": git(&["status", "--porcelain", "--untracked-files=no"]).map(|s| !s.is_empty())
        },
        "host": fs::read_to_string("/etc/hostname").ok().map(|s| s.trim().to_string()),
        "cwd": std::env::current_dir().ok(),
        "argv": std::env::args_os().map(|s|s.to_string_lossy().into_owned()).collect::<Vec<_>>(),
        "cpu_count": std::thread::available_parallelism().map(|n|n.get()).unwrap_or(1),
    }))
}
