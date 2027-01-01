//! Checkpoints recorded against the installed v0.111.1 assembly (cc1f9462).
//! Only tests read the pinned exam. No game installation or .NET host is needed.
use std::sync::OnceLock;

use aa_sim::Game;
use aa_sts2::Sts2;
use serde_json::{Value, json};
use sts2_serve::obs::vocab;

#[test]
fn character_setting_reaches_the_global_token() {
    let spec = aa_sim::spec::<Sts2>();
    let default = spec.parse_settings("{}").unwrap();
    assert_eq!(default.cat_name("character"), "IRONCLAD");
    for character in ["IRONCLAD", "SILENT", "DEFECT", "REGENT", "NECROBINDER"] {
        let settings = spec
            .parse_settings(&json!({"character": character}).to_string())
            .unwrap();
        let data = Sts2::new(1, &settings).probe().unwrap();
        assert_eq!(data["ti"][1], vocab::id(&format!("CHARACTER.{character}")));
    }
}

fn fight(index: usize, seed: &str, health: Option<u32>) -> Sts2 {
    static EXAM: OnceLock<Value> = OnceLock::new();
    let exam = EXAM.get_or_init(|| {
        serde_json::from_str(include_str!("../../../runs/sts2-data/boss3_exam.json")).unwrap()
    });
    let mut spec = exam["items"][index]["spec"].clone();
    spec["seed"] = json!(seed);
    if let Some(hp) = health {
        spec["hp"] = json!(hp);
        if hp > 1 {
            spec["max_hp"] = json!(hp);
        }
    }
    Sts2::practice(&spec).unwrap()
}

fn play(game: &mut Sts2, steps: usize) -> Value {
    for _ in 0..steps {
        game.advance(0).unwrap();
    }
    game.probe().unwrap()
}

fn finish(game: &mut Sts2, remaining: usize, wins: i32, hp: i32) {
    let end = play(game, remaining);
    assert!(game.is_over());
    assert_eq!(game.n_actions(), 0);
    assert_eq!(end["header"][5], i32::from(hp > 0));
    assert_eq!(end["header"][8], hp);
    assert_eq!(end["header"][12], wins);
}

#[test]
fn lethal_turn_start_skips_picker_and_enters_queen_at_one_hp() {
    let mut game = fight(156, "CHECKA0156", None);
    let data = play(&mut game, 101);
    let h = &data["header"];
    assert_eq!(h[17], vocab::id("ENCOUNTER.QUEEN_BOSS"));
    assert_eq!(h[23], 1);
    assert_eq!(h[8], 1);
    assert_eq!(data["state"]["encounter"][1]["hp"], 419);
    finish(&mut game, 5, 1, 0);
}

#[test]
fn frost_evocation_precedes_parrying_shield() {
    let mut game = fight(26, "CHECKA0026", None);
    let data = play(&mut game, 44);
    assert_eq!(data["state"]["player"]["block"], 20);
    assert_eq!(data["state"]["encounter"][0]["hp"], 184);
    finish(&mut game, 17, 0, 0);
}

#[test]
fn temporary_focus_expires_in_order_with_consuming_shadow() {
    let mut game = fight(59, "CHECKA0059", None);
    let data = play(&mut game, 27);
    assert_eq!(data["state"]["player"]["hp"], 34);
    assert_eq!(data["state"]["encounter"][0]["hp"], 371);
    finish(&mut game, 8, 0, 0);
}

#[test]
fn fusion_exhausts_despite_razor_tooth_upgrading_it_during_play() {
    let mut game = fight(159, "CHECKA0159", None);
    let data = play(&mut game, 69);
    let exhausted = data["state"]["deck"]["exhaust_pile"].as_array().unwrap();
    assert!(
        exhausted
            .iter()
            .any(|c| c["id"] == "FUSION" && c["upgraded"] == true)
    );
    finish(&mut game, 35, 1, 0);
}

#[test]
fn uproar_skips_targetless_attack_while_test_subject_revives() {
    let mut game = fight(161, "CHECKA0161", None);
    let data = play(&mut game, 25);
    assert_eq!(data["state"]["encounter"][0]["hp"], 0);
    assert_eq!(data["state"]["player"]["block"], 8);
    assert!(!game.is_over());
    finish(&mut game, 8, 0, 0);
}

#[test]
fn feral_sends_overflow_to_the_front_of_discard() {
    let mut game = fight(0, "CHECKB0000", Some(600));
    let data = play(&mut game, 67);
    let card = &data["state"]["deck"]["discard_pile"][0];
    assert_eq!(card["id"], "ALL_FOR_ONE");
    assert_eq!(card["upgraded"], true);
    finish(&mut game, 70, 2, 476);
}

#[test]
fn energy_can_exceed_127_in_a_long_second_fight() {
    let mut game = fight(40, "CHECKB0040", Some(600));
    assert_eq!(play(&mut game, 66)["state"]["encounter"][0]["hp"], 12);
    let data = play(&mut game, 390 - 66);
    assert_eq!(data["header"][23], 1);
    assert_eq!(data["state"]["player"]["energy"], 136);
    finish(&mut game, 23, 2, 389);
}

#[test]
fn act_selection_uses_all_64_seed_bits() {
    for (seed, boss) in [
        ("AA0", "THE_KIN_BOSS"),
        ("AA1", "THE_KIN_BOSS"),
        ("AA2", "SOUL_FYSH_BOSS"),
        ("AA4", "LAGAVULIN_MATRIARCH_BOSS"),
        ("AA5", "SOUL_FYSH_BOSS"),
    ] {
        let data = Sts2::run(seed, 10, "IRONCLAD").unwrap().probe().unwrap();
        let expected = vocab::id(&format!("ENCOUNTER.{boss}"));
        assert_ne!(expected, 0);
        assert_eq!(data["header"][16], expected, "{seed}");
    }
}

#[test]
fn lethal_hit_preserves_centennial_puzzle_until_after_revival() {
    let mut game = fight(64, "MATRIX50064", Some(1));
    let start = game.probe().unwrap();
    assert_eq!(start["state"]["player"]["hp"], 26);
    assert_eq!(start["state"]["deck"]["hand"].as_array().unwrap().len(), 6);
    let later = play(&mut game, 19);
    assert_eq!(later["state"]["deck"]["hand"].as_array().unwrap().len(), 10);
    finish(&mut game, 24, 0, 0);
}

#[test]
fn fairy_during_the_enemy_turn_does_not_spend_the_next_damage_draw() {
    let mut game = fight(65, "MATRIX50065", Some(1));
    let revived = play(&mut game, 9);
    assert_eq!(revived["state"]["player"]["hp"], 26);
    assert_eq!(
        revived["state"]["deck"]["hand"].as_array().unwrap().len(),
        6
    );
    let hit = play(&mut game, 4);
    assert_eq!(hit["state"]["deck"]["hand"].as_array().unwrap().len(), 9);
    finish(&mut game, 5, 0, 0);
}

#[test]
fn burning_sticks_can_copy_the_first_exhausted_skill_in_each_combat() {
    let mut game = fight(99, "MATRIX30099", Some(600));
    let data = play(&mut game, 64);
    assert_eq!(data["header"][23], 1);
    let hand = data["state"]["deck"]["hand"].as_array().unwrap();
    assert_eq!(hand.len(), 6);
    assert_eq!(hand[5]["id"], "BOOT_SEQUENCE");
    assert_eq!(hand[5]["upgraded"], true);
    finish(&mut game, 111, 2, 257);
}

#[test]
fn capacitor_gives_two_slots_when_starting_at_zero() {
    let mut game = fight(76, "MATRIX00076", None);
    let before = play(&mut game, 80);
    assert_eq!(
        before["state"]["player"]["orb_slots"].as_i64().unwrap_or(0),
        0
    );
    let after = play(&mut game, 1);
    assert_eq!(after["state"]["player"]["orb_slots"], 2);
    finish(&mut game, 23, 1, 0);
}

#[test]
fn mummified_hand_discounts_a_paid_card_when_rocket_punch_is_free() {
    let mut game = fight(38, "MATRIX30038", Some(600));
    let data = play(&mut game, 36);
    let hand = data["state"]["deck"]["hand"].as_array().unwrap();
    let card = hand.iter().find(|c| c["id"] == "LEG_SWEEP").unwrap();
    assert_eq!(card["combat_vars"]["free_this_turn"], 1);
    finish(&mut game, 68, 2, 565);
}

#[test]
fn adding_a_second_feral_stack_after_a_replay_returns_another_attack() {
    let mut game = fight(46, "MATRIX00046", None);
    let data = play(&mut game, 30);
    assert_eq!(data["state"]["deck"]["hand"][0]["id"], "GO_FOR_THE_EYES");
    finish(&mut game, 10, 0, 0);
}

#[test]
fn zero_cost_attacks_before_the_first_feral_count_towards_it() {
    let mut game = fight(32, "CHECKA0032", None);
    let data = play(&mut game, 19);
    assert_eq!(data["state"]["deck"]["hand"][0]["id"], "LIGHTNING_ROD");
}

#[test]
fn small_capsule_automatically_collects_listed_relics() {
    for (seed, relic) in [("AA10", "LUCKY_FYSH"), ("AA49", "RED_MASK")] {
        let mut game = Sts2::run(seed, 10, "IRONCLAD").unwrap();
        game.advance(1).unwrap();
        let data = game.probe().unwrap();
        assert_eq!(data["state"]["decision"], "Map");
        assert_eq!(
            data["state"]["run"]["relics"],
            json!(["BURNING_BLOOD", "SMALL_CAPSULE", relic])
        );
        assert_eq!(data["header"][13], 1);
    }
}

#[test]
fn petrified_toad_remains_optional_and_can_be_taken_or_skipped() {
    let mut game = Sts2::run("AA93", 10, "IRONCLAD").unwrap();
    game.advance(1).unwrap();
    let data = game.probe().unwrap();
    assert_eq!(
        data["actions"],
        json!([["reward", "RELIC", "PETRIFIED_TOAD"], ["leave"]])
    );
    let mut skip = game.clone();
    game.advance(0).unwrap();
    skip.advance(1).unwrap();
    for (branch, claimed) in [(&game, true), (&skip, false)] {
        let data = branch.probe().unwrap();
        assert_eq!(data["state"]["decision"], "Map");
        assert_eq!(
            data["state"]["run"]["relics"]
                .as_array()
                .unwrap()
                .contains(&json!("PETRIFIED_TOAD")),
            claimed
        );
    }
}

#[test]
fn stratagem_pauses_both_the_iteration_draw_and_the_opening_draw() {
    let mut game = fight(22, "MATRIX00022", None);
    let early = play(&mut game, 29);
    assert_eq!(early["header"][1], 2);
    assert_eq!(early["state"]["player"]["energy"], 4);
    let nested = play(&mut game, 32);
    assert_eq!(nested["header"][1], 2);
    assert_eq!(nested["state"]["deck"]["hand"].as_array().unwrap().len(), 4);
    assert_eq!(game.n_actions(), 35);
    let mut branch = game.clone();
    let next = play(&mut game, 1);
    assert_eq!(next["header"][1], 1);
    assert_eq!(next, play(&mut branch, 1));
    finish(&mut game, 16, 0, 0);
}

#[test]
fn iteration_before_chains_binds_the_nested_draws() {
    let mut game = fight(161, "MATRIX30161", Some(600));
    let before = play(&mut game, 110);
    assert_eq!(before["state"]["deck"]["hand"][1]["id"], "VOID");
    assert_eq!(game.n_actions(), 8);
    let data = play(&mut game, 1);
    assert_eq!(data["state"]["player"]["energy"], 1);
    assert_eq!(game.n_actions(), 5);
    finish(&mut game, 63, 2, 94);
}

#[test]
fn chains_before_iteration_binds_the_status_first() {
    let mut game = fight(72, "CHECKA0072", None);
    let data = play(&mut game, 44);
    assert_eq!(data["state"]["deck"]["hand"][0]["id"], "VOID");
    assert_eq!(data["state"]["deck"]["hand"][1]["id"], "DEFEND_DEFECT");
    assert_eq!(data["state"]["player"]["energy"], 1);
}

#[test]
fn metronome_fires_on_the_seventh_orb_and_stays_spent_on_the_fourteenth() {
    let mut game = Sts2::practice(&json!({
        "character":"DEFECT", "ascension":10, "act":2, "seed":"METRONOME",
        "room":"Boss", "encounter":"AEONGLASS_BOSS", "hp":600, "max_hp":600,
        "deck":vec![json!({"id":"ZAP","upgrades":1});8], "relics":["METRONOME"]
    }))
    .unwrap();
    let before = play(&mut game, 6);
    assert_eq!(before["state"]["encounter"][0]["block"], 33);
    let seventh = play(&mut game, 1);
    assert_eq!(seventh["state"]["encounter"][0]["hp"], 497);
    let fourteenth = play(&mut game, 8);
    assert_eq!(fourteenth["state"]["encounter"][0]["hp"], 432);
}

// Minimal prefixes of full campaigns encountered in the batched throughput test.
fn campaign(seed: &str, actions: &[usize]) -> Value {
    let mut game = Sts2::run(seed, 10, "IRONCLAD").unwrap();
    for &action in actions {
        assert!(action < game.n_actions());
        game.step_once(action);
    }
    game.probe().unwrap()
}

#[test]
fn campaign_self_help_book_offers_calculated_block() {
    let state = campaign(
        "AA33074",
        &[
            2, 8, 8, 0, 7, 5, 4, 0, 2, 0, 1, 0, 3, 0, 3, 2, 3, 0, 0, 1, 0, 0, 1, 0, 0, 0, 0, 0, 4,
            0, 1,
        ],
    );
    assert_eq!(state["actions"].as_array().unwrap().len(), 4);
    assert_eq!(
        state["actions"][3],
        json!(["select", "EXPECT_A_FIGHT", 0, 0])
    );
}

#[test]
fn campaign_entropic_brew_refills_its_slot_before_later_slots() {
    let state = campaign("AA11080", &[1, 0, 5]);
    assert_eq!(
        state["belt"],
        json!(["GAMBLERS_BREW", "STRENGTH_POTION", "REGEN_POTION"])
    );
}

#[test]
fn campaign_molten_egg_upgrades_strike_damage_from_large_capsule() {
    let state = campaign("AA22331", &[2, 1, 3, 2, 3, 0, 0, 1, 0, 2, 1, 0, 2, 2]);
    // Weak and Vulnerable apply to the upgraded 9 damage, leaving 4 of 14 HP.
    assert_eq!(state["state"]["combat"]["encounter"][0]["hp"], 4);
}

#[test]
fn campaign_cauldron_offers_potions_then_returns_to_shop() {
    let mut game = Sts2::run("AA33197", 10, "IRONCLAD").unwrap();
    for action in [
        2, 0, 3, 1, 1, 0, 4, 2, 1, 0, 0, 2, 1, 1, 2, 0, 0, 0, 3, 3, 1, 3, 0, 1, 0, 0, 2, 0, 0, 0,
        4, 8,
    ] {
        game.step_once(action);
    }
    let state = game.probe().unwrap();
    assert_eq!(state["state"]["decision"], "Rewards");
    assert_eq!(
        state["actions"],
        json!([
            ["reward", "POTION", "GAMBLERS_BREW"],
            ["reward", "POTION", "COLORLESS_POTION"],
            ["reward", "POTION", "DEXTERITY_POTION"],
            ["reward", "POTION", "SWIFT_POTION"],
            ["reward", "POTION", "EXPLOSIVE_AMPOULE"],
            ["leave"]
        ])
    );
    game.step_once(5);
    let shop = game.probe().unwrap();
    assert_eq!(shop["state"]["decision"], "Shop");
    assert_eq!(shop["actions"].as_array().unwrap().len(), 11);
}
