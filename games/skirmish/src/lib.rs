//! Relay Skirmish. See docs/skirmish.md for rules and evaluation pairs.
use aa_sim::schema::{ActionType, EntityType, Field, Schema, Setting};
use aa_sim::{Frame, Game, Key, Outcome, Rng, Settings};

const SIDE: usize = 5;
const N: usize = SIDE * SIDE;
const HP: u8 = 6;
const GOAL: u8 = 4;
const LIMIT: u8 = 32;
const RELAYS: [usize; 2] = [11, 13];
const BOTS: [&str; 6] = [
    "greedy",
    "reply",
    "tactical",
    "optimal",
    "optimal_reply",
    "optimal_greedy",
];
const OPTIMAL: usize = 3;

#[derive(Clone, Copy, Debug)]
struct Pilot {
    pos: usize,
    hp: u8,
    energy: u8,
    points: u8,
    braced: bool,
}

impl Pilot {
    fn new(pos: usize) -> Self {
        Self {
            pos,
            hp: HP,
            energy: 2,
            points: 0,
            braced: false,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Skirmish {
    walls: u32,
    cover: u32,
    pilots: [Pilot; 2],
    ply: u8,
    bot: usize,
    scoring: Scoring,
}

#[derive(Clone, Copy, Debug)]
enum Scoring {
    Standard,
    FreshBrace,
    Contested,
    Arrival,
    Channel,
    Exposed,
    Grounded,
    Circuit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Move {
    Step(usize),
    Dash(usize),
    Strike,
    Burst,
    Brace,
}

fn dist(a: usize, b: usize) -> usize {
    (a % SIDE).abs_diff(b % SIDE) + (a / SIDE).abs_diff(b / SIDE)
}

fn adjacent(pos: usize) -> impl Iterator<Item = usize> {
    [
        pos.wrapping_sub(SIDE),
        pos + SIDE,
        pos.wrapping_sub(1),
        pos + 1,
    ]
    .into_iter()
    .filter(move |&p| p < N && dist(pos, p) == 1)
}

fn pair(cell: usize) -> u32 {
    (1 << cell) | (1 << (N - 1 - cell))
}

impl Skirmish {
    fn generate(seed: u64, bot: usize) -> Self {
        // Adjacent even/odd evaluation seeds play the same layout from both seats.
        let mut rng = Rng::new(seed / 2);
        let start = rng.below(5) as usize;
        // Preserve the centre column and the relay row. Avoid trapping a corner spawn.
        let mut candidates = [5, 6, 8, 9];
        rng.shuffle(&mut candidates);
        let walls = pair(candidates[0]);
        let mut cells = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11];
        rng.shuffle(&mut cells);
        let cover = cells
            .into_iter()
            .filter(|&c| pair(c) & (walls | pair(start)) == 0)
            .take(3)
            .fold(0, |mask, c| mask | pair(c));
        Self {
            walls,
            cover,
            pilots: [Pilot::new(start), Pilot::new(N - 1 - start)],
            ply: 0,
            bot,
            scoring: Scoring::Standard,
        }
    }

    fn apply_opening(&mut self, opening: &str) {
        match opening {
            "standard" => {}
            "guard" => self.pilots[1].braced = true,
            "handicap" => self.pilots[0].hp = 5,
            "slow" => self.pilots[0].energy = 1,
            "relay_delay" | "burst_delay" | "both_delay" => {
                let relay = opening != "burst_delay";
                if self.moves().iter().any(|m| match m {
                    Move::Dash(p) => relay && RELAYS.contains(p),
                    Move::Burst => !relay,
                    _ => false,
                }) {
                    self.pilots[0].energy = 1;
                    if opening == "both_delay" {
                        self.pilots[1].energy = 1;
                    }
                }
            }
            _ => unreachable!(),
        }
    }

    // A shot can follow any shortest orthogonal path to its target.
    fn clear_path(&self, from: usize, to: usize) -> bool {
        from == to
            || adjacent(from).any(|p| {
                self.walls & (1u32 << p) == 0u32
                    && dist(p, to) < dist(from, to)
                    && self.clear_path(p, to)
            })
    }

    fn moves(&self) -> Vec<Move> {
        if self.is_over() {
            return Vec::new();
        }
        let me = self.pilots[self.to_play()];
        let target = self.pilots[1 - self.to_play()].pos;
        let open = |p: usize| p != target && self.walls & (1u32 << p) == 0u32;
        let mut moves = Vec::with_capacity(11);
        for p in adjacent(me.pos).filter(|&p| open(p)) {
            moves.push(Move::Step(p));
            let q = (2 * p).wrapping_sub(me.pos);
            if me.energy == 2 && q < N && dist(p, q) == 1 && open(q) {
                moves.push(Move::Dash(q));
            }
        }
        let range = dist(me.pos, target);
        if range <= 4 && self.clear_path(me.pos, target) {
            if range <= 3 {
                moves.push(Move::Strike);
            }
            if me.energy == 2 {
                moves.push(Move::Burst);
            }
        }
        moves.push(Move::Brace);
        moves
    }

    fn after(mut self, m: Move) -> Self {
        let seat = self.to_play();
        let mut me = self.pilots[seat];
        let foe = &mut self.pilots[1 - seat];
        let scores = match m {
            Move::Step(_) => true,
            Move::Dash(_) => !matches!(self.scoring, Scoring::Grounded | Scoring::Circuit),
            Move::Strike | Move::Burst => false,
            Move::Brace => match self.scoring {
                Scoring::Standard | Scoring::Exposed | Scoring::Grounded | Scoring::Circuit => true,
                Scoring::Channel => me.energy > 0,
                Scoring::FreshBrace => !me.braced,
                Scoring::Contested => !me.braced || dist(me.pos, foe.pos) > 2,
                Scoring::Arrival => false,
            },
        };
        let relay_brace = m == Move::Brace && RELAYS.contains(&me.pos);
        me.braced = m == Move::Brace
            && !(relay_brace && matches!(self.scoring, Scoring::Exposed | Scoring::Circuit));
        me.energy = if matches!(m, Move::Burst | Move::Dash(_)) {
            0
        } else if relay_brace && scores && matches!(self.scoring, Scoring::Channel) {
            me.energy - 1
        } else {
            (me.energy + 1).min(2)
        };
        match m {
            Move::Step(p) | Move::Dash(p) => me.pos = p,
            Move::Strike | Move::Burst => {
                let damage: u8 = if m == Move::Burst || dist(me.pos, foe.pos) == 1 {
                    3
                } else if self.cover & (1 << foe.pos) != 0 {
                    1
                } else {
                    2
                };
                foe.hp = foe.hp.saturating_sub((damage - foe.braced as u8).max(1));
            }
            Move::Brace => {}
        }
        me.points += (RELAYS.contains(&me.pos) && scores) as u8;
        self.pilots[seat] = me;
        self.ply += 1;
        self
    }

    fn rank(&self, seat: usize) -> (bool, u8, u8) {
        let p = self.pilots[seat];
        (p.hp > 0, p.points, p.hp)
    }

    fn value(&self, seat: usize) -> i32 {
        if self.is_over() {
            return match self.rank(seat).cmp(&self.rank(1 - seat)) {
                std::cmp::Ordering::Less => -10000 + i32::from(self.ply),
                std::cmp::Ordering::Equal => 0,
                std::cmp::Ordering::Greater => 10000 - i32::from(self.ply),
            };
        }
        let rate = |p: Pilot| {
            let nearest = RELAYS.map(|r| dist(p.pos, r)).into_iter().min().unwrap();
            30 * p.hp as i32
                + [12, 55, 88][self.bot] * p.points as i32
                + 4 * p.energy as i32
                + 9 * ((self.cover >> p.pos) & 1) as i32
                - [7, 18, 30][self.bot] * nearest as i32
        };
        rate(self.pilots[seat]) - rate(self.pilots[1 - seat])
    }

    // Negamax at a fixed horizon, with stable action order for ties.
    fn best(&self, depth: usize) -> (i32, Option<usize>) {
        if depth == 0 || self.is_over() {
            return (self.value(self.to_play()), None);
        }
        let mut best = (i32::MIN, None);
        for (i, m) in self.moves().into_iter().enumerate() {
            let score = -self.after(m).best(depth - 1).0;
            if score > best.0 {
                best = (score, Some(i));
            }
        }
        best
    }
}

impl Game for Skirmish {
    fn schema() -> serde_json::Value {
        Schema::new("skirmish", "1.0")
            .all_capabilities()
            .players(2, 2)
            .planning(&["sample_hidden", "state_key", "observation_key"])
            .setting(Setting::cat("bot", &BOTS, "reply"))
            .setting(Setting::cat(
                "scoring",
                &[
                    "standard",
                    "fresh_brace",
                    "arrival",
                    "contested",
                    "channel",
                    "exposed",
                    "grounded",
                    "circuit",
                ],
                "standard",
            ))
            .setting(Setting::cat(
                "opening",
                &[
                    "standard",
                    "guard",
                    "handicap",
                    "slow",
                    "relay_delay",
                    "burst_delay",
                    "both_delay",
                ],
                "standard",
            ))
            .entity(EntityType::new("match_state", 1).fields([
                Field::float("remaining").scale(LIMIT as f64),
                Field::boolean("first"),
            ]))
            .entity(EntityType::new("pilot", 2).fields([
                Field::boolean("mine"),
                Field::reference("location", "cell"),
                Field::float("hp").scale(HP as f64),
                Field::float("energy").scale(2.0),
                Field::float("points").scale(GOAL as f64),
                Field::boolean("braced"),
            ]))
            .entity(EntityType::new("cell", N).fields([
                Field::cat_size("x", SIDE),
                Field::cat_size("y", SIDE),
                Field::boolean("wall"),
                Field::boolean("cover"),
                Field::boolean("relay"),
                Field::cat_size("occupant", 3),
            ]))
            .action(ActionType::new("step").slot("target", "cell"))
            .action(ActionType::new("dash").slot("target", "cell"))
            .action(ActionType::new("strike").slot("target", "cell"))
            .action(ActionType::new("burst").slot("target", "cell"))
            .action(ActionType::new("brace").slot("target", "cell"))
            .max_actions(11)
            .scalars(["plies", "hp", "points", "knockout", "capture", "limit"])
            .build()
    }

    fn new(seed: u64, s: &Settings) -> Self {
        // Apply the rule after layout generation to preserve paired comparisons.
        let mut game = Self::generate(seed, s.cat("bot"));
        game.apply_opening(s.cat_name("opening"));
        game.scoring = match s.cat_name("scoring") {
            "standard" => Scoring::Standard,
            "fresh_brace" => Scoring::FreshBrace,
            "arrival" => Scoring::Arrival,
            "contested" => Scoring::Contested,
            "channel" => Scoring::Channel,
            "exposed" => Scoring::Exposed,
            "grounded" => Scoring::Grounded,
            "circuit" => Scoring::Circuit,
            _ => unreachable!(),
        };
        game
    }
    fn to_play(&self) -> usize {
        self.ply as usize % 2
    }
    fn n_actions(&self) -> usize {
        self.moves().len()
    }
    fn step(&mut self, a: usize) {
        *self = self.after(self.moves()[a]);
    }
    fn is_over(&self) -> bool {
        self.ply >= LIMIT || self.pilots.iter().any(|p| p.hp == 0 || p.points == GOAL)
    }
    fn outcome(&self, out: &mut Outcome) {
        match self.rank(0).cmp(&self.rank(1)) {
            std::cmp::Ordering::Greater => out.win(0),
            std::cmp::Ordering::Less => out.win(1),
            std::cmp::Ordering::Equal => out.share(&[0, 1]),
        }
        let knockout = self.pilots.iter().any(|p| p.hp == 0);
        let capture = !knockout && self.pilots.iter().any(|p| p.points == GOAL);
        for (seat, p) in self.pilots.iter().enumerate() {
            out.set_scalars(
                seat,
                &[
                    self.ply as f32,
                    p.hp as f32,
                    p.points as f32,
                    knockout as u8 as f32,
                    capture as u8 as f32,
                    (!knockout && !capture) as u8 as f32,
                ],
            );
        }
    }

    fn encode(&self, f: &mut Frame) {
        let seat = self.to_play();
        let me = self.pilots[seat];
        let foe = self.pilots[1 - seat];
        // Rotate the board so every pilot starts on the top row.
        let view = |c| if seat == 0 { c } else { N - 1 - c };
        f.set_to_play(seat);
        f.entity(0, 0, &[(LIMIT - self.ply) as f32, (seat == 0) as u8 as f32]);
        for (i, p) in [me, foe].into_iter().enumerate() {
            f.entity(
                1,
                0,
                &[
                    (i == 0) as u8 as f32,
                    view(p.pos) as f32,
                    p.hp as f32,
                    p.energy as f32,
                    p.points as f32,
                    p.braced as u8 as f32,
                ],
            );
        }
        for i in 0..N {
            let c = view(i);
            let occupant = if me.pos == c {
                1.0
            } else if foe.pos == c {
                2.0
            } else {
                0.0
            };
            f.entity(
                2,
                0,
                &[
                    (i % SIDE) as f32,
                    (i / SIDE) as f32,
                    (self.walls >> c & 1) as f32,
                    (self.cover >> c & 1) as f32,
                    RELAYS.contains(&c) as u8 as f32,
                    occupant,
                ],
            );
        }
        for m in self.moves() {
            let (kind, target) = match m {
                Move::Step(p) => (0, p),
                Move::Dash(p) => (1, p),
                Move::Strike => (2, foe.pos),
                Move::Burst => (3, foe.pos),
                Move::Brace => (4, me.pos),
            };
            f.action(kind, 0, &[view(target) as i32], &[]);
        }
    }

    fn reference_action(&self) -> Option<usize> {
        if self.bot >= OPTIMAL {
            solver::optimal_action(*self)
        } else {
            self.best(self.bot + 1).1
        }
    }
    fn describe(&self) -> String {
        let mut s = format!("ply {} to play {}\n", self.ply, self.to_play());
        for c in 0..N {
            s.push(if self.walls >> c & 1 == 1 {
                '#'
            } else if self.cover >> c & 1 == 1 {
                '+'
            } else {
                '.'
            });
            s.push(if self.pilots[0].pos == c {
                'A'
            } else if self.pilots[1].pos == c {
                'B'
            } else if RELAYS.contains(&c) {
                'R'
            } else {
                ' '
            });
            if c % SIDE == SIDE - 1 {
                s.push('\n');
            }
        }
        s.push_str(&format!("{:?}", self.pilots));
        s
    }
    fn sample_hidden(&self, _: &mut Rng) -> Option<Self> {
        Some(*self)
    }
    fn state_key(&self) -> u64 {
        Key::new().debug(self).finish()
    }
    fn observation_key(&self) -> u64 {
        self.state_key()
    }
}

aa_sim::export_c_abi!(Skirmish);

#[cfg(test)]
mod tests;

pub mod solver;
