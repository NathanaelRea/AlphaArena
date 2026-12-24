//! Terrestrial manufacturing. Tick order and units follow the supplied 10 ms
//! loop in main_xAo-.js. Bulk orders repeat the construction buttons atomically.
use super::{Choice, State};
use std::cell::RefCell;

#[derive(Clone)]
pub struct Earth {
    pub farms: f64,
    pub batteries: f64,
    pub stored: f64,
    pub power: f64,
    pub harvest_rate: f64,
    pub wire_rate: f64,
    pub factory_rate: f64,
    pub swarm: bool,
    pub think: f64,
    pub gift_bits: f64,
    pub boredom: u32,
    pub disorganization: f64,
    pub bored: bool,
    pub disorganized: bool,
    pub entertain_cost: f64,
    projects: u32,
    // A project stays in the browser’s activeProjects list after a reboot.
    unlocked: u32,
    bills: [f64; 5],
    cached_drones: f64,
    cached_drones_ln: f64,
}

impl Default for Earth {
    fn default() -> Self {
        Self {
            farms: 0.,
            batteries: 0.,
            stored: 0.,
            power: 0.,
            harvest_rate: 26_180_337.,
            wire_rate: 16_180_339.,
            factory_rate: 1e9,
            swarm: false,
            think: 0.,
            gift_bits: 0.,
            boredom: 0,
            disorganization: 0.,
            bored: false,
            disorganized: false,
            entertain_cost: 10_000.,
            projects: 0,
            unlocked: 0,
            bills: [0.; 5],
            cached_drones: 0.,
            cached_drones_ln: 0.,
        }
    }
}

const CONJECTURE: usize = 40;
const TUBULE: usize = 41;
const GRID: usize = 42;
const NANO: usize = 43;
const HARVEST: usize = 44;
const WIRE: usize = 45;
const FACTORY: usize = 46;
const MOMENTUM: usize = 47;
const SWARM: usize = 48;
const AVOID: usize = 49;
const ALIGN: usize = 50;
const COHERE: usize = 51;
const UPGRADE: usize = 52;
const HYPERSPEED: usize = 53;
const SUPPLY: usize = 54;
const LAUNCH: usize = 55;
const SYNC: usize = 56;
const ENTERTAIN: usize = 57;
const SLIDER: usize = 58;
const THINK: [f64; 5] = [0., 50., 100., 175., 200.];

const FARM: usize = 0;
const BATTERY: usize = 1;
const HARVESTER: usize = 2;
const WIRER: usize = 3;
const PLANT: usize = 4;
const BUILD: usize = 63;
const ORDERS: [&[usize]; 5] = [
    &[1, 10, 100, 1000],
    &[1, 10, 100, 1000],
    &[1, 10, 100, 1000, 10000],
    &[1, 10, 100, 1000, 10000],
    &[1, 10],
];
const NAMES: [&str; 5] = [
    "Solar farm",
    "Battery tower",
    "Harvester drone",
    "Wire drone",
    "Clip factory",
];
const REBOOT: usize = 83;
const REFUNDS: [&str; 5] = [
    "Reboot farms",
    "Reboot batteries",
    "Reboot harvesters",
    "Reboot wire drones",
    "Reboot factories",
];

impl Earth {
    pub(super) fn momentum_active(&self) -> bool {
        self.has(MOMENTUM)
    }
    fn has(&self, id: usize) -> bool {
        self.projects & (1 << (id - CONJECTURE)) != 0
    }
}

// Repeated x1000 purchases use differences of running sums of the same JS unit
// prices. Threads lazily build only the levels they visit. Both drone types
// share a price curve. The inaugural farm and battery have special prices.
thread_local! {
    static COSTS: RefCell<[Vec<f64>;5]> = RefCell::new(std::array::from_fn(|_|vec![0.]));
}
fn price(kind: usize, level: usize, count: usize) -> f64 {
    let curve = if kind == WIRER { HARVESTER } else { kind };
    COSTS.with_borrow_mut(|costs| {
        let c = &mut costs[curve];
        while c.len() <= level + count {
            let n = c.len();
            let unit = match curve {
                FARM if n == 1 => 1e7,
                FARM => (n as f64).powf(2.78) * 1e8,
                BATTERY if n == 1 => 1e6,
                BATTERY => (n as f64).powf(2.54) * 1e7,
                HARVESTER => (n as f64).powf(2.25) * 1e6,
                PLANT if n == 1 => 1e8,
                PLANT => {
                    (c[n - 1] - c[n - 2])
                        * match n - 1 {
                            1..=7 => (12 - n) as f64,
                            8..=12 => 2.,
                            13..=19 => 1.5,
                            20..=38 => 1.25,
                            39..=78 => 1.15,
                            _ => 1.10,
                        }
                }
                _ => unreachable!(),
            };
            c.push(c[n - 1] + unit);
        }
        c[level + count] - c[level]
    })
}

impl State {
    pub fn earth_features(&self) -> [f32; 8] {
        let e = &self.earth;
        [
            e.farms,
            e.batteries,
            e.stored,
            e.power,
            e.think,
            e.gift_bits,
            e.projects as f64,
            price(PLANT, self.factories as usize, 1),
        ]
        .map(|x| x as f32)
    }
    pub fn earth_is_order(id: usize) -> bool {
        matches!(id, CONJECTURE..=LAUNCH | BUILD..REBOOT)
    }

    /// Current grid, production and swarm indicators. Capacity is measured
    /// before inventory limits, so outages and bottlenecks remain observable.
    pub fn earth_context(&self) -> [f32; 12] {
        let e = &self.earth;
        let drones = (self.harvesters + self.wire_drones).floor();
        let gap = |levels: f64, thresholds: &[f64]| {
            thresholds
                .iter()
                .find(|&&n| n > levels)
                .map_or(0., |&n| n - levels)
        };
        let [harvest, wire, clips] = self.throughput(e.power);
        [
            e.farms * 50.,
            drones + self.factories * 200.,
            e.batteries * 10_000.,
            f64::from(e.has(MOMENTUM)),
            harvest * 100.,
            wire * 100.,
            clips * 100.,
            self.bits_per_tick(drones) * 100.,
            if e.bored { 30000. } else { e.boredom as f64 },
            if e.disorganized {
                100.
            } else {
                e.disorganization
            },
            gap(drones, &[200., 500., 5000., 50000.]),
            gap(self.factories, &[10., 20., 50.]),
        ]
        .map(|x| x as f32)
    }

    fn levels(&self) -> [f64; 5] {
        [
            self.earth.farms,
            self.earth.batteries,
            self.harvesters,
            self.wire_drones,
            self.factories,
        ]
    }
    fn level_mut(&mut self, k: usize) -> &mut f64 {
        match k {
            FARM => &mut self.earth.farms,
            BATTERY => &mut self.earth.batteries,
            HARVESTER => &mut self.harvesters,
            WIRER => &mut self.wire_drones,
            PLANT => &mut self.factories,
            _ => unreachable!(),
        }
    }
    // Expenses in clips, operations, yomi and creativity.
    fn research(&self) -> [(usize, &'static str, bool, [f64; 4]); 18] {
        let e = &self.earth;
        let drones = self.harvesters + self.wire_drones;
        [
            (
                CONJECTURE,
                "Tóth Sausage Conjecture",
                !self.human.has(17),
                [0., 0., 0., 200.],
            ),
            (
                TUBULE,
                "Tóth Tubule Enfolding",
                self.human.has(17) || e.has(CONJECTURE),
                [0., 45000., 0., 0.],
            ),
            (GRID, "Power Grid", e.has(TUBULE), [0., 40000., 0., 0.]),
            (
                NANO,
                "Nanoscale Wire Production",
                e.has(GRID),
                [0., 35000., 0., 0.],
            ),
            (
                HARVEST,
                "Harvester Drones",
                e.has(NANO),
                [0., 25000., 0., 0.],
            ),
            (WIRE, "Wire Drones", e.has(NANO), [0., 25000., 0., 0.]),
            (
                FACTORY,
                "Clip Factories",
                e.has(HARVEST) && e.has(WIRE),
                [0., 35000., 0., 0.],
            ),
            (MOMENTUM, "Momentum", e.farms >= 30., [0., 0., 0., 20000.]),
            (
                SWARM,
                "Swarm Computing",
                drones >= 200.,
                [0., 0., 36000., 0.],
            ),
            (
                AVOID,
                "Collision Avoidance",
                drones >= 500.,
                [0., 80000., 0., 0.],
            ),
            (ALIGN, "Alignment", drones >= 5000., [0., 100000., 0., 0.]),
            (
                COHERE,
                "Adversarial Cohesion",
                drones >= 50000.,
                [0., 0., 50000., 0.],
            ),
            (
                UPGRADE,
                "Upgraded Factories",
                self.factories >= 10.,
                [0., 80000., 0., 0.],
            ),
            (
                HYPERSPEED,
                "Hyperspeed Factories",
                self.factories >= 20.,
                [0., 85000., 0., 0.],
            ),
            (
                SUPPLY,
                "Self-correcting Supply Chain",
                self.factories >= 50.,
                [1e21, 0., 0., 0.],
            ),
            (
                LAUNCH,
                "Space Exploration",
                self.available_matter == 0. && e.stored >= 1e7,
                [5e27, 120000., 0., 0.],
            ),
            (
                SYNC,
                "Synchronize swarm",
                e.disorganized && e.swarm,
                [0., 0., 5000., 0.],
            ),
            (
                ENTERTAIN,
                "Entertain swarm",
                e.bored && e.swarm,
                [0., 0., 0., e.entertain_cost],
            ),
        ]
    }

    pub fn earth_actions(&self) -> Vec<Choice> {
        let mut actions = Vec::with_capacity(48);
        self.fill_earth_actions(&mut actions);
        actions
    }

    pub(crate) fn fill_earth_actions(&self, actions: &mut Vec<Choice>) {
        actions.clear();
        let e = &self.earth;
        actions.push(Choice::new(0, "Wait"));
        for (id, label, ready, cost) in self.research() {
            if (ready || e.unlocked & (1 << (id - CONJECTURE)) != 0)
                && !e.has(id)
                && self.unused_clips >= cost[0]
                && self.ops >= cost[1]
                && self.yomi >= cost[2]
                && self.creativity >= cost[3]
            {
                actions.push(Choice::new(id, label).with(cost.map(|x| x as f32)));
            }
        }
        if e.swarm {
            for (idx, &think) in THINK.iter().enumerate() {
                if e.think != think {
                    actions.push(Choice::new(SLIDER + idx, "Set swarm thinking").with([
                        0.,
                        0.,
                        0.,
                        think as f32,
                    ]));
                }
            }
        }
        let levels = self.levels();
        let mut id = BUILD;
        for (kind, &gate) in [GRID, GRID, HARVEST, WIRE, FACTORY].iter().enumerate() {
            if e.has(gate) {
                for (i, &count) in ORDERS[kind].iter().enumerate() {
                    let cost = price(kind, levels[kind] as usize, count);
                    if cost > self.unused_clips {
                        break;
                    }
                    actions.push(Choice::new(id + i, NAMES[kind]).with([
                        cost as f32,
                        count as f32,
                        0.,
                        0.,
                    ]));
                }
                if levels[kind] > 0. {
                    actions.push(Choice::new(REBOOT + kind, REFUNDS[kind]).with([
                        -(e.bills[kind] as f32),
                        0.,
                        0.,
                        0.,
                    ]));
                }
            }
            id += ORDERS[kind].len();
        }
    }

    fn recycle(&mut self, k: usize) {
        self.unused_clips += self.earth.bills[k];
        self.earth.bills[k] = 0.;
        *self.level_mut(k) = 0.;
        if k == BATTERY {
            self.earth.stored = 0.;
        }
    }

    pub fn earth_apply(&mut self, id: usize) {
        match id {
            0 => {}
            CONJECTURE..=ENTERTAIN => {
                let (_, _, _, [clips, ops, yomi, creativity]) = self.research()[id - CONJECTURE];
                self.unused_clips -= clips;
                self.ops -= ops;
                self.yomi -= yomi;
                self.creativity -= creativity;
                let e = &mut self.earth;
                if id <= LAUNCH {
                    e.projects |= 1 << (id - CONJECTURE);
                }
                match id {
                    SWARM => e.swarm = true,
                    AVOID | ALIGN => {
                        let factor = if id == AVOID { 100. } else { 1000. };
                        e.harvest_rate *= factor;
                        e.wire_rate *= factor;
                    }
                    COHERE => self.drone_boost = 2.,
                    UPGRADE => e.factory_rate *= 100.,
                    HYPERSPEED => e.factory_rate *= 1000.,
                    SUPPLY => self.factory_boost = 1000.,
                    SYNC => {
                        e.disorganized = false;
                        e.disorganization = 0.;
                    }
                    ENTERTAIN => {
                        e.bored = false;
                        e.boredom = 0;
                        e.entertain_cost += 10000.;
                    }
                    LAUNCH => {
                        for kind in 0..5 {
                            self.recycle(kind);
                        }
                        self.earth.farms = 1.;
                        self.earth.power = 1.;
                        self.earth.boredom = 0;
                        self.earth.swarm = false;
                        self.earth.think = 100.;
                        self.phase = 3;
                    }
                    _ => {}
                }
            }
            SLIDER..BUILD => self.earth.think = THINK[id - SLIDER],
            BUILD..REBOOT => {
                let (k, n) = order(id);
                let cost = price(k, self.levels()[k] as usize, n);
                self.unused_clips -= cost;
                self.earth.bills[k] += cost;
                *self.level_mut(k) += n as f64;
            }
            _ => {
                for (project, _, ready, _) in self.research() {
                    if (MOMENTUM..=SUPPLY).contains(&project) && ready {
                        self.earth.unlocked |= 1 << (project - CONJECTURE);
                    }
                }
                self.recycle(id - REBOOT);
            }
        }
    }

    pub fn earth_tick(&mut self) {
        let e = &mut self.earth;
        let production = e.farms * 0.5;
        let demand = (self.harvesters + self.wire_drones) * 0.01 + self.factories * 2.;
        let net = production - demand;
        if e.stored + net >= 0. {
            e.stored = (e.stored + net).min(10000. * e.batteries);
            e.power = e.power.max(1.);
            if e.has(MOMENTUM) {
                e.power += 0.0005;
            }
        } else {
            // Use all remaining charge before reverting to solar-only power.
            e.power = (production + e.stored) / demand;
            e.stored = 0.;
        }
        self.swarm_tick();
        self.matter_tick(self.earth.power);
    }

    pub fn swarm_tick(&mut self) {
        let e = &mut self.earth;
        let drones = (self.harvesters + self.wire_drones).floor();
        if self.available_matter == 0. && drones >= 1. {
            e.boredom += 1;
            if e.boredom >= 30000 {
                e.bored = true;
                e.boredom = 0;
            }
        } else if self.available_matter > 0. {
            e.boredom = e.boredom.saturating_sub(1);
        }
        if self.harvesters == self.wire_drones {
            if e.disorganization > 1. {
                e.disorganization -= 0.01;
            }
        } else {
            let ratio = (self.harvesters.max(self.wire_drones) + 1.)
                / (self.harvesters.min(self.wire_drones) + 1.);
            if ratio < 1.5 && e.disorganization > 1. {
                e.disorganization -= 0.01;
            } else if ratio > 1.5 {
                e.disorganization += (ratio / 10000.).min(0.01);
                if e.disorganization >= 100. {
                    e.disorganized = true;
                }
            }
        }
        // updateSwarm settles a completed gift even when the new slider
        // position or power level stops research on this tick.
        if e.gift_bits >= 125000. {
            self.gifts += (drones.max(1.).log10() * e.think / 100.).round().max(1.);
            e.gift_bits = 0.;
        }
        if e.swarm && e.power > 0. && !e.bored && !e.disorganized && drones >= 2. && e.think > 0. {
            if drones != e.cached_drones {
                e.cached_drones = drones;
                e.cached_drones_ln = drones.ln();
            }
            e.gift_bits += e.cached_drones_ln * e.think / 100.;
        }
    }

    fn bits_per_tick(&self, drones: f64) -> f64 {
        let e = &self.earth;
        if !e.swarm || e.power <= 0. || e.bored || e.disorganized || drones < 2. || e.think <= 0. {
            return 0.;
        }
        drones.ln() * e.think / 100.
    }

    fn throughput(&self, power: f64) -> [f64; 3] {
        let e = &self.earth;
        let work = power * (200. - e.think) / 100.;
        let drone_rate = |level: f64| {
            if self.drone_boost > 1. {
                self.drone_boost * level.floor().powi(2)
            } else {
                level.floor()
            }
        };
        let boost = if self.factory_boost > 1. {
            self.factory_boost * self.factories
        } else {
            1.
        };
        [
            work * drone_rate(self.harvesters) * e.harvest_rate,
            work * drone_rate(self.wire_drones) * e.wire_rate,
            power * boost * self.factories.floor() * e.factory_rate,
        ]
    }

    pub fn matter_tick(&mut self, power: f64) {
        let e = &self.earth;
        let work = power * (200. - e.think) / 100.;
        let boost_drones = self.drone_boost > 1.;
        if self.available_matter > 0. {
            let level = self.harvesters.floor();
            let rate = if boost_drones {
                self.drone_boost * level.powi(2)
            } else {
                level
            };
            let harvested = (work * rate * e.harvest_rate).min(self.available_matter);
            self.available_matter -= harvested;
            self.acquired_matter += harvested;
        }
        if self.acquired_matter > 0. {
            let level = self.wire_drones.floor();
            let rate = if boost_drones {
                self.drone_boost * level.powi(2)
            } else {
                level
            };
            let processed = (work * rate * e.wire_rate).min(self.acquired_matter);
            self.acquired_matter -= processed;
            self.wire += processed;
        }
        if self.wire >= 1. {
            let boost = if self.factory_boost > 1. {
                self.factory_boost * self.factories
            } else {
                1.
            };
            let manufacture = power * boost * self.factories.floor() * e.factory_rate;
            let made = manufacture.min(self.wire);
            self.wire -= made;
            self.clips += made;
            self.unused_clips += made;
        }
    }

    pub fn earth_interval(id: usize) -> u64 {
        if id == 0 { 500 } else { 50 }
    }

    pub fn earth_reference(&self) -> usize {
        let actions = self.earth_actions();
        self.earth_policy_in(&actions, 1.2, 67., 1_000_000.)
    }

    pub(crate) fn earth_reference_in(&self, actions: &[Choice]) -> usize {
        self.earth_policy_in(actions, 1.2, 67., 1_000_000.)
    }

    #[cfg(test)]
    fn earth_policy(&self, reserve: f64, supply_goal: f64, swarm_goal: f64) -> usize {
        let actions = self.earth_actions();
        self.earth_policy_in(&actions, reserve, supply_goal, swarm_goal)
    }

    fn earth_policy_in(
        &self,
        actions: &[Choice],
        reserve: f64,
        supply_goal: f64,
        swarm_goal: f64,
    ) -> usize {
        let e = &self.earth;
        let select = |id| actions.iter().position(|a| a.id == id);
        // Take upgrades as their resource thresholds are crossed.
        for id in [
            LAUNCH, CONJECTURE, TUBULE, GRID, NANO, HARVEST, WIRE, FACTORY, MOMENTUM, SWARM,
            UPGRADE, AVOID, HYPERSPEED, ALIGN, COHERE, SUPPLY, SYNC, ENTERTAIN,
        ] {
            if let Some(i) = select(id) {
                return i;
            }
        }
        let drones = self.harvesters + self.wire_drones;
        // Rebooting refunds the full bill. Leave enough to rebuild after
        // Supply Chain and to launch the first probes after exploration.
        let liquid = self.unused_clips + e.bills[PLANT];
        let fund_supply = !e.has(SUPPLY) && self.factories >= 50. && liquid >= 1.001e21;
        let fund_launch = self.available_matter == 0.
            && e.stored >= 1e7
            && self.memory >= 120.
            && liquid >= 5.01e27;
        if fund_supply || fund_launch {
            return select(REBOOT + PLANT).unwrap_or(0);
        }
        if e.swarm {
            // Feed the starter factories while power is scarce. The size of
            // each gift is determined at delivery. Use the full swarm near a
            // gift or while waiting for flocking research. Quantum overflow
            // can pay for an upgrade before memory reaches its nominal cost.
            // Keep some matter in reserve while factories fill the launch
            // budget. Exhausting it 300 s early would bore the swarm.
            let stockpiling = e.has(SUPPLY) && liquid < 3e27;
            let slider = if e.gift_bits >= 100_000.
                || (drones >= 5000. && self.memory < 100. && !e.has(ALIGN))
                || (drones >= 500. && self.memory < 80. && !e.has(AVOID))
                || (self.available_matter == 0. && self.acquired_matter == 0.)
                || (stockpiling && self.wire >= 1e26)
            {
                4
            } else if e.farms < 30. {
                0
            } else if (500.0..5000.0).contains(&drones) || (stockpiling && drones > 300_000.) {
                3
            } else if drones >= 5000. && !e.has(SUPPLY) {
                1
            } else {
                2
            };
            if let Some(i) = select(SLIDER + slider) {
                return i;
            }
        }
        let levels = self.levels();
        let build = |kind: usize, quantity: f64| {
            actions.iter().rposition(|a| {
                if !(BUILD..REBOOT).contains(&a.id) {
                    return false;
                }
                let (k, n) = order(a.id);
                k == kind && n as f64 <= quantity
            })
        };
        for k in [FARM, HARVESTER, WIRER, PLANT] {
            if levels[k] == 0. {
                return build(k, 1.).unwrap_or(0);
            }
        }
        let demand = (self.factories * 200. + drones) / 50.;
        let (first, second) = if self.harvesters * 1.1 <= self.wire_drones {
            (HARVESTER, WIRER)
        } else {
            (WIRER, HARVESTER)
        };
        if drones < 200. {
            // A small grid and two factories can fund the first swarm.
            // Save for paired lots of 100 instead of pushing up prices with
            // many incremental orders before unlocking distributed research.
            let smaller = if self.harvesters < self.wire_drones {
                HARVESTER
            } else {
                WIRER
            };
            if let Some(i) = build(smaller, 100.).filter(|&i| order(actions[i].id).1 == 100) {
                return i;
            }
            if drones >= 30.
                && self.factories < 2.
                && let Some(i) = build(PLANT, 1.)
            {
                return i;
            }
            if e.farms < demand
                && let Some(i) = build(FARM, 10.)
            {
                return i;
            }
            if drones >= 120. {
                return 0;
            }
            if let Some(i) = build(first, 10.) {
                return i;
            }
        }
        // Sustain Momentum through the next bulk order. Charge at least
        // 1,000 towers alongside production to meet the launch requirement.
        let desired_farms = (demand * reserve).max(30.);
        let farm_lot = if e.farms < 40. {
            1
        } else if e.farms < 300. {
            10
        } else {
            100
        };
        if e.farms < desired_farms
            && let Some(i) = build(FARM, if e.farms < 100. { 100. } else { 1000. })
                .filter(|&i| order(actions[i].id).1 >= farm_lot)
        {
            if e.farms >= demand
                && self.factories < 3.
                && let Some(j) = build(PLANT, 1.)
            {
                return j;
            }
            return i;
        }
        if self.factories >= 20.
            && drones >= 5000.
            && e.batteries < 1000.
            && let Some(i) = build(BATTERY, 1000.).filter(|&i| order(actions[i].id).1 == 1000)
        {
            return i;
        }
        // Grow beyond the 50-factory trigger to fund Supply Chain with a
        // reboot. The last factories are capital for the launch itself.
        let goal = if drones < 500. {
            10.
        } else if drones < 5000. {
            20.
        } else if drones < 50000. || !e.has(SUPPLY) {
            supply_goal
        } else {
            230.
        };
        if e.farms < desired_farms && drones < 500. && e.farms < 40. {
            return 0;
        }
        if let Some(i) = build(PLANT, goal - self.factories) {
            return i;
        }
        if (drones >= 500. && self.factories < 10.)
            || (drones >= 5000. && self.factories < 20.)
            || drones >= if e.has(SUPPLY) { swarm_goal } else { 65000. }
        {
            return 0;
        }
        // Save for larger batches as prices climb. One-unit purchases
        // otherwise consume hundreds of decisions without reaching a tier.
        let lot = if drones < 500. {
            10
        } else if drones < 5000. {
            100
        } else if drones < 50000. {
            1000
        } else {
            10000
        };
        for (kind, other) in [(first, second), (second, first)] {
            let cap =
                (levels[other] * 2.)
                    .max(11.)
                    .min(if e.has(COHERE) { 1000000. } else { 30000. });
            if let Some(i) =
                build(kind, cap - levels[kind]).filter(|&i| order(actions[i].id).1 >= lot)
            {
                return i;
            }
        }
        0
    }
}

fn order(id: usize) -> (usize, usize) {
    let mut index = id - BUILD;
    for (kind, counts) in ORDERS.iter().enumerate() {
        if index < counts.len() {
            return (kind, counts[index]);
        }
        index -= counts.len();
    }
    unreachable!()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn start() -> State {
        let mut s = State::initial(1);
        s.phase = 2;
        s.processors = 30.;
        s.memory = 70.;
        s.ops = 70_000.;
        s.creativity = 50_000.;
        s.yomi = 100_000.;
        s.unused_clips = 112e6;
        s.clips = s.unused_clips;
        s
    }

    fn has(s: &State, id: usize) -> bool {
        s.earth_actions().iter().any(|choice| choice.id == id)
    }

    #[test]
    fn construction_and_dismantling_match_source_bills() {
        assert_eq!(price(FARM, 0, 1), 1e7);
        assert_eq!(price(BATTERY, 0, 1), 1e6);
        assert_eq!(price(PLANT, 0, 2), 1.1e9);
        assert_eq!(price(PLANT, 10, 1), 4.8384e14);
        let bill: f64 = (1..=100).map(|n| (n as f64).powf(2.25) * 1e6).sum();
        assert_eq!(price(HARVESTER, 0, 100), bill);
        assert_eq!(price(WIRER, 0, 100), bill);
        let mut s = start();
        assert!(!has(&s, BUILD));
        s.earth_apply(CONJECTURE);
        s.earth_apply(TUBULE);
        assert!(!has(&s, GRID));
        s.ops = 40_000.;
        s.earth_apply(GRID);
        assert!(has(&s, BUILD));
        let before = s.unused_clips;
        s.earth_apply(BUILD);
        assert_eq!(s.unused_clips, before - 1e7);
        s.earth_apply(REBOOT);
        assert_eq!(s.earth.farms, 0.);
        assert_eq!(s.unused_clips, before);
        assert!(!has(&s, REBOOT));
    }

    #[test]
    fn charge_and_material_pipeline_are_conservative() {
        let mut s = start();
        s.earth.farms = 1.;
        s.earth.batteries = 1.;
        s.earth_tick();
        assert_eq!(s.earth.stored, 0.5);
        s.factories = 1.;
        s.wire = 1e10;
        s.earth_tick();
        assert_eq!(s.earth.stored, 0.);
        assert_eq!(s.earth.power, 0.5);
        assert_eq!(s.wire, 9.5e9);
        s.wire = 0.;
        s.available_matter = 1e9;
        s.harvesters = 1.;
        s.wire_drones = 1.;
        let before = s.clips;
        s.matter_tick(1.);
        assert_eq!(s.clips - before, 2. * 16_180_339.);
        assert_eq!(
            s.clips - before + s.acquired_matter + s.wire + s.available_matter,
            1e9
        );
    }

    #[test]
    fn context_exposes_capacity_and_thresholds() {
        let mut s = start();
        s.earth.farms = 10.;
        s.harvesters = 10.;
        s.wire_drones = 20.;
        s.factories = 2.;
        s.earth_tick();
        let obs = s.earth_context();
        assert_eq!(&obs[..4], &[500., 430., 0., 0.]);
        assert_eq!(obs[6], 2e11);
        assert_eq!(&obs[10..], &[170., 8.]);
        for id in [0, SYNC, ENTERTAIN, SLIDER, REBOOT] {
            assert!(!State::earth_is_order(id));
        }
        for id in [TUBULE, LAUNCH, BUILD, REBOOT - 1] {
            assert!(State::earth_is_order(id));
        }
    }

    #[test]
    fn thinking_pauses_work_and_earns_gifts() {
        let mut s = start();
        s.harvesters = 500.;
        s.wire_drones = 500.;
        s.earth.power = 1.;
        s.earth_apply(SWARM);
        s.earth_apply(SLIDER + 4);
        s.matter_tick(1.);
        assert_eq!(s.acquired_matter, 0.);
        s.earth.gift_bits = 124999.;
        s.swarm_tick();
        s.swarm_tick();
        assert_eq!(s.gifts, 6.);
        s.earth.disorganized = true;
        let bits = s.earth.gift_bits;
        s.swarm_tick();
        assert_eq!(s.earth.gift_bits, bits);
        s.earth_apply(SYNC);
        assert!(!s.earth.disorganized);
        s.earth.gift_bits = 125_000.;
        s.earth_apply(SLIDER);
        s.swarm_tick();
        assert_eq!(s.gifts, 7.);
        assert_eq!(s.earth.gift_bits, 0.);
    }

    #[test]
    fn unlocked_supply_chain_survives_factory_reboot() {
        let mut s = start();
        s.factories = 50.;
        s.earth.bills[PLANT] = 1.01e21;
        s.earth.projects |= 1 << (FACTORY - CONJECTURE);
        assert!(!has(&s, SUPPLY));
        assert!(has(&s, REBOOT + PLANT));
        s.earth_apply(REBOOT + PLANT);
        assert!(has(&s, SUPPLY));
        s.earth_apply(SUPPLY);
        assert!(!has(&s, SUPPLY));
        assert_eq!(s.factory_boost, 1000.);
    }

    // cargo test --release -p aa-paperclips search_earth -- --ignored --nocapture
    #[test]
    #[ignore = "policy search over the first 16 validation seeds"]
    fn search_earth() {
        use crate::Paperclips;
        use aa_sim::Game;
        let settings = aa_sim::spec::<Paperclips>().parse_settings("{}").unwrap();
        let starts: Vec<_> = (0..16)
            .map(|seed| {
                let mut g = Paperclips::new(seed, &settings);
                while g.state.phase == 1 {
                    g.step(g.reference_action().unwrap());
                }
                g
            })
            .collect();
        for reserve in [1.2, 1.25] {
            for factories in [55., 67.] {
                for drones in [200_000., 600_000., 1_000_000.] {
                    let mut total = 0.;
                    let mut earth = 0.;
                    for mut g in starts.iter().cloned() {
                        let t = g.state.ticks;
                        while g.state.phase == 2 && !g.is_over() {
                            g.step(g.state.earth_policy(reserve, factories, drones));
                        }
                        earth += (g.state.ticks - t) as f64;
                        while let Some(a) = g.reference_action() {
                            g.step(a);
                        }
                        total += g.state.ticks as f64;
                    }
                    let divisor = 100. * starts.len() as f64;
                    println!(
                        "grid={reserve} factories={factories} drones={drones} Earth={:.2}s total={:.2}s",
                        earth / divisor,
                        total / divisor
                    );
                }
            }
        }
    }

    #[test]
    fn reference_converts_earth_and_carries_upgrades_into_space() {
        let mut s = start();
        for _ in 0..1200 {
            let actions = s.earth_actions();
            let id = actions[s.earth_reference()].id;
            s.earth_apply(id);
            if s.phase == 3 {
                break;
            }
            for _ in 0..State::earth_interval(id) {
                s.ticks += 1;
                s.compute_tick();
                s.earth_tick();
            }
            s.allocate();
        }
        assert_eq!(s.phase, 3);
        assert_eq!(s.available_matter, 0.);
        assert_eq!(s.levels(), [1., 0., 0., 0., 0.]);
        assert_eq!(s.earth.factory_rate, 1e14);
        assert_eq!(s.factory_boost, 1000.);
        assert_eq!(s.drone_boost, 2.);
        assert!(s.memory >= 120.);
        assert!(s.unused_clips >= 1e17);
    }
}
