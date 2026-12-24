//! The benchmark automates routine Trust allocation and tournament entries.
//! All three phases share the same budget and tournament clock.
use super::State;
use aa_sim::Rng;

/// Strategic allocation policy. The first six values are trust levels at
/// which processors 2 through 7 are commissioned. Later gates target
/// 10, 15 and 20 processors. The last fields control tournament pacing and the memory target.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ComputePlan(pub [u32; 13]);

impl ComputePlan {
    pub const BASE: Self = Self([4, 6, 10, 12, 21, 29, 40, 47, 70, 4, 12, 3, 70]);

    fn processors(self, trust: u32) -> u32 {
        let levels = [1, 2, 3, 4, 5, 6, 7, 10, 15, 20];
        levels[self.0[..9].partition_point(|&gate| gate <= trust)]
    }
}

impl Default for ComputePlan {
    fn default() -> Self {
        Self([3, 4, 5, 6, 7, 30, 38, 54, 79, 2, 1, 0, 70])
    }
}

#[derive(Clone, Default)]
pub(crate) struct Computer {
    creative_ticks: u64,
    pub(super) quantum: Option<u64>,
    temporary: f64,
    overflow_at: u64,
    pub(super) chips: usize,
    pub(super) strategies: usize,
    finish: u64,
    payout: f64,
    next_entry: u64,
    theory: bool,
    attachment: bool,
    last: [usize; 2],
    trig_origin: u64,
    trig_tick: u64,
    trig_sin: f64,
    trig_cos: f64,
    trig_valid: u16,
}

const RESEARCH: [f64; 7] = [15000., 17500., 20000., 22500., 25000., 30000., 32500.];
// Exact IEEE-754 value of 3_f64.powf(3.5).
const FADE_POW: f64 = 46.76537180435969;
// (sin(dt * 0.001), cos(dt * 0.001)) for incremental quantum clock rotation.
const STEP_SIN_COS: [(f64, f64); 11] = [
    (0.0, 1.0),
    (0.0009999998333333417, 0.9999995000000417),
    (0.0019999986666669333, 0.9999980000006666),
    (0.002999995500002025, 0.999995500003375),
    (0.003999989333341867, 0.9999920000106667),
    (0.004999979166692708, 0.9999875000260416),
    (0.0059999640000648, 0.999982000054),
    (0.006999942833473391, 0.9999755001000415),
    (0.007999914666939733, 0.9999680001706663),
    (0.008999878500492076, 0.9999595002733742),
    (0.009999833334166664, 0.9999500004166653),
];

fn play(strategy: usize, last: usize, grid: [u32; 4], best: usize, rng: &mut Rng) -> usize {
    match strategy {
        0 => rng.below(2) as usize,
        1 => 0,
        2 => 1,
        3 => best / 2,
        4 => best % 2,
        5 => 1 - best % 2,
        6 => last,
        7 => usize::from(grid[last] <= grid[2 + last]),
        _ => unreachable!(),
    }
}

impl Computer {
    // The two roles play ten moves per pairing, including self-pairings.
    // Settle the payout later so time spent playing and manufacturing overlaps.
    fn tournament(&mut self, rng: &mut Rng) -> f64 {
        let n = self.strategies;
        let grid = std::array::from_fn(|_| 1 + rng.below(10));
        // The grid is visible before the strategy is chosen. Estimate scores
        // with independent draws, without consulting the game's future RNG.
        let mut estimates = [0; 8];
        let mut trials = Rng::new(42);
        for _ in 0..4 {
            let scores = self.clone().round_robin(grid, &mut trials);
            for i in 0..n {
                estimates[i] += scores[i];
            }
        }
        let pick = (0..n).max_by_key(|&i| (estimates[i], 8 - i)).unwrap();
        let mut scores = self.round_robin(grid, rng);
        let score = scores[pick];
        let beaten = scores[..n]
            .iter()
            .enumerate()
            .filter(|&(i, &s)| s < score || (s == score && i > pick))
            .count();
        let mut yomi = score as usize * beaten.max(1) * if self.theory { 2 } else { 1 };
        if self.attachment {
            scores.sort_unstable_by(|a, b| b.cmp(a));
            yomi += match scores.iter().position(|&v| v == score) {
                Some(0) => 50000,
                Some(1) => 30000,
                Some(2) => 20000,
                _ => 0,
            };
        }
        yomi as f64
    }

    fn round_robin(&mut self, grid: [u32; 4], rng: &mut Rng) -> [u32; 8] {
        let n = self.strategies;
        let best = grid
            .iter()
            .position(|v| Some(v) == grid.iter().max())
            .unwrap();
        let mut scores = [0u32; 8];
        for h in 0..n {
            for round in 0..n {
                let v = if h == 0 { round } else { (round + 1) % n };
                for _ in 0..10 {
                    // JS sets currentPos on the shared strategy object, vertical last.
                    let a = play(h, self.last[usize::from(h != v)], grid, best, rng);
                    let b = play(v, self.last[0], grid, best, rng);
                    scores[h] += grid[a * 2 + b];
                    scores[v] += grid[b * 2 + a];
                    self.last = [a, b];
                }
            }
        }
        scores
    }
}

impl State {
    pub(crate) fn compute_tick(&mut self) {
        if !self.human.computing() && self.phase == 1 && self.clips.ceil() < 2000. {
            return;
        }
        if self.computer.finish == self.ticks {
            self.yomi += self.computer.payout;
            self.computer.payout = 0.;
        }
        let cap = self.memory * 1000.;
        // The public ops balance includes temporary quantum overflow.
        // Spending it or adding memory folds the remainder into ordinary ops.
        let c = &mut self.computer;
        if c.temporary > 0. {
            let elapsed = self.ticks.saturating_sub(c.overflow_at + 800);
            let fade = 0.01 + elapsed as f64 * FADE_POW / 1000.;
            let remaining = (c.temporary - fade).round().max(0.);
            self.ops = (self.ops - c.temporary + remaining).max(0.);
            c.temporary = if self.ops < cap { 0. } else { remaining };
        }
        if self.ops < cap {
            self.ops = (self.ops + self.processors / 10.).min(cap);
        } else if self.creativity_on {
            self.computer.creative_ticks += 1;
            if self.computer.creative_ticks as f64 * self.creativity_speed >= 400. {
                self.creativity += (self.creativity_speed / 400.).max(1.);
                self.computer.creative_ticks = 0;
            }
        }
        if let Some(origin) = self.computer.quantum
            && self.computer.chips > 0
            && (self.ticks * self.repeat_hz) % 100 < self.repeat_hz
            && !self.dismantling()
        {
            let chips = self.computer.chips;
            let c = &mut self.computer;
            let (s1, c1) = if c.trig_valid > 0
                && c.trig_origin == origin
                && self.ticks > c.trig_tick
                && self.ticks - c.trig_tick <= 10
            {
                let dt = (self.ticks - c.trig_tick) as usize;
                let (ds, dc) = STEP_SIN_COS[dt];
                let ns = c.trig_sin * dc + c.trig_cos * ds;
                let nc = c.trig_cos * dc - c.trig_sin * ds;
                c.trig_sin = ns;
                c.trig_cos = nc;
                c.trig_tick = self.ticks;
                c.trig_valid -= 1;
                (ns, nc)
            } else {
                let clock = (self.ticks - origin) as f64 / 100.;
                let (ns, nc) = (clock * 0.1).sin_cos();
                c.trig_origin = origin;
                c.trig_tick = self.ticks;
                c.trig_sin = ns;
                c.trig_cos = nc;
                c.trig_valid = 255;
                (ns, nc)
            };
            let mut prev2 = 0.;
            let mut prev1 = s1;
            let mut wave = s1;
            let two_c = 2. * c1;
            for _ in 2..=chips {
                let cur = two_c * prev1 - prev2;
                wave += cur;
                prev2 = prev1;
                prev1 = cur;
            }
            // Pulse positive waves at the selected repeat rate. Repeated pulses above the
            // standard memory cap are damped as in qComp in main_xAo-.js.
            let scaled = wave * 360.;
            let pulse = if scaled <= -1e-4 {
                0.
            } else if (scaled - scaled.round()).abs() > 1e-4 {
                scaled.ceil()
            } else {
                let clock = (self.ticks - origin) as f64 / 100.;
                let exact: f64 = (1..=chips).map(|i| (clock * i as f64 * 0.1).sin()).sum();
                (exact * 360.).ceil()
            };
            if pulse > 0. {
                let buffer = cap - (self.ops - c.temporary);
                if pulse > buffer {
                    let damper = c.temporary / 100. + 5.;
                    c.temporary = (c.temporary + (pulse / damper).ceil() - buffer).max(0.);
                    c.overflow_at = self.ticks;
                    self.ops = cap + c.temporary;
                } else {
                    self.ops += pulse;
                }
            }
        }
    }

    pub(crate) fn allocate(&mut self) {
        if self.phase == 3 && self.dismantling() {
            return;
        }
        let previous = self.processors;
        if self.phase == 1 {
            let mut free = (self.trust - self.processors - self.memory).max(0.).floor();
            while free >= 1. {
                let total = (self.processors + self.memory + 1.) as u64;
                let target = self.plan.processors(total as u32);
                if self.processors < target as f64 || self.memory >= self.plan.0[12] as f64 {
                    self.processors += 1.;
                } else {
                    self.memory += 1.;
                }
                free -= 1.;
            }
        } else if self.gifts >= 1. {
            let target = if self.phase == 2 { 130. } else { 250. };
            let gifts = self.gifts.floor();
            let memory = gifts.min((target - self.memory).max(0.));
            self.memory += memory;
            self.processors += gifts - memory;
            self.gifts -= gifts;
        }
        if previous != self.processors {
            self.creativity_speed =
                self.processors.log10() * self.processors.powf(1.1) + self.processors - 1.;
        }
        if self.processors >= 5. && self.computer.quantum.is_none() && self.ops >= 10000. {
            self.ops -= 10000.;
            self.computer.quantum = Some(self.ticks);
            return;
        }
        let price = 10000. + 5000. * self.computer.chips as f64;
        if self.computer.quantum.is_some() && self.computer.chips < 10 && self.ops >= price {
            self.ops -= price;
            self.computer.chips += 1;
            return;
        }
        if !self.human.has(27) && self.yomi >= 3000. {
            return;
        }
        if !self.human.has(20) || self.ticks < self.computer.next_entry {
            return;
        }
        let c = &mut self.computer;
        c.strategies = c.strategies.max(1);
        if c.strategies
            < if self.human.has(27) {
                8
            } else {
                self.plan.0[9] as usize
            }
            && self.ops >= RESEARCH[c.strategies - 1]
        {
            self.ops -= RESEARCH[c.strategies - 1];
            c.strategies += 1;
            return;
        }
        if (self.phase == 3 || (self.phase == 2 && self.earth.momentum_active()))
            && c.strategies == 8
            && !c.theory
            && self.creativity >= 25000.
        {
            self.creativity -= 25000.;
            c.theory = true;
        }
        if self.phase == 3
            && c.strategies == 8
            && !c.attachment
            && self.creativity >= 175000.
            && self.yomi < 45000.
        {
            self.creativity -= 175000.;
            c.attachment = true;
        }
        let cost = if c.theory {
            16000.
        } else {
            c.strategies as f64 * 1000.
        };
        if self.ops < self.memory * 1000. || self.ops < cost {
            return;
        }
        self.ops -= cost;
        c.payout = c.tournament(&mut self.rng);
        c.finish = self.ticks + (c.strategies * c.strategies) as u64 * 100;
        // Allow time at full memory for creativity and project purchases.
        c.next_entry = c.finish + 100 * self.plan.0[if self.phase == 1 { 10 } else { 11 }] as u64;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn quantum_overflow_is_damped_then_fades_and_merges_after_spending() {
        let mut s = State::initial(0);
        s.phase = 2;
        s.memory = 10.;
        s.ops = 10_000.;
        s.computer.quantum = Some(0);
        s.computer.chips = 1;
        s.ticks = 1000;
        s.compute_tick();
        // ceil(360 * sin(1)) = 303, with the initial damper of five.
        assert_eq!(s.ops, 10_061.);
        s.computer.quantum = None;
        s.ticks = 1800;
        s.compute_tick();
        assert_eq!(s.ops, 10_061.);
        s.ticks = 1840;
        s.compute_tick();
        assert_eq!(s.ops, 10_059.);
        s.ops -= 1000.;
        s.ticks += 1;
        s.compute_tick();
        assert_eq!(s.computer.temporary, 0.);
        assert!((s.ops - 9057.1).abs() < 1e-6);
    }

    #[test]
    fn initial_tournament_pays_both_roles() {
        for seed in 0..128 {
            let mut computer = Computer {
                strategies: 1,
                ..Default::default()
            };
            let y = computer.tournament(&mut Rng::new(seed));
            assert!((20.0..=200.0).contains(&y));
        }
    }
}
