//! Select complete fast reference trajectories from public training data.
//! Replay once to get the exact terminal tick, including interrupted cruises.
//! Usage: cargo run --release -p aa-paperclips --example elite -- teacher.jsonl 32 > elite.jsonl
use aa_paperclips::Paperclips;
use aa_sim::{Game, spec};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    fs::File,
    io::{BufRead, BufReader, BufWriter, Write},
};

fn main() -> std::io::Result<()> {
    let path = std::env::args().nth(1).expect("input JSONL");
    let keep: usize = std::env::args()
        .nth(2)
        .expect("number of trajectories")
        .parse()
        .unwrap();
    let rows = || File::open(&path).map(|file| BufReader::new(file).lines());
    let mut lines = rows()?;
    let mut header: Value = serde_json::from_str(&lines.next().expect("missing header")?)?;
    assert_eq!(header["game"], "paperclips");
    assert_eq!(header["teacher"]["spec"], "reference");
    assert_eq!(header["channel"], "public");
    assert_eq!(header["split"], "train");
    assert_eq!(header["source"], "teacher");
    let mut actions: HashMap<u64, Vec<usize>> = HashMap::new();
    for line in lines {
        let row: Value = serde_json::from_str(&line?)?;
        let seed = row["seed"].as_u64().unwrap();
        assert!(seed >= header["train_start"].as_u64().unwrap());
        let sequence = actions.entry(seed).or_default();
        assert_eq!(row["step"], sequence.len());
        sequence.push(row["target"]["action"].as_u64().unwrap() as usize);
    }
    let settings = spec::<Paperclips>().parse_settings("{}").unwrap();
    let mut times = Vec::new();
    for (seed, sequence) in actions {
        let mut g = Paperclips::new(seed, &settings);
        for a in sequence {
            assert_eq!(
                g.reference_action(),
                Some(a),
                "different simulator or trajectory for seed {seed}"
            );
            g.step(a);
        }
        assert!(g.is_over(), "truncated training trajectory");
        if g.completed() {
            times.push((g.state.ticks, seed));
        }
    }
    times.sort_unstable();
    assert!(keep > 0 && keep <= times.len(), "not enough completions");
    let selected: HashSet<_> = times[..keep].iter().map(|x| x.1).collect();
    header["elite"] =
        json!({"games":keep,"fastest_ticks":times[0].0,"cutoff_ticks":times[keep-1].0});
    eprintln!("{}", header["elite"]);
    let mut out = BufWriter::new(std::io::stdout().lock());
    writeln!(out, "{header}")?;
    for line in rows()?.skip(1) {
        let line = line?;
        let row: Value = serde_json::from_str(&line)?;
        if selected.contains(&row["seed"].as_u64().unwrap()) {
            writeln!(out, "{line}")?;
        }
    }
    out.flush()
}
