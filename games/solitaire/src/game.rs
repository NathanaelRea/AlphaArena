//! The rules of Klondike: the deal, the legal moves, and the rules that keep every game finite.
//!
//! All chance is the deal, shuffled from the seed by the game's own generator, so a game is a pure
//! function of its seed, settings and actions. A clone of `Solitaire` is a snapshot.
//!
//! Rules beyond the standard game, all documented in README.md:
//! - Foundations belong to suits (an ace goes to its own suit's foundation); a king that may move to an
//!   empty tableau pile is offered the first empty pile only; a king already at the bottom of a pile
//!   with nothing under it is not offered a move to another empty pile; the move that would exactly undo
//!   the previous move is not offered unless it is the only legal action. These remove pointless or
//!   symmetric choices without changing which positions can be reached.
//! - **Progress** is: a face-down tableau card turned up, a card leaving the waste, or more cards on the
//!   foundations than ever before. All three are bounded (21, 24 and 52 events).
//! - **Closed stock**: the waste may not be turned over again after two passes in a row through the
//!   stock without progress (it opens again with the next progress).
//! - **Idle limit**: a game with `MAX_IDLE` decisions in a row without progress is lost.
//! - **Decision limit**: a game reaching `MAX_DECISIONS` decisions is lost.
//! - **Stuck**: a game with no legal action is lost.
//! - **Auto-complete**: once the stock and the waste are empty and every tableau card is face up, the
//!   game is won (the rest go to the foundations by themselves, which is always possible).

use std::collections::VecDeque;
use std::hash::{DefaultHasher, Hash, Hasher};

use aa_sim::Rng;

pub const N_CARDS: usize = 52;
/// The id of a card the player has not seen: face down in the tableau, or in the stock before the first
/// time the waste is turned over.
pub const HIDDEN: u8 = 52;
pub const N_SUITS: usize = 4;
pub const N_TABLEAU: usize = 7;
pub const N_PILES: usize = 13;
/// Cards dealt to the tableau (1 + 2 + ... + 7) and left for the stock.
pub const N_DEALT: usize = 28;
pub const N_STOCK: usize = N_CARDS - N_DEALT;

/// Pile ids, in schema (and frame) order: stock, waste, the four foundations (in suit order), the seven
/// tableau piles.
pub const STOCK: u8 = 0;
pub const WASTE: u8 = 1;
pub const FOUNDATION: u8 = 2;
pub const TABLEAU: u8 = 6;

/// A game reaching this many decisions is lost. The reference bot's wins take about 110 decisions (draw
/// 1) and never more than 281 in 4,000 games; random play's wins mostly take more (see README.md).
pub const MAX_DECISIONS: u32 = 300;
/// A game with this many decisions in a row without progress is lost. Two whole passes through a full
/// stock at draw 1 take 49; the reference bot's longest stretch in a win is 53.
pub const MAX_IDLE: u32 = 75;
/// Passes through the stock in a row without progress after which the waste may not be turned over.
pub const MAX_IDLE_PASSES: u32 = 2;

/// At most 1 draw or recycle + 4 foundation moves (each foundation takes one card) + 14 moves onto a
/// non-empty tableau pile (each top takes one of two cards) + 4 kings to the first empty pile = 23.
pub const MAX_ACTIONS: usize = 32;
/// Room in a pile: the stock and the waste hold at most 24 cards, a tableau pile at most 6 face down
/// and 13 face up.
pub const STACK_CAP: usize = 24;

/// Action types, in schema order.
pub mod at {
    pub const DRAW: usize = 0;
    pub const RECYCLE: usize = 1;
    pub const MOVE: usize = 2;
}
pub const N_SLOTS: usize = 2;

/// Action fields, in schema order.
pub mod af {
    pub const CARDS_MOVED: usize = 0;
    pub const REVEALS: usize = 1;
    pub const EMPTIES: usize = 2;
    pub const SAFE: usize = 3;
    pub const EXPOSES_PLAYABLE: usize = 4;
    pub const PROGRESS: usize = 5;
    pub const ACCESS_PLAYABLE: usize = 6;
    pub const ACCESS_GAIN: usize = 7;
    pub const ACCESS_LOSS: usize = 8;
    pub const REPEATS: usize = 9;
}
pub const N_ACTION_FIELDS: usize = 6;
pub const N_ACTION_FIELDS_ACCESS: usize = 10;

pub const N_SCALARS: usize = 5;
pub const SCALAR_NAMES: [&str; N_SCALARS] = ["foundation_cards", "revealed", "moves", "passes", "end_reason"];

pub const SUIT_NAMES: [&str; N_SUITS] = ["clubs", "diamonds", "hearts", "spades"];
pub const RANK_NAMES: [&str; 13] =
    ["ace", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten", "jack", "queen", "king"];
const RANK_LABELS: [&str; 13] = ["A", "2", "3", "4", "5", "6", "7", "8", "9", "10", "J", "Q", "K"];
const SUIT_LABELS: [char; N_SUITS] = ['C', 'D', 'H', 'S'];

pub fn suit(c: u8) -> u8 {
    c / 13
}

/// 1 (ace) to 13 (king).
pub fn rank(c: u8) -> u8 {
    c % 13 + 1
}

pub fn is_red(c: u8) -> bool {
    matches!(suit(c), 1 | 2)
}

pub const fn card(suit: u8, rank: u8) -> u8 {
    suit * 13 + rank - 1
}

/// `c` may lie on `t` in the tableau: one rank lower and the other colour.
pub fn builds_on(c: u8, t: u8) -> bool {
    rank(t) == rank(c) + 1 && is_red(c) != is_red(t)
}

/// Short label such as `10H` or `KS`.
pub fn label(c: u8) -> String {
    format!("{}{}", RANK_LABELS[rank(c) as usize - 1], SUIT_LABELS[suit(c) as usize])
}

/// The card of a label such as `10H`, `TH` or `ks` (for tests and tools). Panics on anything else.
pub fn parse(s: &str) -> u8 {
    let s = s.to_ascii_uppercase();
    let (r, su) = s.split_at(s.len() - 1);
    let r = if r == "T" { "10" } else { r };
    let rank = RANK_LABELS.iter().position(|&x| x == r).unwrap_or_else(|| panic!("bad card {s:?}")) as u8 + 1;
    let suit = SUIT_LABELS.iter().position(|&x| x.to_string() == su).unwrap_or_else(|| panic!("bad card {s:?}"));
    card(suit as u8, rank)
}

pub fn is_foundation(p: u8) -> bool {
    (FOUNDATION..TABLEAU).contains(&p)
}

pub fn is_tableau(p: u8) -> bool {
    (TABLEAU..TABLEAU + N_TABLEAU as u8).contains(&p)
}

pub fn bit(c: u8) -> u64 {
    1u64 << c
}

/// A pile of up to `STACK_CAP` cards; the top is the last. A plain array, so a clone is a copy.
#[derive(Clone, Copy)]
pub struct Stack {
    n: u8,
    c: [u8; STACK_CAP],
}

// Search keys hash the Debug representation. Match PartialEq and ignore popped cards.
impl std::fmt::Debug for Stack {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.as_slice().fmt(f)
    }
}

/// Equal when they hold the same cards (slots past the length are stale).
impl PartialEq for Stack {
    fn eq(&self, other: &Stack) -> bool {
        self.as_slice() == other.as_slice()
    }
}
impl Eq for Stack {}

impl Default for Stack {
    fn default() -> Stack {
        Stack { n: 0, c: [0; STACK_CAP] }
    }
}

impl Stack {
    pub fn from_slice(cards: &[u8]) -> Stack {
        let mut s = Stack::default();
        for &c in cards {
            s.push(c);
        }
        s
    }
    pub fn len(&self) -> usize {
        self.n as usize
    }
    pub fn is_empty(&self) -> bool {
        self.n == 0
    }
    pub fn top(&self) -> Option<u8> {
        self.n.checked_sub(1).map(|i| self.c[i as usize])
    }
    pub fn get(&self, i: usize) -> u8 {
        assert!(i < self.len(), "stack index {i} past {} cards", self.n);
        self.c[i]
    }
    pub fn push(&mut self, c: u8) {
        assert!(self.len() < STACK_CAP, "pile overflow");
        self.c[self.n as usize] = c;
        self.n += 1;
    }
    pub fn pop(&mut self) -> Option<u8> {
        let t = self.top()?;
        self.n -= 1;
        Some(t)
    }
    pub fn truncate(&mut self, n: usize) {
        self.n = self.n.min(n as u8);
    }
    pub fn as_slice(&self) -> &[u8] {
        &self.c[..self.len()]
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    /// Turn up to `draw` cards from the stock onto the waste.
    Draw,
    /// Turn the waste over into a new stock (the stock is empty).
    Recycle,
    /// Move the cards of pile `from` from position `index` (0 = bottom) up to its top onto pile `to`.
    Move { from: u8, index: u8, to: u8 },
}

/// One legal action and its action fields (schema order, see `af`).
#[derive(Clone, Copy, Debug)]
pub struct Action {
    pub kind: Kind,
    pub fields: [f32; N_ACTION_FIELDS],
}

/// How a game ended (the outcome scalar `end_reason`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum End {
    Running = -1,
    Won = 0,
    /// No legal action left.
    Stuck = 1,
    /// `MAX_IDLE` decisions in a row without progress.
    IdleLimit = 2,
    /// `MAX_DECISIONS` decisions.
    DecisionLimit = 3,
    /// A relaxed reachability check proved the position cannot be won.
    DeadPosition = 4,
}

/// The previous move, when moving its card straight back would undo it exactly.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Undo {
    card: u8,
    from: u8,
    to: u8,
}

#[derive(Clone, Debug)]
struct Memory {
    layout: u64,
    recent: VecDeque<(u64, Kind)>,
}

#[derive(Clone, Debug)]
pub struct Solitaire {
    /// Cards turned per draw (the `draw` setting).
    pub draw: u8,
    pub stock: Stack,
    pub waste: Stack,
    /// Top rank on each suit's foundation (0 = empty); the foundation holds ranks 1..=found[s].
    pub found: [u8; N_SUITS],
    pub tab: [Stack; N_TABLEAU],
    /// Face-down cards at the bottom of each tableau pile.
    pub down: [u8; N_TABLEAU],
    /// Bit `c`: the player has seen card `c` face up (so its identity is shown from then on).
    pub seen: u64,
    pub decisions: u32,
    /// Decisions since the last progress.
    pub idle: u32,
    /// Times the waste was turned over.
    pub passes: u32,
    /// Progress since the waste was last turned over (or since the deal).
    pub pass_progress: bool,
    /// The previous pass through the stock made progress (true before the first pass ends).
    pub last_pass_progress: bool,
    /// The most cards the foundations have held.
    pub max_found: u8,
    /// Face-down tableau cards turned up.
    pub revealed: u8,
    last: Option<Undo>,
    dead_position_detection: bool,
    memory: Option<Memory>,
    pub end: End,
    /// Legal actions at the current decision point (empty once the game is over).
    pub actions: Vec<Action>,
}

impl Solitaire {
    /// A new game: the deck shuffled from `seed`, 28 cards dealt to the tableau (pile `i` gets `i + 1`,
    /// the top one face up) and 24 to the stock.
    pub fn start(seed: u64, draw: u8) -> Solitaire {
        let mut deck: [u8; N_CARDS] = std::array::from_fn(|i| i as u8);
        Rng::stream(seed, 0).shuffle(&mut deck);
        let mut tab = [Stack::default(); N_TABLEAU];
        let mut down = [0u8; N_TABLEAU];
        let mut k = 0;
        for i in 0..N_TABLEAU {
            for _ in 0..=i {
                tab[i].push(deck[k]);
                k += 1;
            }
            down[i] = i as u8;
        }
        let stock = Stack::from_slice(&deck[N_DEALT..]);
        Solitaire::from_layout(draw, stock, Stack::default(), [0; N_SUITS], tab, down)
    }

    /// A game in any position (for tests and tools): the stock and waste (top last), the foundation
    /// tops, the tableau piles (bottom first) and how many cards at the bottom of each are face down.
    /// Waste, foundation and face-up tableau cards count as seen; stock cards do not.
    pub fn from_layout(
        draw: u8,
        stock: Stack,
        waste: Stack,
        found: [u8; N_SUITS],
        tab: [Stack; N_TABLEAU],
        down: [u8; N_TABLEAU],
    ) -> Solitaire {
        assert!((1..=3).contains(&draw), "draw must be 1, 2 or 3");
        let mut seen = 0u64;
        for &c in waste.as_slice() {
            seen |= bit(c);
        }
        for (s, &f) in found.iter().enumerate() {
            for r in 1..=f {
                seen |= bit(card(s as u8, r));
            }
        }
        for i in 0..N_TABLEAU {
            assert!(down[i] as usize <= tab[i].len() && (down[i] == 0 || (down[i] as usize) < tab[i].len()));
            for &c in &tab[i].as_slice()[down[i] as usize..] {
                seen |= bit(c);
            }
        }
        let mut g = Solitaire {
            draw,
            stock,
            waste,
            found,
            tab,
            down,
            seen,
            decisions: 0,
            idle: 0,
            passes: 0,
            pass_progress: false,
            last_pass_progress: true,
            max_found: found.iter().sum(),
            revealed: 0,
            last: None,
            dead_position_detection: false,
            memory: None,
            end: End::Running,
            actions: Vec::with_capacity(MAX_ACTIONS),
        };
        g.settle();
        g
    }

    /// Enables early termination of positions proved unwinnable.
    pub fn with_dead_position_detection(mut self, enabled: bool) -> Self {
        self.dead_position_detection = enabled;
        self
    }

    fn check_dead_position(&mut self) {
        if crate::dead::is_dead_position(self) || crate::dead::closed_stock_has_no_progress(self) {
            self.end = End::DeadPosition;
            self.actions.clear();
        }
    }

    /// Records recent actions keyed by the visible card layout in which they were taken.
    pub fn with_memory(mut self, enabled: bool) -> Self {
        self.memory = enabled
            .then(|| Memory { layout: self.visible_layout(), recent: VecDeque::with_capacity(MAX_IDLE as usize) });
        self
    }

    pub fn repeats(&self, index: usize) -> usize {
        self.memory.as_ref().map_or(0, |memory| {
            let key = (memory.layout, self.actions[index].kind);
            memory.recent.iter().filter(|&&choice| choice == key).count()
        })
    }

    fn visible_layout(&self) -> u64 {
        let mut hash = DefaultHasher::new();
        self.stock.len().hash(&mut hash);
        for &c in self.stock.as_slice() {
            let visible = if self.seen & bit(c) != 0 { c } else { HIDDEN };
            visible.hash(&mut hash);
        }
        self.waste.as_slice().hash(&mut hash);
        self.found.hash(&mut hash);
        self.down.hash(&mut hash);
        for (j, pile) in self.tab.iter().enumerate() {
            pile.as_slice()[self.down[j] as usize..].hash(&mut hash);
        }
        hash.finish()
    }

    pub fn is_over(&self) -> bool {
        self.end != End::Running
    }

    pub fn won(&self) -> bool {
        self.end == End::Won
    }

    pub fn foundation_cards(&self) -> u8 {
        self.found.iter().sum()
    }

    pub fn face_down(&self) -> u8 {
        self.down.iter().sum()
    }

    /// Stock cards the player has not seen yet.
    pub fn unseen_stock(&self) -> usize {
        self.stock.as_slice().iter().filter(|&&c| self.seen & bit(c) == 0).count()
    }

    /// Outcome scalars in schema order (0 while the game runs).
    pub fn scalars(&self) -> [f32; N_SCALARS] {
        if !self.is_over() {
            return [0.0; N_SCALARS];
        }
        [
            self.foundation_cards() as f32,
            self.revealed as f32,
            self.decisions as f32,
            self.passes as f32,
            self.end as i32 as f32,
        ]
    }

    /// The waste may be turned over: the stock is empty, the waste is not, and the stock is not closed.
    pub fn can_recycle(&self) -> bool {
        self.stock.is_empty() && !self.waste.is_empty() && !self.stock_closed()
    }

    /// Two passes in a row through the stock (the current one included, if the stock has run out) made
    /// no progress, so the waste may not be turned over until there is progress.
    pub fn stock_closed(&self) -> bool {
        !self.pass_progress && !self.last_pass_progress
    }

    // ---- piles -------------------------------------------------------------------------------------

    pub fn pile_len(&self, p: u8) -> usize {
        match p {
            STOCK => self.stock.len(),
            WASTE => self.waste.len(),
            p if is_foundation(p) => self.found[(p - FOUNDATION) as usize] as usize,
            p => self.tab[(p - TABLEAU) as usize].len(),
        }
    }

    /// Card `i` (0 = bottom) of pile `p`.
    pub fn pile_card(&self, p: u8, i: usize) -> u8 {
        match p {
            STOCK => self.stock.get(i),
            WASTE => self.waste.get(i),
            p if is_foundation(p) => {
                assert!(i < self.pile_len(p));
                card(p - FOUNDATION, i as u8 + 1)
            }
            p => self.tab[(p - TABLEAU) as usize].get(i),
        }
    }

    /// The card at position `i` of pile `p` lies face up.
    pub fn face_up(&self, p: u8, i: usize) -> bool {
        match p {
            STOCK => false,
            p if is_tableau(p) => i >= self.down[(p - TABLEAU) as usize] as usize,
            _ => true,
        }
    }

    /// Top card of a tableau pile (always face up when the pile is not empty).
    fn tab_top(&self, j: usize) -> Option<u8> {
        self.tab[j].top()
    }

    /// The tableau pile that empty-pile moves go to: the first empty one.
    fn first_empty(&self) -> Option<u8> {
        (0..N_TABLEAU).find(|&j| self.tab[j].is_empty()).map(|j| TABLEAU + j as u8)
    }

    /// A foundation move of `c` can never hurt: aces and twos, or cards whose two lower cards of the
    /// other colour are already on the foundations (so nothing needs `c` to build on).
    pub fn safe_to_foundation(&self, c: u8) -> bool {
        let r = rank(c);
        let (a, b) = if is_red(c) { (0, 3) } else { (1, 2) };
        r <= 2 || (self.found[a] >= r - 1 && self.found[b] >= r - 1)
    }

    /// `c` could move on right now: to its foundation, or onto the top of a tableau pile other than
    /// `except` (the tops given by `top_of`).
    fn has_a_place(
        &self,
        c: u8,
        found_suit: u8,
        except: u8,
        can_move_king_to_empty: bool,
        top_of: impl Fn(usize) -> Option<u8>,
    ) -> bool {
        if found_suit + 1 == rank(c) {
            return true;
        }
        (0..N_TABLEAU).any(|j| {
            TABLEAU + j as u8 != except
                && match top_of(j) {
                    Some(t) => builds_on(c, t),
                    None => can_move_king_to_empty && rank(c) == 13,
                }
        })
    }

    // ---- legal actions -------------------------------------------------------------------------

    /// Recomputes the legal actions (the order `step` numbers them: draw or recycle, then moves from the
    /// waste, the tableau piles and the foundations, each to the foundation first, then the tableau).
    pub fn refresh_actions(&mut self) {
        let mut acts = std::mem::take(&mut self.actions);
        acts.clear();
        if !self.stock.is_empty() {
            acts.push(self.draw_action());
        } else if self.can_recycle() {
            let mut fields = [0.0; N_ACTION_FIELDS];
            fields[af::CARDS_MOVED] = self.waste.len() as f32;
            acts.push(Action { kind: Kind::Recycle, fields });
        }
        let mut undo = None;
        if !self.waste.is_empty() {
            self.moves_from(WASTE, self.waste.len() - 1, &mut acts, &mut undo);
        }
        for j in 0..N_TABLEAU {
            let p = TABLEAU + j as u8;
            for i in self.down[j] as usize..self.tab[j].len() {
                self.moves_from(p, i, &mut acts, &mut undo);
            }
        }
        for s in 0..N_SUITS {
            if self.found[s] > 0 {
                let p = FOUNDATION + s as u8;
                self.moves_from(p, self.found[s] as usize - 1, &mut acts, &mut undo);
            }
        }
        // Undoing the previous move is pointless, unless nothing else is left.
        if acts.is_empty()
            && let Some(a) = undo
        {
            acts.push(a);
        }
        self.actions = acts;
    }

    fn draw_action(&self) -> Action {
        let n = self.stock.len();
        let k = (self.draw as usize).min(n);
        let mut fields = [0.0; N_ACTION_FIELDS];
        fields[af::CARDS_MOVED] = k as f32;
        // The new waste top, if the player knows it (so the field never depends on an unseen card).
        let c = self.stock.get(n - k);
        if self.seen & bit(c) != 0 {
            let fs = self.found[suit(c) as usize];
            fields[af::EXPOSES_PLAYABLE] = self.has_a_place(c, fs, WASTE, true, |j| self.tab_top(j)) as i32 as f32;
        }
        Action { kind: Kind::Draw, fields }
    }

    /// Every legal move of the cards of pile `from` from position `index` up.
    fn moves_from(&self, from: u8, index: usize, acts: &mut Vec<Action>, undo: &mut Option<Action>) {
        let c = self.pile_card(from, index);
        let n_moved = self.pile_len(from) - index;
        let mut add = |to: u8, acts: &mut Vec<Action>| {
            let a = self.move_action(from, index, to);
            // Straight back where it came from; or, if that pile is now empty, to the first empty pile,
            // which is the same position up to the piles' order.
            let is_undo = self.last.is_some_and(|u| {
                u.card == c
                    && u.to == from
                    && (u.from == to
                        || (is_tableau(u.from)
                            && self.pile_len(u.from) == 0
                            && is_tableau(to)
                            && self.pile_len(to) == 0))
            });
            if is_undo {
                *undo = Some(a);
            } else {
                acts.push(a);
            }
        };
        if n_moved == 1 && !is_foundation(from) && self.found[suit(c) as usize] + 1 == rank(c) {
            add(FOUNDATION + suit(c), acts);
        }
        for j in 0..N_TABLEAU {
            let to = TABLEAU + j as u8;
            if to == from {
                continue;
            }
            match self.tab_top(j) {
                Some(t) => {
                    if builds_on(c, t) {
                        add(to, acts);
                    }
                }
                None => {
                    // Kings only; to the first empty pile only; never a king that would leave an empty
                    // pile behind (nothing under it), which would change nothing.
                    let pointless = is_tableau(from) && index == 0;
                    if rank(c) == 13 && Some(to) == self.first_empty() && !pointless {
                        add(to, acts);
                    }
                }
            }
        }
    }

    fn move_action(&self, from: u8, index: usize, to: u8) -> Action {
        let len = self.pile_len(from);
        let mut f = [0.0; N_ACTION_FIELDS];
        f[af::CARDS_MOVED] = (len - index) as f32;
        let mut reveals = false;
        if is_tableau(from) {
            let d = self.down[(from - TABLEAU) as usize] as usize;
            reveals = d > 0 && index == d;
            f[af::REVEALS] = reveals as i32 as f32;
            f[af::EMPTIES] = (index == 0) as i32 as f32;
        }
        let c = self.pile_card(from, index);
        if is_foundation(to) {
            f[af::SAFE] = self.safe_to_foundation(c) as i32 as f32;
        }
        f[af::EXPOSES_PLAYABLE] = self.exposes_playable(from, index, to) as i32 as f32;
        let new_max = is_foundation(to) && self.foundation_cards() + 1 > self.max_found;
        f[af::PROGRESS] = (reveals || from == WASTE || new_max) as i32 as f32;
        Action { kind: Kind::Move { from, index: index as u8, to }, fields: f }
    }

    /// After the move, the card it uncovers in the source pile is known to the player and can move on
    /// (to its foundation, or onto another tableau pile's top). Always false when the uncovered card is
    /// face down, so the field never depends on an unseen card.
    fn exposes_playable(&self, from: u8, index: usize, to: u8) -> bool {
        if index == 0 {
            return false;
        }
        let e = match from {
            WASTE => self.waste.get(index - 1),
            p if is_tableau(p) => {
                let j = (p - TABLEAU) as usize;
                if index - 1 < self.down[j] as usize {
                    return false;
                }
                self.tab[j].get(index - 1)
            }
            _ => return false,
        };
        let moved_top = self.pile_card(from, self.pile_len(from) - 1);
        let mut fs = self.found[suit(e) as usize];
        if to == FOUNDATION + suit(e) {
            fs += 1;
        }
        self.has_a_place(e, fs, from, from == WASTE || index > 1, |j| {
            if TABLEAU + j as u8 == to { Some(moved_top) } else { self.tab_top(j) }
        })
    }

    // ---- decisions ------------------------------------------------------------------------------

    /// Applies legal action `index` and advances to the next decision point.
    pub fn apply(&mut self, index: usize) {
        let a = self.actions[index];
        if let Some(memory) = &mut self.memory {
            if memory.recent.len() == MAX_IDLE as usize {
                memory.recent.pop_front();
            }
            memory.recent.push_back((memory.layout, a.kind));
        }
        self.decisions += 1;
        self.idle += 1;
        self.last = None;
        self.apply_kind(a.kind);
        self.settle();
        if !self.is_over() && let Some(mut memory) = self.memory.take() {
            memory.layout = self.visible_layout();
            self.memory = Some(memory);
        }
    }

    /// Copies the state without allocating a new action list.
    pub(crate) fn without_actions(&self) -> Solitaire {
        Solitaire {
            draw: self.draw,
            stock: self.stock,
            waste: self.waste,
            found: self.found,
            tab: self.tab,
            down: self.down,
            seen: self.seen,
            decisions: self.decisions,
            idle: self.idle,
            passes: self.passes,
            pass_progress: self.pass_progress,
            last_pass_progress: self.last_pass_progress,
            max_found: self.max_found,
            revealed: self.revealed,
            last: self.last,
            dead_position_detection: self.dead_position_detection,
            memory: None,
            end: self.end,
            actions: Vec::new(),
        }
    }

    /// Generates a superset of legal actions for proofs that do not track the last move.
    pub(crate) fn refresh_actions_allowing_undo(&mut self) {
        self.last = None;
        self.refresh_actions();
    }

    /// The position after applying the card movement and pass updates of a legal action.
    pub(crate) fn after(&self, kind: Kind) -> Solitaire {
        let mut h = self.without_actions();
        h.apply_kind(kind);
        h
    }

    fn apply_kind(&mut self, kind: Kind) {
        match kind {
            Kind::Draw => {
                for _ in 0..(self.draw as usize).min(self.stock.len()) {
                    let c = self.stock.pop().expect("stock card");
                    self.seen |= bit(c);
                    self.waste.push(c);
                }
            }
            Kind::Recycle => {
                // The first card drawn in the pass that ended is the first drawn in the next.
                while let Some(c) = self.waste.pop() {
                    self.stock.push(c);
                }
                self.passes += 1;
                self.last_pass_progress = self.pass_progress;
                self.pass_progress = false;
            }
            Kind::Move { from, index, to } => self.do_move(from, index as usize, to),
        }
    }

    fn do_move(&mut self, from: u8, index: usize, to: u8) {
        let len = self.pile_len(from);
        let mut moved = [0u8; 13];
        let n = len - index;
        for (k, m) in moved[..n].iter_mut().enumerate() {
            *m = self.pile_card(from, index + k);
        }
        match from {
            WASTE => {
                self.waste.pop();
            }
            p if is_foundation(p) => self.found[(p - FOUNDATION) as usize] -= 1,
            p => self.tab[(p - TABLEAU) as usize].truncate(index),
        }
        if is_foundation(to) {
            assert!(n == 1 && to == FOUNDATION + suit(moved[0]), "illegal foundation move");
            self.found[suit(moved[0]) as usize] += 1;
        } else {
            for &c in &moved[..n] {
                self.tab[(to - TABLEAU) as usize].push(c);
            }
        }
        let mut progress = from == WASTE;
        let mut flipped = false;
        if is_tableau(from) {
            let j = (from - TABLEAU) as usize;
            if self.down[j] > 0 && self.tab[j].len() == self.down[j] as usize {
                self.down[j] -= 1;
                self.seen |= bit(self.tab[j].top().unwrap());
                self.revealed += 1;
                flipped = true;
                progress = true;
            }
        }
        let total = self.foundation_cards();
        if total > self.max_found {
            self.max_found = total;
            progress = true;
        }
        if !flipped && from != WASTE {
            self.last = Some(Undo { card: moved[0], from, to });
        }
        if progress {
            self.idle = 0;
            self.pass_progress = true;
        }
    }

    /// After a change: the game is won, lost, or has its next legal actions.
    fn settle(&mut self) {
        if self.stock.is_empty() && self.waste.is_empty() && self.face_down() == 0 {
            // Auto-complete: every card left is face up in tableau runs, so the lowest card left is
            // always on top of its pile and fits its foundation.
            self.found = [13; N_SUITS];
            self.max_found = N_CARDS as u8;
            self.tab = [Stack::default(); N_TABLEAU];
            self.end = End::Won;
        } else if self.decisions >= MAX_DECISIONS {
            self.end = End::DecisionLimit;
        } else if self.idle >= MAX_IDLE {
            self.end = End::IdleLimit;
        } else {
            self.refresh_actions();
            if self.actions.is_empty() {
                self.end = End::Stuck;
            } else if self.dead_position_detection {
                self.check_dead_position();
            }
        }
        if self.is_over() {
            self.actions.clear();
        }
    }

    /// Frame index of the first card of each pile (cards go out pile by pile, bottom to top).
    pub fn pile_offsets(&self) -> [usize; N_PILES] {
        let mut off = [0usize; N_PILES];
        let mut k = 0;
        for (p, o) in off.iter_mut().enumerate() {
            *o = k;
            k += self.pile_len(p as u8);
        }
        off
    }

    /// A readable name for an action (describe, tests).
    pub fn action_text(&self, a: &Action) -> String {
        match a.kind {
            Kind::Draw => format!("draw {}", (self.draw as usize).min(self.stock.len())),
            Kind::Recycle => format!("turn the waste over ({} cards)", self.waste.len()),
            Kind::Move { from, index, to } => {
                let c = self.pile_card(from, index as usize);
                let n = self.pile_len(from) - index as usize;
                let what = if n > 1 { format!("{} (+{} on it)", label(c), n - 1) } else { label(c) };
                format!("move {what} from {} to {}", pile_name(from), pile_name(to))
            }
        }
    }
}

pub fn pile_name(p: u8) -> String {
    match p {
        STOCK => "stock".into(),
        WASTE => "waste".into(),
        p if is_foundation(p) => format!("foundation {}", SUIT_NAMES[(p - FOUNDATION) as usize]),
        p => format!("tableau {}", p - TABLEAU + 1),
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub fn cards(s: &str) -> Vec<u8> {
        s.split_whitespace().map(parse).collect()
    }

    /// A position from text: tableau piles as "down | up" (bottom first), `stock` and `waste` top last.
    pub fn layout(draw: u8, stock: &str, waste: &str, found: [u8; 4], piles: [&str; 7]) -> Solitaire {
        let mut tab = [Stack::default(); N_TABLEAU];
        let mut down = [0u8; N_TABLEAU];
        for (j, p) in piles.iter().enumerate() {
            let (d, u) = p.split_once('|').unwrap_or(("", p));
            let d = cards(d);
            down[j] = d.len() as u8;
            tab[j] = Stack::from_slice(&[d, cards(u)].concat());
        }
        Solitaire::from_layout(
            draw,
            Stack::from_slice(&cards(stock)),
            Stack::from_slice(&cards(waste)),
            found,
            tab,
            down,
        )
    }

    /// The legal actions as text, in order.
    pub fn texts(g: &Solitaire) -> Vec<String> {
        g.actions.iter().map(|a| g.action_text(a)).collect()
    }

    pub fn find(g: &Solitaire, text: &str) -> usize {
        let t = texts(g);
        t.iter().position(|x| x == text).unwrap_or_else(|| panic!("no action {text:?} in {t:#?}"))
    }

    pub fn has(g: &Solitaire, text: &str) -> bool {
        texts(g).iter().any(|x| x == text)
    }

    #[test]
    fn card_helpers() {
        assert_eq!(parse("AC"), 0);
        assert_eq!(parse("KS"), 51);
        assert_eq!(parse("10h"), parse("TH"));
        assert_eq!(label(parse("10H")), "10H");
        assert!(is_red(parse("QD")) && is_red(parse("2H")) && !is_red(parse("2C")) && !is_red(parse("JS")));
        assert!(builds_on(parse("6H"), parse("7S")) && !builds_on(parse("6H"), parse("7D")));
        assert!(!builds_on(parse("6H"), parse("8S")));
    }

    #[test]
    fn the_deal() {
        let g = Solitaire::start(5, 1);
        for j in 0..N_TABLEAU {
            assert_eq!((g.tab[j].len(), g.down[j] as usize), (j + 1, j));
        }
        assert_eq!((g.stock.len(), g.waste.len(), g.foundation_cards()), (24, 0, 0));
        let mut all: Vec<u8> = g.stock.as_slice().to_vec();
        for t in &g.tab {
            all.extend_from_slice(t.as_slice());
        }
        all.sort();
        assert_eq!(all, (0..52).collect::<Vec<u8>>());
        assert_eq!(g.seen.count_ones(), 7);
        assert_ne!(Solitaire::start(6, 1).stock, g.stock);
        assert_eq!(Solitaire::start(5, 3).tab, g.tab); // the setting does not change the deal
    }

    #[test]
    fn moves_onto_the_tableau_need_one_rank_lower_and_the_other_colour() {
        let g = layout(1, "", "6H", [0; 4], ["7S", "7D", "AD | 5C", "8H", "", "", "KC"]);
        let t = texts(&g);
        assert!(t.contains(&"move 6H from waste to tableau 1".into()));
        assert!(!t.iter().any(|x| x.starts_with("move 6H") && x.ends_with("tableau 2")));
        assert!(t.contains(&"move 7S from tableau 1 to tableau 4".into()));
        assert!(!t.iter().any(|x| x.starts_with("move 5C")));
        // The stock is empty, so the waste may be turned over (the first pass has no progress yet, but a
        // pass without progress is allowed once).
        assert!(t.contains(&"turn the waste over (1 cards)".into()));
    }

    #[test]
    fn sequences_move_together_from_any_face_up_card() {
        let g = layout(1, "AS", "", [0; 4], ["2C 3C | 9S 8H 7C 6D", "10D", "9D", "AD", "2D", "3D", "4D"]);
        // 9S..6D onto 10D: four cards, and it turns up 3C.
        let i = find(&g, "move 9S (+3 on it) from tableau 1 to tableau 2");
        assert_eq!(g.actions[i].fields[af::CARDS_MOVED], 4.0);
        assert_eq!(g.actions[i].fields[af::REVEALS], 1.0);
        let mut g2 = g.clone();
        g2.apply(i);
        assert_eq!(g2.tab[1].as_slice(), cards("10D 9S 8H 7C 6D").as_slice());
        assert_eq!((g2.tab[0].len(), g2.down[0]), (2, 1));
        assert_eq!(g2.revealed, 1);
        assert!(g2.seen & bit(parse("3C")) != 0 && g2.seen & bit(parse("2C")) == 0);
        // 8H..6D cannot go onto the red 9D.
        assert!(!has(&g, "move 8H (+2 on it) from tableau 1 to tableau 3"));
    }

    #[test]
    fn partial_sequences_move_too() {
        let g = layout(1, "AS", "", [0; 4], ["9S 8H 7C", "8D", "QH", "QD", "QS", "QC", "KH"]);
        assert!(has(&g, "move 7C from tableau 1 to tableau 2"));
        let i = find(&g, "move 7C from tableau 1 to tableau 2");
        assert_eq!(g.actions[i].fields[af::REVEALS], 0.0);
        assert_eq!(g.actions[i].fields[af::EMPTIES], 0.0);
    }

    #[test]
    fn empty_piles_take_kings_only_and_only_the_first_empty_pile() {
        let g = layout(1, "AS", "KD", [0; 4], ["", "QC", "", "2C | KS QH", "5S | QS", "", "KH"]);
        let t = texts(&g);
        assert!(t.contains(&"move KD from waste to tableau 1".into()));
        assert!(!t.iter().any(|x| x.contains("to tableau 3") || x.contains("to tableau 6")));
        assert!(t.contains(&"move KS (+1 on it) from tableau 4 to tableau 1".into()));
        assert!(!t.iter().any(|x| x.starts_with("move QS") && x.ends_with("tableau 1")));
        // KH alone in its pile: moving it to another empty pile would change nothing.
        assert!(!t.iter().any(|x| x.starts_with("move KH")));
        assert!(t.contains(&"move QS from tableau 5 to tableau 7".into()));
        assert!(t.contains(&"move QC from tableau 2 to tableau 7".into()));
    }

    #[test]
    fn foundations_build_up_by_suit_and_give_cards_back() {
        let g = layout(1, "AS", "2H", [0, 0, 1, 2], ["3S", "3H", "4C", "", "", "", ""]);
        let t = texts(&g);
        assert!(t.contains(&"move 2H from waste to foundation hearts".into()));
        assert!(t.contains(&"move 3S from tableau 1 to foundation spades".into()));
        assert!(!t.iter().any(|x| x.starts_with("move 3H") && x.contains("foundation")));
        // Back from the foundation: 2S onto the red 3H (AH would need a black 2 on top of a pile).
        assert!(t.contains(&"move 2S from foundation spades to tableau 2".into()));
        let mut g2 = g.clone();
        g2.apply(find(&g, "move 2S from foundation spades to tableau 2"));
        assert_eq!(g2.found, [0, 0, 1, 1]);
        assert_eq!(g2.tab[1].as_slice(), cards("3H 2S").as_slice());
        assert_eq!(g2.max_found, 3);
        // Moving it straight back is an exact undo, so it is not offered.
        assert!(!has(&g2, "move 2S from tableau 2 to foundation spades"));
        // Only the top card goes to a foundation.
        let g3 = layout(1, "AS", "", [0; 4], ["2C | AH 3D", "", "", "", "", "", ""]);
        assert!(!texts(&g3).iter().any(|x| x.contains("foundation")));
    }

    #[test]
    fn safe_foundation_moves() {
        let g = layout(1, "9S", "", [2, 1, 2, 3], ["", "", "", "", "", "", "KC"]);
        assert!(g.safe_to_foundation(parse("AD")) && g.safe_to_foundation(parse("2C")));
        assert!(!g.safe_to_foundation(parse("3C"))); // the 2D is still out, and could go on the 3C
        let g2 = layout(1, "9S", "", [2, 2, 2, 3], ["", "", "", "", "", "", "KC"]);
        assert!(g2.safe_to_foundation(parse("3C")) && g2.safe_to_foundation(parse("3H")));
        assert!(!g2.safe_to_foundation(parse("4S")));
    }

    #[test]
    fn draw_one_and_draw_three_and_recycling() {
        // Stock top last: AC is drawn first.
        let mut g = layout(3, "9C 8C 7C 6C 5C 4C 3C 2C AC", "", [0; 4], ["KH", "KD", "KS", "", "", "", ""]);
        assert_eq!(g.seen.count_ones(), 3);
        g.apply(find(&g, "draw 3"));
        assert_eq!(g.waste.as_slice(), cards("AC 2C 3C").as_slice());
        assert_eq!(g.seen.count_ones(), 6);
        g.apply(find(&g, "draw 3"));
        g.apply(find(&g, "draw 3"));
        assert_eq!(g.waste.top(), Some(parse("9C")));
        assert!(g.stock.is_empty());
        assert!(has(&g, "turn the waste over (9 cards)"));
        g.apply(find(&g, "turn the waste over (9 cards)"));
        assert_eq!(g.stock.top(), Some(parse("AC")));
        assert_eq!((g.passes, g.unseen_stock()), (1, 0));
        // Draw 1 with fewer cards than the draw count.
        let mut g1 = layout(3, "2C AC", "", [0; 4], ["KH", "", "", "", "", "", ""]);
        g1.apply(find(&g1, "draw 2"));
        assert_eq!(g1.waste.as_slice(), cards("AC 2C").as_slice());
        let mut g2 = layout(1, "2C AC", "", [0; 4], ["KH", "", "", "", "", "", ""]);
        g2.apply(find(&g2, "draw 1"));
        assert_eq!(g2.waste.as_slice(), cards("AC").as_slice());
        assert!(has(&g2, "move AC from waste to foundation clubs"));
    }

    #[test]
    fn the_stock_closes_after_two_passes_without_progress() {
        let mut g = layout(1, "5D 9H", "", [0; 4], ["3C | QC", "3S | QS", "", "", "", "", ""]);
        // The first pass (the stock not yet seen) may make no progress.
        g.apply(find(&g, "draw 1"));
        g.apply(find(&g, "draw 1"));
        assert!(g.can_recycle());
        g.apply(find(&g, "turn the waste over (2 cards)"));
        // Nor the second, but after that the waste stays where it is.
        g.apply(find(&g, "draw 1"));
        g.apply(find(&g, "draw 1"));
        assert!(!g.can_recycle() && g.stock_closed());
        // Nothing else to do: stuck, lost.
        assert!(g.is_over() && g.end == End::Stuck && !g.won());
        assert_eq!(g.scalars(), [0.0, 0.0, 5.0, 1.0, End::Stuck as i32 as f32]);
    }

    #[test]
    fn progress_reopens_the_stock() {
        let mut g = layout(1, "JH 9H", "", [0; 4], ["3C | QC", "4D | 10S", "", "", "", "", ""]);
        g.apply(find(&g, "draw 1"));
        g.apply(find(&g, "draw 1"));
        g.apply(find(&g, "turn the waste over (2 cards)"));
        g.apply(find(&g, "draw 1"));
        g.apply(find(&g, "draw 1"));
        assert!(g.stock_closed());
        assert!(!g.is_over()); // a waste move is still there: JH onto QC
        g.apply(find(&g, "move JH from waste to tableau 1"));
        assert!(g.pass_progress && g.can_recycle() && g.idle == 0);
    }

    #[test]
    fn idle_and_decision_limits_end_the_game() {
        // A jack shuttles between two queens; nothing else can ever happen.
        let mut g = layout(1, "", "", [0; 4], ["2C | QH JS", "2S | QD", "", "", "", "", ""]);
        let mut steps = 0;
        while !g.is_over() {
            assert!(g.actions.iter().all(|a| a.fields[af::PROGRESS] == 0.0));
            g.apply(0);
            steps += 1;
        }
        assert_eq!((g.end, steps), (End::IdleLimit, MAX_IDLE));
        let mut g = layout(1, "", "", [0; 4], ["2C | QH JS", "2S | QD", "", "", "", "", ""]);
        g.idle = 0;
        g.decisions = MAX_DECISIONS - 1;
        g.apply(0);
        assert_eq!(g.end, End::DecisionLimit);
    }

    #[test]
    fn memory_counts_the_same_visible_layout_and_action() {
        let g = layout(1, "", "", [0; 4], ["2C | QH JS", "2S | QD", "", "", "", "", ""]);
        let mut g = g.with_memory(true);
        assert_eq!(g.repeats(0), 0);
        g.apply(0);
        assert_eq!(g.repeats(0), 0);
        g.apply(0);
        assert_eq!(g.repeats(0), 1);
        g.apply(0);
        g.apply(0);
        assert_eq!(g.repeats(0), 2);
        let mut copy = g.without_actions();
        copy.refresh_actions();
        assert_eq!(copy.repeats(0), 0);
    }

    #[test]
    fn an_exact_undo_is_not_offered_unless_it_is_the_only_move() {
        let mut g = layout(1, "AS", "", [0; 4], ["2C | QH", "2S | QD", "2D | JS", "", "", "", ""]);
        g.apply(find(&g, "move JS from tableau 3 to tableau 1"));
        assert_eq!(g.revealed, 1); // the move turned up 2D, so it cannot be undone exactly: no prune
        let mut g = layout(1, "AS", "", [0; 4], ["2C | QD", "2S | 9H", "4C | KS QH JS", "", "", "", ""]);
        g.apply(find(&g, "move JS from tableau 3 to tableau 1"));
        assert_eq!((g.revealed, g.idle), (0, 1));
        assert!(!has(&g, "move JS from tableau 1 to tableau 3"));
        assert!(has(&g, "move KS (+1 on it) from tableau 3 to tableau 4"));
        // A card that emptied its pile may still move on to another pile (not an undo); a king that
        // emptied its pile may not move to another empty pile (the same position).
        let mut g = layout(1, "AS", "", [0; 4], ["JS", "2C | QD", "2S | QH", "", "", "", ""]);
        g.apply(find(&g, "move JS from tableau 1 to tableau 2"));
        assert!(has(&g, "move JS from tableau 2 to tableau 3"));
        assert!(!has(&g, "move JS from tableau 2 to tableau 1"));
        let mut g = layout(1, "AS", "", [12, 0, 0, 0], ["", "2C | QD", "", "", "", "", ""]);
        g.found = [13, 0, 0, 0];
        g.refresh_actions();
        g.apply(find(&g, "move KC from foundation clubs to tableau 1"));
        assert!(!has(&g, "move KC from tableau 1 to foundation clubs"));
        // The only move left is the undo: it is offered.
        let mut g = layout(1, "", "", [0; 4], ["2C | QH", "2S | QD JS", "", "", "", "", ""]);
        g.apply(find(&g, "move JS from tableau 2 to tableau 1"));
        assert_eq!(texts(&g), ["move JS from tableau 1 to tableau 2"]);
    }

    #[test]
    fn a_win_and_auto_complete() {
        let mut g = layout(1, "", "KH", [13, 13, 12, 13], ["", "", "", "", "", "", ""]);
        g.apply(find(&g, "move KH from waste to foundation hearts"));
        assert!(g.won() && g.is_over() && g.actions.is_empty());
        assert_eq!(g.scalars()[0], 52.0);
        // Everything face up, stock and waste empty: won at once.
        let g = layout(1, "", "", [11, 11, 11, 11], ["KC QD", "KD QC", "KH QS", "KS QH", "", "", ""]);
        assert!(g.won());
        let mut g = layout(1, "", "", [11, 11, 11, 10], ["KC QD", "KD QC", "KH | QS", "KS QH JS", "", "", ""]);
        assert!(!g.is_over());
        g.apply(find(&g, "move JS from tableau 4 to foundation spades"));
        assert!(!g.won());
        g.apply(find(&g, "move QS from tableau 3 to foundation spades"));
        assert!(g.won());
        assert_eq!(g.scalars(), [52.0, 1.0, 2.0, 0.0, 0.0]);
    }

    #[test]
    fn the_action_bound_holds_on_random_games() {
        let mut r = Rng::new(3);
        let mut most = 0;
        for seed in 0..300 {
            let mut g = Solitaire::start(seed, 1 + 2 * (seed % 2) as u8);
            while !g.is_over() {
                most = most.max(g.actions.len());
                assert!(g.actions.len() <= MAX_ACTIONS);
                let k = r.below(g.actions.len() as u32) as usize;
                g.apply(k);
            }
            assert!(g.decisions <= MAX_DECISIONS);
        }
        assert!(most >= 6, "{most}");
    }
}
