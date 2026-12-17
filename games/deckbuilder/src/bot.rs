//! The reference bot (capability `reference_bot`): a scripted heuristic that plays sensibly within a
//! turn (block what is coming, take kills, spend energy on the best damage) but plans nothing across
//! turns and makes simple run-level choices: it takes the highest card on a fixed damage-first list,
//! never skips, never fights elites, heals when below half HP and never removes cards. A learned
//! policy has plenty of room above it.

use crate::content::cid::*;
use crate::game::*;

/// Card pick order (first = best) for rewards and upgrades.
const TIERS: [u8; 28] = [
    REAP,
    SUNDER,
    MAUL,
    BRAND,
    FLURRY,
    RIPOSTE,
    SWEEP,
    PIN,
    LUNGE,
    TOXIN_DART,
    RUPTURE,
    PARRY,
    BRACE,
    SIDESTEP,
    LAST_STAND,
    MIASMA,
    FLARE,
    RUMMAGE,
    SHARPEN,
    STOCKPILE,
    CULL,
    RECALL,
    EMBER_WARD,
    STONEHIDE,
    OVERDRIVE,
    FESTER,
    SPIKED_SHELL,
    BLIGHT,
];

fn tier(id: u8) -> usize {
    match id {
        HOOK => 0,
        SLASH | GUARD => 100,
        BRUISE | MUCK | HAZE => 200,
        _ => 1 + TIERS.iter().position(|&c| c == id).unwrap_or(99),
    }
}

/// The bot's choice (an index into `g.actions`). The game must not be done.
pub fn choose(g: &Deckbuilder) -> usize {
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

fn combat(g: &Deckbuilder) -> usize {
    combat_with(g, 5.0)
}

/// `power_value`: what the bot thinks a power card is worth (it does not plan, so this is flat).
fn combat_with(g: &Deckbuilder, power_value: f32) -> usize {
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
fn value(g: &Deckbuilder, c: Card, target: i8, f: &[f32; N_ACTION_FIELDS], need: f32, power_value: f32) -> f32 {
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
        if target >= 0 {
            let (dmg, hits) = g.intent_damage(target as usize);
            v += (dmg * hits) as f32;
        }
    }
    v += 1.3 * f[af::BLOCK].min(need) + 0.1 * (f[af::BLOCK] - need).max(0.0);
    v += 0.8 * f[af::POISON];
    let survives = f[af::KILLS] == 0.0;
    let attacks = tgt.is_some_and(|e| e.intends_attack());
    let attackers = g.enemies.iter().filter(|e| e.alive && e.intends_attack()).count() as f32;
    v += match c.id {
        HOOK if survives => 2.0 * magic,
        BRAND if survives => 2.0 * magic + if attacks { 3.0 } else { 0.0 },
        PARRY if attacks => 2.0 * magic,
        PIN if survives => 0.5 * magic,
        FLARE => 1.5 * magic * attackers,
        SIDESTEP | LUNGE => 2.0 * magic,
        RUMMAGE => 2.0 * magic - 1.0,
        MAUL if !survives => 4.0,
        BRACE => 0.5 * magic,
        STOCKPILE => 3.5,
        CULL => 2.0 + if g.hand.iter().any(|x| tier(x.id) >= 200) { 3.0 } else { 0.0 },
        RECALL => 2.0,
        MUCK => 2.5,
        EMBER_WARD | SHARPEN | STONEHIDE | FESTER | OVERDRIVE | SPIKED_SHELL | BLIGHT => power_value,
        _ => 0.0,
    };
    v
}

fn select(g: &Deckbuilder) -> usize {
    let zone = if g.select == Select::Recall { &g.discard } else { &g.hand };
    let card = |a: &Action| match a.act {
        Act::Select { index } => zone[index as usize],
        _ => unreachable!(),
    };
    let key = |i: &usize| {
        let c = card(&g.actions[*i]);
        match g.select {
            // Discard or exhaust the least useful card; take back the most useful one.
            Select::Discard | Select::Exhaust => -(tier(c.id) as i64),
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
            let mut g = Deckbuilder::start(seed, 0);
            while !g.is_done() {
                let a = choose(&g);
                assert!(a < g.actions.len());
                g.apply(a);
            }
            wins += g.won as u32;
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
        assert_eq!(TIERS.len() + 6, N_CARDS); // the rest: 3 starter and 3 junk cards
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

    fn smarter(g: &Deckbuilder, t: Tweaks) -> usize {
        match g.phase {
            Phase::Rest if t.remove_basics && g.player.hp * 10 >= g.player.max_hp * 6 => {
                let pick = |id: u8| {
                    g.actions
                        .iter()
                        .position(|a| matches!(a.act, Act::Remove { deck } if g.deck[deck as usize].id == id))
                };
                pick(SLASH).or_else(|| pick(GUARD)).unwrap_or_else(|| choose(g))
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
            let mut g = Deckbuilder::start(seed, asc);
            while !g.is_done() {
                let a = smarter(&g, t);
                g.apply(a);
            }
            wins += g.won as u32;
        }
        wins as f64 / n as f64
    }

    #[test]
    #[ignore]
    fn elite_stats() {
        for asc in [0u8] {
            let (mut fights, mut lost, mut deaths) = ([0u32; 3], [0i32; 3], [0u32; 3]);
            for seed in 0..4000 {
                let mut g = Deckbuilder::start(seed, asc);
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

/// Win rates of the reference bot over seeds `0..n` (what `deckbuilder-balance` reports), for quick
/// iteration in Rust: `cargo test -p aa-deckbuilder balance_table -- --ignored --nocapture`.
#[cfg(test)]
mod balance {
    use super::*;

    #[test]
    #[ignore]
    fn balance_table() {
        let n = 4000u64;
        for asc in [0u8, 1, 2, 3, 4, 5] {
            let (mut wins, mut decisions) = (0u32, 0u64);
            for seed in 0..n {
                let mut g = Deckbuilder::start(seed, asc);
                while !g.is_done() {
                    let a = choose(&g);
                    g.apply(a);
                }
                wins += g.won as u32;
                decisions += g.decisions as u64;
            }
            println!(
                "asc {asc}: reference bot {:.1}% ({:.0} decisions)",
                100.0 * wins as f64 / n as f64,
                decisions as f64 / n as f64
            );
        }
    }

    /// Where the bot's runs end and what each encounter costs it (ascension 0).
    #[test]
    #[ignore]
    fn encounter_stats() {
        use crate::content::*;
        use std::collections::BTreeMap;
        let n = 4000u64;
        // encounter name -> (fights, deaths, hp lost in fights won, turns)
        let mut stats: BTreeMap<String, (u32, u32, i64, u64)> = BTreeMap::new();
        let mut boss: BTreeMap<&str, (u32, u32)> = BTreeMap::new();
        let mut ends = [0u32; 10];
        let mut boss_hp = (0i64, 0u32);
        for seed in 0..n {
            let mut g = Deckbuilder::start(seed, 0);
            let mut cur: Option<(String, i32)> = None;
            while !g.is_done() {
                if cur.is_none() && g.in_combat() {
                    let names: Vec<&str> = g.enemies.iter().map(|e| e.def().name).collect();
                    cur = Some((names.join("+"), g.player.hp));
                    if g.floor == 8 {
                        boss_hp.0 += g.player.hp as i64;
                        boss_hp.1 += 1;
                    }
                }
                let a = choose(&g);
                g.apply(a);
                if let Some((name, hp0)) = &cur
                    && !g.in_combat()
                {
                    let st = stats.entry(name.clone()).or_default();
                    st.0 += 1;
                    if g.is_done() && !g.won {
                        st.1 += 1;
                    } else {
                        st.2 += (hp0 - g.player.hp) as i64;
                    }
                    cur = None;
                }
            }
            ends[if g.won { 9 } else { g.floor as usize }] += 1;
            let b = boss.entry(ENEMIES[g.boss as usize].name).or_default();
            if g.floor == 8 {
                b.0 += 1;
                b.1 += g.won as u32;
            }
        }
        println!(
            "runs ending on floor 0..8, 9 = won: {ends:?}; mean hp entering the boss {:.1}",
            boss_hp.0 as f64 / boss_hp.1.max(1) as f64
        );
        for (k, (f, d, lost, _)) in &stats {
            println!(
                "{k:40} fights {f:5} deaths {:5.1}% hp lost when won {:5.1}",
                100.0 * *d as f64 / *f as f64,
                *lost as f64 / (f - d).max(1) as f64
            );
        }
        for (k, (f, w)) in &boss {
            println!("boss {k}: reached {f}, won {:.1}%", 100.0 * *w as f64 / (*f).max(1) as f64);
        }
    }
}
