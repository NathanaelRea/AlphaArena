//! The out-of-process server (protocol section 6) for any `Game`. A game's server binary is one line:
//!
//! ```ignore
//! fn main() { aa_sim::server::main::<my_game::MyGame>("my-game-server") }
//! ```
//!
//! ```text
//! my-game-server --stdio              talk on stdin/stdout (nothing else is written to stdout)
//! my-game-server --socket PATH        listen on a Unix socket; each connection is one simulator
//! my-game-server --socket PATH --once exit after the first connection closes
//! ```
//!
//! Messages are little-endian. Request: u32 length (of what follows), u32 opcode, payload.
//! Response: u32 length, u32 status (0 ok, 1 error with a UTF-8 message as payload), payload.

use std::io::{self, BufReader, BufWriter, Read, Write};
use std::os::unix::fs::FileTypeExt;
use std::os::unix::net::UnixListener;
use std::panic::{AssertUnwindSafe, catch_unwind};

use crate::Game;
use crate::sim::{CallResult, Sim, panic_message};
use crate::spec::try_spec;

pub mod op {
    pub const SCHEMA: u32 = 1;
    pub const NEW: u32 = 2;
    pub const RESET: u32 = 3;
    pub const STEP: u32 = 4;
    pub const ENCODE: u32 = 5;
    pub const STEP_ENCODE: u32 = 6;
    pub const SNAPSHOT: u32 = 7;
    pub const RESTORE: u32 = 8;
    pub const RELEASE: u32 = 9;
    pub const REFERENCE: u32 = 10;
    pub const LAST_ERROR: u32 = 11;
    pub const DESCRIBE: u32 = 12;
    pub const ENCODE_JSON: u32 = 13;
    pub const CLOSE: u32 = 14;
    pub const SAMPLE: u32 = 15;
    pub const STATE_KEYS: u32 = 16;
    pub const OBSERVATION_KEYS: u32 = 17;
    pub const PROOF: u32 = 18;
    pub const HEURISTIC: u32 = 19;
}

/// Reads little-endian values from a request payload.
struct Payload<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Payload<'a> {
    fn take(&mut self, n: usize) -> CallResult<&'a [u8]> {
        let end = self.pos.checked_add(n).filter(|&e| e <= self.buf.len()).ok_or("request payload too short")?;
        let s = &self.buf[self.pos..end];
        self.pos = end;
        Ok(s)
    }
    fn u32(&mut self) -> CallResult<u32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn count(&mut self) -> CallResult<usize> {
        let n = self.u32()? as usize;
        // Every count is followed by at least 4 bytes per element; refuse sizes the payload cannot hold.
        if n > self.buf.len() {
            return Err("request payload too short".into());
        }
        Ok(n)
    }
    fn i32s(&mut self, n: usize) -> CallResult<Vec<i32>> {
        Ok(self.take(4 * n)?.as_chunks::<4>().0.iter().map(|&c| i32::from_le_bytes(c)).collect())
    }
    fn u64s(&mut self, n: usize) -> CallResult<Vec<u64>> {
        Ok(self.take(8 * n)?.as_chunks::<8>().0.iter().map(|&c| u64::from_le_bytes(c)).collect())
    }
    fn rest_str(&mut self) -> CallResult<&'a str> {
        let s = std::str::from_utf8(&self.buf[self.pos..]).map_err(|_| "string payload is not UTF-8")?;
        self.pos = self.buf.len();
        Ok(s)
    }
}

fn put_i32s(out: &mut Vec<u8>, v: impl IntoIterator<Item = i32>) {
    for x in v {
        out.extend_from_slice(&x.to_le_bytes());
    }
}

fn put_f32s(out: &mut Vec<u8>, v: &[f32]) {
    for x in v {
        out.extend_from_slice(&x.to_le_bytes());
    }
}

/// STEP: steps the envs; returns the response payload (`i32 done[n], i32 status[n], f32 scores[n*P],
/// f32 scalars[n*P*K]`) and the env ids.
fn step<G: Game>(sim: &mut Sim<G>, p: &mut Payload) -> CallResult<(Vec<u8>, Vec<i32>)> {
    let n = p.count()?;
    let ids = p.i32s(n)?;
    let actions = p.i32s(n)?;
    let (pl, k) = (sim.spec().max_players, sim.spec().n_scalars());
    let (mut done, mut status) = (vec![0u8; n], vec![0i8; n]);
    let (mut scores, mut scalars) = (vec![0f32; n * pl], vec![0f32; n * pl * k]);
    sim.step_many(&ids, &actions, &mut done, &mut status, &mut scores, &mut scalars)?;
    let mut out = Vec::with_capacity(4 * (2 * n + scores.len() + scalars.len()));
    put_i32s(&mut out, done.iter().map(|&d| d as i32));
    put_i32s(&mut out, status.iter().map(|&s| s as i32));
    put_f32s(&mut out, &scores);
    put_f32s(&mut out, &scalars);
    Ok((out, ids))
}

/// Runs one request. `sim` is None until NEW.
fn handle<G: Game>(sim: &mut Option<Sim<G>>, opcode: u32, p: &mut Payload) -> CallResult<Vec<u8>> {
    match opcode {
        op::SCHEMA => return Ok(try_spec::<G>()?.json.clone().into_bytes()),
        op::NEW => {
            let n = p.u32()?;
            *sim = Some(Sim::new(n as i64, p.rest_str()?)?);
            return Ok(Vec::new());
        }
        op::CLOSE => return Ok(Vec::new()),
        _ => {}
    }
    let sim = sim.as_mut().ok_or("NEW must come before this call")?;
    match opcode {
        op::RESET => {
            let n = p.count()?;
            let seeds = p.u64s(n)?;
            let ids = p.i32s(n)?;
            sim.reset_many(&ids, &seeds, p.rest_str()?)?;
            Ok(Vec::new())
        }
        op::STEP => Ok(step(sim, p)?.0),
        op::ENCODE => {
            let n = p.count()?;
            sim.encode_frames(&p.i32s(n)?)
        }
        op::STEP_ENCODE => {
            let (mut out, ids) = step(sim, p)?;
            out.extend(sim.encode_frames(&ids)?);
            Ok(out)
        }
        op::SNAPSHOT => {
            let n = p.count()?;
            let ids = p.i32s(n)?;
            let mut handles = vec![0u64; n];
            sim.snapshot_many(&ids, &mut handles)?;
            let mut out = (n as u32).to_le_bytes().to_vec();
            for h in handles {
                out.extend_from_slice(&h.to_le_bytes());
            }
            Ok(out)
        }
        op::RESTORE => {
            let n = p.count()?;
            let handles = p.u64s(n)?;
            sim.restore_many(&p.i32s(n)?, &handles)?;
            Ok(Vec::new())
        }
        op::RELEASE => {
            let n = p.count()?;
            sim.release_many(&p.u64s(n)?)?;
            Ok(Vec::new())
        }
        op::REFERENCE => {
            let n = p.count()?;
            let ids = p.i32s(n)?;
            let mut out = vec![0i32; n];
            sim.reference_actions(&ids, &mut out)?;
            let mut bytes = Vec::with_capacity(4 * n);
            put_i32s(&mut bytes, out);
            Ok(bytes)
        }
        op::LAST_ERROR => Ok(sim.last_error(p.i32s(1)?[0])?.unwrap_or_default().into_bytes()),
        op::DESCRIBE => Ok(sim.describe(p.i32s(1)?[0])?.into_bytes()),
        op::ENCODE_JSON => {
            let n = p.count()?;
            Ok(sim.encode_json(&p.i32s(n)?)?.into_bytes())
        }
        op::SAMPLE => {
            let n = p.count()?;
            let seeds = p.u64s(n)?;
            let mut sampled = vec![0u8; n];
            sim.sample_many(&p.i32s(n)?, &seeds, &mut sampled)?;
            let mut out = Vec::with_capacity(4 * n);
            put_i32s(&mut out, sampled.iter().map(|&s| s as i32));
            Ok(out)
        }
        op::STATE_KEYS | op::OBSERVATION_KEYS => {
            let n = p.count()?;
            let ids = p.i32s(n)?;
            let mut keys = vec![0u64; n];
            if opcode == op::STATE_KEYS {
                sim.state_keys(&ids, &mut keys)?;
            } else {
                sim.observation_keys(&ids, &mut keys)?;
            }
            let mut out = (n as u32).to_le_bytes().to_vec();
            for k in keys {
                out.extend_from_slice(&k.to_le_bytes());
            }
            Ok(out)
        }
        op::PROOF => {
            let n = p.count()?;
            let ids = p.i32s(n)?;
            let (mut proven, mut scores) = (vec![0u8; n], vec![0f32; n * sim.spec().max_players]);
            sim.proof_many(&ids, &mut proven, &mut scores)?;
            let mut out = Vec::with_capacity(4 * (n + scores.len()));
            put_i32s(&mut out, proven.iter().map(|&s| s as i32));
            put_f32s(&mut out, &scores);
            Ok(out)
        }
        op::HEURISTIC => {
            let n = p.count()?;
            let ids = p.i32s(n)?;
            let mut values = vec![0f32; n * sim.spec().max_players];
            sim.heuristic_values(&ids, &mut values)?;
            let mut out = Vec::with_capacity(4 * values.len());
            put_f32s(&mut out, &values);
            Ok(out)
        }
        _ => Err(format!("unknown opcode {opcode}")),
    }
}

/// Serves one connection (one simulator) until CLOSE or end of input.
pub fn serve<G: Game>(input: impl Read, output: impl Write) -> io::Result<()> {
    let mut r = BufReader::new(input);
    let mut w = BufWriter::new(output);
    let mut sim: Option<Sim<G>> = None;
    loop {
        let mut len = [0u8; 4];
        match r.read_exact(&mut len) {
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(()),
            other => other?,
        }
        let mut msg = vec![0u8; u32::from_le_bytes(len) as usize];
        r.read_exact(&mut msg)?;
        if msg.len() < 4 {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "request without an opcode"));
        }
        let opcode = u32::from_le_bytes(msg[..4].try_into().unwrap());
        let mut payload = Payload { buf: &msg[4..], pos: 0 };
        let result = catch_unwind(AssertUnwindSafe(|| handle(&mut sim, opcode, &mut payload)))
            .unwrap_or_else(|p| Err(format!("internal error: {}", panic_message(&*p))));
        let (status, body) = match result {
            Ok(body) => (0u32, body),
            Err(m) => (1u32, m.into_bytes()),
        };
        w.write_all(&(4 + body.len() as u32).to_le_bytes())?;
        w.write_all(&status.to_le_bytes())?;
        w.write_all(&body)?;
        w.flush()?;
        if opcode == op::CLOSE {
            return Ok(());
        }
    }
}

/// Removes `path` if it is a socket (never a regular file).
fn remove_socket(path: &str) {
    if std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_socket()) {
        let _ = std::fs::remove_file(path);
    }
}

/// Listens on a Unix socket; each connection is one simulator on its own thread. With `once`, returns
/// after the first connection closes.
pub fn listen<G: Game>(path: &str, once: bool, prog: &str) -> io::Result<()> {
    remove_socket(path); // a stale socket from an earlier run
    let listener = UnixListener::bind(path)?;
    let mut result = Ok(());
    for stream in listener.incoming() {
        let stream = match stream {
            Ok(s) => s,
            Err(e) => {
                result = Err(e);
                break;
            }
        };
        if once {
            result = stream.try_clone().and_then(|input| serve::<G>(input, stream));
            break;
        }
        let prog = prog.to_string();
        std::thread::spawn(move || {
            if let Err(e) = stream.try_clone().and_then(|input| serve::<G>(input, stream)) {
                eprintln!("{prog}: connection ended: {e}");
            }
        });
    }
    remove_socket(path);
    result
}

/// The whole `main` of a server binary: parses `--stdio | --socket PATH [--once]` and serves. Exits
/// with status 2 on bad arguments and 1 on an I/O error.
pub fn main<G: Game>(prog: &str) {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        ["--stdio"] => serve::<G>(io::stdin().lock(), io::stdout().lock()),
        ["--socket", path, rest @ ..] if rest.is_empty() || rest == ["--once"] => {
            listen::<G>(path, !rest.is_empty(), prog).map_err(|e| io::Error::new(e.kind(), format!("{path}: {e}")))
        }
        _ => {
            eprintln!("usage: {prog} (--stdio | --socket PATH [--once])");
            std::process::exit(2);
        }
    };
    if let Err(e) = result {
        eprintln!("{prog}: {e}");
        std::process::exit(1);
    }
}
