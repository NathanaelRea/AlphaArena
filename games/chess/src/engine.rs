//! Fixed-budget Stockfish over UCI.
//!
//! Every search is limited by **nodes**, runs on one thread, and starts from a cleared hash table
//! (`ucinewgame`), so a result depends only on the position, its move history and the node budget: not
//! on the clock, the machine's speed or earlier searches. Stockfish is optional; no process is started
//! unless a setting or a tool asks for it.
//!
//! Engines are kept in a process-wide pool, one per thread that searches at the same moment, because a
//! game (`Chess`) must stay a plain value that can be cloned and sent between threads.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::Mutex;

use crate::board::{Board, Move};
use crate::game::CP_LIMIT;

/// The binary and hash size chosen on a tool's command line, ahead of the environment.
static CHOICE: Mutex<(Option<PathBuf>, Option<u32>)> = Mutex::new((None, None));
static POOL: Mutex<Vec<Stockfish>> = Mutex::new(Vec::new());

/// Sets the binary and the hash size (MB) for engines started from now on; `None` keeps the default.
pub fn configure(path: Option<PathBuf>, hash_mb: Option<u32>) {
    *CHOICE.lock().unwrap_or_else(|e| e.into_inner()) = (path, hash_mb);
}

fn executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    path.metadata().is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

/// The Stockfish binary: the path given to `configure`, `$AA_CHESS_STOCKFISH`,
/// `target/stockfish/stockfish` (tools/fetch-stockfish.sh) under `$AA_CHESS_ROOT`, the working
/// directory or the repository this crate was built in, then `$PATH`. An explicit path must exist.
pub fn find_stockfish() -> Result<PathBuf, String> {
    let chosen = CHOICE.lock().unwrap_or_else(|e| e.into_inner()).0.clone();
    let explicit =
        chosen.or_else(|| std::env::var_os("AA_CHESS_STOCKFISH").filter(|v| !v.is_empty()).map(PathBuf::from));
    if let Some(path) = explicit {
        if executable(&path) {
            return Ok(path);
        }
        return Err(format!("Stockfish binary not found or not executable: {}", path.display()));
    }
    let roots = [
        std::env::var_os("AA_CHESS_ROOT").map(PathBuf::from),
        std::env::current_dir().ok(),
        Some(Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")),
    ];
    let local = roots.into_iter().flatten().map(|root| root.join("target/stockfish/stockfish"));
    let on_path = std::env::var_os("PATH")
        .into_iter()
        .flat_map(|paths| std::env::split_paths(&paths).map(|dir| dir.join("stockfish")).collect::<Vec<_>>());
    local.chain(on_path).find(|path| executable(path)).ok_or_else(|| {
        "Stockfish is needed (settings reference = \"stockfish\" or analysis_nodes > 0) but was not found. \
         Run games/chess/tools/fetch-stockfish.sh, install it on PATH, or set AA_CHESS_STOCKFISH; \
         or use reference = \"greedy\" and analysis_nodes = 0."
            .into()
    })
}

fn hash_mb() -> u32 {
    let chosen = CHOICE.lock().unwrap_or_else(|e| e.into_inner()).1;
    chosen.or_else(|| std::env::var("AA_CHESS_STOCKFISH_HASH_MB").ok()?.parse().ok()).unwrap_or(16)
}

/// A position for the engine: the starting position, or a FEN, and the moves played from it.
pub fn position(root: Option<&Board>, moves: &[Move]) -> String {
    let mut text = root.map_or("position startpos".into(), |board| format!("position fen {}", board.fen()));
    if !moves.is_empty() {
        text.push_str(" moves");
        for m in moves {
            text.push(' ');
            text.push_str(&m.uci());
        }
    }
    text
}

/// What a search reported, for the side to move.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Analysis {
    /// Centipawns, clamped to `CP_LIMIT`; a mate in `n` counts as `CP_LIMIT - n`.
    pub cp: i32,
    /// Moves to mate (negative: the side to move is mated), when the engine sees one.
    pub mate: Option<i32>,
    /// Wins, draws and losses per thousand.
    pub wdl: Option<[u32; 3]>,
    pub pv: Vec<String>,
    pub depth: Option<u32>,
    pub nodes: Option<u64>,
    /// The move the engine would play, in UCI notation.
    pub best_move: String,
}

impl Analysis {
    pub fn expected_score(&self) -> Option<f64> {
        self.wdl.map(|[win, draw, loss]| (win as f64 + 0.5 * draw as f64) / (win + draw + loss).max(1) as f64)
    }
}

pub struct Stockfish {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    /// The process that started the engine: a forked copy must not share its pipes.
    owner: u32,
    pub name: String,
}

impl Stockfish {
    pub fn open(path: &Path, hash_mb: u32) -> Result<Stockfish, String> {
        let mut child = Command::new(path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("cannot start Stockfish at {}: {e}", path.display()))?;
        let (stdin, stdout) = (child.stdin.take().unwrap(), BufReader::new(child.stdout.take().unwrap()));
        let mut engine = Stockfish { child, stdin, stdout, owner: std::process::id(), name: "unknown".into() };
        engine.send("uci")?;
        for line in engine.read_until("uciok")? {
            if let Some(name) = line.strip_prefix("id name ") {
                engine.name = name.trim().into();
            }
        }
        engine.send("setoption name Threads value 1")?;
        engine.send(&format!("setoption name Hash value {hash_mb}"))?;
        engine.send("setoption name UCI_ShowWDL value true")?;
        engine.send("isready")?;
        engine.read_until("readyok")?;
        Ok(engine)
    }

    fn send(&mut self, line: &str) -> Result<(), String> {
        writeln!(self.stdin, "{line}").and_then(|()| self.stdin.flush()).map_err(|e| format!("Stockfish stopped: {e}"))
    }

    /// The lines up to and including the first one that starts with `last`.
    fn read_until(&mut self, last: &str) -> Result<Vec<String>, String> {
        let mut lines = Vec::new();
        loop {
            let mut line = String::new();
            match self.stdout.read_line(&mut line) {
                Ok(0) => return Err("Stockfish closed its output".into()),
                Err(e) => return Err(format!("Stockfish stopped: {e}")),
                Ok(_) => {}
            }
            let done = line.starts_with(last);
            lines.push(line.trim_end().to_string());
            if done {
                return Ok(lines);
            }
        }
    }

    /// Searches `position` (see [`position`]) with a node budget, from a cleared hash table.
    pub fn analyse(&mut self, position: &str, nodes: u32) -> Result<Analysis, String> {
        self.send("ucinewgame")?;
        self.send("isready")?;
        self.read_until("readyok")?;
        self.send(position)?;
        self.send(&format!("go nodes {nodes}"))?;
        let mut out = Analysis::default();
        for line in self.read_until("bestmove")? {
            let words: Vec<&str> = line.split_whitespace().collect();
            match words.first() {
                Some(&"bestmove") => out.best_move = words.get(1).unwrap_or(&"").to_string(),
                Some(&"info") if words.get(1) != Some(&"string") => read_info(&words, &mut out),
                _ => {}
            }
        }
        if out.best_move.is_empty() || out.best_move == "(none)" {
            return Err(format!("Stockfish found no move for {position:?}"));
        }
        Ok(out)
    }
}

/// One `info` line: the latest value of each part wins, as the search deepens.
fn read_info(words: &[&str], out: &mut Analysis) {
    let number = |i: usize| words.get(i).and_then(|w| w.parse::<i64>().ok());
    let mut i = 1;
    while i < words.len() {
        match words[i] {
            "depth" => out.depth = number(i + 1).map(|n| n as u32),
            "nodes" => out.nodes = number(i + 1).map(|n| n as u64),
            "score" => match (words.get(i + 1), number(i + 2)) {
                (Some(&"cp"), Some(cp)) => {
                    out.cp = (cp as i32).clamp(-CP_LIMIT, CP_LIMIT);
                    out.mate = None;
                }
                (Some(&"mate"), Some(n)) => {
                    let n = n as i32;
                    out.cp = if n > 0 { CP_LIMIT - n } else { -CP_LIMIT - n }.clamp(-CP_LIMIT, CP_LIMIT);
                    out.mate = Some(n);
                }
                _ => {}
            },
            "wdl" => {
                if let (Some(w), Some(d), Some(l)) = (number(i + 1), number(i + 2), number(i + 3)) {
                    out.wdl = Some([w as u32, d as u32, l as u32]);
                }
            }
            "pv" => {
                out.pv = words[i + 1..].iter().map(|w| w.to_string()).collect();
                return;
            }
            _ => {}
        }
        i += 1;
    }
}

impl Drop for Stockfish {
    fn drop(&mut self) {
        // Only the process that started the engine may stop it; a forked copy just closes its pipes.
        if self.owner == std::process::id() {
            let _ = self.send("quit");
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

/// Runs `f` with an engine from the pool, starting one when none is free. An engine that fails is
/// dropped, and the error is returned.
pub fn with<R>(f: impl FnOnce(&mut Stockfish) -> Result<R, String>) -> Result<R, String> {
    let pid = std::process::id();
    let free = {
        let mut pool = POOL.lock().unwrap_or_else(|e| e.into_inner());
        pool.retain(|engine| engine.owner == pid);
        pool.pop()
    };
    let mut engine = match free {
        Some(engine) => engine,
        None => Stockfish::open(&find_stockfish()?, hash_mb())?,
    };
    let result = f(&mut engine)?;
    POOL.lock().unwrap_or_else(|e| e.into_inner()).push(engine);
    Ok(result)
}

/// Stops every pooled engine (tools call this before they exit).
pub fn close() {
    POOL.lock().unwrap_or_else(|e| e.into_inner()).clear();
}
