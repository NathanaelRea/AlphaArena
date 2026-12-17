//! Offline analysis of checkpoint actions and complete search-policy games.

use std::io::{self, BufRead, Write};

use aa_sim::Rng;
use aa_solitaire::{
    Solitaire, bot,
    game::{End, MAX_DECISIONS},
    search,
};
use serde_json::{Value, json};

fn finish(mut game: Solitaire, action: usize) -> bool {
    game.apply(action);
    while !game.is_over() {
        game.apply(bot::choose(&game));
    }
    game.won()
}

fn play_search(mut game: Solitaire, mut sampler: Rng, worlds: u32) -> Value {
    while !game.is_over() {
        let action = if game.actions.len() == 1 {
            0
        } else {
            let config = search::Config { seed: sampler.next_u64(), worlds, horizon: MAX_DECISIONS, random_percent: 5 };
            search::compare(&game, config, None).search_action
        };
        game.apply(action);
    }
    json!({
        "win": game.won(), "steps": game.decisions, "foundation_cards": game.foundation_cards(),
        "revealed": game.revealed, "passes": game.passes, "end_reason": game.end as i32,
    })
}

fn analyze(line: &str) -> Result<Value, String> {
    let request: Value = serde_json::from_str(line).map_err(|e| e.to_string())?;
    let integer = |name: &str| request[name].as_u64().ok_or_else(|| format!("{name} must be an unsigned integer"));
    let seed = integer("seed")?;
    let draw = integer("draw")?;
    let stride = integer("stride")?;
    let worlds = integer("worlds")?;
    let holdout = integer("holdout_worlds")?;
    if !(1..=3).contains(&draw) || stride == 0 || !(1..=10000).contains(&worlds) || !(1..=10000).contains(&holdout) {
        return Err("draw must be 1..=3, stride must be positive and both world counts must be 1..=10000".into());
    }
    let mut sampler = Rng::new(integer("search_seed")?);
    let actions = request["actions"].as_array().ok_or("actions must be an array")?;
    let mut game = Solitaire::start(seed, draw as u8);
    let mut proof = game.clone().with_dead_position_detection(true);
    let mut roots = Vec::new();
    let mut choices = 0;
    for (decision, action) in actions.iter().enumerate() {
        let a = action
            .as_u64()
            .and_then(|a| usize::try_from(a).ok())
            .filter(|&a| a < game.actions.len())
            .ok_or_else(|| format!("invalid action at decision {decision}"))?;
        if game.actions.len() > 1 && request["skip_counterfactuals"] != true {
            if choices % stride == 0 {
                let config = search::Config {
                    seed: sampler.next_u64(),
                    worlds: worlds as u32,
                    horizon: MAX_DECISIONS,
                    random_percent: 5,
                };
                let fit = search::compare(&game, config, None);
                let selected = fit.search_action;
                let test = search::compare(
                    &game,
                    search::Config { seed: sampler.next_u64(), worlds: holdout as u32, ..config },
                    Some(a),
                );
                let (only_search, only_model) = test.paired_wins.unwrap()[selected];
                roots.push(json!({
                    "decision": decision,
                    "model_action": a,
                    "reference_action": fit.reference_action,
                    "search_action": selected,
                    "actions": game.actions.iter().map(|action| game.action_text(action)).collect::<Vec<_>>(),
                    "selection_wins": fit.actions.iter().map(|t| t.wins).collect::<Vec<_>>(),
                    "holdout_model_wins": test.actions[a].wins,
                    "holdout_search_wins": test.actions[selected].wins,
                    "holdout_only_model": only_model,
                    "holdout_only_search": only_search,
                    "actual_model_win": finish(game.clone(), a),
                    "actual_search_win": finish(game.clone(), selected),
                }));
            }
            choices += 1;
        }
        if !proof.is_over() {
            proof.apply(a);
        }
        game.apply(a);
    }
    if !game.is_over() {
        return Err("action history ended before the game completed".into());
    }
    if proof.won() != game.won() {
        return Err("dead position detection cut off a winning line".into());
    }
    let mut report = json!({
        "dead_proven": proof.end == End::DeadPosition, "steps_saved": game.decisions - proof.decisions,
        "end_reason": game.end as i32, "steps": game.decisions,
        "seed": seed, "draw": draw, "worlds": worlds, "holdout_worlds": holdout, "model_win": game.won(), "roots": roots,
    });
    if request["play_search"] == true {
        // Always use the explicitly supplied search RNG, independently of the deal and diagnostics.
        let online_seed = integer("online_search_seed")?;
        report["search_game"] = play_search(Solitaire::start(seed, draw as u8), Rng::new(online_seed), worlds as u32);
    }
    Ok(report)
}

fn main() -> io::Result<()> {
    let mut output = io::BufWriter::new(io::stdout().lock());
    for line in io::stdin().lock().lines() {
        let value = match analyze(&line?) {
            Ok(report) => report,
            Err(error) => json!({ "error": error }),
        };
        writeln!(output, "{value}")?;
        output.flush()?;
    }
    Ok(())
}
