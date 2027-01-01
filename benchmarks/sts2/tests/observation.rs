//! Policy regressions for seeded runs.
use aa_sts2::Sts2;
use serde_json::Value;
use sts2_serve::obs::{self, Tok, Zone, vocab};

fn rows(data: &Value) -> impl Iterator<Item = (&[Value], &[Value])> {
    data["ti"]
        .as_array()
        .unwrap()
        .chunks_exact(obs::TOK_INTS)
        .zip(data["tf"].as_array().unwrap().chunks_exact(obs::TOK_FEATS))
}

fn named<'a>(data: &'a Value, name: &str) -> &'a [Value] {
    rows(data)
        .find(|(t, _)| t[1] == vocab::id(name) && t[2] == Zone::Offer as i32)
        .unwrap_or_else(|| panic!("missing offer {name}"))
        .1
}

#[test]
fn public_run_frames() {
    let actions = [
        2, 1, 1, 2, 0, 3, 3, 0, 0, 0, 1, 0, 0, 0, 0, 1, 1, 1, 0, 1, 1, 1, 0, 1, 0, 0, 2, 0, 2, 0,
        0, 9, 8, 5, 0, 0, 0, 0, 2, 0, 1, 0, 0, 2, 0, 2, 0, 0, 0, 2, 1, 1, 0, 0, 0, 1, 0, 2, 2, 1,
        0, 3,
    ];
    let mut game = Sts2::run("AA45593", 7, "IRONCLAD").unwrap();
    for step in 0..=actions.len() {
        let data = game.probe().unwrap();
        let h = &data["header"];
        assert_eq!(h[0], obs::FORMAT_VERSION);
        assert!(rows(&data).all(|(t, _)| t[0] != 10));
        let (global, f) = rows(&data).next().unwrap();
        assert_eq!(global[1], vocab::id("CHARACTER.IRONCLAD"));
        assert!(f[16..20].iter().all(|v| v == 0.0));
        if h[1] != obs::Kind::Shop as i32 {
            assert_eq!(h[29], 0);
        }
        if h[1] != obs::Kind::Map as i32 {
            assert!(rows(&data).all(|(t, _)| t[0] != Tok::MapNode as i32));
            let routes: Vec<_> = rows(&data)
                .filter(|(t, _)| t[0] == Tok::RouteSummary as i32)
                .collect();
            assert_eq!(routes.len(), 1);
            let route = routes[0].1;
            assert!(route[0].as_f64().unwrap() > 0.);
            assert!(route[10..16].iter().any(|v| v.as_f64().unwrap() > 0.));
            for (lo, hi) in [(7, 2), (8, 3), (16, 4), (17, 5), (9, 6), (18, 19)] {
                assert!(route[lo].as_f64().unwrap() <= route[hi].as_f64().unwrap());
            }
        }
        for p in data["cf"].as_array().unwrap().chunks_exact(obs::CAND_FEATS) {
            assert_eq!(p[7], 0.0);
            assert_eq!(p[4].as_f64().unwrap().fract(), 0.);
            assert_eq!(
                p[6].as_f64().unwrap(),
                p[4].as_f64().unwrap() * p[5].as_f64().unwrap()
            );
        }
        if h[11] == 1 {
            let deck = rows(&data)
                .filter(|(t, f)| {
                    t[0] == Tok::Card as i32
                        && (t[2] == Zone::Deck as i32
                            || ((3..=6).contains(&t[2].as_i64().unwrap()) && f[24] == 1.0))
                })
                .count();
            assert_eq!(deck, f[12].as_f64().unwrap() as usize);
        }
        match step {
            0 => assert_eq!(named(&data, "RELIC.CURSED_PEARL")[2], 333.0),
            34 => {
                assert_eq!(h[29], 100);
                assert_eq!(&named(&data, "CARD.FEED")[24..], &[156., 0.]);
                assert_eq!(&named(&data, "CARD.ARMAMENTS")[24..], &[26., 1.]);
                assert_eq!(named(&data, "POTION.BLOCK_POTION")[3], 12.);
                assert_eq!(named(&data, "POTION.SWIFT_POTION")[3], 3.);
            }
            37 => {
                assert_eq!(
                    &named(
                        &data,
                        "EVENTOPT:BRAIN_LEECH.pages.INITIAL.options.SHARE_KNOWLEDGE"
                    )[2..4],
                    &[1., 5.]
                );
                assert_eq!(
                    named(&data, "EVENTOPT:BRAIN_LEECH.pages.INITIAL.options.RIP")[2],
                    5.
                );
            }
            62 => {
                let (_, stats) = rows(&data)
                    .find(|(t, _)| t[0] == Tok::CombatStat as i32 && t[2] == Zone::Ally as i32)
                    .unwrap();
                assert_eq!(&stats[8..12], &[4., 6., 7., 1.]);
                assert_eq!(&stats[13..15], &[7., 9.]);
                let (_, foe) = rows(&data)
                    .find(|(t, _)| t[2] == Zone::Enemy as i32 && t[0] == Tok::Creature as i32)
                    .unwrap();
                assert_eq!(foe[16], 1.);
                assert_eq!(foe[18], 1.);
            }
            _ => {}
        }
        if let Some(&action) = actions.get(step) {
            game.advance(action).unwrap();
        }
    }
}

#[test]
fn necrobinder_osty_is_an_ally() {
    let mut game = Sts2::run("AA0", 0, "NECROBINDER").unwrap();
    game.advance(0).unwrap(); // Neow
    game.advance(0).unwrap(); // first fight
    let data = game.probe().unwrap();
    assert_eq!(data["header"][1], obs::Kind::Combat as i32);
    let tokens: Vec<_> = rows(&data).collect();
    let (pet, (t, f)) = tokens
        .iter()
        .enumerate()
        .find(|(_, (t, _))| t[0] == Tok::Creature as i32 && t[1] == vocab::id("MONSTER.OSTY"))
        .expect("missing Osty");
    assert_eq!(t[2], Zone::Ally as i32);
    assert_eq!(&f[..4], &[1., 1., 0., 1.]);
    assert_eq!(f[5], 0.);
    assert!(
        !tokens
            .iter()
            .any(|(t, _)| t[0] == Tok::CombatStat as i32 && t[3] == pet)
    );
    assert!(tokens.iter().any(|(t, _)| t[0] == Tok::Power as i32
        && t[3] == pet
        && t[1] == vocab::id("POWER.DIE_FOR_YOU_POWER")));
    for (slot, action) in data["ci"]
        .as_array()
        .unwrap()
        .chunks_exact(obs::CAND_INTS)
        .take(3)
        .enumerate()
    {
        let target = action[2].as_u64().unwrap() as usize;
        assert_eq!(tokens[target].0[2], Zone::Enemy as i32);
        assert_eq!(tokens[target].0[4], slot + 1);
    }
}

#[test]
fn potion_reward_visible_with_full_belt() {
    let mut game = Sts2::run("AA52", 10, "IRONCLAD").unwrap();
    for action in [
        0, 0, 0, 0, 0, 2, 0, 0, 0, 2, 0, 0, 2, 0, 0, 0, 2, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    ] {
        game.advance(action).unwrap();
    }
    for full in [true, false] {
        let data = game.probe().unwrap();
        assert_eq!(data["header"][1], obs::Kind::Rewards as i32);
        let offers: Vec<_> = rows(&data)
            .enumerate()
            .filter(|(_, (t, _))| t[0] == Tok::Potion as i32 && t[2] == Zone::Offer as i32)
            .collect();
        assert_eq!(offers.len(), 1);
        let (offer, (t, _)) = offers[0];
        assert_eq!(t[1], vocab::id("POTION.FRUIT_JUICE"));
        let claim = data["ci"]
            .as_array()
            .unwrap()
            .chunks_exact(obs::CAND_INTS)
            .any(|a| a[0] == 10 && a[1] == offer);
        assert_eq!(claim, !full);
        if full {
            assert_eq!(data["actions"][1][0], "discard_potion");
            game.advance(1).unwrap();
        }
    }
}
