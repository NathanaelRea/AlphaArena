//! Paired population search on training seeds. Hold out validation until the end.
use aa_paperclips::{ComputePlan, Paperclips};
use aa_sim::{Game, Rng, spec};
fn mutate(mut p: ComputePlan, rng: &mut Rng) -> ComputePlan {
    let ranges = [
        (3, 7),
        (4, 10),
        (5, 14),
        (6, 19),
        (7, 26),
        (8, 50),
        (12, 55),
        (18, 65),
        (24, 90),
        (2, 8),
        (0, 45),
        (0, 20),
        (70, 80),
    ];
    for _ in 0..=rng.below(5) {
        let i = rng.below(13) as usize;
        let (lo, hi) = ranges[i];
        p.0[i] = if rng.below(4) == 0 {
            lo + rng.below(hi - lo + 1)
        } else {
            (p.0[i] + rng.below(9)).saturating_sub(4).clamp(lo, hi)
        };
    }
    p.0[..9].sort();
    p
}
fn measure(plan: ComputePlan, start: u64, n: u64) -> [f64; 4] {
    let settings = spec::<Paperclips>().parse_settings("{}").unwrap();
    let mut stats = [0.; 4];
    for seed in start..start + n {
        let mut g = Paperclips::new(seed, &settings);
        g.state.plan = plan;
        let mut marks = [21600.; 3];
        while let Some(i) = g.reference_action() {
            let before = g.state.phase;
            let time = g.state.ticks;
            g.step(i);
            if before != g.state.phase && before < 3 {
                marks[before as usize - 1] = time as f64 / 100.;
            }
        }
        marks[2] = g.state.ticks as f64 / 100.;
        for i in 0..3 {
            stats[i] += marks[i] / n as f64;
        }
        stats[3] += f64::from(g.completed()) / n as f64;
    }
    stats
}
fn main() {
    let rounds = std::env::args()
        .nth(1)
        .map(|s| s.parse().unwrap())
        .unwrap_or(20u64);
    let mut rng = Rng::new(428);
    let mut elite = vec![ComputePlan::default()];
    for round in 0..rounds {
        let mut pop = elite.clone();
        while pop.len() < 24 {
            let parent = elite[rng.below(elite.len() as u32) as usize];
            let p = mutate(parent, &mut rng);
            if !pop.contains(&p) {
                pop.push(p);
            }
        }
        let mut scores = Vec::new();
        for batch in pop.chunks(4) {
            std::thread::scope(|s| {
                let tasks = batch
                    .iter()
                    .map(|&p| s.spawn(move || (p, measure(p, 200000 + round * 8, 8))))
                    .collect::<Vec<_>>();
                for h in tasks {
                    scores.push(h.join().unwrap());
                }
            });
        }
        scores.sort_by(|a, b| a.1[2].total_cmp(&b.1[2]));
        println!("generation {round} {:?}", scores[0]);
        elite = scores[..4].iter().map(|x| x.0).collect();
    }
    for plan in [ComputePlan::BASE].into_iter().chain(elite) {
        println!("validation {plan:?} {:?}", measure(plan, 0, 32));
    }
}
