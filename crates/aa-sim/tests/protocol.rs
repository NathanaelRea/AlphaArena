//! The crate against docs/protocol.md: the worked example (section 3.3) byte for byte, the schema
//! helpers, and the schema rules of section 2.

use aa_sim::schema::{ActionType, EntityType, Field, Schema, Setting};
use aa_sim::{Frame, Game, Outcome, Settings, Sim, Spec, spec};
use serde_json::{Value, json};

const PROTOCOL: &str = include_str!("../../../docs/protocol.md");

fn doc_schema() -> Value {
    let start = PROTOCOL.find(r#"{"protocol_version": 1, "game": "tiny_duel""#).expect("worked example schema");
    let end = start + PROTOCOL[start..].find("```").unwrap();
    serde_json::from_str(&PROTOCOL[start..end]).unwrap()
}

fn doc_frame_json() -> Value {
    let start = PROTOCOL.find(r#"{"to_play": 0,"#).expect("worked example frame");
    let end = start + PROTOCOL[start..].find("```").unwrap();
    serde_json::from_str(&PROTOCOL[start..end]).unwrap()
}

/// The hex dump of section 3.3: 4-byte words as stored, after each `offset:`.
fn doc_frame_bytes() -> Vec<u8> {
    let start = PROTOCOL.find("0000: 41414631").expect("worked example bytes");
    let end = start + PROTOCOL[start..].find("```").unwrap();
    let mut out = Vec::new();
    for line in PROTOCOL[start..end].lines() {
        let Some((_, rest)) = line.split_once(':') else { continue };
        for tok in rest.split_whitespace() {
            if tok.len() != 8 || !tok.chars().all(|c| c.is_ascii_hexdigit()) {
                break;
            }
            out.extend((0..4).map(|k| u8::from_str_radix(&tok[2 * k..2 * k + 2], 16).unwrap()));
        }
    }
    out
}

/// A game whose only decision point is the worked example.
#[derive(Clone)]
struct Duel {
    over: bool,
}

impl Game for Duel {
    fn schema() -> Value {
        doc_schema()
    }
    fn new(_seed: u64, _s: &Settings) -> Self {
        Duel { over: false }
    }
    fn n_actions(&self) -> usize {
        3
    }
    fn step(&mut self, _a: usize) {
        self.over = true;
    }
    fn is_over(&self) -> bool {
        self.over
    }
    fn outcome(&self, out: &mut Outcome) {
        out.win(0);
        out.set_scalars(0, &[1.0]);
    }
    fn encode(&self, f: &mut Frame) {
        f.entity(0, 0, &[42.0, 3.0, 0.0]);
        f.entity(1, 0, &[1.0, 0.0]);
        f.entity(1, 2, &[2.0, 0.0]);
        f.entity(2, 1, &[18.0, 6.0]);
        f.action(1, 0, &[0, 0], &[6.0]);
        f.action(1, 0, &[1, 0], &[8.0]);
        f.action(0, 0, &[], &[]);
    }
}

#[test]
fn worked_example_byte_for_byte() {
    let mut s = Sim::<Duel>::new(2, r#"{"validate": true}"#).unwrap();
    assert_eq!(s.spec().max_players, 1);
    s.reset_many(&[1], &[0], r#"{"difficulty": 3}"#).unwrap();
    let bytes = doc_frame_bytes();
    assert_eq!(bytes.len(), 144);
    let batch = s.encode_frames(&[1]).unwrap();
    assert_eq!(&batch[..4], &1u32.to_le_bytes());
    assert_eq!(&batch[4..], &bytes[..]);
    let js: Value = serde_json::from_str(&s.encode_json(&[1]).unwrap()).unwrap();
    assert_eq!(js[0], doc_frame_json());
    // One step ends it: score 1 for seat 0, scalars [n, 1, K].
    let (mut d, mut st, mut sc, mut sl) = ([0u8], [0i8], [0f32], [0f32]);
    s.step_many(&[1], &[2], &mut d, &mut st, &mut sc, &mut sl).unwrap();
    assert_eq!((d, st, sc, sl), ([1], [0], [1.0], [1.0]));
    assert!(s.reference_actions(&[1], &mut [0]).unwrap_err().contains("no reference bot"));
}

#[test]
fn builder_writes_what_the_doc_says() {
    let built = Schema::new("tiny_duel", "1.0")
        .capabilities(&["deterministic_seed", "snapshot_restore", "json_frames"])
        .name_list("card", ["strike", "defend", "bash"])
        .name_list("monster", ["slime", "cultist"])
        .setting(Setting::int("difficulty", 0, 3, 0))
        .entity(EntityType::new("player", 1).fields([
            Field::float("hp").scale(50.0),
            Field::float("energy").no_norm(),
            Field::cat_size("difficulty", 4),
        ]))
        .entity(EntityType::new("card", 10).names("card").fields([
            Field::float("cost").no_norm(),
            Field::cat_size("zone", 3).describe("0 hand, 1 draw pile, 2 discard"),
        ]))
        .entity(
            EntityType::new("enemy", 3)
                .names("monster")
                .fields([Field::float("hp").scale(50.0), Field::float("intent_damage")]),
        )
        .action_field(Field::float("damage_dealt").hint("previews"))
        .action(ActionType::new("end_turn"))
        .action(ActionType::new("play_card").slot("card", "card").optional_slot("target", "enemy"))
        .max_actions(8)
        .scalars(["turns"])
        .build();
    // Equal to the doc's schema up to how numbers are written (50 vs 50.0).
    let norm = |v: &Value| v.to_string().replace("50.0", "50");
    assert_eq!(norm(&built), norm(&doc_schema()));
    let (a, b) = (Spec::parse(built).unwrap(), Spec::parse(doc_schema()).unwrap());
    assert_eq!((a.n_slots, a.n_action_fields(), a.max_players), (b.n_slots, b.n_action_fields(), 1));
    assert_eq!(spec::<Duel>().json, doc_schema().to_string());
}

#[test]
#[allow(clippy::type_complexity)]
fn spec_rejects_invalid_protocol_declarations() {
    let cases: Vec<(Box<dyn Fn(&mut Value)>, &str)> = vec![
        (Box::new(|o| o["protocol_version"] = json!(2)), "protocol_version"),
        (Box::new(|o| o["entity_types"][1]["names"] = json!("nope")), "unknown name list"),
        (Box::new(|o| o["action_types"][1]["slots"][0]["target"] = json!("ghost")), "not an entity type"),
        (Box::new(|o| o["name_lists"]["card"].as_array_mut().unwrap().push(json!("strike"))), "duplicate"),
        (Box::new(|o| o["entity_types"][0]["name"] = json!("Player")), "must match"),
        (Box::new(|o| o["entity_types"][0]["name"] = json!("actions")), "reserved"),
        (Box::new(|o| o["capabilities"] = json!(["telepathy"])), "unknown capability"),
        (Box::new(|o| o["action_fields"][0]["privileged"] = json!(true)), "privileged"),
        (Box::new(|o| o["entity_types"][1]["fields"][1]["norm"] = json!("none")), "take no `norm`"),
        (Box::new(|o| o["players"] = json!({"min": 3, "max": 4})), "needs an int setting"),
        (Box::new(|o| o["players"] = json!({"min": 0, "max": 2})), "1 <= min <= max"),
        (
            Box::new(|o| {
                o["settings"]
                    .as_array_mut()
                    .unwrap()
                    .push(json!({"name": "players", "kind": "int", "min": 1, "max": 1, "default": 1}))
            }),
            "reserved",
        ),
        (
            Box::new(|o| {
                o["players"] = json!({"min": 3, "max": 4});
                o["settings"]
                    .as_array_mut()
                    .unwrap()
                    .push(json!({"name": "players", "kind": "int", "min": 2, "max": 4, "default": 4}));
            }),
            "must be kind int with min 3",
        ),
        (Box::new(|o| o["settings"][0]["default"] = json!(7)), "outside"),
    ];
    for (mutate, msg) in cases {
        let mut o = doc_schema();
        mutate(&mut o);
        let e = Spec::parse(o).unwrap_err();
        assert!(e.contains(msg), "expected {msg:?} in {e:?}");
    }
    let mut o = doc_schema();
    o["players"] = json!({"min": 3, "max": 3});
    assert_eq!(Spec::parse(o).unwrap().max_players, 3);
}

#[test]
fn frame_checks_catch_game_bugs() {
    let sp = spec::<Duel>();
    let mut f = Frame::new(sp);
    assert_eq!(f.check(1).unwrap_err(), "no legal actions in a running game");
    f.action(1, 0, &[3, -1], &[]);
    assert!(f.check(1).unwrap_err().contains("slot 0 (card) = 3"));
    f.clear();
    f.entity(0, 0, &[1.0, 2.0, 4.0]); // difficulty 4 is outside cat size 4
    f.action(0, 0, &[], &[]);
    f.set_to_play(1);
    assert!(f.check(1).unwrap_err().contains("to_play 1"));
    f.set_to_play(0);
    assert!(f.check(1).is_ok());
    assert!(f.validate().unwrap_err().contains("difficulty"));
    let wrong = std::panic::catch_unwind(|| Frame::new(sp).entity(0, 0, &[1.0]));
    assert!(wrong.is_err());
}
