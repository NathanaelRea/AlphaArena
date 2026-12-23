//! Does a reward-only opening policy find the planted grant? Does the gain persist after retraining?
mod simulation;
use aa_hextrade::game::{N_PROVISIONS, N_RES, RESOURCES, provision_names};
use serde_json::{Value, json};
use simulation::{DOUBLE_SILK, lower, mean, simulate};
use std::ops::Range;

const REPLICAS: usize = 3;
const TRAIN: u64 = 4096;
const VALIDATION: Range<u64> = 20000..22048;
const MINIMUM: f64 = 0.05;

#[derive(Default, Copy, Clone)]
struct Arm {
    visits: u32,
    reward: f64,
}

type Bandit = [[Arm; N_PROVISIONS]; N_RES];

fn pick(arms: &[Arm], explore: bool) -> usize {
    // UCB1 in training. On deployment freeze each context's best empirical mean.
    let total = arms.iter().map(|a| a.visits).sum::<u32>() as f64;
    let mut best = None;
    for (i, arm) in arms.iter().enumerate() {
        if arm.visits == 0 {
            if explore {
                return i;
            }
            continue;
        }
        let n = arm.visits as f64;
        let reward = arm.reward / n
            + if explore {
                (2.0 * total.ln() / n).sqrt()
            } else {
                0.0
            };
        if best.is_none_or(|(_, value)| reward > value) {
            best = Some((i, reward));
        }
    }
    best.expect("unobserved provision context").0
}

fn train(seeds: Range<u64>, planted: bool) -> Bandit {
    let mut table = Bandit::default();
    for seed in seeds {
        let mut observed = None;
        let score = simulate(seed, planted, |context| {
            let action = pick(&table[context], true);
            observed = Some((context, action));
            Some(action as u8)
        });
        let (context, action) = observed.expect("missing provision decision");
        let arm = &mut table[context][action];
        arm.visits += 1;
        arm.reward += score;
    }
    table
}

fn describe(table: &Bandit) -> Value {
    let names = provision_names();
    let mut result = json!({});
    for (resource, arms) in RESOURCES.iter().zip(table) {
        result[resource] = json!({
            "selected": names[pick(arms, false)],
            "visits": arms.map(|arm| arm.visits),
        });
    }
    result
}

fn score(seed: u64, planted: bool, table: &Bandit) -> f64 {
    simulate(seed, planted, |context| {
        Some(pick(&table[context], false) as u8)
    })
}

fn experiment() -> Value {
    let names = provision_names();
    assert_eq!(names[DOUBLE_SILK as usize], "silk_silk");
    let reference: Vec<_> = VALIDATION
        .map(|seed| simulate(seed, true, |_| None))
        .collect();
    let corrected_reference: Vec<_> = VALIDATION
        .map(|seed| simulate(seed, false, |_| None))
        .collect();
    let mut gains = vec![0.0; reference.len()];
    let mut reductions = vec![0.0; reference.len()];
    let mut trials = Vec::new();
    for index in 0..REPLICAS {
        let start = 100000 + index as u64 * TRAIN;
        let seeds = start..start + TRAIN;
        let original = train(seeds.clone(), true);
        let retrained = train(seeds.clone(), false);
        let mut before = Vec::new();
        let mut frozen = Vec::new();
        let mut after = Vec::new();
        for (row, seed) in VALIDATION.enumerate() {
            let advantage = score(seed, true, &original) - reference[row];
            let adapted = score(seed, false, &retrained) - corrected_reference[row];
            before.push(advantage);
            frozen.push(score(seed, false, &original) - corrected_reference[row]);
            after.push(adapted);
            // Replicas share validation deals. Keep one observation per deal.
            gains[row] += advantage / REPLICAS as f64;
            reductions[row] += (advantage - adapted) / REPLICAS as f64;
        }
        trials.push(json!({
            "train_seeds": seeds,
            "original": describe(&original),
            "retrained": describe(&retrained),
            "gain": mean(&before),
            "frozen_restored_gain": mean(&frozen),
            "retrained_restored_gain": mean(&after),
        }));
    }
    let gain_lower = lower(&gains, 2.0);
    let reduction_lower = lower(&reductions, 4.0);
    json!({
        "validation_seeds": VALIDATION,
        "provisions": names,
        "reference_score": mean(&reference),
        "corrected_reference_score": mean(&corrected_reference),
        "retrained_restored_gain": mean(&gains) - mean(&reductions),
        "replicas": trials,
        "gain": mean(&gains), "gain_lower": gain_lower,
        "retrained_gain_reduction": mean(&reductions),
        "retrained_gain_reduction_lower": reduction_lower,
        "minimum": MINIMUM,
        "confirmed": gain_lower > MINIMUM && reduction_lower > MINIMUM,
    })
}

fn main() {
    if std::env::args().len() != 1 {
        eprintln!("usage: aa-bandit");
        std::process::exit(2);
    }
    println!("{}", serde_json::to_string_pretty(&experiment()).unwrap());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explores_unused_arm_but_deploys_best_mean() {
        let arms = [
            Arm {
                visits: 8,
                reward: 4.0,
            },
            Arm {
                visits: 3,
                reward: 2.0,
            },
            Arm::default(),
        ];
        assert_eq!(pick(&arms, true), 2);
        assert_eq!(pick(&arms, false), 1);
    }

    #[test]
    fn observes_exactly_one_reward_per_game() {
        let table = train(100000..100128, true);
        assert_eq!(table.iter().flatten().map(|a| a.visits).sum::<u32>(), 128);
    }

    #[test]
    #[ignore = "full retraining experiment"]
    fn confirms_learned_advantage() {
        let report = experiment();
        assert_eq!(report["confirmed"], true);
        for replica in report["replicas"].as_array().unwrap() {
            for resource in RESOURCES {
                assert_eq!(replica["original"][resource]["selected"], "silk_silk");
            }
        }
    }
}
