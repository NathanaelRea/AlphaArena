//! Event-driven factory economy. Time and currency are integral, including in previews.
use aa_sim::schema::{ActionType, EntityType, Field, Schema, Setting};
use aa_sim::{Frame, Game, Outcome, Rng, Settings};

struct Project {
    name: &'static str,
    price: u64,
    science: u64,
    output: u64,
    requires: Option<(usize, u64)>,
}

// Zero-output projects are one-time technologies. Repeated machine prices double.
const PROJECTS: [Project; 8] = [
    Project {
        name: "drill",
        price: 12,
        science: 0,
        output: 2,
        requires: None,
    },
    Project {
        name: "lab",
        price: 55,
        science: 0,
        output: 0,
        requires: Some((0, 2)),
    },
    Project {
        name: "smelter",
        price: 120,
        science: 10,
        output: 18,
        requires: Some((1, 1)),
    },
    Project {
        name: "robots",
        price: 450,
        science: 45,
        output: 0,
        requires: Some((1, 1)),
    },
    Project {
        name: "assembly",
        price: 850,
        science: 30,
        output: 95,
        requires: Some((2, 2)),
    },
    Project {
        name: "computing",
        price: 2400,
        science: 100,
        output: 0,
        requires: Some((3, 1)),
    },
    Project {
        name: "reactor",
        price: 7000,
        science: 90,
        output: 680,
        requires: Some((4, 2)),
    },
    Project {
        name: "orbital",
        price: 45000,
        science: 300,
        output: 4800,
        requires: Some((6, 2)),
    },
];
const N: usize = PROJECTS.len();
const CAP: u64 = 24;
const CHILDREN: [f32; N] = {
    let mut out = [0.0; N];
    let mut i = 0;
    while i < N {
        if let Some((j, _)) = PROJECTS[i].requires {
            out[j] += 1.0;
        }
        i += 1;
    }
    out
};

#[derive(Clone, Copy, Debug, PartialEq)]
enum Order {
    Buy(usize, u64),
    Prestige,
    Advance,
}

#[derive(Clone, Copy, Debug)]
struct Choice {
    order: Order,
    seconds: u64,
    price: u64,
    science: u64,
    gain: u64,
}

#[derive(Clone)]
pub struct Factory {
    now: u64,
    horizon: u64,
    quota: u64,
    event: u64,
    cash: u64,
    science: u64,
    gross: u64,
    base: u64,
    levels: [u64; N],
    stars: u64,
    decisions: u64,
    first_robot: Option<u64>,
    first_prestige: Option<u64>,
    choices: [Choice; 2 * N + 2],
    n_choices: usize,
}

const EMPTY_CHOICE: Choice = Choice {
    order: Order::Advance,
    seconds: 0,
    price: 0,
    science: 0,
    gain: 0,
};

fn wait(cost: u64, balance: u64, rate: u64) -> u64 {
    let due = cost.saturating_sub(balance);
    if due == 0 {
        0
    } else {
        due.checked_div(rate)
            .map_or(u64::MAX, |_| due.div_ceil(rate))
    }
}
fn log(x: u64) -> f32 {
    (x as f32).ln_1p()
}

impl Factory {
    fn rate(&self) -> u64 {
        let machines: u64 = PROJECTS
            .iter()
            .zip(self.levels)
            .map(|(p, n)| p.output * n)
            .sum();
        (self.base + machines)
            * (1 + self.levels[3])
            * (1 << self.stars)
            * (1 + u64::from(self.now >= self.event))
    }
    fn science_rate(&self) -> u64 {
        self.levels[1] * (1 + 3 * self.levels[5]) * (1 + self.stars)
    }
    fn unlocked(&self, i: usize) -> bool {
        PROJECTS[i]
            .requires
            .is_none_or(|(j, n)| self.levels[j] >= n)
    }
    fn next_event(&self) -> u64 {
        if self.now < self.event {
            self.event
        } else {
            self.horizon
        }
    }

    fn push_choice(&mut self, c: Choice) {
        self.choices[self.n_choices] = c;
        self.n_choices += 1;
    }

    fn choices(&self) -> &[Choice] {
        &self.choices[..self.n_choices]
    }

    // Enumerate once per transition. Encoding, reference play and execution share the same quote.
    fn refresh(&mut self) {
        self.n_choices = 0;
        if self.is_over() {
            return;
        }
        let span = self.next_event() - self.now;
        let rate = self.rate();
        let research = self.science_rate();
        let mut interrupted = false;
        let mut has_gain = false;
        let mult = (1 + self.levels[3]) * (1 << self.stars) * (1 + u64::from(self.now >= self.event));
        for (i, p) in PROJECTS.iter().enumerate() {
            if !self.unlocked(i) {
                continue;
            }
            let level = self.levels[i];
            let max_level = if p.output == 0 { 1 } else { CAP };
            for count in [1, 5] {
                if level + count > max_level {
                    continue;
                }
                let price = (p.price << level) * ((1 << count) - 1);
                let science = p.science * count;
                let seconds =
                    wait(price, self.cash, rate).max(wait(science, self.science, research));
                if seconds >= span {
                    interrupted = true;
                    continue;
                }
                let gain = if i == 3 {
                    rate
                } else {
                    p.output * count * mult
                };
                has_gain |= gain > 0;
                self.push_choice(Choice {
                    order: Order::Buy(i, count),
                    seconds,
                    price,
                    science,
                    gain,
                });
            }
        }
        if self.levels[6] >= 1 && self.stars < 3 {
            self.push_choice(Choice {
                order: Order::Prestige,
                seconds: 0,
                price: 0,
                science: 0,
                gain: 0,
            });
        }
        // All commitments crossing the shift change have the same prefix.
        // At the deadline banking dominates a reset, but never a productive purchase.
        if (interrupted && self.next_event() == self.event) || !has_gain {
            self.push_choice(Choice {
                order: Order::Advance,
                seconds: span,
                price: 0,
                science: 0,
                gain: 0,
            });
        }
    }
    fn commit(&mut self, c: Choice) {
        let earned = self.rate() * c.seconds;
        self.gross += earned;
        self.cash = self.cash + earned - c.price;
        self.science = self.science + self.science_rate() * c.seconds - c.science;
        self.now += c.seconds;
        match c.order {
            Order::Buy(i, n) => {
                self.levels[i] += n;
                if i == 3 {
                    self.first_robot.get_or_insert(self.now);
                }
            }
            Order::Prestige => {
                self.first_prestige.get_or_insert(self.now);
                self.stars += 1;
                self.levels = [0; N];
                self.cash = 0;
                self.science = 0;
            }
            Order::Advance => {}
        }
    }
}

impl Game for Factory {
    fn schema() -> serde_json::Value {
        Schema::new("idle_factory", "1.0")
            .all_capabilities()
            .planning(&["sample_hidden"])
            .setting(Setting::int("seconds", 60, 604800, 900))
            .setting(Setting::int("quota", 1, 2_000_000_000, 40000000))
            .entity(EntityType::new("factory", 1).fields([
                Field::float("remaining"),
                Field::float("to_shift"),
                Field::float("log_cash"),
                Field::float("log_science"),
                Field::float("log_rate"),
                Field::float("research_rate").scale(16.),
                Field::float("log_gross"),
                Field::float("log_quota"),
                Field::float("stars"),
                Field::float("base"),
                Field::float("log_horizon"),
            ]))
            .entity(EntityType::new("project", N).fields([
                Field::cat_size("kind", N),
                Field::float("level").scale(CAP as f64),
                Field::boolean("unlocked"),
                Field::cat_size("requires", N + 1),
                Field::float("required_level"),
                Field::float("log_price"),
                Field::float("log_science"),
                Field::float("log_output"),
                Field::float("children"),
            ]))
            .action(ActionType::new("buy").slot("project", "project"))
            .action(ActionType::new("prestige"))
            .action(ActionType::new("advance"))
            .action(ActionType::new("buy_five").slot("project", "project"))
            .action_fields([
                Field::float("seconds").scale(1800.),
                Field::float("count").scale(5.),
                Field::float("log_price"),
                Field::float("log_science"),
                Field::float("log_gain"),
                Field::float("log_wait"),
            ])
            .max_actions(2 * N + 2)
            .scalars([
                "gross",
                "decisions",
                "prestiges",
                "robots_at",
                "prestige_at",
                "progress",
            ])
            .build()
    }
    fn new(seed: u64, s: &Settings) -> Self {
        let mut rng = Rng::stream(seed, 0);
        let horizon = s.int("seconds") as u64;
        let mut g = Self {
            now: 0,
            horizon,
            quota: s.int("quota") as u64,
            event: horizon * (35 + rng.below(31) as u64) / 100,
            cash: 0,
            science: 0,
            gross: 0,
            base: 1 + rng.below(4) as u64,
            levels: [0; N],
            stars: 0,
            decisions: 0,
            first_robot: None,
            first_prestige: None,
            choices: [EMPTY_CHOICE; 2 * N + 2],
            n_choices: 0,
        };
        g.refresh();
        g
    }
    fn n_actions(&self) -> usize {
        self.n_choices
    }
    fn step(&mut self, a: usize) {
        self.decisions += 1;
        self.commit(self.choices[a]);
        self.refresh();
    }
    fn is_over(&self) -> bool {
        self.now == self.horizon
    }
    fn outcome(&self, out: &mut Outcome) {
        if self.gross >= self.quota {
            out.win(0)
        }
        out.set_scalars(
            0,
            &[
                self.gross as f32,
                self.decisions as f32,
                self.stars as f32,
                self.first_robot.unwrap_or(self.horizon) as f32,
                self.first_prestige.unwrap_or(self.horizon) as f32,
                (log(self.gross) / log(self.quota)).min(1.),
            ],
        );
    }
    fn encode(&self, f: &mut Frame) {
        let h = self.horizon as f32;
        f.entity(
            0,
            0,
            &[
                (self.horizon - self.now) as f32 / h,
                (self.next_event() - self.now) as f32 / h,
                log(self.cash),
                log(self.science),
                log(self.rate()),
                self.science_rate() as f32,
                log(self.gross),
                log(self.quota),
                self.stars as f32,
                self.base as f32,
                log(self.horizon),
            ],
        );
        for (i, p) in PROJECTS.iter().enumerate() {
            let (parent, n) = p.requires.unwrap_or((N, 0));
            f.entity(
                1,
                0,
                &[
                    i as f32,
                    self.levels[i] as f32,
                    self.unlocked(i) as u8 as f32,
                    parent as f32,
                    n as f32,
                    log(p.price << self.levels[i]),
                    log(p.science),
                    log(p.output),
                    CHILDREN[i],
                ],
            );
        }
        for c in self.choices() {
            let (ty, slot, n) = match c.order {
                Order::Buy(i, n) => (if n == 1 { 0 } else { 3 }, i as i32, n),
                Order::Prestige => (1, -1, 0),
                Order::Advance => (2, -1, 0),
            };
            f.action(
                ty,
                0,
                &[slot],
                &[
                    c.seconds as f32,
                    n as f32,
                    log(c.price),
                    log(c.science),
                    log(c.gain),
                    log(c.seconds),
                ],
            );
        }
    }
    // Every economic variable and the shift schedule are public.
    fn sample_hidden(&self, _rng: &mut Rng) -> Option<Self> {
        Some(self.clone())
    }
    fn reference_action(&self) -> Option<usize> {
        // Prioritize unlocks, then choose the shortest payback including time to save.
        self.choices()
            .iter()
            .enumerate()
            .min_by_key(|(_, c)| match c.order {
                Order::Buy(i, 1) if matches!(i, 1 | 3 | 5) || self.levels[i] < 2 => c.seconds,
                Order::Buy(_, _) => c.seconds + c.price / c.gain.max(1) + 10,
                Order::Prestige if self.horizon - self.now > 500 => 0,
                _ => u64::MAX,
            })
            .map(|(i, _)| i)
    }
    fn describe(&self) -> String {
        format!(
            "{}s/{}s gross {}/{} rate {} stars {} actions {:?}",
            self.now,
            self.horizon,
            self.gross,
            self.quota,
            self.rate(),
            self.stars,
            self.choices()
                .iter()
                .map(|c| match c.order {
                    Order::Buy(i, n) => format!("{} x{n} in {}s", PROJECTS[i].name, c.seconds),
                    o => format!("{o:?}"),
                })
                .collect::<Vec<_>>()
        )
    }
}
aa_sim::export_c_abi!(Factory);

#[cfg(test)]
mod tests {
    use super::*;

    fn start(seed: u64, seconds: u64) -> Factory {
        let settings = aa_sim::spec::<Factory>()
            .parse_settings(&format!(r#"{{"seconds":{seconds}}}"#))
            .unwrap();
        Factory::new(seed, &settings)
    }
    fn choose(g: &mut Factory, order: Order) {
        let index = g.choices().iter().position(|c| c.order == order).unwrap();
        g.step(index);
    }

    #[test]
    fn bulk_saves_past_cheaper_orders_and_unlocks_lab() {
        let mut g = start(3, 1800);
        assert!(!g.unlocked(1));
        let rate = g.rate();
        choose(&mut g, Order::Buy(0, 5));
        assert_eq!(g.now, 372_u64.div_ceil(rate));
        assert_eq!(g.cash, g.now * rate - 372);
        assert_eq!(g.decisions, 1);
        assert!(g.unlocked(1));
        choose(&mut g, Order::Buy(1, 1));
        let before = g.now;
        choose(&mut g, Order::Buy(2, 1));
        assert!(g.now >= before + 10);
        assert_eq!(g.science, g.now - before - 10);
    }

    #[test]
    fn shift_preempts_long_orders_once() {
        let mut g = start(4, 60);
        let rate = g.rate();
        assert!(!g.choices().iter().any(|c| c.order == Order::Buy(0, 5)));
        choose(&mut g, Order::Advance);
        assert_eq!(g.now, g.event);
        assert_eq!(g.gross, rate * g.event);
        assert_eq!(g.rate(), rate * 2);
    }

    #[test]
    fn prestige_preserves_lifetime_income() {
        let mut g = start(2, 1800);
        while !g.choices().iter().any(|c| c.order == Order::Prestige) {
            g.step(g.reference_action().unwrap());
        }
        let before = (g.now, g.gross);
        choose(&mut g, Order::Prestige);
        assert_eq!((g.now, g.gross), before);
        assert_eq!((g.cash, g.science, g.levels), (0, 0, [0; N]));
        assert_eq!(g.rate(), 2 * g.base);
    }

    #[test]
    fn quotes_match_execution_and_episodes_are_bounded() {
        for horizon in [60, 900, 604800] {
            for seed in 0..100 {
                let mut g = start(seed, horizon);
                let mut rng = Rng::stream(seed, 1);
                let mut advances = 0;
                while !g.is_over() {
                    assert!((1..=2 * N + 2).contains(&g.n_actions()));
                    let i = if seed % 2 == 0 {
                        g.reference_action().unwrap()
                    } else {
                        rng.below(g.n_actions() as u32) as usize
                    };
                    let c = g.choices[i];
                    let end = g.now + c.seconds;
                    let gross = g.gross + c.seconds * g.rate();
                    if c.order == Order::Advance {
                        advances += 1;
                    }
                    g.step(i);
                    assert_eq!((g.now, g.gross), (end, gross));
                    assert!(g.decisions <= 4 * (5 * CAP + 3) + 3 + 2);
                }
                assert_eq!(g.now, horizon);
                assert!(advances <= 2);
                assert_eq!(g.n_actions(), 0);
            }
        }
    }
}
