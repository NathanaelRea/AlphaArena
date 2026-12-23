use super::*;

/// Pay your own bid. Publish both bids and realized profits after both commit.
/// The one-round game has two equally likely values, 1 and 3, and fair ties.
#[derive(Clone, Debug)]
pub struct Auction {
    rounds: i32,
    turn: usize,
    values: [i32; 2],
    sealed: usize,
    profits: [i32; 2],
    previous: [i32; 2],
    sums: [i32; 2],
    rng: Rng,
    level: i32,
}

impl Auction {
    fn draw(&mut self) {
        self.values = [self.rng.range(0, 1) * 2 + 1, self.rng.range(0, 1) * 2 + 1];
    }
    fn settle(&mut self, bids: [usize; 2], tie: usize) {
        let winner = if bids[0] == bids[1] {
            tie
        } else {
            usize::from(bids[0] < bids[1])
        };
        self.profits[winner] += self.values[winner] - bids[winner] as i32;
        self.previous = bids.map(|x| x as i32);
        for (i, b) in bids.iter().enumerate() {
            self.sums[i] += *b as i32;
        }
    }
}

impl Scenario for Auction {
    const GAME: &'static str = "auction";
    const PLAYERS: usize = 2;
    const PRIVATE: bool = true;
    const MOVES: &'static [&'static str] = &["pass", "bid_one", "bid_two", "bid_three", "bid_four"];
    const FEATURES: &'static [&'static str] = &[
        "round",
        "remaining",
        "value",
        "profit",
        "rival_profit",
        "bid",
        "rival_bid",
        "total",
        "rival_total",
        "difficulty",
    ];
    fn settings(s: Schema) -> Schema {
        s.setting(Setting::int("rounds", 1, 32, 6))
    }
    fn start(seed: u64, s: &Settings) -> Self {
        let mut g = Self {
            rounds: s.int("rounds") as i32,
            turn: 0,
            values: [0; 2],
            sealed: 0,
            profits: [0; 2],
            previous: [-1; 2],
            sums: [0; 2],
            rng: Rng::new(seed),
            level: s.int("difficulty") as i32,
        };
        g.draw();
        g
    }
    fn actor(&self) -> usize {
        self.turn % 2
    }
    fn view(&self) -> Vec<i32> {
        let i = self.actor();
        let j = 1 - i;
        let k = (self.turn / 2) as i32;
        vec![
            k,
            self.rounds - k,
            self.values[i],
            self.profits[i],
            self.profits[j],
            self.previous[i],
            self.previous[j],
            self.sums[i],
            self.sums[j],
            self.level,
        ]
    }
    fn legal(&self) -> Vec<usize> {
        (0..2 + self.level as usize).collect()
    }
    fn apply(&mut self, a: usize) {
        if self.actor() == 0 {
            self.sealed = a;
        } else {
            let tie = self.rng.below(2) as usize;
            self.settle([self.sealed, a], tie);
            self.sealed = 0;
            self.draw();
        }
        self.turn += 1;
    }
    fn points(&self, i: usize) -> i32 {
        self.profits[i]
    }
    fn finished(&self) -> bool {
        self.turn == 2 * self.rounds as usize
    }
    fn bot(&self) -> usize {
        let i = self.actor();
        if self.values[i] == 1 {
            return 0;
        }
        if self.turn >= 4 && self.sums[1 - i] == 0 {
            1
        } else {
            2
        }
    }
    fn sample(&self, r: &mut Rng) -> Option<Self> {
        let mut g = self.clone();
        g.values[1 - self.actor()] = r.range(0, 1) * 2 + 1;
        g.rng = Rng::new(r.next_u64());
        if self.actor() == 1 {
            // Prior for an unknown bidder, independent of the true commitment.
            g.sealed = r.below(self.legal().len() as u32) as usize;
        }
        Some(g)
    }
}

#[test]
fn exact_one_round_minimax_and_independent_payoffs() {
    let s = aa_sim::spec::<Adapter<Auction>>()
        .parse_settings(r#"{"rounds":1}"#)
        .unwrap();
    let mut g = Auction::start(1, &s);
    let mut minimum = 16;
    for low in 0..3 {
        for high in 0..3 {
            let mut total = 0;
            for x in 0..2 {
                for y in 0..2 {
                    for coin in 0..2 {
                        let bids = [2 * x, [low, high][y]];
                        g.profits = [0; 2];
                        g.values = [1 + 2 * x as i32, 1 + 2 * y as i32];
                        g.settle(bids, coin);
                        let d = bids[0].cmp(&bids[1]).then(if coin == 0 {
                            std::cmp::Ordering::Greater
                        } else {
                            std::cmp::Ordering::Less
                        });
                        let payoff = if d.is_gt() {
                            1
                        } else {
                            -(1 + 2 * y as i32 - bids[1] as i32).signum()
                        };
                        assert_eq!((g.profits[0] - g.profits[1]).signum(), payoff);
                        total += 1 + payoff;
                    }
                }
            }
            minimum = minimum.min(total);
        }
    }
    assert_eq!(minimum, 8); // score 8/16. Seat symmetry gives the matching upper bound.
}
