//! Static game content: cards, powers, enemies and their moves, encounters, and the name lists the
//! schema exposes. Rules that use this content live in `game.rs`.

// ---- cards ---------------------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Attack = 0,
    Skill = 1,
    Power = 2,
    Status = 3,
}
pub const KIND_NAMES: [&str; 4] = ["attack", "skill", "power", "status"];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Rarity {
    Starter = 0,
    Common = 1,
    Uncommon = 2,
    Rare = 3,
    Special = 4,
}
pub const RARITY_NAMES: [&str; 5] = ["starter", "common", "uncommon", "rare", "special"];

/// One card. Arrays hold `[base, upgraded]` values. `magic` is the card's other number (vulnerable,
/// weak, poison, strength, cards drawn, ...), as in the text.
pub struct CardDef {
    pub name: &'static str,
    pub kind: Kind,
    pub rarity: Rarity,
    pub cost: [i8; 2], // -1 = unplayable
    pub damage: [i16; 2],
    pub hits: [i8; 2],
    pub block: [i16; 2],
    pub magic: [i16; 2],
    pub exhaust: [bool; 2],
    pub ethereal: bool,
    pub target: bool, // needs an enemy target
    pub text: &'static str,
}

const fn card(name: &'static str, kind: Kind, rarity: Rarity, cost: [i8; 2], text: &'static str) -> CardDef {
    CardDef {
        name,
        kind,
        rarity,
        cost,
        damage: [0, 0],
        hits: [0, 0],
        block: [0, 0],
        magic: [0, 0],
        exhaust: [false, false],
        ethereal: false,
        target: false,
        text,
    }
}

pub mod cid {
    pub const STRIKE: u8 = 0;
    pub const DEFEND: u8 = 1;
    pub const BASH: u8 = 2;
    pub const WOUND: u8 = 3;
    pub const SLIMED: u8 = 4;
    pub const DAZED: u8 = 5;
    pub const CLEAVE: u8 = 6;
    pub const IRON_WAVE: u8 = 7;
    pub const POMMEL_STRIKE: u8 = 8;
    pub const SHRUG_IT_OFF: u8 = 9;
    pub const TWIN_STRIKE: u8 = 10;
    pub const CLOTHESLINE: u8 = 11;
    pub const HEADBUTT: u8 = 12;
    pub const SWORD_BOOMERANG: u8 = 13;
    pub const DEADLY_POISON: u8 = 14;
    pub const NEUTRALIZE: u8 = 15;
    pub const BACKFLIP: u8 = 16;
    pub const INFLAME: u8 = 17;
    pub const METALLICIZE: u8 = 18;
    pub const UPPERCUT: u8 = 19;
    pub const CARNAGE: u8 = 20;
    pub const NOXIOUS_FUMES: u8 = 21;
    pub const BOUNCING_FLASK: u8 = 22;
    pub const CATALYST: u8 = 23;
    pub const BURNING_PACT: u8 = 24;
    pub const ARMAMENTS: u8 = 25;
    pub const DISARM: u8 = 26;
    pub const SEEING_RED: u8 = 27;
    pub const FEEL_NO_PAIN: u8 = 28;
    pub const DEMON_FORM: u8 = 29;
    pub const IMPERVIOUS: u8 = 30;
    pub const LIMIT_BREAK: u8 = 31;
    pub const OFFERING: u8 = 32;
    pub const BLUDGEON: u8 = 33;
    pub const BARRICADE: u8 = 34;
}
pub const N_CARDS: usize = 35;

use Kind::*;
use Rarity::*;

pub static CARDS: [CardDef; N_CARDS] = [
    CardDef {
        damage: [6, 9],
        hits: [1, 1],
        target: true,
        ..card("strike", Attack, Starter, [1, 1], "Deal 6 (9) damage.")
    },
    CardDef { block: [5, 8], ..card("defend", Skill, Starter, [1, 1], "Gain 5 (8) block.") },
    CardDef {
        damage: [8, 10],
        hits: [1, 1],
        magic: [2, 3],
        target: true,
        ..card("bash", Attack, Starter, [2, 2], "Deal 8 (10) damage. Apply 2 (3) vulnerable.")
    },
    card("wound", Status, Special, [-1, -1], "Unplayable."),
    CardDef { exhaust: [true, true], ..card("slimed", Status, Special, [1, 1], "Exhaust.") },
    CardDef { ethereal: true, ..card("dazed", Status, Special, [-1, -1], "Unplayable. Ethereal.") },
    CardDef {
        damage: [8, 11],
        hits: [1, 1],
        ..card("cleave", Attack, Common, [1, 1], "Deal 8 (11) damage to all enemies.")
    },
    CardDef {
        damage: [5, 7],
        hits: [1, 1],
        block: [5, 7],
        target: true,
        ..card("iron_wave", Attack, Common, [1, 1], "Gain 5 (7) block. Deal 5 (7) damage.")
    },
    CardDef {
        damage: [9, 10],
        hits: [1, 1],
        magic: [1, 2],
        target: true,
        ..card("pommel_strike", Attack, Common, [1, 1], "Deal 9 (10) damage. Draw 1 (2) cards.")
    },
    CardDef {
        block: [8, 11],
        magic: [1, 1],
        ..card("shrug_it_off", Skill, Common, [1, 1], "Gain 8 (11) block. Draw 1 card.")
    },
    CardDef {
        damage: [5, 7],
        hits: [2, 2],
        target: true,
        ..card("twin_strike", Attack, Common, [1, 1], "Deal 5 (7) damage twice.")
    },
    CardDef {
        damage: [12, 14],
        hits: [1, 1],
        magic: [2, 3],
        target: true,
        ..card("clothesline", Attack, Common, [2, 2], "Deal 12 (14) damage. Apply 2 (3) weak.")
    },
    CardDef {
        damage: [9, 12],
        hits: [1, 1],
        target: true,
        ..card(
            "headbutt",
            Attack,
            Common,
            [1, 1],
            "Deal 9 (12) damage. Put a card from your discard pile on top of your draw pile.",
        )
    },
    CardDef {
        damage: [3, 3],
        hits: [3, 4],
        ..card("sword_boomerang", Attack, Common, [1, 1], "Deal 3 damage to a random enemy 3 (4) times.")
    },
    CardDef { magic: [5, 7], target: true, ..card("deadly_poison", Skill, Common, [1, 1], "Apply 5 (7) poison.") },
    CardDef {
        damage: [3, 4],
        hits: [1, 1],
        magic: [1, 2],
        target: true,
        ..card("neutralize", Attack, Common, [0, 0], "Deal 3 (4) damage. Apply 1 (2) weak.")
    },
    CardDef {
        block: [5, 8],
        magic: [2, 2],
        ..card("backflip", Skill, Common, [1, 1], "Gain 5 (8) block. Draw 2 cards.")
    },
    CardDef { magic: [2, 3], ..card("inflame", Power, Uncommon, [1, 1], "Gain 2 (3) strength.") },
    CardDef {
        magic: [3, 4],
        ..card("metallicize", Power, Uncommon, [1, 1], "At the end of your turn, gain 3 (4) block.")
    },
    CardDef {
        damage: [13, 13],
        hits: [1, 1],
        magic: [1, 2],
        target: true,
        ..card("uppercut", Attack, Uncommon, [2, 2], "Deal 13 damage. Apply 1 (2) weak and 1 (2) vulnerable.")
    },
    CardDef {
        damage: [20, 28],
        hits: [1, 1],
        ethereal: true,
        target: true,
        ..card("carnage", Attack, Uncommon, [2, 2], "Ethereal. Deal 20 (28) damage.")
    },
    CardDef {
        magic: [2, 3],
        ..card(
            "noxious_fumes",
            Power,
            Uncommon,
            [1, 1],
            "At the start of your turn, apply 2 (3) poison to all enemies.",
        )
    },
    CardDef {
        magic: [3, 3],
        hits: [3, 4],
        ..card("bouncing_flask", Skill, Uncommon, [2, 2], "Apply 3 poison to a random enemy 3 (4) times.")
    },
    CardDef {
        magic: [2, 3],
        exhaust: [true, true],
        target: true,
        ..card("catalyst", Skill, Uncommon, [1, 1], "Double (triple) an enemy's poison. Exhaust.")
    },
    CardDef {
        magic: [2, 3],
        ..card("burning_pact", Skill, Uncommon, [1, 1], "Exhaust 1 card in your hand. Draw 2 (3) cards.")
    },
    CardDef {
        block: [5, 5],
        ..card(
            "armaments",
            Skill,
            Uncommon,
            [1, 1],
            "Gain 5 block. Upgrade a card (all cards) in your hand for the rest of combat.",
        )
    },
    CardDef {
        magic: [2, 3],
        exhaust: [true, true],
        target: true,
        ..card("disarm", Skill, Uncommon, [1, 1], "Enemy loses 2 (3) strength. Exhaust.")
    },
    CardDef {
        magic: [2, 2],
        exhaust: [true, true],
        ..card("seeing_red", Skill, Uncommon, [1, 0], "Gain 2 energy. Exhaust.")
    },
    CardDef {
        magic: [3, 4],
        ..card("feel_no_pain", Power, Uncommon, [1, 1], "Whenever a card is exhausted, gain 3 (4) block.")
    },
    CardDef {
        magic: [2, 3],
        ..card("demon_form", Power, Rare, [3, 3], "At the start of your turn, gain 2 (3) strength.")
    },
    CardDef {
        block: [30, 40],
        exhaust: [true, true],
        ..card("impervious", Skill, Rare, [2, 2], "Gain 30 (40) block. Exhaust.")
    },
    CardDef {
        exhaust: [true, false],
        ..card("limit_break", Skill, Rare, [1, 1], "Double your strength. Exhaust (not when upgraded).")
    },
    CardDef {
        magic: [3, 5],
        exhaust: [true, true],
        ..card("offering", Skill, Rare, [0, 0], "Lose 6 HP. Gain 2 energy. Draw 3 (5) cards. Exhaust.")
    },
    CardDef {
        damage: [32, 42],
        hits: [1, 1],
        target: true,
        ..card("bludgeon", Attack, Rare, [3, 3], "Deal 32 (42) damage.")
    },
    card("barricade", Power, Rare, [3, 2], "Block is not removed at the start of your turn."),
];

/// Cards that can be offered as rewards, by rarity.
pub fn reward_pool(r: Rarity) -> impl Iterator<Item = u8> {
    (0..N_CARDS as u8).filter(move |&c| CARDS[c as usize].rarity == r)
}

// ---- powers --------------------------------------------------------------------------------------

/// Powers are less common effects, sent as `power` entities that point at their owner. The common
/// statuses (strength, dexterity, vulnerable, weak, frail, poison) are fields on the creature instead.
pub mod pw {
    pub const RITUAL: usize = 0;
    pub const CURL_UP: usize = 1;
    pub const ENRAGE: usize = 2;
    pub const SPORE_CLOUD: usize = 3;
    pub const ARTIFACT: usize = 4;
    pub const METALLICIZE: usize = 5;
    pub const ASLEEP: usize = 6;
    pub const SHARP_HIDE: usize = 7;
    pub const MODE_SHIFT: usize = 8;
    pub const SPLIT: usize = 9;
    pub const NOXIOUS_FUMES: usize = 10;
    pub const DEMON_FORM: usize = 11;
    pub const FEEL_NO_PAIN: usize = 12;
    pub const BARRICADE: usize = 13;
}
pub const N_POWERS: usize = 14;
pub const POWER_NAMES: [&str; N_POWERS] = [
    "ritual",
    "curl_up",
    "enrage",
    "spore_cloud",
    "artifact",
    "metallicize",
    "asleep",
    "sharp_hide",
    "mode_shift",
    "split",
    "noxious_fumes",
    "demon_form",
    "feel_no_pain",
    "barricade",
];
pub const POWER_TEXT: [&str; N_POWERS] = [
    "gains N strength at the end of each of its turns",
    "the first time it loses HP to an attack, gains N block",
    "whenever you play a skill, gains N strength",
    "on death, applies N vulnerable to you",
    "negates the next N debuffs",
    "at the end of its turn, gains N block",
    "asleep for N more turns; wakes up early when it loses HP",
    "whenever you play an attack, you take N damage",
    "after losing N more HP, it shifts into defensive mode",
    "splits into two slimes when at half HP or below",
    "at the start of your turn, apply N poison to all enemies",
    "at the start of your turn, gain N strength",
    "whenever a card is exhausted, gain N block",
    "block is not removed at the start of your turn",
];

// ---- enemies -------------------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Class {
    Normal,
    Elite,
    Boss,
}

pub struct EnemyDef {
    pub name: &'static str,
    pub hp: (i32, i32),
    pub class: Class,
}

pub mod eid {
    pub const JAW_WORM: u8 = 0;
    pub const CULTIST: u8 = 1;
    pub const LOUSE: u8 = 2;
    pub const ACID_SLIME: u8 = 3;
    pub const SPIKE_SLIME: u8 = 4;
    pub const FUNGI_BEAST: u8 = 5;
    pub const SLAVER: u8 = 6;
    pub const GREMLIN_NOB: u8 = 7;
    pub const LAGAVULIN: u8 = 8;
    pub const SENTRY: u8 = 9;
    pub const SLIME_BOSS: u8 = 10;
    pub const GUARDIAN: u8 = 11;
}
pub const N_ENEMIES: usize = 12;
pub static ENEMIES: [EnemyDef; N_ENEMIES] = [
    EnemyDef { name: "jaw_worm", hp: (40, 44), class: Class::Normal },
    EnemyDef { name: "cultist", hp: (48, 54), class: Class::Normal },
    EnemyDef { name: "louse", hp: (10, 15), class: Class::Normal },
    EnemyDef { name: "acid_slime", hp: (28, 32), class: Class::Normal },
    EnemyDef { name: "spike_slime", hp: (28, 32), class: Class::Normal },
    EnemyDef { name: "fungi_beast", hp: (22, 28), class: Class::Normal },
    EnemyDef { name: "slaver", hp: (46, 50), class: Class::Normal },
    EnemyDef { name: "gremlin_nob", hp: (82, 86), class: Class::Elite },
    EnemyDef { name: "lagavulin", hp: (100, 104), class: Class::Elite },
    EnemyDef { name: "sentry", hp: (34, 38), class: Class::Elite },
    EnemyDef { name: "slime_boss", hp: (150, 150), class: Class::Boss },
    EnemyDef { name: "guardian", hp: (140, 140), class: Class::Boss },
];

/// What the player sees of an enemy's next move.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Intent {
    Attack = 0,
    AttackBlock = 1,
    AttackDebuff = 2,
    Block = 3,
    Buff = 4,
    Debuff = 5,
    BlockBuff = 6,
    Sleep = 7,
    Stunned = 8,
    Split = 9,
    Unknown = 10,
}
pub const INTENT_NAMES: [&str; 11] = [
    "attack",
    "attack_block",
    "attack_debuff",
    "block",
    "buff",
    "debuff",
    "block_buff",
    "sleep",
    "stunned",
    "split",
    "unknown",
];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Move {
    // jaw worm
    Chomp,
    Thrash,
    Bellow,
    // cultist
    Incantation,
    DarkStrike,
    // louse (red lice grow, green lice spit webs)
    Bite,
    Grow,
    SpitWeb,
    // acid slime
    CorrosiveSpit,
    Tackle,
    Lick,
    // spike slime
    FlameTackle,
    FrailLick,
    // fungi beast
    FungiBite,
    FungiGrow,
    // slaver
    Stab,
    Rake,
    // gremlin nob
    NobBellow,
    Rush,
    SkullBash,
    // lagavulin
    Sleep,
    Stunned,
    Smash,
    SiphonSoul,
    // sentry
    Bolt,
    Beam,
    // slime boss
    GoopSpray,
    Preparing,
    Slam,
    Split,
    // guardian
    ChargingUp,
    FierceBash,
    VentSteam,
    Whirlwind,
    CloseUp,
    RollAttack,
    TwinSlam,
}

/// (intent shown, base damage per hit, hits). `param` is the enemy's rolled parameter (louse bite).
pub fn move_info(m: Move, param: i32) -> (Intent, i32, i32) {
    use Intent as I;
    use Move::*;
    match m {
        Chomp => (I::Attack, 11, 1),
        Thrash => (I::AttackBlock, 7, 1),
        Bellow => (I::BlockBuff, 0, 0),
        Incantation => (I::Buff, 0, 0),
        DarkStrike => (I::Attack, 6, 1),
        Bite => (I::Attack, param, 1),
        Grow => (I::Buff, 0, 0),
        SpitWeb => (I::Debuff, 0, 0),
        CorrosiveSpit => (I::AttackDebuff, 7, 1),
        Tackle => (I::Attack, 10, 1),
        Lick => (I::Debuff, 0, 0),
        FlameTackle => (I::AttackDebuff, 8, 1),
        FrailLick => (I::Debuff, 0, 0),
        FungiBite => (I::Attack, 6, 1),
        FungiGrow => (I::Buff, 0, 0),
        Stab => (I::Attack, 12, 1),
        Rake => (I::AttackDebuff, 7, 1),
        NobBellow => (I::Buff, 0, 0),
        Rush => (I::Attack, 14, 1),
        SkullBash => (I::AttackDebuff, 6, 1),
        Sleep => (I::Sleep, 0, 0),
        Stunned => (I::Stunned, 0, 0),
        Smash => (I::Attack, 18, 1),
        SiphonSoul => (I::Debuff, 0, 0),
        Bolt => (I::Debuff, 0, 0),
        Beam => (I::Attack, 9, 1),
        GoopSpray => (I::Debuff, 0, 0),
        Preparing => (I::Unknown, 0, 0),
        Slam => (I::Attack, 38, 1),
        Split => (I::Split, 0, 0),
        ChargingUp => (I::Block, 0, 0),
        FierceBash => (I::Attack, 26, 1),
        VentSteam => (I::Debuff, 0, 0),
        Whirlwind => (I::Attack, 5, 4),
        CloseUp => (I::Buff, 0, 0),
        RollAttack => (I::Attack, 9, 1),
        TwinSlam => (I::Attack, 8, 2),
    }
}

// ---- encounters and the map ----------------------------------------------------------------------

use eid::*;

/// Floors 0 and 1.
pub static EASY: [&[u8]; 4] = [&[JAW_WORM], &[CULTIST], &[LOUSE, LOUSE], &[ACID_SLIME, LOUSE]];
/// Later normal fights.
pub static HARD: [&[u8]; 6] = [
    &[FUNGI_BEAST, FUNGI_BEAST],
    &[SLAVER],
    &[LOUSE, LOUSE, LOUSE],
    &[ACID_SLIME, SPIKE_SLIME],
    &[CULTIST, LOUSE],
    &[JAW_WORM, FUNGI_BEAST],
];
pub static ELITES: [&[u8]; 3] = [&[GREMLIN_NOB], &[LAGAVULIN], &[SENTRY, SENTRY, SENTRY]];
pub static BOSSES: [u8; 2] = [SLIME_BOSS, GUARDIAN];

pub const PATH_NAMES: [&str; 2] = ["normal", "elite"];
pub const ZONE_NAMES: [&str; 7] = ["hand", "draw", "discard", "exhaust", "limbo", "deck", "offer"];
pub const PHASE_NAMES: [&str; 5] = ["combat", "select", "reward", "path", "rest"];
pub const SELECT_NAMES: [&str; 4] = ["none", "exhaust", "upgrade", "to_draw_top"];
pub const NODE_NAMES: [&str; 4] = ["fight", "path", "rest", "boss"];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tables_are_consistent() {
        let mut names: Vec<&str> = CARDS.iter().map(|c| c.name).collect();
        names.sort();
        names.dedup();
        assert_eq!(names.len(), N_CARDS);
        assert_eq!(CARDS[cid::BARRICADE as usize].name, "barricade");
        assert_eq!(CARDS[cid::OFFERING as usize].name, "offering");
        assert_eq!(ENEMIES[GUARDIAN as usize].name, "guardian");
        for c in &CARDS {
            if c.damage[0] > 0 {
                assert!(c.hits[0] > 0, "{}", c.name);
            }
        }
        assert!(reward_pool(Rarity::Common).count() >= 6);
        assert!(reward_pool(Rarity::Rare).count() >= 3);
    }
}
