//! Human-readable text of a game state (capability `describe`). Shows only what the player can see.

use std::fmt::Write as _;

use crate::content::*;
use crate::game::*;
use crate::schema::ACTION_TYPE_NAMES;

fn statuses(c: &Creature) -> String {
    let mut s = String::new();
    for (name, v) in [
        ("str", c.strength),
        ("dex", c.dexterity),
        ("vuln", c.vulnerable),
        ("weak", c.weak),
        ("frail", c.frail),
        ("poison", c.poison),
    ] {
        if v != 0 {
            let _ = write!(s, " {name} {v}");
        }
    }
    for (k, &v) in c.powers.iter().enumerate() {
        if v != 0 {
            let _ = write!(s, " [{} {v}]", POWER_NAMES[k]);
        }
    }
    s
}

fn cards(v: &[Card]) -> String {
    v.iter().map(|c| c.label()).collect::<Vec<_>>().join(", ")
}

pub fn describe(g: &Game) -> String {
    let mut s = String::new();
    if !g.started {
        return "env not reset".into();
    }
    let node = ["fight", "path choice", "rest site", "boss"][g.plan[g.floor as usize].kind_index()];
    let _ = writeln!(
        s,
        "Floor {}/{} ({node}) | ascension {} | boss: {} | fights won {} (elites {}) | decisions {}",
        g.floor,
        N_FLOORS - 1,
        g.ascension,
        ENEMIES[g.boss as usize].name,
        g.fights_won,
        g.elites_won,
        g.decisions
    );
    if g.is_done() {
        let r = match g.result {
            1 => "WON".to_string(),
            0 => "LOST".to_string(),
            _ => format!("ERROR: {}", g.error.as_deref().unwrap_or("?")),
        };
        let _ = writeln!(s, "Game over: {r}. HP {}/{}", g.player.hp, g.player.max_hp);
        return s;
    }
    let p = &g.player;
    let _ = write!(s, "Player: HP {}/{}", p.hp, p.max_hp);
    if g.in_combat() {
        let _ = write!(s, " | block {} | energy {}/{} | turn {}", p.block, g.energy, ENERGY_PER_TURN, g.turn);
    }
    let _ = writeln!(s, "{}", statuses(p));
    if g.in_combat() {
        let _ = writeln!(s, "Enemies (incoming damage {}):", g.incoming_damage());
        for (i, e) in g.enemies.iter().enumerate() {
            let (intent, _, _) = move_info(e.intent, e.param);
            let (dmg, hits) = g.intent_damage(e);
            let what = if hits > 0 { format!(" {dmg}x{hits}") } else { String::new() };
            let _ = writeln!(
                s,
                "  [{i}] {} HP {}/{} block {} | intends {}{what} ({:?}){}",
                e.def().name,
                e.c.hp,
                e.c.max_hp,
                e.c.block,
                INTENT_NAMES[intent as usize],
                e.intent,
                statuses(&e.c)
            );
        }
        let _ = writeln!(s, "Hand: {}", cards(&g.hand));
        if let Some(c) = g.limbo {
            let _ = writeln!(s, "Playing: {} (choose a card: {})", c.label(), SELECT_NAMES[g.select as usize]);
        }
        let mut draw = g.draw.clone();
        draw.sort_by_key(|c| (c.id, c.up));
        let _ = writeln!(s, "Draw pile ({}, unordered): {}", draw.len(), cards(&draw));
        let _ = writeln!(s, "Discard ({}): {}", g.discard.len(), cards(&g.discard));
        if !g.exhaust.is_empty() {
            let _ = writeln!(s, "Exhausted: {}", cards(&g.exhaust));
        }
    } else {
        let _ = writeln!(s, "Deck ({}): {}", g.deck.len(), cards(&g.deck));
        if !g.offer.is_empty() {
            let _ = writeln!(s, "Card reward: {}", cards(&g.offer));
        }
    }
    let _ = writeln!(s, "Actions:");
    for (i, a) in g.actions.iter().enumerate() {
        let what = match a.act {
            Act::EndTurn => "end turn".to_string(),
            Act::Play { hand, target } => {
                let c = g.hand[hand as usize];
                let on = if target >= 0 {
                    format!(" on [{target}] {}", g.enemies[target as usize].def().name)
                } else {
                    String::new()
                };
                format!("play {}{on} (cost {})", c.label(), c.cost())
            }
            Act::Select { index } => {
                let zone = if g.select == Select::ToDrawTop { &g.discard } else { &g.hand };
                format!("choose {}", zone[index as usize].label())
            }
            Act::Pick { offer } => format!("take {}", g.offer[offer as usize].label()),
            Act::Skip => "skip the card reward".into(),
            Act::Path { elite } => format!("go to the {} fight", if elite { "elite" } else { "normal" }),
            Act::Heal => format!("rest: heal {} HP", g.rest_heal_amount()),
            Act::Upgrade { deck } => format!("upgrade {}", g.deck[deck as usize].label()),
            Act::Remove { deck } => format!("remove {}", g.deck[deck as usize].label()),
        };
        let f = &a.fields;
        let mut extra = String::new();
        for (k, name) in ["dmg", "block", "poison", "kills", "", "heal"].iter().enumerate() {
            if k != af::COST && f[k] != 0.0 {
                let _ = write!(extra, " {name} {}", f[k]);
            }
        }
        let _ = writeln!(s, "  {i}: {what} [{}]{extra}", ACTION_TYPE_NAMES[a.ty as usize]);
    }
    s
}
