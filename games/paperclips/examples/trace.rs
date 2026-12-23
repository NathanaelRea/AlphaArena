//! Print a reference trajectory, or replay one game from an eval --record-actions JSON.
use aa_paperclips::Paperclips;
use aa_sim::{Game, spec};
use serde_json::Value;
use std::collections::BTreeMap;

fn main() {
    let mut args = std::env::args().skip(1);
    let seed = args.next().map_or(0, |s| s.parse().expect("invalid seed"));
    let every = args
        .next()
        .map_or(100usize, |s| s.parse().expect("invalid interval"))
        .max(1);
    let replay = args.next().map(|path| {
        let data: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        assert_eq!(data["game"], "paperclips");
        data["games_detail"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["seed"] == seed)
            .expect("seed absent from evaluation")
            .clone()
    });
    let rules = replay
        .as_ref()
        .map_or_else(|| "{}".into(), |r| r["settings"].to_string());
    let settings = spec::<Paperclips>().parse_settings(&rules).unwrap();
    let mut game = Paperclips::new(seed, &settings);
    let mut i = 0usize;
    let mut phase = 0;
    let mut counts = BTreeMap::new();
    while !game.is_over() {
        let a = match &replay {
            None => game.reference_action().unwrap(),
            Some(row) => row["actions"][i].as_u64().expect("missing recorded action") as usize,
        };
        let label = game.choices()[a].label;
        *counts.entry(label).or_insert(0usize) += 1;
        if i.is_multiple_of(every) || phase != game.state.phase {
            println!("{} {} -> {}", i, game.describe(), label);
        }
        phase = game.state.phase;
        game.step(a);
        i += 1;
        assert!(i <= 100000);
    }
    if let Some(row) = replay {
        assert_eq!(row["actions"].as_array().unwrap().len(), i);
        let expected = row["scalars"]["elapsed"].as_f64().unwrap();
        assert!((expected - game.state.ticks as f64 / 100.).abs() < 0.005);
    }
    println!("{} {}", i, game.describe());
    for (label, count) in counts {
        println!("{count:5} {label}");
    }
}
