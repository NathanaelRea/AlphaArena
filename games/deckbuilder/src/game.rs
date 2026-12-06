//! The rules of one run: fights with shown enemy intents, card rewards, path choices and rest sites.
//!
//! All numbers are integers and all chance comes from the game's own generators, so a game is a pure
//! function of its seed, settings and actions. `Game` is `Clone`; a clone is a snapshot.

use crate::content::cid::*;
use crate::content::eid::*;
use crate::content::pw;
use crate::content::*;
use crate::rng::Rng;

pub const N_FLOORS: usize = 9;
pub const ENERGY_PER_TURN: i32 = 3;
pub const CARDS_PER_TURN: usize = 5;
pub const MAX_HAND: usize = 10;
/// Cards in a combat (all piles). Status cards that would go past this are not added.
pub const MAX_COMBAT_CARDS: usize = 40;
/// A combat that reaches this turn is lost.
pub const MAX_TURNS: u16 = 40;
pub const MAX_ASCENSION: u8 = 5;
/// HP healed after winning a fight (2 less from ascension 4).
pub const POST_FIGHT_HEAL: i32 = 4;

// Schema limits (entity capacities and the action list bound).
pub const CAP_CARDS: usize = MAX_COMBAT_CARDS;
pub const CAP_ENEMIES: usize = 4;
pub const CAP_POWERS: usize = 24;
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
    pub frail: i32,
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

/// Block from a card: (base + dexterity), x0.75 if frail, rounded down.
pub fn block_amount(base: i32, dexterity: i32, frail: bool) -> i32 {
    let b = base + dexterity;
    if b <= 0 {
        0
    } else if frail {
        b * 3 / 4
    } else {
        b
    }
}

#[derive(Clone, Debug)]
pub struct Enemy {
    pub kind: u8,
    pub c: Creature,
    pub intent: Move,
    /// The move after `intent`, already rolled (privileged: triggers such as waking up may replace it).
    pub next: Move,
    pub prev: Option<Move>,
    /// Louse: bite damage. Sentry: position. Guardian: mode-shift threshold.
    pub param: i32,
    /// Louse: green (spits webs) instead of red (grows).
    pub alt: bool,
    pub alive: bool,
}

impl Enemy {
    pub fn def(&self) -> &'static EnemyDef {
        &ENEMIES[self.kind as usize]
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
    Exhaust = 1,
    Upgrade = 2,
    ToDrawTop = 3,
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
    StrengthDown,
}

const FRESH_VULN: u8 = 1;
const FRESH_WEAK: u8 = 2;
const FRESH_FRAIL: u8 = 4;

#[derive(Clone, Debug)]
pub struct Game {
    pub started: bool,
    pub ascension: u8,
    pub phase: Phase,
    pub select: Select,
    select_draw: u8,
    pub floor: u8,
    pub plan: [Node; N_FLOORS],
    pub boss: u8,
    pub player: Creature,
    pub energy: i32,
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
    /// 1 win, 0 loss (or running), -1 error.
    pub result: i8,
    pub error: Option<String>,
    rng_combat: Rng,
    rng_cards: Rng,
    /// Legal actions at the current decision point (empty when done).
    pub actions: Vec<Action>,
}

pub const N_SCALARS: usize = 5;
pub const SCALAR_NAMES: [&str; N_SCALARS] = ["floor", "fights_won", "elites_won", "hp_left", "decisions"];

impl Game {
    /// An env that has not been reset: finished, with an empty frame.
    pub fn empty() -> Game {
        Game {
            started: false,
            ascension: 0,
            phase: Phase::Done,
            select: Select::None,
            select_draw: 0,
            floor: 0,
            plan: [Node::Rest; N_FLOORS],
            boss: 0,
            player: Creature::default(),
            energy: 0,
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
            result: 0,
            error: None,
            rng_combat: Rng::new(0),
            rng_cards: Rng::new(0),
            actions: Vec::new(),
        }
    }

    pub fn new(seed: u64, ascension: u8) -> Game {
        let mut g = Game::empty();
        g.started = true;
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

        g.deck = [[STRIKE; 5].as_slice(), &[DEFEND; 4], &[BASH]].concat().into_iter().map(Card::new).collect();
        if g.ascension >= 5 {
            g.deck.push(Card::new(WOUND));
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

    /// Ends the game with an error (protocol P7): done, result -1, message kept for `last_error`.
    pub fn fail(&mut self, msg: String) {
        self.phase = Phase::Done;
        self.result = -1;
        self.actions.clear();
        if self.error.is_none() {
            self.error = Some(msg);
        }
    }

    /// Outcome scalars in schema order (0 while the game runs).
    pub fn scalars(&self) -> [f32; N_SCALARS] {
        if !self.is_done() || self.result < 0 {
            return [0.0; N_SCALARS];
        }
        let floor = if self.result == 1 { N_FLOORS as f32 } else { self.floor as f32 };
        let hp_left = if self.result == 1 { self.player.hp as f32 } else { 0.0 };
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
            let pool: Vec<u8> = reward_pool(rarity).collect();
            let id = pool[self.rng_cards.below(pool.len() as u32) as usize];
            if self.offer.iter().all(|c| c.id != id) {
                // Elites drop upgraded cards.
                self.offer.push(Card { id, up: elite });
            }
        }
    }

    // ---- combat setup ------------------------------------------------------------------------

    fn start_combat(&mut self, enc: Enc) {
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
        for (pos, &kind) in enc.enemies().iter().enumerate() {
            let def = &ENEMIES[kind as usize];
            let mut hp = self.rng_combat.range(def.hp.0, def.hp.1);
            let mut strength = 0;
            let a = self.ascension;
            // Ascension (cumulative): 1 elites and bosses +5% HP, 2 normal enemies +1 strength,
            // 3 max HP 65, 4 less healing, 5 normal enemies +10% HP and a wound in the deck.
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
            let e = self.spawn(kind, pos as i32, hp, strength);
            self.enemies.push(e);
        }
        self.turn = 1;
        self.phase = Phase::Combat;
        self.select = Select::None;
        self.start_player_turn();
    }

    fn spawn(&mut self, kind: u8, pos: i32, hp: i32, strength: i32) -> Enemy {
        let rng = &mut self.rng_combat;
        let mut e = Enemy {
            kind,
            c: Creature { hp, max_hp: hp, strength, ..Default::default() },
            intent: Move::Sleep,
            next: Move::Sleep,
            prev: None,
            param: 0,
            alt: false,
            alive: true,
        };
        match kind {
            LOUSE => {
                e.c.powers[pw::CURL_UP] = rng.range(3, 7);
                e.param = rng.range(5, 7);
                e.alt = rng.below(2) == 1;
            }
            FUNGI_BEAST => e.c.powers[pw::SPORE_CLOUD] = 2,
            LAGAVULIN => {
                e.c.powers[pw::ASLEEP] = 3;
                e.c.powers[pw::METALLICIZE] = 8;
            }
            SENTRY => {
                e.c.powers[pw::ARTIFACT] = 1;
                e.param = pos;
            }
            SLIME_BOSS => e.c.powers[pw::SPLIT] = 1,
            GUARDIAN => {
                e.param = 30;
                e.c.powers[pw::MODE_SHIFT] = 30;
            }
            _ => {}
        }
        e.intent = first_move(&e, rng);
        e.next = next_move(&e, None, e.intent, rng);
        e
    }

    // ---- the player's turn -------------------------------------------------------------------

    fn start_player_turn(&mut self) {
        if self.player.powers[pw::BARRICADE] == 0 {
            self.player.block = 0;
        }
        self.energy = ENERGY_PER_TURN;
        self.player.strength += self.player.powers[pw::DEMON_FORM];
        let fumes = self.player.powers[pw::NOXIOUS_FUMES];
        if fumes > 0 {
            for i in 0..self.enemies.len() {
                self.debuff(i, Debuff::Poison, fumes);
            }
        }
        self.draw_cards(CARDS_PER_TURN);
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

    fn add_status_cards(&mut self, id: u8, n: usize) {
        for _ in 0..n {
            if self.total_combat_cards() < MAX_COMBAT_CARDS {
                self.discard.push(Card::new(id));
            }
        }
    }

    fn exhaust_card(&mut self, c: Card) {
        self.exhaust.push(c);
        let fnp = self.player.powers[pw::FEEL_NO_PAIN];
        if fnp > 0 {
            self.player.block += fnp;
        }
    }

    fn gain_block(&mut self, base: i32) {
        self.player.block += block_amount(base, self.player.dexterity, self.player.frail > 0);
    }

    fn random_alive_enemy(&mut self) -> Option<usize> {
        let alive: Vec<usize> = (0..self.enemies.len()).filter(|&i| self.enemies[i].alive).collect();
        if alive.is_empty() {
            return None;
        }
        Some(alive[self.rng_combat.below(alive.len() as u32) as usize])
    }

    /// One hit of a player attack on enemy `i`.
    fn hit(&mut self, i: usize, base: i32) {
        if !self.enemies[i].alive {
            return;
        }
        let (strength, weak) = (self.player.strength, self.player.weak > 0);
        let e = &mut self.enemies[i];
        let lost = e.c.take_damage(attack_damage(base, strength, weak, e.c.vulnerable > 0));
        if lost > 0 && e.c.hp > 0 && e.c.powers[pw::CURL_UP] > 0 {
            e.c.block += e.c.powers[pw::CURL_UP];
            e.c.powers[pw::CURL_UP] = 0;
        }
        self.after_hp_loss(i, lost);
        if self.enemies[i].c.hp <= 0 {
            self.kill(i);
        }
    }

    /// Reactions to an enemy losing HP (from attacks or poison).
    fn after_hp_loss(&mut self, i: usize, lost: i32) {
        if lost <= 0 {
            return;
        }
        let e = &mut self.enemies[i];
        if e.c.hp <= 0 {
            return;
        }
        if e.c.powers[pw::ASLEEP] > 0 {
            // Woken up early: stunned for its next turn.
            e.c.powers[pw::ASLEEP] = 0;
            e.c.powers[pw::METALLICIZE] = 0;
            e.prev = Some(Move::Sleep);
            e.intent = Move::Stunned;
            e.next = Move::Smash;
        }
        if e.c.powers[pw::MODE_SHIFT] > 0 {
            e.c.powers[pw::MODE_SHIFT] -= lost;
            if e.c.powers[pw::MODE_SHIFT] <= 0 {
                e.c.powers[pw::MODE_SHIFT] = 0;
                e.c.block += 20;
                e.param += 10;
                e.prev = Some(e.intent);
                e.intent = Move::CloseUp;
                e.next = Move::RollAttack;
            }
        }
        if e.c.powers[pw::SPLIT] > 0 && e.c.hp * 2 <= e.c.max_hp && e.intent != Move::Split {
            e.intent = Move::Split;
            e.next = Move::Split;
        }
    }

    fn kill(&mut self, i: usize) {
        let e = &mut self.enemies[i];
        e.alive = false;
        e.c.hp = 0;
        e.c.block = 0;
        let spores = e.c.powers[pw::SPORE_CLOUD];
        if spores > 0 {
            self.debuff_player(FRESH_VULN, spores);
        }
    }

    fn debuff(&mut self, i: usize, d: Debuff, n: i32) {
        let e = &mut self.enemies[i];
        if !e.alive || n <= 0 {
            return;
        }
        if e.c.powers[pw::ARTIFACT] > 0 {
            e.c.powers[pw::ARTIFACT] -= 1;
            return;
        }
        match d {
            Debuff::Vulnerable => e.c.vulnerable += n,
            Debuff::Weak => e.c.weak += n,
            Debuff::Poison => e.c.poison += n,
            Debuff::StrengthDown => e.c.strength -= n,
        }
    }

    fn debuff_player(&mut self, which: u8, n: i32) {
        let p = &mut self.player;
        let v = match which {
            FRESH_VULN => &mut p.vulnerable,
            FRESH_WEAK => &mut p.weak,
            _ => &mut p.frail,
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
        let c = self.hand.remove(h);
        let d = c.def();
        let u = c.u();
        self.energy -= c.cost();
        self.limbo = Some(c);
        let t = target.max(0) as usize;
        if d.kind == Kind::Skill {
            for e in self.enemies.iter_mut().filter(|e| e.alive) {
                e.c.strength += e.c.powers[pw::ENRAGE];
            }
        }
        if d.kind == Kind::Attack {
            let thorns: i32 = self.enemies.iter().filter(|e| e.alive).map(|e| e.c.powers[pw::SHARP_HIDE]).sum();
            if thorns > 0 {
                self.player.take_damage(thorns);
            }
        }
        let (dmg, hits, block, magic) = (d.damage[u] as i32, d.hits[u] as i32, d.block[u] as i32, d.magic[u] as i32);
        match c.id {
            STRIKE | TWIN_STRIKE | CARNAGE | BLUDGEON => {
                for _ in 0..hits {
                    self.hit(t, dmg);
                }
            }
            DEFEND | IMPERVIOUS => self.gain_block(block),
            BASH => {
                self.hit(t, dmg);
                self.debuff(t, Debuff::Vulnerable, magic);
            }
            SLIMED => {}
            CLEAVE => {
                for i in 0..self.enemies.len() {
                    self.hit(i, dmg);
                }
            }
            IRON_WAVE => {
                self.gain_block(block);
                self.hit(t, dmg);
            }
            POMMEL_STRIKE => {
                self.hit(t, dmg);
                self.draw_cards(magic as usize);
            }
            SHRUG_IT_OFF | BACKFLIP => {
                self.gain_block(block);
                self.draw_cards(magic as usize);
            }
            CLOTHESLINE | NEUTRALIZE => {
                self.hit(t, dmg);
                self.debuff(t, Debuff::Weak, magic);
            }
            HEADBUTT => {
                self.hit(t, dmg);
                if !self.discard.is_empty() {
                    self.select = Select::ToDrawTop;
                }
            }
            SWORD_BOOMERANG => {
                for _ in 0..hits {
                    if let Some(i) = self.random_alive_enemy() {
                        self.hit(i, dmg);
                    }
                }
            }
            DEADLY_POISON => self.debuff(t, Debuff::Poison, magic),
            INFLAME => self.player.strength += magic,
            METALLICIZE => self.player.powers[pw::METALLICIZE] += magic,
            NOXIOUS_FUMES => self.player.powers[pw::NOXIOUS_FUMES] += magic,
            FEEL_NO_PAIN => self.player.powers[pw::FEEL_NO_PAIN] += magic,
            DEMON_FORM => self.player.powers[pw::DEMON_FORM] += magic,
            BARRICADE => self.player.powers[pw::BARRICADE] = 1,
            UPPERCUT => {
                self.hit(t, dmg);
                self.debuff(t, Debuff::Weak, magic);
                self.debuff(t, Debuff::Vulnerable, magic);
            }
            BOUNCING_FLASK => {
                for _ in 0..hits {
                    if let Some(i) = self.random_alive_enemy() {
                        self.debuff(i, Debuff::Poison, magic);
                    }
                }
            }
            CATALYST => {
                let p = self.enemies[t].c.poison;
                self.debuff(t, Debuff::Poison, p * (magic - 1));
            }
            BURNING_PACT => {
                if self.hand.is_empty() {
                    self.draw_cards(magic as usize);
                } else {
                    self.select = Select::Exhaust;
                    self.select_draw = magic as u8;
                }
            }
            ARMAMENTS => {
                self.gain_block(block);
                if c.up {
                    for x in self.hand.iter_mut() {
                        if x.upgradable() {
                            x.up = true;
                        }
                    }
                } else if self.hand.iter().any(|x| x.upgradable()) {
                    self.select = Select::Upgrade;
                }
            }
            DISARM => self.debuff(t, Debuff::StrengthDown, magic),
            SEEING_RED => self.energy += magic,
            LIMIT_BREAK => self.player.strength *= 2,
            OFFERING => {
                self.player.lose_hp(6);
                self.energy += 2;
                self.draw_cards(magic as usize);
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
            Select::Exhaust => {
                let c = self.hand.remove(index);
                self.exhaust_card(c);
                let n = self.select_draw as usize;
                self.draw_cards(n);
            }
            Select::Upgrade => self.hand[index].up = true,
            Select::ToDrawTop => {
                let c = self.discard.remove(index);
                self.draw.push(c);
            }
            Select::None => panic!("no choice pending"),
        }
        self.select = Select::None;
        self.select_draw = 0;
        self.phase = Phase::Combat;
        self.finish_card();
    }

    /// Moves the card that was played to where it goes afterwards.
    fn finish_card(&mut self) {
        if let Some(c) = self.limbo.take() {
            let d = c.def();
            if d.kind == Kind::Power {
                // Powers leave the deck for the rest of the combat.
            } else if d.exhaust[c.u()] {
                self.exhaust_card(c);
            } else {
                self.discard.push(c);
            }
        }
    }

    // ---- the enemies' turn -------------------------------------------------------------------

    fn end_turn(&mut self) {
        for c in std::mem::take(&mut self.hand) {
            if c.def().ethereal {
                self.exhaust_card(c);
            } else {
                self.discard.push(c);
            }
        }
        self.player.block += self.player.powers[pw::METALLICIZE];

        self.enemy_turn = true;
        let n = self.enemies.len();
        for i in 0..n {
            if !self.enemies[i].alive {
                continue;
            }
            let poison = self.enemies[i].c.poison;
            if poison > 0 {
                let lost = self.enemies[i].c.lose_hp(poison);
                self.enemies[i].c.poison -= 1;
                self.after_hp_loss(i, lost);
                if self.enemies[i].c.hp <= 0 {
                    self.kill(i);
                    continue;
                }
            }
            self.enemies[i].c.block = 0;
            let mv = self.enemies[i].intent;
            self.execute(i, mv);
            if self.player.hp <= 0 {
                self.enemy_turn = false;
                self.lose();
                return;
            }
            if mv == Move::Split {
                continue;
            }
            let e = &mut self.enemies[i];
            e.c.block += e.c.powers[pw::METALLICIZE];
            if mv != Move::Incantation {
                e.c.strength += e.c.powers[pw::RITUAL];
            }
            e.prev = Some(mv);
            e.intent = e.next;
            let nx = next_move(e, Some(mv), e.intent, &mut self.rng_combat);
            e.next = nx;
            if mv == Move::Sleep && e.c.powers[pw::ASLEEP] > 0 {
                e.c.powers[pw::ASLEEP] -= 1;
                if e.c.powers[pw::ASLEEP] == 0 {
                    e.c.powers[pw::METALLICIZE] = 0;
                    e.intent = Move::Smash;
                    e.next = Move::Smash;
                }
            }
        }
        self.enemy_turn = false;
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
        for (bit, v) in [(FRESH_VULN, &mut p.vulnerable), (FRESH_WEAK, &mut p.weak), (FRESH_FRAIL, &mut p.frail)] {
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

    fn enemy_attack(&mut self, i: usize, base: i32, hits: i32) {
        for _ in 0..hits {
            let e = &self.enemies[i];
            let d = attack_damage(base, e.c.strength, e.c.weak > 0, self.player.vulnerable > 0);
            self.player.take_damage(d);
            if self.player.hp <= 0 {
                return;
            }
        }
    }

    fn execute(&mut self, i: usize, mv: Move) {
        use Move::*;
        let (_, dmg, hits) = move_info(mv, self.enemies[i].param);
        match mv {
            Chomp | DarkStrike | Bite | Tackle | FungiBite | Stab | Rush | Smash | Beam | Slam | FierceBash
            | Whirlwind | RollAttack => self.enemy_attack(i, dmg, hits),
            Thrash => {
                self.enemy_attack(i, dmg, hits);
                self.enemies[i].c.block += 5;
            }
            Bellow => {
                self.enemies[i].c.strength += 3;
                self.enemies[i].c.block += 6;
            }
            Incantation => self.enemies[i].c.powers[pw::RITUAL] += 3,
            Grow | FungiGrow => self.enemies[i].c.strength += 3,
            SpitWeb => self.debuff_player(FRESH_WEAK, 2),
            CorrosiveSpit | FlameTackle => {
                self.enemy_attack(i, dmg, hits);
                self.add_status_cards(SLIMED, 1);
            }
            Lick => self.debuff_player(FRESH_WEAK, 1),
            FrailLick => self.debuff_player(FRESH_FRAIL, 1),
            Rake => {
                self.enemy_attack(i, dmg, hits);
                self.debuff_player(FRESH_WEAK, 1);
            }
            NobBellow => self.enemies[i].c.powers[pw::ENRAGE] += 2,
            SkullBash => {
                self.enemy_attack(i, dmg, hits);
                self.debuff_player(FRESH_VULN, 2);
            }
            Sleep | Stunned | Preparing => {}
            SiphonSoul => {
                self.player.strength -= 1;
                self.player.dexterity -= 1;
            }
            Bolt => self.add_status_cards(DAZED, 2),
            GoopSpray => self.add_status_cards(SLIMED, 3),
            Split => self.split(i),
            ChargingUp => self.enemies[i].c.block += 9,
            VentSteam => {
                self.debuff_player(FRESH_WEAK, 2);
                self.debuff_player(FRESH_VULN, 2);
            }
            CloseUp => self.enemies[i].c.powers[pw::SHARP_HIDE] = 3,
            TwinSlam => {
                self.enemy_attack(i, dmg, hits);
                let e = &mut self.enemies[i];
                e.c.powers[pw::SHARP_HIDE] = 0;
                e.c.powers[pw::MODE_SHIFT] = e.param;
            }
        }
    }

    /// The slime boss splits into an acid slime and a spike slime with its current HP.
    fn split(&mut self, i: usize) {
        let hp = self.enemies[i].c.hp;
        let strength = self.enemies[i].c.strength + 3;
        let e = &mut self.enemies[i];
        e.alive = false;
        e.c.hp = 0;
        for (k, kind) in [ACID_SLIME, SPIKE_SLIME].into_iter().enumerate() {
            let s = self.spawn(kind, k as i32, hp, strength);
            self.enemies.push(s);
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
        if class == Class::Boss {
            self.phase = Phase::Done;
            self.result = 1;
            self.actions.clear();
            return;
        }
        let heal = if self.ascension >= 4 { POST_FIGHT_HEAL - 2 } else { POST_FIGHT_HEAL };
        self.player.hp = (self.player.hp + heal).min(self.player.max_hp);
        self.roll_offer(class == Class::Elite);
        self.phase = Phase::Reward;
    }

    fn lose(&mut self) {
        self.player.hp = self.player.hp.max(0);
        self.phase = Phase::Done;
        self.result = 0;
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

    pub fn refresh_actions(&mut self) {
        let mut acts = std::mem::take(&mut self.actions);
        acts.clear();
        match self.phase {
            Phase::Combat => {
                acts.push(Action::new(Act::EndTurn, at::END_TURN, 0, [-1, -1]));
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
                    Select::ToDrawTop => (&self.discard, self.discard_offset()),
                    _ => (&self.hand, 0),
                };
                for i in 0..zone.len() {
                    let c = zone[i];
                    if zone[..i].contains(&c) || (self.select == Select::Upgrade && !c.upgradable()) {
                        continue;
                    }
                    acts.push(Action::new(Act::Select { index: i as u8 }, at::SELECT_CARD, 0, [(base + i) as i32, -1]));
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

    /// Damage, block, poison, kills and cost of playing `c` (on enemy `t`), as shown in the frame.
    pub fn preview(&self, c: Card, t: Option<usize>) -> [f32; N_ACTION_FIELDS] {
        let d = c.def();
        let u = c.u();
        let p = &self.player;
        let mut f = [0.0f32; N_ACTION_FIELDS];
        f[af::COST] = c.cost() as f32;
        if d.block[u] > 0 {
            f[af::BLOCK] = block_amount(d.block[u] as i32, p.dexterity, p.frail > 0) as f32;
        }
        let (base, hits) = (d.damage[u] as i32, d.hits[u] as i32);
        let weak = p.weak > 0;
        let kills = |e: &Enemy, per: i32| {
            let (mut block, mut hp) = (e.c.block, e.c.hp);
            for _ in 0..hits {
                let a = per.min(block);
                block -= a;
                hp -= per - a;
            }
            hp <= 0
        };
        if base > 0 {
            if c.id == CLEAVE {
                for e in self.enemies.iter().filter(|e| e.alive) {
                    let per = attack_damage(base, p.strength, weak, e.c.vulnerable > 0);
                    f[af::DAMAGE] += (per * hits) as f32;
                    f[af::KILLS] += kills(e, per) as i32 as f32;
                }
            } else if let Some(t) = t {
                let e = &self.enemies[t];
                let per = attack_damage(base, p.strength, weak, e.c.vulnerable > 0);
                f[af::DAMAGE] = (per * hits) as f32;
                f[af::KILLS] = kills(e, per) as i32 as f32;
            } else {
                f[af::DAMAGE] = (attack_damage(base, p.strength, weak, false) * hits) as f32;
            }
        }
        let magic = d.magic[u] as i32;
        f[af::POISON] = match c.id {
            DEADLY_POISON => magic as f32,
            BOUNCING_FLASK => (magic * hits) as f32,
            CATALYST => t.map_or(0.0, |t| (self.enemies[t].c.poison * (magic - 1)) as f32),
            _ => 0.0,
        };
        f
    }

    /// (damage per hit after modifiers, hits) of an enemy's shown intent; (0, 0) if it does not attack.
    pub fn intent_damage(&self, e: &Enemy) -> (i32, i32) {
        let (_, base, hits) = move_info(e.intent, e.param);
        if hits == 0 {
            return (0, 0);
        }
        (attack_damage(base, e.c.strength, e.c.weak > 0, self.player.vulnerable > 0), hits)
    }

    /// Total damage the shown intents will deal this turn (before block).
    pub fn incoming_damage(&self) -> i32 {
        self.enemies
            .iter()
            .filter(|e| e.alive)
            .map(|e| {
                let (d, h) = self.intent_damage(e);
                d * h
            })
            .sum()
    }

    /// Number of power entities in the frame.
    pub fn n_powers(&self) -> usize {
        let p = self.player.powers.iter().filter(|&&v| v != 0).count();
        p + self.enemies.iter().map(|e| e.c.powers.iter().filter(|&&v| v != 0).count()).sum::<usize>()
    }

    pub fn n_frame_cards(&self) -> usize {
        if self.in_combat() { self.total_combat_cards() } else { self.deck.len() + self.offer.len() }
    }

    /// Checks that the current frame fits the schema's capacities (protocol P7).
    pub fn check_capacity(&self) -> Result<(), String> {
        if self.is_done() {
            return Ok(());
        }
        let checks = [
            ("card", self.n_frame_cards(), CAP_CARDS),
            ("enemy", self.enemies.len(), CAP_ENEMIES),
            ("power", self.n_powers(), CAP_POWERS),
            ("actions", self.actions.len(), MAX_ACTIONS),
        ];
        for (what, n, cap) in checks {
            if n > cap {
                return Err(format!("frame would hold {n} {what} entries, capacity is {cap}"));
            }
        }
        if self.actions.is_empty() {
            return Err("no legal actions in a running game".into());
        }
        Ok(())
    }
}

// ---- enemy AI --------------------------------------------------------------------------------

fn first_move(e: &Enemy, rng: &mut Rng) -> Move {
    use Move::*;
    match e.kind {
        JAW_WORM => Chomp,
        CULTIST => Incantation,
        GREMLIN_NOB => NobBellow,
        LAGAVULIN => Sleep,
        SENTRY => {
            if e.param % 2 == 0 {
                Bolt
            } else {
                Beam
            }
        }
        SLIME_BOSS => GoopSpray,
        GUARDIAN => ChargingUp,
        _ => roll(e, None, None, rng),
    }
}

/// The move that follows `cur` (with `prev` before it).
fn next_move(e: &Enemy, prev: Option<Move>, cur: Move, rng: &mut Rng) -> Move {
    use Move::*;
    match e.kind {
        CULTIST => DarkStrike,
        LAGAVULIN => match cur {
            Sleep => Sleep,
            Smash if prev == Some(Smash) => SiphonSoul,
            _ => Smash,
        },
        SENTRY => {
            if cur == Bolt {
                Beam
            } else {
                Bolt
            }
        }
        SLIME_BOSS => match cur {
            GoopSpray => Preparing,
            Preparing => Slam,
            Split => Split,
            _ => GoopSpray,
        },
        GUARDIAN => match cur {
            ChargingUp => FierceBash,
            FierceBash => VentSteam,
            VentSteam => Whirlwind,
            CloseUp => RollAttack,
            RollAttack => TwinSlam,
            TwinSlam => Whirlwind,
            _ => ChargingUp,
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
        JAW_WORM => [(Chomp, w(last(Chomp), 25)), (Thrash, w(twice(Thrash), 30)), (Bellow, w(last(Bellow), 45))],
        LOUSE => {
            let b = if e.alt { SpitWeb } else { Grow };
            [(Bite, w(twice(Bite), 75)), (b, w(last(b), 25)), (Bite, 0)]
        }
        ACID_SLIME => {
            [(CorrosiveSpit, w(twice(CorrosiveSpit), 30)), (Tackle, w(last(Tackle), 40)), (Lick, w(last(Lick), 30))]
        }
        SPIKE_SLIME => [(FlameTackle, w(twice(FlameTackle), 30)), (FrailLick, w(twice(FrailLick), 70)), (FrailLick, 0)],
        FUNGI_BEAST => [(FungiBite, w(twice(FungiBite), 60)), (FungiGrow, w(last(FungiGrow), 40)), (FungiBite, 0)],
        SLAVER => [(Stab, w(twice(Stab), 60)), (Rake, w(last(Rake), 40)), (Stab, 0)],
        GREMLIN_NOB => [(SkullBash, 33), (Rush, w(twice(Rush), 67)), (Rush, 0)],
        k => panic!("enemy {k} has no random moves"),
    };
    let weights = [opts[0].1, opts[1].1, opts[2].1];
    opts[rng.weighted(&weights)].0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn play_random(seed: u64, asc: u8) -> Game {
        let mut g = Game::new(seed, asc);
        let mut r = Rng::new(seed ^ 0xABCD);
        while !g.is_done() {
            g.check_capacity().unwrap();
            let n = g.actions.len() as u32;
            g.apply(r.below(n) as usize);
        }
        g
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
        let mut c = Creature { hp: 10, block: 4, ..Default::default() };
        assert_eq!(c.take_damage(6), 2);
        assert_eq!((c.hp, c.block), (8, 0));
        assert_eq!(c.take_damage(20), 8);
        assert_eq!(c.hp, 0);
    }

    #[test]
    fn new_game_starts_in_combat_with_five_cards() {
        let g = Game::new(1, 0);
        assert_eq!(g.phase, Phase::Combat);
        assert_eq!(g.hand.len(), 5);
        assert_eq!(g.draw.len(), 5);
        assert_eq!(g.energy, 3);
        assert_eq!(g.deck.len(), 10);
        assert_eq!(g.actions[0].act, Act::EndTurn);
        assert!(g.enemies.iter().all(|e| e.alive));
    }

    /// A new game whose first fight is against one enemy of `kind` with no block.
    fn versus(seed: u64, kind: u8) -> Game {
        let mut g = Game::new(seed, 0);
        g.enemies.clear();
        let e = g.spawn(kind, 0, 50, 0);
        g.enemies.push(e);
        g
    }

    #[test]
    fn strike_damages_and_costs_energy() {
        let mut g = versus(3, JAW_WORM);
        g.hand = vec![Card::new(STRIKE)];
        g.refresh_actions();
        let hp0 = g.enemies[0].c.hp;
        let block0 = g.enemies[0].c.block;
        let i = g.actions.iter().position(|a| matches!(a.act, Act::Play { target: 0, .. })).unwrap();
        assert_eq!(g.actions[i].fields[af::DAMAGE], 6.0);
        g.apply(i);
        assert_eq!(g.energy, 2);
        assert_eq!(g.enemies[0].c.hp + g.enemies[0].c.block, hp0 + block0 - 6);
        assert_eq!(g.discard, vec![Card::new(STRIKE)]);
    }

    #[test]
    fn vulnerable_and_end_of_round_decrement() {
        let mut g = versus(5, JAW_WORM);
        g.hand = vec![Card::new(BASH), Card::new(STRIKE)];
        g.refresh_actions();
        let bash = g.actions.iter().position(|a| a.act == Act::Play { hand: 0, target: 0 }).unwrap();
        g.apply(bash);
        assert_eq!(g.enemies[0].c.hp, 42);
        assert_eq!(g.enemies[0].c.vulnerable, 2);
        let strike = g.actions.iter().position(|a| matches!(a.act, Act::Play { target: 0, .. })).unwrap();
        assert_eq!(g.actions[strike].fields[af::DAMAGE], 9.0);
        g.apply(0); // end turn
        assert_eq!(g.enemies[0].c.vulnerable, 1);
    }

    #[test]
    fn select_choice_from_burning_pact() {
        let mut g = Game::new(9, 0);
        g.hand = vec![Card::new(BURNING_PACT), Card::new(WOUND), Card::new(DEFEND)];
        g.refresh_actions();
        let i = g.actions.iter().position(|a| a.act == Act::Play { hand: 0, target: -1 }).unwrap();
        g.apply(i);
        assert_eq!(g.phase, Phase::Select);
        assert_eq!(g.select, Select::Exhaust);
        assert_eq!(g.limbo, Some(Card::new(BURNING_PACT)));
        assert_eq!(g.actions.len(), 2);
        g.apply(0); // exhaust the wound
        assert_eq!(g.phase, Phase::Combat);
        assert_eq!(g.exhaust, vec![Card::new(WOUND)]);
        assert_eq!(g.discard, vec![Card::new(BURNING_PACT)]);
        assert_eq!(g.hand.len(), 3); // defend + 2 drawn
    }

    #[test]
    fn lagavulin_wakes_when_hurt() {
        let mut g = versus(11, LAGAVULIN);
        g.hand = vec![Card::new(BLUDGEON)];
        g.energy = 3;
        g.refresh_actions();
        assert_eq!(g.enemies[0].intent, Move::Sleep);
        g.apply(1);
        assert_eq!(g.enemies[0].intent, Move::Stunned);
        assert_eq!(g.enemies[0].c.powers[pw::ASLEEP], 0);
    }

    #[test]
    fn slime_boss_splits() {
        let mut g = versus(13, SLIME_BOSS);
        g.enemies[0].c.max_hp = 140;
        g.enemies[0].c.hp = 75;
        g.hand = vec![Card::new(BLUDGEON)];
        g.energy = 3;
        g.refresh_actions();
        g.apply(1);
        assert_eq!(g.enemies[0].intent, Move::Split);
        g.apply(0); // end turn: it splits
        assert_eq!(g.enemies.len(), 2);
        assert_eq!(g.enemies[0].kind, ACID_SLIME);
        assert_eq!(g.enemies[0].c.hp, 43);
        assert_eq!(g.enemies[1].c.max_hp, 43);
    }

    #[test]
    fn random_games_finish_and_fit_the_schema() {
        let mut wins = 0;
        let mut decisions = 0;
        for seed in 0..300 {
            let g = play_random(seed, (seed % 6) as u8);
            assert!(g.result == 0 || g.result == 1);
            assert!(g.error.is_none());
            wins += (g.result == 1) as u32;
            decisions += g.decisions;
        }
        assert!(wins < 30, "random play wins too often: {wins}/300");
        assert!(decisions > 300 * 10);
    }

    #[test]
    fn clone_is_a_snapshot() {
        let mut g = Game::new(21, 2);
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
