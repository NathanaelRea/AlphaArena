//! Helpers that write a schema (protocol section 2) as JSON. `Game::schema()` returns the
//! result; `spec::<G>()` validates it once (the same checks as `alphaarena.schema`).
//!
//! ```
//! use aa_sim::schema::{ActionType, EntityType, Field, Schema, Setting};
//! let s = Schema::new("tiny_duel", "1.0")
//!     .capabilities(&["deterministic_seed", "snapshot_restore", "json_frames"])
//!     .name_list("card", ["strike", "defend", "bash"])
//!     .setting(Setting::int("difficulty", 0, 3, 0))
//!     .entity(EntityType::new("player", 1).fields([
//!         Field::float("hp").scale(50.0),
//!         Field::float("energy").no_norm(),
//!         Field::cat_size("difficulty", 4),
//!     ]))
//!     .entity(EntityType::new("card", 10).names("card").field(Field::float("cost").no_norm()))
//!     .action_field(Field::float("damage_dealt").hint("previews"))
//!     .action(ActionType::new("end_turn"))
//!     .action(ActionType::new("play_card").slot("card", "card"))
//!     .max_actions(8)
//!     .scalars(["turns"])
//!     .build();
//! assert!(aa_sim::Spec::parse(s).is_ok());
//! ```

use serde_json::{Map, Value, json};

use crate::PROTOCOL_VERSION;
use crate::spec::{BASE_CAPABILITIES, PLAYERS_SETTING};

/// The whole schema.
#[derive(Clone, Debug)]
pub struct Schema {
    o: Map<String, Value>,
}

impl Schema {
    pub fn new(game: &str, game_version: &str) -> Schema {
        let mut o = Map::new();
        o.insert("protocol_version".into(), json!(PROTOCOL_VERSION));
        o.insert("game".into(), json!(game));
        o.insert("game_version".into(), json!(game_version));
        o.insert("capabilities".into(), json!([]));
        o.insert("name_lists".into(), json!({}));
        o.insert("settings".into(), json!([]));
        o.insert("entity_types".into(), json!([]));
        o.insert("action_fields".into(), json!([]));
        o.insert("action_types".into(), json!([]));
        o.insert("outcome".into(), json!({"scalars": []}));
        Schema { o }
    }

    fn push(&mut self, key: &str, v: Value) {
        self.o.get_mut(key).and_then(Value::as_array_mut).expect("list key").push(v);
    }

    pub fn capabilities(mut self, caps: &[&str]) -> Schema {
        self.o.insert("capabilities".into(), json!(caps));
        self
    }

    /// The five base capabilities of protocol section 2.6 (what a game on this crate gets for a
    /// reference bot and a describe text). Planning capabilities are added with [`Schema::planning`].
    pub fn all_capabilities(self) -> Schema {
        self.capabilities(&BASE_CAPABILITIES)
    }

    /// Adds planning capabilities (protocol section 5.4) the game implements, such as
    /// `&["sample_hidden", "observation_key"]`.
    pub fn planning(mut self, caps: &[&str]) -> Schema {
        let list = self.o["capabilities"].as_array_mut().unwrap();
        for c in caps {
            if !list.iter().any(|v| v == c) {
                list.push(json!(c));
            }
        }
        self
    }

    pub fn name_list<S: Into<String>>(mut self, name: &str, names: impl IntoIterator<Item = S>) -> Schema {
        let names: Vec<String> = names.into_iter().map(Into::into).collect();
        self.o["name_lists"].as_object_mut().unwrap().insert(name.into(), json!(names));
        self
    }

    pub fn setting(mut self, s: Setting) -> Schema {
        self.push("settings", Value::Object(s.0));
        self
    }

    /// A multiplayer game with `min..=max` seats. When `min < max` this also declares the reserved
    /// `players` setting (default `max`).
    pub fn players(mut self, min: usize, max: usize) -> Schema {
        self.o.insert("players".into(), json!({"min": min, "max": max}));
        if min < max {
            self = self.setting(Setting::int(PLAYERS_SETTING, min as i64, max as i64, max as i64));
        }
        self
    }

    pub fn entity(mut self, e: EntityType) -> Schema {
        self.push("entity_types", Value::Object(e.0));
        self
    }

    pub fn action_field(mut self, f: Field) -> Schema {
        self.push("action_fields", Value::Object(f.0));
        self
    }

    pub fn action_fields(self, fields: impl IntoIterator<Item = Field>) -> Schema {
        fields.into_iter().fold(self, Schema::action_field)
    }

    pub fn action(mut self, a: ActionType) -> Schema {
        self.push("action_types", Value::Object(a.0));
        self
    }

    pub fn max_actions(mut self, n: usize) -> Schema {
        self.o.insert("max_actions".into(), json!(n));
        self
    }

    /// Outcome scalars, reported per seat at the end of a game.
    pub fn scalars<S: AsRef<str>>(mut self, names: impl IntoIterator<Item = S>) -> Schema {
        let v: Vec<Value> = names.into_iter().map(|n| json!({"name": n.as_ref()})).collect();
        self.o.insert("outcome".into(), json!({ "scalars": v }));
        self
    }

    /// Any other top-level key.
    pub fn set(mut self, key: &str, v: Value) -> Schema {
        self.o.insert(key.into(), v);
        self
    }

    pub fn build(self) -> Value {
        Value::Object(self.o)
    }
}

/// An entity or action field (protocol section 2.3).
#[derive(Clone, Debug)]
pub struct Field(Map<String, Value>);

impl Field {
    fn kind(name: &str, kind: &str) -> Field {
        let mut o = Map::new();
        o.insert("name".into(), json!(name));
        o.insert("kind".into(), json!(kind));
        Field(o)
    }

    /// Any finite number. Its input transform defaults to `symlog`; see `scale`, `log1p`, `no_norm`.
    pub fn float(name: &str) -> Field {
        Field::kind(name, "float")
    }

    pub fn boolean(name: &str) -> Field {
        Field::kind(name, "bool")
    }

    /// An index into the name list `names`.
    pub fn cat(name: &str, names: &str) -> Field {
        let mut f = Field::kind(name, "cat");
        f.0.insert("names".into(), json!(names));
        f
    }

    /// An integer in `[0, size)`.
    pub fn cat_size(name: &str, size: usize) -> Field {
        let mut f = Field::kind(name, "cat");
        f.0.insert("size".into(), json!(size));
        f
    }

    /// The index of an entity of type `target` in the same frame, or -1.
    pub fn reference(name: &str, target: &str) -> Field {
        let mut f = Field::kind(name, "ref");
        f.0.insert("target".into(), json!(target));
        f
    }

    fn norm(mut self, v: Value) -> Field {
        self.0.insert("norm".into(), v);
        self
    }

    /// Divide by `s`.
    pub fn scale(self, s: f64) -> Field {
        self.norm(json!({"kind": "scale", "scale": s}))
    }

    /// `sign(x) * log1p(|x| / s)`.
    pub fn log1p(self, s: f64) -> Field {
        self.norm(json!({"kind": "log1p", "scale": s}))
    }

    pub fn symlog(self) -> Field {
        self.norm(json!({"kind": "symlog"}))
    }

    /// The value as is.
    pub fn no_norm(self) -> Field {
        self.norm(json!("none"))
    }

    /// Hidden information: only the value estimate sees it.
    pub fn privileged(mut self) -> Field {
        self.0.insert("privileged".into(), json!(true));
        self
    }

    /// A field that exists to help the model, switched on and off by group (H1).
    pub fn hint(mut self, group: &str) -> Field {
        self.0.insert("hint_group".into(), json!(group));
        self
    }

    pub fn describe(mut self, text: &str) -> Field {
        self.0.insert("description".into(), json!(text));
        self
    }
}

/// An entity type (protocol section 2.2). Fields are written in this order by `Frame::entity`.
#[derive(Clone, Debug)]
pub struct EntityType(Map<String, Value>);

impl EntityType {
    pub fn new(name: &str, capacity: usize) -> EntityType {
        let mut o = Map::new();
        o.insert("name".into(), json!(name));
        o.insert("capacity".into(), json!(capacity));
        o.insert("fields".into(), json!([]));
        EntityType(o)
    }

    /// The name list each entity's id indexes into.
    pub fn names(mut self, list: &str) -> EntityType {
        self.0.insert("names".into(), json!(list));
        self
    }

    pub fn field(mut self, f: Field) -> EntityType {
        self.0["fields"].as_array_mut().unwrap().push(Value::Object(f.0));
        self
    }

    pub fn fields(self, fields: impl IntoIterator<Item = Field>) -> EntityType {
        fields.into_iter().fold(self, EntityType::field)
    }

    pub fn describe(mut self, text: &str) -> EntityType {
        self.0.insert("description".into(), json!(text));
        self
    }
}

/// An action type (protocol section 2.4). Its index in the schema is the `ty` passed to `Frame::action`.
#[derive(Clone, Debug)]
pub struct ActionType(Map<String, Value>);

impl ActionType {
    pub fn new(name: &str) -> ActionType {
        let mut o = Map::new();
        o.insert("name".into(), json!(name));
        o.insert("slots".into(), json!([]));
        ActionType(o)
    }

    /// The name list the action's id indexes into (for actions not about an entity).
    pub fn names(mut self, list: &str) -> ActionType {
        self.0.insert("names".into(), json!(list));
        self
    }

    fn add_slot(mut self, name: &str, target: &str, optional: bool) -> ActionType {
        let mut s = json!({"name": name, "target": target});
        if optional {
            s["optional"] = json!(true);
        }
        self.0["slots"].as_array_mut().unwrap().push(s);
        self
    }

    /// A slot that points at an entity of type `target`.
    pub fn slot(self, name: &str, target: &str) -> ActionType {
        self.add_slot(name, target, false)
    }

    /// A slot that may be -1.
    pub fn optional_slot(self, name: &str, target: &str) -> ActionType {
        self.add_slot(name, target, true)
    }

    pub fn describe(mut self, text: &str) -> ActionType {
        self.0.insert("description".into(), json!(text));
        self
    }
}

/// A rule-changing setting fixed at reset (protocol section 2.5). Read it in `Game::new` through
/// `Settings`.
#[derive(Clone, Debug)]
pub struct Setting(Map<String, Value>);

impl Setting {
    pub fn int(name: &str, min: i64, max: i64, default: i64) -> Setting {
        Setting(
            json!({"name": name, "kind": "int", "min": min, "max": max, "default": default})
                .as_object()
                .unwrap()
                .clone(),
        )
    }

    pub fn float(name: &str, min: f64, max: f64, default: f64) -> Setting {
        Setting(
            json!({"name": name, "kind": "float", "min": min, "max": max, "default": default})
                .as_object()
                .unwrap()
                .clone(),
        )
    }

    pub fn cat(name: &str, values: &[&str], default: &str) -> Setting {
        Setting(json!({"name": name, "kind": "cat", "values": values, "default": default}).as_object().unwrap().clone())
    }
}
