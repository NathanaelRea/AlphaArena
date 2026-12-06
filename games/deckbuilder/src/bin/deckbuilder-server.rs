//! Out-of-process server for the deckbuilder (protocol section 6), and a template for simulators in
//! other languages: read a request, run the batched call, write the response.
//!
//!     deckbuilder-server --stdio              talk on stdin/stdout (nothing else is written to stdout)
//!     deckbuilder-server --socket PATH        listen on a Unix socket; each connection is one simulator
//!     deckbuilder-server --socket PATH --once exit after the first connection closes
//!
//! Messages are little-endian. Request: u32 length (of what follows), u32 opcode, payload.
//! Response: u32 length, u32 status (0 ok, 1 error with a UTF-8 message as payload), payload.

use std::io::{self, BufReader, BufWriter, Read, Write};
use std::os::unix::fs::FileTypeExt;
use std::os::unix::net::UnixListener;

use aa_deckbuilder::game::N_SCALARS;
use aa_deckbuilder::{Sim, schema_json};

const SCHEMA: u32 = 1;
const NEW: u32 = 2;
const RESET: u32 = 3;
const STEP: u32 = 4;
const ENCODE: u32 = 5;
const STEP_ENCODE: u32 = 6;
const SNAPSHOT: u32 = 7;
const RESTORE: u32 = 8;
const RELEASE: u32 = 9;
const REFERENCE: u32 = 10;
const LAST_ERROR: u32 = 11;
const DESCRIBE: u32 = 12;
const ENCODE_JSON: u32 = 13;
const CLOSE: u32 = 14;

/// Reads little-endian values from a request payload.
struct Payload<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Payload<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        let end = self.pos.checked_add(n).filter(|&e| e <= self.buf.len()).ok_or("request payload too short")?;
        let s = &self.buf[self.pos..end];
        self.pos = end;
        Ok(s)
    }
    fn u32(&mut self) -> Result<u32, String> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn i32s(&mut self, n: usize) -> Result<Vec<i32>, String> {
        Ok(self.take(4 * n)?.as_chunks::<4>().0.iter().map(|&c| i32::from_le_bytes(c)).collect())
    }
    fn u64s(&mut self, n: usize) -> Result<Vec<u64>, String> {
        Ok(self.take(8 * n)?.as_chunks::<8>().0.iter().map(|&c| u64::from_le_bytes(c)).collect())
    }
    fn rest_str(&mut self) -> Result<&'a str, String> {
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

/// STEP: steps the envs and returns the response payload (done, result, scalars) and the env ids.
fn step(sim: &mut Sim, p: &mut Payload) -> Result<(Vec<u8>, Vec<i32>), String> {
    let n = p.u32()? as usize;
    let ids = p.i32s(n)?;
    let actions = p.i32s(n)?;
    let (mut done, mut result, mut scalars) = (vec![0u8; n], vec![0i8; n], vec![0f32; n * N_SCALARS]);
    sim.step_many(&ids, &actions, &mut done, &mut result, &mut scalars)?;
    let mut out = Vec::with_capacity(n * (8 + 4 * N_SCALARS));
    put_i32s(&mut out, done.iter().map(|&d| d as i32));
    put_i32s(&mut out, result.iter().map(|&r| r as i32));
    for s in scalars {
        out.extend_from_slice(&s.to_le_bytes());
    }
    Ok((out, ids))
}

/// Runs one request. `sim` is None until NEW.
fn handle(sim: &mut Option<Sim>, op: u32, p: &mut Payload) -> Result<Vec<u8>, String> {
    match op {
        SCHEMA => return Ok(schema_json().into_bytes()),
        NEW => {
            let n = p.u32()?;
            *sim = Some(Sim::new(n as i64, p.rest_str()?)?);
            return Ok(Vec::new());
        }
        CLOSE => return Ok(Vec::new()),
        _ => {}
    }
    let sim = sim.as_mut().ok_or("NEW must come before this call")?;
    match op {
        RESET => {
            let n = p.u32()? as usize;
            let seeds = p.u64s(n)?;
            let ids = p.i32s(n)?;
            sim.reset_many(&ids, &seeds, p.rest_str()?)?;
            Ok(Vec::new())
        }
        STEP => Ok(step(sim, p)?.0),
        ENCODE => {
            let n = p.u32()? as usize;
            sim.encode_frames(&p.i32s(n)?)
        }
        STEP_ENCODE => {
            let (mut out, ids) = step(sim, p)?;
            out.extend(sim.encode_frames(&ids)?);
            Ok(out)
        }
        SNAPSHOT => {
            let n = p.u32()? as usize;
            let ids = p.i32s(n)?;
            let mut handles = vec![0u64; n];
            sim.snapshot_many(&ids, &mut handles)?;
            let mut out = (n as u32).to_le_bytes().to_vec();
            for h in handles {
                out.extend_from_slice(&h.to_le_bytes());
            }
            Ok(out)
        }
        RESTORE => {
            let n = p.u32()? as usize;
            let handles = p.u64s(n)?;
            sim.restore_many(&p.i32s(n)?, &handles)?;
            Ok(Vec::new())
        }
        RELEASE => {
            let n = p.u32()? as usize;
            sim.release_many(&p.u64s(n)?)?;
            Ok(Vec::new())
        }
        REFERENCE => {
            let n = p.u32()? as usize;
            let ids = p.i32s(n)?;
            let mut out = vec![0i32; n];
            sim.reference_actions(&ids, &mut out)?;
            let mut bytes = Vec::with_capacity(4 * n);
            put_i32s(&mut bytes, out);
            Ok(bytes)
        }
        LAST_ERROR => Ok(sim.last_error(p.i32s(1)?[0])?.unwrap_or_default().into_bytes()),
        DESCRIBE => Ok(sim.describe(p.i32s(1)?[0])?.into_bytes()),
        ENCODE_JSON => {
            let n = p.u32()? as usize;
            Ok(sim.encode_json(&p.i32s(n)?)?.into_bytes())
        }
        _ => Err(format!("unknown opcode {op}")),
    }
}

/// Serves one connection until CLOSE or end of input.
fn serve(input: impl Read, output: impl Write) -> io::Result<()> {
    let mut r = BufReader::new(input);
    let mut w = BufWriter::new(output);
    let mut sim: Option<Sim> = None;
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
        let op = u32::from_le_bytes(msg[..4].try_into().unwrap());
        let mut payload = Payload { buf: &msg[4..], pos: 0 };
        let (status, body) = match handle(&mut sim, op, &mut payload) {
            Ok(body) => (0u32, body),
            Err(m) => (1u32, m.into_bytes()),
        };
        w.write_all(&(4 + body.len() as u32).to_le_bytes())?;
        w.write_all(&status.to_le_bytes())?;
        w.write_all(&body)?;
        w.flush()?;
        if op == CLOSE {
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

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let usage = "usage: deckbuilder-server (--stdio | --socket PATH [--once])";
    let result = match args.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        ["--stdio"] => serve(io::stdin().lock(), io::stdout().lock()),
        ["--socket", path, rest @ ..] if rest.is_empty() || rest == ["--once"] => {
            let once = !rest.is_empty();
            remove_socket(path); // a stale socket from an earlier run
            let listener = match UnixListener::bind(path) {
                Ok(l) => l,
                Err(e) => {
                    eprintln!("deckbuilder-server: cannot listen on {path}: {e}");
                    std::process::exit(1);
                }
            };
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
                    result = stream.try_clone().and_then(|input| serve(input, stream));
                    break;
                }
                // One simulator per connection, each on its own thread.
                std::thread::spawn(move || {
                    if let Err(e) = stream.try_clone().and_then(|input| serve(input, stream)) {
                        eprintln!("deckbuilder-server: connection ended: {e}");
                    }
                });
            }
            remove_socket(path);
            result
        }
        _ => {
            eprintln!("{usage}");
            std::process::exit(2);
        }
    };
    if let Err(e) = result {
        eprintln!("deckbuilder-server: {e}");
        std::process::exit(1);
    }
}
