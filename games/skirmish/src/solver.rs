//! Bounded and full-game perfect-play outcomes for Relay Skirmish.
//! The simulator supplies legal moves, transitions and terminal comparisons.
use super::*;

/// The two seats' ability to win against all legal replies before the deadline.
/// Neither winning means an unresolved game at short horizons, a draw at LIMIT.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub struct Verdict {
    pub winner: Option<usize>,
    pub expanded: u64,
}

struct Search {
    deadline: u8,
    // One nibble per nonterminal position. Each seat has one bit for a proved
    // win and another for a proved inability to force a win by the deadline.
    table: Vec<u8>,
    expanded: u64,
    // Geometry, opposing position and full energy determine the legal menu.
    menus: Vec<Vec<Move>>,
}

fn menu_index(g: &Skirmish) -> usize {
    let i = g.to_play();
    (g.pilots[i].pos * N + g.pilots[1 - i].pos) * 2 + usize::from(g.pilots[i].energy == 2)
}

fn posture(p: Pilot) -> usize {
    p.energy as usize + 3 * usize::from(p.braced)
}

const POSITIONS: usize =
    LIMIT as usize * N * N * HP as usize * HP as usize * GOAL as usize * GOAL as usize * 36;

fn slot(g: &Skirmish) -> usize {
    let [a, b] = g.pilots;
    let pos = a.pos * N + b.pos;
    let key = (pos * 6 + posture(a)) * 6 + posture(b);
    let key = (key * HP as usize + a.hp as usize - 1) * HP as usize + b.hp as usize - 1;
    let key = (key * GOAL as usize + a.points as usize) * GOAL as usize + b.points as usize;
    key * LIMIT as usize + g.ply as usize
}

impl Search {
    fn new(g: Skirmish, deadline: u8) -> Self {
        let mut menus = vec![Vec::new(); 2 * N * N];
        for a in 0..N {
            for b in 0..N {
                if a == b || g.walls & ((1 << a) | (1 << b)) != 0 {
                    continue;
                }
                for energy in [1, 2] {
                    let mut h = g;
                    h.ply = 0;
                    h.pilots = [Pilot::new(a), Pilot::new(b)];
                    h.pilots[0].energy = energy;
                    let mut moves = h.moves();
                    moves.sort_unstable_by_key(|&m| match m {
                        Move::Brace if RELAYS.contains(&a) => 0,
                        Move::Step(p) | Move::Dash(p) if RELAYS.contains(&p) => 1,
                        Move::Burst => 2,
                        Move::Strike => 3,
                        Move::Step(p) | Move::Dash(p) => {
                            4 + RELAYS.iter().map(|&r| dist(p, r)).min().unwrap()
                        }
                        Move::Brace => 10,
                    });
                    menus[menu_index(&h)] = moves;
                }
            }
        }
        Self {
            deadline,
            table: vec![0; POSITIONS / 2],
            expanded: 0,
            menus,
        }
    }

    fn forces(&mut self, g: Skirmish, seat: usize) -> bool {
        if g.is_over() {
            return g.rank(seat) > g.rank(1 - seat);
        }
        if g.ply >= self.deadline {
            return false;
        }
        let attack = g.to_play() == seat;
        if self.deadline < LIMIT {
            let moves = (self.deadline - g.ply + u8::from(attack)) / 2;
            if g.pilots[seat].points + moves < GOAL && g.pilots[1 - seat].hp > 3 * moves {
                return false;
            }
        }
        let key = slot(&g);
        let shift = 4 * (key % 2) + seat * 2;
        let cached = (self.table[key / 2] >> shift) & 3;
        if cached != 0 {
            return cached == 2;
        }
        self.expanded += 1;
        let index = menu_index(&g);
        let mut win = !attack;
        for i in 0..self.menus[index].len() {
            let m = self.menus[index][i];
            if self.forces(g.after(m), seat) == attack {
                win = attack;
                break;
            }
        }
        self.table[key / 2] |= (1 + u8::from(win)) << shift;
        win
    }
}

/// Determine whether either player can force victory by an absolute action number.
/// Use 32 for full play including the point/HP tiebreak.
pub fn solve(g: Skirmish, deadline: u8) -> Verdict {
    assert!(deadline <= LIMIT && deadline >= g.ply);
    let mut search = Search::new(g, deadline);
    let winner = (0..2).find(|&seat| search.forces(g, seat));
    Verdict {
        winner,
        expanded: search.expanded,
    }
}

/// Prefer the selected bot's highest-rated move among those preserving
/// the full minimax value. This also defines play at already lost positions.
pub(super) fn optimal_action(mut g: Skirmish) -> Option<usize> {
    if g.is_over() {
        return None;
    }
    // Use precisely the same ratings and depths as the ordinary opponents.
    g.bot = match BOTS[g.bot] {
        "optimal" => 2,
        "optimal_reply" => 1,
        "optimal_greedy" => 0,
        _ => unreachable!(),
    };
    let mut actions: Vec<_> = g.moves().into_iter().enumerate().collect();
    actions.sort_by_cached_key(|&(_, m)| g.after(m).best(g.bot).0);
    let mut search = Search::new(g, LIMIT);
    let seat = g.to_play();
    let mut draw = None;
    for &(index, m) in &actions {
        let child = g.after(m);
        if search.forces(child, seat) {
            return Some(index);
        }
        if draw.is_none() && !search.forces(child, 1 - seat) {
            draw = Some(index);
        }
    }
    draw.or(Some(actions[0].0))
}

/// Return one optimal-play line through the requested deadline. Where several
/// moves secure the same result the first legal action is used. On a losing
/// turn all moves lose, so this does not maximize survival time.
pub fn line(mut g: Skirmish, deadline: u8) -> (Verdict, Vec<usize>) {
    assert!(deadline <= LIMIT && deadline >= g.ply);
    let mut search = Search::new(g, deadline);
    let winner = (0..2).find(|&seat| search.forces(g, seat));
    let mut actions = Vec::new();
    while !g.is_over() && g.ply < deadline {
        let player = g.to_play();
        let index = g
            .moves()
            .into_iter()
            .position(|m| match winner {
                Some(seat) if player == seat => search.forces(g.after(m), seat),
                Some(_) => true,
                None => !search.forces(g.after(m), 1 - player),
            })
            .expect("an optimal move exists");
        actions.push(index);
        g.step(index);
    }
    (
        Verdict {
            winner,
            expanded: search.expanded,
        },
        actions,
    )
}

/// One recorded decision. Values are from the acting pilot's perspective.
/// A non-optimal choice supplies a legal, optimal alternative action index.
#[derive(Debug, PartialEq, Clone)]
pub struct Decision {
    pub seat: usize,
    pub action: usize,
    pub before: f64,
    pub after: f64,
    pub alternative: Option<usize>,
    /// All value-preserving action indices if requested, in menu order.
    pub optimal: Option<Vec<usize>>,
}

impl Search {
    fn first_score(&mut self, g: Skirmish) -> f64 {
        debug_assert_eq!(self.deadline, LIMIT);
        if self.forces(g, 0) {
            1.0
        } else if self.forces(g, 1) {
            0.0
        } else {
            0.5
        }
    }
}

/// Assess a complete trace using a single transposition table for all positions.
/// The first optimal alternative is sufficient. At a lost position all legal
/// actions lose, so none are counted as additional mistakes.
pub fn analyze_trace(g: Skirmish, actions: &[usize]) -> Result<Vec<Decision>, String> {
    Ok(analyze_trace_with_cost(g, actions)?.0)
}

/// Also count uncached position/attacker queries that examined a successor.
pub fn analyze_trace_with_cost(
    g: Skirmish,
    actions: &[usize],
) -> Result<(Vec<Decision>, u64), String> {
    analyze_choices(g, actions, false)
}

/// Enumerating every optimal action is optional since it requires additional search.
pub fn analyze_choices(
    mut g: Skirmish,
    actions: &[usize],
    all: bool,
) -> Result<(Vec<Decision>, u64), String> {
    let mut search = Search::new(g, LIMIT);
    let mut score = search.first_score(g);
    let mut result = Vec::new();
    for (step, &action) in actions.iter().enumerate() {
        let seat = g.to_play();
        let orient = |score: f64| if seat == 0 { score } else { 1.0 - score };
        let before = orient(score);
        let moves = g.moves();
        let m = *moves
            .get(action)
            .ok_or_else(|| format!("illegal action {action} at step {}", step + 1))?;
        let next = g.after(m);
        score = search.first_score(next);
        let after = orient(score);
        debug_assert!(after <= before);
        let mut preserving = moves.into_iter().enumerate().filter_map(|(i, candidate)| {
            let child = g.after(candidate);
            let ok = if before == 1.0 {
                search.forces(child, seat)
            } else {
                before == 0.0 || !search.forces(child, 1 - seat)
            };
            ok.then_some(i)
        });
        let (optimal, alternative) = if all {
            let choices: Vec<_> = preserving.collect();
            let alternative = (after < before).then(|| choices[0]);
            (Some(choices), alternative)
        } else {
            (
                None,
                (after < before).then(|| preserving.next().expect("an optimal alternative exists")),
            )
        };
        result.push(Decision {
            seat,
            action,
            before,
            after,
            alternative,
            optimal,
        });
        g = next;
    }
    if !g.is_over() {
        return Err("incomplete action trace".into());
    }
    Ok((result, search.expanded))
}

#[cfg(test)]
mod tests {
    use super::*;

    // Plain minimax using the public game API. Exercise the turn-limit
    // tiebreaker, which a shallow forced-capture search never reaches.
    fn plain(g: Skirmish, deadline: u8) -> i8 {
        if g.is_over() {
            return g.rank(0).cmp(&g.rank(1)) as i8;
        }
        if g.ply >= deadline {
            return 0;
        }
        let branches = (0..g.n_actions()).map(|action| {
            let mut child = g;
            child.step(action);
            plain(child, deadline)
        });
        if g.to_play() == 0 {
            branches.max().unwrap()
        } else {
            branches.min().unwrap()
        }
    }

    #[test]
    fn late_game_matches_unpruned_minimax() {
        for scoring in [
            Scoring::Standard,
            Scoring::FreshBrace,
            Scoring::Arrival,
            Scoring::Contested,
            Scoring::Channel,
            Scoring::Exposed,
            Scoring::Grounded,
            Scoring::Circuit,
        ] {
            let mut g = Skirmish::generate(0, 1);
            g.scoring = scoring;
            let mut search = Search::new(g, LIMIT);
            for n in 0..32 {
                g.ply = LIMIT - 4;
                for (i, p) in g.pilots.iter_mut().enumerate() {
                    let x = n + i as u8 * 5;
                    p.hp = 1 + x % HP;
                    p.energy = x % 3;
                    p.braced = x.is_multiple_of(2);
                    p.points = x % GOAL;
                }
                let result = plain(g, LIMIT);
                assert_eq!(search.forces(g, 0), result == 1);
                assert_eq!(search.forces(g, 1), result == -1);
                if n < 4 {
                    // Check both seats, including ties on points at the action limit.
                    let mut board = g;
                    board.ply += n % 2;
                    let score = plain(board, LIMIT);
                    let preserving: Vec<_> = (0..board.n_actions())
                        .filter(|&action| {
                            let mut child = board;
                            child.step(action);
                            plain(child, LIMIT) == score
                        })
                        .collect();
                    for bot in OPTIMAL..BOTS.len() {
                        board.bot = bot;
                        assert!(preserving.contains(&board.reference_action().unwrap()));
                    }
                    let mut replay = board;
                    let mut actions = Vec::new();
                    while !replay.is_over() {
                        replay.step(0);
                        actions.push(0);
                    }
                    let (choices, _) = analyze_choices(board, &actions, true).unwrap();
                    assert_eq!(choices[0].optimal.as_ref(), Some(&preserving));
                }
            }
        }
    }

    #[test]
    fn horizon_and_line() {
        let g = Skirmish::generate(0, 1);
        assert_eq!(solve(g, 6).winner, None);
        let (proof, actions) = line(g, 7);
        assert_eq!(proof.winner, Some(0));
        let mut replay = g;
        for action in actions {
            assert!(action < replay.n_actions());
            replay.step(action);
        }
        assert!(replay.is_over());
        assert!(replay.rank(0) > replay.rank(1));
    }

    #[test]
    fn braced_without_energy_is_distinct() {
        let mut g = Skirmish::generate(0, 1);
        g.pilots[0].energy = 0;
        g.pilots[0].braced = true;
        let index = slot(&g);
        g.pilots[0].energy = 2;
        g.pilots[0].braced = false;
        assert_ne!(index, slot(&g));
    }

    #[test]
    fn regret_uses_the_acting_players_perspective() {
        let mut g = Skirmish::generate(0, 1);
        g.ply = LIMIT - 1;
        g.pilots[1].pos = 11;
        let moves = g.moves();
        let step = moves
            .iter()
            .position(|m| matches!(m, Move::Step(_)))
            .unwrap();
        let brace = moves.iter().position(|m| *m == Move::Brace).unwrap();
        let trace = analyze_trace(g, &[step]).unwrap();
        assert_eq!(trace[0].seat, 1);
        assert_eq!((trace[0].before, trace[0].after), (1., 0.5));
        let best = trace[0].alternative.unwrap();
        let fixed = analyze_trace(g, &[best]).unwrap();
        assert_eq!(fixed[0].after, 1.);
        assert_eq!(fixed[0].alternative, None);
        assert!(analyze_trace(g, &[brace, 0]).is_err());
        assert!(analyze_trace(g, &[]).is_err());
        assert!(analyze_trace(g, &[usize::MAX]).is_err());
    }
}
