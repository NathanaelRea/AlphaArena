use super::*;

#[derive(Clone, Debug)]
pub struct Expedition {
    map: [[i32; 3]; 8],
    hp: i32,
    level: usize,
    power: i32,
    armor: i32,
    level_bonus: i32,
}
impl Scenario for Expedition {
    const GAME: &'static str = "expedition";
    const PLAYERS: usize = 1;
    const MOVES: &'static [&'static str] = &["forge", "fortify", "rest"];
    const FEATURES: &'static [&'static str] = &[
        "floor",
        "hp",
        "power",
        "armor",
        "beast",
        "guard",
        "archer",
        "difficulty",
    ];
    fn start(seed: u64, s: &Settings) -> Self {
        let mut r = Rng::new(seed);
        Self {
            map: std::array::from_fn(|_| std::array::from_fn(|_| r.range(1, 6))),
            hp: 15,
            level: 0,
            power: 1,
            armor: 0,
            level_bonus: s.int("difficulty") as i32,
        }
    }
    fn view(&self) -> Vec<i32> {
        let mut v = vec![self.level as i32, self.hp, self.power, self.armor];
        v.extend(self.map[self.level.min(7)]);
        v.push(self.level_bonus);
        v
    }
    fn apply(&mut self, a: usize) {
        let shield = match a {
            0 => self.power,
            1 => self.armor * 2,
            _ => self.armor + self.power / 2,
        };
        self.hp -=
            (self.map[self.level][a] + self.level_bonus + self.level as i32 / 3 - shield).max(0);
        if self.hp > 0 {
            match a {
                0 => self.power += 1,
                1 => self.armor += 1,
                _ => self.hp = (self.hp + 3).min(15),
            }
        }
        self.level += 1;
    }
    fn finished(&self) -> bool {
        self.level == 8 || self.hp <= 0
    }
    fn points(&self, _: usize) -> i32 {
        self.hp - 1
    }
    fn bot(&self) -> usize {
        (0..3)
            .max_by_key(|&m| {
                let mut g = self.clone();
                g.apply(m);
                g.hp * 2 + (g.power + g.armor * 2) * (8 - g.level as i32) / 2
            })
            .unwrap()
    }
}

#[derive(Clone, Debug)]
pub struct Territory {
    grid: [i32; 25],
    turn: usize,
    limit: usize,
    fort: usize,
}
impl Territory {
    fn adjacent(i: usize, j: usize) -> bool {
        i.abs_diff(j) == 5 || (i / 5 == j / 5 && i.abs_diff(j) == 1)
    }
    fn adjacent_count(&self, s: usize, i: usize) -> usize {
        (0..25)
            .filter(|&j| Self::adjacent(i, j) && self.grid[j] == s as i32)
            .count()
    }
}
impl Scenario for Territory {
    const GAME: &'static str = "territory";
    const PLAYERS: usize = 2;
    const MOVES: &'static [&'static str] = &[
        "a1", "b1", "c1", "d1", "e1", "a2", "b2", "c2", "d2", "e2", "a3", "b3", "c3", "d3", "e3",
        "a4", "b4", "c4", "d4", "e4", "a5", "b5", "c5", "d5", "e5", "pass",
    ];
    const FEATURES: &'static [&'static str] = &[
        "remaining",
        "fort",
        "a1",
        "b1",
        "c1",
        "d1",
        "e1",
        "a2",
        "b2",
        "c2",
        "d2",
        "e2",
        "a3",
        "b3",
        "c3",
        "d3",
        "e3",
        "a4",
        "b4",
        "c4",
        "d4",
        "e4",
        "a5",
        "b5",
        "c5",
        "d5",
        "e5",
    ];
    fn start(seed: u64, s: &Settings) -> Self {
        let mut grid = [-1; 25];
        grid[0] = 0;
        grid[24] = 1;
        Self {
            grid,
            turn: 0,
            limit: 12 + 6 * s.int("difficulty") as usize,
            fort: Rng::new(seed).range(6, 18) as usize,
        }
    }
    fn actor(&self) -> usize {
        self.turn % 2
    }
    fn view(&self) -> Vec<i32> {
        let mut v = vec![(self.limit - self.turn) as i32, self.fort as i32];
        v.extend(self.grid.map(|x| {
            if x < 0 {
                0
            } else if x == self.actor() as i32 {
                1
            } else {
                -1
            }
        }));
        v
    }
    fn legal(&self) -> Vec<usize> {
        let mut v: Vec<_> = (0..25)
            .filter(|&i| {
                self.grid[i] != self.actor() as i32
                    && self.adjacent_count(self.actor(), i) > usize::from(self.grid[i] >= 0)
            })
            .collect();
        if v.is_empty() {
            v.push(25);
        }
        v
    }
    fn apply(&mut self, a: usize) {
        if a < 25 {
            self.grid[a] = self.actor() as i32;
        }
        self.turn += 1;
    }
    fn finished(&self) -> bool {
        self.turn >= self.limit
    }
    fn points(&self, i: usize) -> i32 {
        self.grid.iter().filter(|&&x| x == i as i32).count() as i32
            + 4 * (self.grid[self.fort] == i as i32) as i32
    }
    fn bot(&self) -> usize {
        self.legal()
            .into_iter()
            .max_by_key(|&m| {
                if m == 25 {
                    0
                } else {
                    12 * (m == self.fort) as i32
                        + 8 * (self.grid[m] >= 0) as i32
                        + self.adjacent_count(1 - self.actor(), m) as i32
                        - (m / 5).abs_diff(self.fort / 5) as i32
                        - (m % 5).abs_diff(self.fort % 5) as i32
                }
            })
            .unwrap()
    }
}

#[derive(Clone, Debug)]
pub struct Supply {
    demand: [i32; 12],
    week: usize,
    stock: i32,
    cost: i32,
    pipeline: [i32; 2],
    level: i32,
}
impl Scenario for Supply {
    const GAME: &'static str = "supply";
    const PLAYERS: usize = 1;
    const MOVES: &'static [&'static str] = &["hold", "one", "two", "three", "four", "five", "six"];
    const FEATURES: &'static [&'static str] = &[
        "stock",
        "incoming",
        "next",
        "forecast",
        "cost",
        "remaining",
        "penalty",
    ];
    fn start(seed: u64, s: &Settings) -> Self {
        let mut r = Rng::new(seed);
        Self {
            demand: std::array::from_fn(|_| r.range(80, 520)),
            week: 0,
            stock: 500,
            cost: 0,
            pipeline: [0, 250],
            level: s.int("difficulty") as i32,
        }
    }
    fn view(&self) -> Vec<i32> {
        vec![
            self.stock,
            self.pipeline[0],
            self.pipeline[1],
            self.demand[self.week.min(11)] / 100 * 100,
            self.cost,
            12 - self.week as i32,
            self.level,
        ]
    }
    fn apply(&mut self, a: usize) {
        self.stock += self.pipeline[0] - self.demand[self.week];
        self.pipeline = [self.pipeline[1], 100 * a as i32];
        self.cost += self.stock.max(0) + (-self.stock).max(0) * (2 + self.level) + 15 * a as i32;
        self.week += 1;
    }
    fn finished(&self) -> bool {
        self.week == 12
    }
    fn points(&self, _: usize) -> i32 {
        4700 - self.cost
    }
    fn bot(&self) -> usize {
        if self.week >= 10 {
            return 0;
        }
        ((840 + self.view()[3] - self.stock - self.pipeline.iter().sum::<i32>()) / 100).clamp(0, 6)
            as usize
    }
}

/// Discrete-event real-time play. Tied deadlines are hidden commitments.
/// Both attacks resolve before any health checks.
#[derive(Clone, Debug)]
pub struct Arena {
    hp: [i32; 2],
    ready: [i32; 2],
    guard: [i32; 2],
    pending: Option<usize>,
    lag: i32,
}
impl Arena {
    fn resolve(&mut self, moves: [Option<usize>; 2]) {
        let now = self.ready[0].min(self.ready[1]);
        for (i, &m) in moves.iter().enumerate() {
            if let Some(a) = m {
                self.ready[i] += self.lag + [2, 5, 3][a];
                if a == 2 {
                    self.guard[i] = now + 4;
                }
            }
        }
        for (i, &m) in moves.iter().enumerate() {
            if let Some(a) = m {
                let other = 1 - i;
                self.hp[other] -= if self.guard[other] > now {
                    0
                } else {
                    [3, 7, 0][a]
                };
            }
        }
    }
}
impl Scenario for Arena {
    const GAME: &'static str = "arena";
    const PLAYERS: usize = 2;
    const PRIVATE: bool = true;
    const MOVES: &'static [&'static str] = &["jab", "smash", "guard"];
    const FEATURES: &'static [&'static str] = &[
        "hp",
        "their_hp",
        "ready",
        "their_ready",
        "guard",
        "their_guard",
        "lag",
    ];
    fn start(seed: u64, s: &Settings) -> Self {
        let mut r = Rng::new(seed);
        Self {
            hp: [20; 2],
            ready: [r.range(0, 2), r.range(0, 2)],
            guard: [0; 2],
            pending: None,
            lag: s.int("difficulty") as i32,
        }
    }
    fn actor(&self) -> usize {
        usize::from(self.pending.is_some() || self.ready[0] > self.ready[1])
    }
    fn view(&self) -> Vec<i32> {
        let i = self.actor();
        let j = 1 - i;
        vec![
            self.hp[i],
            self.hp[j],
            self.ready[i],
            self.ready[j],
            self.guard[i],
            self.guard[j],
            self.lag,
        ]
    }
    fn apply(&mut self, a: usize) {
        if let Some(b) = self.pending.take() {
            self.resolve([Some(b), Some(a)]);
        } else if self.ready[0] == self.ready[1] {
            self.pending = Some(a);
        } else {
            let mut moves = [None; 2];
            moves[self.actor()] = Some(a);
            self.resolve(moves);
        }
    }
    fn finished(&self) -> bool {
        self.hp.iter().any(|&x| x <= 0) || self.ready.iter().all(|&x| x >= 40)
    }
    fn points(&self, i: usize) -> i32 {
        self.hp[i].max(0)
    }
    fn bot(&self) -> usize {
        let i = self.actor();
        let j = 1 - i;
        if self.guard[j] > self.ready[i] {
            2
        } else if self.hp[j] <= 3 {
            0
        } else {
            1
        }
    }
    fn sample(&self, r: &mut Rng) -> Option<Self> {
        let mut g = self.clone();
        if g.pending.is_some() {
            g.pending = Some(r.below(3) as usize);
        }
        Some(g)
    }
}
