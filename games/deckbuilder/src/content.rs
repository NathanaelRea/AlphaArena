//! Static game content: cards, powers, enemies and their moves, encounters, and the name lists the
//! schema exposes. Rules that use this content live in `game.rs`.
//!
//! The setting is original: a warden with a hook and a lantern crossing the Hollowmere, a drowned
//! marsh of bog creatures, hedge witches and old clockwork. Every card, enemy and gimmick here is
//! made for this game.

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
    /// Exhausted if still in hand at the end of the turn.
    pub fleeting: bool,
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
        fleeting: false,
        target: false,
        text,
    }
}

pub mod cid {
    pub const SLASH: u8 = 0;
    pub const GUARD: u8 = 1;
    pub const HOOK: u8 = 2;
    pub const BRUISE: u8 = 3;
    pub const MUCK: u8 = 4;
    pub const HAZE: u8 = 5;
    pub const SWEEP: u8 = 6;
    pub const FLURRY: u8 = 7;
    pub const RIPOSTE: u8 = 8;
    pub const PARRY: u8 = 9;
    pub const MAUL: u8 = 10;
    pub const TOXIN_DART: u8 = 11;
    pub const SIDESTEP: u8 = 12;
    pub const RUMMAGE: u8 = 13;
    pub const FLARE: u8 = 14;
    pub const BRACE: u8 = 15;
    pub const PIN: u8 = 16;
    pub const EMBER_WARD: u8 = 17;
    pub const SHARPEN: u8 = 18;
    pub const STONEHIDE: u8 = 19;
    pub const FESTER: u8 = 20;
    pub const RUPTURE: u8 = 21;
    pub const MIASMA: u8 = 22;
    pub const STOCKPILE: u8 = 23;
    pub const CULL: u8 = 24;
    pub const RECALL: u8 = 25;
    pub const BRAND: u8 = 26;
    pub const LUNGE: u8 = 27;
    pub const OVERDRIVE: u8 = 28;
    pub const REAP: u8 = 29;
    pub const SPIKED_SHELL: u8 = 30;
    pub const BLIGHT: u8 = 31;
    pub const SUNDER: u8 = 32;
    pub const LAST_STAND: u8 = 33;
}
pub const N_CARDS: usize = 34;

use Kind::*;
use Rarity::*;

pub static CARDS: [CardDef; N_CARDS] = [
    // starter
    CardDef {
        damage: [6, 9],
        hits: [1, 1],
        target: true,
        ..card("slash", Attack, Starter, [1, 1], "Deal 6 (9) damage.")
    },
    CardDef { block: [5, 8], ..card("guard", Skill, Starter, [1, 1], "Gain 5 (8) block.") },
    CardDef {
        damage: [4, 6],
        hits: [1, 1],
        magic: [2, 3],
        target: true,
        ..card("hook", Attack, Starter, [1, 1], "Deal 4 (6) damage. Apply 2 (3) vulnerable.")
    },
    // junk that enemies and ascension add
    card("bruise", Status, Special, [-1, -1], "Unplayable."),
    CardDef { block: [2, 2], exhaust: [true, true], ..card("muck", Status, Special, [1, 1], "Gain 2 block. Exhaust.") },
    CardDef {
        magic: [2, 2],
        fleeting: true,
        ..card(
            "haze",
            Status,
            Special,
            [-1, -1],
            "Unplayable. Fleeting. While it is in your hand, your attacks deal 2 less damage per hit.",
        )
    },
    // common
    CardDef {
        damage: [6, 9],
        hits: [1, 1],
        ..card("sweep", Attack, Common, [1, 1], "Deal 6 (9) damage to all enemies.")
    },
    CardDef {
        damage: [3, 4],
        hits: [3, 3],
        target: true,
        ..card("flurry", Attack, Common, [1, 1], "Deal 3 (4) damage 3 times.")
    },
    CardDef {
        damage: [6, 8],
        hits: [1, 1],
        target: true,
        ..card("riposte", Attack, Common, [1, 1], "Deal 6 (8) damage, twice if the target intends to attack.")
    },
    CardDef {
        block: [6, 9],
        magic: [1, 2],
        target: true,
        ..card("parry", Skill, Common, [1, 1], "Gain 6 (9) block. If the target intends to attack, apply 1 (2) weak.")
    },
    CardDef {
        damage: [14, 19],
        hits: [1, 1],
        magic: [1, 1],
        target: true,
        ..card("maul", Attack, Common, [2, 2], "Deal 14 (19) damage. If this kills, gain 1 energy.")
    },
    CardDef {
        damage: [3, 4],
        hits: [1, 1],
        magic: [3, 5],
        target: true,
        ..card("toxin_dart", Attack, Common, [1, 1], "Deal 3 (4) damage. Apply 3 (5) poison.")
    },
    CardDef {
        block: [3, 5],
        magic: [1, 1],
        exhaust: [cfg!(feature = "exhaust-sidestep"); 2],
        ..card(
            "sidestep",
            Skill,
            Common,
            [0, 0],
            if cfg!(feature = "exhaust-sidestep") {
                "Gain 3 (5) block. Draw 1 card. Exhaust."
            } else {
                "Gain 3 (5) block. Draw 1 card."
            },
        )
    },
    CardDef { magic: [2, 3], ..card("rummage", Skill, Common, [1, 1], "Draw 2 (3) cards, then discard a card.") },
    CardDef {
        magic: [1, 2],
        exhaust: [true, true],
        ..card("flare", Skill, Common, [0, 0], "Apply 1 (2) weak to all enemies. Exhaust.")
    },
    CardDef {
        block: [5, 7],
        magic: [5, 7],
        ..card("brace", Skill, Common, [1, 1], "Gain 5 (7) block now and 5 (7) at the start of your next turn.")
    },
    CardDef {
        damage: [4, 6],
        hits: [1, 1],
        magic: [6, 9],
        target: true,
        ..card("pin", Attack, Common, [1, 1], "Deal 4 (6) damage. The next attack hit on the target deals 6 (9) more.")
    },
    // uncommon
    CardDef {
        magic: [3, 4],
        ..card("ember_ward", Power, Uncommon, [1, 1], "At the end of your turn, deal 3 (4) damage to all enemies.")
    },
    CardDef {
        magic: [1, 2],
        ..card(
            "sharpen",
            Power,
            Uncommon,
            [1, 1],
            "Gain 1 (2) strength. At the end of each turn in which you played 3 or more attacks, gain 1 strength.",
        )
    },
    CardDef {
        magic: [2, 3],
        ..card("stonehide", Power, Uncommon, [1, 1], "Whenever you play a skill, gain 2 (3) block.")
    },
    CardDef {
        magic: [2, 3],
        ..card("fester", Power, Uncommon, [1, 1], "At the start of your turn, each poisoned enemy gains 2 (3) poison.")
    },
    CardDef {
        damage: [3, 6],
        hits: [1, 1],
        target: true,
        ..card(
            "rupture",
            Attack,
            Uncommon,
            [1, 1],
            "Deal damage equal to the target's poison plus 3 (6). The target loses half its poison.",
        )
    },
    CardDef { magic: [3, 4], ..card("miasma", Skill, Uncommon, [1, 1], "Apply 3 (4) poison to all enemies.") },
    CardDef {
        magic: [2, 2],
        exhaust: [true, true],
        ..card("stockpile", Skill, Uncommon, [1, 0], "At the start of your next turn, gain 2 energy. Exhaust.")
    },
    CardDef {
        block: [4, 5],
        magic: [3, 4],
        ..card(
            "cull",
            Skill,
            Uncommon,
            [0, 0],
            "Exhaust a card in your hand. Gain 4 (5) block, plus 3 (4) for each energy it costs.",
        )
    },
    CardDef {
        exhaust: [false, cfg!(feature = "exhaust-recall")],
        ..card(
            "recall",
            Skill,
            Uncommon,
            [1, 0],
            if cfg!(feature = "exhaust-recall") {
                "Put a card from your discard pile into your hand. Upgraded: costs 0 and exhausts."
            } else {
                "Put a card from your discard pile into your hand."
            },
        )
    },
    CardDef {
        damage: [9, 12],
        hits: [1, 1],
        magic: [2, 3],
        target: true,
        ..card(
            "brand",
            Attack,
            Uncommon,
            [2, 2],
            "Deal 9 (12) damage. Apply 2 (3) vulnerable. If the target intends to attack, also apply 2 weak.",
        )
    },
    CardDef {
        damage: [4, 6],
        hits: [1, 1],
        magic: [1, 1],
        target: true,
        ..card("lunge", Attack, Uncommon, [0, 0], "Deal 4 (6) damage. Draw 1 card.")
    },
    // rare
    CardDef {
        magic: [1, 1],
        ..card(
            "overdrive",
            Power,
            Rare,
            [1, 0],
            "At the start of your turn, gain 1 energy. You draw 1 card fewer each turn.",
        )
    },
    CardDef {
        damage: [12, 16],
        hits: [1, 1],
        target: true,
        ..card("reap", Attack, Rare, [2, 2], "Deal 12 (16) damage, three times as much to an enemy at or below 30% HP.")
    },
    CardDef {
        magic: [6, 8],
        ..card(
            "spiked_shell",
            Power,
            Rare,
            [2, 1],
            "Whenever your block absorbs a whole enemy attack hit, the attacker takes 6 (8) damage.",
        )
    },
    card("blight", Power, Rare, [2, 1], "Poison on enemies no longer decreases."),
    CardDef {
        damage: [12, 16],
        hits: [1, 1],
        target: true,
        ..card("sunder", Attack, Rare, [2, 2], "Remove the target's block, then deal 12 (16) damage.")
    },
    CardDef {
        magic: [20, 30],
        exhaust: [true, true],
        ..card(
            "last_stand",
            Skill,
            Rare,
            [1, 1],
            "Gain block equal to twice the HP you are missing, at most 20 (30). Exhaust.",
        )
    },
];

/// Cards that can be offered as rewards, by rarity.
pub fn reward_pool(r: Rarity) -> impl Iterator<Item = u8> {
    (0..N_CARDS as u8).filter(move |&c| CARDS[c as usize].rarity == r)
}

// ---- powers --------------------------------------------------------------------------------------

/// Powers are less common effects, sent as `power` entities that point at their owner. The common
/// statuses (strength, dexterity, vulnerable, weak, brittle, poison) are fields on the creature.
pub mod pw {
    // enemies
    pub const PINNED: usize = 0;
    pub const BLOAT: usize = 1;
    pub const SWARM: usize = 2;
    pub const REGROW: usize = 3;
    pub const DRAIN: usize = 4;
    pub const RUNE_SHIELD: usize = 5;
    pub const LINK: usize = 6;
    pub const BROOD: usize = 7;
    pub const HEAT: usize = 8;
    pub const EXPOSED: usize = 9;
    // the player
    pub const EMBER_WARD: usize = 10;
    pub const SHARPEN: usize = 11;
    pub const STONEHIDE: usize = 12;
    pub const FESTER: usize = 13;
    pub const OVERDRIVE: usize = 14;
    pub const SPIKED_SHELL: usize = 15;
    pub const BLIGHT: usize = 16;
    pub const BRACED: usize = 17;
    pub const STOCKPILE: usize = 18;
}
pub const N_POWERS: usize = 19;
pub const POWER_NAMES: [&str; N_POWERS] = [
    "pinned",
    "bloat",
    "swarm",
    "regrow",
    "drain",
    "rune_shield",
    "link",
    "brood",
    "heat",
    "exposed",
    "ember_ward",
    "sharpen",
    "stonehide",
    "fester",
    "overdrive",
    "spiked_shell",
    "blight",
    "braced",
    "stockpile",
];
pub const POWER_TEXT: [&str; N_POWERS] = [
    "the next attack hit on it deals N more damage",
    "when it dies it bursts, dealing N damage to you; grows by 1 at the end of each of its turns",
    "its bites deal N more damage for each other living gnat",
    "at the end of its turn, heals N if it lost no HP since its previous turn",
    "heals the HP its attacks take from you",
    "the first attack hit it takes this turn deals no damage",
    "when another wisp dies, heals 8 and gains 2 strength",
    "her attacks deal N more damage for each living hatchling",
    "its attacks deal 3 more damage per heat; vents (and resets) after its third move",
    "takes double attack damage until its next move",
    "at the end of your turn, deal N damage to all enemies",
    "at the end of a turn with 3 or more attacks played, gain N strength",
    "whenever you play a skill, gain N block",
    "at the start of your turn, each poisoned enemy gains N poison",
    "at the start of your turn gain N energy; draw N cards fewer",
    "whenever your block absorbs a whole enemy attack hit, the attacker takes N damage",
    "poison on enemies no longer decreases",
    "at the start of your next turn, gain N block",
    "at the start of your next turn, gain N energy",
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
    pub const BOG_LURKER: u8 = 0;
    pub const DRUMMER: u8 = 1;
    pub const GNAT: u8 = 2;
    pub const MIRE_TOAD: u8 = 3;
    pub const SMOG_CRAWLER: u8 = 4;
    pub const THORN_CREEPER: u8 = 5;
    pub const SCRAP_GOLEM: u8 = 6;
    pub const BOG_HAG: u8 = 7;
    pub const STONE_WARDEN: u8 = 8;
    pub const SPARK_WISP: u8 = 9;
    pub const MIRE_MOTHER: u8 = 10;
    pub const IRON_COLOSSUS: u8 = 11;
    pub const HATCHLING: u8 = 12;
}
pub const N_ENEMIES: usize = 13;
pub static ENEMIES: [EnemyDef; N_ENEMIES] = [
    EnemyDef { name: "bog_lurker", hp: (40, 44), class: Class::Normal },
    EnemyDef { name: "drummer", hp: (46, 52), class: Class::Normal },
    EnemyDef { name: "gnat", hp: (11, 15), class: Class::Normal },
    EnemyDef { name: "mire_toad", hp: (24, 28), class: Class::Normal },
    EnemyDef { name: "smog_crawler", hp: (30, 34), class: Class::Normal },
    EnemyDef { name: "thorn_creeper", hp: (24, 28), class: Class::Normal },
    EnemyDef { name: "scrap_golem", hp: (46, 50), class: Class::Normal },
    EnemyDef { name: "bog_hag", hp: (84, 88), class: Class::Elite },
    EnemyDef { name: "stone_warden", hp: (76, 80), class: Class::Elite },
    EnemyDef { name: "spark_wisp", hp: (28, 32), class: Class::Elite },
    EnemyDef { name: "mire_mother", hp: (124, 124), class: Class::Boss },
    EnemyDef { name: "iron_colossus", hp: (160, 160), class: Class::Boss },
    EnemyDef { name: "hatchling", hp: (8, 10), class: Class::Boss },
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
    Heal = 7,
    Summon = 8,
    Vent = 9,
}
pub const INTENT_NAMES: [&str; 10] =
    ["attack", "attack_block", "attack_debuff", "block", "buff", "debuff", "block_buff", "heal", "summon", "vent"];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Move {
    // bog lurker
    Lunge,
    Drag,
    Submerge,
    // drummer
    WarDrum,
    DrumStrike,
    // gnat
    Bite,
    Buzz,
    // mire toad
    Tongue,
    Gulp,
    // smog crawler
    Belch,
    Sear,
    Ooze,
    // thorn creeper
    Lash,
    Entwine,
    // scrap golem
    Grind,
    Smash,
    Patch,
    // bog hag
    Hex,
    Drain,
    Wither,
    // stone warden
    Pound,
    Quake,
    Fortify,
    // spark wisp
    Zap,
    Flicker,
    // mire mother
    Spit,
    Crush,
    Brood,
    // hatchling
    Nip,
    // iron colossus
    Hammer,
    Slam,
    Stoke,
    Vent,
}

/// (intent shown, base damage per hit, hits). `param` is the enemy's rolled parameter (gnat bite).
pub fn move_info(m: Move, param: i32) -> (Intent, i32, i32) {
    use Intent as I;
    use Move::*;
    match m {
        Lunge => (I::Attack, 10, 1),
        Drag => (I::AttackDebuff, 6, 1),
        Submerge => (I::Block, 0, 0),
        WarDrum => (I::Buff, 0, 0),
        DrumStrike => (I::Attack, 7, 1),
        Bite => (I::Attack, param, 1),
        Buzz => (I::Debuff, 0, 0),
        Tongue => (I::AttackDebuff, 6, 1),
        Gulp => (I::BlockBuff, 0, 0),
        Belch => (I::AttackDebuff, 6, 1),
        Sear => (I::Attack, 10, 1),
        Ooze => (I::Debuff, 0, 0),
        Lash => (I::Attack, 6, 1),
        Entwine => (I::Debuff, 0, 0),
        Grind => (I::AttackDebuff, 7, 1),
        Smash => (I::Attack, 13, 1),
        Patch => (I::Heal, 0, 0),
        Hex => (I::Debuff, 0, 0),
        Drain => (I::Attack, 14, 1),
        Wither => (I::AttackDebuff, 9, 1),
        Pound => (I::Attack, 5, 2),
        Quake => (I::AttackDebuff, 11, 1),
        Fortify => (I::Block, 0, 0),
        Zap => (I::Attack, 6, 1),
        Flicker => (I::Block, 0, 0),
        Spit => (I::AttackDebuff, 8, 1),
        Crush => (I::Attack, 16, 1),
        Brood => (I::Summon, 0, 0),
        Nip => (I::Attack, 4, 1),
        Hammer => (I::Attack, 7, 2),
        Slam => (I::AttackBlock, 16, 1),
        Stoke => (I::BlockBuff, 0, 0),
        Vent => (I::Vent, 0, 0),
    }
}

// ---- encounters and the map ----------------------------------------------------------------------

use eid::*;

/// Floors 0 and 1.
pub static EASY: [&[u8]; 4] = [&[BOG_LURKER], &[DRUMMER], &[GNAT, GNAT], &[SMOG_CRAWLER, GNAT]];
/// Later normal fights.
pub static HARD: [&[u8]; 6] = [
    &[THORN_CREEPER, THORN_CREEPER],
    &[SCRAP_GOLEM],
    &[GNAT, GNAT, GNAT],
    &[SMOG_CRAWLER, MIRE_TOAD],
    &[DRUMMER, GNAT],
    &[BOG_LURKER, MIRE_TOAD],
];
pub static ELITES: [&[u8]; 3] = [&[BOG_HAG], &[STONE_WARDEN], &[SPARK_WISP, SPARK_WISP, SPARK_WISP]];
pub static BOSSES: [u8; 2] = [MIRE_MOTHER, IRON_COLOSSUS];

pub const PATH_NAMES: [&str; 2] = ["normal", "elite"];
pub const ZONE_NAMES: [&str; 7] = ["hand", "draw", "discard", "exhaust", "limbo", "deck", "offer"];
pub const PHASE_NAMES: [&str; 5] = ["combat", "select", "reward", "path", "rest"];
pub const SELECT_NAMES: [&str; 4] = ["none", "discard", "exhaust", "recall"];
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
        assert_eq!(CARDS[cid::LAST_STAND as usize].name, "last_stand");
        assert_eq!(CARDS[cid::RECALL as usize].name, "recall");
        assert_eq!(ENEMIES[IRON_COLOSSUS as usize].name, "iron_colossus");
        assert_eq!(ENEMIES[HATCHLING as usize].name, "hatchling");
        for c in &CARDS {
            if c.damage[0] > 0 {
                assert!(c.hits[0] > 0, "{}", c.name);
            }
        }
        assert!(reward_pool(Rarity::Common).count() >= 6);
        assert!(reward_pool(Rarity::Rare).count() >= 3);
    }
}
