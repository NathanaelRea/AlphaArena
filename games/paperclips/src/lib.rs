use aa_sim::schema::{ActionType, EntityType, Field, Schema, Setting};
use aa_sim::{Frame, Game, Outcome, Rng, Settings};
mod combat;
mod computing;
pub use computing::ComputePlan;
mod earth;
mod human;
mod space;

#[derive(Clone, Debug)]
pub struct Choice {
    pub id: usize,
    pub label: &'static str,
    pub features: [f32; 4],
}
impl Choice {
    pub fn new(id: usize, label: &'static str) -> Self {
        Self {
            id,
            label,
            features: [0.; 4],
        }
    }
    pub fn with(mut self, features: [f32; 4]) -> Self {
        self.features = features;
        self
    }
}
#[derive(Clone)]
pub struct State {
    pub phase: u8,  // 1 human, 2 earth, 3 space, 4 done
    pub ticks: u64, // 10 ms
    pub rng: Rng,
    pub spatial: bool,
    pub repeat_hz: u64,
    explored_at: Option<u64>,
    stop_at_exploration: bool,
    pub clips: f64,
    pub unused_clips: f64,
    pub wire: f64,
    pub trust: f64,
    pub processors: f64,
    pub memory: f64,
    pub ops: f64,
    pub creativity: f64,
    pub creativity_speed: f64,
    pub creativity_on: bool,
    pub plan: ComputePlan,
    plan_choice: usize,
    computer: computing::Computer,
    pub yomi: f64,
    pub gifts: f64,
    pub available_matter: f64,
    pub acquired_matter: f64,
    pub factories: f64,
    pub harvesters: f64,
    pub wire_drones: f64,
    pub factory_boost: f64,
    pub drone_boost: f64,
    pub human: human::Human,
    pub earth: earth::Earth,
    pub space: space::Space,
}

const HZ: u64 = 100;
const INTERVAL: u64 = 5 * HZ;
const MAX_ACTIONS: usize = 128;
const PLAN_START: usize = 110;
const PLANS: [(&str, ComputePlan); 3] = [
    ("Balanced computing", ComputePlan::BASE),
    (
        "Prioritize creativity",
        ComputePlan([3, 4, 5, 6, 7, 26, 30, 33, 46, 2, 0, 1, 75]),
    ),
    (
        "Prioritize memory",
        ComputePlan([3, 4, 5, 6, 7, 48, 49, 50, 53, 2, 0, 1, 80]),
    ),
];

impl State {
    pub fn initial(seed: u64) -> Self {
        Self {
            phase: 1,
            ticks: 0,
            explored_at: None,
            stop_at_exploration: false,
            rng: Rng::new(seed),
            spatial: false,
            repeat_hz: 30,
            clips: 0.,
            unused_clips: 0.,
            wire: 1000.,
            trust: 2.,
            processors: 1.,
            memory: 1.,
            ops: 0.,
            creativity: 0.,
            creativity_speed: 1.,
            creativity_on: false,
            plan: Default::default(),
            plan_choice: 0,
            computer: Default::default(),
            yomi: 0.,
            gifts: 0.,
            available_matter: 6e27,
            acquired_matter: 0.,
            factories: 0.,
            harvesters: 0.,
            wire_drones: 0.,
            factory_boost: 1.,
            drone_boost: 1.,
            human: Default::default(),
            earth: Default::default(),
            space: Default::default(),
        }
    }
    fn fill_choices(&self, out: &mut Vec<Choice>) {
        match self.phase {
            1 => {
                self.fill_human_actions(out);
                // A single optional allocation change, before Volition. Existing
                // processors and memory stay paid for and cannot be reassigned.
                if self.ticks > 0 && self.plan_choice == 0 && !self.human.has(27) {
                    for (i, (label, plan)) in PLANS.iter().enumerate() {
                        let p = plan.0;
                        out.push(Choice::new(PLAN_START + i, label).with([
                            p[4] as f32,
                            p[8] as f32,
                            p[9] as f32,
                            p[12] as f32,
                        ]));
                    }
                }
            }
            2 => self.fill_earth_actions(out),
            3 => self.fill_space_actions(out),
            _ => out.clear(),
        }
    }
    fn indicators(&self) -> [f32; 8] {
        match self.phase {
            1 => self.human_features(),
            2 => self.earth_features(),
            3 => self.space_features(),
            _ => [0.; 8],
        }
    }

    fn advance(&mut self, duration: u64, deadline: u64) {
        let phase = self.phase;
        let end = (self.ticks + duration).min(deadline);
        match phase {
            1 => {
                while self.ticks < end {
                    self.ticks += 1;
                    self.compute_tick();
                    self.human_tick();
                    if self.ticks < end && self.ticks.is_multiple_of(INTERVAL) {
                        self.allocate();
                    }
                }
            }
            2 => {
                while self.ticks < end {
                    self.ticks += 1;
                    self.compute_tick();
                    self.earth_tick();
                    if self.ticks < end && self.ticks.is_multiple_of(INTERVAL) {
                        self.allocate();
                    }
                }
            }
            3 => {
                let closing = self.dismantling();
                while self.ticks < end && self.phase == 3 {
                    self.ticks += 1;
                    self.compute_tick();
                    self.space_tick();
                    if self.space.found >= 3e55 {
                        self.explored_at.get_or_insert(self.ticks);
                        if self.stop_at_exploration {
                            break;
                        }
                    }
                    if !closing && self.dismantling() {
                        break;
                    }
                    if self.ticks < end && self.ticks.is_multiple_of(INTERVAL) {
                        self.allocate();
                    }
                }
            }
            _ => {}
        }
        if self.phase < 4 && duration > 0 {
            self.allocate();
        }
    }

    fn progress(&self) -> f32 {
        if self.stop_at_exploration && self.explored_at.is_some() {
            return 1.;
        }
        let part = match self.phase {
            1 => self.clips.ln_1p() / 1e8_f64.ln(),
            2 => self.clips.ln_1p() / 6e27_f64.ln(),
            3 => (self.clips.max(6e27) / 6e27).ln() / (3e55_f64 / 6e27).ln(),
            _ => 1.,
        };
        ((self.phase as f32 - 1. + part.clamp(0., 0.99) as f32) / 3.).min(1.)
    }
}

#[derive(Clone)]
pub struct Paperclips {
    pub state: State,
    choices: Vec<Choice>,
    deadline: u64,
    decisions: u64,
    orders: u64,
    milestones: [Option<u64>; 2],
}

impl Paperclips {
    pub fn completed(&self) -> bool {
        self.state.phase == 4
            || (self.state.stop_at_exploration && self.state.explored_at.is_some())
    }
    fn refresh(&mut self) {
        loop {
            if self.is_over() {
                self.choices.clear();
                return;
            }
            self.state.fill_choices(&mut self.choices);
            assert!(!self.choices.is_empty() && self.choices.len() <= MAX_ACTIONS);
            // A forced wait to the next control window contains no policy decision.
            if self.choices.len() != 1 || self.choices[0].id != 0 || self.state.phase == 3 {
                return;
            }
            self.state.advance(INTERVAL, self.deadline);
        }
    }
    pub fn choices(&self) -> &[Choice] {
        &self.choices
    }
}

fn signed_log(v: f64) -> f32 {
    (v.signum() * v.abs().ln_1p()) as f32
}

impl Game for Paperclips {
    fn schema() -> serde_json::Value {
        let mut schema = Schema::new("paperclips", "1.1")
            .all_capabilities()
            .setting(Setting::cat(
                "finish",
                &["exploration", "ending"],
                "exploration",
            ))
            .setting(Setting::cat(
                "combat",
                &["aggregate", "spatial"],
                "aggregate",
            ))
            .setting(Setting::int("repeat_hz", 10, 30, 30))
            .setting(Setting::int("deadline", 60, 86400, 21600))
            .entity(
                EntityType::new("production", 1).fields(
                    [
                        "phase",
                        "seconds",
                        "remaining",
                        "log_clips",
                        "log_unused",
                        "log_wire",
                        "trust",
                        "processors",
                        "memory",
                        "ops",
                        "creativity",
                        "yomi",
                        "log_available",
                        "log_acquired",
                        "log_factories",
                        "log_harvesters",
                        "log_wire_drones",
                        "progress",
                        "local_a",
                        "local_b",
                        "local_c",
                        "local_d",
                        "local_e",
                        "local_f",
                        "local_g",
                        "local_h",
                        "context_a",
                        "context_b",
                        "context_c",
                        "context_d",
                        "context_e",
                        "context_f",
                        "context_g",
                        "context_h",
                        "context_i",
                        "context_j",
                        "context_k",
                        "context_l",
                        "chips",
                        "strategies",
                        "allocation",
                        "has_trading",
                        "has_tournaments",
                        "has_takeover",
                        "has_monopoly",
                        "has_foam",
                        "has_wirebuyer",
                        "has_quantum",
                        "has_creativity",
                        "spatial_combat",
                    ]
                    .into_iter()
                    .map(|n| {
                        if n.starts_with("log_") || n == "progress" {
                            Field::float(n).no_norm()
                        } else {
                            Field::float(n)
                        }
                    }),
                ),
            )
            .name_list("controls", (0..MAX_ACTIONS).map(|i| format!("control_{i}")));
        for phase in ["human", "earth", "space"] {
            schema = schema.action(ActionType::new(phase).names("controls"));
        }
        schema
            .action_fields(["a", "b", "c", "d"].map(Field::float))
            .max_actions(MAX_ACTIONS)
            .scalars([
                "elapsed",
                "deadline",
                "purchases",
                "decisions",
                "progress",
                "speed",
                "earth_at",
                "space_at",
                "phase",
                "explored_at",
            ])
            .build()
    }
    fn new(seed: u64, s: &Settings) -> Self {
        let mut g = Self {
            state: State::initial(seed),
            choices: Vec::with_capacity(96),
            deadline: s.int("deadline") as u64 * HZ,
            decisions: 0,
            orders: 0,
            milestones: [None; 2],
        };
        g.state.stop_at_exploration = s.cat_name("finish") == "exploration";
        g.state.repeat_hz = s.int("repeat_hz") as u64;
        g.state.spatial = s.cat_name("combat") == "spatial";
        g.refresh();
        g
    }
    fn n_actions(&self) -> usize {
        self.choices.len()
    }
    fn step(&mut self, index: usize) {
        let id = self.choices[index].id;
        let s = &mut self.state;
        let before = s.phase;
        let duration = match before {
            1 if id >= PLAN_START => {
                s.plan = PLANS[id - PLAN_START].1;
                s.plan_choice = id - PLAN_START + 1;
                0
            }
            1 => {
                s.human_apply(id);
                State::human_interval(id)
            }
            2 => {
                s.earth_apply(id);
                State::earth_interval(id)
            }
            3 => {
                s.space_apply(id);
                s.space_interval()
            }
            _ => unreachable!(),
        };
        self.decisions += 1;
        self.orders += u64::from(match before {
            1 => State::human_is_order(id),
            2 => State::earth_is_order(id),
            3 => State::space_is_order(id),
            _ => false,
        });
        if s.phase != before && before <= 2 {
            self.milestones[before as usize - 1] = Some(s.ticks);
        }
        if s.phase < 4 {
            s.advance(duration, self.deadline);
        }
        if s.phase != before && before <= 2 {
            self.milestones[before as usize - 1].get_or_insert(s.ticks);
        }
        self.refresh();
    }
    fn is_over(&self) -> bool {
        self.completed() || self.state.ticks >= self.deadline
    }
    fn outcome(&self, out: &mut Outcome) {
        let done = self.completed();
        if done {
            out.win(0);
        }
        let seconds = |t: u64| t as f32 / HZ as f32;
        let elapsed = seconds(self.state.ticks);
        let deadline = seconds(self.deadline);
        let speed = if done { 1. - elapsed / deadline } else { 0. };
        out.set_scalars(
            0,
            &[
                elapsed,
                deadline,
                self.orders as f32,
                self.decisions as f32,
                self.state.progress(),
                speed,
                seconds(self.milestones[0].unwrap_or(self.deadline)),
                seconds(self.milestones[1].unwrap_or(self.deadline)),
                self.state.phase as f32,
                seconds(self.state.explored_at.unwrap_or(self.deadline)),
            ],
        );
    }
    fn encode(&self, f: &mut Frame) {
        let s = &self.state;
        let mut fields = [0.; 50];
        fields[..18].copy_from_slice(&[
            s.phase as f32,
            s.ticks as f32 / 100.,
            (self.deadline - s.ticks) as f32 / 100.,
            signed_log(s.clips),
            signed_log(s.unused_clips),
            signed_log(s.wire),
            s.trust as f32,
            s.processors as f32,
            s.memory as f32,
            s.ops as f32,
            s.creativity as f32,
            s.yomi as f32,
            signed_log(s.available_matter),
            signed_log(s.acquired_matter),
            signed_log(s.factories),
            signed_log(s.harvesters),
            signed_log(s.wire_drones),
            s.progress(),
        ]);
        fields[18..26].copy_from_slice(&s.indicators());
        let context = match s.phase {
            1 => s.human_context(),
            2 => s.earth_context(),
            3 => s.space_context(),
            _ => [0.; 12],
        };
        fields[26..38].copy_from_slice(&context);
        fields[38] = s.computer.chips as f32;
        fields[39] = s.computer.strategies as f32;
        fields[40] = s.plan_choice as f32;
        for (i, id) in [21, 20, 37, 38, human::FOAM, 26].into_iter().enumerate() {
            fields[41 + i] = f32::from(s.human.has(id));
        }
        fields[47] = f32::from(s.computer.quantum.is_some());
        fields[48] = f32::from(s.creativity_on);
        fields[49] = f32::from(s.spatial);
        f.entity(0, 0, &fields);
        for c in &self.choices {
            f.action(s.phase as usize - 1, c.id as i32, &[], &c.features);
        }
    }
    fn reference_action(&self) -> Option<usize> {
        if self.is_over() {
            return None;
        }
        let s = &self.state;
        Some(match s.phase {
            1 => s.human_reference_in(&self.choices),
            2 => s.earth_reference_in(&self.choices),
            3 => s.space_reference_in(&self.choices),
            _ => unreachable!(),
        })
    }
    fn describe(&self) -> String {
        let s = &self.state;
        format!(
            "t={:.2} phase={} clips={:.4e} unused={:.4e} wire={:.3e} trust={} proc={} mem={} ops={:.0} creativity={:.0} yomi={} local={:?} actions={:?}",
            s.ticks as f64 / 100.,
            s.phase,
            s.clips,
            s.unused_clips,
            s.wire,
            s.trust,
            s.processors,
            s.memory,
            s.ops,
            s.creativity,
            s.yomi,
            s.indicators(),
            self.choices
                .iter()
                .map(|c| (c.id, c.label))
                .collect::<Vec<_>>()
        )
    }
}
aa_sim::export_c_abi!(Paperclips);

#[cfg(test)]
mod tests {
    use super::*;

    fn game(seed: u64, settings: &str) -> Paperclips {
        let settings = aa_sim::spec::<Paperclips>()
            .parse_settings(settings)
            .unwrap();
        Paperclips::new(seed, &settings)
    }

    fn finish(g: &mut Paperclips) {
        let mut frame = Frame::new(aa_sim::spec::<Paperclips>());
        while let Some(action) = g.reference_action() {
            frame.clear();
            g.encode(&mut frame);
            frame.check(1).unwrap();
            let mut seen = [false; MAX_ACTIONS];
            for choice in g.choices() {
                assert!(!std::mem::replace(&mut seen[choice.id], true));
            }
            assert!(g.decisions < 12000);
            g.step(action);
        }
        assert!(g.choices().is_empty());
    }

    fn result(game: &Paperclips) -> (f32, [f32; 10]) {
        let mut scores = [0.];
        let mut scalars = [0.; 10];
        game.outcome(&mut Outcome::new(&mut scores, &mut scalars, 1));
        (scores[0], scalars)
    }

    #[test]
    fn speedrun_timing_and_final_salvage_are_distinct() {
        let mut race = game(5, r#"{"finish":"exploration"}"#);
        assert!(
            race.choices()
                .iter()
                .all(|c| matches!(c.id, 80 | 85..=87 | 99))
        );
        let mut ending = game(5, r#"{"finish":"ending"}"#);
        finish(&mut race);
        finish(&mut ending);
        let (win, metrics) = result(&race);
        assert_eq!(win, 1.);
        assert_eq!(race.state.phase, 3);
        assert_eq!(race.state.space.found, 3e55);
        assert_eq!(race.state.explored_at, Some(race.state.ticks));
        assert_eq!(ending.state.explored_at, race.state.explored_at);
        assert!(ending.state.ticks > race.state.ticks);
        assert_eq!(ending.state.phase, 4);
        assert_eq!(ending.state.space.final_clips, 100);
        assert!(metrics[6] < metrics[7] && metrics[7] < metrics[0]);
        assert_eq!(metrics[5], 1. - metrics[0] / metrics[1]);
    }

    #[test]
    fn plan_is_a_one_time_order_and_cannot_reallocate_spent_trust() {
        let mut g = game(2, "{}");
        g.step(0);
        let before = (g.state.ticks, g.state.processors, g.state.memory);
        let slot = g.choices().iter().position(|a| a.id == PLAN_START).unwrap();
        g.step(slot);
        assert_eq!(g.state.plan, ComputePlan::BASE);
        assert_eq!(before, (g.state.ticks, g.state.processors, g.state.memory));
        assert!(g.choices().iter().all(|a| a.id < PLAN_START));
    }

    #[test]
    fn deadline_clamps_orders_and_never_pays_for_a_timeout() {
        let mut g = game(1, r#"{"deadline":61}"#);
        finish(&mut g);
        let (win, metrics) = result(&g);
        assert_eq!(g.state.ticks, 6100);
        assert_eq!(win, 0.);
        assert_eq!(metrics[0], 61.);
        assert_eq!(metrics[5], 0.);
    }

    #[test]
    fn exploration_interrupts_a_long_action_on_its_first_tick() {
        let mut g = game(0, r#"{"finish":"exploration"}"#);
        g.state.phase = 3;
        g.state.space.probes = 1e40;
        g.state.space.design = [1, 1, 0, 0, 0, 0, 0, 0];
        g.state.advance(30000, g.deadline);
        assert_eq!(g.state.ticks, 1);
        assert!(g.completed());
    }
}
