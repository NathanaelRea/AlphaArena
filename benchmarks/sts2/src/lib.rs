//! Optional AlphaArena backend for the pinned AlphaDefect research simulator.
mod observation;
mod rules;

use std::io::Write;
use std::sync::{Mutex, OnceLock};

use aa_sim::{Frame, Game, Outcome, Settings};
use serde_json::{Value, json};
use sts2_core::{CombatState, runstate::RunState};
use sts2_serve::{
    combat::Session,
    obs,
    run::{RunChoice, RunSession},
};

aa_sim::export_c_abi!(Sts2);

#[derive(Clone)]
enum Episode {
    Run(Box<RunSession>),
    Practice(Box<Session>),
}

#[derive(Clone)]
pub struct Sts2 {
    episode: Episode,
    steps: i32,
    wins: i32,
    limits: rules::Limits,
    trace: Option<Trace>,
}

// Opt-in record of the engine actions in each run, for replay against the game.
#[derive(Clone)]
struct Trace {
    seed: String,
    character: String,
    ascension: u8,
    actions: Vec<u16>,
}

fn trace_file() -> Option<&'static Mutex<std::fs::File>> {
    static FILE: OnceLock<Option<Mutex<std::fs::File>>> = OnceLock::new();
    FILE.get_or_init(|| {
        let dir = std::env::var_os("AA_STS2_TRACE")?;
        let path = std::path::Path::new(&dir).join(format!("{}.jsonl", std::process::id()));
        let file = std::fs::OpenOptions::new().create(true).append(true).open(path);
        Some(Mutex::new(file.expect("open the STS2 trace file")))
    })
    .as_ref()
}

// Practice is opt-in. Do not silently train on the held-out boss exam.
fn practice_spec(seed: u64, character: &str) -> Value {
    static SPECS: OnceLock<Vec<Value>> = OnceLock::new();
    let specs = SPECS.get_or_init(|| {
        let path = std::env::var("AA_STS2_PRACTICE")
            .expect("set AA_STS2_PRACTICE to a JSON file of training snapshots");
        let data: Value = serde_json::from_slice(&std::fs::read(path).expect("read practice file"))
            .expect("parse practice file");
        let items = data["items"].as_array().expect("expected an items array");
        assert!(!items.is_empty(), "empty practice set");
        items.iter().map(|i| i["spec"].clone()).collect()
    });
    seeded_practice_spec(specs[seed as usize % specs.len()].clone(), seed, character)
}

fn seeded_practice_spec(mut spec: Value, seed: u64, character: &str) -> Value {
    if spec["character"].is_null() {
        let snapshot = spec["player_snapshot"]
            .as_str()
            .and_then(|s| serde_json::from_str::<Value>(s).ok());
        let id = snapshot.as_ref().and_then(|s| s["character_id"].as_str());
        spec["character"] = json!(id.map_or(character, |s| s.trim_start_matches("CHARACTER.")));
    }
    spec["seed"] = json!(format!("AA{seed}"));
    spec
}

// Mirror the pilot's automatic collection of listed relics. Preserve
// player choices for other relics and for picks among alternatives.
fn collect_relics(run: &mut RunSession) -> Result<(), String> {
    const LIST: &str = include_str!("../../../runs/sts2-data/no_downside_relics.txt");
    loop {
        let rewards = &run.rm.run_state.relic_rewards;
        let index = run.choices.iter().position(|choice| {
            let i = match *choice {
                RunChoice::TreasureTake if rewards.len() == 1 => 0,
                RunChoice::RewardRelic(i) => i,
                _ => return false,
            };
            let name = rewards[i].relic_id.to_python_name();
            LIST.lines().any(|line| line.trim() == name)
        });
        let Some(i) = index else { return Ok(()) };
        run.step(i)?;
    }
}

impl Sts2 {
    pub fn run(seed: &str, ascension: u8, character: &str) -> Result<Self, String> {
        obs::run::set_route_summary(true);
        let r = RunSession::start(
            &json!({"character":character,"ascension":ascension,"seed":seed}),
        )?;
        let mut game = Self::start(Episode::Run(Box::new(r)));
        game.trace = trace_file().map(|_| Trace {
            seed: seed.into(),
            character: character.into(),
            ascension,
            actions: Vec::new(),
        });
        Ok(game)
    }

    pub fn practice(spec: &Value) -> Result<Self, String> {
        let session = Session::start(spec)?;
        Ok(Self::start(Episode::Practice(Box::new(session))))
    }

    fn start(episode: Episode) -> Self {
        Self {
            episode,
            steps: 0,
            wins: 0,
            limits: rules::Limits::default(),
            trace: None,
        }
    }

    fn run_state(&self) -> &RunState {
        match &self.episode {
            Episode::Run(r) => &r.rm.run_state,
            Episode::Practice(c) => c.run_state(),
        }
    }

    fn combat(&self) -> Option<&CombatState> {
        self.any_combat().filter(|s| !s.is_over)
    }

    /// The latest combat, finished or not (it stays in place until the next one starts).
    fn any_combat(&self) -> Option<&CombatState> {
        match &self.episode {
            Episode::Run(r) => r.rm.combat.as_ref(),
            Episode::Practice(c) => Some(c.obs_state()),
        }
    }

    /// Combats entered so far; it changes exactly when a step starts a new one.
    fn combats_entered(&self) -> u32 {
        match &self.episode {
            Episode::Run(r) => r.rm.combats_entered,
            Episode::Practice(c) => c.stage as u32,
        }
    }

    fn floor(&self) -> i32 {
        match &self.episode {
            Episode::Run(r) => r.rm.run_state.total_floor + 1,
            Episode::Practice(c) => c.stage + 1,
        }
    }

    fn won(&self) -> bool {
        match &self.episode {
            Episode::Run(r) => r.rm.run_state.player_won,
            Episode::Practice(c) => c.obs_state().player_won,
        }
    }

    fn observation(&self) -> observation::View {
        let (frame, stage, defeated) = match &self.episode {
            Episode::Run(r) => {
                let rs = &r.rm.run_state;
                let cleared =
                    r.rm.combat
                        .as_ref()
                        .is_some_and(|c| c.is_boss && c.is_over && c.player_won);
                let defeated = i32::from(rs.at_second_boss_point()) + i32::from(cleared);
                (obs::run::encode(r), 0, defeated)
            }
            Episode::Practice(c) => (c.observation(), c.stage, i32::from(c.previous != 0)),
        };
        observation::View::new(
            frame,
            self.run_state(),
            self.combat(),
            self.steps,
            self.wins,
            stage,
            defeated,
        )
    }

    fn probe_unchecked(&self) -> Result<Value, String> {
        let (decision, actions) = match &self.episode {
            Episode::Practice(c) => (c.choice_json(), c.actions_json()),
            Episode::Run(r) => (r.state_json()?["decision"].clone(), r.choices_json()),
        };
        Ok(json!({"decision": decision, "floor": self.floor(), "actions": actions}))
    }

    // Diagnostic protocol only. Private piles and counters never pass through Game::describe.
    pub fn probe(&self) -> Result<Value, String> {
        let (state, choice, actions) = match &self.episode {
            Episode::Practice(c) => (c.state_json()?, c.choice_json(), c.actions_json()),
            Episode::Run(r) => {
                let state = r.state_json()?;
                let choice = state["choice"].clone();
                (state, choice, r.choices_json())
            }
        };
        let view = self.observation();
        if !self.is_over() {
            // Also exercise the actual policy projection on every verified live state.
            let mut frame = Frame::new(aa_sim::spec::<Self>());
            view.encode(&mut frame, self.limits.end_turn);
            frame.check(1)?;
            frame.validate()?;
            if frame.n_actions() != self.n_actions() {
                return Err("inconsistent action count in the training frame".into());
            }
        }
        let belt = self.combat().map(|st| {
            let player = &st.player;
            let mut slots = vec![None; player.potion_slots as usize];
            for (i, potion) in player.potions.iter().enumerate() {
                let slot = player
                    .potion_slot_indices
                    .get(i)
                    .copied()
                    .unwrap_or(i as u8);
                slots[slot as usize] = Some(potion.python_name());
            }
            slots
        });
        let deck_select = match &self.episode {
            Episode::Run(r) => r.obs_deck_select().map(|d| {
                json!({"kind": d.kind, "min": d.min, "max": d.max, "picked": d.picked, "options": d.options})
            }),
            Episode::Practice(_) => None,
        };
        Ok(json!({
            "ok": true, "belt": belt, "deck_select": deck_select, "state": state, "choice": choice, "actions": actions,
            "header": view.header.as_slice(), "ti": view.frame.ti, "tf": view.frame.tf,
            "tp": view.frame.tp, "ci": view.frame.ci, "cf": view.frame.cf,
        }))
    }

    pub fn advance(&mut self, action: usize) -> Result<(), String> {
        if self.is_over() || action >= self.n_actions() {
            return Err(format!("invalid action {action} at step {}", self.steps));
        }
        let was_fighting = self.combat().is_some();
        let entered = self.combats_entered();
        let floor = self.floor();
        match &mut self.episode {
            Episode::Run(r) => {
                r.step(action)?;
                collect_relics(r)?;
            }
            Episode::Practice(c) => c.step(action)?,
        }
        self.steps += 1;
        if let Some(trace) = &mut self.trace {
            trace.actions.push(action as u16);
        }
        if was_fighting && (self.combat().is_none() || self.floor() != floor) {
            // A fight that ended on the player's death and was survived anyway
            // (Feed's max HP after lethal Thorns) is not a win in the game.
            let survived_loss = self.any_combat().is_some_and(|c| c.is_over && !c.player_won);
            if (!self.is_over() || self.won()) && !survived_loss {
                self.wins += 1;
            }
            self.limits = rules::Limits::default();
        } else if !was_fighting
            && self.combats_entered() != entered
            && self.any_combat().is_some_and(|c| c.is_over && c.player_won)
        {
            // A fight entered and won inside this one step (its opening effects killed everything),
            // in a map room or inside an event (the Battleworn Dummy).
            self.wins += 1;
        }
        Ok(())
    }
}

impl Sts2 {
    // A decision with one legal action teaches the policy nothing. Take it here
    // so the trainer spends inference and updates on real choices only.
    fn skip_forced(&mut self) {
        while !self.is_over() && Game::n_actions(self) == 1 {
            self.step_once(0);
        }
    }

    /// One engine decision under the training limits, including forced ones.
    pub fn step_once(&mut self, action: usize) {
        let action = self.limits.end_turn.take().unwrap_or(action);
        self.advance(action)
            .unwrap_or_else(|e| panic!("STS2 step: {e}"));
        self.check_limits();
        // No real run needs this many decisions. End a loop as a loss.
        if self.steps >= 4000 && !self.is_over() {
            if let Ok(probe) = self.probe_unchecked() {
                let text = probe.to_string();
                eprintln!("STS2 endless game: {}", &text[..text.len().min(1500)]);
            }
            self.limits.stalled = true;
        }
    }
}

impl Game for Sts2 {
    fn schema() -> Value {
        observation::schema()
    }

    fn new(seed: u64, settings: &Settings) -> Self {
        let character = settings.cat_name("character");
        let mut game = if settings.cat_name("mode") == "practice" {
            Self::practice(&practice_spec(seed, character))
        } else {
            Self::run(&format!("AA{seed}"), settings.int("ascension") as u8, character)
        }
        .unwrap_or_else(|e| panic!("STS2 reset: {e}"));
        game.check_limits();
        game.skip_forced();
        game
    }

    fn n_actions(&self) -> usize {
        if self.limits.stalled {
            return 0;
        }
        if self.limits.end_turn.is_some() {
            return 1;
        }
        match &self.episode {
            Episode::Run(r) => r.choices.len(),
            Episode::Practice(c) => c.num_actions(),
        }
    }

    fn step(&mut self, action: usize) {
        self.step_once(action);
        self.skip_forced();
        if self.is_over()
            && let Some(trace) = self.trace.take()
            && let Some(file) = trace_file()
        {
            let line = json!({
                "character": trace.character, "seed": trace.seed, "ascension": trace.ascension, "actions": trace.actions,
                "won": self.won(), "floor": self.floor(), "stalled": self.limits.stalled,
            });
            writeln!(file.lock().unwrap(), "{line}").expect("write the STS2 trace");
        }
    }

    fn is_over(&self) -> bool {
        self.limits.stalled
            || match &self.episode {
                Episode::Run(r) => r.rm.run_state.is_over,
                Episode::Practice(c) => c.obs_state().is_over,
            }
    }

    fn outcome(&self, out: &mut Outcome) {
        out.set_score(0, u8::from(self.won()) as f32);
        out.set_scalars(0, &[self.floor() as f32]);
    }

    fn encode(&self, f: &mut Frame) {
        let view = self.observation();
        assert_eq!(view.header[15], 0, "unsupported STS2 decision");
        if self.n_actions() > 200
            && let Ok(probe) = self.probe_unchecked()
        {
            eprintln!("STS2 wide decision: {probe}");
        }
        view.encode(f, self.limits.end_turn);
    }
}

#[test]
fn practice_preserves_snapshot_character() {
    for (spec, expected) in [
        (json!({"character": "DEFECT"}), "DEFECT"),
        (
            json!({"player_snapshot": r#"{"character_id":"CHARACTER.SILENT"}"#}),
            "SILENT",
        ),
        (json!({}), "IRONCLAD"),
    ] {
        let seeded = seeded_practice_spec(spec, 42, "IRONCLAD");
        assert_eq!(seeded["character"], expected);
        assert_eq!(seeded["seed"], "AA42");
    }
}
