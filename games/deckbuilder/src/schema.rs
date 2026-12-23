//! The game's schema (protocol section 2), written with `aa_sim::schema`. Field order here is the order
//! `encode.rs` writes values in (the crate checks the counts on every frame); entity and action type
//! order matches the `T_*` and `at::*` constants (checked by the tests).

use aa_sim::schema::{ActionType, EntityType, Field, Schema, Setting};
use serde_json::Value;

use crate::content::*;
use crate::game::*;

pub const GAME: &str = "deckbuilder";
pub const GAME_VERSION: &str = "2.0";

/// Entity types, in schema (and frame) order.
pub const T_PLAYER: usize = 0;
pub const T_CARD: usize = 1;
pub const T_ENEMY: usize = 2;
pub const T_POWER: usize = 3;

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

fn hp(name: &str, text: &str) -> Field {
    Field::float(name).scale(50.0).describe(text)
}
fn amount(name: &str, text: &str) -> Field {
    Field::float(name).log1p(10.0).describe(text)
}
fn count(name: &str, scale: f64, text: &str) -> Field {
    Field::float(name).scale(scale).describe(text)
}
fn plain(name: &str, text: &str) -> Field {
    Field::float(name).no_norm().describe(text)
}
fn status(name: &str, text: &str) -> Field {
    Field::float(name).symlog().describe(text)
}
fn flag(name: &str, text: &str) -> Field {
    Field::boolean(name).describe(text)
}

pub fn player_fields() -> Vec<Field> {
    vec![
        hp("hp", "current hit points"),
        hp("max_hp", "maximum hit points"),
        amount("block", "block: absorbs damage, removed at the start of your turn"),
        plain("energy", "energy left this turn (3 per turn)"),
        status("strength", "added to the damage of each attack hit"),
        status("dexterity", "added to the block of each block card"),
        status("vulnerable", "turns left of taking 50% more attack damage"),
        status("weak", "turns left of dealing 25% less attack damage"),
        status("brittle", "turns left of gaining 2 less block from each block card"),
        Field::cat("phase", "phase").describe("what kind of decision this is"),
        Field::cat("select_mode", "select_mode").describe("the choice a card being played asks for (phase select)"),
        count("floor", 8.0, "floor of the run, 0..8 (8 is the boss)"),
        Field::cat("fight", "fight_class").describe("kind of the current fight"),
        count("turn", 10.0, "turn of the current fight (1 = first)"),
        count("fights_won", 8.0, "fights won so far"),
        plain("elites_won", "elite fights won so far"),
        Field::cat_size("ascension", MAX_ASCENSION as usize + 1)
            .describe("difficulty setting (echo of the `ascension` setting)"),
        Field::cat("boss", "enemy").describe("the boss waiting on the last floor"),
        count("deck_size", 10.0, "cards in the deck"),
        count("draw_count", 10.0, "cards in the draw pile"),
        count("discard_count", 10.0, "cards in the discard pile"),
        amount("incoming_damage", "total damage the enemies' shown intents will deal this turn").hint("threat"),
        amount("unblocked_damage", "incoming damage minus current block, at least 0").hint("threat"),
    ]
}

pub fn card_fields() -> Vec<Field> {
    vec![
        Field::cat("zone", "zone").describe(
            "where the card is: hand, draw pile, discard, exhaust, limbo (being played), deck (outside combat), offer (reward)",
        ),
        plain("cost", "energy cost (-1 = unplayable)"),
        flag("upgraded", "the card is upgraded"),
        Field::cat("card_kind", "card_kind").describe("attack, skill, power or status"),
        Field::cat("rarity", "rarity").describe("starter, common, uncommon, rare or special"),
        amount("damage", "base damage per hit"),
        plain("hits", "number of hits"),
        amount("block", "base block"),
        status("magic", "the card's other number: vulnerable, weak, poison, strength, cards drawn, bonus damage, ..."),
        flag("exhaust", "removed for the rest of the combat when played"),
        flag("fleeting", "exhausted if still in hand at the end of the turn"),
        flag("targeted", "needs an enemy target"),
        flag("playable", "can be played right now"),
        count("draw_position", 10.0, "position in the draw pile (0 = next card drawn), -1 elsewhere").privileged(),
    ]
}

pub fn enemy_fields() -> Vec<Field> {
    vec![
        hp("hp", "current hit points"),
        hp("max_hp", "maximum hit points"),
        amount("block", "block: removed at the start of its turn"),
        status("strength", "added to the damage of each attack hit"),
        status("vulnerable", "turns left of taking 50% more attack damage"),
        status("weak", "turns left of dealing 25% less attack damage"),
        status("poison", "loses this much HP at the start of its turn, then poison decreases by 1"),
        Field::cat("intent", "intent").describe("what it will do on its turn"),
        amount("intent_damage", "damage per hit of its intent, after strength, weak and your vulnerable"),
        plain("intent_hits", "hits of its intent"),
        Field::cat("next_intent", "intent").describe("the move after this one, already rolled").privileged(),
    ]
}

pub fn power_fields() -> Vec<Field> {
    vec![
        status("amount", "the power's number"),
        Field::reference("owner_player", "player").describe("the player, if the power is yours"),
        Field::reference("owner_enemy", "enemy").describe("the enemy that has the power"),
    ]
}

pub fn action_fields() -> Vec<Field> {
    vec![
        amount("damage", "total attack damage the action deals (before block)").hint("previews"),
        amount("block", "block the action gives").hint("previews"),
        amount("poison", "poison the action applies").hint("previews"),
        plain("kills", "enemies the action kills").hint("previews"),
        plain("cost", "energy the action costs"),
        amount("heal", "HP the action heals").hint("previews"),
    ]
}

/// The schema (what `schema()` returns).
pub fn schema() -> Value {
    let card = |name: &str| ActionType::new(name).slot("card", "card");
    Schema::new(GAME, GAME_VERSION)
        .all_capabilities()
        .planning(&["sample_hidden", "state_key", "observation_key", "heuristic_value"])
        .name_list("card", CARDS.iter().map(|c| c.name))
        .name_list("enemy", ENEMIES.iter().map(|e| e.name))
        .name_list("power", POWER_NAMES)
        .name_list("intent", INTENT_NAMES)
        .name_list("path", PATH_NAMES)
        .name_list("zone", ZONE_NAMES)
        .name_list("phase", PHASE_NAMES)
        .name_list("select_mode", SELECT_NAMES)
        .name_list("card_kind", KIND_NAMES)
        .name_list("rarity", RARITY_NAMES)
        .name_list("fight_class", FIGHT_NAMES)
        .setting(Setting::int("ascension", 0, MAX_ASCENSION as i64, 0))
        .setting(Setting::int("lesson", 0, 6, 0))
        .setting(Setting::int("exhaust_recall", 0, 1, 0))
        .setting(Setting::int("exhaust_sidestep", 0, 1, 0))
        .entity(EntityType::new("player", 1).fields(player_fields()).describe("you, and the state of the run"))
        .entity(
            EntityType::new("card", CAP_CARDS)
                .names("card")
                .fields(card_fields())
                .describe("in combat: every card in the combat piles; outside combat: the deck and the reward offer"),
        )
        .entity(
            EntityType::new("enemy", CAP_ENEMIES)
                .names("enemy")
                .fields(enemy_fields())
                .describe("living enemies in the current fight"),
        )
        .entity(
            EntityType::new("power", CAP_POWERS)
                .names("power")
                .fields(power_fields())
                .describe("lasting effects, each pointing at the creature that has it"),
        )
        .action_fields(action_fields())
        .action(ActionType::new("end_turn").describe("end your turn; the enemies act"))
        .action(
            card("play_card")
                .optional_slot("target", "enemy")
                .describe("play a card from your hand, on an enemy if it needs a target"),
        )
        .action(card("select_card").describe("the card chosen for the card being played (see player.select_mode)"))
        .action(card("pick_card").describe("add an offered card to the deck"))
        .action(ActionType::new("skip_reward").describe("take no card"))
        .action(ActionType::new("choose_path").names("path").describe("fight a normal enemy or an elite next"))
        .action(ActionType::new("rest").describe("rest site: heal"))
        .action(card("upgrade_card").describe("rest site: upgrade a deck card"))
        .action(card("remove_card").describe("rest site: remove a deck card"))
        .max_actions(MAX_ACTIONS)
        .scalars(SCALAR_NAMES)
        .build()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Deckbuilder;

    #[test]
    fn schema_matches_the_constants() {
        let s = aa_sim::spec::<Deckbuilder>();
        let types: Vec<&str> = s.entity_types.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(types, ["player", "card", "enemy", "power"]);
        assert_eq!(s.entity_index("power"), Some(T_POWER));
        let acts: Vec<&str> = s.action_types.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(acts, ACTION_TYPE_NAMES);
        assert_eq!(acts[at::REMOVE_CARD as usize], "remove_card");
        assert_eq!(acts[at::CHOOSE_PATH as usize], "choose_path");
        assert_eq!((s.n_slots, s.n_action_fields(), s.n_scalars()), (N_SLOTS, N_ACTION_FIELDS, N_SCALARS));
        assert_eq!(s.entity_types[T_CARD].fields[13].name, "draw_position");
        assert_eq!((s.min_players, s.max_players), (1, 1));
    }
}
