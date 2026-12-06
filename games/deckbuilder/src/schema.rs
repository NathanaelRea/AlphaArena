//! The game's schema (protocol section 2). Field order here is the order `encode.rs` writes values in;
//! the `F_*` constants are checked against these lists by the tests.

use serde_json::{Value, json};

use crate::content::*;
use crate::game::*;

pub const PROTOCOL_VERSION: u32 = 1;
pub const GAME: &str = "deckbuilder";
pub const GAME_VERSION: &str = "1.0";

/// Entity types, in schema (and frame) order.
pub const T_PLAYER: usize = 0;
pub const T_CARD: usize = 1;
pub const T_ENEMY: usize = 2;
pub const T_POWER: usize = 3;
pub const N_TYPES: usize = 4;
pub const TYPE_NAMES: [&str; N_TYPES] = ["player", "card", "enemy", "power"];
pub const CAPS: [usize; N_TYPES] = [1, CAP_CARDS, CAP_ENEMIES, CAP_POWERS];

pub const F_PLAYER: usize = 23;
pub const F_CARD: usize = 14;
pub const F_ENEMY: usize = 11;
pub const F_POWER: usize = 3;
pub const N_FIELDS: [usize; N_TYPES] = [F_PLAYER, F_CARD, F_ENEMY, F_POWER];

pub const ACTION_TYPE_NAMES: [&str; 9] = [
    "end_turn",
    "play_card",
    "select_card",
    "pick_card",
    "skip_reward",
    "choose_path",
    "rest",
    "upgrade_card",
    "remove_card",
];

pub const FIGHT_NAMES: [&str; 4] = ["none", "normal", "elite", "boss"];

fn scale(s: f64) -> Value {
    json!({"kind": "scale", "scale": s})
}
fn log1p(s: f64) -> Value {
    json!({"kind": "log1p", "scale": s})
}

fn float(name: &str, norm: Value, description: &str) -> Value {
    json!({"name": name, "kind": "float", "norm": norm, "description": description})
}
fn status(name: &str, description: &str) -> Value {
    json!({"name": name, "kind": "float", "norm": {"kind": "symlog"}, "description": description})
}
fn boolean(name: &str, description: &str) -> Value {
    json!({"name": name, "kind": "bool", "description": description})
}
fn cat(name: &str, names: &str, description: &str) -> Value {
    json!({"name": name, "kind": "cat", "names": names, "description": description})
}
fn hint(mut field: Value, group: &str) -> Value {
    field["hint_group"] = json!(group);
    field
}
fn privileged(mut field: Value) -> Value {
    field["privileged"] = json!(true);
    field
}

pub fn player_fields() -> Vec<Value> {
    vec![
        float("hp", scale(50.0), "current hit points"),
        float("max_hp", scale(50.0), "maximum hit points"),
        float("block", log1p(10.0), "block: absorbs damage, removed at the start of your turn"),
        float("energy", json!("none"), "energy left this turn (3 per turn)"),
        status("strength", "added to the damage of each attack hit"),
        status("dexterity", "added to the block of each block card"),
        status("vulnerable", "turns left of taking 50% more attack damage"),
        status("weak", "turns left of dealing 25% less attack damage"),
        status("frail", "turns left of gaining 25% less block from cards"),
        cat("phase", "phase", "what kind of decision this is"),
        cat("select_mode", "select_mode", "the choice a card being played asks for (phase select)"),
        float("floor", scale(8.0), "floor of the run, 0..8 (8 is the boss)"),
        cat("fight", "fight_class", "kind of the current fight"),
        float("turn", scale(10.0), "turn of the current fight (1 = first)"),
        float("fights_won", scale(8.0), "fights won so far"),
        float("elites_won", json!("none"), "elite fights won so far"),
        json!({"name": "ascension", "kind": "cat", "size": MAX_ASCENSION as usize + 1,
               "description": "difficulty setting (echo of the `ascension` setting)"}),
        cat("boss", "enemy", "the boss waiting on the last floor"),
        float("deck_size", scale(10.0), "cards in the deck"),
        float("draw_count", scale(10.0), "cards in the draw pile"),
        float("discard_count", scale(10.0), "cards in the discard pile"),
        hint(
            float("incoming_damage", log1p(10.0), "total damage the enemies' shown intents will deal this turn"),
            "threat",
        ),
        hint(float("unblocked_damage", log1p(10.0), "incoming damage minus current block, at least 0"), "threat"),
    ]
}

pub fn card_fields() -> Vec<Value> {
    vec![
        cat(
            "zone",
            "zone",
            "where the card is: hand, draw pile, discard, exhaust, limbo (being played), deck (outside combat), offer (reward)",
        ),
        float("cost", json!("none"), "energy cost (-1 = unplayable)"),
        boolean("upgraded", "the card is upgraded"),
        cat("card_kind", "card_kind", "attack, skill, power or status"),
        cat("rarity", "rarity", "starter, common, uncommon, rare or special"),
        float("damage", log1p(10.0), "base damage per hit"),
        float("hits", json!("none"), "number of hits"),
        float("block", log1p(10.0), "base block"),
        status("magic", "the card's other number: vulnerable, weak, poison, strength, cards drawn, ..."),
        boolean("exhaust", "removed for the rest of the combat when played"),
        boolean("ethereal", "exhausted if still in hand at the end of the turn"),
        boolean("targeted", "needs an enemy target"),
        boolean("playable", "can be played right now"),
        privileged(float(
            "draw_position",
            scale(10.0),
            "position in the draw pile (0 = next card drawn), -1 elsewhere",
        )),
    ]
}

pub fn enemy_fields() -> Vec<Value> {
    vec![
        float("hp", scale(50.0), "current hit points"),
        float("max_hp", scale(50.0), "maximum hit points"),
        float("block", log1p(10.0), "block: removed at the start of its turn"),
        status("strength", "added to the damage of each attack hit"),
        status("vulnerable", "turns left of taking 50% more attack damage"),
        status("weak", "turns left of dealing 25% less attack damage"),
        status("poison", "loses this much HP at the start of its turn, then poison decreases by 1"),
        cat("intent", "intent", "what it will do on its turn"),
        float("intent_damage", log1p(10.0), "damage per hit of its intent, after strength, weak and your vulnerable"),
        float("intent_hits", json!("none"), "hits of its intent"),
        privileged(cat(
            "next_intent",
            "intent",
            "the move after this one, already rolled (triggers may still change it)",
        )),
    ]
}

pub fn power_fields() -> Vec<Value> {
    vec![
        status("amount", "the power's number"),
        json!({"name": "owner_player", "kind": "ref", "target": "player", "description": "the player, if the power is yours"}),
        json!({"name": "owner_enemy", "kind": "ref", "target": "enemy", "description": "the enemy that has the power"}),
    ]
}

pub fn action_fields() -> Vec<Value> {
    vec![
        hint(float("damage", log1p(10.0), "total attack damage the action deals (before block)"), "previews"),
        hint(float("block", log1p(10.0), "block the action gives"), "previews"),
        hint(float("poison", log1p(10.0), "poison the action applies"), "previews"),
        hint(float("kills", json!("none"), "enemies the action kills"), "previews"),
        float("cost", json!("none"), "energy the action costs"),
        hint(float("heal", log1p(10.0), "HP the action heals"), "previews"),
    ]
}

fn names(list: &[&str]) -> Value {
    json!(list)
}

/// The schema as a JSON value.
pub fn schema_value() -> Value {
    let card_names: Vec<&str> = CARDS.iter().map(|c| c.name).collect();
    let enemy_names: Vec<&str> = ENEMIES.iter().map(|e| e.name).collect();
    let card_slot = |optional: bool| json!({"name": "card", "target": "card", "optional": optional});
    json!({
        "protocol_version": PROTOCOL_VERSION,
        "game": GAME,
        "game_version": GAME_VERSION,
        "capabilities": ["deterministic_seed", "snapshot_restore", "reference_bot", "json_frames", "describe"],
        "name_lists": {
            "card": card_names,
            "enemy": enemy_names,
            "power": names(&POWER_NAMES),
            "intent": names(&INTENT_NAMES),
            "path": names(&PATH_NAMES),
            "zone": names(&ZONE_NAMES),
            "phase": names(&PHASE_NAMES),
            "select_mode": names(&SELECT_NAMES),
            "card_kind": names(&KIND_NAMES),
            "rarity": names(&RARITY_NAMES),
            "fight_class": names(&FIGHT_NAMES),
        },
        "settings": [
            {"name": "ascension", "kind": "int", "min": 0, "max": MAX_ASCENSION, "default": 0},
        ],
        "entity_types": [
            {"name": "player", "capacity": 1, "fields": player_fields(),
             "description": "you, and the state of the run"},
            {"name": "card", "capacity": CAP_CARDS, "names": "card", "fields": card_fields(),
             "description": "in combat: every card in the combat piles; outside combat: the deck and the reward offer"},
            {"name": "enemy", "capacity": CAP_ENEMIES, "names": "enemy", "fields": enemy_fields(),
             "description": "living enemies in the current fight"},
            {"name": "power", "capacity": CAP_POWERS, "names": "power", "fields": power_fields(),
             "description": "lasting effects, each pointing at the creature that has it"},
        ],
        "action_fields": action_fields(),
        "action_types": [
            {"name": "end_turn", "slots": [], "description": "end your turn; the enemies act"},
            {"name": "play_card", "slots": [card_slot(false), {"name": "target", "target": "enemy", "optional": true}],
             "description": "play a card from your hand, on an enemy if it needs a target"},
            {"name": "select_card", "slots": [card_slot(false)],
             "description": "the card chosen for the card being played (see player.select_mode)"},
            {"name": "pick_card", "slots": [card_slot(false)], "description": "add an offered card to the deck"},
            {"name": "skip_reward", "slots": [], "description": "take no card"},
            {"name": "choose_path", "names": "path", "slots": [], "description": "fight a normal enemy or an elite next"},
            {"name": "rest", "slots": [], "description": "rest site: heal"},
            {"name": "upgrade_card", "slots": [card_slot(false)], "description": "rest site: upgrade a deck card"},
            {"name": "remove_card", "slots": [card_slot(false)], "description": "rest site: remove a deck card"},
        ],
        "max_actions": MAX_ACTIONS,
        "outcome": {"scalars": SCALAR_NAMES.iter().map(|n| json!({"name": n})).collect::<Vec<_>>()},
    })
}

/// The schema as compact JSON text (what `schema()` returns).
pub fn schema_json() -> String {
    schema_value().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn field_counts_match_the_encoder() {
        assert_eq!(player_fields().len(), F_PLAYER);
        assert_eq!(card_fields().len(), F_CARD);
        assert_eq!(enemy_fields().len(), F_ENEMY);
        assert_eq!(power_fields().len(), F_POWER);
        assert_eq!(action_fields().len(), N_ACTION_FIELDS);
        let v = schema_value();
        let types: Vec<&str> =
            v["entity_types"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
        assert_eq!(types, TYPE_NAMES);
        let acts: Vec<&str> =
            v["action_types"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
        assert_eq!(acts, ACTION_TYPE_NAMES);
        assert_eq!(acts[at::REMOVE_CARD as usize], "remove_card");
        assert_eq!(acts[at::CHOOSE_PATH as usize], "choose_path");
    }
}
