//! `Spec`: a game's schema, validated and turned into the layout that frames, buffers and outcomes use
//! (protocol sections 2 and 4). It is built once per game type (`spec::<G>()`), from `Game::schema()`.
//!
//! `Spec::parse` applies the same checks as `alphaarena.schema.Schema.from_json`, so a schema that
//! passes here passes there; a game finds its mistakes with `cargo test`.

use std::any::TypeId;
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use serde_json::{Map, Value};

use crate::{Game, PROTOCOL_VERSION};

/// The capabilities every game on this crate can declare without writing more code.
pub const BASE_CAPABILITIES: [&str; 5] =
    ["deterministic_seed", "snapshot_restore", "reference_bot", "json_frames", "describe"];
/// The optional planning capabilities of protocol section 5.4; a game declares the ones it implements.
pub const PLANNING_CAPABILITIES: [&str; 5] =
    ["sample_hidden", "state_key", "observation_key", "terminal_proof", "heuristic_value"];
pub const KNOWN_CAPABILITIES: [&str; 10] = [
    "deterministic_seed",
    "snapshot_restore",
    "reference_bot",
    "json_frames",
    "describe",
    "sample_hidden",
    "state_key",
    "observation_key",
    "terminal_proof",
    "heuristic_value",
];
/// The setting that picks the number of seats in a multiplayer game.
pub const PLAYERS_SETTING: &str = "players";

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum FieldKind {
    Float,
    Bool,
    /// Integer in `[0, size)`.
    Cat(usize),
    /// Index of an entity of this type (by schema index) in the same frame, or -1.
    Ref(usize),
}

#[derive(Clone, Debug)]
pub struct FieldSpec {
    pub name: String,
    pub kind: FieldKind,
    pub privileged: bool,
}

#[derive(Clone, Debug)]
pub struct EntitySpec {
    pub name: String,
    pub capacity: usize,
    /// Number of names in the id's name list (ids are in `[0, n_ids)`); 1 without a name list.
    pub n_ids: usize,
    pub fields: Vec<FieldSpec>,
}

impl EntitySpec {
    pub fn n_fields(&self) -> usize {
        self.fields.len()
    }
}

#[derive(Clone, Debug)]
pub struct SlotSpec {
    pub name: String,
    /// Entity type index the slot points into.
    pub target: usize,
    pub optional: bool,
}

#[derive(Clone, Debug)]
pub struct ActionSpec {
    pub name: String,
    pub n_ids: usize,
    pub slots: Vec<SlotSpec>,
}

#[derive(Clone, Debug)]
pub enum SettingKind {
    Int { min: Option<i64>, max: Option<i64> },
    Float { min: Option<f64>, max: Option<f64> },
    Cat { values: Vec<String> },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SettingValue {
    Int(i64),
    Float(f64),
    /// Index into the setting's values.
    Cat(usize),
}

#[derive(Clone, Debug)]
pub struct SettingSpec {
    pub name: String,
    pub kind: SettingKind,
    pub default: SettingValue,
}

/// A validated schema and the layout derived from it.
#[derive(Debug)]
pub struct Spec {
    /// The schema as compact JSON text: what `schema()` returns.
    pub json: String,
    pub value: Value,
    pub game: String,
    pub capabilities: Vec<String>,
    pub entity_types: Vec<EntitySpec>,
    pub action_fields: Vec<FieldSpec>,
    pub action_types: Vec<ActionSpec>,
    pub max_actions: usize,
    /// `S`: slots per action (the most of any action type).
    pub n_slots: usize,
    pub scalars: Vec<String>,
    pub settings: Vec<SettingSpec>,
    pub min_players: usize,
    /// `P`: the width of `scores` and `scalars` rows.
    pub max_players: usize,
}

fn is_name(s: &str) -> bool {
    let mut c = s.chars();
    matches!(c.next(), Some('a'..='z')) && c.all(|ch| matches!(ch, 'a'..='z' | '0'..='9' | '_'))
}

fn name<'a>(v: Option<&'a Value>, where_: &str) -> Result<&'a str, String> {
    match v.and_then(Value::as_str) {
        Some(s) if is_name(s) => Ok(s),
        Some(s) => Err(format!("{where_}: name {s:?} must match [a-z][a-z0-9_]*")),
        None => Err(format!("{where_}: missing or non-string name")),
    }
}

fn need<'a>(o: &'a Map<String, Value>, key: &str, where_: &str) -> Result<&'a Value, String> {
    o.get(key).ok_or_else(|| format!("{where_}: missing required key {key:?}"))
}

fn obj<'a>(v: &'a Value, where_: &str) -> Result<&'a Map<String, Value>, String> {
    v.as_object().ok_or_else(|| format!("{where_}: must be a JSON object"))
}

fn arr<'a>(v: Option<&'a Value>, where_: &str) -> Result<&'a [Value], String> {
    match v {
        None | Some(Value::Null) => Ok(&[]),
        Some(Value::Array(a)) => Ok(a),
        Some(_) => Err(format!("{where_}: must be a list")),
    }
}

fn uint(v: &Value, where_: &str) -> Result<usize, String> {
    v.as_u64().map(|x| x as usize).ok_or_else(|| format!("{where_}: must be a non-negative integer"))
}

fn unique<'a>(names: impl IntoIterator<Item = &'a str>, what: &str) -> Result<(), String> {
    let mut seen = std::collections::BTreeSet::new();
    for n in names {
        if !seen.insert(n) {
            return Err(format!("{what}: duplicate name {n:?}"));
        }
    }
    Ok(())
}

fn parse_field(v: &Value, where_: &str, lists: &HashMap<String, usize>, types: &[String]) -> Result<FieldSpec, String> {
    let o = obj(v, where_)?;
    let n = name(o.get("name"), where_)?;
    let where_ = format!("{where_} field {n:?}");
    let kind = need(o, "kind", &where_)?.as_str().unwrap_or("");
    let names = o.get("names").filter(|x| !x.is_null());
    let target = o.get("target").filter(|x| !x.is_null());
    let norm = o.get("norm").filter(|x| !x.is_null());
    if names.is_some() && kind != "cat" {
        return Err(format!("{where_}: only categorical fields take `names`"));
    }
    if target.is_some() && kind != "ref" {
        return Err(format!("{where_}: only ref fields take `target`"));
    }
    let kind = match kind {
        "float" | "bool" => {
            if let Some(nv) = norm {
                let (k, scale) = match nv {
                    Value::String(s) => (s.as_str(), None),
                    Value::Object(m) => (m.get("kind").and_then(Value::as_str).unwrap_or("none"), m.get("scale")),
                    _ => return Err(format!("{where_}: norm must be a string or an object")),
                };
                if !matches!(k, "none" | "scale" | "log1p" | "symlog") {
                    return Err(format!("{where_}: norm kind {k:?} not in none, scale, log1p, symlog"));
                }
                if let Some(s) = scale
                    && !s.as_f64().is_some_and(|x| x > 0.0)
                {
                    return Err(format!("{where_}: norm scale must be > 0"));
                }
            }
            if kind == "float" { FieldKind::Float } else { FieldKind::Bool }
        }
        "cat" | "ref" if norm.is_some() => return Err(format!("{where_}: {kind} fields take no `norm`")),
        "cat" => match names {
            Some(l) => {
                let l = l.as_str().unwrap_or("");
                FieldKind::Cat(*lists.get(l).ok_or_else(|| format!("{where_}: unknown name list {l:?}"))?)
            }
            None => {
                let size = o.get("size").and_then(Value::as_u64).unwrap_or(0) as usize;
                if size < 1 {
                    return Err(format!("{where_}: categorical field needs `size` >= 1 or `names`"));
                }
                FieldKind::Cat(size)
            }
        },
        "ref" => {
            let t = target.and_then(Value::as_str).unwrap_or("");
            FieldKind::Ref(
                types
                    .iter()
                    .position(|x| x == t)
                    .ok_or_else(|| format!("{where_}: ref target {t:?} is not an entity type"))?,
            )
        }
        k => return Err(format!("{where_}: kind {k:?} not in float, bool, cat, ref")),
    };
    Ok(FieldSpec { name: n.into(), kind, privileged: o.get("privileged").and_then(Value::as_bool).unwrap_or(false) })
}

fn parse_setting(v: &Value) -> Result<SettingSpec, String> {
    let o = obj(v, "setting")?;
    let n = name(o.get("name"), "setting")?;
    let where_ = format!("setting {n:?}");
    let default = need(o, "default", &where_)?;
    let num = |k: &str| o.get(k).filter(|x| !x.is_null());
    match need(o, "kind", &where_)?.as_str().unwrap_or("") {
        "int" => {
            let bound = |k: &str| -> Result<Option<i64>, String> {
                num(k).map(|x| x.as_i64().ok_or_else(|| format!("{where_}: `{k}` must be an integer"))).transpose()
            };
            let kind = SettingKind::Int { min: bound("min")?, max: bound("max")? };
            let d = int_value(default).ok_or_else(|| format!("{where_}: default must be an integer"))?;
            check_int(&kind, d, &where_)?;
            Ok(SettingSpec { name: n.into(), kind, default: SettingValue::Int(d) })
        }
        "float" => {
            let bound = |k: &str| -> Result<Option<f64>, String> {
                num(k).map(|x| x.as_f64().ok_or_else(|| format!("{where_}: `{k}` must be a number"))).transpose()
            };
            let kind = SettingKind::Float { min: bound("min")?, max: bound("max")? };
            let d = default.as_f64().ok_or_else(|| format!("{where_}: default must be a number"))?;
            check_float(&kind, d, &where_)?;
            Ok(SettingSpec { name: n.into(), kind, default: SettingValue::Float(d) })
        }
        "cat" => {
            let values: Vec<String> =
                arr(o.get("values"), &where_)?.iter().map(|x| x.as_str().unwrap_or("").to_string()).collect();
            if values.is_empty() || values.iter().any(String::is_empty) {
                return Err(format!("{where_}: categorical settings need `values` (non-empty strings)"));
            }
            unique(values.iter().map(String::as_str), &where_)?;
            let d = default.as_str().and_then(|s| values.iter().position(|x| x == s));
            let d = d.ok_or_else(|| format!("{where_}: default must be one of its values"))?;
            Ok(SettingSpec { name: n.into(), kind: SettingKind::Cat { values }, default: SettingValue::Cat(d) })
        }
        k => Err(format!("{where_}: kind {k:?} not in int, float, cat")),
    }
}

fn int_value(v: &Value) -> Option<i64> {
    v.as_i64().or_else(|| v.as_f64().filter(|f| f.fract() == 0.0 && f.abs() < 9e15).map(|f| f as i64))
}

fn check_int(kind: &SettingKind, x: i64, where_: &str) -> Result<(), String> {
    if let SettingKind::Int { min, max } = kind
        && (min.is_some_and(|m| x < m) || max.is_some_and(|m| x > m))
    {
        let lo = min.map_or("-inf".into(), |m| m.to_string());
        let hi = max.map_or("inf".into(), |m| m.to_string());
        return Err(format!("{where_} = {x} is outside [{lo}, {hi}]"));
    }
    Ok(())
}

fn check_float(kind: &SettingKind, x: f64, where_: &str) -> Result<(), String> {
    if let SettingKind::Float { min, max } = kind
        && (!x.is_finite() || min.is_some_and(|m| x < m) || max.is_some_and(|m| x > m))
    {
        return Err(format!("{where_} = {x} is outside [{min:?}, {max:?}]"));
    }
    Ok(())
}

impl Spec {
    /// Validates a schema (protocol section 2) and derives its layout.
    pub fn parse(value: Value) -> Result<Spec, String> {
        let o = obj(&value, "schema")?;
        let pv = need(o, "protocol_version", "schema")?;
        if pv.as_u64() != Some(PROTOCOL_VERSION as u64) {
            return Err(format!("schema: protocol_version {pv} is not {PROTOCOL_VERSION}"));
        }
        let game = need(o, "game", "schema")?.as_str().ok_or("schema: `game` must be a string")?.to_string();
        let mut capabilities = Vec::new();
        for c in arr(o.get("capabilities"), "capabilities")? {
            let c = c.as_str().unwrap_or("");
            if !KNOWN_CAPABILITIES.contains(&c) {
                return Err(format!("schema: unknown capability {c:?}; known: {KNOWN_CAPABILITIES:?}"));
            }
            capabilities.push(c.to_string());
        }

        let mut lists = HashMap::new();
        if let Some(nl) = o.get("name_lists").filter(|x| !x.is_null()) {
            for (k, v) in obj(nl, "name_lists")? {
                if !is_name(k) {
                    return Err(format!("name_lists: name {k:?} must match [a-z][a-z0-9_]*"));
                }
                let items = arr(Some(v), &format!("name list {k:?}"))?;
                if items.is_empty() || items.iter().any(|s| s.as_str().is_none_or(str::is_empty)) {
                    return Err(format!("name list {k:?} must be a non-empty list of non-empty strings"));
                }
                unique(items.iter().map(|s| s.as_str().unwrap()), &format!("name list {k:?}"))?;
                lists.insert(k.clone(), items.len());
            }
        }
        let list_len = |v: Option<&Value>, where_: &str| -> Result<usize, String> {
            match v.filter(|x| !x.is_null()) {
                None => Ok(1),
                Some(l) => {
                    let l = l.as_str().unwrap_or("");
                    lists.get(l).copied().ok_or_else(|| format!("{where_}: unknown name list {l:?}"))
                }
            }
        };

        let raw_types = arr(Some(need(o, "entity_types", "schema")?), "entity_types")?;
        if raw_types.is_empty() {
            return Err("schema: at least one entity type is required".into());
        }
        let type_names: Vec<String> =
            raw_types.iter().map(|t| name(t.get("name"), "entity type").map(String::from)).collect::<Result<_, _>>()?;
        unique(type_names.iter().map(String::as_str), "entity_types")?;
        if type_names.iter().any(|n| n == "actions") {
            return Err("schema: entity type name \"actions\" is reserved".into());
        }
        let mut entity_types = Vec::new();
        for (t, n) in raw_types.iter().zip(&type_names) {
            let where_ = format!("entity type {n:?}");
            let to = obj(t, &where_)?;
            let capacity = uint(need(to, "capacity", &where_)?, &format!("{where_} capacity"))?;
            if capacity < 1 {
                return Err(format!("{where_}: capacity must be >= 1"));
            }
            let fields: Vec<FieldSpec> = arr(to.get("fields"), &where_)?
                .iter()
                .map(|f| parse_field(f, &where_, &lists, &type_names))
                .collect::<Result<_, _>>()?;
            unique(fields.iter().map(|f| f.name.as_str()), &format!("{where_} fields"))?;
            entity_types.push(EntitySpec {
                name: n.clone(),
                capacity,
                n_ids: list_len(to.get("names"), &where_)?,
                fields,
            });
        }

        let action_fields: Vec<FieldSpec> = arr(o.get("action_fields"), "action_fields")?
            .iter()
            .map(|f| parse_field(f, "action_fields", &lists, &type_names))
            .collect::<Result<_, _>>()?;
        unique(action_fields.iter().map(|f| f.name.as_str()), "action_fields")?;
        if action_fields.iter().any(|f| matches!(f.kind, FieldKind::Ref(_))) {
            return Err("action_fields: ref fields are not allowed (use action slots)".into());
        }
        if action_fields.iter().any(|f| f.privileged) {
            return Err("action_fields: privileged action fields are not allowed".into());
        }

        let raw_actions = arr(Some(need(o, "action_types", "schema")?), "action_types")?;
        if raw_actions.is_empty() {
            return Err("schema: at least one action type is required".into());
        }
        let mut action_types = Vec::new();
        for a in raw_actions {
            let n = name(a.get("name"), "action type")?;
            let where_ = format!("action type {n:?}");
            let ao = obj(a, &where_)?;
            let mut slots = Vec::new();
            for s in arr(ao.get("slots"), &where_)? {
                let sn = name(s.get("name"), &where_)?;
                let so = obj(s, &where_)?;
                let tgt = need(so, "target", &format!("{where_} slot {sn:?}"))?.as_str().unwrap_or("");
                let target = type_names
                    .iter()
                    .position(|x| x == tgt)
                    .ok_or_else(|| format!("{where_} slot {sn:?}: target {tgt:?} is not an entity type"))?;
                let optional = so.get("optional").and_then(Value::as_bool).unwrap_or(false);
                slots.push(SlotSpec { name: sn.into(), target, optional });
            }
            unique(slots.iter().map(|s| s.name.as_str()), &format!("{where_} slots"))?;
            action_types.push(ActionSpec { name: n.into(), n_ids: list_len(ao.get("names"), &where_)?, slots });
        }
        unique(action_types.iter().map(|a| a.name.as_str()), "action_types")?;
        let n_slots = action_types.iter().map(|a| a.slots.len()).max().unwrap_or(0);

        let max_actions = uint(need(o, "max_actions", "schema")?, "max_actions")?;
        if max_actions < 1 {
            return Err("schema: max_actions must be >= 1".into());
        }

        let mut scalars = Vec::new();
        if let Some(out) = o.get("outcome").filter(|x| !x.is_null()) {
            for s in arr(obj(out, "outcome")?.get("scalars"), "outcome scalars")? {
                let n = if s.is_string() {
                    name(Some(s), "outcome scalars")?
                } else {
                    name(s.get("name"), "outcome scalars")?
                };
                scalars.push(n.to_string());
            }
        }
        unique(scalars.iter().map(String::as_str), "outcome scalars")?;

        let settings: Vec<SettingSpec> =
            arr(o.get("settings"), "settings")?.iter().map(parse_setting).collect::<Result<_, _>>()?;
        unique(settings.iter().map(|s| s.name.as_str()), "settings")?;

        let (min_players, max_players) = match o.get("players").filter(|x| !x.is_null()) {
            None => (1, 1),
            Some(p) => {
                let p = obj(p, "players")?;
                let get = |k| p.get(k).and_then(Value::as_u64).map(|x| x as usize);
                match (get("min"), get("max")) {
                    (Some(a), Some(b)) => (a, b),
                    _ => return Err("players: needs integer `min` and `max`".into()),
                }
            }
        };
        if !(1 <= min_players && min_players <= max_players) {
            return Err(format!("players: need 1 <= min <= max, got min {min_players}, max {max_players}"));
        }
        let ps = settings.iter().find(|s| s.name == PLAYERS_SETTING);
        if max_players == 1 && ps.is_some() {
            return Err(format!("setting {PLAYERS_SETTING:?} is reserved for multiplayer games (declare `players`)"));
        }
        if min_players < max_players && ps.is_none() {
            return Err(format!(
                "players: min {min_players} < max {max_players} needs an int setting {PLAYERS_SETTING:?} choosing the seat count"
            ));
        }
        if let Some(p) = ps {
            let ok = matches!(p.kind, SettingKind::Int { min: Some(a), max: Some(b) }
                if a == min_players as i64 && b == max_players as i64);
            if !ok {
                return Err(format!(
                    "setting {PLAYERS_SETTING:?} must be kind int with min {min_players}, max {max_players} and a default in range"
                ));
            }
        }

        Ok(Spec {
            json: value.to_string(),
            game,
            capabilities,
            entity_types,
            action_fields,
            action_types,
            max_actions,
            n_slots,
            scalars,
            settings,
            min_players,
            max_players,
            value,
        })
    }

    /// `G`: numbers attached to every action.
    pub fn n_action_fields(&self) -> usize {
        self.action_fields.len()
    }

    /// `K`: outcome scalars per seat.
    pub fn n_scalars(&self) -> usize {
        self.scalars.len()
    }

    pub fn has(&self, capability: &str) -> bool {
        self.capabilities.iter().any(|c| c == capability)
    }

    pub fn entity_index(&self, name: &str) -> Option<usize> {
        self.entity_types.iter().position(|t| t.name == name)
    }

    pub fn action_type_index(&self, name: &str) -> Option<usize> {
        self.action_types.iter().position(|a| a.name == name)
    }

    /// Parses reset settings: a JSON object; missing settings take their defaults; an unknown setting
    /// or a value out of range is an error.
    pub fn parse_settings(&'static self, text: &str) -> Result<Settings, String> {
        let text = if text.trim().is_empty() { "{}" } else { text };
        let v: Value = serde_json::from_str(text).map_err(|e| format!("settings are not valid JSON: {e}"))?;
        let o = v.as_object().ok_or("settings must be a JSON object")?;
        let mut values: Vec<SettingValue> = self.settings.iter().map(|s| s.default).collect();
        for (k, val) in o {
            let Some(i) = self.settings.iter().position(|s| &s.name == k) else {
                let known: Vec<&str> = self.settings.iter().map(|s| s.name.as_str()).collect();
                let known = if known.is_empty() { "none".to_string() } else { known.join(", ") };
                return Err(format!("unknown setting {k:?} (this game has: {known})"));
            };
            let s = &self.settings[i];
            let where_ = format!("setting {k}");
            values[i] = match &s.kind {
                SettingKind::Int { .. } => {
                    let x = int_value(val).ok_or_else(|| format!("{where_} must be an integer, got {val}"))?;
                    check_int(&s.kind, x, &where_)?;
                    SettingValue::Int(x)
                }
                SettingKind::Float { .. } => {
                    let x = val.as_f64().ok_or_else(|| format!("{where_} must be a number, got {val}"))?;
                    check_float(&s.kind, x, &where_)?;
                    SettingValue::Float(x)
                }
                SettingKind::Cat { values } => {
                    let x = val.as_str().and_then(|v| values.iter().position(|c| c == v));
                    SettingValue::Cat(x.ok_or_else(|| format!("{where_} must be one of {values:?}, got {val}"))?)
                }
            };
        }
        let players = match self.settings.iter().position(|s| s.name == PLAYERS_SETTING) {
            Some(i) => match values[i] {
                SettingValue::Int(p) => p as usize,
                _ => unreachable!("checked in Spec::parse"),
            },
            None => self.max_players,
        };
        Ok(Settings { spec: self, values, players })
    }
}

/// Reset settings, parsed and checked against the schema. Accessors panic on a name the schema does
/// not declare with that kind (a bug in the game).
#[derive(Clone, Debug)]
pub struct Settings {
    spec: &'static Spec,
    values: Vec<SettingValue>,
    players: usize,
}

impl Settings {
    fn get(&self, name: &str) -> SettingValue {
        match self.spec.settings.iter().position(|s| s.name == name) {
            Some(i) => self.values[i],
            None => panic!("the schema has no setting {name:?}"),
        }
    }

    pub fn int(&self, name: &str) -> i64 {
        match self.get(name) {
            SettingValue::Int(x) => x,
            v => panic!("setting {name:?} is not an int ({v:?})"),
        }
    }

    pub fn float(&self, name: &str) -> f64 {
        match self.get(name) {
            SettingValue::Float(x) => x,
            SettingValue::Int(x) => x as f64,
            v => panic!("setting {name:?} is not a number ({v:?})"),
        }
    }

    /// Index of a categorical setting's value in its `values`.
    pub fn cat(&self, name: &str) -> usize {
        match self.get(name) {
            SettingValue::Cat(x) => x,
            v => panic!("setting {name:?} is not categorical ({v:?})"),
        }
    }

    /// A categorical setting's value as its name.
    pub fn cat_name(&self, name: &str) -> &'static str {
        let i = self.cat(name);
        let s = self.spec.settings.iter().find(|s| s.name == name).unwrap();
        match &s.kind {
            SettingKind::Cat { values } => values[i].as_str(),
            _ => unreachable!(),
        }
    }

    /// Number of seats in this game: the `players` setting, or `players.max` (1 for single-player games).
    pub fn players(&self) -> usize {
        self.players
    }
}

type Registry = Mutex<HashMap<TypeId, &'static Result<Spec, String>>>;

/// The game's spec, built from `G::schema()` once per process and kept for its lifetime.
pub fn try_spec<G: Game>() -> Result<&'static Spec, String> {
    static REGISTRY: OnceLock<Registry> = OnceLock::new();
    let reg = REGISTRY.get_or_init(Default::default);
    let id = TypeId::of::<G>();
    let cached = reg.lock().unwrap_or_else(|e| e.into_inner()).get(&id).copied();
    let entry = match cached {
        Some(e) => e,
        None => {
            // Built outside the lock: `G::schema()` may itself look up other specs.
            let built: &'static Result<Spec, String> = Box::leak(Box::new(
                std::panic::catch_unwind(G::schema)
                    .map_err(|p| format!("Game::schema panicked: {}", crate::sim::panic_message(&*p)))
                    .and_then(Spec::parse)
                    .map_err(|e| format!("invalid schema: {e}")),
            ));
            *reg.lock().unwrap_or_else(|e| e.into_inner()).entry(id).or_insert(built)
        }
    };
    entry.as_ref().map_err(Clone::clone)
}

/// As `try_spec`, panicking on an invalid schema (a bug in the game).
pub fn spec<G: Game>() -> &'static Spec {
    try_spec::<G>().unwrap_or_else(|e| panic!("{e}"))
}
