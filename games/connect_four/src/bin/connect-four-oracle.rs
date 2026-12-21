//! The exact Connect Four oracle as a command (record format: docs/oracles.md):
//!
//! ```text
//! connect-four-oracle solve [--no-solve]
//!     reads positions from stdin, one per line, as the moves played (columns 1..7; an empty line is
//!     the empty board) and prints one JSON record per line
//! connect-four-oracle positions --split train|validation|test --seeds START:COUNT
//!         [--min-plies N] [--max-plies N] [--no-solve]
//!     prints the record of the probe position of every seed, exactly the positions the simulator
//!     plays with settings probe=SPLIT, probe_min_plies and probe_max_plies
//! ```
//!
//! `--no-solve` leaves out the oracle's values (keys, legal moves and splits only).

use std::io::{self, BufRead, Write};

use aa_connect_four::oracle::{Split, record};
use aa_connect_four::split_position;

fn run(args: &[String]) -> Result<(), String> {
    let option = |name: &str| {
        args.iter().position(|a| a == name).map(|i| args.get(i + 1).cloned().ok_or(format!("{name} needs a value")))
    };
    let number = |name: &str, default: u64| match option(name) {
        Some(v) => v?.parse::<u64>().map_err(|e| format!("{name}: {e}")),
        None => Ok(default),
    };
    let solve = !args.iter().any(|a| a == "--no-solve");
    let out = io::stdout();
    let mut out = out.lock();
    let mut emit = |v: serde_json::Value| writeln!(out, "{v}").map_err(|e| e.to_string());
    match args.first().map(String::as_str) {
        Some("solve") => {
            for line in io::stdin().lock().lines() {
                let line = line.map_err(|e| e.to_string())?;
                emit(record(line.trim(), solve)?)?;
            }
            Ok(())
        }
        Some("positions") => {
            let split = option("--split").ok_or("positions needs --split")??;
            let split = Split::parse(&split).ok_or(format!("unknown split {split}"))?;
            let seeds = option("--seeds").ok_or("positions needs --seeds START:COUNT")??;
            let (start, count) = seeds.split_once(':').ok_or("--seeds takes START:COUNT")?;
            let (start, count): (u64, u64) = (
                start.parse().map_err(|e| format!("--seeds: {e}"))?,
                count.parse().map_err(|e| format!("--seeds: {e}"))?,
            );
            let (min, max) = (number("--min-plies", 10)? as u32, number("--max-plies", 36)? as u32);
            if min < 1 || max > 40 || min > max {
                return Err("plies must satisfy 1 <= min <= max <= 40".into());
            }
            for seed in start..start + count {
                let (_, history) = split_position(seed, split, min, max);
                let key: String = history.iter().map(|&c| char::from(b'1' + c)).collect();
                let mut v = record(&key, solve)?;
                v["seed"] = seed.into();
                v["mover_seat"] = (seed % 2).into();
                emit(v)?;
            }
            Ok(())
        }
        _ => Err(
            "usage: connect-four-oracle solve | positions --split SPLIT --seeds START:COUNT (see the source header)"
                .into(),
        ),
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Err(e) = run(&args) {
        eprintln!("connect-four-oracle: {e}");
        std::process::exit(2);
    }
}
