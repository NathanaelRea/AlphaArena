//! The rules of one run: fights with shown enemy intents, card rewards, path choices and rest sites.
//!
//! All numbers are integers and all chance comes from the game's own generators, so a game is a pure
//! function of its seed, settings and actions. `Deckbuilder` is `Clone`; a clone is a snapshot.

use crate::content::cid::*;
use crate::content::eid::*;
use crate::content::pw;
use crate::content::*;
use aa_sim::Rng;

pub const N_FLOORS: usize = 9;
pub const ENERGY_PER_TURN: i32 = 3;
pub const CARDS_PER_TURN: usize = 5;
pub const MAX_HAND: usize = 10;
#[cfg(feature = "turn-cap")]
pub const MAX_PLAYS: u8 = 16;
/// Cards in a combat (all piles). Junk cards that would go past this are not added.
pub const MAX_COMBAT_CARDS: usize = 40;
/// A combat that reaches this turn is lost.
pub const MAX_TURNS: u16 = 40;
pub const MAX_ASCENSION: u8 = 5;
/// HP healed after winning a fight (2 less from ascension 4).
pub const POST_FIGHT_HEAL: i32 = 4;
/// Block that brittle takes off each block card.
pub const BRITTLE_PENALTY: i32 = 2;

// Schema limits (entity capacities and the action list bound).
pub const CAP_CARDS: usize = MAX_COMBAT_CARDS;
pub const CAP_ENEMIES: usize = 4;
pub const CAP_POWERS: usize = 32;
pub const MAX_ACTIONS: usize = 64;

/// Action types, in schema order.
pub mod at {
    pub const END_TURN: i32 = 0;
    pub const PLAY_CARD: i32 = 1;
    pub const SELECT_CARD: i32 = 2;
    pub const PICK_CARD: i32 = 3;
    pub const SKIP_REWARD: i32 = 4;
    pub const CHOOSE_PATH: i32 = 5;
    pub const REST: i32 = 6;
    pub const UPGRADE_CARD: i32 = 7;
    pub const REMOVE_CARD: i32 = 8;
}
pub const N_SLOTS: usize = 2;

/// Action fields, in schema order.
pub mod af {
    pub const DAMAGE: usize = 0;
    pub const BLOCK: usize = 1;
    pub const POISON: usize = 2;
    pub const KILLS: usize = 3;
    pub const COST: usize = 4;
    pub const HEAL: usize = 5;
}
pub const N_ACTION_FIELDS: usize = 6;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Card {
    pub id: u8,
    pub up: bool,
}

impl Card {
    pub const fn new(id: u8) -> Card {
        Card { id, up: false }
    }
    pub fn def(self) -> &'static CardDef {
        &CARDS[self.id as usize]
    }
    pub fn u(self) -> usize {
        self.up as usize
    }
    pub fn cost(self) -> i32 {
        self.def().cost[self.u()] as i32
    }
    pub fn upgradable(self) -> bool {
        !self.up && self.def().kind != Kind::Status
    }
    pub fn label(self) -> String {
        format!("{}{}", self.def().name, if self.up { "+" } else { "" })
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Creature {
    pub hp: i32,
    pub max_hp: i32,
    pub block: i32,
    pub strength: i32,
    pub dexterity: i32,
    pub vulnerable: i32,
    pub weak: i32,
    pub brittle: i32,
    pub poison: i32,
    pub powers: [i32; N_POWERS],
}

impl Creature {
    /// Damage that block absorbs first. Returns the HP actually lost.
    pub fn take_damage(&mut self, dmg: i32) -> i32 {
        let absorbed = dmg.min(self.block);
        self.block -= absorbed;
        self.lose_hp(dmg - absorbed)
    }
    /// HP loss that ignores block. Returns the HP actually lost.
    pub fn lose_hp(&mut self, n: i32) -> i32 {
        let lost = n.clamp(0, self.hp.max(0));
        self.hp -= lost;
        lost
    }
    pub fn heal(&mut self, n: i32) {
        self.hp = (self.hp + n.max(0)).min(self.max_hp);
    }
}

/// Attack damage: (base + strength), x0.75 if the attacker is weak, x1.5 if the target is vulnerable,
/// rounded down.
pub fn attack_damage(base: i32, strength: i32, weak: bool, vulnerable: bool) -> i32 {
    let d = base + strength;
    if d <= 0 {
        return 0;
    }
    d * if weak { 3 } else { 4 } * if vulnerable { 3 } else { 2 } / 8
}

/// Block from a card: base + dexterity, less `BRITTLE_PENALTY` while brittle.
pub fn block_amount(base: i32, dexterity: i32, brittle: bool) -> i32 {
    (base + dexterity - if brittle { BRITTLE_PENALTY } else { 0 }).max(0)
}

#[derive(Clone, Debug)]
pub struct Enemy {
    pub kind: u8,
    pub c: Creature,
    pub intent: Move,
    /// The move after `intent`, already rolled (privileged: some moves force what follows).
    pub next: Move,
    pub prev: Option<Move>,
    /// Gnat: bite damage.
    pub param: i32,
    /// Lost HP since its previous turn (thorn creeper's regrow).
    pub hurt: bool,
    pub alive: bool,
}

impl Enemy {
    pub fn def(&self) -> &'static EnemyDef {
        &ENEMIES[self.kind as usize]
    }
    pub fn intends_attack(&self) -> bool {
        move_info(self.intent, self.param).2 > 0
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Enc {
    Easy(u8),
    Hard(u8),
    Elite(u8),
    Boss(u8),
}

impl Enc {
    pub fn enemies(self) -> &'static [u8] {
        match self {
            Enc::Easy(i) => EASY[i as usize],
            Enc::Hard(i) => HARD[i as usize],
            Enc::Elite(i) => ELITES[i as usize],
            Enc::Boss(i) => std::slice::from_ref(&BOSSES[i as usize]),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Node {
    Fight(Enc),
    Path { normal: Enc, elite: Enc },
    Rest,
}

impl Node {
    pub fn kind_index(self) -> usize {
        match self {
            Node::Fight(Enc::Boss(_)) => 3,
            Node::Fight(_) => 0,
            Node::Path { .. } => 1,
            Node::Rest => 2,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Phase {
    Combat = 0,
    Select = 1,
    Reward = 2,
    Path = 3,
    Rest = 4,
    Done = 5,
}

/// A choice a card asks for in the middle of being played.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Select {
    None = 0,
    /// Discard a card from your hand (rummage).
    Discard = 1,
    /// Exhaust a card from your hand (cull).
    Exhaust = 2,
    /// Take a card from your discard pile into your hand (recall).
    Recall = 3,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Act {
    EndTurn,
    Play { hand: u8, target: i8 },
    Select { index: u8 },
    Pick { offer: u8 },
    Skip,
    Path { elite: bool },
    Heal,
    Upgrade { deck: u8 },
    Remove { deck: u8 },
}

/// One legal action: what it does, and what the frame says about it.
#[derive(Clone, Copy, Debug)]
pub struct Action {
    pub act: Act,
    pub ty: i32,
    pub id: i32,
    pub slots: [i32; N_SLOTS],
    pub fields: [f32; N_ACTION_FIELDS],
}

impl Action {
    fn new(act: Act, ty: i32, id: i32, slots: [i32; N_SLOTS]) -> Action {
        Action { act, ty, id, slots, fields: [0.0; N_ACTION_FIELDS] }
    }
}

#[derive(Clone, Copy)]
enum Debuff {
    Vulnerable,
    Weak,
    Poison,
}

const FRESH_VULN: u8 = 1;
const FRESH_WEAK: u8 = 2;
const FRESH_BRITTLE: u8 = 4;

#[derive(Clone, Debug)]
pub struct Deckbuilder {
    pub ascension: u8,
    lesson: u8,
    pub exhaust_recall: bool,
    pub exhaust_sidestep: bool,
    pub phase: Phase,
    pub select: Select,
    pub floor: u8,
    pub plan: [Node; N_FLOORS],
    // Keep the encounters that were actually seen, including the chosen branch at path forks.
    seen: [Option<Enc>; N_FLOORS],
    pub boss: u8,
    pub player: Creature,
    pub energy: i32,
    /// Attack cards played this turn (sharpen).
    pub attacks_played: u8,
    #[cfg(feature = "turn-cap")]
    pub cards_played: u8,
    /// Player debuffs applied during the enemy turn skip the next end-of-round decrement.
    fresh: u8,
    enemy_turn: bool,
    pub deck: Vec<Card>,
    pub hand: Vec<Card>,
    /// The top of the draw pile is the last element.
    pub draw: Vec<Card>,
    pub discard: Vec<Card>,
    pub exhaust: Vec<Card>,
    /// The card being played while it asks for a choice.
    pub limbo: Option<Card>,
    pub enemies: Vec<Enemy>,
    pub offer: Vec<Card>,
    pub fight: Option<Enc>,
    pub turn: u16,
    pub fights_won: u16,
    pub elites_won: u16,
    pub decisions: u32,
    /// The boss was beaten (meaningful once the game is over).
    pub won: bool,
    rng_combat: Rng,
    rng_cards: Rng,
    /// Legal actions at the current decision point (empty when done).
    pub actions: Vec<Action>,
}

pub const N_SCALARS: usize = 5;
pub const SCALAR_NAMES: [&str; N_SCALARS] = ["floor", "fights_won", "elites_won", "hp_left", "decisions"];

impl Deckbuilder {
    fn empty() -> Deckbuilder {
        Deckbuilder {
            ascension: 0,
            lesson: 0,
            exhaust_recall: false,
            exhaust_sidestep: false,
            phase: Phase::Done,
            select: Select::None,
            floor: 0,
            plan: [Node::Rest; N_FLOORS],
            seen: [None; N_FLOORS],
            boss: 0,
            player: Creature::default(),
            energy: 0,
            attacks_played: 0,
            #[cfg(feature = "turn-cap")]
            cards_played: 0,
            fresh: 0,
            enemy_turn: false,
            deck: Vec::new(),
            hand: Vec::new(),
            draw: Vec::new(),
            discard: Vec::new(),
            exhaust: Vec::new(),
            limbo: None,
            enemies: Vec::new(),
            offer: Vec::new(),
            fight: None,
            turn: 0,
            fights_won: 0,
            elites_won: 0,
            decisions: 0,
            won: false,
            rng_combat: Rng::new(0),
            rng_cards: Rng::new(0),
            actions: Vec::new(),
        }
    }

    /// A new run: the map, the boss and the encounters are rolled from the seed.
    pub fn start(seed: u64, ascension: u8) -> Deckbuilder {
        Self::lesson(seed, ascension, 0)
    }

    /// 0 preserves the stock rules. Earlier lessons withhold Sunder and Last Stand.
    pub fn lesson(seed: u64, ascension: u8, lesson: u8) -> Deckbuilder {
        let mut g = Deckbuilder::empty();
        g.lesson = lesson;
        g.ascension = ascension.min(MAX_ASCENSION);
        let mut run = Rng::stream(seed, 0);
        g.rng_combat = Rng::stream(seed, 1);
        g.rng_cards = Rng::stream(seed, 2);

        let mut easy: Vec<u8> = (0..EASY.len() as u8).collect();
        let mut hard: Vec<u8> = (0..HARD.len() as u8).collect();
        let mut elite: Vec<u8> = (0..ELITES.len() as u8).collect();
        run.shuffle(&mut easy);
        run.shuffle(&mut hard);
        run.shuffle(&mut elite);
        let boss = run.below(BOSSES.len() as u32) as u8;
        g.boss = BOSSES[boss as usize];
        g.plan = [
            Node::Fight(Enc::Easy(easy[0])),
            Node::Fight(Enc::Easy(easy[1])),
            Node::Fight(Enc::Hard(hard[0])),
            Node::Path { normal: Enc::Hard(hard[1]), elite: Enc::Elite(elite[0]) },
            Node::Rest,
            Node::Fight(Enc::Hard(hard[2])),
            Node::Path { normal: Enc::Hard(hard[3]), elite: Enc::Elite(elite[1]) },
            Node::Rest,
            Node::Fight(Enc::Boss(boss)),
        ];

        g.deck = [[SLASH; 5].as_slice(), &[GUARD; 4], &[HOOK]].concat().into_iter().map(Card::new).collect();
        if lesson == 2 {
            for i in [1, 3, 6, 8] {
                g.deck[i] = Card::new(run.range(6, (SUNDER - 1) as i32) as u8);
            }
        } else if lesson == 6 {
            g.deck[1] = Card::new(SUNDER);
            g.deck[6] = Card::new(LAST_STAND);
        }
        if g.ascension >= 5 {
            g.deck.push(Card::new(BRUISE));
        }
        let hp = if g.ascension >= 3 { 65 } else { 70 };
        g.player = Creature { hp, max_hp: hp, ..Default::default() };
        g.enter_floor();
        g.refresh_actions();
        g
    }

    pub fn is_done(&self) -> bool {
        self.phase == Phase::Done
    }

    pub fn in_combat(&self) -> bool {
        matches!(self.phase, Phase::Combat | Phase::Select)
    }

    pub fn fight_class(&self) -> Option<Class> {
        self.fight.map(|e| match e {
            Enc::Easy(_) | Enc::Hard(_) => Class::Normal,
            Enc::Elite(_) => Class::Elite,
            Enc::Boss(_) => Class::Boss,
        })
    }

    /// Outcome scalars in schema order (0 while the game runs).
    pub fn scalars(&self) -> [f32; N_SCALARS] {
        if !self.is_done() {
            return [0.0; N_SCALARS];
        }
        let floor = if self.won { N_FLOORS as f32 } else { self.floor as f32 };
        let hp_left = if self.won { self.player.hp as f32 } else { 0.0 };
        [floor, self.fights_won as f32, self.elites_won as f32, hp_left, self.decisions as f32]
    }

    // ---- moving through the run --------------------------------------------------------------

    fn enter_floor(&mut self) {
        match self.plan[self.floor as usize] {
            Node::Fight(enc) => self.start_combat(enc),
            Node::Path { .. } => self.phase = Phase::Path,
            Node::Rest => self.phase = Phase::Rest,
        }
    }

    fn advance_floor(&mut self) {
        self.floor += 1;
        self.enter_floor();
    }

    pub fn rest_heal_amount(&self) -> i32 {
        let pct = if self.ascension >= 4 { 25 } else { 30 };
        (self.player.max_hp * pct / 100).min(self.player.max_hp - self.player.hp)
    }

    fn roll_offer(&mut self, elite: bool) {
        self.offer.clear();
        while self.offer.len() < 3 {
            let r = self.rng_cards.below(100);
            let rarity = match (elite, r) {
                (true, 0..15) | (false, 0..5) => Rarity::Rare,
                (true, 15..60) | (false, 5..40) => Rarity::Uncommon,
                _ => Rarity::Common,
            };
            let pool: Vec<u8> = reward_pool(rarity)
                .filter(|&id| !(1..=5).contains(&self.lesson) || id < SUNDER)
                .collect();
            let id = pool[self.rng_cards.below(pool.len() as u32) as usize];
            if self.offer.iter().all(|c| c.id != id) {
                // Elites drop upgraded cards.
                self.offer.push(Card { id, up: elite });
            }
        }
    }

    // ---- combat setup ------------------------------------------------------------------------

    fn start_combat(&mut self, enc: Enc) {
        self.seen[self.floor as usize] = Some(enc);
        self.fight = Some(enc);
        self.draw = self.deck.clone();
        self.rng_combat.shuffle(&mut self.draw);
        self.hand.clear();
        self.discard.clear();
        self.exhaust.clear();
        self.limbo = None;
        // Each elite beaten so far gives +1 strength at the start of every fight.
        self.player = Creature {
            hp: self.player.hp,
            max_hp: self.player.max_hp,
            strength: self.elites_won as i32,
            ..Default::default()
        };
        self.fresh = 0;
        self.enemies.clear();
        let class = self.fight_class().unwrap();
        for &kind in enc.enemies() {
            let def = &ENEMIES[kind as usize];
            let mut hp = self.rng_combat.range(def.hp.0, def.hp.1);
            let mut strength = 0;
            let a = self.ascension;
            // Ascension (cumulative): 1 elites and bosses +5% HP, 2 normal enemies +1 strength,
            // 3 max HP 65, 4 less healing, 5 normal enemies +10% HP and a bruise in the deck.
            match class {
                Class::Normal => {
                    if a >= 2 {
                        strength += 1;
                    }
                    if a >= 5 {
                        hp += hp / 10;
                    }
                }
                Class::Elite | Class::Boss => {
                    if a >= 1 {
                        hp += hp / 20;
                    }
                }
            }
            let e = self.spawn(kind, hp, strength);
            self.enemies.push(e);
        }
        self.turn = 1;
        self.phase = Phase::Combat;
        self.select = Select::None;
        self.start_player_turn();
    }

    fn spawn(&mut self, kind: u8, hp: i32, strength: i32) -> Enemy {
        let rng = &mut self.rng_combat;
        let mut e = Enemy {
            kind,
            c: Creature { hp, max_hp: hp, strength, ..Default::default() },
            intent: Move::Nip,
            next: Move::Nip,
            prev: None,
            param: 0,
            hurt: false,
            alive: true,
        };
        let p = &mut e.c.powers;
        match kind {
            GNAT => {
                e.param = rng.range(5, 7);
                p[pw::SWARM] = 1;
            }
            MIRE_TOAD => p[pw::BLOAT] = 3,
            THORN_CREEPER => p[pw::REGROW] = 5,
            BOG_HAG => p[pw::DRAIN] = 1,
            STONE_WARDEN => p[pw::RUNE_SHIELD] = 1,
            SPARK_WISP => p[pw::LINK] = 1,
            MIRE_MOTHER => p[pw::BROOD] = 1,
            _ => {}
        }
        e.intent = first_move(&e, rng);
        e.next = next_move(&e, None, e.intent, rng);
        e
    }

    // ---- the player's turn -------------------------------------------------------------------

    fn start_player_turn(&mut self) {
        let p = &mut self.player;
        p.block = std::mem::take(&mut p.powers[pw::BRACED]);
        self.energy = ENERGY_PER_TURN + p.powers[pw::OVERDRIVE] + std::mem::take(&mut p.powers[pw::STOCKPILE]);
        self.attacks_played = 0;
        #[cfg(feature = "turn-cap")]
        {
            self.cards_played = 0;
        }
        let fester = p.powers[pw::FESTER];
        for i in 0..self.enemies.len() {
            if fester > 0 && self.enemies[i].c.poison > 0 {
                self.debuff(i, Debuff::Poison, fester);
            }
            if self.enemies[i].kind == STONE_WARDEN {
                self.enemies[i].c.powers[pw::RUNE_SHIELD] = 1;
            }
        }
        let draw = (CARDS_PER_TURN as i32 - self.player.powers[pw::OVERDRIVE]).max(2);
        self.draw_cards(draw as usize);
    }

    pub fn total_combat_cards(&self) -> usize {
        self.hand.len() + self.draw.len() + self.discard.len() + self.exhaust.len() + self.limbo.is_some() as usize
    }

    fn draw_cards(&mut self, n: usize) {
        for _ in 0..n {
            if self.hand.len() >= MAX_HAND {
                return;
            }
            if self.draw.is_empty() {
                if self.discard.is_empty() {
                    return;
                }
                self.draw.append(&mut self.discard);
                self.rng_combat.shuffle(&mut self.draw);
            }
            let c = self.draw.pop().unwrap();
            self.hand.push(c);
        }
    }

    /// Adds junk cards to the discard pile (or shuffled into the draw pile), up to the combat limit.
    fn add_junk(&mut self, id: u8, n: usize, into_draw: bool) {
        for _ in 0..n {
            if self.total_combat_cards() >= MAX_COMBAT_CARDS {
                return;
            }
            if into_draw {
                let at = self.rng_combat.below(self.draw.len() as u32 + 1) as usize;
                self.draw.insert(at, Card::new(id));
            } else {
                self.discard.push(Card::new(id));
            }
        }
    }

    fn gain_block(&mut self, base: i32) {
        self.player.block += block_amount(base, self.player.dexterity, self.player.brittle > 0);
    }

    /// Haze cards in hand take this much off each of your attack hits.
    pub fn haze_penalty(&self) -> i32 {
        self.hand.iter().filter(|c| c.id == HAZE).map(|c| c.def().magic[0] as i32).sum()
    }

    /// Damage of one of your attack hits on `e` with this base, given whether its rune shield is up
    /// and its pinned bonus.
    pub fn hit_amount(&self, e: &Enemy, base: i32, shield: bool, pinned: i32) -> i32 {
        if shield {
            return 0;
        }
        let p = &self.player;
        let d = attack_damage(base + pinned - self.haze_penalty(), p.strength, p.weak > 0, e.c.vulnerable > 0);
        if e.c.powers[pw::EXPOSED] > 0 { 2 * d } else { d }
    }

    /// One hit of a player attack on enemy `i`.
    fn hit(&mut self, i: usize, base: i32) {
        if !self.enemies[i].alive {
            return;
        }
        let e = &self.enemies[i];
        let (shield, pinned) = (e.c.powers[pw::RUNE_SHIELD] > 0, e.c.powers[pw::PINNED]);
        let dmg = self.hit_amount(e, base, shield, pinned);
        let e = &mut self.enemies[i];
        if shield {
            e.c.powers[pw::RUNE_SHIELD] = 0;
        } else {
            e.c.powers[pw::PINNED] = 0;
        }
        let lost = e.c.take_damage(dmg);
        self.after_hp_loss(i, lost);
    }

    /// Damage that is not an attack (ember ward, spiked shell, the toad's burst on you is separate).
    fn harm(&mut self, i: usize, dmg: i32) {
        if !self.enemies[i].alive {
            return;
        }
        let lost = self.enemies[i].c.take_damage(dmg);
        self.after_hp_loss(i, lost);
    }

    fn after_hp_loss(&mut self, i: usize, lost: i32) {
        if lost > 0 {
            self.enemies[i].hurt = true;
        }
        if self.enemies[i].c.hp <= 0 {
            self.kill(i);
        }
    }

    fn kill(&mut self, i: usize) {
        let e = &mut self.enemies[i];
        if !e.alive {
            return;
        }
        e.alive = false;
        e.c.hp = 0;
        e.c.block = 0;
        let (kind, bloat) = (e.kind, e.c.powers[pw::BLOAT]);
        if bloat > 0 {
            // The toad bursts.
            self.player.take_damage(bloat);
        }
        for j in 0..self.enemies.len() {
            let o = &mut self.enemies[j];
            if !o.alive {
                continue;
            }
            if kind == SPARK_WISP && o.c.powers[pw::LINK] > 0 {
                o.c.heal(8);
                o.c.strength += 2;
            }
            if kind == MIRE_MOTHER && o.kind == HATCHLING {
                // The brood scatters when its mother falls.
                o.alive = false;
                o.c.hp = 0;
            }
        }
    }

    fn debuff(&mut self, i: usize, d: Debuff, n: i32) {
        let e = &mut self.enemies[i];
        if !e.alive || n <= 0 {
            return;
        }
        match d {
            Debuff::Vulnerable => e.c.vulnerable += n,
            Debuff::Weak => e.c.weak += n,
            Debuff::Poison => e.c.poison += n,
        }
    }

    fn debuff_player(&mut self, which: u8, n: i32) {
        let p = &mut self.player;
        let v = match which {
            FRESH_VULN => &mut p.vulnerable,
            FRESH_WEAK => &mut p.weak,
            _ => &mut p.brittle,
        };
        if *v == 0 && self.enemy_turn {
            self.fresh |= which;
        }
        *v += n;
    }

    fn all_enemies_dead(&self) -> bool {
        self.enemies.iter().all(|e| !e.alive)
    }

    fn play_card(&mut self, h: usize, target: i8) {
        #[cfg(feature = "turn-cap")]
        {
            self.cards_played += 1;
        }
        let c = self.hand.remove(h);
        let d = c.def();
        let u = c.u();
        self.energy -= c.cost();
        self.limbo = Some(c);
        let t = target.max(0) as usize;
        match d.kind {
            Kind::Attack => self.attacks_played = self.attacks_played.saturating_add(1),
            Kind::Skill => self.player.block += self.player.powers[pw::STONEHIDE],
            _ => {}
        }
        let (dmg, hits, block, magic) = (d.damage[u] as i32, d.hits[u] as i32, d.block[u] as i32, d.magic[u] as i32);
        let intends_attack = target >= 0 && self.enemies[t].intends_attack();
        match c.id {
            SLASH => self.hit(t, dmg),
            FLURRY => {
                for _ in 0..hits {
                    self.hit(t, dmg);
                }
            }
            GUARD | MUCK => self.gain_block(block),
            HOOK => {
                self.hit(t, dmg);
                self.debuff(t, Debuff::Vulnerable, magic);
            }
            SWEEP => {
                for i in 0..self.enemies.len() {
                    self.hit(i, dmg);
                }
            }
            RIPOSTE => {
                for _ in 0..if intends_attack { 2 } else { 1 } {
                    self.hit(t, dmg);
                }
            }
            PARRY => {
                self.gain_block(block);
                if intends_attack {
                    self.debuff(t, Debuff::Weak, magic);
                }
            }
            MAUL => {
                self.hit(t, dmg);
                if !self.enemies[t].alive {
                    self.energy += magic;
                }
            }
            TOXIN_DART => {
                self.hit(t, dmg);
                self.debuff(t, Debuff::Poison, magic);
            }
            SIDESTEP => {
                self.gain_block(block);
                self.draw_cards(magic as usize);
            }
            RUMMAGE => {
                self.draw_cards(magic as usize);
                if !self.hand.is_empty() {
                    self.select = Select::Discard;
                }
            }
            FLARE => {
                for i in 0..self.enemies.len() {
                    self.debuff(i, Debuff::Weak, magic);
                }
            }
            BRACE => {
                self.gain_block(block);
                self.player.powers[pw::BRACED] += block_amount(magic, self.player.dexterity, false);
            }
            PIN => {
                self.hit(t, dmg);
                if self.enemies[t].alive {
                    self.enemies[t].c.powers[pw::PINNED] += magic;
                }
            }
            EMBER_WARD => self.player.powers[pw::EMBER_WARD] += magic,
            SHARPEN => {
                self.player.strength += magic;
                self.player.powers[pw::SHARPEN] += 1;
            }
            STONEHIDE => self.player.powers[pw::STONEHIDE] += magic,
            FESTER => self.player.powers[pw::FESTER] += magic,
            RUPTURE => {
                let poison = self.enemies[t].c.poison;
                self.hit(t, dmg + poison);
                self.enemies[t].c.poison /= 2;
            }
            MIASMA => {
                for i in 0..self.enemies.len() {
                    self.debuff(i, Debuff::Poison, magic);
                }
            }
            STOCKPILE => self.player.powers[pw::STOCKPILE] += magic,
            CULL => {
                if self.hand.is_empty() {
                    self.gain_block(block);
                } else {
                    self.select = Select::Exhaust;
                }
            }
            RECALL => {
                if !self.discard.is_empty() && self.hand.len() < MAX_HAND {
                    self.select = Select::Recall;
                }
            }
            BRAND => {
                self.hit(t, dmg);
                self.debuff(t, Debuff::Vulnerable, magic);
                if intends_attack {
                    self.debuff(t, Debuff::Weak, 2);
                }
            }
            LUNGE => {
                self.hit(t, dmg);
                self.draw_cards(magic as usize);
            }
            OVERDRIVE => self.player.powers[pw::OVERDRIVE] += magic,
            REAP => {
                let e = &self.enemies[t].c;
                let low = e.hp * 10 <= e.max_hp * 3;
                self.hit(t, if low { 3 * dmg } else { dmg });
            }
            SPIKED_SHELL => self.player.powers[pw::SPIKED_SHELL] += magic,
            BLIGHT => self.player.powers[pw::BLIGHT] = 1,
            SUNDER => {
                self.enemies[t].c.block = 0;
                self.hit(t, dmg);
            }
            LAST_STAND => {
                let missing = self.player.max_hp - self.player.hp;
                self.gain_block((2 * missing).min(magic));
            }
            _ => panic!("card {} cannot be played", d.name),
        }
        if self.player.hp <= 0 {
            self.lose();
            return;
        }
        if self.all_enemies_dead() {
            self.select = Select::None;
            self.finish_card();
            self.win_combat();
            return;
        }
        self.enemies.retain(|e| e.alive);
        if self.select != Select::None {
            self.phase = Phase::Select;
        } else {
            self.finish_card();
        }
    }

    fn resolve_select(&mut self, index: usize) {
        match self.select {
            Select::Discard => {
                let c = self.hand.remove(index);
                self.discard.push(c);
            }
            Select::Exhaust => {
                let c = self.hand.remove(index);
                self.exhaust.push(c);
                let cull = self.limbo.expect("cull is being played");
                let (b, per) = (cull.def().block[cull.u()] as i32, cull.def().magic[cull.u()] as i32);
                self.gain_block(b + per * c.cost().max(0));
            }
            Select::Recall => {
                let c = self.discard.remove(index);
                self.hand.push(c);
            }
            Select::None => panic!("no choice pending"),
        }
        self.select = Select::None;
        self.phase = Phase::Combat;
        self.finish_card();
    }

    /// Runtime trials may enable either one-use rule on the stock library.
    /// Feature builds keep their original mandatory restrictions.
    pub fn exhausts(&self, card: Card) -> bool {
        card.def().exhaust[card.u()]
            || (self.exhaust_recall && card.id == RECALL && card.up)
            || (self.exhaust_sidestep && card.id == SIDESTEP)
    }

    /// Moves the card that was played to where it goes afterwards.
    fn finish_card(&mut self) {
        if let Some(c) = self.limbo.take() {
            let d = c.def();
            if d.kind == Kind::Power {
                // Powers leave the deck for the rest of the combat.
            } else if self.exhausts(c) {
                self.exhaust.push(c);
            } else {
                self.discard.push(c);
            }
        }
    }

    // ---- the enemies' turn -------------------------------------------------------------------

    fn end_turn(&mut self) {
        for c in std::mem::take(&mut self.hand) {
            if c.def().fleeting {
                self.exhaust.push(c);
            } else {
                self.discard.push(c);
            }
        }
        let ward = self.player.powers[pw::EMBER_WARD];
        if ward > 0 {
            for i in 0..self.enemies.len() {
                self.harm(i, ward);
            }
            if self.player.hp <= 0 {
                self.lose();
                return;
            }
        }
        if self.attacks_played >= 3 {
            self.player.strength += self.player.powers[pw::SHARPEN];
        }

        self.enemy_turn = true;
        let n = self.enemies.len();
        for i in 0..n {
            if !self.enemies[i].alive {
                continue;
            }
            let poison = self.enemies[i].c.poison;
            if poison > 0 {
                let lost = self.enemies[i].c.lose_hp(poison);
                if self.player.powers[pw::BLIGHT] == 0 {
                    self.enemies[i].c.poison -= 1;
                }
                self.after_hp_loss(i, lost);
                if self.player.hp <= 0 {
                    break;
                }
                if !self.enemies[i].alive {
                    continue;
                }
            }
            let e = &mut self.enemies[i].c;
            e.block = 0;
            e.powers[pw::EXPOSED] = 0;
            let mv = self.enemies[i].intent;
            self.execute(i, mv);
            if self.player.hp <= 0 {
                break;
            }
            if !self.enemies[i].alive {
                continue;
            }
            let e = &mut self.enemies[i];
            if e.c.powers[pw::REGROW] > 0 && !e.hurt {
                e.c.heal(e.c.powers[pw::REGROW]);
            }
            e.hurt = false;
            if e.c.powers[pw::BLOAT] > 0 {
                e.c.powers[pw::BLOAT] += 1;
            }
            e.prev = Some(mv);
            e.intent = e.next;
            let nx = next_move(e, Some(mv), e.intent, &mut self.rng_combat);
            e.next = nx;
        }
        self.enemy_turn = false;
        if self.player.hp <= 0 {
            self.lose();
            return;
        }
        self.enemies.retain(|e| e.alive);
        if self.enemies.is_empty() {
            self.win_combat();
            return;
        }
        for e in self.enemies.iter_mut() {
            e.c.vulnerable = (e.c.vulnerable - 1).max(0);
            e.c.weak = (e.c.weak - 1).max(0);
        }
        let fresh = self.fresh;
        let p = &mut self.player;
        for (bit, v) in [(FRESH_VULN, &mut p.vulnerable), (FRESH_WEAK, &mut p.weak), (FRESH_BRITTLE, &mut p.brittle)] {
            if fresh & bit == 0 {
                *v = (*v - 1).max(0);
            }
        }
        self.fresh = 0;
        self.turn += 1;
        if self.turn >= MAX_TURNS {
            self.lose();
            return;
        }
        self.start_player_turn();
    }

    fn living(&self, kind: u8, except: usize) -> i32 {
        self.enemies.iter().enumerate().filter(|&(j, o)| j != except && o.alive && o.kind == kind).count() as i32
    }

    /// (intent, base damage per hit including the enemy's own bonuses, hits) of `mv` for enemy `i`.
    pub fn move_for(&self, i: usize, mv: Move) -> (Intent, i32, i32) {
        let e = &self.enemies[i];
        let (intent, mut base, hits) = move_info(mv, e.param);
        if hits > 0 {
            base += match e.kind {
                GNAT => e.c.powers[pw::SWARM] * self.living(GNAT, i),
                MIRE_MOTHER => e.c.powers[pw::BROOD] * self.living(HATCHLING, i),
                IRON_COLOSSUS => 3 * e.c.powers[pw::HEAT],
                _ => 0,
            };
        }
        (intent, base, hits)
    }

    /// Enemy `i` attacks: `hits` hits of `base`. Returns the HP you lost.
    fn enemy_attack(&mut self, i: usize, base: i32, hits: i32) -> i32 {
        let mut total = 0;
        for _ in 0..hits {
            let e = &self.enemies[i];
            let d = attack_damage(base, e.c.strength, e.c.weak > 0, self.player.vulnerable > 0);
            let blocked = d > 0 && self.player.block >= d;
            total += self.player.take_damage(d);
            if self.player.hp <= 0 {
                break;
            }
            let shell = self.player.powers[pw::SPIKED_SHELL];
            if blocked && shell > 0 {
                self.harm(i, shell);
                if !self.enemies[i].alive {
                    break;
                }
            }
        }
        total
    }

    fn execute(&mut self, i: usize, mv: Move) {
        use Move::*;
        let (_, dmg, hits) = self.move_for(i, mv);
        let attack = |g: &mut Self| g.enemy_attack(i, dmg, hits);
        match mv {
            Lunge | DrumStrike | Bite | Sear | Lash | Smash | Pound | Zap | Crush | Nip => {
                attack(self);
            }
            Drag | Tongue => {
                attack(self);
                self.debuff_player(FRESH_WEAK, 1);
            }
            Submerge => self.enemies[i].c.block += 10,
            WarDrum => {
                for o in self.enemies.iter_mut().filter(|o| o.alive) {
                    o.c.strength += 2;
                }
            }
            Buzz => self.debuff_player(FRESH_VULN, 1),
            Gulp => {
                let e = &mut self.enemies[i].c;
                e.block += 7;
                e.powers[pw::BLOAT] += 2;
            }
            Belch => {
                attack(self);
                self.add_junk(HAZE, 1, false);
            }
            Ooze => self.add_junk(MUCK, 2, false),
            Entwine => self.debuff_player(FRESH_BRITTLE, 2),
            Grind => {
                attack(self);
                self.debuff_player(FRESH_BRITTLE, 2);
            }
            Patch => {
                let e = &mut self.enemies[i].c;
                e.heal(8);
                e.block += 4;
            }
            Hex => self.add_junk(BRUISE, 2, true),
            Drain => {
                let lost = attack(self);
                self.enemies[i].c.heal(lost);
            }
            Wither => {
                attack(self);
                self.player.dexterity -= 1;
            }
            Quake => {
                attack(self);
                self.debuff_player(FRESH_VULN, 1);
            }
            Fortify => self.enemies[i].c.block += 12,
            Flicker => {
                self.enemies[i].c.block += 6;
                self.add_junk(HAZE, 1, false);
            }
            Spit => {
                attack(self);
                self.debuff_player(FRESH_WEAK, 1);
            }
            Brood => {
                self.enemies[i].c.block += 8;
                for _ in 0..2 {
                    if self.enemies.iter().filter(|o| o.alive).count() < CAP_ENEMIES {
                        let hp =
                            self.rng_combat.range(ENEMIES[HATCHLING as usize].hp.0, ENEMIES[HATCHLING as usize].hp.1);
                        let h = self.spawn(HATCHLING, hp, 0);
                        self.enemies.push(h);
                    }
                }
            }
            Hammer => {
                attack(self);
            }
            Slam => {
                attack(self);
                self.enemies[i].c.block += 8;
            }
            Stoke => {
                let e = &mut self.enemies[i].c;
                e.block += 10;
                e.strength += 2;
            }
            Vent => self.enemies[i].c.powers[pw::EXPOSED] = 1,
        }
        if self.enemies[i].kind == IRON_COLOSSUS {
            let heat = &mut self.enemies[i].c.powers[pw::HEAT];
            *heat = if mv == Vent { 0 } else { *heat + 1 };
        }
    }

    fn win_combat(&mut self) {
        let class = self.fight_class().unwrap();
        self.fights_won += 1;
        if class == Class::Elite {
            self.elites_won += 1;
        }
        self.enemies.clear();
        self.hand.clear();
        self.draw.clear();
        self.discard.clear();
        self.exhaust.clear();
        self.limbo = None;
        self.select = Select::None;
        self.fight = None;
        self.turn = 0;
        self.energy = 0;
        self.player = Creature { hp: self.player.hp, max_hp: self.player.max_hp, ..Default::default() };
        let target = match self.lesson {
            1 | 2 => 1,
            3 => 3,
            4 => 5,
            _ => u16::MAX,
        };
        if class == Class::Boss || self.fights_won >= target {
            self.phase = Phase::Done;
            self.won = true;
            self.actions.clear();
            return;
        }
        let heal = if self.ascension >= 4 { POST_FIGHT_HEAL - 2 } else { POST_FIGHT_HEAL };
        self.player.heal(heal);
        self.roll_offer(class == Class::Elite);
        self.phase = Phase::Reward;
    }

    fn lose(&mut self) {
        self.player.hp = self.player.hp.max(0);
        self.phase = Phase::Done;
        self.actions.clear();
    }

    // ---- decisions ---------------------------------------------------------------------------

    /// Applies legal action `index` and advances to the next decision point.
    pub fn apply(&mut self, index: usize) {
        let a = self.actions[index];
        self.decisions += 1;
        match a.act {
            Act::EndTurn => self.end_turn(),
            Act::Play { hand, target } => self.play_card(hand as usize, target),
            Act::Select { index } => self.resolve_select(index as usize),
            Act::Pick { offer } => {
                let c = self.offer[offer as usize];
                self.deck.push(c);
                self.offer.clear();
                self.advance_floor();
            }
            Act::Skip => {
                self.offer.clear();
                self.advance_floor();
            }
            Act::Path { elite: chose_elite } => match self.plan[self.floor as usize] {
                Node::Path { normal, elite } => self.start_combat(if chose_elite { elite } else { normal }),
                n => panic!("path choice on a {n:?} floor"),
            },
            Act::Heal => {
                self.player.hp += self.rest_heal_amount();
                self.advance_floor();
            }
            Act::Upgrade { deck } => {
                self.deck[deck as usize].up = true;
                self.advance_floor();
            }
            Act::Remove { deck } => {
                self.deck.remove(deck as usize);
                self.advance_floor();
            }
        }
        self.refresh_actions();
    }

    /// Frame index of the first discard-pile card (card order in combat: hand, limbo, draw, discard,
    /// exhaust; outside combat: deck, offer).
    pub fn discard_offset(&self) -> usize {
        self.hand.len() + self.limbo.is_some() as usize + self.draw.len()
    }

    pub fn can_play_cards(&self) -> bool {
        #[cfg(feature = "turn-cap")]
        if self.cards_played >= MAX_PLAYS {
            return false;
        }
        self.phase == Phase::Combat
    }

    pub fn refresh_actions(&mut self) {
        let mut acts = std::mem::take(&mut self.actions);
        acts.clear();
        match self.phase {
            Phase::Combat => {
                acts.push(Action::new(Act::EndTurn, at::END_TURN, 0, [-1, -1]));
                if !self.can_play_cards() {
                    self.actions = acts;
                    return;
                }
                for h in 0..self.hand.len() {
                    let c = self.hand[h];
                    let cost = c.cost();
                    // Identical cards do the same thing: one action for the first copy.
                    if cost < 0 || cost > self.energy || self.hand[..h].contains(&c) {
                        continue;
                    }
                    if c.def().target {
                        for t in 0..self.enemies.len() {
                            let mut a = Action::new(
                                Act::Play { hand: h as u8, target: t as i8 },
                                at::PLAY_CARD,
                                0,
                                [h as i32, t as i32],
                            );
                            a.fields = self.preview(c, Some(t));
                            acts.push(a);
                        }
                    } else {
                        let mut a =
                            Action::new(Act::Play { hand: h as u8, target: -1 }, at::PLAY_CARD, 0, [h as i32, -1]);
                        a.fields = self.preview(c, None);
                        acts.push(a);
                    }
                }
            }
            Phase::Select => {
                let (zone, base) = match self.select {
                    Select::Recall => (&self.discard, self.discard_offset()),
                    _ => (&self.hand, 0),
                };
                for i in 0..zone.len() {
                    if !zone[..i].contains(&zone[i]) {
                        acts.push(Action::new(
                            Act::Select { index: i as u8 },
                            at::SELECT_CARD,
                            0,
                            [(base + i) as i32, -1],
                        ));
                    }
                }
            }
            Phase::Reward => {
                for i in 0..self.offer.len() {
                    let slot = (self.deck.len() + i) as i32;
                    acts.push(Action::new(Act::Pick { offer: i as u8 }, at::PICK_CARD, 0, [slot, -1]));
                }
                acts.push(Action::new(Act::Skip, at::SKIP_REWARD, 0, [-1, -1]));
            }
            Phase::Path => {
                acts.push(Action::new(Act::Path { elite: false }, at::CHOOSE_PATH, 0, [-1, -1]));
                acts.push(Action::new(Act::Path { elite: true }, at::CHOOSE_PATH, 1, [-1, -1]));
            }
            Phase::Rest => {
                let mut heal = Action::new(Act::Heal, at::REST, 0, [-1, -1]);
                heal.fields[af::HEAL] = self.rest_heal_amount() as f32;
                acts.push(heal);
                for i in 0..self.deck.len() {
                    let c = self.deck[i];
                    if c.upgradable() && !self.deck[..i].contains(&c) {
                        acts.push(Action::new(Act::Upgrade { deck: i as u8 }, at::UPGRADE_CARD, 0, [i as i32, -1]));
                    }
                }
                for i in 0..self.deck.len() {
                    if !self.deck[..i].contains(&self.deck[i]) {
                        acts.push(Action::new(Act::Remove { deck: i as u8 }, at::REMOVE_CARD, 0, [i as i32, -1]));
                    }
                }
            }
            Phase::Done => {}
        }
        self.actions = acts;
    }

    /// Total damage of `hits` hits of `base` on `e`, and whether they kill it (block, rune shield and
    /// pinned bonus included).
    pub fn attack_on(&self, e: &Enemy, base: i32, hits: i32) -> (i32, bool) {
        let (mut block, mut hp) = (e.c.block, e.c.hp);
        let (mut shield, mut pinned) = (e.c.powers[pw::RUNE_SHIELD] > 0, e.c.powers[pw::PINNED]);
        let mut total = 0;
        for _ in 0..hits {
            let d = self.hit_amount(e, base, shield, pinned);
            if shield {
                shield = false;
            } else {
                pinned = 0;
            }
            total += d;
            let a = d.min(block);
            block -= a;
            hp -= d - a;
        }
        (total, hp <= 0)
    }

    /// Damage, block, poison, kills and cost of playing `c` (on enemy `t`), as shown in the frame.
    pub fn preview(&self, c: Card, t: Option<usize>) -> [f32; N_ACTION_FIELDS] {
        let d = c.def();
        let u = c.u();
        let p = &self.player;
        let mut f = [0.0f32; N_ACTION_FIELDS];
        f[af::COST] = c.cost() as f32;
        let block = match c.id {
            LAST_STAND => (2 * (p.max_hp - p.hp)).min(d.magic[u] as i32),
            _ => d.block[u] as i32,
        };
        if block > 0 {
            f[af::BLOCK] = block_amount(block, p.dexterity, p.brittle > 0) as f32;
        }
        let (base, hits) = (d.damage[u] as i32, d.hits[u] as i32);
        if base > 0 {
            if c.id == SWEEP {
                for e in self.enemies.iter().filter(|e| e.alive) {
                    let (dmg, kill) = self.attack_on(e, base, hits);
                    f[af::DAMAGE] += dmg as f32;
                    f[af::KILLS] += kill as i32 as f32;
                }
            } else if let Some(t) = t {
                let mut e = self.enemies[t].clone();
                let (base, hits) = match c.id {
                    RIPOSTE if e.intends_attack() => (base, 2),
                    RUPTURE => (base + e.c.poison, hits),
                    REAP if e.c.hp * 10 <= e.c.max_hp * 3 => (3 * base, hits),
                    _ => (base, hits),
                };
                if c.id == SUNDER {
                    e.c.block = 0;
                }
                let (dmg, kill) = self.attack_on(&e, base, hits);
                f[af::DAMAGE] = dmg as f32;
                f[af::KILLS] = kill as i32 as f32;
            }
        }
        let magic = d.magic[u] as i32;
        let alive = self.enemies.iter().filter(|e| e.alive).count() as i32;
        f[af::POISON] = match c.id {
            TOXIN_DART => magic as f32,
            MIASMA => (magic * alive) as f32,
            _ => 0.0,
        };
        f
    }

    /// (damage per hit after modifiers, hits) of enemy `i`'s shown intent; (0, 0) if it does not attack.
    pub fn intent_damage(&self, i: usize) -> (i32, i32) {
        let e = &self.enemies[i];
        let (_, base, hits) = self.move_for(i, e.intent);
        if hits == 0 {
            return (0, 0);
        }
        (attack_damage(base, e.c.strength, e.c.weak > 0, self.player.vulnerable > 0), hits)
    }

    /// Total damage the shown intents will deal this turn (before block).
    pub fn incoming_damage(&self) -> i32 {
        (0..self.enemies.len())
            .filter(|&i| self.enemies[i].alive)
            .map(|i| {
                let (d, h) = self.intent_damage(i);
                d * h
            })
            .sum()
    }
}

// ---- planning capabilities (docs/protocol.md section 5.4) --------------------------------------

impl Deckbuilder {
    /// Every encounter pool is shuffled without replacement at reset. Rebuild its unknown slots
    /// from the entire pool minus observed encounters. Unchosen branches are unknown too.
    fn resample_encounters(&mut self, rng: &mut Rng) {
        let pool = |size: usize, make: fn(u8) -> Enc, rng: &mut Rng| {
            let mut choices: Vec<_> =
                (0..size as u8).map(make).filter(|enc| !self.seen.contains(&Some(*enc))).collect();
            rng.shuffle(&mut choices);
            choices
        };
        let mut easy = pool(EASY.len(), Enc::Easy, rng);
        let mut hard = pool(HARD.len(), Enc::Hard, rng);
        let mut elites = pool(ELITES.len(), Enc::Elite, rng);
        for (node, seen) in self.plan.iter_mut().zip(self.seen) {
            let mut fill = |slot: &mut Enc| {
                if Some(*slot) == seen {
                    return;
                }
                *slot = match slot {
                    Enc::Easy(_) => easy.pop().unwrap(),
                    Enc::Hard(_) => hard.pop().unwrap(),
                    Enc::Elite(_) => elites.pop().unwrap(),
                    Enc::Boss(_) => return, // The boss is public from the first frame.
                };
            };
            match node {
                Node::Fight(enc) => fill(enc),
                Node::Path { normal, elite } => {
                    fill(normal);
                    fill(elite);
                }
                Node::Rest => {}
            }
        }
    }

    /// The same run with everything the player cannot see drawn again from `rng`: the order of the
    /// draw pile, unseen gnat bite damage, each enemy's move after its shown intent, and future chance.
    /// Without `rng` it gives the canonical world that `observation_key` hashes. The result depends on
    /// public state and `rng` only (the draw pile is sorted before it is shuffled).
    pub fn redeal(&self, rng: Option<&mut Rng>) -> Deckbuilder {
        let mut w = self.clone();
        w.draw.sort_by_key(|c| (c.id, c.up));
        let shuffle = rng.is_some();
        let mut fixed = Rng::new(0);
        let rng = rng.unwrap_or(&mut fixed);
        if shuffle {
            rng.shuffle(&mut w.draw);
        }
        for e in w.enemies.iter_mut() {
            // The base damage is rolled at spawn but first revealed by Bite. Buzz cannot
            // repeat, so only a gnat still showing its opening Buzz has never shown Bite.
            if e.kind == GNAT && e.intent == Move::Buzz && e.prev.is_none() {
                e.param = rng.range(5, 7);
            }
            e.next = next_move(e, e.prev, e.intent, rng);
        }
        w.resample_encounters(rng);
        w.rng_combat = Rng::new(rng.next_u64());
        w.rng_cards = Rng::new(rng.next_u64());
        w
    }

    pub fn state_key(&self) -> u64 {
        aa_sim::Key::new().debug(self).finish()
    }

    pub fn observation_key(&self) -> u64 {
        self.redeal(None).state_key()
    }

    /// A crude public estimate of the chance to beat the boss: health, weighted up as floors pass.
    pub fn heuristic(&self) -> f32 {
        let health = self.player.hp.max(0) as f32 / self.player.max_hp.max(1) as f32;
        let progress = self.floor as f32 / N_FLOORS as f32;
        (health * (0.25 + 0.75 * progress)).clamp(0.0, 1.0)
    }
}

// ---- enemy AI --------------------------------------------------------------------------------

fn first_move(e: &Enemy, rng: &mut Rng) -> Move {
    use Move::*;
    match e.kind {
        DRUMMER => WarDrum,
        BOG_HAG => Hex,
        MIRE_MOTHER => Spit,
        HATCHLING => Nip,
        IRON_COLOSSUS => Hammer,
        _ => roll(e, None, None, rng),
    }
}

/// The move that follows `cur` (with `prev` before it).
fn next_move(e: &Enemy, prev: Option<Move>, cur: Move, rng: &mut Rng) -> Move {
    use Move::*;
    match e.kind {
        BOG_LURKER if cur == Submerge => Lunge,
        DRUMMER => match (prev, cur) {
            (_, WarDrum) => DrumStrike,
            (Some(WarDrum), DrumStrike) => DrumStrike,
            _ => WarDrum,
        },
        MIRE_MOTHER => match cur {
            Spit => Crush,
            Crush => Brood,
            _ => Spit,
        },
        HATCHLING => Nip,
        IRON_COLOSSUS => match cur {
            Hammer => Slam,
            Slam => Stoke,
            Stoke => Vent,
            _ => Hammer,
        },
        _ => roll(e, prev, Some(cur), rng),
    }
}

/// Random movers: weighted choice, with no move more than twice (or once) in a row.
fn roll(e: &Enemy, prev: Option<Move>, cur: Option<Move>, rng: &mut Rng) -> Move {
    use Move::*;
    let last = |m: Move| cur == Some(m);
    let twice = |m: Move| cur == Some(m) && prev == Some(m);
    let w = |blocked: bool, weight: u32| if blocked { 0 } else { weight };
    let opts: [(Move, u32); 3] = match e.kind {
        BOG_LURKER => [(Lunge, w(twice(Lunge), 35)), (Drag, w(twice(Drag), 35)), (Submerge, w(last(Submerge), 30))],
        GNAT => [(Bite, w(twice(Bite), 75)), (Buzz, w(last(Buzz), 25)), (Bite, 0)],
        MIRE_TOAD => [(Tongue, w(twice(Tongue), 60)), (Gulp, w(last(Gulp), 40)), (Tongue, 0)],
        SMOG_CRAWLER => [(Belch, w(twice(Belch), 40)), (Sear, w(twice(Sear), 35)), (Ooze, w(last(Ooze), 25))],
        THORN_CREEPER => [(Lash, w(twice(Lash), 60)), (Entwine, w(last(Entwine), 40)), (Lash, 0)],
        SCRAP_GOLEM => [(Grind, w(twice(Grind), 35)), (Smash, w(twice(Smash), 40)), (Patch, w(last(Patch), 25))],
        BOG_HAG => [(Drain, w(twice(Drain), 45)), (Wither, w(twice(Wither), 35)), (Hex, w(last(Hex), 20))],
        STONE_WARDEN => [(Pound, w(twice(Pound), 35)), (Quake, w(twice(Quake), 35)), (Fortify, w(last(Fortify), 30))],
        SPARK_WISP => [(Zap, w(twice(Zap), 55)), (Flicker, w(twice(Flicker), 45)), (Zap, 0)],
        k => panic!("enemy {k} has no random moves"),
    };
    let weights = [opts[0].1, opts[1].1, opts[2].1];
    opts[rng.weighted(&weights)].0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn play_random(seed: u64, asc: u8) -> Deckbuilder {
        let mut g = Deckbuilder::start(seed, asc);
        let mut r = Rng::new(seed ^ 0xABCD);
        while !g.is_done() {
            let n = g.actions.len() as u32;
            g.apply(r.below(n) as usize);
        }
        g
    }

    #[test]
    fn opening_buzz_hides_bite_damage_until_the_first_attack() {
        let mut g = Deckbuilder::start(60736, 0);
        let twin = Deckbuilder::start(61700, 0);
        assert_eq!(g.enemies[1].intent, Move::Buzz);
        assert_ne!(g.enemies[1].param, twin.enemies[1].param);
        assert_eq!(crate::describe::describe(&g), crate::describe::describe(&twin));
        assert_ne!(g.state_key(), twin.state_key());
        assert_eq!(g.observation_key(), twin.observation_key());
        let mut seen = [false; 3];
        for seed in 0..64 {
            let a = g.redeal(Some(&mut Rng::new(seed)));
            let b = twin.redeal(Some(&mut Rng::new(seed)));
            assert_eq!(a.state_key(), b.state_key());
            assert_eq!(a.observation_key(), g.observation_key());
            assert_eq!(a.enemies[0].param, g.enemies[0].param);
            seen[(a.enemies[1].param - 5) as usize] = true;
        }
        assert!(seen.iter().all(|v| *v));
        g.apply(0);
        assert_eq!(g.enemies[1].intent, Move::Bite);
        let damage = g.enemies[1].param;
        for seed in 0..16 {
            assert_eq!(g.redeal(Some(&mut Rng::new(seed))).enemies[1].param, damage);
        }
        // Even a later Buzz must retain the damage known from previous turns.
        g.enemies[1].intent = Move::Buzz;
        g.enemies[1].prev = Some(Move::Bite);
        assert_eq!(g.redeal(None).enemies[1].param, damage);
    }

    #[test]
    fn unseen_encounters_change_neither_observation_keys_nor_seeded_samples() {
        let g = Deckbuilder::start(12000, 0);
        let mut twin = g.clone();
        twin.plan.swap(2, 5);
        twin.plan.swap(3, 6);
        assert_ne!(g.state_key(), twin.state_key());
        assert_eq!(g.observation_key(), twin.observation_key());
        assert_eq!(crate::describe::describe(&g), crate::describe::describe(&twin));
        let mut changed = false;
        for seed in 0..32 {
            let world = g.redeal(Some(&mut Rng::new(seed)));
            let other = twin.redeal(Some(&mut Rng::new(seed)));
            assert_eq!(world.state_key(), other.state_key());
            assert_eq!(world.observation_key(), g.observation_key());
            assert_eq!(world.plan[0], g.plan[0]);
            assert_eq!(world.plan[8], g.plan[8]);
            changed |= world.plan[2] != g.plan[2];
        }
        assert!(changed);
    }

    #[test]
    fn sampled_encounters_respect_seen_branches_and_no_replacement() {
        for chose_elite in [false, true] {
            let mut g = Deckbuilder::start(12001, 0);
            let Node::Path { normal, elite } = g.plan[3] else { unreachable!() };
            let seen = if chose_elite { elite } else { normal };
            g.floor = 3;
            g.seen[1] = match g.plan[1] {
                Node::Fight(e) => Some(e),
                _ => unreachable!(),
            };
            g.seen[2] = match g.plan[2] {
                Node::Fight(e) => Some(e),
                _ => unreachable!(),
            };
            g.start_combat(seen);
            g.refresh_actions();
            let mut changed = false;
            for seed in 0..32 {
                let world = g.redeal(Some(&mut Rng::new(seed)));
                assert_eq!(world.plan[..3], g.plan[..3]);
                let Node::Path { normal, elite } = world.plan[3] else { unreachable!() };
                assert_eq!(if chose_elite { elite } else { normal }, seen);
                changed |= world.plan[3] != g.plan[3];
                let mut encounters = Vec::new();
                for node in world.plan {
                    match node {
                        Node::Rest => {}
                        Node::Fight(e) => encounters.push(e),
                        Node::Path { normal, elite } => encounters.extend([normal, elite]),
                    }
                }
                for (i, e) in encounters.iter().enumerate() {
                    assert!(!encounters[..i].contains(e));
                }
            }
            assert!(changed);
        }
    }

    // A mechanics diagnostic, not a win. Two free redraws can recycle one another.
    #[cfg(not(any(feature = "exhaust-sidestep", feature = "turn-cap")))]
    #[test]
    fn sidesteps_can_cycle_without_advancing_the_turn() {
        let mut g = Deckbuilder::start(12177, 5);
        g.hand = vec![Card::new(SIDESTEP)];
        g.draw.clear();
        g.discard = vec![Card::new(SIDESTEP)];
        g.refresh_actions();
        let initial = (g.energy, g.turn, g.player.hp);
        for _ in 0..64 {
            let a = g.actions.iter().position(|a| matches!(a.act, Act::Play { .. })).unwrap();
            g.apply(a);
            assert_eq!((g.energy, g.turn, g.player.hp), initial);
            assert!(!g.is_done());
        }
        assert_eq!(g.player.block, 64 * 3);
    }

    #[cfg(feature = "exhaust-sidestep")]
    #[test]
    fn sidesteps_cannot_redraw_one_another() {
        let mut g = Deckbuilder::start(12177, 5);
        g.hand = vec![Card::new(SIDESTEP)];
        g.draw.clear();
        g.discard = vec![Card { id: SIDESTEP, up: true }];
        g.refresh_actions();
        let initial = (g.energy, g.turn, g.player.hp);
        for _ in 0..2 {
            let a = g.actions.iter().position(|a| matches!(a.act, Act::Play { .. })).unwrap();
            g.apply(a);
        }
        assert_eq!((g.energy, g.turn, g.player.hp), initial);
        assert_eq!(g.player.block, 8);
        assert_eq!(g.exhaust.len(), 2);
        assert_eq!(g.actions.len(), 1);
        assert_eq!(g.actions[0].act, Act::EndTurn);
    }

    #[cfg(all(feature = "turn-cap", not(any(feature = "exhaust-recall", feature = "exhaust-sidestep"))))]
    #[test]
    fn last_play_allows_its_selection_then_only_end_turn() {
        for id in [SIDESTEP, RECALL] {
            let mut g = Deckbuilder::start(85393, 0);
            let card = Card { id, up: true };
            g.hand = vec![card];
            g.discard = vec![card];
            g.draw.clear();
            g.refresh_actions();
            for _ in 0..MAX_PLAYS {
                assert!(g.can_play_cards());
                g.apply(1);
                if id == RECALL {
                    assert_eq!(g.select, Select::Recall);
                    g.apply(0);
                }
            }
            assert_eq!(g.turn, 1);
            assert!(!g.can_play_cards());
            assert_eq!(g.actions.len(), 1);
            assert_eq!(g.actions[0].act, Act::EndTurn);
            assert_eq!(crate::bot::choose(&g), 0);
            g.apply(0);
            assert_eq!(g.turn, 2);
            assert_eq!(g.cards_played, 0);
            assert!(g.can_play_cards());
        }
    }

    #[cfg(any(feature = "exhaust-recall", not(feature = "turn-cap")))]
    #[test]
    fn upgraded_recalls_can_retrieve_each_other_unless_exhausted() {
        let mut g = Deckbuilder::start(85393, 0);
        let recall = Card { id: RECALL, up: true };
        g.hand = vec![recall];
        g.discard = vec![recall];
        g.draw.clear();
        g.refresh_actions();
        let initial = (g.turn, g.energy, g.player.hp);
        for _ in 0..64 {
            assert_eq!(g.hand, [recall]);
            assert_eq!(g.discard, [recall]);
            assert_eq!(g.actions[1].act, Act::Play { hand: 0, target: -1 });
            g.apply(1);
            assert_eq!(g.select, Select::Recall);
            g.apply(0);
            assert_eq!((g.turn, g.energy, g.player.hp), initial);
            if cfg!(feature = "exhaust-recall") {
                assert_eq!(g.exhaust, [recall]);
                assert!(g.discard.is_empty());
                g.apply(1);
                assert_eq!(g.exhaust, [recall, recall]);
                assert!(g.hand.is_empty());
                assert_eq!(g.actions.len(), 1);
                assert_eq!(g.actions[0].act, Act::EndTurn);
                break;
            }
        }
    }

    #[test]
    fn runtime_recycling_rules_apply_after_selection() {
        let mut g = Deckbuilder::start(99, 0);
        g.exhaust_recall = true;
        g.exhaust_sidestep = true;
        assert!(!g.exhausts(Card::new(RECALL)));
        assert!(g.exhausts(Card::new(SIDESTEP)));
        let recall = Card { id: RECALL, up: true };
        g.hand = vec![recall];
        g.discard = vec![recall];
        g.draw.clear();
        g.refresh_actions();
        g.apply(1);
        assert_eq!(g.select, Select::Recall);
        g.apply(0);
        assert_eq!(g.exhaust, [recall]);
        assert!(g.discard.is_empty());
    }

    #[test]
    fn lessons_preserve_stock_and_hold_back_cards() {
        for seed in 0..64 {
            assert_eq!(Deckbuilder::start(seed, 0).state_key(), Deckbuilder::lesson(seed, 0, 0).state_key());
            for lesson in 1..=6 {
                let mut g = Deckbuilder::lesson(seed, 0, lesson);
                assert_eq!(g.deck.iter().any(|c| c.id >= SUNDER), lesson == 6);
                if lesson < 6 {
                    g.roll_offer(true);
                    assert!(g.offer.iter().all(|c| c.id < SUNDER));
                }
            }
        }
    }

    #[test]
    fn damage_and_block_formulas() {
        assert_eq!(attack_damage(6, 0, false, false), 6);
        assert_eq!(attack_damage(6, 2, false, true), 12);
        assert_eq!(attack_damage(6, 0, true, false), 4);
        assert_eq!(attack_damage(6, 0, true, true), 6); // floor(6 * 0.75 * 1.5) = 6
        assert_eq!(attack_damage(3, -5, false, false), 0);
        assert_eq!(block_amount(5, 1, false), 6);
        assert_eq!(block_amount(5, 0, true), 3);
        assert_eq!(block_amount(1, 0, true), 0);
        let mut c = Creature { hp: 10, block: 4, ..Default::default() };
        assert_eq!(c.take_damage(6), 2);
        assert_eq!((c.hp, c.block), (8, 0));
        assert_eq!(c.take_damage(20), 8);
        assert_eq!(c.hp, 0);
    }

    #[test]
    fn new_game_starts_in_combat_with_five_cards() {
        let g = Deckbuilder::start(1, 0);
        assert_eq!(g.phase, Phase::Combat);
        assert_eq!(g.hand.len(), 5);
        assert_eq!(g.draw.len(), 5);
        assert_eq!(g.energy, 3);
        assert_eq!(g.deck.len(), 10);
        assert_eq!(g.actions[0].act, Act::EndTurn);
        assert!(g.enemies.iter().all(|e| e.alive));
    }

    /// A new game whose first fight is against one enemy of `kind` with `hp` and no block.
    fn versus(seed: u64, kind: u8, hp: i32) -> Deckbuilder {
        let mut g = Deckbuilder::start(seed, 0);
        g.enemies.clear();
        let e = g.spawn(kind, hp, 0);
        g.enemies.push(e);
        g
    }

    fn play(g: &mut Deckbuilder, cards: &[u8], card: u8, target: i8) {
        g.hand = cards.iter().map(|&c| Card::new(c)).collect();
        g.energy = 3;
        g.refresh_actions();
        let h = g.hand.iter().position(|c| c.id == card).unwrap() as u8;
        let i = g.actions.iter().position(|a| a.act == Act::Play { hand: h, target }).unwrap();
        g.apply(i);
    }

    #[test]
    fn slash_damages_and_costs_energy() {
        let mut g = versus(3, BOG_LURKER, 50);
        g.hand = vec![Card::new(SLASH)];
        g.refresh_actions();
        let i = g.actions.iter().position(|a| matches!(a.act, Act::Play { target: 0, .. })).unwrap();
        assert_eq!(g.actions[i].fields[af::DAMAGE], 6.0);
        g.apply(i);
        assert_eq!(g.energy, 2);
        assert_eq!(g.enemies[0].c.hp, 44);
        assert_eq!(g.discard, vec![Card::new(SLASH)]);
    }

    #[test]
    fn vulnerable_and_end_of_round_decrement() {
        let mut g = versus(5, BOG_LURKER, 50);
        play(&mut g, &[HOOK, SLASH], HOOK, 0);
        assert_eq!(g.enemies[0].c.hp, 46);
        assert_eq!(g.enemies[0].c.vulnerable, 2);
        let slash = g.actions.iter().position(|a| matches!(a.act, Act::Play { target: 0, .. })).unwrap();
        assert_eq!(g.actions[slash].fields[af::DAMAGE], 9.0);
        g.apply(0); // end turn
        assert_eq!(g.enemies[0].c.vulnerable, 1);
    }

    #[test]
    fn rummage_draws_then_asks_for_a_discard() {
        let mut g = Deckbuilder::start(9, 0);
        g.hand = vec![Card::new(RUMMAGE), Card::new(BRUISE), Card::new(GUARD)];
        g.refresh_actions();
        let i = g.actions.iter().position(|a| a.act == Act::Play { hand: 0, target: -1 }).unwrap();
        g.apply(i);
        assert_eq!(g.phase, Phase::Select);
        assert_eq!(g.select, Select::Discard);
        assert_eq!(g.limbo, Some(Card::new(RUMMAGE)));
        assert_eq!(g.hand.len(), 4);
        let bruise = g.actions.iter().position(|a| a.act == Act::Select { index: 0 }).unwrap();
        g.apply(bruise);
        assert_eq!(g.phase, Phase::Combat);
        assert_eq!(g.discard, vec![Card::new(BRUISE), Card::new(RUMMAGE)]);
        assert_eq!(g.hand.len(), 3);
    }

    #[test]
    fn cull_and_recall() {
        let mut g = versus(9, BOG_LURKER, 50);
        play(&mut g, &[CULL, MAUL, GUARD], CULL, -1);
        assert_eq!(g.select, Select::Exhaust);
        let maul = g.actions.iter().position(|a| a.act == Act::Select { index: 0 }).unwrap();
        g.apply(maul);
        assert_eq!(g.player.block, 4 + 3 * 2);
        assert_eq!(g.exhaust, vec![Card::new(MAUL)]);
        g.discard = vec![Card::new(SWEEP), Card::new(FLARE)];
        play(&mut g, &[RECALL], RECALL, -1);
        assert_eq!(g.select, Select::Recall);
        assert_eq!(g.actions[1].slots[0] as usize, g.discard_offset() + 1);
        g.apply(1);
        assert_eq!(g.hand, vec![Card::new(FLARE)]);
    }

    #[test]
    fn pin_rune_shield_and_exposed() {
        let mut g = versus(11, STONE_WARDEN, 80);
        play(&mut g, &[FLURRY], FLURRY, 0);
        assert_eq!(g.enemies[0].c.hp, 74, "the first hit is absorbed by the rune shield");
        play(&mut g, &[PIN, SLASH], PIN, 0);
        assert_eq!((g.enemies[0].c.hp, g.enemies[0].c.powers[pw::PINNED]), (70, 6));
        let i = g.actions.iter().position(|a| matches!(a.act, Act::Play { target: 0, .. })).unwrap();
        assert_eq!(g.actions[i].fields[af::DAMAGE], 12.0);
        g.apply(i);
        assert_eq!((g.enemies[0].c.hp, g.enemies[0].c.powers[pw::PINNED]), (58, 0));
        let mut g = versus(13, IRON_COLOSSUS, 150);
        g.enemies[0].c.powers[pw::EXPOSED] = 1;
        play(&mut g, &[SLASH], SLASH, 0);
        assert_eq!(g.enemies[0].c.hp, 138);
    }

    #[test]
    fn toad_bursts_and_wisps_link() {
        let mut g = versus(15, MIRE_TOAD, 5);
        g.enemies[0].c.powers[pw::BLOAT] = 9;
        let e = g.spawn(MIRE_TOAD, 30, 0);
        g.enemies.push(e);
        let hp = g.player.hp;
        play(&mut g, &[SLASH], SLASH, 0);
        assert_eq!(g.player.hp, hp - 9);
        let mut g = versus(17, SPARK_WISP, 5);
        let e = g.spawn(SPARK_WISP, 30, 0);
        g.enemies.push(e);
        g.enemies[1].c.hp = 20;
        play(&mut g, &[SLASH], SLASH, 0);
        assert_eq!((g.enemies[0].c.hp, g.enemies[0].c.strength), (28, 2));
    }

    #[test]
    fn mother_broods_and_colossus_vents() {
        let mut g = versus(19, MIRE_MOTHER, 124);
        g.player.hp = 70;
        g.enemies[0].intent = Move::Brood;
        g.hand.clear();
        g.refresh_actions();
        g.apply(0);
        assert_eq!(g.enemies.iter().filter(|e| e.kind == HATCHLING).count(), 2);
        assert_eq!(g.move_for(0, Move::Crush).1, 16 + 2);
        let mut g = versus(21, IRON_COLOSSUS, 150);
        g.player.hp = 200;
        g.player.max_hp = 200;
        let mut seen = vec![];
        for k in 0..5 {
            seen.push((g.enemies[0].intent, g.enemies[0].c.powers[pw::HEAT]));
            if k < 4 {
                g.hand.clear();
                g.refresh_actions();
                g.apply(0);
            }
        }
        use Move::*;
        assert_eq!(seen, [(Hammer, 0), (Slam, 1), (Stoke, 2), (Vent, 3), (Hammer, 0)]);
        assert_eq!(g.enemies[0].c.powers[pw::EXPOSED], 1);
    }

    #[test]
    fn random_games_finish() {
        let mut wins = 0;
        let mut decisions = 0;
        for seed in 0..300 {
            let g = play_random(seed, (seed % 6) as u8);
            wins += g.won as u32;
            decisions += g.decisions;
        }
        assert!(wins < 30, "random play wins too often: {wins}/300");
        assert!(decisions > 300 * 10);
    }

    #[test]
    fn clone_is_a_snapshot() {
        let mut g = Deckbuilder::start(21, 2);
        let mut r = Rng::new(5);
        for _ in 0..15 {
            if g.is_done() {
                break;
            }
            let n = g.actions.len() as u32;
            g.apply(r.below(n) as usize);
        }
        let snap = g.clone();
        let mut a = g;
        let mut b = snap.clone();
        let mut r2 = r.clone();
        while !a.is_done() {
            let n = a.actions.len() as u32;
            let i = r.below(n) as usize;
            assert_eq!(i, r2.below(n) as usize);
            a.apply(i);
            b.apply(i);
            assert_eq!(a.player, b.player);
            assert_eq!(a.hand, b.hand);
            assert_eq!(a.actions.len(), b.actions.len());
        }
        assert!(b.is_done());
        assert_eq!(a.scalars(), b.scalars());
    }
}
