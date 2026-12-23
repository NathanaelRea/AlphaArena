use super::*;

#[derive(Clone, Debug)]
pub struct Dice {
    cash: i32,
    engines: i32,
    combo: i32,
    turn: usize,
    rolls: [i32; 10],
    bonus: i32,
    goal: i32,
    refund: i32,
    cost: i32,
}
impl Scenario for Dice {
    const GAME: &'static str = "dice";
    const PLAYERS: usize = 1;
    const FEATURES: &'static [&'static str] = &[
        "cash",
        "engines",
        "combo",
        "remaining",
        "die",
        "lucky",
        "target",
        "refund",
        "cost",
    ];
    const MOVES: &'static [&'static str] = &["harvest", "build", "link", "recycle"];
    fn settings(s: Schema) -> Schema {
        s.setting(Setting::int("refund", 0, 16, 2))
            .setting(Setting::int("cost", 2, 7, 4))
    }
    fn start(seed: u64, s: &Settings) -> Self {
        let mut r = Rng::new(seed);
        Self {
            cash: 5,
            engines: 0,
            combo: 0,
            turn: 0,
            rolls: std::array::from_fn(|_| r.range(1, 6)),
            bonus: r.range(1, 6),
            goal: 48 + 10 * s.int("difficulty") as i32,
            refund: s.int("refund") as i32,
            cost: s.int("cost") as i32,
        }
    }
    fn view(&self) -> Vec<i32> {
        vec![
            self.cash,
            self.engines,
            self.combo,
            10 - self.turn as i32,
            self.rolls[self.turn.min(9)],
            self.bonus,
            self.goal,
            self.refund,
            self.cost,
        ]
    }
    fn legal(&self) -> Vec<usize> {
        let mut v = vec![0];
        if self.cash >= self.cost {
            v.push(1);
        }
        if self.engines > 0 {
            if self.cash >= 3 && self.combo < 2 {
                v.push(2);
            }
            v.push(3);
        }
        v
    }
    fn apply(&mut self, a: usize) {
        let die = self.rolls[self.turn];
        match a {
            0 => {
                self.cash +=
                    die + self.engines * (2 + self.combo) + if die == self.bonus { 4 } else { 0 }
            }
            1 => {
                self.cash -= self.cost;
                self.engines += 1;
            }
            2 => {
                self.cash -= 3;
                self.combo += 1;
            }
            _ => {
                self.cash += self.refund;
                self.engines -= 1;
            }
        }
        self.turn += 1;
    }
    fn finished(&self) -> bool {
        self.turn == 10
    }
    fn points(&self, _: usize) -> i32 {
        self.cash - self.goal
    }
    fn bot(&self) -> usize {
        let die = self.rolls[self.turn];
        if self.refund > self.cost + 7 && self.engines > 0 {
            return 3;
        }
        if self.turn < 5
            && self.cash >= self.cost
            && (die <= 4 || self.turn == 0)
            && die != self.bonus
        {
            return 1;
        }
        if self.engines >= 2 && self.turn < 6 && self.legal().contains(&2) && die <= 3 {
            return 2;
        }
        0
    }
}
