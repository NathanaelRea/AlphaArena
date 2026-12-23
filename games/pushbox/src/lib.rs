//! One crate, one loading dock and a bounded delivery time. See docs/pushbox.md.
use aa_sim::schema::{ActionType, EntityType, Field, Schema, Setting};
use aa_sim::{Frame, Game, Key, Outcome, Rng, Settings};
use std::sync::Arc;

const SIDE: usize = 5;
const N: usize = SIDE * SIDE;
const INF: u16 = u16::MAX;
const DIRS: [&str; 4] = ["north", "south", "west", "east"];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Position {
    worker: usize,
    cargo: usize,
}

impl Position {
    fn index(self) -> usize {
        self.worker * N + self.cargo
    }
}

struct Board {
    walls: u32,
    dock: usize,
}

impl Board {
    fn neighbor(&self, cell: usize, dir: usize) -> Option<usize> {
        let to = match dir {
            0 if cell >= SIDE => cell - SIDE,
            1 if cell + SIDE < N => cell + SIDE,
            2 if !cell.is_multiple_of(SIDE) => cell - 1,
            3 if cell % SIDE < SIDE - 1 => cell + 1,
            _ => return None,
        };
        (self.walls & (1 << to) == 0).then_some(to)
    }

    fn moves(&self, pos: Position) -> impl Iterator<Item = (usize, Position)> {
        (0..4).filter_map(move |dir| {
            let worker = self.neighbor(pos.worker, dir)?;
            let cargo = if worker == pos.cargo {
                self.neighbor(pos.cargo, dir)?
            } else {
                pos.cargo
            };
            Some((dir, Position { worker, cargo }))
        })
    }

    // Multi-source BFS from all deliveries. A reverse step can walk or pull the crate
    // from ahead of the worker. Pulling is only ever used in the level generator.
    fn solve(&self) -> ([u16; N * N], Vec<Position>) {
        let mut dist = [INF; N * N];
        let mut queue = Vec::with_capacity(N * N);
        let add = |p: Position, depth, queue: &mut Vec<Position>, dist: &mut [u16; N * N]| {
            if dist[p.index()] == INF {
                dist[p.index()] = depth;
                queue.push(p);
            }
        };
        for worker in 0..N {
            if worker != self.dock && self.walls & (1 << worker) == 0 {
                add(
                    Position {
                        worker,
                        cargo: self.dock,
                    },
                    0,
                    &mut queue,
                    &mut dist,
                );
            }
        }
        let mut i = 0;
        while i < queue.len() {
            let pos = queue[i];
            let depth = dist[pos.index()] + 1;
            i += 1;
            for dir in 0..4 {
                let Some(worker) = self.neighbor(pos.worker, dir) else {
                    continue;
                };
                if worker == pos.cargo {
                    continue;
                }
                add(
                    Position {
                        worker,
                        cargo: pos.cargo,
                    },
                    depth,
                    &mut queue,
                    &mut dist,
                );
                if self.neighbor(pos.worker, dir ^ 1) == Some(pos.cargo) {
                    add(
                        Position {
                            worker,
                            cargo: pos.worker,
                        },
                        depth,
                        &mut queue,
                        &mut dist,
                    );
                }
            }
        }
        (dist, queue)
    }
}

#[derive(Clone)]
pub struct Pushbox {
    board: Arc<Board>,
    dist: Arc<[u16; N * N]>,
    pos: Position,
    distance: u16,
    slack: u16,
    steps: u16,
    pushes: u16,
}

impl Pushbox {
    fn generate(seed: u64, distance: u16, slack: u16) -> Self {
        let mut rng = Rng::new(seed);
        let mut cells: [usize; N] = std::array::from_fn(|i| i);
        for attempt in 0..=64 {
            rng.shuffle(&mut cells);
            let board = if attempt < 64 {
                Board {
                    walls: (1 << cells[0]) | (1 << cells[1]) | (1 << cells[2]),
                    dock: cells[3],
                }
            } else {
                Self::fallback()
            };
            let (dist, queue) = board.solve();
            let start = queue.partition_point(|p| dist[p.index()] < distance);
            let end = queue.partition_point(|p| dist[p.index()] <= distance);
            if end > start {
                let pos = queue[start + rng.below((end - start) as u32) as usize];
                return Self {
                    board: Arc::new(board),
                    dist: Arc::new(dist),
                    pos,
                    distance,
                    slack,
                    steps: 0,
                    pushes: 0,
                };
            }
        }
        unreachable!("fallback supports every configured distance")
    }

    fn fallback() -> Board {
        Board {
            walls: (1 << 2) | (1 << 9) | (1 << 22),
            dock: 0,
        }
    }

    fn remaining(&self) -> u16 {
        self.distance + self.slack - self.steps
    }
}

impl Game for Pushbox {
    fn schema() -> serde_json::Value {
        let mut s = Schema::new("pushbox", "1.0")
            .all_capabilities()
            .planning(&["sample_hidden", "state_key", "observation_key"])
            .setting(Setting::int("distance", 1, 12, 6))
            .setting(Setting::int("slack", 0, 32, 6))
            .entity(EntityType::new("delivery", 1).fields([
                Field::float("distance").scale(12.0),
                Field::float("slack").scale(32.0),
                Field::float("remaining").scale(44.0),
            ]))
            .entity(EntityType::new("cell", N).fields([
                Field::cat_size("x", SIDE),
                Field::cat_size("y", SIDE),
                Field::boolean("wall"),
                Field::boolean("dock"),
                Field::boolean("cargo"),
                Field::boolean("worker"),
            ]));
        for dir in DIRS {
            s = s.action(ActionType::new(dir).slot("destination", "cell"));
        }
        s.max_actions(4)
            .scalars(["steps", "pushes", "deadlock", "timeout"])
            .build()
    }

    fn new(seed: u64, settings: &Settings) -> Self {
        Self::generate(
            seed,
            settings.int("distance") as u16,
            settings.int("slack") as u16,
        )
    }

    fn n_actions(&self) -> usize {
        if self.is_over() {
            0
        } else {
            self.board.moves(self.pos).count()
        }
    }

    fn step(&mut self, action: usize) {
        let (_, next) = self.board.moves(self.pos).nth(action).unwrap();
        self.pushes += (next.cargo != self.pos.cargo) as u16;
        self.pos = next;
        self.steps += 1;
    }

    fn is_over(&self) -> bool {
        self.pos.cargo == self.board.dock
            || self.remaining() == 0
            || self.dist[self.pos.index()] == INF
    }

    fn outcome(&self, out: &mut Outcome) {
        let won = self.pos.cargo == self.board.dock;
        if won {
            out.win(0);
        }
        let deadlock = self.dist[self.pos.index()] == INF;
        out.set_scalars(
            0,
            &[
                self.steps as f32,
                self.pushes as f32,
                deadlock as u8 as f32,
                (!won && !deadlock) as u8 as f32,
            ],
        );
    }

    fn encode(&self, f: &mut Frame) {
        f.entity(
            0,
            0,
            &[
                self.distance as f32,
                self.slack as f32,
                self.remaining() as f32,
            ],
        );
        for i in 0..N {
            f.entity(
                1,
                0,
                &[
                    (i % SIDE) as f32,
                    (i / SIDE) as f32,
                    (self.board.walls >> i & 1) as f32,
                    (i == self.board.dock) as u8 as f32,
                    (i == self.pos.cargo) as u8 as f32,
                    (i == self.pos.worker) as u8 as f32,
                ],
            );
        }
        for (dir, next) in self.board.moves(self.pos) {
            f.action(dir, 0, &[next.worker as i32], &[]);
        }
    }

    fn reference_action(&self) -> Option<usize> {
        if self.is_over() {
            return None;
        }
        self.board
            .moves(self.pos)
            .position(|(_, next)| self.dist[next.index()] == self.dist[self.pos.index()] - 1)
    }

    fn describe(&self) -> String {
        let mut text = format!("{} moves left\n", self.remaining());
        for i in 0..N {
            text.push(if self.board.walls & (1 << i) != 0 {
                '#'
            } else if self.pos.worker == i {
                if i == self.board.dock { '+' } else { '@' }
            } else if self.pos.cargo == i {
                'C'
            } else if self.board.dock == i {
                'D'
            } else {
                '.'
            });
            if i % SIDE == SIDE - 1 {
                text.push('\n');
            }
        }
        text
    }

    fn sample_hidden(&self, _: &mut Rng) -> Option<Self> {
        Some(self.clone())
    }

    fn state_key(&self) -> u64 {
        Key::new()
            .u64(self.board.walls as u64)
            .u64(self.board.dock as u64)
            .u64(self.pos.index() as u64)
            .u64(self.distance as u64)
            .u64(self.slack as u64)
            .u64(self.steps as u64)
            .u64(self.pushes as u64)
            .finish()
    }

    fn observation_key(&self) -> u64 {
        self.state_key()
    }
}

aa_sim::export_c_abi!(Pushbox);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fallback_covers_entire_range() {
        let (dist, _) = Pushbox::fallback().solve();
        for d in 1..=12 {
            assert!(dist.contains(&d), "missing {d}");
        }
    }

    #[test]
    fn all_states_satisfy_shortest_path_equations() {
        for seed in 0..40 {
            let game = Pushbox::generate(seed, 6, 0);
            for worker in 0..N {
                for cargo in 0..N {
                    if worker == cargo || game.board.walls & ((1 << worker) | (1 << cargo)) != 0 {
                        continue;
                    }
                    let pos = Position { worker, cargo };
                    let expected = if cargo == game.board.dock {
                        0
                    } else {
                        game.board
                            .moves(pos)
                            .map(|(_, next)| game.dist[next.index()].saturating_add(1))
                            .min()
                            .unwrap_or(INF)
                    };
                    assert_eq!(game.dist[pos.index()], expected);
                }
            }
        }
    }

    #[test]
    fn irreversible_pushes_are_legal_and_distinct_from_timeouts() {
        // From (1,1) push north onto the top edge. A dock on the bottom
        // row is then unreachable because there is no room above the box.
        let board = Board {
            walls: (1 << 9) | (1 << 13) | (1 << 23),
            dock: 21,
        };
        let (dist, _) = board.solve();
        let pos = Position {
            worker: 11,
            cargo: 6,
        };
        assert_ne!(dist[pos.index()], INF);
        let game = Pushbox {
            board: Arc::new(board),
            distance: dist[pos.index()],
            dist: Arc::new(dist),
            pos,
            slack: 0,
            steps: 0,
            pushes: 0,
        };
        for (dir, deadlock) in [(0, true), (3, false)] {
            let mut g = game.clone();
            if !deadlock {
                g.steps = g.distance - 1;
            }
            let action = g.board.moves(g.pos).position(|(d, _)| d == dir).unwrap();
            g.step(action);
            assert!(g.is_over());
            let mut scores = [0.0];
            let mut scalars = [0.0; 4];
            g.outcome(&mut Outcome::new(&mut scores, &mut scalars, 1));
            assert_eq!(scores, [0.0]);
            assert_eq!(scalars[2..], if deadlock { [1.0, 0.0] } else { [0.0, 1.0] });
        }
    }

    #[test]
    fn exact_reference_and_valid_frames() {
        let spec = aa_sim::spec::<Pushbox>();
        let mut f = Frame::new(spec);
        for distance in 1..=12 {
            let settings = spec
                .parse_settings(&format!(r#"{{"distance":{distance},"slack":0}}"#))
                .unwrap();
            for seed in 0..32 {
                let mut game = Pushbox::new(seed, &settings);
                assert_eq!(game.state_key(), Pushbox::new(seed, &settings).state_key());
                for _ in 0..distance {
                    f.clear();
                    game.encode(&mut f);
                    f.validate().unwrap();
                    assert_eq!(f.n_actions(), game.n_actions());
                    let a = game.reference_action().unwrap();
                    let target = f.action_slots(a)[0] as usize;
                    game.step(a);
                    assert_eq!(game.pos.worker, target);
                }
                assert!(game.is_over());
                assert_eq!(game.n_actions(), 0);
                assert_eq!(game.reference_action(), None);
                let mut scores = [0.0];
                let mut scalars = [0.0; 4];
                game.outcome(&mut Outcome::new(&mut scores, &mut scalars, 1));
                assert_eq!(scores, [1.0]);
                assert_eq!(scalars[0], distance as f32);
                assert_eq!(scalars[2..], [0.0, 0.0]);
            }
        }
    }
}
