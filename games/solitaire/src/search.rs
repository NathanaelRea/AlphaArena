//! Root-action estimates from sampled deals consistent with the player's observations.

use aa_sim::Rng;

use crate::{bot, game::*};

#[derive(Clone, Copy, Debug)]
pub struct Config {
    pub worlds: u32,
    /// Total decisions to simulate, including the forced root action.
    pub horizon: u32,
    pub seed: u64,
    /// Percent of continuation decisions played uniformly instead of by the reference bot.
    pub random_percent: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Totals {
    pub wins: u32,
    pub revealed: u64,
    pub max_foundation: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Comparison {
    pub actions: Vec<Totals>,
    pub search_action: usize,
    pub reference_action: usize,
    /// For each action: worlds where it alone won, and worlds where the baseline alone won.
    pub paired_wins: Option<Vec<(u32, u32)>>,
}

fn sample(g: &Solitaire, rng: &mut Rng) -> Solitaire {
    // Derive identities from the seen set, without reading the actual hidden tableau assignments.
    let mut unseen: Vec<u8> = (0..N_CARDS as u8).filter(|&c| g.seen & bit(c) == 0).collect();
    rng.shuffle(&mut unseen);
    let mut unseen = unseen.into_iter();
    let mut world = g.clone();
    // Before the first turnover the entire stock is unseen. After turnover its order is public.
    if g.passes == 0 {
        world.stock = Stack::from_slice(&unseen.by_ref().take(g.stock.len()).collect::<Vec<_>>());
    }
    for (j, pile) in g.tab.iter().enumerate() {
        let down = g.down[j] as usize;
        world.tab[j] = Stack::from_slice(
            &unseen.by_ref().take(down).chain(pile.as_slice()[down..].iter().copied()).collect::<Vec<_>>(),
        );
    }
    assert!(unseen.next().is_none(), "expected a complete Klondike deal");
    // Preserve counters and undo history from actual play, and recompute the public action fields.
    world.refresh_actions();
    world
}

/// Evaluates all legal actions on the same sampled worlds. The continuation sees only the
/// information revealed by playing in its sampled world. Accepts running games from real deals.
pub fn compare(g: &Solitaire, config: Config, baseline: Option<usize>) -> Comparison {
    assert!(!g.is_over());
    assert!(config.worlds > 0 && config.horizon > 0 && config.random_percent <= 100);
    assert!(baseline.is_none_or(|a| a < g.actions.len()));
    let reference_action = bot::choose(g);
    let mut actions = vec![Totals::default(); g.actions.len()];
    let mut paired_wins = baseline.map(|_| vec![(0, 0); actions.len()]);
    let mut won = vec![false; actions.len()];
    for n in 0..config.worlds {
        let mut rng = Rng::stream(config.seed, n as u64);
        let world = sample(g, &mut rng);
        let continuation_seed = rng.next_u64();
        for (a, totals) in actions.iter_mut().enumerate() {
            let mut future = world.clone();
            future.apply(a);
            let mut continuation = Rng::new(continuation_seed);
            for _ in 1..config.horizon {
                if future.is_over() {
                    break;
                }
                let next = if config.random_percent > 0 && continuation.below(100) < config.random_percent {
                    continuation.below(future.actions.len() as u32) as usize
                } else {
                    bot::choose(&future)
                };
                future.apply(next);
            }
            won[a] = future.won();
            totals.wins += u32::from(won[a]);
            totals.revealed += u64::from(future.revealed);
            totals.max_foundation += u64::from(future.max_found);
        }
        if let (Some(base), Some(pairs)) = (baseline, &mut paired_wins) {
            for (a, (only_action, only_base)) in pairs.iter_mut().enumerate() {
                *only_action += u32::from(won[a] && !won[base]);
                *only_base += u32::from(!won[a] && won[base]);
            }
        }
    }
    let search_action = (0..actions.len())
        .max_by_key(|&a| {
            let t = actions[a];
            (t.wins, t.revealed, t.max_foundation, a == reference_action, std::cmp::Reverse(a))
        })
        .unwrap();
    Comparison { actions, search_action, reference_action, paired_wins }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::describe::describe;

    #[test]
    fn identical_observations_give_identical_scores() {
        let game = Solitaire::start(19, 3);
        let mut rng = Rng::new(94);
        let alternative = sample(&game, &mut rng);
        assert_ne!(game.stock, alternative.stock);
        assert_eq!(describe(&game), describe(&alternative));
        let settings = Config { worlds: 6, horizon: MAX_DECISIONS, seed: 47, random_percent: 8 };
        let results = compare(&game, settings, Some(0));
        assert_eq!(results, compare(&alternative, settings, Some(0)));
        let pairs = results.paired_wins.unwrap();
        for (a, &(only_action, only_baseline)) in pairs.iter().enumerate() {
            assert_eq!(
                i64::from(only_action) - i64::from(only_baseline),
                i64::from(results.actions[a].wins) - i64::from(results.actions[0].wins),
            );
        }
    }

    #[test]
    fn known_stock_survives_turnover_and_sampling() {
        let mut game = Solitaire::start(12, 3);
        while game.passes == 0 {
            game.apply(0);
        }
        let world = sample(&game, &mut Rng::new(43));
        assert_eq!(game.stock, world.stock);
        assert_eq!(describe(&game), describe(&world));
        let mut deck = (0..N_PILES as u8)
            .flat_map(|p| (0..world.pile_len(p)).map(move |i| (p, i)))
            .map(|(p, i)| world.pile_card(p, i))
            .collect::<Vec<_>>();
        deck.sort_unstable();
        assert_eq!(deck, (0..N_CARDS as u8).collect::<Vec<_>>());
    }
}
