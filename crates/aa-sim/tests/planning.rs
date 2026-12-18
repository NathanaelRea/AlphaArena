//! Conformance fixtures for the planning capabilities (protocol section 5.4): hidden permutations,
//! prior observations, opponent information, proof versus unknown, snapshot lifetime, unsupported
//! operations, and the same calls through the C interface and the server.
//!
//! `Peek` is the fixture game: every seat holds one hidden card of an eight-card deck. On its turn a
//! seat peeks at another seat's card (only the peeker learns it), swaps its card (face down, out of
//! the game) for the top of the deck, or stops the game; the highest card then wins. `Race` (tests/common) declares none of the
//! planning capabilities and stands for an older simulator.

mod common;

use std::ffi::c_char;

use aa_sim::schema::{ActionType, EntityType, Field, Schema, Setting};
use aa_sim::spec::PLANNING_CAPABILITIES;
use aa_sim::{Frame, Game, Key, Outcome, Rng, Settings, Sim, spec};
use common::Race;
use serde_json::Value;

const DECK: u8 = 8;
const UNKNOWN: u8 = DECK;
const TWO: &str = r#"{"players": 2}"#;

#[derive(Clone, Debug)]
struct Peek {
    players: usize,
    /// Test hooks: `sample_hidden` declines (1), changes the acting seat's own card (2), or panics (3).
    fault: i64,
    hands: Vec<u8>,
    /// `knows[a][b]`: seat `a` has seen seat `b`'s current card.
    knows: Vec<Vec<bool>>,
    /// The top is the last element.
    deck: Vec<u8>,
    /// Cards swapped away, face down.
    gone: Vec<u8>,
    to_play: usize,
    turns: u32,
    stopped: bool,
    acts: Vec<Act>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Act {
    Peek(usize),
    Swap,
    Stop,
}

impl Peek {
    fn refresh(&mut self) {
        self.acts.clear();
        if self.is_over() {
            return;
        }
        self.acts.extend((1..self.players).map(Act::Peek));
        if !self.deck.is_empty() {
            self.acts.push(Act::Swap);
        }
        self.acts.push(Act::Stop);
    }

    fn seat_of(&self, rel: usize) -> usize {
        (self.to_play + rel) % self.players
    }

    fn sees(&self, seat: usize) -> bool {
        seat == self.to_play || self.knows[self.to_play][seat]
    }

    /// The world as the acting seat knows it, the rest dealt again (in card order without `rng`).
    fn redeal(&self, rng: Option<&mut Rng>) -> Peek {
        let mut w = self.clone();
        let hidden: Vec<usize> = (0..self.players).filter(|&s| !self.sees(s)).collect();
        let mut pool: Vec<u8> =
            hidden.iter().map(|&s| self.hands[s]).chain(self.deck.iter().chain(&self.gone).copied()).collect();
        pool.sort_unstable();
        if let Some(rng) = rng {
            rng.shuffle(&mut pool);
        }
        for (&s, &c) in hidden.iter().zip(&pool) {
            w.hands[s] = c;
        }
        w.deck = pool[hidden.len()..hidden.len() + self.deck.len()].to_vec();
        w.gone = pool[hidden.len() + self.deck.len()..].to_vec();
        w
    }

    fn winner(&self) -> usize {
        (0..self.players).max_by_key(|&s| self.hands[s]).unwrap()
    }
}

impl Game for Peek {
    fn schema() -> Value {
        Schema::new("peek", "1")
            .all_capabilities()
            .planning(&PLANNING_CAPABILITIES)
            .players(2, 3)
            .setting(Setting::int("fault", 0, 3, 0))
            .entity(EntityType::new("seat", 3).fields([
                Field::cat_size("rel", 3),
                Field::cat_size("card", DECK as usize + 1).describe("8 = the acting seat has not seen it"),
                Field::boolean("seen_by_others").describe("some other seat has peeked at this card"),
                Field::cat_size("true_card", DECK as usize).privileged(),
            ]))
            .entity(EntityType::new("deck", 1).field(Field::float("cards").no_norm()))
            .action(ActionType::new("peek").slot("seat", "seat"))
            .action(ActionType::new("swap"))
            .action(ActionType::new("stop"))
            .max_actions(4)
            .scalars(["card"])
            .build()
    }

    fn new(seed: u64, s: &Settings) -> Peek {
        let players = s.players();
        let mut deck: Vec<u8> = (0..DECK).collect();
        let mut rng = Rng::new(seed);
        rng.shuffle(&mut deck);
        let hands = (0..players).map(|_| deck.pop().unwrap()).collect();
        let mut g = Peek {
            players,
            fault: s.int("fault"),
            hands,
            knows: vec![vec![false; players]; players],
            deck,
            gone: Vec::new(),
            to_play: 0,
            turns: 0,
            stopped: false,
            acts: Vec::new(),
        };
        g.refresh();
        g
    }

    fn n_actions(&self) -> usize {
        self.acts.len()
    }

    fn step(&mut self, action: usize) {
        let me = self.to_play;
        match self.acts[action] {
            Act::Peek(rel) => {
                let s = self.seat_of(rel);
                self.knows[me][s] = true;
            }
            Act::Swap => {
                self.gone.push(self.hands[me]);
                self.hands[me] = self.deck.pop().unwrap();
                for row in self.knows.iter_mut() {
                    row[me] = false;
                }
            }
            Act::Stop => self.stopped = true,
        }
        self.turns += 1;
        self.to_play = (me + 1) % self.players;
        self.refresh();
    }

    fn is_over(&self) -> bool {
        self.stopped || self.turns >= 30
    }

    fn to_play(&self) -> usize {
        self.to_play
    }

    fn outcome(&self, out: &mut Outcome) {
        out.win(self.winner());
        for (s, hand) in self.hands.iter().enumerate().take(self.players) {
            out.set_scalars(s, &[*hand as f32]);
        }
    }

    fn encode(&self, f: &mut Frame) {
        for rel in 0..self.players {
            let s = self.seat_of(rel);
            let shown = if self.sees(s) { self.hands[s] } else { UNKNOWN };
            let seen = (0..self.players).any(|o| o != s && self.knows[o][s]);
            f.entity(0, 0, &[rel as f32, shown as f32, seen as u8 as f32, self.hands[s] as f32]);
        }
        f.entity(1, 0, &[self.deck.len() as f32]);
        for a in &self.acts {
            match *a {
                Act::Peek(rel) => f.action(0, 0, &[rel as i32], &[]),
                Act::Swap => f.action(1, 0, &[], &[]),
                Act::Stop => f.action(2, 0, &[], &[]),
            }
        }
    }

    fn reference_action(&self) -> Option<usize> {
        Some(self.acts.len() - 1)
    }

    fn sample_hidden(&self, rng: &mut Rng) -> Option<Peek> {
        match self.fault {
            1 => None,
            2 => {
                let mut w = self.redeal(Some(rng));
                w.hands[self.to_play] = (self.hands[self.to_play] + 1) % DECK;
                Some(w)
            }
            3 => panic!("sampler bug"),
            _ => Some(self.redeal(Some(rng))),
        }
    }

    fn state_key(&self) -> u64 {
        Key::new().debug(self).finish()
    }

    fn observation_key(&self) -> u64 {
        Key::new().debug(&self.redeal(None)).finish()
    }

    /// Certain once no card can change hands any more and the acting seat has seen every card.
    fn proof(&self, out: &mut Outcome) -> bool {
        if !self.deck.is_empty() || !(0..self.players).all(|s| self.sees(s)) {
            return false;
        }
        out.win(self.winner());
        true
    }

    fn heuristic(&self, scores: &mut [f32]) {
        let mine = self.hands[self.to_play] as f32 / (DECK - 1) as f32;
        for (s, v) in scores.iter_mut().enumerate() {
            *v = if s == self.to_play { mine } else { (1.0 - mine) / (self.players - 1) as f32 };
        }
    }
}

fn sim(n: usize, settings: &str, seeds: &[u64]) -> Sim<Peek> {
    let mut s = Sim::new(n as i64, r#"{"validate": true}"#).unwrap();
    let ids: Vec<i32> = (0..seeds.len() as i32).collect();
    s.reset_many(&ids, seeds, settings).unwrap();
    s
}

fn step(s: &mut Sim<Peek>, env: i32, action: i32) {
    let (p, k) = (s.spec().max_players, s.spec().n_scalars());
    let (mut d, mut st, mut sc, mut sl) = ([0u8], [0i8], vec![0f32; p], vec![0f32; p * k]);
    s.step_many(&[env], &[action], &mut d, &mut st, &mut sc, &mut sl).unwrap();
    assert_eq!(st[0], 0, "{:?}", s.last_error(env));
}

fn sample(s: &mut Sim<Peek>, env: i32, seed: u64) -> bool {
    let mut out = [7u8];
    s.sample_many(&[env], &[seed], &mut out).unwrap();
    assert!(out[0] <= 1);
    out[0] == 1
}

fn key(s: &Sim<Peek>, env: i32) -> (u64, u64) {
    let (mut a, mut b) = ([0u64], [0u64]);
    s.state_keys(&[env], &mut a).unwrap();
    s.observation_keys(&[env], &mut b).unwrap();
    (a[0], b[0])
}

fn game(s: &Sim<Peek>, env: i32) -> &Peek {
    s.game(env).unwrap().unwrap()
}

/// Two real deals that seat 0 cannot tell apart at the start: same own card, different rest.
fn twins() -> (u64, u64) {
    let first = Peek::new(1, &spec::<Peek>().parse_settings(TWO).unwrap());
    let other = (2..500u64)
        .find(|&seed| {
            let g = Peek::new(seed, &spec::<Peek>().parse_settings(TWO).unwrap());
            g.hands[0] == first.hands[0] && g.hands[1] != first.hands[1]
        })
        .unwrap();
    (1, other)
}

#[test]
fn hidden_permutations_give_the_same_keys_and_the_same_sampled_distribution() {
    let (a, b) = twins();
    let mut s = sim(4, TWO, &[a, b]);
    let ((state_a, obs_a), (state_b, obs_b)) = (key(&s, 0), key(&s, 1));
    assert_ne!(state_a, state_b, "different hidden cards are different states");
    assert_eq!(obs_a, obs_b, "the acting seat cannot tell them apart");
    let mine = game(&s, 0).hands[0];
    let (mut h, mut counts) = ([0u64; 2], [[0u32; DECK as usize]; 2]);
    s.snapshot_many(&[0, 1], &mut h).unwrap();
    for seed in 0..7000 {
        s.restore_many(&[0, 1], &h).unwrap();
        assert!(sample(&mut s, 0, seed) && sample(&mut s, 1, seed));
        // Seed independence: the world is a function of the observation and the seed alone.
        assert_eq!(key(&s, 0), key(&s, 1), "seed {seed}");
        assert_eq!(key(&s, 0).1, obs_a, "sampling never changes what the acting seat knows");
        for e in 0..2 {
            assert_eq!(game(&s, e).hands[0], mine);
            counts[e as usize][game(&s, e).hands[1] as usize] += 1;
        }
    }
    assert_eq!(counts[0], counts[1]);
    let expect = 7000.0 / (DECK - 1) as f64;
    for (card, &n) in counts[0].iter().enumerate() {
        if card as u8 == mine {
            assert_eq!(n, 0, "the opponent can never hold the acting seat's card");
        } else {
            assert!((n as f64 - expect).abs() < 5.0 * expect.sqrt(), "card {card}: {n}");
        }
    }
    // A sample is a new deal, not the real one renamed, and different seeds differ.
    s.restore_many(&[0, 1], &h).unwrap();
    let seen: std::collections::HashSet<u64> = (0..50)
        .map(|seed| {
            s.restore_many(&[0], &h[..1]).unwrap();
            assert!(sample(&mut s, 0, seed));
            key(&s, 0).0
        })
        .collect();
    assert!(seen.len() > 40);
}

#[test]
fn prior_observations_survive_sampling() {
    let mut s = sim(2, r#"{"players": 3}"#, &[5]);
    step(&mut s, 0, 0); // seat 0 peeks at seat 1
    step(&mut s, 0, 0); // seat 1 peeks at seat 2
    step(&mut s, 0, 2); // seat 2 swaps its card with the deck
    let real = game(&s, 0).clone();
    assert_eq!(real.to_play, 0);
    let mut h = [0u64];
    s.snapshot_many(&[0], &mut h).unwrap();
    let mut third = std::collections::HashSet::new();
    for seed in 0..200 {
        s.restore_many(&[0], &h).unwrap();
        assert!(sample(&mut s, 0, seed));
        let w = game(&s, 0);
        assert_eq!(w.hands[0], real.hands[0], "its own card");
        assert_eq!(w.hands[1], real.hands[1], "the card it peeked at");
        assert_eq!((&w.knows, w.deck.len(), w.turns), (&real.knows, real.deck.len(), real.turns), "public facts");
        third.insert(w.hands[2]);
        let mut all: Vec<u8> = w.hands.iter().chain(&w.deck).chain(&w.gone).copied().collect();
        all.sort_unstable();
        assert_eq!(all, (0..DECK).collect::<Vec<_>>(), "still one deck");
    }
    assert_eq!(third.len(), DECK as usize - 2, "the unseen card ranges over everything else");
}

#[test]
fn sampling_is_from_the_acting_seats_view_not_an_opponents() {
    let mut s = sim(1, TWO, &[9]);
    step(&mut s, 0, 0); // seat 0 peeks at seat 1; now seat 1 is to play and has seen nothing
    let real = game(&s, 0).clone();
    assert_eq!(real.to_play, 1);
    let mut h = [0u64];
    s.snapshot_many(&[0], &mut h).unwrap();
    let mut seat0 = std::collections::HashSet::new();
    for seed in 0..100 {
        s.restore_many(&[0], &h).unwrap();
        assert!(sample(&mut s, 0, seed));
        assert_eq!(game(&s, 0).hands[1], real.hands[1]);
        seat0.insert(game(&s, 0).hands[0]);
    }
    // Seat 1 does not get seat 0's card just because seat 0 knows seat 1's.
    assert_eq!(seat0.len(), DECK as usize - 1);
    // The keys follow the acting seat too: seat 1's observation key ignores seat 0's card.
    s.restore_many(&[0], &h).unwrap();
    let obs = key(&s, 0).1;
    assert!(sample(&mut s, 0, 3));
    assert_eq!(key(&s, 0).1, obs);
    // After seat 1 moves, seat 0 is asked again and its samples keep the card it peeked at.
    s.restore_many(&[0], &h).unwrap();
    step(&mut s, 0, 0);
    assert!(sample(&mut s, 0, 4));
    assert_eq!((game(&s, 0).to_play, game(&s, 0).hands[1]), (0, real.hands[1]));
}

#[test]
fn a_snapshot_keeps_its_world_and_a_sampled_world_can_be_saved() {
    let mut s = sim(3, TWO, &[21]);
    let real = key(&s, 0);
    let mut h = [0u64; 2];
    s.snapshot_many(&[0], &mut h[..1]).unwrap();
    assert!(sample(&mut s, 0, 1));
    let world = key(&s, 0);
    assert_ne!(world.0, real.0);
    // The handle taken before sampling still restores the real game, any number of times.
    s.restore_many(&[1], &h[..1]).unwrap();
    assert_eq!(key(&s, 1), real);
    // A sampled world is an ordinary state: it can be saved, moved to another env and played.
    s.snapshot_many(&[0], &mut h[1..]).unwrap();
    s.restore_many(&[2], &h[1..]).unwrap();
    assert_eq!(key(&s, 2), world);
    step(&mut s, 2, 0);
    step(&mut s, 0, 0);
    assert_eq!(key(&s, 2), key(&s, 0));
    s.restore_many(&[0], &h[..1]).unwrap();
    assert_eq!(key(&s, 0), real);
    s.release_many(&h).unwrap();
    assert!(s.restore_many(&[0], &h[..1]).is_err());
}

#[test]
fn a_declined_or_wrong_sample_leaves_the_env_untouched_and_says_so() {
    for fault in [1, 2, 3] {
        let mut s = sim(2, &format!(r#"{{"players": 2, "fault": {fault}}}"#), &[4]);
        let before = (key(&s, 0), s.encode_frames(&[0]).unwrap());
        let mut out = [9u8, 9];
        // Env 1 was never reset: it declines as well.
        s.sample_many(&[0, 1], &[1, 2], &mut out).unwrap();
        assert_eq!(out, [0, 0], "fault {fault}");
        assert_eq!((key(&s, 0), s.encode_frames(&[0]).unwrap()), before, "fault {fault}");
        assert_eq!(s.last_error(0).unwrap(), None);
        step(&mut s, 0, 0);
    }
    let mut s = sim(1, TWO, &[4]);
    step(&mut s, 0, 2); // stop: the game is over
    assert!(!sample(&mut s, 0, 1));
    assert_eq!(key(&s, 0), (0, 0));
    assert!(s.sample_many(&[0, 0], &[1, 1], &mut [0, 0]).is_err(), "an env id twice is a call error");
    assert!(s.sample_many(&[0], &[], &mut [0]).is_err());
}

#[test]
fn a_proof_needs_certainty_and_unknown_is_not_a_result() {
    let mut s = sim(1, TWO, &[13]);
    let proof = |s: &Sim<Peek>| {
        let (mut proven, mut scores) = ([9u8], [9f32; 3]);
        s.proof_many(&[0], &mut proven, &mut scores).unwrap();
        (proven[0], scores)
    };
    // Six cards in the deck: six swaps empty it without any peek.
    for _ in 0..6 {
        assert_eq!(proof(&s), (0, [0.0; 3]));
        step(&mut s, 0, 1);
    }
    let g = game(&s, 0).clone();
    assert!(g.deck.is_empty());
    // The result is now fixed in fact, but the acting seat has not seen the other card: unknown.
    assert_eq!(proof(&s), (0, [0.0; 3]));
    step(&mut s, 0, 0); // seat 0 peeks
    assert_eq!(proof(&s).0, 0, "seat 1 has seen nothing");
    step(&mut s, 0, 0); // seat 1 peeks, seat 0 to play and knows both cards
    let (proven, scores) = proof(&s);
    assert_eq!(proven, 1);
    let mut want = [0f32; 3];
    want[g.winner()] = 1.0;
    assert_eq!(scores, want);
    // The proof agrees with how the game then ends.
    let (mut d, mut st, mut sc, mut sl) = ([0u8], [0i8], [0f32; 3], [0f32; 3]);
    s.step_many(&[0], &[1], &mut d, &mut st, &mut sc, &mut sl).unwrap();
    assert_eq!((d[0], sc), (1, want));
    assert_eq!(proof(&s), (0, [0.0; 3]), "a finished game has no decision point to prove");
}

#[test]
fn heuristic_values_depend_on_the_observation_only() {
    let (a, b) = twins();
    let s = sim(2, TWO, &[a, b]);
    let mut v = [9f32; 6];
    s.heuristic_values(&[0, 1], &mut v).unwrap();
    assert_eq!(v[..3], v[3..]);
    assert!((v[0] + v[1] - 1.0).abs() < 1e-6 && v[2] == 0.0);
    assert!(s.heuristic_values(&[0], &mut v).is_err(), "wrong length");
}

#[test]
fn an_older_simulator_refuses_every_planning_call_and_still_plays() {
    assert!(PLANNING_CAPABILITIES.iter().all(|c| !spec::<Race>().has(c)));
    let mut s = Sim::<Race>::new(1, "{}").unwrap();
    s.reset_many(&[0], &[3], "{}").unwrap();
    let before = s.encode_frames(&[0]).unwrap();
    let errors = [
        s.sample_many(&[0], &[1], &mut [0]).unwrap_err(),
        s.state_keys(&[0], &mut [0]).unwrap_err(),
        s.observation_keys(&[0], &mut [0]).unwrap_err(),
        s.proof_many(&[0], &mut [0], &mut [0.0; 3]).unwrap_err(),
        s.heuristic_values(&[0], &mut [0.0; 3]).unwrap_err(),
    ];
    for (e, c) in errors.iter().zip(PLANNING_CAPABILITIES) {
        assert_eq!(e, &format!("race does not declare capability {c}"));
    }
    assert_eq!(s.encode_frames(&[0]).unwrap(), before);
    let (mut d, mut st, mut sc, mut sl) = ([0u8], [0i8], [0f32; 3], [0f32; 6]);
    s.step_many(&[0], &[0], &mut d, &mut st, &mut sc, &mut sl).unwrap();
    assert_eq!(st[0], 0);
}

// ---- the same calls through the C interface and the server ---------------------------------------

aa_sim::export_c_abi!(Peek);

fn c_error(sim: *mut std::ffi::c_void) -> String {
    let mut buf = vec![0u8; 256];
    let n = unsafe { aa_last_error(sim, -1, buf.as_mut_ptr() as *mut c_char, 256) };
    String::from_utf8(buf[..n as usize].to_vec()).unwrap()
}

#[test]
fn c_interface_round_trip() {
    unsafe {
        let sim = aa_new(3, c"{}".as_ptr());
        let ids = [0i32, 1, 2];
        assert_eq!(aa_reset_many(sim, 2, ids.as_ptr(), [1u64, 1].as_ptr(), c"{\"players\": 2}".as_ptr()), 0);
        let (mut state, mut obs) = ([9u64; 3], [9u64; 3]);
        assert_eq!(aa_state_keys(sim, 3, ids.as_ptr(), state.as_mut_ptr()), 0);
        assert_eq!(aa_observation_keys(sim, 3, ids.as_ptr(), obs.as_mut_ptr()), 0);
        assert!(state[0] == state[1] && state[0] != 0 && state[2] == 0 && obs[0] == obs[1]);
        let mut sampled = [9u8; 3];
        assert_eq!(aa_sample_many(sim, 3, ids.as_ptr(), [5u64, 6, 7].as_ptr(), sampled.as_mut_ptr()), 0);
        assert_eq!(sampled, [1, 1, 0]);
        let mut after = [0u64; 3];
        assert_eq!(aa_state_keys(sim, 3, ids.as_ptr(), after.as_mut_ptr()), 0);
        assert!(after[0] != after[1] && after[0] != state[0]);
        assert_eq!(aa_observation_keys(sim, 3, ids.as_ptr(), after.as_mut_ptr()), 0);
        assert_eq!(after, obs);
        let (mut proven, mut scores, mut values) = ([9u8; 3], [9f32; 9], [9f32; 9]);
        assert_eq!(aa_proof_many(sim, 3, ids.as_ptr(), proven.as_mut_ptr(), scores.as_mut_ptr()), 0);
        assert_eq!((proven, scores), ([0; 3], [0.0; 9]));
        assert_eq!(aa_heuristic_values(sim, 3, ids.as_ptr(), values.as_mut_ptr()), 0);
        assert!((values[0] + values[1] - 1.0).abs() < 1e-6 && values[6..] == [0.0; 3]);
        assert_ne!(aa_sample_many(sim, 1, [7].as_ptr(), [1u64].as_ptr(), sampled.as_mut_ptr()), 0);
        assert!(c_error(sim).contains("env id 7"));
        assert_ne!(aa_state_keys(sim, 1, ids.as_ptr(), std::ptr::null_mut()), 0);
        aa_free(sim);
    }
}

fn request(input: &mut Vec<u8>, op: u32, payload: &[u8]) {
    input.extend_from_slice(&(4 + payload.len() as u32).to_le_bytes());
    input.extend_from_slice(&op.to_le_bytes());
    input.extend_from_slice(payload);
}

fn responses(mut out: &[u8]) -> Vec<(u32, Vec<u8>)> {
    let mut r = vec![];
    while !out.is_empty() {
        let len = u32::from_le_bytes(out[..4].try_into().unwrap()) as usize;
        r.push((u32::from_le_bytes(out[4..8].try_into().unwrap()), out[8..4 + len].to_vec()));
        out = &out[4 + len..];
    }
    r
}

fn planning_requests() -> Vec<u8> {
    use aa_sim::server::op;
    let mut c = Vec::new();
    let ids: Vec<u8> = [0i32, 1].iter().flat_map(|x| x.to_le_bytes()).collect();
    let n = 2u32.to_le_bytes();
    let seeds = |a: u64, b: u64| [a.to_le_bytes(), b.to_le_bytes()].concat();
    request(&mut c, op::NEW, &[&n[..], b"{}"].concat());
    request(&mut c, op::RESET, &[&n[..], &seeds(1, 1), &ids, b"{}"].concat());
    request(&mut c, op::STATE_KEYS, &[&n[..], &ids].concat());
    request(&mut c, op::SAMPLE, &[&n[..], &seeds(5, 6), &ids].concat());
    request(&mut c, op::STATE_KEYS, &[&n[..], &ids].concat());
    request(&mut c, op::OBSERVATION_KEYS, &[&n[..], &ids].concat());
    request(&mut c, op::PROOF, &[&n[..], &ids].concat());
    request(&mut c, op::HEURISTIC, &[&n[..], &ids].concat());
    request(&mut c, op::SAMPLE, &[&n[..], &seeds(5, 6)].concat()); // too short
    request(&mut c, op::CLOSE, &[]);
    c
}

#[test]
fn server_speaks_the_planning_opcodes() {
    let mut out = Vec::new();
    aa_sim::server::serve::<Peek>(&planning_requests()[..], &mut out).unwrap();
    let r = responses(&out);
    assert_eq!(r.len(), 10);
    assert!(r[..8].iter().all(|x| x.0 == 0), "{:?}", r.iter().map(|x| x.0).collect::<Vec<_>>());
    let u64s = |b: &[u8]| b.chunks(8).map(|w| u64::from_le_bytes(w.try_into().unwrap())).collect::<Vec<_>>();
    let i32s = |b: &[u8]| b.chunks(4).map(|w| i32::from_le_bytes(w.try_into().unwrap())).collect::<Vec<_>>();
    // Keys: u32 n, u64 keys[n], 8-byte aligned from the status word.
    assert_eq!(r[2].1.len(), 4 + 16);
    let before = u64s(&r[2].1[4..]);
    assert_eq!(before[0], before[1]);
    assert_eq!(i32s(&r[3].1), [1, 1]);
    let after = u64s(&r[4].1[4..]);
    assert!(after[0] != after[1] && after[0] != before[0]);
    let obs = u64s(&r[5].1[4..]);
    assert_eq!(obs[0], obs[1]);
    // PROOF: i32 proven[n], f32 scores[n * P]. HEURISTIC: f32 values[n * P].
    assert_eq!(r[6].1, vec![0u8; 4 * (2 + 2 * 3)]);
    assert_eq!(r[7].1.len(), 4 * 2 * 3);
    assert_eq!(r[8].0, 1);
    assert_eq!(r[9], (0, vec![]));

    // An older simulator answers the new opcodes with an error status and carries on.
    let mut out = Vec::new();
    aa_sim::server::serve::<Race>(&planning_requests()[..], &mut out).unwrap();
    let r = responses(&out);
    assert_eq!(r.iter().map(|x| x.0).collect::<Vec<_>>(), [0, 0, 1, 1, 1, 1, 1, 1, 1, 0]);
    assert_eq!(String::from_utf8_lossy(&r[3].1), "race does not declare capability sample_hidden");
}
