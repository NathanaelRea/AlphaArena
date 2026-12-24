//! Headless port of the active canvas battle in the supplied combat_xAo-.js.
//! The 16 ms callbacks use the game's seeded stream. No canvas, wall clock or
//! initial cosmetic battle is needed before the first real drifter encounter.
use crate::space::Space;
use aa_sim::Rng;
use std::cell::RefCell;

const COLS: usize = 31;
const ROWS: usize = 15;
const CELLS: usize = COLS * ROWS;
const WIDTH: f64 = 310.;
const HEIGHT: f64 = 150.;
const SPEED: f64 = 2.;
const END: u16 = u16::MAX;

fn draw(rng: &mut Rng) -> f64 {
    (rng.next_u64() >> 11) as f64 / (1u64 << 53) as f64
}

#[derive(Clone, Copy, Debug)]
struct Ship {
    x: f64,
    y: f64,
    vx: f64,
    vy: f64,
    next: u16,
    team_next: u16,
    team: u8,
    row: u8,
    col: u8,
    alive: bool,
}

impl Ship {
    fn new(team: usize, rng: &mut Rng) -> Self {
        Self {
            x: (draw(rng) * 0.2 + if team == 0 { 0. } else { 0.8 }) * WIDTH,
            y: draw(rng) * HEIGHT,
            vx: draw(rng) * if team == 0 { SPEED } else { -SPEED },
            vy: draw(rng) - 0.5,
            next: END,
            team_next: END,
            team: team as u8,
            row: 0,
            col: 0,
            alive: true,
        }
    }
}

#[derive(Clone, Copy)]
struct Cell {
    head: u16,
    team_head: [u16; 2],
    counts: [u16; 2],
}
const EMPTY_CELL: Cell = Cell {
    head: END,
    team_head: [END; 2],
    counts: [0; 2],
};
type Grid = [Cell; CELLS];

thread_local! {
    static SCRATCH_GRID: RefCell<Grid> = const { RefCell::new([EMPTY_CELL; CELLS]) };
}

#[derive(Clone, Default)]
pub(super) struct Combat {
    active: bool,
    ships: Vec<Ship>,
    initial: [usize; 2],
    living: [usize; 2],
    unit: f64,
    awarded: bool,
    low_count: u16,
    result_frames: u16,
    frames: u16,
}

impl Combat {
    // The combat script creates its timer before the main loop. Resolve
    // callbacks in ((ticks-1)*10, ticks*10] before this tick's production.
    pub(super) fn due(ticks: u64) -> bool {
        (ticks * 10) % 16 < 10
    }
    pub(super) fn needs_frame(&self) -> bool {
        self.active || (self.living[0] > 0 && self.living[1] > 0)
    }
    pub(super) fn check(&mut self, probes: f64, drifters: f64, named: bool, rng: &mut Rng) {
        if self.active || drifters <= 1e6 || probes <= 0. || draw(rng) < 0.5 {
            return;
        }
        self.active = true;
        self.unit = (probes.min(drifters) / 100.).max(1.);
        let right = (draw(rng) * drifters).max(1.);
        let left = (draw(rng) * probes).max(1.);
        let _territory = draw(rng);
        let mut friendly = (left / 1e6).ceil().min(200.) as usize;
        if friendly == 200 && draw(rng) < 0.5 {
            friendly = (draw(rng) * 175.).ceil() as usize;
        }
        self.initial = [friendly, (right / 1e6).ceil().min(200.) as usize];
        self.living = self.initial;
        self.ships.clear();
        // Alternate, starting with a drifter. The order affects movement and
        // random draws within a cell, so it must survive removal of dead ships.
        for i in 0..self.initial[0].max(self.initial[1]) {
            for team in [1, 0] {
                if i < self.initial[team] {
                    self.ships.push(Ship::new(team, rng));
                }
            }
        }
        if named {
            let _name = draw(rng);
        }
    }

    fn populate(
        &mut self,
        grid: &mut Grid,
        occupied: &mut [u16; CELLS],
        contested: &mut [u64; 8],
    ) -> usize {
        // Linked indices avoid allocating 465 vectors per frame. Prepending
        // in reverse preserves the original array order for every grid cell.
        let mut n_occ = 0usize;
        for (i, ship) in self.ships.iter_mut().enumerate().rev() {
            let col = ((ship.x * 0.1) as usize).min(COLS - 1);
            let row = ((ship.y * 0.1) as usize).min(ROWS - 1);
            ship.row = row as u8;
            ship.col = col as u8;
            let idx = row * COLS + col;
            let cell = &mut grid[idx];
            if cell.head == END {
                occupied[n_occ] = idx as u16;
                n_occ += 1;
            }
            let team = ship.team as usize;
            ship.next = cell.head;
            cell.head = i as u16;
            ship.team_next = cell.team_head[team];
            cell.team_head[team] = i as u16;
            cell.counts[team] += 1;
            if cell.counts[1 - team] > 0 {
                contested[idx >> 6] |= 1u64 << (idx & 63);
            }
        }
        n_occ
    }

    fn move_ships(&mut self, grid: &Grid) {
        let n = self.ships.len() as f64;
        let mut sx = 0.;
        let mut sy = 0.;
        for p in &self.ships {
            sx += p.x;
            sy += p.y;
        }
        let cx = sx / n * 0.8 + WIDTH / 2. * 0.2;
        let cy = sy / n * 0.8 + HEIGHT / 2. * 0.2;
        for i in 0..self.ships.len() {
            let mut p = self.ships[i];
            p.vx += (cx - p.x) * 0.001;
            p.vy += (cy - p.y) * 0.001;
            let mut allies = 0u32;
            let row = p.row as usize;
            let col = p.col as usize;
            let enemy = 1 - p.team as usize;
            let y0 = row.saturating_sub(1);
            let y1 = (row + 2).min(ROWS);
            let x0 = col.saturating_sub(1);
            let x1 = (col + 2).min(COLS);
            for y in y0..y1 {
                let row_off = y * COLS;
                for x in x0..x1 {
                    let cell = &grid[row_off + x];
                    if cell.counts[0] + cell.counts[1] < 2 {
                        continue;
                    }
                    if allies >= 3 {
                        let mut index = cell.team_head[enemy];
                        while index != END {
                            let other = self.ships[index as usize];
                            index = other.team_next;
                            p.vx += other.vx * 0.2;
                            p.vy += other.vy * 0.2;
                            p.vx += (other.x - p.x) * 0.2;
                            p.vy += (other.y - p.y) * 0.2;
                        }
                    } else {
                        let has_enemy = cell.counts[enemy] > 0;
                        let mut index = cell.head;
                        while index != END {
                            // The JS loop sees earlier ships' updated positions and
                            // includes p itself among the first three teammates.
                            let other = if index as usize == i {
                                p
                            } else {
                                self.ships[index as usize]
                            };
                            index = other.next;
                            if other.team == p.team {
                                allies += 1;
                                if allies > 3 {
                                    if !has_enemy {
                                        break;
                                    }
                                    continue;
                                }
                                p.vx += other.vx * 0.01;
                                p.vy += other.vy * 0.01;
                                p.vx -= (other.x - p.x) * 0.1;
                                p.vy -= (other.y - p.y) * 0.1;
                                if allies == 3 && !has_enemy {
                                    break;
                                }
                            } else {
                                p.vx += other.vx * 0.2;
                                p.vy += other.vy * 0.2;
                                p.vx += (other.x - p.x) * 0.2;
                                p.vy += (other.y - p.y) * 0.2;
                            }
                        }
                    }
                }
            }
            fn bounce(pos: &mut f64, velocity: &mut f64, limit: f64) {
                *velocity = velocity.clamp(-SPEED, SPEED);
                *pos += *velocity;
                if *pos > limit {
                    *pos = limit;
                    *velocity = -SPEED
                } else if *pos < 0. {
                    *pos = 0.;
                    *velocity = SPEED
                }
            }
            bounce(&mut p.x, &mut p.vx, WIDTH);
            bounce(&mut p.y, &mut p.vy, HEIGHT);
            self.ships[i] = p;
        }
    }

    fn resolve(&mut self, grid: &Grid, contested: &[u64; 8], s: &mut Space, rng: &mut Rng) {
        let combat = s.design[7] as f64;
        let shield = if s.ooda { s.design[0] as f64 * 0.2 } else { 0. };
        let mut any_killed = false;
        for (word_idx, &word) in contested.iter().enumerate() {
            let mut bits = word;
            while bits != 0 {
                let bit = bits.trailing_zeros() as usize;
                bits &= bits - 1;
                let cell = &grid[(word_idx << 6) + bit];
                let [left, right] = cell.counts.map(f64::from);
                // Odds use the initial occupancy for the whole volley.
                let mut index = cell.head;
                while index != END {
                    let p = &mut self.ships[index as usize];
                    index = p.next;
                    let killed = if p.team == 0 {
                        draw(rng) * 1.75 * (right / left * 0.5) > 0.5 + shield
                    } else {
                        (draw(rng) * (0.15 * combat) + combat * 0.1) * (left / right * 0.5) > 0.5
                    };
                    if killed {
                        any_killed = true;
                        p.alive = false;
                        self.living[p.team as usize] -= 1;
                        // The source reduces the shared unit size permanently
                        // if either fleet falls below one combat unit.
                        if p.team == 0 {
                            self.unit = self.unit.min(s.probes);
                            s.probes -= self.unit;
                            s.lost_combat += self.unit;
                        } else {
                            self.unit = self.unit.min(s.drifters);
                            s.drifters -= self.unit;
                        }
                    }
                }
            }
        }
        if any_killed {
            self.ships.retain(|p| p.alive);
        }
    }

    fn check_end(&mut self, s: &mut Space) {
        if !self.active {
            return;
        }
        let defeated = self.living[0] == 0;
        if defeated || self.living[1] == 0 {
            if s.named && !self.awarded {
                if defeated {
                    s.bonus = 0.;
                    s.honor -= self.initial[0] as f64;
                } else {
                    s.honor += self.initial[1] as f64 + s.bonus;
                    if s.glory {
                        s.bonus += 10.;
                    }
                }
                self.awarded = true;
            }
            self.result_frames += 1;
        } else if self.living[0].min(self.living[1]) <= 4 {
            self.low_count += 1;
        }
        // In JS endBattle resets masterBattleClock before its unconditional
        // increment in the result-delay and low-ship branches.
        if self.low_count > 2000 || self.result_frames >= if s.named { 200 } else { 100 } {
            self.close();
        }
        self.frames += 1;
        if self.frames >= 8000 {
            self.close();
        }
    }
    fn close(&mut self) {
        self.active = false;
        self.result_frames = 0;
        self.low_count = 0;
        self.frames = 0;
        self.awarded = false;
    }

    pub(super) fn frame(&mut self, s: &mut Space, rng: &mut Rng) {
        // A timed-out fight stays on the grid until a new battle overwrites
        // it, as in the source. No additional honor is paid while inactive.
        if self.living[0] > 0 && self.living[1] > 0 {
            SCRATCH_GRID.with_borrow_mut(|grid| {
                let mut occupied = [0u16; CELLS];
                let mut contested = [0u64; 8];
                let n_occ = self.populate(grid, &mut occupied, &mut contested);
                self.move_ships(grid);
                self.resolve(grid, &contested, s, rng);
                for &idx in &occupied[..n_occ] {
                    grid[idx as usize] = EMPTY_CELL;
                }
            });
        }
        self.check_end(s);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timer_runs_five_times_per_eight_economy_ticks() {
        assert_eq!(
            (1..=8).filter(|&t| Combat::due(t)).collect::<Vec<_>>(),
            [2, 4, 5, 7, 8]
        );
        assert_eq!((1..=1000).filter(|&t| Combat::due(t)).count(), 625);
    }

    // Captured from the supplied JS in a headless canvas stub. Replace
    // Math.random immediately before checkForBattles with draw(Rng(seed)),
    // advance the registered 16 ms callback, hold economy balances static
    // except for casualties, and use named battles with Glory researched.
    #[test]
    fn matches_javascript_fleet_counts_casualties_and_honor() {
        for (
            seed,
            combat,
            tries,
            initial,
            frame90,
            frame170,
            duration,
            survivors,
            probes,
            drifters,
            honor,
            bonus,
        ) in [
            (
                0,
                4,
                1,
                [104, 113],
                [93, 96],
                [70, 52],
                591,
                [38, 0],
                907e6,
                0.,
                113.,
                10.,
            ),
            (
                5,
                4,
                2,
                [200, 98],
                [186, 75],
                [158, 20],
                430,
                [144, 0],
                916e6,
                3e6,
                98.,
                10.,
            ),
            (
                42,
                4,
                3,
                [200, 139],
                [186, 113],
                [158, 40],
                486,
                [142, 0],
                935.5e6,
                0.,
                139.,
                10.,
            ),
            (
                0,
                1,
                1,
                [104, 113],
                [67, 113],
                [8, 113],
                406,
                [0, 113],
                844e6,
                150e6,
                -104.,
                0.,
            ),
            (
                42,
                1,
                3,
                [200, 139],
                [140, 135],
                [11, 125],
                409,
                [0, 125],
                700e6,
                129e6,
                -200.,
                0.,
            ),
        ] {
            let mut field = Combat::default();
            let mut rng = Rng::new(seed);
            let mut space = Space::default();
            space.probes = 1e9;
            space.drifters = 150e6;
            space.design[0] = 2;
            space.design[7] = combat;
            space.ooda = combat == 4;
            space.named = true;
            space.glory = true;
            for _ in 0..tries {
                assert!(!field.active);
                field.check(space.probes, space.drifters, space.named, &mut rng);
            }
            assert_eq!(field.initial, initial);
            for i in 1..=duration {
                assert!(field.active);
                field.frame(&mut space, &mut rng);
                if i == 90 {
                    assert_eq!(field.living, frame90);
                }
                if i == 170 {
                    assert_eq!(field.living, frame170);
                }
            }
            assert!(!field.active);
            assert_eq!(field.living, survivors);
            assert_eq!((space.probes, space.drifters), (probes, drifters));
            assert_eq!(space.lost_combat, 1e9 - probes);
            assert_eq!((space.honor, space.bonus), (honor, bonus));
        }
    }

    #[test]
    fn timeouts_skip_honor_and_reset_clocks() {
        let mut space = Space::default();
        space.named = true;
        let mut field = Combat {
            active: true,
            living: [4, 5],
            ..Default::default()
        };
        for _ in 0..2000 {
            field.check_end(&mut space);
        }
        assert!(field.active);
        field.check_end(&mut space);
        assert!(!field.active);
        assert_eq!(field.frames, 1);
        assert_eq!(field.low_count, 0);
        field.active = true;
        field.living = [20, 20];
        for _ in 0..7999 {
            field.check_end(&mut space);
        }
        assert!(!field.active);
        assert_eq!(field.frames, 0);
        assert_eq!(space.honor, 0.);
    }
}
