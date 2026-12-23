//! Solve layouts one by one. Only an entire 32-ply search decides draws.
use aa_sim::Game;
use aa_skirmish::{Skirmish, solver};
use serde_json::json;
use std::{collections::HashSet, error::Error, fs, time::Instant};

fn main() -> Result<(), Box<dyn Error>> {
    let mut args = std::env::args().collect::<Vec<_>>();
    let record = args.last().is_some_and(|s| s == "--line");
    if record {
        args.pop();
    }
    let [_, settings, depth, panel] = args
        .try_into()
        .map_err(|_| "usage: exact SETTINGS_JSON ABSOLUTE_PLY SEEDS_JSON_PATH [--line]")?;
    let cfg = aa_sim::spec::<Skirmish>().parse_settings(&settings)?;
    let settings: serde_json::Value = serde_json::from_str(&settings)?;
    let deadline = depth.parse::<u8>()?;
    if !(1..=32).contains(&deadline) {
        return Err("deadline must be in 1..=32".into());
    }
    let seeds: Vec<u64> = serde_json::from_slice(&fs::read(panel)?)?;
    if seeds.is_empty() {
        return Err("empty panel".into());
    }
    let mut boards = HashSet::new();
    let mut totals = [0u64; 3];
    let t = Instant::now();
    for seed in seeds {
        let g = Skirmish::new(seed, &cfg);
        if !boards.insert(g.describe()) {
            return Err(format!("seed {seed} repeats a layout").into());
        }
        let start = Instant::now();
        let (verdict, actions) = if record {
            let (r, a) = solver::line(g, deadline);
            (r, Some(a))
        } else {
            (solver::solve(g, deadline), None)
        };
        let class = match verdict.winner {
            Some(0) => "first",
            Some(1) => "second",
            Some(_) => unreachable!(),
            None if deadline == 32 => "draw",
            None => "unresolved",
        };
        totals[verdict.winner.unwrap_or(2)] += 1;
        println!(
            "{}",
            json!({
                "actions": actions,
                "settings": settings,
                "deadline": deadline,
                "seed": seed,
                "result": class,
                "expanded": verdict.expanded,
                "seconds": start.elapsed().as_secs_f64(),
            })
        );
    }
    eprintln!(
        "{settings} at {deadline} actions, {} boards, {totals:?} in {:.2}s",
        boards.len(),
        t.elapsed().as_secs_f64()
    );
    Ok(())
}
