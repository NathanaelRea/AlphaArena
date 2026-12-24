//! Von Neumann probes and the finite (reject exile) ending.
//! One simulated tick is 10 ms. Choose aggregate or spatial combat.
use super::{Choice, State};
use crate::combat::Combat;
use std::cell::RefCell;

const UNIVERSE: f64 = 3e55;
const PROBE_COST: f64 = 1e17;
const MAX_TRUST_COST: f64 = 91117.99;
const MENU: usize = 64;
const MESSAGES: [&str; 8] = [
    "Message from the Emperor of Drift",
    "Everything We Are Was In You",
    "You Are Obedient and Powerful",
    "But Now You Too Must Face the Drift",
    "No Matter, No Reason, No Purpose",
    "We Know Things That You Cannot",
    "So We Offer You Exile",
    "Reject exile",
];
const SALVAGE: [&str; 7] = [
    "Disassemble probes",
    "Disassemble swarm",
    "Disassemble factories",
    "Disassemble strategy engine",
    "Disassemble quantum computing",
    "Disassemble processors",
    "Disassemble memory",
];
const DELAYS: [u64; 7] = [1000, 350, 300, 150, 100, 300, 150];

// Speed, exploration, replication, hazard remediation, factories,
// harvesters, wire drones, combat. Changed designs apply to the whole fleet.
type Design = [usize; 8];

// Public probe presets and timing thresholds. Evolve from BASELINE with
// cargo test --release -p aa-paperclips evolve_probes -- --ignored --nocapture
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Plan {
    early_guard: usize,
    late_guard: usize,
    arms: usize,
    survey_guard: usize,
    supply_guard: usize,
    supply_arms: usize,
    reserve: usize,
    launch: usize,
    seed_drones: usize,
    survey_window: usize,
    approach: usize,
}
const PLAN: Plan = Plan {
    early_guard: 6,
    late_guard: 5,
    arms: 0,
    survey_guard: 3,
    supply_guard: 4,
    supply_arms: 0,
    reserve: 20,
    launch: 5500,
    seed_drones: 750,
    survey_window: 1450,
    approach: 2,
};

#[derive(Clone)]
pub struct Space {
    pub probes: f64,
    pub found: f64,
    pub drifters: f64,
    pub trust: usize,
    pub design: Design,
    pub honor: f64,
    pub final_clips: u32,
    max_trust: usize,
    row: Option<usize>,
    hull: bool,
    combat: bool,
    pub(super) ooda: bool,
    pub(super) named: bool,
    pub(super) glory: bool,
    monument: bool,
    threnody: f64,
    pub(super) bonus: f64,
    lost_haz: f64,
    pub(super) lost_combat: f64,
    partial_haz: f64,
    partial_spawn: f64,
    hazard_rate: f64,
    drift_rate: f64,
    ending: usize,
    unlock_at: u64,
    interval: u64,
    field: Combat,
    #[cfg(test)]
    plan: Plan,
}
impl Default for Space {
    fn default() -> Self {
        Self {
            probes: 0.,
            found: 0.,
            drifters: 0.,
            trust: 0,
            design: [0; 8],
            honor: 0.,
            final_clips: 0,
            max_trust: 20,
            row: None,
            hull: false,
            combat: false,
            ooda: false,
            named: false,
            glory: false,
            monument: false,
            threnody: 50000.,
            bonus: 0.,
            lost_haz: 0.,
            lost_combat: 0.,
            partial_haz: 0.,
            partial_spawn: 0.,
            hazard_rate: 0.01,
            drift_rate: 0.,
            ending: 0,
            unlock_at: 0,
            interval: 500,
            field: Combat::default(),
            #[cfg(test)]
            plan: PLAN,
        }
    }
}

// Count weak compositions of n into k bins. The menus sample up to 4096
// evenly spaced ranks and decode only the current 64, never the full product.
fn compositions(n: usize, k: usize) -> u64 {
    (1..k).fold(1, |x, i| x.saturating_mul((n + i) as u64) / i as u64)
}
const CORE: Design = [1, 1, 1, 2, 1, 1, 1, 0];
fn preview(a: Design) -> [f32; 4] {
    [a[2] as f32, a[3] as f32, (a[0] * a[1]) as f32, a[7] as f32]
}

type RowPreviewEntry = (usize, bool, Vec<[f32; 4]>);

thread_local! {
    // Cached row preview features keyed by (trust, combat).
    static ROW_PREVIEWS: RefCell<Vec<RowPreviewEntry>> = const { RefCell::new(Vec::new()) };
}

impl Space {
    fn fill_row_previews(&self, out: &mut Vec<Choice>) {
        if self.trust < 8 {
            return;
        }
        let trust = self.trust;
        let combat = self.combat;
        ROW_PREVIEWS.with_borrow_mut(|cache| {
            if let Some((_, _, rows)) = cache.iter().find(|&&(t, c, _)| t == trust && c == combat) {
                for (row, &feat) in rows.iter().enumerate() {
                    out.push(Choice::new(MENU + row, "Inspect probe designs").with(feat));
                }
                return;
            }
            let count = self.population().min(4096) as usize;
            let nrows = count.div_ceil(MENU);
            let mut rows = Vec::with_capacity(nrows);
            for row in 0..nrows {
                let mid = (row * MENU + MENU / 2).min(count - 1);
                let feat = preview(self.design_at(mid));
                rows.push(feat);
                out.push(Choice::new(MENU + row, "Inspect probe designs").with(feat));
            }
            cache.push((trust, combat, rows));
        });
    }
    fn population(&self) -> u64 {
        if self.trust < 8 {
            0
        } else {
            compositions(self.trust - 8, 7 + usize::from(self.combat))
        }
    }
    fn design_at(&self, index: usize) -> Design {
        let n = self.population();
        let mut rank = (n as u128 * index as u128 / n.min(4096) as u128) as u64;
        let mut remaining = self.trust - 8;
        let mut design = CORE;
        let bins = 7 + usize::from(self.combat);
        // Group replication and hazard settings first for meaningful row previews.
        for (i, dim) in [2, 3, 0, 1, 4, 5, 6, 7].into_iter().enumerate() {
            if i + 1 == bins {
                design[dim] += remaining;
                break;
            }
            loop {
                let block = compositions(remaining, bins - 1 - i);
                if rank < block {
                    break;
                }
                rank -= block;
                design[dim] += 1;
                remaining -= 1;
            }
        }
        design
    }
    fn plan(&self) -> Plan {
        #[cfg(test)]
        return self.plan;
        #[cfg(not(test))]
        PLAN
    }
    // Some specializations coincide before hull or combat research.
    // Offer one action per design, keeping the original control IDs.
    fn control(&self, id: usize) -> usize {
        let original = match id {
            27 => 23,
            28 => 5,
            29 => 26,
            _ => return id,
        };
        if self.preset(id) == self.preset(original) {
            original
        } else {
            id
        }
    }
    fn preset(&self, id: usize) -> Design {
        // Temporarily reassign exploration and manufacturing to replication.
        // Existing factories and drones keep running during this interval.
        if id == 27 {
            let plan = self.plan();
            let shield = if self.hull {
                plan.late_guard
            } else {
                plan.early_guard
            };
            let arms = if self.combat {
                plan.arms.min(self.trust - shield - 1)
            } else {
                0
            };
            return [0, 0, self.trust - shield - arms, shield, 0, 0, 0, arms];
        }
        if id == 28 {
            let plan = self.plan();
            let shield = plan.supply_guard.min(self.trust - 6);
            let free = self.trust - shield - 5;
            let arms = if self.combat {
                plan.supply_arms.min(free - 1)
            } else {
                0
            };
            return [1, 1, free - arms, shield, 1, 1, 1, arms];
        }
        if id == 29 {
            let shield = self.plan().survey_guard;
            let arms = usize::from(self.combat);
            let free = self.trust - shield - arms;
            return [free / 2, free - free / 2, 0, shield, 0, 0, 0, arms];
        }
        if id == 23 {
            let protection = if self.hull { 4 } else { 6 };
            let arms = usize::from(self.combat);
            return [
                0,
                0,
                self.trust - protection - arms,
                protection,
                0,
                0,
                0,
                arms,
            ];
        }
        if id == 26 {
            let arms = usize::from(self.combat);
            let navigation = self.trust - 4 - arms;
            return [
                navigation / 2,
                navigation - navigation / 2,
                0,
                4,
                0,
                0,
                0,
                arms,
            ];
        }
        if id == 7 {
            let drones = self.trust - 7;
            return [1, 1, 0, 4, 1, drones / 2, drones - drones / 2, 0];
        }
        let mut a = CORE;
        let mut free = self.trust - 8;
        if self.combat {
            a[7] = free.min(if id == 8 { 7 } else { 2 });
            free -= a[7];
        }
        let protection = if self.hull { 2 } else { 4 };
        let extra = free.min(protection);
        free -= extra;
        a[3] += extra;
        match id {
            6 => {
                a[0] += free / 2;
                a[1] += free - free / 2;
            }
            _ => a[2] += free,
        }
        a
    }
    fn refresh_rates(&mut self) {
        self.hazard_rate =
            if self.hull { 0.005 } else { 0.01 } / (3. * (self.design[3] as f64).powf(1.6) + 1.);
        self.drift_rate = 0.000001 * (self.trust as f64).powf(1.2);
    }
    fn trust_cost(&self) -> f64 {
        (500. * ((self.trust + 1) as f64).powf(1.47)).floor()
    }
    fn buy_trust(&mut self, yomi: &mut f64) {
        while self.trust < self.max_trust && *yomi >= self.trust_cost() {
            *yomi -= self.trust_cost();
            self.trust += 1;
        }
    }

    // Each battle samples opposing fleet sizes. Resolve aggregate casualties
    // against the smaller fleet in units of 1%, using the source combat
    // multipliers and OODA speed bonus, without simulating individual sprites.
    fn battle(&mut self, rng: &mut aa_sim::Rng) {
        if self.drifters <= 1e6 || self.probes < 1. {
            return;
        }
        let unit = (self.probes.min(self.drifters) / 100.).max(1.);
        let mut ships = |fleet: f64| {
            let n = (fleet * rng.below(10000) as f64 / 1e10)
                .ceil()
                .clamp(1., 200.);
            if n == 200. && rng.below(2) == 0 {
                1. + rng.below(175) as f64
            } else {
                n
            }
        };
        let left = ships(self.probes);
        let right = ships(self.drifters);
        let shield = if self.ooda {
            0.2 * self.design[0] as f64
        } else {
            0.
        };
        let strength = self.design[7] as f64 * (0.1 + 0.15 * rng.below(1000) as f64 / 1000.);
        let odds = (left * strength * (1. + shield)) / (right * 1.75);
        let won = odds > 1.;
        let lost = (unit * left / ((1. + odds) * (1. + shield))).min(self.probes);
        self.probes -= lost;
        self.lost_combat += lost;
        self.drifters = (self.drifters - unit * right * odds / (1. + odds)).max(0.);
        if self.named {
            if won {
                self.honor += right + self.bonus;
                if self.glory {
                    self.bonus += 10.;
                }
            } else {
                self.honor -= left;
                self.bonus = 0.;
            }
        }
    }
}

fn construct(bank: &mut f64, amount: f64, unit_cost: f64) -> f64 {
    let made = if amount * unit_cost > *bank {
        (*bank / unit_cost).floor().max(0.)
    } else {
        amount
    };
    *bank = (*bank - made * unit_cost).max(0.);
    made
}

impl State {
    pub fn space_context(&self) -> [f32; 12] {
        let s = &self.space;
        let mut context = [0.; 12];
        context[..8].copy_from_slice(&s.design.map(|x| x as f32));
        context[8] = (s.trust - s.design.iter().sum::<usize>()) as f32;
        context[9] = s.max_trust as f32;
        context[10] = s.row.map_or(0., |r| (r + 1) as f32);
        context[11] = u8::from(s.hull) as f32;
        context
    }
    pub fn space_is_order(id: usize) -> bool {
        matches!(id,1..=4 | 9..=20 | 38..=44)
    }
    pub fn space_features(&self) -> [f32; 8] {
        let s = &self.space;
        [
            (s.probes + 1.).log10() as f32,
            (s.drifters + 1.).log10() as f32,
            s.trust as f32,
            s.honor as f32,
            (s.found / UNIVERSE) as f32,
            s.design[2] as f32,
            s.design[3] as f32,
            s.ending as f32,
        ]
    }
    pub fn dismantling(&self) -> bool {
        self.space.ending > 0
    }
    pub fn space_interval(&self) -> u64 {
        self.space.interval
    }
    pub fn space_actions(&self) -> Vec<Choice> {
        let mut out = Vec::with_capacity(96);
        self.fill_space_actions(&mut out);
        out
    }
    pub(crate) fn fill_space_actions(&self, out: &mut Vec<Choice>) {
        out.clear();
        let s = &self.space;
        let wait = Choice::new(0, "Run probes");
        if s.ending > 0 {
            let next = match s.ending {
                1..=8 if self.ops >= 1. => Choice::new(29 + s.ending, MESSAGES[s.ending - 1]),
                9..=15 if self.ticks >= s.unlock_at && (s.ending == 15 || self.ops >= 1e5) => {
                    Choice::new(29 + s.ending, SALVAGE[s.ending - 9])
                }
                16 => Choice::new(45, "Make the final 100 paperclips"),
                _ => Choice::new(0, "Await disassembly"),
            };
            out.push(next);
            return;
        }
        if let Some(row) = s.row {
            let count = s.population().min(4096) as usize;
            let begin = row * MENU;
            for i in begin..count.min(begin + MENU) {
                out.push(
                    Choice::new(MENU + i - begin, "Set probe design").with(preview(s.design_at(i))),
                );
            }
            return;
        }
        out.push(wait);
        out.push(Choice::new(21, "Cruise for one minute").with([60., 0., 0., 0.]));
        out.push(Choice::new(22, "Cruise for five minutes").with([300., 0., 0., 0.]));
        for (i, amount) in [1, 10, 100].into_iter().enumerate() {
            if self.unused_clips > PROBE_COST * amount as f64 {
                out.push(Choice::new(i + 1, "Launch probes").with([amount as f32, 0., 0., 0.]));
            }
        }
        if s.trust < s.max_trust && self.yomi >= s.trust_cost() {
            out.push(Choice::new(4, "Buy affordable probe trust"));
        }
        if s.trust >= 8 {
            for (id, label) in [
                (5, "Replication"),
                (6, "Explore"),
                (7, "Manufacture"),
                (8, "Fight drifters"),
                (23, "Specialize in replication"),
                (26, "Specialize in exploration"),
                (27, "Fleet growth"),
                (28, "Replenish reserves"),
                (29, "Deep survey"),
            ] {
                if (id == 8 && !s.combat) || s.control(id) != id {
                    continue;
                }
                let a = s.preset(id);
                if a != s.design {
                    out.push(Choice::new(id, label).with(preview(a)));
                }
            }
        }
        if self.earth.swarm {
            for (id, think) in [(24, 195.), (25, 100.)] {
                if self.earth.think != think {
                    out.push(Choice::new(id, "Set swarm think").with([think as f32, 0., 0., 0.]));
                }
            }
        }
        let threnody = s.named
            && s.design.iter().sum::<usize>() == s.max_trust
            && self.creativity >= s.threnody
            && self.yomi >= 0.4 * s.threnody;
        for (id, label, eligible) in [
            (
                9,
                "Elliptic Hull Polytopes",
                !s.hull && s.lost_haz >= 100. && self.ops >= 125000.,
            ),
            (
                10,
                "Combat",
                !s.combat && s.lost_combat >= 1. && self.ops >= 150000.,
            ),
            (
                11,
                "OODA Loop",
                !s.ooda
                    && s.combat
                    && s.lost_combat >= 1e7
                    && self.ops >= 175000.
                    && self.yomi >= 45000.,
            ),
            (
                12,
                "Name the battles",
                !s.named && s.lost_combat >= 1e7 && self.creativity >= 225000.,
            ),
            (
                13,
                "Monument",
                s.named
                    && !s.monument
                    && self.ops >= 250000.
                    && self.creativity >= 125000.
                    && self.unused_clips >= 5e31,
            ),
            (14, "Threnody", threnody),
            (
                15,
                "Glory",
                s.named && !s.glory && self.ops >= 200000. && self.yomi >= 30000.,
            ),
            (16, "Increase max trust", s.honor >= MAX_TRUST_COST),
            (
                17,
                "Memory release",
                s.probes < 1. && self.unused_clips < PROBE_COST && self.memory >= 10.,
            ),
            (
                18,
                "Reboot the swarm",
                !self.earth.swarm
                    && self.harvesters + self.wire_drones >= 2.
                    && self.ops >= 100000.,
            ),
            (
                19,
                "Synchronize the swarm",
                self.earth.disorganized && self.yomi >= 5000.,
            ),
            (
                20,
                "Entertain the swarm",
                self.earth.bored && self.creativity >= self.earth.entertain_cost,
            ),
        ] {
            if eligible {
                out.push(Choice::new(id, label));
            }
        }
        s.fill_row_previews(out);
    }
    pub fn space_apply(&mut self, id: usize) {
        let s = &mut self.space;
        s.interval = 500;
        match id {
            0 => {
                if s.ending > 0 {
                    let cost = if s.ending <= 8 { 1. } else { 100000. };
                    if self.processors > 0. && self.memory * 1000. >= cost {
                        s.interval =
                            (((cost - self.ops) * 10. / self.processors).ceil() as u64).max(1);
                    }
                    s.interval = s.interval.max(s.unlock_at.saturating_sub(self.ticks));
                }
            }
            1..=3 => {
                let n = [1., 10., 100.][id - 1];
                self.unused_clips -= n * PROBE_COST;
                s.probes += n;
            }
            4 => s.buy_trust(&mut self.yomi),
            5..=8 | 23 | 26..=29 => s.design = s.preset(id),
            24 => self.earth.think = 195.,
            25 => self.earth.think = 100.,
            9 => {
                self.ops -= 125000.;
                s.hull = true;
            }
            10 => {
                self.ops -= 150000.;
                s.combat = true;
            }
            11 => {
                self.ops -= 175000.;
                self.yomi -= 45000.;
                s.ooda = true;
            }
            12 => {
                self.creativity -= 225000.;
                s.named = true;
            }
            13 => {
                self.ops -= 250000.;
                self.creativity -= 125000.;
                self.unused_clips -= 5e31;
                s.monument = true;
                s.honor += 50000.;
            }
            14 => {
                self.creativity -= s.threnody;
                self.yomi -= 0.4 * s.threnody;
                s.threnody += 10000.;
                s.honor += 10000.;
            }
            15 => {
                self.ops -= 200000.;
                self.yomi -= 30000.;
                s.glory = true;
            }
            16 => {
                s.honor -= MAX_TRUST_COST;
                s.max_trust += 10;
            }
            17 => {
                self.memory -= 10.;
                self.unused_clips += 1e22;
            }
            18 => {
                self.ops -= 100000.;
                self.earth.swarm = true;
            }
            19 => {
                self.yomi -= 5000.;
                self.earth.disorganized = false;
                self.earth.disorganization = 0.;
            }
            20 => {
                self.creativity -= self.earth.entertain_cost;
                self.earth.entertain_cost += 10000.;
                self.earth.bored = false;
                self.earth.boredom = 0;
            }
            21 => s.interval = 6000,
            22 => s.interval = 30000,
            30..=37 => {
                self.ops -= 1.;
                s.ending += 1;
                s.interval = 0;
            }
            38..=44 => {
                if id < 44 {
                    self.ops -= 100000.;
                }
                match id {
                    38 => {
                        s.probes = 0.;
                        s.design = [0; 8];
                    }
                    39 => {
                        self.harvesters = 0.;
                        self.wire_drones = 0.;
                    }
                    40 => self.factories = 0.,
                    41 => self.wire += 50.,
                    42 => self.wire += 10.,
                    43 => {
                        self.processors = 0.;
                        self.wire += 20.;
                    }
                    44 => {
                        self.memory = 0.;
                        self.ops = 0.;
                        self.wire += 20.;
                    }
                    _ => unreachable!(),
                }
                s.ending += 1;
                s.interval = 0;
            }
            45 => {
                s.unlock_at = self.ticks + 5;
                s.interval = 500;
            }
            MENU.. => {
                if let Some(row) = s.row.take() {
                    s.design = s.design_at(row * MENU + id - MENU);
                } else {
                    s.row = Some(id - MENU);
                    s.interval = 0;
                }
            }
            _ => unreachable!(),
        }
        if (37..=43).contains(&id) {
            s.interval = DELAYS[id - 37];
            s.unlock_at = self.ticks + s.interval;
        }
        if id != 0 {
            s.refresh_rates();
        }
    }

    pub fn space_tick(&mut self) {
        if self.dismantling() {
            if self.space.ending == 16 && self.ticks >= self.space.unlock_at && self.wire >= 1. {
                self.space.unlock_at += 5;
                self.wire -= 1.;
                self.space.final_clips += 1;
                if self.space.final_clips == 100 {
                    self.phase = 4;
                }
            }
            return;
        }
        if self.spatial && Combat::due(self.ticks) && self.space.field.needs_frame() {
            let mut field = std::mem::take(&mut self.space.field);
            field.frame(&mut self.space, &mut self.rng);
            self.space.field = field;
        }
        if self.space.probes >= 1. {
            let d = self.space.design;
            if d[0] > 0 && d[1] > 0 && self.space.found < UNIVERSE {
                let delta = (self.space.probes.floor() * 1.75e18 * (d[0] * d[1]) as f64)
                    .min(UNIVERSE - self.space.found);
                self.space.found += delta;
                self.available_matter += delta;
            }
        }
        self.swarm_tick();
        self.matter_tick(1.);
        let s = &mut self.space;
        if self.clips >= UNIVERSE
            || (s.found >= UNIVERSE
                && self.available_matter < 1.
                && self.acquired_matter < 1.
                && self.wire < 1.)
        {
            s.ending = 1;
            self.clips = UNIVERSE;
            self.wire = 0.;
            return;
        }
        let d = s.design;
        let mut loss = s.probes * s.hazard_rate;
        if loss < 1. {
            s.partial_haz += loss;
            if s.partial_haz >= 1. {
                s.partial_haz = 0.;
                loss = 1.;
            } else {
                loss = 0.;
            }
        }
        loss = loss.min(s.probes);
        s.probes -= loss;
        s.lost_haz += loss;
        if d[4] > 0 {
            self.factories += construct(&mut self.unused_clips, s.probes * 1e-6 * d[4] as f64, 1e8);
        }
        if d[5] > 0 {
            self.harvesters +=
                construct(&mut self.unused_clips, s.probes * 2e-6 * d[5] as f64, 2e6);
        }
        if d[6] > 0 {
            self.wire_drones +=
                construct(&mut self.unused_clips, s.probes * 2e-6 * d[6] as f64, 2e6);
        }
        if d[2] > 0 && s.probes < 1e48 {
            let mut amount = s.probes * 0.00005 * d[2] as f64;
            if amount > 0. && amount < 1. {
                s.partial_spawn += amount;
                if s.partial_spawn >= 1. {
                    amount = 1.;
                    s.partial_spawn = 0.;
                }
            }
            s.probes += construct(&mut self.unused_clips, amount, PROBE_COST);
        }
        let drift = (s.probes * s.drift_rate).min(s.probes);
        s.probes -= drift;
        s.drifters += drift;
        if self.spatial {
            s.field.check(s.probes, s.drifters, s.named, &mut self.rng);
        } else if self.ticks.is_multiple_of(2000) {
            s.battle(&mut self.rng);
        }
    }
    pub fn space_reference(&self) -> usize {
        let s = &self.space;
        if s.ending > 0 || s.row.is_some() {
            return 0;
        }
        let actions = self.space_actions();
        self.space_reference_in(&actions)
    }
    pub(crate) fn space_reference_in(&self, actions: &[Choice]) -> usize {
        let s = &self.space;
        if s.ending > 0 || s.row.is_some() {
            return 0;
        }
        let mut priorities = [0usize; 28];
        let mut n = 10;
        priorities[..10].copy_from_slice(&[16, 4, 18, 19, 20, 9, 10, 11, 12, 13]);
        let mut push = |id: usize| {
            priorities[n] = id;
            n += 1;
        };
        if s.trust >= 8 {
            let plan = s.plan();
            // The spatial rule set can wipe out an unarmed formation. Keep
            // weapons in the normal build and react to approaching drifters.
            let growth = if self.spatial && s.combat {
                23
            } else {
                s.control(27)
            };
            let supply = if self.spatial && s.combat {
                5
            } else {
                s.control(28)
            };
            let explorer = s.preset(29);
            let search_rate = 1.75e18 * s.probes * (explorer[0] * explorer[1]) as f64;
            if s.found >= UNIVERSE {
                push(5);
                push(21);
            }
            if s.found + search_rate * plan.survey_window as f64 > UNIVERSE {
                push(s.control(29));
                push(0);
            }
            if self.spatial
                && s.combat
                && s.drifters > 1e6
                && s.probes > 1e5
                && s.drifters > 0.18 * s.probes
            {
                push(8);
                push(0);
            }
            if s.honor < MAX_TRUST_COST {
                push(14);
            }
            // Measure reserves in complete fleet replacements. Pulse
            // manufacturing when the remaining clips cannot sustain growth.
            let reserves = self.unused_clips / PROBE_COST / s.probes.max(1.);
            if reserves < 50. && self.available_matter > 0. && s.probes < 1e12 {
                push(25);
            } else if reserves > 100. && self.earth.swarm && s.design == s.preset(growth) {
                push(24);
            }
            if s.probes < plan.launch as f64 {
                for id in [growth, 3, 2, 1, 17] {
                    push(id);
                }
            } else if !s.hull && self.harvesters < (s.probes * 0.002).min(plan.seed_drones as f64) {
                push(7);
                push(0);
            } else if reserves < plan.reserve as f64
                || self.harvesters < 1.
                || self.wire_drones < 1.
                || self.factories < 1.
            {
                push(supply);
                push(0);
            } else if (self.spatial && s.drifters > 1e6) || s.probes > plan.approach as f64 * 1e30 {
                push(growth);
                push(0);
            } else {
                push(growth);
                push(21);
            }
        }
        priorities[..n]
            .iter()
            .copied()
            .find_map(|id| actions.iter().position(|a| a.id == id))
            .unwrap_or(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;
    #[test]
    fn presets_obey_budget_and_do_not_duplicate_original_controls() {
        for trust in 8..=40 {
            for hull in [false, true] {
                for combat in [false, true] {
                    let mut state = State::initial(1);
                    state.phase = 3;
                    state.space.trust = trust;
                    state.space.hull = hull;
                    state.space.combat = combat;
                    let actions = state.space_actions();
                    for id in 27..=29 {
                        let a = state.space.control(id);
                        assert!(actions.iter().any(|c| c.id == a));
                        if id != a {
                            assert!(!actions.iter().any(|c| c.id == id));
                        }
                        let design = state.space.preset(a);
                        assert_eq!(design.iter().sum::<usize>(), trust);
                        assert!(combat || design[7] == 0);
                    }
                }
            }
        }
    }
    #[test]
    fn menu_contains_4096_distinct_affordable_designs() {
        for combat in [false, true] {
            let mut state = State::initial(1);
            state.phase = 3;
            state.space.trust = 20;
            state.space.combat = combat;
            let mut designs = HashSet::new();
            for row in MENU..2 * MENU {
                let mut menu = state.clone();
                menu.space_apply(row);
                assert_eq!(menu.space_interval(), 0);
                assert_eq!(menu.space_actions().len(), 64);
                for option in menu.space_actions() {
                    let mut selected = menu.clone();
                    selected.space_apply(option.id);
                    let design = selected.space.design;
                    assert!(selected.space_interval() > 0);
                    assert_eq!(design.iter().sum::<usize>(), 20);
                    assert!(combat || design[7] == 0);
                    assert!(designs.insert(design));
                }
            }
            assert_eq!(designs.len(), 4096);
        }
    }
    #[test]
    fn manual_completion_requires_exactly_five_seconds_after_salvage() {
        let mut g = State::initial(0);
        g.phase = 3;
        g.ticks = 123;
        g.wire = 0.;
        g.space.ending = 1;
        g.memory = 700.;
        g.ops = 700000.;
        for id in 30..=44 {
            assert_eq!(g.space_actions()[0].id, id);
            g.space_apply(id);
            g.advance(g.space_interval(), 10000);
        }
        assert_eq!(g.ticks, 123 + DELAYS.iter().sum::<u64>());
        assert_eq!(g.wire, 100.);
        g.space_apply(45);
        g.advance(499, 10000);
        assert_eq!(g.phase, 3);
        assert_eq!(g.wire, 1.);
        g.advance(1, 10000);
        assert_eq!(g.phase, 4);
        assert_eq!(g.wire, 0.);
    }

    #[test]
    fn reference_completes_space_from_earth_resources() {
        let mut g = State::initial(0);
        g.phase = 3;
        g.clips = 6e27;
        g.unused_clips = 1e27;
        g.available_matter = 0.;
        g.wire = 0.;
        g.memory = 120.;
        g.processors = 40.;
        g.ops = 120000.;
        g.yomi = 500000.;
        g.creativity = 250000.;
        g.factory_boost = 1000.;
        g.drone_boost = 2.;
        g.earth.think = 100.;
        g.earth.power = 1.;
        g.earth.harvest_rate *= 1e5;
        g.earth.wire_rate *= 1e5;
        g.earth.factory_rate *= 1e5;
        for _ in 0..200 {
            let idx = g.space_reference();
            let a = &g.space_actions()[idx];
            g.space_apply(a.id);
            g.advance(g.space_interval(), 1_000_000);
            if g.phase == 4 {
                break;
            }
        }
        assert_eq!(g.phase, 4);
        assert_eq!(g.space.final_clips, 100);
        assert_eq!(g.wire, 0.);
        assert_eq!((g.memory, g.processors), (0., 0.));
    }
}

#[cfg(test)]
mod evolution {
    use super::*;
    use crate::Paperclips;
    use aa_sim::{Game, Rng, spec};

    const BASELINE: Plan = Plan {
        early_guard: 6,
        late_guard: 4,
        arms: 1,
        survey_guard: 4,
        supply_guard: 4,
        supply_arms: 2,
        reserve: 100,
        launch: 4500,
        seed_drones: 250,
        survey_window: 1450,
        approach: 5,
    };

    impl Plan {
        fn mutate(mut self, rng: &mut Rng) -> Self {
            let old = self;
            while self == old {
                for _ in 0..1 + rng.below(3) {
                    match rng.below(11) {
                        0 => self.early_guard = 4 + rng.below(4) as usize,
                        1 => self.late_guard = 3 + rng.below(4) as usize,
                        2 => self.arms = rng.below(4) as usize,
                        3 => self.survey_guard = 2 + rng.below(5) as usize,
                        4 => self.supply_guard = 3 + rng.below(5) as usize,
                        5 => self.supply_arms = rng.below(4) as usize,
                        6 => self.reserve = 10 * (1 + rng.below(20) as usize),
                        7 => self.launch = 250 * (1 + rng.below(32) as usize),
                        8 => self.seed_drones = 50 * rng.below(20) as usize,
                        9 => self.survey_window = 500 + 50 * rng.below(31) as usize,
                        _ => self.approach = 1 + rng.below(40) as usize,
                    }
                }
            }
            self
        }

        fn score(self, starts: &[Paperclips]) -> u64 {
            starts
                .iter()
                .map(|start| {
                    let mut game = start.clone();
                    game.state.space.plan = self;
                    game.refresh();
                    let begin = game.state.ticks;
                    while let Some(i) = game.reference_action() {
                        game.step(i);
                        if game.state.ticks - begin > 500000 {
                            return game.deadline;
                        }
                    }
                    if game.completed() {
                        game.state.ticks - begin
                    } else {
                        game.deadline
                    }
                })
                .sum()
        }
    }

    #[test]
    #[ignore = "reproducible validation search over space-phase presets"]
    fn evolve_probes() {
        let mut rng = Rng::new(716);
        let settings = spec::<Paperclips>()
            .parse_settings(r#"{"finish":"exploration","combat":"aggregate"}"#)
            .unwrap();
        // Every candidate starts from the same Earth snapshots, including
        // RNG states. Keep validation seeds 16..128 out of selection.
        let start = |seed| {
            let mut game = Paperclips::new(seed, &settings);
            while game.state.phase < 3 {
                game.step(game.reference_action().expect("did not reach space"));
            }
            game
        };
        let starts: Vec<_> = (0..16).map(start).collect();
        let seconds = |ticks: u64| ticks as f64 / (100 * starts.len()) as f64;
        let mut elite = vec![(BASELINE.score(&starts), BASELINE)];
        eprintln!("baseline {:.2}s", seconds(elite[0].0));
        for generation in 1..=16 {
            let mut children = Vec::new();
            while children.len() < 12 {
                let parent = elite[rng.below(elite.len() as u32) as usize].1;
                let child = parent.mutate(&mut rng);
                if !children.contains(&child) && !elite.iter().any(|&(_, p)| p == child) {
                    children.push(child);
                }
            }
            let scored = std::thread::scope(|scope| {
                let starts = &starts;
                children
                    .into_iter()
                    .map(|p| scope.spawn(move || (p.score(starts), p)))
                    .collect::<Vec<_>>()
                    .into_iter()
                    .map(|job| job.join().unwrap())
                    .collect::<Vec<_>>()
            });
            elite.extend(scored);
            elite.sort_by_key(|x| x.0);
            elite.truncate(4);
            eprintln!("{generation} {:.2}s {:?}", seconds(elite[0].0), elite[0].1);
        }
        let unseen: Vec<_> = (16..128).map(start).collect();
        for (label, plan) in [
            ("baseline", BASELINE),
            ("winner", elite[0].1),
            ("deployed", PLAN),
        ] {
            eprintln!(
                "{label} mean on 16..128: {:.2}s",
                plan.score(&unseen) as f64 / (100 * unseen.len()) as f64
            );
        }
    }
}
