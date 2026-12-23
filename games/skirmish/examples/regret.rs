//! Read one recorded native games_detail entry per line from stdin.
use aa_sim::Game;
use aa_skirmish::{Skirmish, solver};
use serde_json::{Value, json};
use std::io::BufRead;
use std::{error::Error, io};

fn analyze(row: Value) -> Result<Value, Box<dyn Error>> {
    let seed = row["seed"].as_u64().ok_or("missing seed")?;
    if !row["settings"].is_object() || !row["error"].is_null() {
        return Err("expected settings and an error-free game".into());
    }
    let cfg = aa_sim::spec::<Skirmish>().parse_settings(&row["settings"].to_string())?;
    let actions: Vec<usize> = serde_json::from_value(row["actions"].clone())?;
    if let Some(n) = row.get("steps")
        && n != actions.len()
    {
        return Err("action count mismatch".into());
    }
    let (decisions, expanded) = solver::analyze_choices(
        Skirmish::new(seed, &cfg),
        &actions,
        row["all_optimal"].as_bool().unwrap_or(false),
    )?;
    if let Some(scores) = row.get("scores") {
        let last = decisions.last().ok_or("empty trace")?;
        if scores.as_array().map(Vec::len) != Some(2)
            || scores[last.seat].as_f64() != Some(last.after)
            || scores[1 - last.seat].as_f64() != Some(1. - last.after)
        {
            return Err("terminal score mismatch".into());
        }
    }
    let steps: Vec<_> = decisions
        .iter()
        .map(|d| {
            let mut entry = json!({
                "seat": d.seat,
                "action": d.action,
                "before": d.before,
                "after": d.after,
                "alternative": d.alternative,
            });
            if let Some(choices) = &d.optimal {
                entry["optimal"] = json!(choices);
            }
            entry
        })
        .collect();
    Ok(json!({"seed":seed,"settings":row["settings"],"expanded":expanded,"steps":steps}))
}

fn main() -> Result<(), Box<dyn Error>> {
    for (i, line) in io::stdin().lock().lines().enumerate() {
        let row = serde_json::from_str(&line?)?;
        println!(
            "{}",
            analyze(row).map_err(|e| format!("line {}: {e}", i + 1))?
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_the_native_trace() {
        let row =
            json!({"seed":0,"settings":{},"actions":[1,1,4,4,4,0,7],"steps":7,"scores":[1,0]});
        let result = analyze(row.clone()).unwrap();
        assert!(result["expanded"].as_u64().unwrap() > 0);
        assert_eq!(result["steps"][0]["before"], 1.0);
        assert_eq!(result["steps"][6]["after"], 1.0);
        assert!(result["steps"][0].get("optimal").is_none());
        let mut full = row.clone();
        full["all_optimal"] = json!(true);
        let labels = analyze(full).unwrap();
        for step in labels["steps"].as_array().unwrap() {
            let choices = step["optimal"].as_array().unwrap();
            assert_eq!(
                choices.contains(&step["action"]),
                step["before"] == step["after"]
            );
            assert!(!choices.is_empty());
        }
        for (name, value) in [
            ("steps", json!(8)),
            ("scores", json!([0, 1])),
            ("error", json!("timeout")),
            ("actions", json!([0])),
        ] {
            let mut bad = row.clone();
            bad[name] = value;
            assert!(analyze(bad).is_err());
        }
    }
}
