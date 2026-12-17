//! The game's schema (protocol section 2), written with `aa_sim::schema`. Field order here is the order
//! `encode.rs` writes values in (the crate checks the counts on every frame); entity and action type
//! order matches the `T_*` and `at::*` constants (checked by the tests).

use aa_sim::schema::{ActionType, EntityType, Field, Schema, Setting};
use serde_json::Value;

use crate::game::*;

pub const GAME: &str = "klondike";
pub const GAME_VERSION: &str = "1.0";

/// Entity types, in schema (and frame) order.
pub const T_TABLE: usize = 0;
pub const T_PILE: usize = 1;
pub const T_CARD: usize = 2;

pub const ACTION_TYPE_NAMES: [&str; 3] = ["draw", "recycle", "move"];

pub const LOCATION_NAMES: [&str; 4] = ["stock", "waste", "foundation", "tableau"];
/// Suits, then the value of a card the player has not seen.
pub const SUIT_LIST: [&str; 5] = ["clubs", "diamonds", "hearts", "spades", "unknown"];
pub const UNKNOWN_SUIT: f32 = 4.0;
pub const COLOUR_NAMES: [&str; 3] = ["black", "red", "unknown"];
pub const UNKNOWN_COLOUR: f32 = 2.0;

/// Card fields, in schema order (indices for tests and tools).
pub mod cf {
    pub const LOCATION: usize = 0;
    pub const PILE: usize = 1;
    pub const DEPTH: usize = 2;
    pub const FACE_UP: usize = 3;
    pub const KNOWN: usize = 4;
    pub const SUIT: usize = 5;
    pub const COLOUR: usize = 6;
    pub const RANK: usize = 7;
    pub const MOVABLE: usize = 8;
    pub const FOUNDATION_NEXT: usize = 9;
    pub const DRAWS_TO_TOP: usize = 10;
    pub const TRUE_SUIT: usize = 11;
    pub const TRUE_RANK: usize = 12;
    pub const NEXT_PASS_TOP: usize = 13;
    pub const TOP_IF_PLAYED: usize = 14;
    pub const N: usize = 15;
}

/// Pile fields, in schema order.
pub mod pf {
    pub const KIND: usize = 0;
    pub const COUNT: usize = 1;
    pub const FACE_DOWN: usize = 2;
    pub const UNKNOWN: usize = 3;
    pub const TOP_RANK: usize = 4;
    pub const N: usize = 5;
}

/// Table fields, in schema order.
pub mod tf {
    pub const DRAW: usize = 0;
    pub const DECISIONS: usize = 1;
    pub const IDLE: usize = 2;
    pub const PASSES: usize = 3;
    pub const PASS_PROGRESS: usize = 4;
    pub const LAST_PASS_PROGRESS: usize = 5;
    pub const FOUNDATION_CARDS: usize = 6;
    pub const FACE_DOWN: usize = 7;
    pub const UNSEEN: usize = 8;
    pub const MAX_FOUND: usize = 9;
    pub const N: usize = 10;
}

/// The names of the 52 cards (`ace_clubs` .. `king_spades`, suits in order) and `hidden` (id `HIDDEN`).
pub fn card_names() -> Vec<String> {
    let mut v: Vec<String> = (0..N_CARDS as u8)
        .map(|c| format!("{}_{}", RANK_NAMES[rank(c) as usize - 1], SUIT_NAMES[suit(c) as usize]))
        .collect();
    v.push("hidden".into());
    v
}

pub fn pile_names() -> Vec<String> {
    let mut v = vec!["stock".to_string(), "waste".to_string()];
    v.extend(SUIT_NAMES.iter().map(|s| format!("foundation_{s}")));
    v.extend((1..=N_TABLEAU).map(|i| format!("tableau_{i}")));
    v
}

fn flag(name: &str, text: &str) -> Field {
    Field::boolean(name).describe(text)
}

pub fn table_fields() -> Vec<Field> {
    vec![
        Field::cat_size("draw", 3).describe("cards turned per draw, minus 1 (echo of the `draw` setting)"),
        Field::float("decisions")
            .log1p(50.0)
            .describe(&format!("decisions so far (the game is lost at {MAX_DECISIONS})")),
        Field::float("idle").scale(25.0).describe(&format!(
            "decisions since the last progress (the game is lost at {MAX_IDLE}); progress is a face-down card \
             turned up, a card leaving the waste, or more foundation cards than ever before"
        )),
        Field::float("passes").scale(3.0).describe("times the waste was turned over"),
        flag("pass_progress", "progress since the waste was last turned over"),
        flag(
            "last_pass_progress",
            "the previous pass through the stock made progress (true before the first); with pass_progress false \
             as well, the waste may not be turned over",
        ),
        Field::float("foundation_cards").scale(52.0).describe("cards on the foundations"),
        Field::float("face_down").scale(21.0).describe("face-down cards left in the tableau"),
        Field::float("unseen")
            .scale(24.0)
            .describe("cards the player has not seen (face-down tableau cards and unseen stock cards)"),
        Field::float("max_found").scale(52.0).hint("history").describe("highest foundation count this game"),
    ]
}

pub fn pile_fields() -> Vec<Field> {
    vec![
        Field::cat("kind", "location").describe("stock, waste, foundation or tableau"),
        Field::float("count").scale(13.0).describe("cards in the pile"),
        Field::float("face_down")
            .scale(6.0)
            .describe("cards lying face down (the whole stock; the hidden part of a tableau pile)"),
        Field::float("unknown").scale(6.0).describe("cards whose identity the player has not seen"),
        Field::float("top_rank")
            .scale(13.0)
            .describe("rank of the top card if face up (foundations: the rank reached), 0 otherwise"),
    ]
}

pub fn card_fields() -> Vec<Field> {
    vec![
        Field::cat("location", "location").describe("stock, waste, foundation or tableau"),
        Field::reference("pile", "pile").describe("the pile the card is in"),
        Field::float("depth").scale(13.0).describe("cards on top of it in its pile (0 = the top card)"),
        flag("face_up", "the card lies face up"),
        flag("known", "the player has seen the card, so its identity is shown (stock cards after the first pass)"),
        Field::cat("suit", "suit").describe("its suit, or unknown"),
        Field::cat("colour", "colour").describe("its colour, or unknown"),
        Field::float("rank").scale(13.0).describe("1 (ace) to 13 (king); 0 if unknown"),
        flag("movable", "some legal move moves this card (as the bottom card of what moves)").hint("playable"),
        flag("foundation_next", "a known card that is the next one its foundation needs").hint("playable"),
        Field::float("draws_to_top").scale(8.0).hint("stock").describe(
            "stock cards: draws until it is the top of the waste if nothing is played (-1 if a draw of 3 passes it \
             over this pass); the top of the waste: 0; others: -1",
        ),
        Field::cat("true_suit", "suit").privileged().describe("its suit, also when unknown to the player"),
        Field::float("true_rank").scale(13.0).privileged().describe("its rank, also when unknown to the player"),
    ]
}

pub fn action_fields() -> Vec<Field> {
    vec![
        Field::float("cards_moved").scale(13.0).describe("cards the action moves, turns or turns over"),
        flag("reveals", "the move turns up a face-down tableau card").hint("reveal"),
        flag("empties", "the move leaves a tableau pile empty").hint("reveal"),
        flag(
            "safe",
            "a foundation move that can never hurt (ace, two, or both lower cards of the other colour are up)",
        )
        .hint("foundation"),
        flag(
            "exposes_playable",
            "the card the action uncovers (the next waste card, or the card under the moved ones) is known and can \
             then go to its foundation or onto a tableau pile",
        )
        .hint("playable"),
        flag("progress", "the action counts as progress for the finite-game rules").hint("progress"),
    ]
}

/// The schema for this process.
pub fn schema() -> Value {
    let mut cards = card_fields();
    let mut actions = action_fields();
    cards.extend([
        flag(
            "next_pass_top",
            "stock and waste cards: it would be the top of the waste at some point in the next pass through the \
                 stock if no card is played from the waste before then (false when the waste may not be turned over)",
        )
        .hint("stock_access"),
        flag(
            "top_if_played",
            "stock and waste cards: it would be the top of the waste at some point in the rest of this pass or \
                 the next one if the current waste top were played now (playing one card shifts which cards later \
                 draws of 3 land on)",
        )
        .hint("stock_access"),
    ]);
    actions.extend([
        Field::float("access_playable").scale(8.0).hint("stock_access").describe(
            "known stock and waste cards that, after the action, have a place (their foundation, a tableau top, \
                 or an empty pile for a king) and come up as the top of the waste in the rest of this pass or the \
                 next one without another waste play",
        ),
        Field::float("access_gain")
            .scale(4.0)
            .hint("stock_access")
            .describe("of those, the ones that were not so before the action"),
        Field::float("access_loss").scale(4.0).hint("stock_access").describe(
            "known stock and waste cards that had a place and came up before the action and no longer do after \
                 it (not counting the card the action plays)",
        ),
        Field::float("repeats")
            .scale(4.0)
            .hint("history")
            .describe("recent uses of this move on this visible layout with memory enabled"),
    ]);
    Schema::new(GAME, GAME_VERSION)
        .all_capabilities()
        .planning(&aa_sim::spec::PLANNING_CAPABILITIES)
        .name_list("card", card_names())
        .name_list("pile", pile_names())
        .name_list("location", LOCATION_NAMES)
        .name_list("suit", SUIT_LIST)
        .name_list("colour", COLOUR_NAMES)
        .setting(Setting::int("draw", 1, 3, 1))
        .setting(Setting::int("dead_position_detection", 0, 1, 0))
        .setting(Setting::int("memory", 0, 1, 0))
        .entity(EntityType::new("table", 1).fields(table_fields()).describe("the game as a whole"))
        .entity(
            EntityType::new("pile", N_PILES)
                .names("pile")
                .fields(pile_fields())
                .describe("every pile, always all 13 in name-list order, so moves can point at empty piles"),
        )
        .entity(
            EntityType::new("card", N_CARDS)
                .names("card")
                .fields(cards)
                .describe("all 52 cards, pile by pile from the bottom up; unseen cards have the id `hidden`"),
        )
        .action_fields(actions)
        .action(ActionType::new("draw").describe("turn up to `draw` cards from the stock onto the waste"))
        .action(ActionType::new("recycle").describe("turn the waste over into a new stock (when the stock is empty)"))
        .action(
            ActionType::new("move")
                .slot("card", "card")
                .slot("to", "pile")
                .describe("move a card, and every card on top of it, to a foundation or a tableau pile"),
        )
        .max_actions(MAX_ACTIONS)
        .scalars(SCALAR_NAMES)
        .build()
}

#[cfg(test)]
mod tests {
    use super::*;
    use aa_sim::Spec;
    use aa_sim::spec::FieldKind;

    #[test]
    fn schema_matches_the_constants() {
        let json = schema();
        let s = Spec::parse(json.clone()).unwrap();
        let types: Vec<&str> = s.entity_types.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(types, ["table", "pile", "card"]);
        assert_eq!((s.entity_index("pile"), s.entity_index("card")), (Some(T_PILE), Some(T_CARD)));
        let acts: Vec<&str> = s.action_types.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(acts, ACTION_TYPE_NAMES);
        assert_eq!((acts[at::DRAW], acts[at::RECYCLE], acts[at::MOVE]), ("draw", "recycle", "move"));
        assert_eq!((s.n_slots, s.n_action_fields(), s.n_scalars()), (N_SLOTS, N_ACTION_FIELDS_ACCESS, N_SCALARS));
        assert_eq!(
            (s.entity_types[T_TABLE].n_fields(), s.entity_types[T_PILE].n_fields(), s.entity_types[T_CARD].n_fields()),
            (tf::N, pf::N, cf::N)
        );
        let card = &s.entity_types[T_CARD];
        assert_eq!(card.n_ids, N_CARDS + 1);
        let card_field_names: Vec<&str> = card.fields.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(
            card_field_names,
            [
                "location",
                "pile",
                "depth",
                "face_up",
                "known",
                "suit",
                "colour",
                "rank",
                "movable",
                "foundation_next",
                "draws_to_top",
                "true_suit",
                "true_rank",
                "next_pass_top",
                "top_if_played",
            ]
        );
        let action_names: Vec<&str> = s.action_fields.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(
            action_names,
            [
                "cards_moved",
                "reveals",
                "empties",
                "safe",
                "exposes_playable",
                "progress",
                "access_playable",
                "access_gain",
                "access_loss",
                "repeats"
            ]
        );
        let privileged: Vec<usize> = (0..cf::N).filter(|&k| card.fields[k].privileged).collect();
        assert_eq!(privileged, [cf::TRUE_SUIT, cf::TRUE_RANK]);
        assert_eq!(card_names()[HIDDEN as usize], "hidden");
        assert_eq!(card_names()[parse("QH") as usize], "queen_hearts");
        assert_eq!(pile_names()[(TABLEAU + 6) as usize], "tableau_7");
        assert_eq!(pile_names()[(FOUNDATION + 3) as usize], "foundation_spades");
        assert_eq!((s.min_players, s.max_players), (1, 1));
    }

    #[test]
    fn stock_access_schema_appends_hints() {
        let json = schema();
        let s = Spec::parse(json.clone()).unwrap();
        let cards = &s.entity_types[T_CARD].fields;
        assert_eq!(cards.len(), cf::N);
        assert_eq!(s.n_action_fields(), N_ACTION_FIELDS_ACCESS);
        let card_fields = json["entity_types"][T_CARD]["fields"].as_array().unwrap();
        for (i, name) in [(cf::NEXT_PASS_TOP, "next_pass_top"), (cf::TOP_IF_PLAYED, "top_if_played")] {
            assert_eq!(cards[i].name, name);
            assert_eq!(cards[i].kind, FieldKind::Bool);
            assert!(!cards[i].privileged);
            assert_eq!(card_fields[i]["hint_group"], "stock_access");
        }
        let action_fields = json["action_fields"].as_array().unwrap();
        for (i, name, scale) in [
            (af::ACCESS_PLAYABLE, "access_playable", 8.0),
            (af::ACCESS_GAIN, "access_gain", 4.0),
            (af::ACCESS_LOSS, "access_loss", 4.0),
        ] {
            assert_eq!(s.action_fields[i].name, name);
            assert_eq!(s.action_fields[i].kind, FieldKind::Float);
            assert_eq!(action_fields[i]["hint_group"], "stock_access");
            assert_eq!(action_fields[i]["norm"]["scale"], scale);
        }
        assert_eq!(action_fields[af::REPEATS]["hint_group"], "history");
    }
}
