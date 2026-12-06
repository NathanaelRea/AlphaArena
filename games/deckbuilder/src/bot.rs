//! The reference bot (capability `reference_bot`): a scripted heuristic that plays sensibly within a
//! turn (block what is coming, take kills, spend energy on the best damage) but plans nothing across
//! turns and makes simple run-level choices: it takes the highest card on a fixed damage-first list,
//! never skips, never fights elites, heals when below half HP and never removes cards. A learned
//! policy has plenty of room above it.

use crate::content::cid::*;
use crate::game::*;

/// Card pick order (first = best) for rewards and upgrades.
const TIERS: [u8; 29] = [
    BLUDGEON,
    CARNAGE,
    UPPERCUT,
    POMMEL_STRIKE,
    TWIN_STRIKE,
    CLOTHESLINE,
    HEADBUTT,
    IRON_WAVE,
    CLEAVE,
    SWORD_BOOMERANG,
    SHRUG_IT_OFF,
    INFLAME,
    IMPERVIOUS,
    BACKFLIP,
    METALLICIZE,
    NEUTRALIZE,
    DEADLY_POISON,
    BOUNCING_FLASK,
    ARMAMENTS,
    DISARM,
    SEEING_RED,
    BURNING_PACT,
    OFFERING,
    DEMON_FORM,
    FEEL_NO_PAIN,
    NOXIOUS_FUMES,
    CATALYST,
    LIMIT_BREAK,
    BARRICADE,
];

fn tier(id: u8) -> usize {
    match id {
        BASH => 0,
        STRIKE | DEFEND => 100,
        WOUND | SLIMED | DAZED => 200,
        _ => 1 + TIERS.iter().position(|&c| c == id).unwrap_or(99),
    }
}

/// The bot's choice (an index into `g.actions`). The game must not be done.
pub fn choose(g: &Game) -> usize {
    match g.phase {
        Phase::Combat => combat(g),
        Phase::Select => select(g),
        Phase::Reward => {
            let best = (0..g.offer.len()).min_by_key(|&i| tier(g.offer[i].id)).unwrap();
            g.actions.iter().position(|a| a.act == Act::Pick { offer: best as u8 }).unwrap()
        }
        Phase::Path => 0, // the normal fight, never the elite
        Phase::Rest => {
            let p = &g.player;
            let upgrades: Vec<usize> =
                (0..g.actions.len()).filter(|&i| matches!(g.actions[i].act, Act::Upgrade { .. })).collect();
            if p.hp * 2 < p.max_hp || upgrades.is_empty() {
                return 0; // heal
            }
            *upgrades
                .iter()
                .min_by_key(|&&i| match g.actions[i].act {
                    Act::Upgrade { deck } => tier(g.deck[deck as usize].id),
                    _ => usize::MAX,
                })
                .unwrap()
        }
        Phase::Done => 0,
    }
}

fn combat(g: &Game) -> usize {
    combat_with(g, 5.0)
}

/// `power_value`: what the bot thinks a power card is worth (it does not plan, so this is flat).
fn combat_with(g: &Game, power_value: f32) -> usize {
    let need = (g.incoming_damage() - g.player.block).max(0) as f32;
    let mut best = (0.0f32, 0usize); // end the turn unless something scores above 0
    for (i, a) in g.actions.iter().enumerate() {
        let Act::Play { hand, target } = a.act else { continue };
        let c = g.hand[hand as usize];
        let s = value(g, c, target, &a.fields, need, power_value) - 2.0 * a.fields[af::COST];
        if s > best.0 {
            best = (s, i);
        }
    }
    best.1
}

/// What playing `c` is worth right now (in rough HP units), ignoring anything beyond this turn.
fn value(g: &Game, c: Card, target: i8, f: &[f32; N_ACTION_FIELDS], need: f32, power_value: f32) -> f32 {
    let d = c.def();
    let magic = d.magic[c.u()] as f32;
    let tgt = (target >= 0).then(|| &g.enemies[target as usize]);
    let mut v = 0.0;
    if f[af::DAMAGE] > 0.0 {
        v += match tgt {
            Some(e) => (f[af::DAMAGE] - e.c.block as f32).clamp(0.0, e.c.hp as f32),
            None => 0.8 * f[af::DAMAGE],
        };
    }
    if f[af::KILLS] > 0.0 {
        v += 6.0 * f[af::KILLS];
        if let Some(e) = tgt {
            let (dmg, hits) = g.intent_damage(e);
            v += (dmg * hits) as f32;
        }
    }
    v += 1.3 * f[af::BLOCK].min(need) + 0.1 * (f[af::BLOCK] - need).max(0.0);
    v += 0.8 * f[af::POISON];
    let survives = f[af::KILLS] == 0.0;
    v += match c.id {
        BASH if survives => 2.0 * magic,
        UPPERCUT if survives => 3.0 * magic,
        CLOTHESLINE | NEUTRALIZE if survives => 2.0 * magic,
        POMMEL_STRIKE | SHRUG_IT_OFF | BACKFLIP | BURNING_PACT => 2.0 * magic,
        OFFERING => 2.0 * magic + 4.0 - 6.0 * 0.5,
        INFLAME | METALLICIZE | DEMON_FORM | NOXIOUS_FUMES | FEEL_NO_PAIN | BARRICADE => power_value,
        SEEING_RED => 4.5,
        DISARM => 4.0,
        LIMIT_BREAK => 3.0 * g.player.strength as f32,
        ARMAMENTS => 2.0,
        HEADBUTT => 1.0,
        SLIMED => 2.5,
        _ => 0.0,
    };
    v
}

fn select(g: &Game) -> usize {
    let zone = if g.select == Select::ToDrawTop { &g.discard } else { &g.hand };
    let card = |a: &Action| match a.act {
        Act::Select { index } => zone[index as usize],
        _ => unreachable!(),
    };
    let key = |i: &usize| {
        let c = card(&g.actions[*i]);
        match g.select {
            // Exhaust the least useful card; upgrade / put back on top the most useful one.
            Select::Exhaust => -(tier(c.id) as i64),
            _ => tier(c.id) as i64,
        }
    };
    (0..g.actions.len()).min_by_key(key).unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::content::*;

    #[test]
    fn bot_plays_legal_actions_to_the_end() {
        let mut wins = 0;
        for seed in 0..200 {
            let mut g = Game::new(seed, 0);
            while !g.is_done() {
                let a = choose(&g);
                assert!(a < g.actions.len());
                g.apply(a);
            }
            wins += (g.result == 1) as u32;
        }
        assert!(wins > 10, "reference bot won only {wins}/200");
    }

    #[test]
    fn every_card_is_ranked() {
        for id in 0..N_CARDS as u8 {
            assert!(tier(id) < 300, "{}", CARDS[id as usize].name);
        }
        let mut t = TIERS.to_vec();
        t.sort();
        t.dedup();
        assert_eq!(t.len(), TIERS.len());
        assert_eq!(TIERS.len() + 6, N_CARDS); // the rest: 3 starter and 3 status cards
    }
}

/// Headroom check (not part of the game): small scripted improvements over the reference bot in
/// run-level choices only. `cargo test --release headroom -- --ignored --nocapture`
#[cfg(test)]
mod headroom {
    use super::*;

    #[derive(Clone, Copy)]
    struct Tweaks {
        remove_basics: bool,
        skip_weak: bool,
        elites: bool,
        powers_early: bool,
    }

    fn smarter(g: &Game, t: Tweaks) -> usize {
        match g.phase {
            Phase::Rest if t.remove_basics && g.player.hp * 10 >= g.player.max_hp * 6 => {
                let pick = |id: u8| {
                    g.actions
                        .iter()
                        .position(|a| matches!(a.act, Act::Remove { deck } if g.deck[deck as usize].id == id))
                };
                pick(STRIKE).or_else(|| pick(DEFEND)).unwrap_or_else(|| choose(g))
            }
            Phase::Reward if t.skip_weak => {
                let best = (0..g.offer.len()).min_by_key(|&i| tier(g.offer[i].id)).unwrap();
                if tier(g.offer[best].id) > 12 && g.deck.len() >= 13 { g.actions.len() - 1 } else { choose(g) }
            }
            Phase::Path if t.elites && g.player.hp * 10 >= g.player.max_hp * 8 => 1,
            Phase::Combat if t.powers_early && g.turn <= 2 => combat_with(g, 25.0),
            _ => choose(g),
        }
    }

    fn win_rate(t: Tweaks, asc: u8, n: u64) -> f64 {
        let mut wins = 0;
        for seed in 0..n {
            let mut g = Game::new(seed, asc);
            while !g.is_done() {
                let a = smarter(&g, t);
                g.apply(a);
            }
            wins += (g.result == 1) as u32;
        }
        wins as f64 / n as f64
    }

    #[test]
    #[ignore]
    fn elite_stats() {
        for asc in [0u8] {
            let (mut fights, mut lost, mut deaths) = ([0u32; 3], [0i32; 3], [0u32; 3]);
            for seed in 0..4000 {
                let mut g = Game::new(seed, asc);
                let mut start: Option<(usize, i32)> = None;
                while !g.is_done() {
                    if g.phase == Phase::Path {
                        let Node::Path { elite: Enc::Elite(k), .. } = g.plan[g.floor as usize] else { panic!() };
                        start = Some((k as usize, g.player.hp));
                        g.apply(1);
                        continue;
                    }
                    if let Some((k, h)) = start
                        && !g.in_combat()
                    {
                        fights[k] += 1;
                        lost[k] += h - g.player.hp;
                        start = None;
                    }
                    let a = choose(&g);
                    g.apply(a);
                }
                if let Some((k, _)) = start {
                    fights[k] += 1;
                    deaths[k] += 1;
                }
            }
            for k in 0..3 {
                println!(
                    "elite {k}: fights {} deaths {} mean hp lost when won {:.1}",
                    fights[k],
                    deaths[k],
                    lost[k] as f64 / (fights[k] - deaths[k]) as f64
                );
            }
        }
    }

    #[test]
    #[ignore]
    fn headroom() {
        let off = Tweaks { remove_basics: false, skip_weak: false, elites: false, powers_early: false };
        for asc in [0, 2] {
            println!("asc {asc}: reference {:.3}", win_rate(off, asc, 4000));
            println!(
                "asc {asc}: + remove basics at rest {:.3}",
                win_rate(Tweaks { remove_basics: true, ..off }, asc, 4000)
            );
            println!("asc {asc}: + skip weak cards {:.3}", win_rate(Tweaks { skip_weak: true, ..off }, asc, 4000));
            println!("asc {asc}: + elites at high HP {:.3}", win_rate(Tweaks { elites: true, ..off }, asc, 4000));
            println!(
                "asc {asc}: + powers early in a fight {:.3}",
                win_rate(Tweaks { powers_early: true, ..off }, asc, 4000)
            );
            println!(
                "asc {asc}: elites + powers early {:.3}",
                win_rate(Tweaks { elites: true, powers_early: true, ..off }, asc, 4000)
            );
        }
    }
}
