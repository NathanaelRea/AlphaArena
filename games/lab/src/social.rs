use super::*;

#[derive(Clone, Debug)]
pub struct Council {
    spy: usize,
    clues: [usize; 3],
    claims: [i32; 3],
    votes: [i32; 3],
    turn: usize,
    noise: u32,
}
impl Council {
    fn clue(spy: usize, i: usize, noise: u32, r: &mut Rng) -> usize {
        if spy == i || r.below(6) < noise {
            (i + 1 + r.below(2) as usize) % 3
        } else {
            spy
        }
    }
}
impl Scenario for Council {
    const GAME: &'static str = "council";
    const PLAYERS: usize = 3;
    const PRIVATE: bool = true;
    const MOVES: &'static [&'static str] = &["accuse_zero", "accuse_one", "accuse_two"];
    const FEATURES: &'static [&'static str] = &[
        "spy",
        "clue",
        "vote",
        "claim_zero",
        "claim_one",
        "claim_two",
        "noise",
    ];
    fn start(seed: u64, s: &Settings) -> Self {
        let mut r = Rng::new(seed);
        let spy = r.below(3) as usize;
        let noise = s.int("difficulty") as u32;
        Self {
            spy,
            clues: std::array::from_fn(|i| Self::clue(spy, i, noise, &mut r)),
            noise,
            claims: [-1; 3],
            votes: [0; 3],
            turn: 0,
        }
    }
    fn actor(&self) -> usize {
        self.turn % 3
    }
    fn view(&self) -> Vec<i32> {
        let mut v = vec![
            (self.actor() == self.spy) as i32,
            self.clues[self.actor()] as i32,
            (self.turn >= 3) as i32,
        ];
        v.extend(self.claims);
        v.push(self.noise as i32);
        v
    }
    fn legal(&self) -> Vec<usize> {
        (0..3).filter(|&i| i != self.actor()).collect()
    }
    fn apply(&mut self, a: usize) {
        if self.turn < 3 {
            self.claims[self.turn] = a as i32;
        } else {
            self.votes[a] += 1;
        }
        self.turn += 1;
    }
    fn finished(&self) -> bool {
        self.turn >= 6
    }
    fn points(&self, i: usize) -> i32 {
        ((self.votes[self.spy] < 2) == (self.spy == i)) as i32
    }
    fn bot(&self) -> usize {
        let clue = self.clues[self.actor()];
        if self.actor() == self.spy {
            return self
                .legal()
                .into_iter()
                .max_by_key(|&m| self.claims.iter().filter(|&&a| a == m as i32).count())
                .unwrap();
        }
        if self.turn >= 3 {
            for m in self.legal() {
                if self.claims.iter().filter(|&&a| a == m as i32).count() >= 2 {
                    return m;
                }
            }
        }
        clue
    }
    fn sample(&self, r: &mut Rng) -> Option<Self> {
        let mut g = self.clone();
        let seat = self.actor();
        if seat != self.spy {
            let clue = self.clues[seat];
            g.spy = if r.below(12) < self.noise {
                3 - seat - clue
            } else {
                clue
            };
        }
        for i in self.legal() {
            g.clues[i] = Self::clue(g.spy, i, g.noise, r);
        }
        g.votes = [0; 3];
        for i in 3..self.turn {
            g.votes[(i + 1 + r.below(2) as usize) % 3] += 1;
        }
        Some(g)
    }
}

#[derive(Clone, Debug)]
pub struct Workers {
    round: usize,
    slot: usize,
    stock: [i32; 2],
    coins: [i32; 2],
    used: [bool; 5],
    yields: [i32; 5],
    price: i32,
}
impl Scenario for Workers {
    const GAME: &'static str = "workers";
    const PLAYERS: usize = 2;
    const MOVES: &'static [&'static str] = &["quarry", "mine", "mint", "market", "workshop"];
    const FEATURES: &'static [&'static str] = &[
        "round",
        "slot",
        "stock",
        "rival_stock",
        "coins",
        "rival_coins",
        "supply",
        "price",
        "quarry",
        "mine",
        "mint",
        "market",
        "workshop",
    ];
    fn start(seed: u64, s: &Settings) -> Self {
        let mut r = Rng::new(seed);
        Self {
            round: 0,
            slot: 0,
            stock: [1; 2],
            coins: [0; 2],
            used: [false; 5],
            yields: std::array::from_fn(|_| r.range(2, 5)),
            price: 1 + s.int("difficulty") as i32,
        }
    }
    fn actor(&self) -> usize {
        (self.round + self.slot) % 2
    }
    fn view(&self) -> Vec<i32> {
        let i = self.actor();
        let mut v = vec![
            self.round as i32,
            self.slot as i32,
            self.stock[i],
            self.stock[1 - i],
            self.coins[i],
            self.coins[1 - i],
            self.yields[self.round.min(4)],
            self.price,
        ];
        v.extend(self.used.map(|b| b as i32));
        v
    }
    fn legal(&self) -> Vec<usize> {
        (0..5).filter(|&m| !self.used[m]).collect()
    }
    fn apply(&mut self, a: usize) {
        self.used[a] = true;
        let i = self.actor();
        match a {
            0 => self.stock[i] += self.yields[self.round],
            1 => {
                self.stock[i] += 1;
                self.coins[i] += 2;
            }
            2 => self.coins[i] += 4,
            3 => {
                self.coins[i] += self.stock[i] * self.price;
                self.stock[i] = 0;
            }
            _ => {
                let n = self.stock[i].min(2);
                self.stock[i] -= n;
                self.coins[i] += 4 * n;
            }
        }
        self.slot += 1;
        if self.slot == 4 {
            self.round += 1;
            self.slot = 0;
            self.used = [false; 5];
        }
    }
    fn finished(&self) -> bool {
        self.round >= 5
    }
    fn points(&self, i: usize) -> i32 {
        self.coins[i] + self.stock[i]
    }
    fn bot(&self) -> usize {
        let n = self.stock[self.actor()];
        self.legal()
            .into_iter()
            .max_by_key(|&m| {
                [
                    self.yields[self.round] * 2,
                    3,
                    4,
                    n * self.price,
                    4 * n.min(2),
                ][m]
            })
            .unwrap()
    }
}

/// Each pick passes the two unchosen cards to the other player for one pick.
#[derive(Clone, Debug)]
pub struct Draft {
    turn: usize,
    packs: [[usize; 3]; 6],
    pile: [[i32; 3]; 2],
    removed: usize,
    bonus: i32,
}
impl Scenario for Draft {
    const GAME: &'static str = "draft";
    const PLAYERS: usize = 2;
    const MOVES: &'static [&'static str] = &["left", "middle", "right"];
    const FEATURES: &'static [&'static str] = &[
        "round",
        "bonus",
        "a",
        "b",
        "c",
        "red",
        "blue",
        "gold",
        "their_red",
        "their_blue",
        "their_gold",
    ];
    fn start(seed: u64, s: &Settings) -> Self {
        let mut r = Rng::new(seed);
        Self {
            turn: 0,
            packs: std::array::from_fn(|_| std::array::from_fn(|_| r.below(3) as usize)),
            pile: [[0; 3]; 2],
            removed: 3,
            bonus: s.int("difficulty") as i32,
        }
    }
    fn actor(&self) -> usize {
        (self.turn / 2 + self.turn) % 2
    }
    fn view(&self) -> Vec<i32> {
        let mut v = vec![self.turn as i32, self.bonus];
        v.extend(self.packs[(self.turn / 2).min(5)].map(|k| k as i32));
        v.extend(self.pile[self.actor()]);
        v.extend(self.pile[1 - self.actor()]);
        v
    }
    fn legal(&self) -> Vec<usize> {
        (0..3).filter(|&i| i != self.removed).collect()
    }
    fn apply(&mut self, a: usize) {
        let card = self.packs[self.turn / 2][a];
        let i = self.actor();
        self.pile[i][card] += 1;
        self.removed = if self.turn.is_multiple_of(2) { a } else { 3 };
        self.turn += 1;
    }
    fn finished(&self) -> bool {
        self.turn == 12
    }
    fn points(&self, i: usize) -> i32 {
        let [r, b, g] = self.pile[i];
        r * b * self.bonus + g * (g + 1) / 2
    }
    fn bot(&self) -> usize {
        let i = self.actor();
        self.legal()
            .into_iter()
            .max_by_key(|&m| {
                let mut g = self.clone();
                g.apply(m);
                let score = g.points(i);
                let reply = if self.turn.is_multiple_of(2) {
                    g.legal()
                        .into_iter()
                        .map(|a| {
                            let mut h = g.clone();
                            h.apply(a);
                            h.points(1 - i)
                        })
                        .max()
                        .unwrap()
                } else {
                    0
                };
                score * 2 - reply
            })
            .unwrap()
    }
}
