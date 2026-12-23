//! Probe design quality versus search cost. Run with
//! cargo run --release -p aa-paperclips --example frontier
//!
//! All timings target 100% exploration. Each seed reaches a genuine game state by playing the reference policy.
//! Compare nested subsets of the legal design menu, using the same ordering
//! for both searches. One design is held for 65 seconds (five seconds to set
//! it and one minute of cruise), then control returns to the reference bot.
//! The score heuristic is expected net fleet growth before drift and combat.
//! Selection timings include menu traversal and cloning but exclude rollouts.

use aa_paperclips::{Choice, Paperclips};
use aa_sim::{Game, Rng, spec};
use std::time::{Duration, Instant};

const SEEDS: usize = 16;
const MENU: usize = 64;
const DEADLINE: u64 = 21600 * 100;

struct Start {
    game: Paperclips,
    rows: [usize; MENU],
}

fn start(seed: u64) -> Start {
    let settings = spec::<Paperclips>()
        .parse_settings(r#"{"deadline":21600,"finish":"exploration"}"#)
        .unwrap();
    let mut game = Paperclips::new(seed, &settings);
    // Even before combat, 17 trust permits C(15,6)=5005 distinct allocations.
    while game.state.phase != 3 || game.state.space.trust < 17 || game.state.space.probes < 2000. {
        let index = game
            .reference_action()
            .expect("reference never reached probe menu");
        game.step(index);
    }
    let mut rows = std::array::from_fn(|i| i + MENU);
    // The menu is sorted by replication. Taking just the first rows would
    // systematically disadvantage small catalogs. Shuffle independently.
    Rng::stream(seed, 104).shuffle(&mut rows);
    Start { game, rows }
}

fn choose(game: &mut Paperclips, id: usize) {
    let i = game
        .choices()
        .iter()
        .position(|c| c.id == id)
        .expect("missing control");
    game.step(i);
}

fn score(choice: &Choice, hazard: f64) -> f64 {
    let [rep, shield, _, _] = choice.features;
    0.00005 * rep as f64 - hazard / (1. + 3. * (shield as f64).powf(1.6))
}

#[derive(Default)]
struct Stats {
    quotes: usize,
    completed: usize,
    elapsed: u64,
    growth: f64,
    cost: Duration,
}

fn select(start: &Start, n: usize, hierarchical: bool, stats: &mut Stats) -> (usize, usize) {
    let now = Instant::now();
    let game = &start.game;
    let hazard = if game.state.space_context()[11] > 0. {
        0.005
    } else {
        0.01
    };
    let mut rows = &start.rows[..n];
    if hierarchical {
        let mut best = f64::NEG_INFINITY;
        let mut pick = 0;
        for (i, row) in rows.iter().enumerate() {
            let preview = game.choices().iter().find(|c| c.id == *row).unwrap();
            stats.quotes += 1;
            let merit = score(preview, hazard);
            if merit > best {
                best = merit;
                pick = i;
            }
        }
        rows = &rows[pick..=pick];
    }
    let mut best = f64::NEG_INFINITY;
    let mut pair = (0, 0);
    for &row in rows {
        let mut submenu = game.clone();
        choose(&mut submenu, row);
        assert_eq!(game.state.ticks, submenu.state.ticks);
        assert_eq!(submenu.n_actions(), MENU);
        for choice in submenu.choices() {
            stats.quotes += 1;
            let merit = score(choice, hazard);
            if merit > best {
                best = merit;
                pair = (row, choice.id);
            }
        }
    }
    stats.cost += now.elapsed();
    pair
}

fn measure(starts: &[Start], n: usize, hierarchical: bool) {
    let mut stats = Stats::default();
    for start in starts {
        let (row, id) = select(start, n, hierarchical, &mut stats);
        let mut game = start.game.clone();
        choose(&mut game, row);
        choose(&mut game, id);
        choose(&mut game, 21);
        assert_eq!(game.state.ticks - start.game.state.ticks, 6500);
        stats.growth += game.state.space.probes / start.game.state.space.probes;
        while let Some(i) = game.reference_action() {
            game.step(i);
        }
        if game.completed() {
            stats.completed += 1;
            stats.elapsed += game.state.ticks;
        } else {
            stats.elapsed += DEADLINE;
        }
    }
    let name = if hierarchical {
        "hierarchical"
    } else {
        "exhaustive"
    };
    let k = starts.len() as f64;
    println!(
        "{name},{},{},{},{:.2},{:.3},{:.1},{:.2}",
        n * MENU,
        starts.len(),
        stats.completed,
        stats.elapsed as f64 / 100. / k,
        stats.growth / k,
        stats.quotes as f64 / k,
        stats.cost.as_secs_f64() * 1e6 / k
    );
}

fn main() {
    let starts: Vec<_> = (0..SEEDS as u64).map(start).collect();
    println!(
        "search,designs,games,completed,capped_mean_seconds,mean_probe_multiplier_65s,quotes_per_search,mean_selection_us"
    );
    for n in [1, 4, 16, 64] {
        for hierarchical in [true, false] {
            measure(&starts, n, hierarchical);
        }
    }
}
