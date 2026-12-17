//! The rules of Hextrade (see README.md for the rulebook): state, legal actions and how each action
//! changes the state. Everything a seat may do is in `acts`, recomputed after every step; decisions
//! with nothing to decide (a seat that cannot pay what a proposal asks, a turn where ending it is the
//! only move) are resolved here without asking.

use std::sync::OnceLock;

use aa_sim::Rng;

use crate::board::*;

pub const MIN_SEATS: usize = 3;
pub const MAX_SEATS: usize = 4;

pub const N_RES: usize = 4;
pub const RESOURCES: [&str; N_RES] = ["reed", "salt", "copper", "silk"];
/// Terrain `r` yields resource `r`.
pub const TERRAINS: [&str; N_RES] = ["marsh", "saltpan", "copperhill", "grove"];
pub const REED: usize = 0;
pub const SALT: usize = 1;
pub const COPPER: usize = 2;
pub const SILK: usize = 3;

/// Points that win the game at once.
pub const TARGET: u8 = 10;
/// After this many rounds the game ends and the most points win (ties share).
pub const MAX_ROUNDS: u32 = 25;
/// Trade proposals a seat may make per turn.
pub const MAX_PROPOSALS: u8 = 2;

pub const MAX_POSTS: u8 = 6;
pub const MAX_WORKSHOPS: u8 = 3;
pub const MAX_TRAILS: u8 = 12;

pub type Cost = [u8; N_RES];
pub const TRAIL_COST: Cost = [1, 0, 1, 0];
pub const POST_COST: Cost = [1, 1, 0, 1];
pub const WORKSHOP_COST: Cost = [0, 2, 2, 1];
/// Every seat starts with one card of each resource, then picks its provisions in secret.
pub const START_HAND: Cost = [1, 1, 1, 1];
/// Every seat after the first in turn order is dealt one extra card at random, in secret, to make up
/// for moving later (with the setup snake starting from the last seat, this evens the seats out for
/// the reference bot; see README.md).
pub const CATCH_UP: u8 = 1;

/// Market prices: cards of one other resource paid for one card. Each starts at `PRICE_BASE`, rises by
/// one with every purchase and every storm that floods its land, and drifts one step back towards
/// `PRICE_BASE` at the start of each round.
pub const PRICE_MIN: u8 = 2;
pub const PRICE_BASE: u8 = 3;
pub const PRICE_MAX: u8 = 5;

/// Contracts face up at a time.
pub const N_FACE_UP: usize = 3;
pub const NO_CONTRACT: u8 = u8::MAX;

/// Ordered pairs of different resources, in a fixed order (offers and contracts are built from them).
pub const PAIRS: [(usize, usize); 12] =
    [(0, 1), (0, 2), (0, 3), (1, 0), (1, 2), (1, 3), (2, 0), (2, 1), (2, 3), (3, 0), (3, 1), (3, 2)];

/// The trade menu: offer `o` gives `give_n` of `give` for `get_n` of `get`, with
/// (give_n, get_n) = (1, 1), (2, 1), (1, 2) for o / 12 = 0, 1, 2 and (give, get) = PAIRS[o % 12].
pub const N_OFFERS: usize = 36;
pub const OFFER_RATIOS: [(u8, u8); 3] = [(1, 1), (2, 1), (1, 2)];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Offer {
    pub give: usize,
    pub give_n: u8,
    pub get: usize,
    pub get_n: u8,
}

pub fn offer(o: u8) -> Offer {
    let (give, get) = PAIRS[o as usize % 12];
    let (give_n, get_n) = OFFER_RATIOS[o as usize / 12];
    Offer { give, give_n, get, get_n }
}

pub fn offer_names() -> Vec<String> {
    (0..N_OFFERS as u8)
        .map(|o| {
            let x = offer(o);
            format!("give_{}_{}_for_{}_{}", x.give_n, RESOURCES[x.give], x.get_n, RESOURCES[x.get])
        })
        .collect()
}

/// Provisions: the two extra starting cards a seat picks in secret (pairs with repetition).
pub const N_PROVISIONS: usize = 10;
pub fn provisions(p: u8) -> (usize, usize) {
    const P: [(usize, usize); N_PROVISIONS] =
        [(0, 0), (0, 1), (0, 2), (0, 3), (1, 1), (1, 2), (1, 3), (2, 2), (2, 3), (3, 3)];
    P[p as usize]
}

pub fn provision_names() -> Vec<String> {
    (0..N_PROVISIONS as u8)
        .map(|p| {
            let (a, b) = provisions(p);
            format!("{}_{}", RESOURCES[a], RESOURCES[b])
        })
        .collect()
}

/// A public contract: deliver `cost`, score `points`.
#[derive(Clone, Debug)]
pub struct ContractDef {
    pub name: String,
    pub cost: Cost,
    pub points: u8,
}

/// The 24 contracts: for each ordered pair (a, b) an order (2 a + 1 b, 1 point) and a charter
/// (3 a + 2 b, 2 points).
pub fn contracts() -> &'static [ContractDef] {
    static C: OnceLock<Vec<ContractDef>> = OnceLock::new();
    C.get_or_init(|| {
        let mut v = Vec::new();
        for (tier, (na, nb, points)) in [("order", (3, 1, 1)), ("charter", (4, 2, 2))] {
            for &(a, b) in &PAIRS {
                let mut cost = [0; N_RES];
                cost[a] = na;
                cost[b] = nb;
                v.push(ContractDef { name: format!("{tier}_{}_{}", RESOURCES[a], RESOURCES[b]), cost, points });
            }
        }
        v
    })
}

pub fn can_pay(hand: &Cost, cost: &Cost) -> bool {
    hand.iter().zip(cost).all(|(h, c)| h >= c)
}

/// Cards still missing to pay `cost` from `hand`.
pub fn missing(hand: &Cost, cost: &Cost) -> u8 {
    hand.iter().zip(cost).map(|(&h, &c)| c.saturating_sub(h)).sum()
}

fn pay(hand: &mut Cost, cost: &Cost) {
    assert!(can_pay(hand, cost), "paying {cost:?} from {hand:?}");
    for (h, c) in hand.iter_mut().zip(cost) {
        *h -= c;
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    /// Setup, snake order: place a post anywhere open.
    SetupPost,
    /// Setup: place a trail at the post just placed.
    SetupTrail,
    /// Each seat in turn order picks its provisions in secret.
    Provisions,
    /// The seat whose turn it is acts (after its roll).
    Main,
    /// A seat answers the current proposal.
    Answer,
    /// The proposer picks one of the seats that accepted, or cancels.
    Choose,
    Over,
}

pub const PHASE_NAMES: [&str; 6] = ["setup_post", "setup_trail", "provisions", "main", "answer", "choose"];

/// A seat's answer to the current proposal (public).
pub const ANSWER_NONE: u8 = 0;
pub const ANSWER_ASKED: u8 = 1;
pub const ANSWER_ACCEPTED: u8 = 2;
pub const ANSWER_REFUSED: u8 = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
    Post(u8),
    Trail(u8),
    Workshop(u8),
    /// Fulfil the contract in face-up slot k.
    Fulfil(u8),
    Market {
        buy: u8,
        pay: u8,
    },
    Propose(u8),
    Accept,
    Refuse,
    /// Trade with this seat (absolute), one that accepted.
    TradeWith(u8),
    Cancel,
    Provisions(u8),
    EndTurn,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Seat {
    /// Resource cards (hidden from the other seats; the total is public).
    pub hand: Cost,
    /// The cards of `hand`'s history no other seat saw: the catch-up card and the provisions.
    pub secret: Cost,
    /// What public play has shown about `secret`: at least `least[r]` and at most `most[r]` cards of
    /// resource `r` (a payment shows cards, a proposal nobody had to ask this seat about shows a lack).
    pub least: Cost,
    pub most: Cost,
    pub points: u8,
    pub posts: u8,
    pub workshops: u8,
    pub trails: u8,
    pub contracts: u8,
    /// Trades with other seats completed (as proposer or partner).
    pub trades: u8,
    pub market_buys: u8,
    /// Cards received from production.
    pub produced: u16,
    pub decisions: u16,
}

impl Seat {
    pub fn cards(&self) -> u8 {
        self.hand.iter().sum()
    }
}

/// One game.
#[derive(Clone, Debug)]
pub struct Hextrade {
    pub n: usize,
    pub terrain: [u8; N_HEXES],
    pub number: [u8; N_HEXES],
    /// The flooded number (its hexes produce nothing until the next storm); 0 for none.
    pub flood: u8,
    pub site_owner: [i8; N_SITES],
    pub edge_owner: [i8; N_EDGES],
    pub workshop: [i8; N_HEXES],
    pub seats: [Seat; MAX_SEATS],
    pub price: Cost,
    pub face_up: [u8; N_FACE_UP],
    pub deck: Vec<u8>,
    pub phase: Phase,
    /// Whose turn it is (in setup: the seat placing).
    pub cur: usize,
    pub to_play: usize,
    /// Setup: index into the snake order; the post just placed (for its trail).
    pub setup_k: usize,
    pub setup_site: u8,
    /// Round of play (1-based; 0 during setup).
    pub round: u32,
    /// Proposals made this turn.
    pub proposals: u8,
    /// The current proposal (Answer, Choose) and each seat's answer to it.
    pub offer: u8,
    pub answers: [u8; MAX_SEATS],
    /// The seat (relative to `cur`) being asked.
    pub answer_rel: usize,
    /// The last roll, higher die first ((0, 0) before the first).
    pub roll: (u8, u8),
    pub winners: Vec<usize>,
    pub decisions: u32,
    pub turns: u32,
    pub dice: Rng,
    pub acts: Vec<Act>,
}

// ---- planning capabilities (docs/protocol.md section 5.4) --------------------------------------

const _: () = assert!(CATCH_UP == 1, "redeal lists one catch-up card per seat");

impl Hextrade {
    /// Seat `s` just showed everyone at least `n` cards of resource `r`.
    fn shows_at_least(&mut self, s: usize, r: usize, n: u8) {
        let seat = &mut self.seats[s];
        let open = seat.hand[r] as i16 - seat.secret[r] as i16;
        seat.least[r] = seat.least[r].max((n as i16 - open).clamp(0, u8::MAX as i16) as u8);
    }

    /// Seat `s` just showed everyone it holds fewer than `n` cards of resource `r`.
    fn shows_fewer_than(&mut self, s: usize, r: usize, n: u8) {
        let seat = &mut self.seats[s];
        let open = seat.hand[r] as i16 - seat.secret[r] as i16;
        seat.most[r] = seat.most[r].min((n as i16 - 1 - open).clamp(0, u8::MAX as i16) as u8);
    }

    fn shows_cost(&mut self, s: usize, cost: &Cost) {
        for (r, &n) in cost.iter().enumerate() {
            self.shows_at_least(s, r, n);
        }
    }

    /// Every set of secret cards seat `s` may hold given public history, once per way of getting it
    /// (a uniform catch-up card, any provisions). Uses public facts only: the seat's place in turn
    /// order, whether it has picked provisions, its open balance and the bounds play has shown.
    fn possible_secrets(&self, s: usize) -> Vec<Cost> {
        let seat = &self.seats[s];
        let catch_up = s > 0;
        let picked = seat.secret.iter().sum::<u8>() > u8::from(catch_up);
        let mut out = Vec::new();
        for c in 0..if catch_up { N_RES } else { 1 } {
            for p in 0..if picked { N_PROVISIONS } else { 1 } {
                let mut secret = [0u8; N_RES];
                if catch_up {
                    secret[c] += 1;
                }
                if picked {
                    let (a, b) = provisions(p as u8);
                    secret[a] += 1;
                    secret[b] += 1;
                }
                let fits = (0..N_RES).all(|r| {
                    let open = seat.hand[r] as i16 - seat.secret[r] as i16;
                    secret[r] >= seat.least[r] && secret[r] <= seat.most[r] && open + secret[r] as i16 >= 0
                });
                if fits {
                    out.push(secret);
                }
            }
        }
        out
    }

    /// The same game as the seat to play knows it, with the rest drawn again from `rng`: every other
    /// seat's secret cards (so its hand, within what public play has shown), the order of the contract
    /// deck and the dice to come. `None` when public history leaves a seat no possible hand (never in a
    /// game played by the rules): the caller gets no world rather than the real one.
    pub fn redeal(&self, rng: &mut Rng) -> Option<Hextrade> {
        let mut w = self.clone();
        for s in (0..self.n).filter(|&s| s != self.to_play) {
            let options = self.possible_secrets(s);
            if options.is_empty() {
                return None;
            }
            let secret = options[rng.below(options.len() as u32) as usize];
            let seat = &mut w.seats[s];
            for r in 0..N_RES {
                seat.hand[r] = (seat.hand[r] as i16 - seat.secret[r] as i16 + secret[r] as i16) as u8;
            }
            seat.secret = secret;
        }
        w.deck.sort_unstable();
        rng.shuffle(&mut w.deck);
        w.dice = Rng::new(rng.next_u64());
        Some(w)
    }

    pub fn state_key(&self) -> u64 {
        aa_sim::Key::new().debug(self).finish()
    }

    /// Hashes what the seat to play knows: the public state, its own cards, and for every other seat
    /// the open balance of each resource (cards minus secret cards) in place of the cards.
    pub fn observation_key(&self) -> u64 {
        let mut w = self.clone();
        let mut key = aa_sim::Key::new();
        for s in (0..self.n).filter(|&s| s != self.to_play) {
            let seat = &mut w.seats[s];
            for r in 0..N_RES {
                key = key.i64(seat.hand[r] as i64 - seat.secret[r] as i64);
            }
            key = key.u64(seat.secret.iter().sum::<u8>() as u64);
            (seat.hand, seat.secret) = ([0; N_RES], [0; N_RES]);
        }
        w.deck.sort_unstable();
        w.dice = Rng::new(0);
        key.debug(&w).finish()
    }

    /// A crude public estimate of each seat's share of the win: its points, plus one.
    pub fn heuristic(&self, scores: &mut [f32]) {
        let total: f32 = self.seats[..self.n].iter().map(|s| s.points as f32 + 1.0).sum();
        for (v, s) in scores.iter_mut().zip(&self.seats[..self.n]) {
            *v = (s.points as f32 + 1.0) / total;
        }
    }
}

impl Hextrade {
    pub fn new(seed: u64, players: usize) -> Hextrade {
        assert!((MIN_SEATS..=MAX_SEATS).contains(&players), "players = {players}");
        let mut board_rng = Rng::stream(seed, 1);
        let (terrain, number) = roll_layout(&mut board_rng);
        let mut deck: Vec<u8> = (0..contracts().len() as u8).collect();
        Rng::stream(seed, 2).shuffle(&mut deck);
        let mut face_up = [NO_CONTRACT; N_FACE_UP];
        for slot in face_up.iter_mut() {
            *slot = deck.pop().unwrap();
        }
        let mut seats = [Seat::default(); MAX_SEATS];
        let mut deal = Rng::stream(seed, 4);
        for (k, s) in seats.iter_mut().take(players).enumerate() {
            s.hand = START_HAND;
            s.most = [u8::MAX; N_RES];
            for _ in 0..if k > 0 { CATCH_UP } else { 0 } {
                let r = deal.below(N_RES as u32) as usize;
                s.hand[r] += 1;
                s.secret[r] += 1;
            }
        }
        let mut g = Hextrade {
            n: players,
            terrain,
            number,
            flood: 0,
            site_owner: [-1; N_SITES],
            edge_owner: [-1; N_EDGES],
            workshop: [-1; N_HEXES],
            seats,
            price: [PRICE_BASE; N_RES],
            face_up,
            deck,
            phase: Phase::SetupPost,
            cur: players - 1,
            to_play: players - 1,
            setup_k: 0,
            setup_site: 0,
            round: 0,
            proposals: 0,
            offer: 0,
            answers: [ANSWER_NONE; MAX_SEATS],
            answer_rel: 0,
            roll: (0, 0),
            winners: Vec::new(),
            decisions: 0,
            turns: 0,
            dice: Rng::stream(seed, 3),
            acts: Vec::new(),
        };
        g.settle();
        g
    }

    pub fn is_over(&self) -> bool {
        self.phase == Phase::Over
    }

    /// The absolute seat `rel` places after `from` in turn order.
    pub fn seat_after(&self, from: usize, rel: usize) -> usize {
        (from + rel) % self.n
    }

    /// `seat` numbered relative to `viewer` (0 = the viewer, 1 = next in turn order, ...).
    pub fn rel(&self, viewer: usize, seat: usize) -> usize {
        (seat + self.n - viewer) % self.n
    }

    /// The seat placing at setup step k: a snake that starts with the last seat in turn order
    /// (n-1..0, then 0..n-1), so the seat that moves first in play places in the middle.
    pub fn snake(&self, k: usize) -> usize {
        if k < self.n { self.n - 1 - k } else { k - self.n }
    }

    pub fn in_setup(&self) -> bool {
        matches!(self.phase, Phase::SetupPost | Phase::SetupTrail | Phase::Provisions)
    }

    // ---- the board -----------------------------------------------------------------------------

    /// Free, and no post on a neighboring site.
    pub fn site_open(&self, s: usize) -> bool {
        self.site_owner[s] < 0 && topo().site_neighbors[s].iter().all(|&v| self.site_owner[v as usize] < 0)
    }

    fn touches_own_trail(&self, s: usize, me: usize) -> bool {
        topo().site_edges[s].iter().any(|&e| self.edge_owner[e as usize] == me as i8)
    }

    /// Where `me` may build a post now (cost aside).
    pub fn post_sites(&self, me: usize) -> impl Iterator<Item = usize> + '_ {
        (0..N_SITES).filter(move |&s| self.site_open(s) && self.touches_own_trail(s, me))
    }

    /// Whether `me` may build a trail on edge `e` now (cost aside): it is free and continues `me`'s
    /// network from one of its ends, never through another seat's post.
    pub fn trail_ok(&self, e: usize, me: usize) -> bool {
        if self.edge_owner[e] >= 0 {
            return false;
        }
        topo().edge_sites[e].iter().any(|&v| {
            let o = self.site_owner[v as usize];
            o == me as i8 || (o < 0 && self.touches_own_trail(v as usize, me))
        })
    }

    pub fn workshop_ok(&self, h: usize, me: usize) -> bool {
        self.workshop[h] < 0 && topo().hex_sites[h].iter().any(|&v| self.site_owner[v as usize] == me as i8)
    }

    /// Production chance of hex `h` per roll (0 while flooded).
    pub fn hex_chance(&self, h: usize) -> f32 {
        if self.number[h] == self.flood { 0.0 } else { chance(self.number[h]) }
    }

    /// Expected cards per roll a post on site `s` would collect.
    pub fn site_production(&self, s: usize) -> f32 {
        topo().site_hexes[s].iter().map(|&h| self.hex_chance(h as usize)).sum()
    }

    /// Expected cards of each resource per roll that `seat` collects.
    pub fn income(&self, seat: usize) -> [f32; N_RES] {
        let t = topo();
        let mut inc = [0.0; N_RES];
        for h in 0..N_HEXES {
            let p = self.hex_chance(h);
            if p == 0.0 {
                continue;
            }
            let k = t.hex_sites[h].iter().filter(|&&v| self.site_owner[v as usize] == seat as i8).count()
                + (self.workshop[h] == seat as i8) as usize;
            inc[self.terrain[h] as usize] += p * k as f32;
        }
        inc
    }

    // ---- legal actions ---------------------------------------------------------------------------

    fn refresh(&mut self) {
        let mut acts = std::mem::take(&mut self.acts);
        acts.clear();
        let me = self.to_play;
        let t = topo();
        match self.phase {
            Phase::SetupPost => acts.extend((0..N_SITES).filter(|&s| self.site_open(s)).map(|s| Act::Post(s as u8))),
            Phase::SetupTrail => acts.extend(
                t.site_edges[self.setup_site as usize]
                    .iter()
                    .filter(|&&e| self.edge_owner[e as usize] < 0)
                    .map(|&e| Act::Trail(e)),
            ),
            Phase::Provisions => acts.extend((0..N_PROVISIONS as u8).map(Act::Provisions)),
            Phase::Main => {
                let seat = &self.seats[me];
                let hand = seat.hand;
                if seat.posts < MAX_POSTS && can_pay(&hand, &POST_COST) {
                    acts.extend(self.post_sites(me).map(|s| Act::Post(s as u8)));
                }
                if seat.trails < MAX_TRAILS && can_pay(&hand, &TRAIL_COST) {
                    acts.extend((0..N_EDGES).filter(|&e| self.trail_ok(e, me)).map(|e| Act::Trail(e as u8)));
                }
                if seat.workshops < MAX_WORKSHOPS && can_pay(&hand, &WORKSHOP_COST) {
                    acts.extend((0..N_HEXES).filter(|&h| self.workshop_ok(h, me)).map(|h| Act::Workshop(h as u8)));
                }
                for (k, &c) in self.face_up.iter().enumerate() {
                    if c != NO_CONTRACT && can_pay(&hand, &contracts()[c as usize].cost) {
                        acts.push(Act::Fulfil(k as u8));
                    }
                }
                for buy in 0..N_RES {
                    for pay in 0..N_RES {
                        if pay != buy && hand[pay] >= self.price[buy] {
                            acts.push(Act::Market { buy: buy as u8, pay: pay as u8 });
                        }
                    }
                }
                if self.proposals < MAX_PROPOSALS {
                    for o in 0..N_OFFERS as u8 {
                        let x = offer(o);
                        if hand[x.give] >= x.give_n {
                            acts.push(Act::Propose(o));
                        }
                    }
                }
                acts.push(Act::EndTurn);
            }
            Phase::Answer => acts.extend([Act::Accept, Act::Refuse]),
            Phase::Choose => {
                for rel in 1..self.n {
                    let s = self.seat_after(self.cur, rel);
                    if self.answers[s] == ANSWER_ACCEPTED {
                        acts.push(Act::TradeWith(s as u8));
                    }
                }
                acts.push(Act::Cancel);
            }
            Phase::Over => {}
        }
        self.acts = acts;
    }

    /// Moves to the next real decision: asks the next seat that can pay for the proposal (the others
    /// refuse without being asked), and ends turns where ending the turn is the only move.
    fn settle(&mut self) {
        loop {
            if self.phase == Phase::Answer && !self.next_answer() {
                continue;
            }
            self.refresh();
            if self.phase == Phase::Main && self.acts.len() == 1 {
                self.end_turn();
                continue;
            }
            return;
        }
    }

    /// In the answer phase: finds the next seat that can pay and asks it (true), or, when every seat
    /// has answered, moves on to the proposer's choice or back to its turn (false).
    fn next_answer(&mut self) -> bool {
        let x = offer(self.offer);
        while self.answer_rel < self.n {
            let s = self.seat_after(self.cur, self.answer_rel);
            if self.seats[s].hand[x.get] >= x.get_n {
                self.shows_at_least(s, x.get, x.get_n);
                self.answers[s] = ANSWER_ASKED;
                self.to_play = s;
                return true;
            }
            self.shows_fewer_than(s, x.get, x.get_n);
            self.answers[s] = ANSWER_REFUSED;
            self.answer_rel += 1;
        }
        if self.answers.contains(&ANSWER_ACCEPTED) {
            self.phase = Phase::Choose;
        } else {
            self.close_proposal();
        }
        self.to_play = self.cur;
        false
    }

    fn close_proposal(&mut self) {
        self.answers = [ANSWER_NONE; MAX_SEATS];
        self.answer_rel = 0;
        self.phase = Phase::Main;
        self.to_play = self.cur;
    }

    // ---- turns and production -------------------------------------------------------------------

    fn start_turn(&mut self) {
        self.turns += 1;
        self.proposals = 0;
        self.phase = Phase::Main;
        self.to_play = self.cur;
        let (a, b) = (self.dice.range(1, 6) as u8, self.dice.range(1, 6) as u8);
        self.roll = (a.max(b), a.min(b));
        if a == b {
            self.storm(a);
        } else {
            self.produce(a.max(b));
        }
    }

    /// Every unflooded hex numbered `n` gives one card of its resource to each post on its corners and
    /// one to the owner of its workshop.
    pub fn produce(&mut self, n: u8) {
        if n == self.flood {
            return;
        }
        let t = topo();
        for h in 0..N_HEXES {
            if self.number[h] != n {
                continue;
            }
            let r = self.terrain[h] as usize;
            let owners = t.hex_sites[h].iter().map(|&v| self.site_owner[v as usize]).chain([self.workshop[h]]);
            for o in owners.filter(|&o| o >= 0) {
                let seat = &mut self.seats[o as usize];
                seat.hand[r] += 1;
                seat.produced += 1;
            }
        }
    }

    /// Doubles of `k`: the old flood recedes and the hexes numbered `k` flood (a pair of ones floods
    /// nothing). The market price of each resource whose land floods rises by one.
    pub fn storm(&mut self, k: u8) {
        self.flood = if NUMBERS.contains(&k) { k } else { 0 };
        if self.flood == 0 {
            return;
        }
        let mut hit = [false; N_RES];
        for h in 0..N_HEXES {
            if self.number[h] == k {
                hit[self.terrain[h] as usize] = true;
            }
        }
        for r in 0..N_RES {
            if hit[r] {
                self.price[r] = (self.price[r] + 1).min(PRICE_MAX);
            }
        }
    }

    fn end_turn(&mut self) {
        self.cur += 1;
        if self.cur == self.n {
            self.cur = 0;
            if self.round >= MAX_ROUNDS {
                let best = self.seats[..self.n].iter().map(|s| s.points).max().unwrap();
                self.winners = (0..self.n).filter(|&s| self.seats[s].points == best).collect();
                self.phase = Phase::Over;
                self.acts.clear();
                return;
            }
            self.round += 1;
            for p in self.price.iter_mut() {
                *p = if *p > PRICE_BASE {
                    *p - 1
                } else if *p < PRICE_BASE {
                    *p + 1
                } else {
                    *p
                };
            }
        }
        self.start_turn();
    }

    fn score(&mut self, me: usize, points: u8) {
        self.seats[me].points += points;
        if self.seats[me].points >= TARGET {
            self.winners = vec![me];
            self.phase = Phase::Over;
        }
    }

    // ---- applying an action ---------------------------------------------------------------------

    /// Applies legal action `a` (an index into `acts`) for `to_play` and moves to the next decision.
    pub fn apply(&mut self, a: usize) {
        let act = self.acts[a];
        let me = self.to_play;
        self.seats[me].decisions += 1;
        self.decisions += 1;
        let setup = self.in_setup();
        match act {
            Act::Post(s) => {
                if !setup {
                    self.shows_cost(me, &POST_COST);
                    pay(&mut self.seats[me].hand, &POST_COST);
                }
                self.site_owner[s as usize] = me as i8;
                self.seats[me].posts += 1;
                if setup {
                    self.seats[me].points += 1;
                    self.setup_site = s;
                    self.phase = Phase::SetupTrail;
                } else {
                    self.score(me, 1);
                }
            }
            Act::Trail(e) => {
                if !setup {
                    self.shows_cost(me, &TRAIL_COST);
                    pay(&mut self.seats[me].hand, &TRAIL_COST);
                }
                self.edge_owner[e as usize] = me as i8;
                self.seats[me].trails += 1;
                if setup {
                    self.setup_k += 1;
                    if self.setup_k == 2 * self.n {
                        self.phase = Phase::Provisions;
                        self.cur = 0;
                    } else {
                        self.phase = Phase::SetupPost;
                        self.cur = self.snake(self.setup_k);
                    }
                    self.to_play = self.cur;
                }
            }
            Act::Workshop(h) => {
                self.shows_cost(me, &WORKSHOP_COST);
                pay(&mut self.seats[me].hand, &WORKSHOP_COST);
                self.workshop[h as usize] = me as i8;
                self.seats[me].workshops += 1;
                self.score(me, 1);
            }
            Act::Fulfil(k) => {
                let c = &contracts()[self.face_up[k as usize] as usize];
                self.shows_cost(me, &c.cost);
                pay(&mut self.seats[me].hand, &c.cost);
                self.seats[me].contracts += 1;
                self.face_up[k as usize] = self.deck.pop().unwrap_or(NO_CONTRACT);
                self.score(me, c.points);
            }
            Act::Market { buy, pay } => {
                let (buy, pay) = (buy as usize, pay as usize);
                self.shows_at_least(me, pay, self.price[buy]);
                let seat = &mut self.seats[me];
                seat.hand[pay] -= self.price[buy];
                seat.hand[buy] += 1;
                seat.market_buys += 1;
                self.price[buy] = (self.price[buy] + 1).min(PRICE_MAX);
            }
            Act::Propose(o) => {
                self.proposals += 1;
                let x = offer(o);
                self.shows_at_least(me, x.give, x.give_n);
                self.offer = o;
                self.answers = [ANSWER_NONE; MAX_SEATS];
                self.answer_rel = 1;
                self.phase = Phase::Answer;
            }
            Act::Accept | Act::Refuse => {
                self.answers[me] = if act == Act::Accept { ANSWER_ACCEPTED } else { ANSWER_REFUSED };
                self.answer_rel += 1;
            }
            Act::TradeWith(s) => {
                let (s, x) = (s as usize, offer(self.offer));
                let (p, q) = (self.cur, s);
                self.seats[p].hand[x.give] -= x.give_n;
                self.seats[q].hand[x.give] += x.give_n;
                self.seats[q].hand[x.get] -= x.get_n;
                self.seats[p].hand[x.get] += x.get_n;
                self.seats[p].trades += 1;
                self.seats[q].trades += 1;
                self.close_proposal();
            }
            Act::Cancel => self.close_proposal(),
            Act::Provisions(p) => {
                let (a, b) = provisions(p);
                self.seats[me].hand[a] += 1;
                self.seats[me].hand[b] += 1;
                self.seats[me].secret[a] += 1;
                self.seats[me].secret[b] += 1;
                if me + 1 == self.n {
                    self.cur = 0;
                    self.round = 1;
                    self.start_turn();
                } else {
                    self.cur = me + 1;
                    self.to_play = self.cur;
                }
            }
            Act::EndTurn => self.end_turn(),
        }
        if self.phase == Phase::Over {
            self.acts.clear();
            return;
        }
        self.settle();
    }

    /// Outcome scalars of `seat`, in schema order (`SCALAR_NAMES`).
    pub fn scalars(&self, seat: usize) -> [f32; N_SCALARS] {
        let s = &self.seats[seat];
        [
            s.points as f32,
            s.posts as f32,
            s.workshops as f32,
            s.trails as f32,
            s.contracts as f32,
            s.trades as f32,
            s.market_buys as f32,
            s.produced as f32,
            s.decisions as f32,
            self.round as f32,
        ]
    }
}

pub const SCALAR_NAMES: [&str; 10] =
    ["points", "posts", "workshops", "trails", "contracts", "trades", "market_buys", "produced", "decisions", "rounds"];
pub const N_SCALARS: usize = SCALAR_NAMES.len();

#[cfg(test)]
pub mod tests {
    use super::*;

    /// Plays the setup with the first legal action everywhere and picks provisions `p` for every seat.
    pub fn after_setup(seed: u64, n: usize, p: u8) -> Hextrade {
        let mut g = Hextrade::new(seed, n);
        while g.in_setup() {
            let a = match g.phase {
                Phase::Provisions => g.acts.iter().position(|&a| a == Act::Provisions(p)).unwrap(),
                _ => 0,
            };
            g.apply(a);
        }
        g
    }

    pub fn find(g: &Hextrade, act: Act) -> usize {
        g.acts.iter().position(|&a| a == act).unwrap_or_else(|| panic!("{act:?} is not legal: {:?}", g.acts))
    }

    #[test]
    fn setup_runs_in_snake_order_then_provisions_in_secret() {
        for n in [3, 4] {
            let mut g = Hextrade::new(5, n);
            let mut order = Vec::new();
            while matches!(g.phase, Phase::SetupPost | Phase::SetupTrail) {
                if g.phase == Phase::SetupPost {
                    order.push(g.to_play);
                    assert_eq!(g.acts.len(), (0..N_SITES).filter(|&s| g.site_open(s)).count());
                } else {
                    // The trail goes next to the post just placed.
                    for a in &g.acts {
                        let Act::Trail(e) = *a else { panic!("{a:?}") };
                        assert!(topo().edge_sites[e as usize].contains(&g.setup_site));
                    }
                }
                g.apply(0);
            }
            let want: Vec<usize> = (0..n).rev().chain(0..n).collect();
            assert_eq!(order, want);
            for s in 0..n {
                assert_eq!((g.seats[s].posts, g.seats[s].trails, g.seats[s].points), (2, 2, 2));
            }
            // Posts are never neighbors.
            for s in 0..N_SITES {
                if g.site_owner[s] >= 0 {
                    assert!(topo().site_neighbors[s].iter().all(|&v| g.site_owner[v as usize] < 0));
                }
            }
            for s in 0..n {
                assert_eq!(g.phase, Phase::Provisions);
                assert_eq!(g.to_play, s);
                assert_eq!(g.acts.len(), N_PROVISIONS);
                g.apply(find(&g, Act::Provisions(5))); // salt + copper
            }
            assert_eq!(g.round, 1);
            assert_eq!(g.turns, 1);
        }
    }

    #[test]
    fn production_follows_the_higher_die_and_skips_flooded_hexes() {
        let mut g = after_setup(11, 4, 0);
        let t = topo();
        for n in 2..=6u8 {
            let before = g.seats;
            g.produce(n);
            let mut want = before;
            for h in 0..N_HEXES {
                if g.number[h] == n {
                    for &v in &t.hex_sites[h] {
                        if g.site_owner[v as usize] >= 0 {
                            want[g.site_owner[v as usize] as usize].hand[g.terrain[h] as usize] += 1;
                        }
                    }
                }
            }
            for s in 0..4 {
                assert_eq!(g.seats[s].hand, want[s].hand, "number {n}");
            }
        }
        // A workshop adds one card for its owner; a flood stops the hex.
        let h = (0..N_HEXES).find(|&h| t.hex_sites[h].iter().any(|&v| g.site_owner[v as usize] == 2)).unwrap();
        g.workshop[h] = 2;
        let n = g.number[h];
        let before = g.seats[2].hand[g.terrain[h] as usize];
        let posts = t.hex_sites[h].iter().filter(|&&v| g.site_owner[v as usize] == 2).count() as u8;
        let others: u8 = (0..N_HEXES)
            .filter(|&o| o != h && g.number[o] == n && g.terrain[o] == g.terrain[h])
            .map(|o| t.hex_sites[o].iter().filter(|&&v| g.site_owner[v as usize] == 2).count() as u8)
            .sum();
        g.produce(n);
        assert_eq!(g.seats[2].hand[g.terrain[h] as usize], before + posts + 1 + others);
        let prices = g.price;
        g.storm(n);
        assert_eq!(g.flood, n);
        for r in 0..N_RES {
            let hit = (0..N_HEXES).any(|o| g.number[o] == n && g.terrain[o] as usize == r);
            assert_eq!(g.price[r], prices[r] + hit as u8);
        }
        let hands = g.seats;
        g.produce(n);
        assert_eq!(g.seats, hands, "flooded hexes produce nothing");
        g.storm(1); // a pair of ones: the flood recedes
        assert_eq!(g.flood, 0);
        assert!(g.hex_chance(h) > 0.0);
    }

    #[test]
    fn dice_odds_match_the_weights() {
        let mut g = after_setup(3, 3, 0);
        let mut seen = [0u32; 7];
        let mut storms = 0;
        for _ in 0..36_000 {
            let (a, b) = (g.dice.range(1, 6) as u8, g.dice.range(1, 6) as u8);
            if a == b {
                storms += 1;
            } else {
                seen[a.max(b) as usize] += 1;
            }
        }
        assert!((5_600..6_400).contains(&storms), "{storms}");
        for n in 2..=6 {
            let want = WEIGHT[n] as u32 * 1000;
            assert!(seen[n].abs_diff(want) < 400, "{n}: {} vs {want}", seen[n]);
        }
        g.end_turn();
    }

    #[test]
    fn building_needs_the_cost_the_network_and_open_sites() {
        let mut g = after_setup(21, 3, 0);
        let me = g.cur;
        g.phase = Phase::Main;
        g.seats[me].hand = [0; N_RES];
        g.refresh();
        assert_eq!(g.acts, vec![Act::EndTurn]);
        g.seats[me].hand = TRAIL_COST;
        g.refresh();
        let trails: Vec<usize> =
            g.acts.iter().filter_map(|a| if let Act::Trail(e) = a { Some(*e as usize) } else { None }).collect();
        assert!(!trails.is_empty());
        assert!(!g.acts.iter().any(|a| matches!(a, Act::Post(_) | Act::Workshop(_))));
        for &e in &trails {
            assert!(g.trail_ok(e, me));
        }
        // Build one: pays reed and copper.
        let e = trails[0];
        g.apply(find(&g, Act::Trail(e as u8)));
        assert_eq!(g.seats[me].trails, 3);
        assert_eq!(g.edge_owner[e], me as i8);
        // Posts: only on open sites touching the seat's trails, and they cost reed, salt and silk.
        g.phase = Phase::Main;
        g.to_play = me;
        g.seats[me].hand = POST_COST;
        g.refresh();
        let posts: Vec<usize> =
            g.acts.iter().filter_map(|a| if let Act::Post(s) = a { Some(*s as usize) } else { None }).collect();
        for &s in &posts {
            assert!(g.site_open(s));
            assert!(topo().site_edges[s].iter().any(|&x| g.edge_owner[x as usize] == me as i8));
        }
        for s in 0..N_SITES {
            if !posts.contains(&s) && g.site_open(s) {
                assert!(!topo().site_edges[s].iter().any(|&x| g.edge_owner[x as usize] == me as i8));
            }
        }
        if let Some(&s) = posts.first() {
            let pts = g.seats[me].points;
            g.apply(find(&g, Act::Post(s as u8)));
            assert_eq!(g.seats[me].points, pts + 1);
            assert_eq!(g.seats[me].hand, [0; N_RES]);
        }
        // Workshops: on a hex at one of the seat's posts without a workshop; 1 point.
        g.phase = Phase::Main;
        g.to_play = me;
        g.seats[me].hand = WORKSHOP_COST;
        g.refresh();
        let hexes: Vec<usize> =
            g.acts.iter().filter_map(|a| if let Act::Workshop(h) = a { Some(*h as usize) } else { None }).collect();
        assert!(!hexes.is_empty());
        for h in 0..N_HEXES {
            let mine = topo().hex_sites[h].iter().any(|&v| g.site_owner[v as usize] == me as i8);
            assert_eq!(hexes.contains(&h), mine);
        }
        let pts = g.seats[me].points;
        g.apply(find(&g, Act::Workshop(hexes[0] as u8)));
        assert_eq!((g.seats[me].points, g.workshop[hexes[0]]), (pts + 1, me as i8));
    }

    #[test]
    fn trails_do_not_pass_through_other_posts() {
        // A seat whose trail ends at another seat's post cannot continue past that post.
        let mut g = after_setup(4, 3, 0);
        let t = topo();
        let other = 1usize;
        let me = 0usize;
        // Put a trail of `me` on an edge that ends at `other`'s post.
        let s = (0..N_SITES).find(|&s| g.site_owner[s] == other as i8).unwrap();
        let e = *t.site_edges[s].iter().find(|&&e| g.edge_owner[e as usize] < 0).unwrap();
        g.edge_owner[e as usize] = me as i8;
        for &f in &t.site_edges[s] {
            if g.edge_owner[f as usize] < 0 {
                let far = t.edge_sites[f as usize].iter().find(|&&v| v as usize != s).copied().unwrap();
                let through_far = g.site_owner[far as usize] == me as i8
                    || (g.site_owner[far as usize] < 0
                        && t.site_edges[far as usize].iter().any(|&x| g.edge_owner[x as usize] == me as i8));
                assert_eq!(g.trail_ok(f as usize, me), through_far);
            }
        }
    }

    #[test]
    fn contracts_pay_points_and_are_replaced() {
        let mut g = after_setup(8, 4, 0);
        let me = g.cur;
        let c = g.face_up[1];
        let def = &contracts()[c as usize];
        g.phase = Phase::Main;
        g.to_play = me;
        g.seats[me].hand = def.cost;
        g.refresh();
        let deck = g.deck.len();
        let pts = g.seats[me].points;
        g.apply(find(&g, Act::Fulfil(1)));
        assert_eq!(g.seats[me].points, pts + def.points);
        assert_eq!(g.seats[me].contracts, 1);
        assert_ne!(g.face_up[1], c);
        assert_eq!(g.deck.len(), deck - 1);
        assert_eq!(contracts().len(), 24);
        for c in contracts() {
            let cards: u8 = c.cost.iter().sum();
            assert_eq!((cards, c.points), if c.name.starts_with("order") { (4, 1) } else { (6, 2) });
        }
    }

    #[test]
    fn market_prices_rise_with_purchases_and_drift_back_each_round() {
        let mut g = after_setup(9, 3, 0);
        let me = g.cur;
        g.phase = Phase::Main;
        g.to_play = me;
        g.seats[me].hand = [9, 0, 0, 0];
        g.price = [PRICE_BASE; N_RES];
        g.refresh();
        assert!(!g.acts.contains(&Act::Market { buy: 0, pay: 0 }));
        g.apply(find(&g, Act::Market { buy: SALT as u8, pay: REED as u8 }));
        assert_eq!(g.seats[me].hand, [6, 1, 0, 0]);
        assert_eq!(g.price[SALT], 4);
        g.apply(find(&g, Act::Market { buy: SALT as u8, pay: REED as u8 }));
        assert_eq!(g.seats[me].hand, [2, 2, 0, 0]);
        assert_eq!(g.price[SALT], 5);
        assert!(!g.acts.iter().any(|a| matches!(a, Act::Market { .. })), "2 reed cannot pay 5");
        // A new round brings prices one step back towards the base.
        g.price = [5, 2, 3, 4];
        g.cur = g.n - 1;
        g.flood = 7; // no storm effects on prices this time (nothing is numbered 7)
        let round = g.round;
        g.end_turn();
        assert_eq!(g.round, round + 1);
        let (a, b) = g.roll;
        let mut want = [4, 3, 3, 3];
        if a == b && NUMBERS.contains(&a) {
            for r in 0..N_RES {
                if (0..N_HEXES).any(|h| g.number[h] == a && g.terrain[h] as usize == r) {
                    want[r] = (want[r] + 1).min(PRICE_MAX);
                }
            }
        }
        assert_eq!(g.price, want);
    }

    #[test]
    fn trades_are_answered_in_turn_order_and_capped() {
        let mut g = after_setup(13, 4, 0);
        let p = g.cur;
        g.phase = Phase::Main;
        g.to_play = p;
        for s in 0..4 {
            g.seats[s].hand = [2, 2, 2, 2];
        }
        g.seats[g.seat_after(p, 2)].hand = [2, 0, 2, 2]; // cannot pay salt: refuses without being asked
        g.refresh();
        // Offer 1 reed for 1 salt.
        let o =
            (0..N_OFFERS as u8).find(|&o| offer(o) == Offer { give: REED, give_n: 1, get: SALT, get_n: 1 }).unwrap();
        g.apply(find(&g, Act::Propose(o)));
        assert_eq!((g.phase, g.to_play), (Phase::Answer, g.seat_after(p, 1)));
        assert_eq!(g.acts, vec![Act::Accept, Act::Refuse]);
        g.apply(0); // accept
        assert_eq!(g.to_play, g.seat_after(p, 3), "the seat without salt was skipped");
        assert_eq!(g.answers[g.seat_after(p, 2)], ANSWER_REFUSED);
        g.apply(0); // accept
        assert_eq!((g.phase, g.to_play), (Phase::Choose, p));
        assert_eq!(
            g.acts,
            vec![Act::TradeWith(g.seat_after(p, 1) as u8), Act::TradeWith(g.seat_after(p, 3) as u8), Act::Cancel]
        );
        let q = g.seat_after(p, 3);
        g.apply(1);
        assert_eq!(g.seats[p].hand, [1, 3, 2, 2]);
        assert_eq!(g.seats[q].hand, [3, 1, 2, 2]);
        assert_eq!((g.seats[p].trades, g.seats[q].trades), (1, 1));
        assert_eq!((g.phase, g.to_play), (Phase::Main, p));
        // Second proposal: nobody accepts, so the turn goes on without a choice.
        g.apply(find(&g, Act::Propose(o)));
        while g.phase == Phase::Answer {
            g.apply(1);
        }
        assert_eq!((g.phase, g.to_play, g.proposals), (Phase::Main, p, MAX_PROPOSALS));
        assert!(!g.acts.iter().any(|a| matches!(a, Act::Propose(_))), "at most {MAX_PROPOSALS} proposals a turn");
        // Cancel keeps the cards where they are.
        g.proposals = 0;
        g.refresh();
        let hands = g.seats;
        g.apply(find(&g, Act::Propose(o)));
        g.apply(0);
        while g.phase == Phase::Answer {
            g.apply(1);
        }
        assert_eq!(g.phase, Phase::Choose);
        g.apply(find(&g, Act::Cancel));
        assert_eq!(g.seats.map(|s| s.hand), hands.map(|s| s.hand));
    }

    #[test]
    fn the_first_to_the_target_wins_at_once() {
        let mut g = after_setup(17, 3, 0);
        let me = g.cur;
        g.phase = Phase::Main;
        g.to_play = me;
        g.seats[me].points = TARGET - 1;
        g.seats[me].hand = WORKSHOP_COST;
        g.refresh();
        let a = g.acts.iter().position(|a| matches!(a, Act::Workshop(_))).unwrap();
        g.apply(a);
        assert!(g.is_over());
        assert_eq!(g.winners, vec![me]);
        assert!(g.acts.is_empty());
    }

    #[test]
    fn the_round_cap_ends_the_game_and_ties_share() {
        let mut g = after_setup(19, 4, 0);
        g.round = MAX_ROUNDS;
        g.cur = 3;
        g.seats[1].points = 5;
        g.seats[3].points = 5;
        g.end_turn();
        assert!(g.is_over());
        assert_eq!(g.winners, vec![1, 3]);
    }

    #[test]
    fn forced_turns_are_skipped() {
        // A seat without cards has nothing to decide: its turn ends by itself.
        let mut g = after_setup(23, 3, 0);
        let me = g.cur;
        g.phase = Phase::Main;
        g.seats[me].hand = [0; N_RES];
        let turns = g.turns;
        g.settle();
        assert!(g.turns > turns);
        assert!(g.acts.len() > 1 || g.is_over());
    }
}
