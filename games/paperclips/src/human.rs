//! Human economy. Ported from the supplied globals, main and projects scripts.
//! One tick is 10 ms. Keep the 100 ms sales and wire and 2.5 s stock clocks separate.
use super::{Choice, State};
use aa_sim::Rng;

// IDs below 80 follow the source project numbers. 71 denotes project 10b.
pub(super) const FOAM: usize = 71;
const MANUAL: usize = 80;
const WIRE: usize = 81;
const AUTO: usize = 82;
const MEGA: usize = 83;
const ADS: usize = 84;
const REPRICE: usize = 85;
const RAISE: usize = 86;
const LOWER: usize = 87;
const DEPOSIT: usize = 88;
const WITHDRAW: usize = 89;
const UPGRADE: usize = 90;
const LOW: usize = 91;
const MEDIUM: usize = 92;
const HIGH: usize = 93;
const WIRE_BUNDLE: usize = 94;
const AUTO_BUNDLE: usize = 95;
const MEGA_BUNDLE: usize = 96;
const TOGGLE: usize = 97;
const LONG_WAIT: usize = 98;
const HOLD: usize = 99;

// Project number, label, operations, creativity, yomi, trust change.
// Prices in dollars are handled separately because goodwill escalates.
const PROJECTS: &[(usize, &str, u32, u32, u32, i32)] = &[
    (1, "Improved AutoClippers", 750, 0, 0, 0),
    (2, "Beg for More Wire", 0, 0, 0, -1),
    (3, "Creativity", 1000, 0, 0, 0),
    (4, "Even Better AutoClippers", 2500, 0, 0, 0),
    (5, "Optimized AutoClippers", 5000, 0, 0, 0),
    (6, "Limerick", 0, 10, 0, 1),
    (7, "Improved Wire Extrusion", 1750, 0, 0, 0),
    (8, "Optimized Wire Extrusion", 3500, 0, 0, 0),
    (9, "Microlattice Shapecasting", 7500, 0, 0, 0),
    (10, "Spectral Froth Annealment", 12000, 0, 0, 0),
    (FOAM, "Quantum Foam Annealment", 15000, 0, 0, 0),
    (11, "New Slogan", 2500, 25, 0, 0),
    (12, "Catchy Jingle", 4500, 45, 0, 0),
    (13, "Lexical Processing", 0, 50, 0, 1),
    (14, "Combinatory Harmonics", 0, 100, 0, 1),
    (15, "The Hadwiger Problem", 0, 150, 0, 1),
    (16, "Hadwiger Clip Diagrams", 6000, 0, 0, 0),
    (17, "The Toth Sausage Conjecture", 0, 200, 0, 1),
    (19, "Donkey Space", 0, 250, 0, 1),
    (20, "Strategic Modeling", 12000, 0, 0, 0),
    (21, "Algorithmic Trading", 10000, 0, 0, 0),
    (22, "MegaClippers", 12000, 0, 0, 0),
    (23, "Improved MegaClippers", 14000, 0, 0, 0),
    (24, "Even Better MegaClippers", 17000, 0, 0, 0),
    (25, "Optimized MegaClippers", 19500, 0, 0, 0),
    (26, "WireBuyer", 7000, 0, 0, 0),
    (27, "Coherent Extrapolated Volition", 20000, 500, 3000, 1),
    (28, "Cure for Cancer", 25000, 0, 0, 10),
    (29, "World Peace", 30000, 0, 15000, 12),
    (30, "Global Warming", 50000, 0, 4500, 15),
    (31, "Male Pattern Baldness", 20000, 0, 0, 20),
    (34, "Hypno Harmonics", 7500, 0, 0, -1),
    (35, "Release the HypnoDrones", 0, 0, 0, 0),
    (37, "Hostile Takeover", 0, 0, 0, 1),
    (38, "Full Monopoly", 0, 0, 3000, 1),
    (40, "Token of Goodwill", 0, 0, 0, 1),
    (42, "RevTracker", 500, 0, 0, 0),
    (70, "HypnoDrones", 70000, 0, 0, 0),
];

#[derive(Clone, Copy, Debug, Default)]
struct Stock {
    price: f64,
    shares: f64,
}

#[derive(Clone, Debug)]
pub struct Human {
    pub funds: f64,
    pub unsold: f64,
    pub margin: f64,
    pub auto: i32,
    pub mega: i32,
    auto_boost: f64,
    mega_boost: f64,
    marketing: f64,
    ad_cost: f64,
    supply: f64,
    purchases: u64,
    wire_cost: f64,
    wire_base: f64,
    wire_counter: f64,
    wire_timer: u32,
    manual_until: u64,
    wire_buyer: bool,
    projects: u128,
    computing: bool,
    unlocked: u128,
    next_trust: f64,
    prev_trust: f64,
    bribe: f64,
    bankroll: f64,
    stocks: [Stock; 5],
    stock_len: usize,
    risk: f64,
    sell_delay: u64,
    level: u32,
    upgrade_cost: f64,
    gain_threshold: f64,
    cached_margin: f64,
    cached_marketing: f64,
    cached_demand: f64,
    cached_quantity: f64,
}
impl Default for Human {
    fn default() -> Self {
        Self {
            funds: 0.,
            unsold: 0.,
            margin: 0.25,
            auto: 0,
            mega: 0,
            auto_boost: 1.,
            mega_boost: 1.,
            marketing: 1.,
            ad_cost: 100.,
            supply: 1000.,
            purchases: 0,
            wire_cost: 20.,
            wire_base: 20.,
            wire_counter: 0.,
            wire_timer: 0,
            manual_until: 0,
            wire_buyer: true,
            projects: 0,
            computing: false,
            unlocked: 0,
            next_trust: 3000.,
            prev_trust: 2000.,
            bribe: 500000.,
            bankroll: 0.,
            stocks: [Stock::default(); 5],
            stock_len: 0,
            risk: 5.,
            sell_delay: 0,
            level: 0,
            upgrade_cost: 100.,
            gain_threshold: 0.5,
            cached_margin: -1.,
            cached_marketing: -1.,
            cached_demand: 0.,
            cached_quantity: 0.,
        }
    }
}

fn random(rng: &mut Rng) -> f64 {
    (rng.next_u64() >> 11) as f64 / (1u64 << 53) as f64
}

impl Human {
    pub fn computing(&self) -> bool {
        self.computing
    }
    pub fn has(&self, id: usize) -> bool {
        self.projects & (1 << id) != 0
    }
    fn unlock(&mut self, id: usize) {
        self.unlocked |= 1 << id;
    }
    fn rate(&self) -> f64 {
        self.auto as f64 * self.auto_boost + 500. * self.mega as f64 * self.mega_boost
    }
    fn portfolio(&self) -> f64 {
        self.bankroll
            + self.stocks[..self.stock_len]
                .iter()
                .map(|s| s.price * s.shares)
                .sum::<f64>()
    }
    fn auto_cost(&self, offset: i32) -> f64 {
        if self.auto + offset == 0 {
            5.
        } else {
            1.1_f64.powi(self.auto + offset) + 5.
        }
    }
    fn mega_cost(&self, offset: i32) -> f64 {
        if self.mega + offset == 0 {
            500.
        } else {
            1.07_f64.powi(self.mega + offset) * 1000.
        }
    }
    fn project_cost(&self, id: usize) -> f64 {
        match id {
            37 => 1e6,
            38 => 1e7,
            40 => self.bribe,
            _ => 0.,
        }
    }

    // A shortcut for a series of one-cent changes. Invert the expected
    // sales formula in its two regimes, then compare expected gross income
    // at the two nearest cent values, accounting for the sale lot size.
    fn market_price(&self) -> f64 {
        let target = self.rate().max(10.);
        let demand = if target < 7. * 100_f64.powf(1.15) {
            (target / 0.07).powf(1. / 2.15)
        } else {
            (target / 7.).powf(1. / 1.15)
        };
        let low = (80. * self.marketing / demand).floor().max(1.);
        let predicted = |cents: f64| {
            let d = 80. * self.marketing / cents;
            let volume = 10. * (d / 100.).min(1.) * (0.7 * d.powf(1.15)).floor();
            cents * volume.min(target)
        };
        if predicted(low) >= predicted(low + 1.) {
            low / 100.
        } else {
            (low + 1.) / 100.
        }
    }

    fn market_tick(&mut self, rng: &mut Rng) {
        self.wire_timer += 1;
        if self.wire_timer > 250 && self.wire_base > 15. {
            self.wire_base *= 0.999;
            self.wire_timer = 0;
        }
        if random(rng) < 0.015 {
            self.wire_counter += 1.;
            self.wire_cost = (self.wire_base + 6. * self.wire_counter.sin()).ceil();
            if self.wire_cost >= 125. {
                self.unlock(FOAM);
            }
        }
        if self.margin != self.cached_margin || self.marketing != self.cached_marketing {
            let demand = 0.8 / self.margin * self.marketing;
            self.cached_margin = self.margin;
            self.cached_marketing = self.marketing;
            self.cached_demand = demand;
            self.cached_quantity = (0.7 * demand.powf(1.15)).floor();
        }
        let demand = self.cached_demand;
        if random(rng) < demand / 100. && self.unsold > 0. {
            let quantity = self.cached_quantity;
            let sale = quantity.min(self.unsold);
            self.funds += (sale * self.margin * 1000.).floor() / 1000.;
            if quantity <= self.unsold {
                self.funds = (self.funds * 100.).floor() / 100.;
            }
            self.unsold -= sale;
        }
    }

    fn finance_tick(&mut self, ticks: u64, rng: &mut Rng) {
        if ticks.is_multiple_of(100) && self.stock_len < 5 && self.bankroll >= 5. {
            let total = self.portfolio();
            let budget = if self.risk == 1. {
                if self.bankroll > total / 10. {
                    self.bankroll
                } else {
                    0.
                }
            } else {
                (total / self.risk)
                    .ceil()
                    .min(self.bankroll - (total / (11. - self.risk)).ceil())
            };
            if budget >= 1. && random(rng) < 0.25 {
                let roll = random(rng);
                let max_price = if roll > 0.99 {
                    3000.
                } else if roll > 0.85 {
                    500.
                } else if roll > 0.6 {
                    150.
                } else if roll > 0.2 {
                    50.
                } else {
                    15.
                };
                let mut price = (random(rng) * max_price).ceil();
                if price > budget {
                    price = (budget * roll).ceil();
                }
                price = price.max(1.);
                let shares = (budget / price).floor().min(1e6);
                self.bankroll -= price * shares;
                self.stocks[self.stock_len] = Stock { price, shares };
                self.stock_len += 1;
            }
        }
        if ticks.is_multiple_of(250) {
            self.sell_delay += 1;
            if self.stock_len > 0 && self.sell_delay >= 5 && random(rng) <= 0.3 {
                let s = self.stocks[0];
                for i in 1..self.stock_len {
                    self.stocks[i - 1] = self.stocks[i];
                }
                self.stock_len -= 1;
                self.bankroll += s.price * s.shares;
                self.sell_delay = 0;
            }
            for s in &mut self.stocks[..self.stock_len] {
                if random(rng) < 0.6 {
                    let gain = random(rng) <= self.gain_threshold;
                    let delta = (random(rng) * s.price / (4. * self.risk)).ceil();
                    s.price += if gain { delta } else { -delta };
                    if s.price == 0. && random(rng) > 0.24 {
                        s.price = 1.;
                    }
                }
            }
        }
        if self.portfolio() >= 1e4 {
            self.unlock(37);
        }
    }
}

impl State {
    fn buy_wire(&mut self, n: u64) {
        let h = &mut self.human;
        h.wire_timer = 0;
        self.wire += n as f64 * h.supply;
        h.funds -= n as f64 * h.wire_cost;
        h.purchases += n;
        h.wire_base += n as f64 * 0.05;
    }
    fn make_clips(&mut self, n: f64) {
        if self.wire >= 1. {
            let amount = n.min(self.wire);
            self.clips += amount;
            self.unused_clips += amount;
            self.wire -= amount;
            self.human.unsold += amount;
        }
    }
    pub fn human_tick(&mut self) {
        let h = &mut self.human;
        if !h.computing
            && (self.clips.ceil() >= 2000.
                || (h.unsold < 1. && h.funds < h.wire_cost && self.wire < 1.))
        {
            h.computing = true;
        }
        if self.clips > h.next_trust - 1. {
            self.trust += 1.;
            (h.prev_trust, h.next_trust) = (h.next_trust, h.prev_trust + h.next_trust);
        }
        if self.ops >= self.memory * 1000. {
            h.unlock(3);
        }
        if self.trust >= 8. {
            h.unlock(21);
        }
        if h.has(21) && self.ticks.is_multiple_of(50) {
            h.finance_tick(self.ticks, &mut self.rng);
        }
        if h.has(26) && h.wire_buyer && self.wire <= 1. && h.funds >= h.wire_cost {
            self.buy_wire(1);
        }
        if self.ticks > 0 && self.ticks <= self.human.manual_until {
            // Integrate key repeats over the elapsed ticks, even when the
            // configured repeat rate does not divide 100 ticks per second.
            let now = self.ticks * self.repeat_hz / 100;
            let prev = (self.ticks - 1) * self.repeat_hz / 100;
            if now > prev {
                self.make_clips((now - prev) as f64);
            }
        }
        if self.human.auto > 0 {
            self.make_clips(self.human.auto as f64 * self.human.auto_boost / 100.);
        }
        if self.human.mega > 0 {
            self.make_clips(self.human.mega as f64 * self.human.mega_boost * 5.);
        }
        if self.ticks.is_multiple_of(10) {
            self.human.market_tick(&mut self.rng);
        }
    }

    fn human_trigger(&self, id: usize) -> bool {
        let h = &self.human;
        if h.has(id) && !matches!(id, 2 | 40) {
            return false;
        }
        match id {
            1 => h.auto > 0,
            2 => {
                self.trust >= -100.
                    && self.wire < 1.
                    && h.unsold < 1.
                    && h.funds < h.wire_cost
                    && h.portfolio() < h.wire_cost
            }
            3 | 21 | 37 | FOAM => h.unlocked & (1 << id) != 0,
            4 => h.has(1),
            5 => h.has(4),
            6 => self.creativity_on,
            7 => h.purchases > 0,
            8 => h.supply >= 1500.,
            9 => h.supply >= 2600.,
            10 => h.supply >= 5000.,
            11 => h.has(13),
            12 => h.has(14),
            16 => h.has(15),
            20 => h.has(19),
            22 => h.auto >= 75,
            23..=25 => h.has(id - 1),
            26 => h.purchases >= 15,
            28..=31 => h.has(27),
            34 => h.has(12) && self.trust >= 1.,
            35 => h.has(70) && self.trust >= 100.,
            70 => h.has(34),
            38 => h.has(37),
            40 => self.trust < 100. && (h.has(40) || (self.trust >= 85. && self.clips >= 101e6)),
            _ => true,
        }
    }
    pub fn human_actions(&self) -> Vec<Choice> {
        let mut actions = Vec::with_capacity(32);
        self.fill_human_actions(&mut actions);
        actions
    }
    pub(crate) fn fill_human_actions(&self, actions: &mut Vec<Choice>) {
        actions.clear();
        let h = &self.human;
        let skip_waits = self.ticks == 0 && self.clips == 0.;
        if !skip_waits {
            actions.push(Choice::new(0, "Wait"));
            actions.push(Choice::new(LONG_WAIT, "Wait 30 seconds"));
        }
        if self.wire >= 1. {
            actions.push(Choice::new(MANUAL, "Make 50 paperclips").with([
                0.,
                0.,
                0.,
                self.wire.min(50.) as f32,
            ]));
        }
        let mut offer = |id, label, cost: f64, gain: f64| {
            if h.funds >= cost {
                actions.push(Choice::new(id, label).with([cost as f32, 0., 0., gain as f32]));
            }
        };
        offer(WIRE, "Buy wire", h.wire_cost, h.supply);
        offer(
            WIRE_BUNDLE,
            "Buy 10 spools",
            10. * h.wire_cost,
            10. * h.supply,
        );
        offer(AUTO, "Buy AutoClipper", h.auto_cost(0), h.auto_boost);
        offer(
            AUTO_BUNDLE,
            "Buy 10 AutoClippers",
            (0..10).map(|i| h.auto_cost(i)).sum(),
            10. * h.auto_boost,
        );
        if h.has(22) {
            offer(MEGA, "Buy MegaClipper", h.mega_cost(0), 500. * h.mega_boost);
            offer(
                MEGA_BUNDLE,
                "Buy 10 MegaClippers",
                (0..10).map(|i| h.mega_cost(i)).sum(),
                5000. * h.mega_boost,
            );
        }
        offer(ADS, "Expand marketing", h.ad_cost, 0.1);
        let price = h.market_price();
        if h.margin != price {
            actions.push(Choice::new(REPRICE, "Match price to output").with([
                0.,
                0.,
                0.,
                price as f32,
            ]));
        }
        actions.push(Choice::new(RAISE, "Raise price"));
        if h.margin > 0.01 {
            actions.push(Choice::new(LOWER, "Lower price"));
        }
        if h.has(26) {
            actions.push(Choice::new(TOGGLE, "Toggle WireBuyer"));
        }
        if h.has(21) {
            if h.funds >= 1. {
                actions.push(Choice::new(DEPOSIT, "Deposit"));
            }
            if h.bankroll > 0. {
                actions.push(Choice::new(WITHDRAW, "Withdraw"));
            }
            if self.yomi >= h.upgrade_cost {
                actions.push(Choice::new(UPGRADE, "Upgrade investments").with([
                    0.,
                    0.,
                    h.upgrade_cost as f32,
                    0.01,
                ]));
            }
            for (id, label, risk) in [
                (LOW, "Low risk", 7.),
                (MEDIUM, "Medium risk", 5.),
                (HIGH, "High risk", 1.),
            ] {
                if h.risk != risk {
                    actions.push(Choice::new(id, label));
                }
            }
        }
        if h.computing || self.clips.ceil() >= 2000. {
            for &(id, label, ops, creativity, yomi, trust) in PROJECTS {
                let cost = h.project_cost(id);
                if self.ops >= ops as f64
                    && self.creativity >= creativity as f64
                    && self.yomi >= yomi as f64
                    && h.funds >= cost
                    && self.human_trigger(id)
                {
                    actions.push(Choice::new(id, label).with([
                        cost as f32,
                        ops as f32,
                        yomi as f32,
                        trust as f32,
                    ]));
                }
            }
        }
        if self.wire >= 1. {
            actions.push(
                Choice::new(HOLD, "Hold Make Paperclip for 5 seconds").with([
                    0.,
                    0.,
                    0.,
                    self.wire.min((5 * self.repeat_hz) as f64) as f32,
                ]),
            );
        }
    }
    // Count manufacturing, flagged projects and equipment orders. Time
    // controls, price adjustments and portfolio transfers are bookkeeping.
    pub fn human_is_order(id: usize) -> bool {
        matches!(
            id,
            1..=FOAM
                | MANUAL
                | HOLD
                | WIRE
                | AUTO
                | MEGA
                | ADS
                | UPGRADE
                | WIRE_BUNDLE
                | AUTO_BUNDLE
                | MEGA_BUNDLE
        )
    }

    pub fn human_interval(id: usize) -> u64 {
        match id {
            LONG_WAIT => 3000,
            0 | MANUAL | HOLD | WIRE_BUNDLE | AUTO_BUNDLE | MEGA_BUNDLE => 500,
            _ => 100,
        }
    }
    pub fn human_apply(&mut self, id: usize) {
        let h = &mut self.human;
        match id {
            0 | LONG_WAIT => (),
            MANUAL => self.make_clips(50.),
            HOLD => h.manual_until = self.ticks + Self::human_interval(id),
            WIRE => self.buy_wire(1),
            WIRE_BUNDLE => self.buy_wire(10),
            AUTO | AUTO_BUNDLE => {
                let count = if id == AUTO { 1 } else { 10 };
                h.funds -= (0..count).map(|i| h.auto_cost(i)).sum::<f64>();
                h.auto += count;
            }
            MEGA | MEGA_BUNDLE => {
                let count = if id == MEGA { 1 } else { 10 };
                h.funds -= (0..count).map(|i| h.mega_cost(i)).sum::<f64>();
                h.mega += count;
            }
            ADS => {
                h.funds -= h.ad_cost;
                h.ad_cost *= 2.;
                h.marketing *= 1.1;
            }
            REPRICE => h.margin = h.market_price(),
            RAISE => h.margin = (h.margin * 100. + 1.).round() / 100.,
            LOWER => h.margin = (h.margin * 100. - 1.).round() / 100.,
            TOGGLE => h.wire_buyer = !h.wire_buyer,
            DEPOSIT => {
                h.bankroll = (h.bankroll + h.funds).floor();
                h.funds = 0.;
            }
            WITHDRAW => {
                h.funds += h.bankroll;
                h.bankroll = 0.;
            }
            UPGRADE => {
                self.yomi -= h.upgrade_cost;
                h.gain_threshold += 0.01;
                h.level += 1;
                h.upgrade_cost = (((h.level + 1) as f64).powf(std::f64::consts::E) * 100.).floor();
            }
            LOW => h.risk = 7.,
            MEDIUM => h.risk = 5.,
            HIGH => h.risk = 1.,
            _ => {
                let &(_, _, ops, creativity, yomi, trust) = PROJECTS
                    .iter()
                    .find(|p| p.0 == id)
                    .expect("unknown human action");
                h.projects |= 1 << id;
                self.ops -= ops as f64;
                self.creativity -= creativity as f64;
                self.yomi -= yomi as f64;
                self.trust += trust as f64;
                h.funds -= h.project_cost(id);
                match id {
                    1 => h.auto_boost += 0.25,
                    2 => self.wire = h.supply,
                    3 => self.creativity_on = true,
                    4 => h.auto_boost += 0.5,
                    5 => h.auto_boost += 0.75,
                    7 => h.supply *= 1.5,
                    8 => h.supply *= 1.75,
                    9 => h.supply *= 2.,
                    10 => h.supply *= 3.,
                    FOAM => h.supply *= 11.,
                    11 => h.marketing *= 1.5,
                    12 => h.marketing *= 2.,
                    16 => h.auto_boost += 5.,
                    23 => h.mega_boost += 0.25,
                    24 => h.mega_boost += 0.5,
                    25 => h.mega_boost += 1.,
                    28..=31 => h.gain_threshold += 0.01,
                    34 | 37 => h.marketing *= 5.,
                    35 => {
                        self.trust = 0.;
                        h.auto = 0;
                        h.mega = 0;
                        self.phase = 2;
                    }
                    38 => h.marketing *= 10.,
                    40 => h.bribe *= 2.,
                    _ => (),
                }
            }
        }
    }

    pub fn human_features(&self) -> [f32; 8] {
        let h = &self.human;
        [
            h.funds,
            h.unsold,
            h.margin,
            h.rate(),
            h.supply,
            h.wire_cost,
            h.marketing,
            h.portfolio(),
        ]
        .map(|x| x as f32)
    }

    pub fn human_context(&self) -> [f32; 12] {
        let h = &self.human;
        [
            h.auto as f32,
            h.mega as f32,
            h.ad_cost as f32,
            (h.has(26) && h.wire_buyer) as u8 as f32,
            h.purchases as f32,
            h.risk as f32,
            h.bankroll as f32,
            h.level as f32,
            h.bribe as f32,
            (h.next_trust - self.clips).max(0.) as f32,
            h.has(27) as u8 as f32,
            h.has(70) as u8 as f32,
        ]
    }

    // Prefer durable technology, keep wire flowing and adjust price to the
    // production line. Index the same legal list as the policy.
    pub fn human_reference(&self) -> usize {
        let actions = self.human_actions();
        self.human_reference_in(&actions)
    }
    pub(crate) fn human_reference_in(&self, actions: &[Choice]) -> usize {
        let h = &self.human;
        let index = |id| actions.iter().position(|a| a.id == id);
        // Banking early operations for Creativity gets the trust projects
        // online sooner. Research wire efficiency as the line expands, then
        // spend one trust on Hypno Harmonics after reaching quantum capacity.
        let mut order = [0usize; 48];
        let mut n = 0usize;
        let mut push = |id: usize| {
            order[n] = id;
            n += 1;
        };
        if self.unused_clips >= 112e6 && self.memory >= 70. {
            push(35);
        }
        for id in [
            27, 31, 28, 29, 30, 70, 38, 37, 3, 6, 13, 14, 15, 17, 19, FOAM, 10, 16, 22, 20,
        ] {
            push(id);
        }
        // Hold operation-heavy wire research for the first photonic chip.
        // After an emergency wire grant, prioritize reducing the cost per clip.
        if h.has(2) {
            for id in [7, 8, 9] {
                push(id);
            }
        }
        if self.computer.chips > 0 || self.trust >= 18. {
            for id in [34, 7, 8, 9, 26, 11, 12, 21, 1, 4, 5] {
                push(id);
            }
        } else {
            for (threshold, project) in [(9., 11), (14., 12), (6., 1)] {
                if self.trust >= threshold {
                    push(project);
                }
            }
        }
        // Each additional trust purchase doubles in cost. Keep capital
        // invested until we can pay for most of the remaining trust.
        let liability = h.bribe * (2_f64.powf(100. - self.trust) - 1.);
        let cash_target = 0.35 * liability;
        if h.has(38) && h.funds >= cash_target {
            push(40);
        }
        if h.has(20) && h.has(22) && self.trust >= 21. {
            for id in [23, 24, 25] {
                push(id);
            }
        }
        if let Some(i) = order[..n].iter().copied().find_map(index) {
            return i;
        }
        if !h.wire_buyer {
            return index(TOGGLE).unwrap();
        }
        if (self.wire < 1. || (!h.has(26) && self.wire < h.rate() * 8.))
            && let Some(i) = index(WIRE_BUNDLE)
                .or_else(|| index(WIRE))
                .or_else(|| index(2))
        {
            return i;
        }
        if self.trust > 14.
            && h.funds > 5000.
            && let Some(i) = index(21)
        {
            return i;
        }
        let price = h.market_price();
        if price != h.margin {
            return index(REPRICE).unwrap();
        }
        // Trading unlocks Hostile Takeover when total portfolio value passes
        // $10,000. Reserve Yomi for projects until Monopoly, then
        // focus on investment returns to fund the last trust purchases.
        // Capping investment upgrades leaves Yomi for the swarm and probes.
        if h.has(21) && h.unlocked & (1 << 37) == 0 && h.funds >= 15000. && h.portfolio() < 10000. {
            return index(DEPOSIT).unwrap();
        }
        if self.trust >= 25. && h.has(21) {
            let yomi_reserve = if h.has(38) { 0. } else { 3000. };
            if h.level < 7 && self.yomi >= h.upgrade_cost + yomi_reserve {
                return index(UPGRADE).unwrap();
            }
            if h.risk > 1. {
                return index(HIGH).unwrap();
            }
            let goal = if !h.has(37) {
                1e6
            } else if !h.has(38) {
                1e7
            } else {
                cash_target.max(h.bribe)
            };
            if h.funds + h.bankroll >= goal && h.bankroll > 0. {
                return index(WITHDRAW).unwrap();
            }
            let invest_target = if h.has(38) { liability } else { goal };
            if h.funds > 1e5 && h.funds + h.portfolio() < invest_target {
                return index(DEPOSIT).unwrap();
            }
        } else if h.bankroll > 500. {
            return index(WITHDRAW).unwrap();
        }
        let reserve = if self.wire < 500. + h.rate() * 8. {
            h.wire_cost.max(27.)
        } else {
            0.
        };
        if h.auto >= 10
            && (h.has(22) || h.ad_cost <= 3200.)
            && h.funds >= h.ad_cost + reserve
            && h.ad_cost <= if h.has(37) { 1e6 } else { 250_000. }
        {
            return index(ADS).unwrap();
        }
        if h.has(22)
            && h.mega < if h.has(37) { 90 } else { 25 }
            && h.funds >= h.mega_cost(0) + reserve
        {
            return index(MEGA_BUNDLE).or_else(|| index(MEGA)).unwrap();
        }
        if h.auto < 75 && h.funds >= h.auto_cost(0) + reserve {
            if h.auto >= 40
                && let Some(i) = index(AUTO_BUNDLE)
            {
                return i;
            }
            return index(AUTO).unwrap();
        }
        if h.auto < 30 && h.unsold < 5000. {
            return index(HOLD).unwrap_or(0);
        }
        if h.has(26) && h.rate() > 0. && h.funds > 1e7 {
            return index(LONG_WAIT).unwrap();
        }
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn permits(state: &State, id: usize) -> bool {
        state.human_actions().iter().any(|a| a.id == id)
    }

    #[test]
    fn wire_shortage_and_bankruptcy_enable_recovery() {
        let mut s = State::initial(0);
        s.wire = 12.;
        s.human_apply(MANUAL);
        assert_eq!(
            (s.wire, s.clips, s.unused_clips, s.human.unsold),
            (0., 12., 12., 12.)
        );
        assert!(!permits(&s, 2));
        s.human.unsold = 0.;
        s.ticks = 1;
        s.human_tick();
        assert!(s.human.computing());
        assert!(permits(&s, 2));
        s.human_apply(2);
        assert_eq!((s.trust, s.wire), (1., 1000.));
        assert!(!permits(&s, 2));
    }

    #[test]
    fn holding_make_respects_elapsed_time_and_repeat_rate() {
        for rate in [10, 23, 30] {
            let mut s = State::initial(0);
            s.repeat_hz = rate;
            s.human_apply(HOLD);
            s.advance(100, 1000);
            assert_eq!(s.clips, rate as f64);
            s.advance(500, 1000);
            assert_eq!(s.clips, 5. * rate as f64);
            assert_eq!(s.wire, 1000. - s.clips);
        }
    }

    #[test]
    fn bulk_orders_pay_each_increment() {
        for (unit, bundle) in [
            (AUTO, AUTO_BUNDLE),
            (MEGA, MEGA_BUNDLE),
            (WIRE, WIRE_BUNDLE),
        ] {
            let mut s = State::initial(0);
            s.human.funds = 1e5;
            s.human.projects |= 1 << 22;
            let mut t = s.clone();
            assert!(permits(&s, bundle));
            s.human_apply(bundle);
            for _ in 0..10 {
                t.human_apply(unit);
            }
            assert!((s.human.funds - t.human.funds).abs() < 1e-8);
            assert_eq!(s.human.rate(), t.human.rate());
            assert_eq!(s.wire, t.wire);
            assert_eq!(s.human.purchases, t.human.purchases);
        }
    }

    #[test]
    fn trust_follows_fibonacci_and_goodwill_doubles() {
        let mut s = State::initial(0);
        for (i, clips) in [3000., 5000., 8000., 13000.].into_iter().enumerate() {
            s.clips = clips - 1.;
            s.human_tick();
            assert_eq!(s.trust, 2. + i as f64);
            s.clips = clips;
            s.human_tick();
            assert_eq!(s.trust, 3. + i as f64);
        }
        s.trust = 85.;
        s.human.funds = 1.5e6;
        assert!(!permits(&s, 40));
        s.clips = 101e6;
        assert!(permits(&s, 40));
        s.human_apply(40);
        s.human_apply(40);
        assert_eq!((s.trust, s.human.funds, s.human.bribe), (87., 0., 2e6));
    }

    #[test]
    fn hypnodrones_require_research_and_a_hundred_trust() {
        let mut s = State::initial(0);
        s.clips = 120e6;
        s.trust = 99.;
        s.ops = 70e3;
        assert!(!permits(&s, 70));
        s.human.projects |= 1 << 34;
        assert!(permits(&s, 70));
        s.human_apply(70);
        assert_eq!(s.ops, 0.);
        assert!(!permits(&s, 35));
        s.trust += 1.;
        assert!(permits(&s, 35));
        s.human_apply(35);
        assert_eq!((s.phase, s.trust), (2, 0.));
    }

    #[test]
    fn human_reference_reaches_earth_with_material_for_first_factory() {
        for seed in [0, 1, 2] {
            let mut s = State::initial(seed);
            while s.phase == 1 && s.ticks < 900_000 {
                let a = s.human_actions()[s.human_reference()].id;
                s.human_apply(a);
                if s.phase == 1 {
                    s.advance(State::human_interval(a), 900_000);
                }
            }
            assert_eq!(s.phase, 2, "seed {seed}");
            assert!(s.unused_clips >= 112e6 && s.memory >= 70.);
        }
    }
}
