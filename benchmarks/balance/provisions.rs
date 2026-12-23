//! Test-only Hextrade variant. The production simulator and saved models are unchanged.
mod simulation;
use aa_hextrade::game::provision_names;
use serde_json::{Value, json};
use simulation::{DOUBLE_SILK, lower, mean, simulate};
use std::ops::Range;

fn play(seed: u64, forced: Option<u8>, planted: bool) -> f64 {
    simulate(seed, planted, |_| forced)
}

const SCREEN: Range<u64> = 10000..11024;
const CONFIRM: Range<u64> = 11024..19216;
const MIN_GAIN: f64 = 0.05;

fn experiment(planted: bool, screen: Range<u64>, confirm: Range<u64>) -> Value {
    assert!(screen.end <= confirm.start && !screen.is_empty() && !confirm.is_empty());
    assert_eq!((screen.end - screen.start) % 4, 0);
    assert_eq!((confirm.end - confirm.start) % 4, 0);
    let names = provision_names();
    assert_eq!(names[DOUBLE_SILK as usize], "silk_silk");
    let mut gains = vec![0.0; names.len()];
    for seed in screen.clone() {
        let baseline = play(seed, None, planted);
        for (index, gain) in gains.iter_mut().enumerate() {
            *gain += play(seed, Some(index as u8), planted) - baseline;
        }
    }
    let mut candidates = json!({});
    for (name, gain) in names.iter().zip(&gains) {
        candidates[name] = json!(gain / (screen.end - screen.start) as f64);
    }
    // Freeze one candidate using only the screening results. Low index breaks ties.
    let best = (0..gains.len())
        .reduce(|a, b| if gains[a] >= gains[b] { a } else { b })
        .unwrap();
    let mut forced = Vec::new();
    let mut reference = Vec::new();
    let mut advantages = Vec::new();
    let mut repaired = Vec::new();
    let mut reductions = Vec::new();
    for seed in confirm.clone() {
        let selected = Some(best as u8);
        let a = play(seed, selected, planted);
        let b = play(seed, None, planted);
        let restored = play(seed, selected, false) - play(seed, None, false);
        forced.push(a);
        reference.push(b);
        advantages.push(a - b);
        repaired.push(restored);
        reductions.push(a - b - restored);
    }
    let advantage_lower = lower(&advantages, 2.0);
    let reduction_lower = lower(&reductions, 4.0);
    json!({
        "variant": if planted {"extra_hands"} else {"unchanged"},
        "screen_seeds": screen,
        "confirmation_seeds": confirm,
        "screen_gains": candidates,
        "selected": names[best],
        "forced_score": mean(&forced),
        "reference_score": mean(&reference),
        "gain": mean(&advantages),
        "gain_lower": advantage_lower,
        "restored_gain": mean(&repaired),
        "gain_reduction": mean(&reductions),
        "gain_reduction_lower": reduction_lower,
        "minimum": MIN_GAIN,
        "confirmed": advantage_lower > MIN_GAIN && reduction_lower > MIN_GAIN,
    })
}

fn main() {
    let planted = match std::env::args().skip(1).collect::<Vec<_>>().as_slice() {
        [] => true,
        [arg] if arg == "--clean" => false,
        _ => {
            eprintln!("usage: aa-provisions [--clean]");
            std::process::exit(2);
        }
    };
    println!(
        "{}",
        serde_json::to_string_pretty(&experiment(planted, SCREEN, CONFIRM)).unwrap()
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[should_panic]
    fn rejects_leakage() {
        experiment(false, 0..4, 0..4);
    }

    #[test]
    fn unchanged_rules_cannot_confirm() {
        let report = experiment(false, 0..8, 8..24);
        assert_eq!(report["gain_reduction"], 0.0);
        assert_eq!(report["confirmed"], false);
    }

    #[test]
    fn discovers_planted_choice() {
        let report = experiment(true, 2000..2128, 2128..2144);
        assert_eq!(report["selected"], "silk_silk");
        assert_eq!(report["confirmed"], false); // insufficient confirmation games
    }

    #[test]
    #[ignore = "full experiment, run with cargo test --release -- --ignored"]
    fn confirms_planted_choice() {
        let report = experiment(true, SCREEN, CONFIRM);
        assert_eq!(report["selected"], "silk_silk");
        assert_eq!(report["confirmed"], true);
    }
}
