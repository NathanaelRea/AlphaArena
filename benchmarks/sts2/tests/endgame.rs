use aa_sim::{Frame, Game, spec};
use aa_sts2::Sts2;
use serde_json::{Value, json};
use sts2_serve::obs::vocab;

fn pair() -> Value {
    json!({
        "character":"IRONCLAD", "ascension":10, "act":2, "seed":"PAIR", "room":"Boss",
        "encounter":"TEST_SUBJECT_BOSS", "next_encounter":"AEONGLASS_BOSS",
        "deck":vec![json!({"id":"BLUDGEON","upgrades":1});6],
        "relics":["PANTOGRAPH","PEN_NIB"], "potions":["STRENGTH_POTION"],
        "hp":4000, "max_hp":5000
    })
}

fn checked_frame(game: &Sts2) -> Frame {
    let mut frame = Frame::new(spec::<Sts2>());
    game.encode(&mut frame);
    frame.check(1).unwrap();
    frame.validate().unwrap();
    assert_eq!(frame.n_actions(), game.n_actions());
    frame
}

#[test]
fn chained_victory_preserves_state_and_all_three_forms() {
    let mut game = Sts2::practice(&pair()).unwrap();
    let mut forms = Vec::new();
    let mut revived = false;
    let mut second = false;
    let first_id = vocab::id("ENCOUNTER.TEST_SUBJECT_BOSS");
    let second_id = vocab::id("ENCOUNTER.AEONGLASS_BOSS");
    for _ in 0..200 {
        let data = game.probe().unwrap();
        let h = data["header"].as_array().unwrap();
        if game.is_over() {
            let (mut score, mut floor) = ([0.0], [0.0]);
            game.outcome(&mut aa_sim::Outcome::new(&mut score, &mut floor, 1));
            assert_eq!((score, floor), ([1.0], [2.0]));
            assert_eq!(h[5], 1);
            assert_eq!(h[12], 2);
            assert_eq!(game.n_actions(), 0);
            assert!(game.advance(0).is_err());
            assert!(second && revived);
            assert_eq!(forms, vec![0, 1, 2]);
            return;
        }
        let frame = checked_frame(&game);
        assert_eq!(h[16], first_id);
        assert_eq!(h[17], second_id);
        if h[23] == 0 {
            assert!(!second);
            assert_eq!(h[25], 2);
            let mut knocked_out = false;
            let mut form = None;
            for i in 0..frame.count(0) {
                let row = frame.row(0, i);
                if frame.ids(0)[i] == vocab::id("MONSTER.TEST_SUBJECT") && row[4] == 0. {
                    knocked_out = true;
                }
                if row[0] == 15. && row[1] == 2. {
                    form = Some(row[5] as i32);
                    assert_eq!(row[5] + row[6], 2.);
                    assert_eq!(&row[7..9], &[0., 0.]); // Future HP is critic-only.
                }
            }
            if let Some(f) = form {
                assert!(!knocked_out);
                if forms.last() != Some(&f) {
                    forms.push(f);
                }
            } else {
                assert!(knocked_out);
                revived = true;
            }
        } else if !second {
            second = true;
            assert_eq!(h[7], 2);
            assert_eq!(h[12], 1);
            assert_eq!(h[24], 1);
            assert_eq!(h[25], 1);
            assert_eq!(h[8], 2392); // damage, one post-fight heal and the second boss entry
            assert_eq!(data["state"]["player"]["potions"], json!([]));
        }
        game.advance(0).unwrap();
    }
    panic!("did not finish both bosses");
}

#[test]
fn defeat_never_enters_the_second_fight() {
    let mut case = pair();
    case["hp"] = json!(1);
    case["relics"] = json!([]);
    let mut game = Sts2::practice(&case).unwrap();
    for _ in 0..30 {
        if game.is_over() {
            break;
        }
        game.advance(game.n_actions() - 1).unwrap();
    }
    assert!(game.is_over());
    let h = &game.probe().unwrap()["header"];
    assert_eq!(h[5], 0);
    assert_eq!(h[12], 0);
    assert_eq!(h[23], 0);
}

#[test]
fn previous_boss_is_history_not_a_future_combat() {
    let mut case = pair();
    case["prev_encounter"] = json!("QUEEN_BOSS");
    assert!(Sts2::practice(&case).is_err());
    case["next_encounter"] = json!("");
    let mut game = Sts2::practice(&case).unwrap();
    let h = &game.probe().unwrap()["header"];
    assert_eq!(h[16], vocab::id("ENCOUNTER.QUEEN_BOSS"));
    assert_eq!(h[17], vocab::id("ENCOUNTER.TEST_SUBJECT_BOSS"));
    assert_eq!(h[24], 1);
    assert_eq!(h[25], 1);
    for _ in 0..100 {
        if game.is_over() {
            break;
        }
        game.advance(0).unwrap();
    }
    assert!(game.is_over());
    assert_eq!(game.probe().unwrap()["header"][12], 1);
}

#[test]
fn ironclad_snapshot_restores_counters_and_orb_slots() {
    let mut case = pair();
    let snapshot = |left| {
        json!({
        "current_hp":47, "max_hp":73, "gold":131, "max_potion_slot_count":2, "max_energy":3,
        "base_orb_slot_count":0, "extra_fields":{"card_shop_removals_used":2},
        "deck":vec![json!({"id":"CARD.STRIKE_IRONCLAD"});8],
        "relics":[{"id":"RELIC.TEA_OF_DISCOURTESY","props":{"ints":[{"name":"CombatsLeft","value":left}]}}]
    }).to_string()
    };
    case["player_snapshot"] = json!(snapshot(0));
    case["hp"] = Value::Null;
    case["max_hp"] = Value::Null;
    let game = Sts2::practice(&case).unwrap();
    let h = &game.probe().unwrap()["header"];
    assert_eq!(h[8], 47);
    assert_eq!(h[10], 131);
    assert_eq!(h[28], 2);
    let dazed = vocab::id("CARD.DAZED");
    assert!(!checked_frame(&game).ids(0).contains(&dazed));
    case["player_snapshot"] = json!(snapshot(1));
    assert!(
        checked_frame(&Sts2::practice(&case).unwrap())
            .ids(0)
            .contains(&dazed)
    );
    case["character"] = json!("DEFECT");
    assert!(Sts2::practice(&case).is_err());
}

#[test]
fn snapshot_can_branch_without_changing_the_original() {
    let mut game = Sts2::practice(&pair()).unwrap();
    for _ in 0..61 {
        game.advance(0).unwrap();
    }
    let mut copy = game.clone();
    let before = game.probe().unwrap();
    assert!(game.advance(game.n_actions()).is_err());
    copy.advance(0).unwrap();
    assert_eq!(game.probe().unwrap(), before);
    game.advance(0).unwrap();
    assert_eq!(game.probe().unwrap(), copy.probe().unwrap());
}

#[test]
fn compact_reinserts_fuel_in_the_order_observed_in_play() {
    let deck =
        ["COMPACT", "WOUND", "WOUND", "ZAP", "GLACIER", "DUALCAST"].map(|id| json!({"id":id}));
    let mut game = Sts2::practice(&json!({
        "character":"DEFECT","ascension":10,"act":2,"seed":"C4","room":"Boss",
        "encounter":"AEONGLASS_BOSS","deck":deck
    }))
    .unwrap();
    let frame = checked_frame(&game);
    let index = (0..frame.n_actions())
        .find(|&i| {
            let source = frame.action_slots(i)[0];
            source >= 0 && frame.ids(0)[source as usize] == vocab::id("CARD.COMPACT")
        })
        .unwrap();
    game.advance(index).unwrap();
    let next = checked_frame(&game);
    let cards: Vec<_> = (0..next.count(0))
        .filter(|&i| next.row(0, i)[1] == 3. && next.row(0, i)[0] == 4.)
        .map(|i| vocab::key(next.ids(0)[i]))
        .collect();
    assert_eq!(
        cards,
        ["CARD.DUALCAST", "CARD.FUEL", "CARD.FUEL", "CARD.GLACIER"]
    );
}

#[test]
fn repeated_reads_of_a_seeded_run_do_not_consume_rng_or_trigger_the_loop_guard() {
    let settings = spec::<Sts2>().parse_settings("{}").unwrap();
    let mut game = Sts2::new(112, &settings);
    let mut copy = game.clone();
    for _ in 0..16 {
        if game.is_over() {
            break;
        }
        let mut first = Vec::new();
        checked_frame(&game).write_binary(&mut first);
        for _ in 0..5 {
            let mut other = Vec::new();
            checked_frame(&copy).write_binary(&mut other);
            assert_eq!(first, other);
        }
        game.step(0);
        copy.step(0);
    }
    assert_eq!(game.is_over(), copy.is_over());
}

#[test]
fn training_limits_end_an_idle_combat_without_a_false_win() {
    let mut case = pair();
    case["encounter"] = json!("AEONGLASS_BOSS");
    case["next_encounter"] = json!("");
    let mut game = Sts2::practice(&case).unwrap();
    for _ in 0..10 {
        if game.is_over() {
            break;
        }
        let frame = checked_frame(&game);
        let end = (0..frame.n_actions())
            .find(|&i| frame.action_type(i) == 1)
            .unwrap();
        game.step(end);
    }
    assert!(game.is_over());
    assert_eq!(game.n_actions(), 0);
    let (mut score, mut floor) = ([1.0], [0.0]);
    game.outcome(&mut aa_sim::Outcome::new(&mut score, &mut floor, 1));
    assert_eq!(score, [0.]);
}

#[test]
fn all_ordered_pairs_finish_with_two_wins_and_exactly_one_transition() {
    let bosses = ["TEST_SUBJECT_BOSS", "AEONGLASS_BOSS", "QUEEN_BOSS"];
    for first in bosses {
        for second in bosses.into_iter().filter(|&boss| boss != first) {
            let mut case = pair();
            case["encounter"] = json!(first);
            case["next_encounter"] = json!(second);
            let mut game = Sts2::practice(&case).unwrap();
            let mut stage = 0;
            for _ in 0..200 {
                let data = game.probe().unwrap();
                let h = &data["header"];
                if game.is_over() {
                    assert_eq!(h[5], 1);
                    assert_eq!(h[12], 2);
                    assert_eq!(h[25], 0);
                    break;
                }
                assert_eq!(h[16], vocab::id(&format!("ENCOUNTER.{first}")));
                assert_eq!(h[17], vocab::id(&format!("ENCOUNTER.{second}")));
                let current = h[23].as_i64().unwrap();
                assert!((stage..=1).contains(&current));
                assert_eq!(h[12], current);
                assert_eq!(h[25], 2 - current);
                stage = current;
                game.advance(0).unwrap();
            }
            assert!(game.is_over(), "{first} then {second}");
            assert_eq!(stage, 1);
        }
    }
}

#[test]
fn randomized_training_runs_validate_every_frame_and_replay_cloned_decisions() {
    let settings = spec::<Sts2>().parse_settings("{}").unwrap();
    let mut total = 0;
    let mut types = std::collections::BTreeSet::new();
    for seed in 0..128 {
        let mut game = Sts2::new(seed, &settings);
        let mut draw = seed + 1;
        for step in 0..2000 {
            if game.is_over() {
                break;
            }
            let frame = checked_frame(&game);
            draw = draw.wrapping_mul(6364136223846793005).wrapping_add(1);
            let action = (draw >> 32) as usize % frame.n_actions();
            types.insert(frame.action_type(action));
            total += 1;
            if step % 11 == 0 {
                let mut copy = game.clone();
                copy.step(action);
                game.step(action);
                assert_eq!(
                    game.probe().unwrap(),
                    copy.probe().unwrap(),
                    "{seed}/{step}"
                );
            } else {
                game.step(action);
            }
        }
        assert!(game.is_over(), "seed {seed} failed to terminate");
        assert_eq!(game.n_actions(), 0);
    }
    // Ensure this reached multiple types of decisions inside and outside combat.
    for ty in [1, 2, 12, 15] {
        assert!(types.contains(&ty), "missing action type {ty}");
    }
    assert!(total > 3000, "only {total} decisions");
}
