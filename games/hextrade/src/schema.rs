//! The game's schema (protocol section 2), written with `aa_sim::schema`. Field order here is the order
//! `encode.rs` writes values in (the crate checks the counts on every frame); entity and action type
//! order matches the `T_*` and `at::*` constants (checked by the tests).

use aa_sim::schema::{ActionType, EntityType, Field, Schema};
use serde_json::Value;

use crate::board::*;
use crate::game::*;

pub const GAME: &str = "hextrade";
pub const GAME_VERSION: &str = "1.0";

/// Entity types, in schema (and frame) order.
pub const T_GAME: usize = 0;
pub const T_SEAT: usize = 1;
pub const T_RESOURCE: usize = 2;
pub const T_HEX: usize = 3;
pub const T_SITE: usize = 4;
pub const T_EDGE: usize = 5;
pub const T_CONTRACT: usize = 6;
pub const T_PROPOSAL: usize = 7;

pub const ENTITY_TYPE_NAMES: [&str; 8] = ["game", "seat", "resource", "hex", "site", "edge", "contract", "proposal"];

/// Action types, in schema order.
pub mod at {
    pub const POST: usize = 0;
    pub const TRAIL: usize = 1;
    pub const WORKSHOP: usize = 2;
    pub const FULFIL: usize = 3;
    pub const MARKET: usize = 4;
    pub const PROPOSE: usize = 5;
    pub const ACCEPT: usize = 6;
    pub const REFUSE: usize = 7;
    pub const TRADE_WITH: usize = 8;
    pub const CANCEL: usize = 9;
    pub const PROVISIONS: usize = 10;
    pub const END_TURN: usize = 11;
}

pub const ACTION_TYPE_NAMES: [&str; 12] = [
    "post",
    "trail",
    "workshop",
    "fulfil",
    "market",
    "propose",
    "accept",
    "refuse",
    "trade_with",
    "cancel",
    "provisions",
    "end_turn",
];

/// The most legal actions a frame can hold: every site, edge and hex at once, every contract, market
/// pair and offer, and ending the turn (a structural bound; real frames hold far fewer).
pub const MAX_ACTIONS: usize = N_SITES + N_EDGES + N_HEXES + N_FACE_UP + 12 + N_OFFERS + 1;
pub const N_SLOTS: usize = 2;
pub const N_ACTION_FIELDS: usize = 4;

const OWNER_TEXT: &str = "0 = nobody, 1 = the acting seat, 2 = the next seat in turn order, ...";

fn count(name: &str, scale: f64, text: &str) -> Field {
    Field::float(name).scale(scale).describe(text)
}
fn plain(name: &str, text: &str) -> Field {
    Field::float(name).no_norm().describe(text)
}
fn flag(name: &str, text: &str) -> Field {
    Field::boolean(name).describe(text)
}
fn owner(name: &str) -> Field {
    Field::cat_size(name, MAX_SEATS + 1).describe(OWNER_TEXT)
}
fn owner_seat(name: &str) -> Field {
    Field::reference(name, "seat").describe("the owner's seat entity (seat entities are in `rel` order), -1 for none")
}
fn production(name: &str, text: &str) -> Field {
    Field::float(name).scale(0.5).describe(text).hint("production")
}

pub fn game_fields() -> Vec<Field> {
    vec![
        Field::cat("phase", "phase").describe("what kind of decision this is"),
        count("round", 10.0, "round of play, 1-based (0 during setup)"),
        count("rounds_left", 10.0, "rounds after this one before the round cap ends the game"),
        Field::cat_size("players", MAX_SEATS + 1).describe("seats in this game (echo of the `players` setting)"),
        count("target", 10.0, "points that win at once"),
        plain("proposals_left", "trade proposals the seat whose turn it is may still make this turn"),
        Field::cat_size("high_die", 7).describe("the higher die of the last roll (0 before the first roll)"),
        Field::cat_size("low_die", 7).describe("the lower die of the last roll"),
        flag("storm", "the last roll was doubles: no production, the flood moved"),
        Field::cat_size("flood", 7)
            .describe("the flooded number: its hexes produce nothing until the next storm (0 = none)"),
        count("deck", 10.0, "contracts left in the deck"),
    ]
}

pub fn seat_fields() -> Vec<Field> {
    let hidden = |r: usize| {
        count(
            RESOURCES[r],
            5.0,
            "cards of this resource the seat holds (hidden: for other seats only the value estimate sees it)",
        )
        .privileged()
    };
    vec![
        Field::cat_size("rel", MAX_SEATS).describe("0 = the acting seat, 1 = the next seat in turn order, ..."),
        count("points", 10.0, "points"),
        count("cards", 10.0, "resource cards held (the total is public, the kinds are not)"),
        plain("posts", "posts on the board"),
        plain("workshops", "workshops on the board"),
        count("trails", 10.0, "trails on the board"),
        plain("contracts", "contracts fulfilled"),
        count("trades", 10.0, "trades with other seats completed"),
        count("market_buys", 10.0, "cards bought at the market"),
        flag("to_move", "it is this seat's turn"),
        Field::cat_size("answer", 4)
            .describe("answer to the current proposal: 0 not asked (yet), 1 being asked, 2 accepted, 3 refused"),
        production("income", "expected cards per roll from the seat's posts and workshops"),
        count("points_to_go", 10.0, "points the seat still needs to win").hint("race"),
        hidden(REED),
        hidden(SALT),
        hidden(COPPER),
        hidden(SILK),
    ]
}

pub fn resource_fields() -> Vec<Field> {
    vec![
        count("held", 5.0, "cards of this resource the acting seat holds"),
        plain("price", "market price: cards of one other resource paid for one of this (2..5)"),
        production("income", "expected cards of this resource per roll for the acting seat"),
        production("supply", "expected cards of this resource per roll for every post and workshop on the board"),
        plain("flooded", "hexes of this resource that are flooded"),
        plain("demand", "cards of this resource the face-up contracts ask for, in total").hint("plans"),
    ]
}

pub fn hex_fields() -> Vec<Field> {
    vec![
        Field::cat_size("number", 7).describe("production number 2..6"),
        production("chance", "chance per roll that this hex produces (0 while flooded)"),
        flag("flooded", "flooded: produces nothing until the next storm"),
        owner("workshop"),
        owner_seat("workshop_seat"),
        Field::cat_size("row", ROWS).describe("board row (odd rows are shifted half a hex to the right)"),
        Field::cat_size("col", COLS).describe("board column"),
        plain("my_posts", "the acting seat's posts on this hex's corners"),
        plain("other_posts", "other seats' posts on this hex's corners"),
        flag("can_workshop", "the acting seat may build a workshop here (cost aside)"),
    ]
}

pub fn site_fields() -> Vec<Field> {
    let hex = |name: &str| Field::reference(name, "hex").describe("a hex this site is a corner of (-1 for none)");
    vec![
        hex("hex_a"),
        hex("hex_b"),
        hex("hex_c"),
        owner("owner"),
        owner_seat("owner_seat"),
        flag("open", "free and with no post on a neighboring site"),
        flag("reachable", "the acting seat may build a post here (cost aside): open and at one of its trails"),
        production("production", "expected cards per roll a post here collects"),
    ]
}

pub fn edge_fields() -> Vec<Field> {
    let site = |name: &str| Field::reference(name, "site").describe("an end of this edge");
    vec![
        site("site_a"),
        site("site_b"),
        owner("owner"),
        owner_seat("owner_seat"),
        flag("buildable", "the acting seat may build a trail here (cost aside)"),
    ]
}

pub fn contract_fields() -> Vec<Field> {
    let need = |r: usize| plain(RESOURCES[r], "cards of this resource the contract asks for");
    vec![
        need(REED),
        need(SALT),
        need(COPPER),
        need(SILK),
        plain("points", "points for fulfilling it"),
        plain("missing", "cards the acting seat still lacks for it").hint("plans"),
    ]
}

pub fn proposal_fields() -> Vec<Field> {
    vec![
        Field::cat("give", "resource").describe("what the proposer gives"),
        plain("give_count", "how many the proposer gives"),
        Field::cat("get", "resource").describe("what the proposer asks for in return"),
        plain("get_count", "how many the proposer asks for"),
        Field::reference("proposer", "seat").describe("the proposer's seat entity"),
        plain("accepted", "seats that accepted so far"),
        flag("mine", "the acting seat made this proposal"),
    ]
}

pub fn action_fields() -> Vec<Field> {
    vec![
        plain("points", "points the action scores").hint("previews"),
        plain("cards_paid", "cards the acting seat gives up (if it goes through)"),
        plain("cards_gained", "cards the acting seat receives (if it goes through)"),
        production("income_gain", "expected cards per roll the action adds").hint("previews"),
    ]
}

/// The schema (what `schema()` returns).
pub fn schema() -> Value {
    Schema::new(GAME, GAME_VERSION)
        .all_capabilities()
        .planning(&["sample_hidden", "state_key", "observation_key", "heuristic_value"])
        .name_list("terrain", TERRAINS)
        .name_list("resource", RESOURCES)
        .name_list("contract", contracts().iter().map(|c| c.name.clone()))
        .name_list("offer", offer_names())
        .name_list("provisions", provision_names())
        .name_list("phase", PHASE_NAMES)
        .players(MIN_SEATS, MAX_SEATS)
        .entity(EntityType::new("game", 1).fields(game_fields()).describe("the table: phase, round, last roll, flood"))
        .entity(
            EntityType::new("seat", MAX_SEATS)
                .fields(seat_fields())
                .describe("one per seat, in turn order from the acting seat (`rel` 0 = the acting seat)"),
        )
        .entity(
            EntityType::new("resource", N_RES)
                .names("resource")
                .fields(resource_fields())
                .describe("one per resource: the acting seat's own cards, market prices, supply"),
        )
        .entity(EntityType::new("hex", N_HEXES).names("terrain").fields(hex_fields()).describe(
            "the 20 land hexes; the id is the terrain (marsh: reed, saltpan: salt, copperhill: copper, grove: silk)",
        ))
        .entity(
            EntityType::new("site", N_SITES)
                .fields(site_fields())
                .describe("hex corners where posts stand; `hex_*` refs give the hexes around each"),
        )
        .entity(
            EntityType::new("edge", N_EDGES)
                .fields(edge_fields())
                .describe("hex sides where trails run; `site_a`, `site_b` refs give the two ends"),
        )
        .entity(
            EntityType::new("contract", N_FACE_UP)
                .names("contract")
                .fields(contract_fields())
                .describe("the face-up contracts"),
        )
        .entity(
            EntityType::new("proposal", 1)
                .names("offer")
                .fields(proposal_fields())
                .describe("the trade proposal being answered or settled (only then)"),
        )
        .action_fields(action_fields())
        .action(ActionType::new("post").slot("site", "site").describe("build (or, in setup, place) a post"))
        .action(ActionType::new("trail").slot("edge", "edge").describe("build (or, in setup, place) a trail"))
        .action(
            ActionType::new("workshop").slot("hex", "hex").describe("build a workshop on a hex at one of your posts"),
        )
        .action(
            ActionType::new("fulfil")
                .slot("contract", "contract")
                .describe("deliver a contract's cards for its points"),
        )
        .action(
            ActionType::new("market")
                .slot("buy", "resource")
                .slot("pay", "resource")
                .describe("buy one card at the market, paying its price in cards of one other resource"),
        )
        .action(ActionType::new("propose").names("offer").describe("propose a trade from the menu to every other seat"))
        .action(ActionType::new("accept").slot("proposal", "proposal").describe("accept the proposal"))
        .action(ActionType::new("refuse").slot("proposal", "proposal").describe("refuse the proposal"))
        .action(ActionType::new("trade_with").slot("seat", "seat").describe("make the trade with a seat that accepted"))
        .action(ActionType::new("cancel").describe("call off the trade"))
        .action(ActionType::new("provisions").names("provisions").describe("pick two starting cards in secret"))
        .action(ActionType::new("end_turn").describe("end the turn"))
        .max_actions(MAX_ACTIONS)
        .scalars(SCALAR_NAMES)
        .build()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Hextrade;

    #[test]
    fn schema_matches_the_constants() {
        let s = aa_sim::spec::<Hextrade>();
        let types: Vec<&str> = s.entity_types.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(types, ENTITY_TYPE_NAMES);
        let acts: Vec<&str> = s.action_types.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(acts, ACTION_TYPE_NAMES);
        assert_eq!(acts[at::END_TURN], "end_turn");
        assert_eq!(acts[at::TRADE_WITH], "trade_with");
        assert_eq!((s.n_slots, s.n_action_fields(), s.n_scalars()), (N_SLOTS, N_ACTION_FIELDS, N_SCALARS));
        assert_eq!((s.min_players, s.max_players), (3, 4));
        assert_eq!(s.max_actions, 207);
        let seat = &s.entity_types[T_SEAT];
        let hidden: Vec<&str> = seat.fields.iter().filter(|f| f.privileged).map(|f| f.name.as_str()).collect();
        assert_eq!(hidden, RESOURCES);
        assert!(s.entity_types.iter().filter(|t| t.name != "seat").all(|t| t.fields.iter().all(|f| !f.privileged)));
    }
}
