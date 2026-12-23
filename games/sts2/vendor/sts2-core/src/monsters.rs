//! Monster system (Phase 4 → STS2-native).
//!
//! This module defines the per-monster discriminant ([`MonsterKind`]),
//! the intent surface ([`Intent`] + [`IntentKindTag`]), and the
//! per-creature intent history ([`IntentHistory`]) that the Phase-5
//! monster DSL uses to drive AI state. The original Phase-4 hand-rolled
//! STS1 stubs (`Cultist` / `JawWorm` / `AcidSlimeS` / `GreenLouse` /
//! `Sentry`) were removed in bead `sts2-rs-v1u5` — they were
//! pre-DSL scaffolding for the Phase 4 milestone, not Python-parity
//! enemies. The Python source-of-truth pin
//! (`sts2-rl-agent@01c094d`) ships only STS2-native enemies
//! (Mawler / Nibbit / Byrdonis / Kin / ...), all of which are wired
//! through the Phase-5 DSL via `sts2-content::monsters::*`.
//!
//! The `MonsterKind::roll_intent` arms below are placeholders for
//! call sites that bypass the AI path (e.g. parity / smoke fixtures
//! that pre-set `intent: None`); the canonical path goes through
//! `MonsterAi::current_move()` and `combat_loop`'s intent-priming step.
//!
//! Mirrors source: `sts2-rl-agent@01c094d:sts2_env/monsters/intents.py`
//! (`Intent` + `IntentType`).

use crate::dotnet_rng::Rng as CombatRng;

// ---------------------------------------------------------------------------
// MonsterId — free-form string identifier for parity export
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct MonsterId(pub &'static str);

impl From<MonsterKind> for MonsterId {
    fn from(kind: MonsterKind) -> Self {
        Self(kind.python_name())
    }
}

// ---------------------------------------------------------------------------
// MonsterKind — discriminant for STS2-native enemies
// ---------------------------------------------------------------------------

/// Kind of monster. STS2-native enemies wired through the Phase-5 DSL.
///
/// `#[non_exhaustive]` so adding a variant later does not break downstream
/// `match MonsterKind { ... }` arms — they fail to compile only when the
/// match is exhaustive, which is the correctness invariant we want.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum MonsterKind {
    /// Nibbit — DSL-driven (BUTT/SLICE/HISS rotation, see
    /// `sts2-content::monsters::act1_weak::create_nibbit_ai`). HP 45.
    /// The hand-rolled `roll_intent` arm is a placeholder
    /// (Attack 12 = BUTT damage) — `combat_loop`'s intent-priming step
    /// reads `creature.ai.current_move().intents.first()` whenever a
    /// `MonsterAi` is attached, so this arm is only exercised by
    /// `MonsterKind`-only call sites that skip the AI path.
    Nibbit,
    // ── Cliext H3 (bead `sts2-rs-yioi`) — STS2 act1_weak ────────────
    // Real STS2 monsters from the Python pin's `monsters/act1_weak.py`.
    // DSL-driven; the placeholder `roll_intent` arms below are only
    // exercised by `MonsterKind`-only call sites. The DSL factories
    // already exist in `sts2-content::monsters::act1_weak`; this enum
    // change adds the spawn-side wiring that was missed by the closed
    // P5 umbrella `sts2-rs-ux2` (see follow-up bead `sts2-rs-78ks` for
    // the remaining ~117 unwired DSL factories across acts 1-4 +
    // shared).
    /// Shrinker Beetle — HP 38-40. Python id `SHRINKER_BEETLE`.
    ShrinkerBeetle,
    /// Fuzzy Wurm Crawler — HP 55-57. Python id `FUZZY_WURM_CRAWLER`.
    FuzzyWurmCrawler,
    /// Leaf Slime (Small) — HP 11-15. Python id `LEAF_SLIME_S`.
    LeafSlimeS,
    /// Twig Slime (Small) — HP 7-11. Python id `TWIG_SLIME_S`.
    TwigSlimeS,
    /// Leaf Slime (Medium) — HP 32-35. Python id `LEAF_SLIME_M`.
    LeafSlimeM,
    /// Twig Slime (Medium) — HP 26-28. Python id `TWIG_SLIME_M`.
    TwigSlimeM,
    // ── Act 1 — normal encounters (beads sts2-rs-h37x / mv7c / ckj8) ──
    // Wired in the umbrella plan at
    // docs/plans/2026-05-14-expose-all-sts2-enemies-all-ironclad-cards-through-sts2-cli-.md.
    // HP values mirror the Python pin `monsters/act1.py` (fixed values
    // or `rng.next_int(lo, hi)` inclusive). All 22 are DSL-driven via
    // `sts2_content::monsters::act1_overgrowth::create_*_ai`; the `roll_intent`
    // arms below are placeholders for `MonsterKind`-only call sites
    // (same pattern as Nibbit + act1_weak monsters).
    /// `CubexConstruct` — HP 65. Python id `CUBEX_CONSTRUCT`.
    CubexConstruct,
    /// Flyconid — HP 47-49. Python id `FLYCONID`.
    Flyconid,
    /// `EyeWithTeeth` — HP 6 (minion). Python id `EYE_WITH_TEETH`.
    EyeWithTeeth,
    /// Fogmog — HP 74. Python id `FOGMOG`.
    Fogmog,
    Inklet,
    /// Mawler — HP 72. Python id `MAWLER`.
    Mawler,
    VineShambler,
    /// `SlitheringStrangler` — HP 45-49. Python id `SLITHERING_STRANGLER`.
    SlitheringStrangler,
    /// `SnappingJaxfruit` — HP 53-56. Python id `SNAPPING_JAXFRUIT`.
    SnappingJaxfruit,
    // ── Act 1 — RubyRaider elites (bead sts2-rs-h37x) ──
    /// `RubyRaider` Assassin elite — HP 18-23. Python id `ASSASSIN_RUBY_RAIDER`.
    AssassinRubyRaider,
    /// `RubyRaider` Axe elite — HP 20-22. Python id `AXE_RUBY_RAIDER`.
    AxeRubyRaider,
    /// `RubyRaider` Brute elite — HP 30-33. Python id `BRUTE_RUBY_RAIDER`.
    BruteRubyRaider,
    /// `RubyRaider` Crossbow elite — HP 18-21. Python id `CROSSBOW_RUBY_RAIDER`.
    CrossbowRubyRaider,
    /// `RubyRaider` Tracker elite — HP 21-25. Python id `TRACKER_RUBY_RAIDER`.
    TrackerRubyRaider,
    // ── Act 1 — elites / bosses (bead sts2-rs-ckj8) ──
    /// `BygoneEffigy` elite — HP 127. Python id `BYGONE_EFFIGY`.
    BygoneEffigy,
    /// Byrdonis — HP 91-94. Python id `BYRDONIS`.
    Byrdonis,
    /// `PhrogParasite` — HP 80-83. Python id `PHROG_PARASITE`.
    PhrogParasite,
    Parafright,
    Vantom,
    /// `CeremonialBeast` boss — HP 252. Python id `CEREMONIAL_BEAST`.
    CeremonialBeast,
    KinPriest,
    /// `KinFollower` — HP 65-71. Python id `KIN_FOLLOWER`. Spawns with
    /// a `KinFollowerSlot` arg via
    /// `sts2_content::monster_dispatch::MonsterSpawnArgs::KinFollower`.
    KinFollower,
    Wriggler,
    ThievingHopper,
    Tunneler,
    /// `BowlbugEgg` — HP 21-22. Python id `BOWLBUG_EGG`.
    BowlbugEgg,
    /// `BowlbugNectar` — HP 35-38. Python id `BOWLBUG_NECTAR`.
    BowlbugNectar,
    /// `BowlbugRock` — HP 45-48. Python id `BOWLBUG_ROCK`.
    BowlbugRock,
    /// `BowlbugSilk` — HP 40-43. Python id `BOWLBUG_SILK`.
    BowlbugSilk,
    /// Exoskeleton — HP 24-28. Python id `EXOSKELETON`. Spawns with
    /// an `ExoskeletonSlot` arg via
    /// `MonsterSpawnArgs::Exoskeleton`.
    Exoskeleton,
    /// Chomper — HP 60-64. Python id `CHOMPER`. Spawns with a
    /// `scream_first` flag via `MonsterSpawnArgs::Chomper`.
    Chomper,
    HunterKiller,
    /// `LouseProgenitor` — HP 52-56. Python id `LOUSE_PROGENITOR`.
    LouseProgenitor,
    Myte,
    ToughEgg,
    Ovicopter,
    /// `SlumberingBeetle` — HP 66-70. Python id `SLUMBERING_BEETLE`.
    SlumberingBeetle,
    /// `SpinyToad` — HP 116-119. Python id `SPINY_TOAD`.
    SpinyToad,
    TheObscura,
    /// `DecimillipedeSegment` — HP 42-48. Python id
    /// `DECIMILLIPEDE_SEGMENT`. Spawns with a `starter_idx` arg via
    /// `MonsterSpawnArgs::DecimillipedeSegment`.
    DecimillipedeSegment,
    /// Entomancer — HP 145 (fixed). Python id `ENTOMANCER`.
    Entomancer,
    InfestedPrism,
    /// `TheInsatiable` boss — HP 321 (fixed). Python id
    /// `THE_INSATIABLE`.
    TheInsatiable,
    /// `KnowledgeDemon` boss — HP 379 (fixed). Python id
    /// `KNOWLEDGE_DEMON`.
    KnowledgeDemon,
    /// Crusher (Kaiser Crab boss component) — HP 199. Python id
    /// `CRUSHER`.
    Crusher,
    Rocket,
    // ── Act 3 — Glory (bead `sts2-rs-6ynt.10`) ──
    // HP values mirror `sts2_env/monsters/act3.py` at pin 01c094d.
    /// `DevotedSculptor` — HP 162 (fixed). Python id `DEVOTED_SCULPTOR`.
    DevotedSculptor,
    /// `ScrollOfBiting` — HP 24-26. Python id `SCROLL_OF_BITING`.
    ScrollOfBiting,
    TurretOperator,
    /// Axebot — HP 40-44. Python id `AXEBOT`. Spawns with a
    /// `start_with_boot_up` flag via `MonsterSpawnArgs::Axebot`.
    Axebot,
    Zapbot,
    Stabbot,
    Guardbot,
    Noisebot,
    /// Fabricator — HP 150 (fixed). Python id `FABRICATOR`.
    Fabricator,
    /// `FrogKnight` — HP 191 (fixed). Python id `FROG_KNIGHT`.
    FrogKnight,
    /// `GlobeHead` — HP 148 (fixed). Python id `GLOBE_HEAD`.
    GlobeHead,
    OwlMagistrate,
    SlimedBerserker,
    /// `TheLost` — HP 50-54. Python id `THE_LOST`.
    TheLost,
    TheForgotten,
    /// `FlailKnight` elite — HP 101 (fixed). Python id `FLAIL_KNIGHT`.
    FlailKnight,
    /// `MysteriousKnight` elite — HP 101 (fixed). Python id
    /// `MYSTERIOUS_KNIGHT`.
    MysteriousKnight,
    /// `LivingShield` — HP 55 (fixed). Python id `LIVING_SHIELD`.
    /// Spawned by Magi Knight.
    LivingShield,
    MagiKnight,
    /// `SpectralKnight` elite — HP 101 (fixed). Python id
    /// `SPECTRAL_KNIGHT`.
    SpectralKnight,
    MechaKnight,
    /// Osty — HP 1 (fixed). Python id `OSTY`. Spawned by Soul Nexus.
    Osty,
    SoulNexus,
    Aeonglass,
    Queen,
    /// `TestSubject` boss — HP 255. Python id `TEST_SUBJECT`.
    TestSubject,
    Architect,
    Byrdpip,
    PaelsLegion,
    /// `FakeMerchantMonster` — HP 165 (fixed). Python id
    /// `FAKE_MERCHANT_MONSTER`. Event-combat boss (SWIPE 13 baseline).
    FakeMerchantMonster,
    /// `TorchHeadAmalgam` — HP 199 (fixed). Python id
    /// `TORCH_HEAD_AMALGAM`. Tackle 18 baseline.
    TorchHeadAmalgam,
    /// `TheAdversaryMkOne` — HP 100 (fixed). Python id
    /// `THE_ADVERSARY_MK_ONE`. Phase 1 of the 3-phase boss; phase
    /// advancement glue lives in the encounter-script / combat_loop
    /// layer (see module doc on shared.rs).
    TheAdversaryMkOne,
    /// `TheAdversaryMkTwo` — HP 200 (fixed). Python id
    /// `THE_ADVERSARY_MK_TWO`. Phase 2 of the 3-phase boss.
    TheAdversaryMkTwo,
    /// `TheAdversaryMkThree` — HP 300 (fixed). Python id
    /// `THE_ADVERSARY_MK_THREE`. Phase 3 of the 3-phase boss.
    TheAdversaryMkThree,
    BattleFriendV1,
    BattleFriendV2,
    BattleFriendV3,
    BigDummy,
    OneHpMonster,
    TenHpMonster,
    /// `SingleAttackMoveMonster` — HP 999 (fixed). Python id
    /// `SINGLE_ATTACK_MOVE_MONSTER`. Test template (POKE 1).
    SingleAttackMoveMonster,
    /// `MultiAttackMoveMonster` — HP 999 (fixed). Python id
    /// `MULTI_ATTACK_MOVE_MONSTER`. Test template (POKE 1 × 5).
    MultiAttackMoveMonster,
    // ── 78ks-slotargs (bead `sts2-rs-v9zv`) ── Decimillipede segment
    // visual wrappers + the slot-driven DenseVegetationWriggler. All
    // four reuse existing per-shape `MonsterSpawnArgs` payloads (the
    // Decimillipede trio shares `DecimillipedeSegment { starter_idx }`
    // because the Python factories are visual-only wrappers around the
    // shared AI; `DenseVegetationWriggler { slot }` carries the
    // 4-slot starter-move discriminant).
    /// `DecimillipedeSegmentFront` — HP 42-48 (Python id
    /// `DECIMILLIPEDE_SEGMENT_FRONT`). Visual wrapper around
    /// `DecimillipedeSegment`; reuses `MonsterSpawnArgs::DecimillipedeSegment`.
    DecimillipedeSegmentFront,
    /// `DecimillipedeSegmentMiddle` — HP 42-48 (Python id
    /// `DECIMILLIPEDE_SEGMENT_MIDDLE`). Visual wrapper.
    DecimillipedeSegmentMiddle,
    /// `DecimillipedeSegmentBack` — HP 42-48 (Python id
    /// `DECIMILLIPEDE_SEGMENT_BACK`). Visual wrapper.
    DecimillipedeSegmentBack,
    /// `DenseVegetationWriggler` — HP 17-21 (Python id
    /// `DENSE_VEGETATION_WRIGGLER`). Event-combat monster with a
    /// 4-slot starter-move table; spawns via
    /// `MonsterSpawnArgs::DenseVegetationWriggler { slot }`.
    DenseVegetationWriggler,
    PunchConstruct,
    // ── act4 bulk wiring (bead `sts2-rs-y14x`) — remaining 21 act4
    //    monsters from `sts2_env/monsters/act4.py`. Slot-arg factories
    //    (`CorpseSlug` starter_idx, `Toadpole`/`TwoTailedRat` slot)
    //    default to the first slot at dispatch; per-slot variants can
    //    be added under follow-up if encounters need them. ──
    /// `CorpseSlug` — HP 25-27. Python id `CORPSE_SLUG`.
    CorpseSlug,
    /// `Seapunk` — HP 35-38. Python id `SEAPUNK`.
    Seapunk,
    /// `SludgeSpinner` — HP 20-23. Python id `SLUDGE_SPINNER`.
    SludgeSpinner,
    /// `Toadpole` — HP 14-16. Python id `TOADPOLE`.
    Toadpole,
    /// `CalcifiedCultist` — HP 38-41. Python id `CALCIFIED_CULTIST`.
    CalcifiedCultist,
    /// `DampCultist` — HP 51-53. Python id `DAMP_CULTIST`.
    DampCultist,
    /// `FossilStalker` — HP 51-53. Python id `FOSSIL_STALKER`.
    FossilStalker,
    /// `SneakyGremlin` — HP 9-12. Python id `SNEAKY_GREMLIN`.
    SneakyGremlin,
    /// `FatGremlin` — HP 13-17. Python id `FAT_GREMLIN`.
    FatGremlin,
    /// `GremlinMerc` — HP 47-49. Python id `GREMLIN_MERC`.
    GremlinMerc,
    /// `HauntedShip` — HP 58-62. Python id `HAUNTED_SHIP`.
    HauntedShip,
    GasBomb,
    LivingFog,
    /// `SewerClam` — HP 50-54. Python id `SEWER_CLAM`.
    SewerClam,
    TwoTailedRat,
    PhantasmalGardener,
    SkulkingColony,
    TerrorEel,
    WaterfallGiant,
    /// `SoulFysh` — HP 270 (fixed). Python id `SOUL_FYSH`.
    SoulFysh,
    /// `LagavulinMatriarch` — HP 222 (fixed). Python id `LAGAVULIN_MATRIARCH`.
    LagavulinMatriarch,
}

/// Canonical starting-HP spec for a [`MonsterKind`]: either a fixed value
/// (consumes no RNG read) or an inclusive `[min, max]` range rolled off one
/// RNG read. Produced by [`MonsterKind::hp_roll`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HpRoll {
    Fixed(i32),
    Range(i32, i32),
}

impl MonsterKind {
    /// Canonical roster of every `MonsterKind` variant currently wired
    /// into the engine (Python-name table + factory + dispatch). Used
    /// by cross-crate regression guards (e.g. the scenario-resolver
    /// coverage test in `sts2-cli`) to assert that adding a variant
    /// to the enum without wiring downstream lookups fails at
    /// `cargo test`, not at the next replay-harness re-run.
    ///
    /// **Must stay in sync with [`MonsterKind::python_name`]'s match
    /// arms** — the `monster_kinds_table_matches_python_names` test
    /// in `sts2-py::state_dict` locks the bidirectional invariant
    /// (every kind has a name; every name resolves back).
    ///
    /// Bead `sts2-rs-23ky`.
    pub const ALL_KNOWN: &'static [Self] = &[
        Self::Nibbit,
        Self::ShrinkerBeetle,
        Self::FuzzyWurmCrawler,
        Self::LeafSlimeS,
        Self::TwigSlimeS,
        Self::LeafSlimeM,
        Self::TwigSlimeM,
        Self::CubexConstruct,
        Self::Flyconid,
        Self::EyeWithTeeth,
        Self::Fogmog,
        Self::Inklet,
        Self::Mawler,
        Self::VineShambler,
        Self::SlitheringStrangler,
        Self::SnappingJaxfruit,
        Self::AssassinRubyRaider,
        Self::AxeRubyRaider,
        Self::BruteRubyRaider,
        Self::CrossbowRubyRaider,
        Self::TrackerRubyRaider,
        Self::BygoneEffigy,
        Self::Byrdonis,
        Self::PhrogParasite,
        Self::Parafright,
        Self::Vantom,
        Self::CeremonialBeast,
        Self::KinPriest,
        Self::KinFollower,
        Self::Wriggler,
        Self::ThievingHopper,
        Self::Tunneler,
        Self::BowlbugEgg,
        Self::BowlbugNectar,
        Self::BowlbugRock,
        Self::BowlbugSilk,
        Self::Exoskeleton,
        Self::Chomper,
        Self::HunterKiller,
        Self::LouseProgenitor,
        Self::Myte,
        Self::ToughEgg,
        Self::Ovicopter,
        Self::SlumberingBeetle,
        Self::SpinyToad,
        Self::TheObscura,
        Self::DecimillipedeSegment,
        Self::Entomancer,
        Self::InfestedPrism,
        Self::TheInsatiable,
        Self::KnowledgeDemon,
        Self::Crusher,
        Self::Rocket,
        Self::DevotedSculptor,
        Self::ScrollOfBiting,
        Self::TurretOperator,
        Self::Axebot,
        Self::Zapbot,
        Self::Stabbot,
        Self::Guardbot,
        Self::Noisebot,
        Self::Fabricator,
        Self::FrogKnight,
        Self::GlobeHead,
        Self::OwlMagistrate,
        Self::SlimedBerserker,
        Self::TheLost,
        Self::TheForgotten,
        Self::FlailKnight,
        Self::MysteriousKnight,
        Self::LivingShield,
        Self::MagiKnight,
        Self::SpectralKnight,
        Self::MechaKnight,
        Self::Osty,
        Self::SoulNexus,
        Self::Aeonglass,
        Self::Queen,
        Self::TestSubject,
        Self::Architect,
        Self::Byrdpip,
        Self::PaelsLegion,
        Self::FakeMerchantMonster,
        Self::TorchHeadAmalgam,
        Self::TheAdversaryMkOne,
        Self::TheAdversaryMkTwo,
        Self::TheAdversaryMkThree,
        Self::BattleFriendV1,
        Self::BattleFriendV2,
        Self::BattleFriendV3,
        Self::BigDummy,
        Self::OneHpMonster,
        Self::TenHpMonster,
        Self::SingleAttackMoveMonster,
        Self::MultiAttackMoveMonster,
        Self::DecimillipedeSegmentFront,
        Self::DecimillipedeSegmentMiddle,
        Self::DecimillipedeSegmentBack,
        Self::DenseVegetationWriggler,
        Self::PunchConstruct,
        Self::CorpseSlug,
        Self::Seapunk,
        Self::SludgeSpinner,
        Self::Toadpole,
        Self::CalcifiedCultist,
        Self::DampCultist,
        Self::FossilStalker,
        Self::SneakyGremlin,
        Self::FatGremlin,
        Self::GremlinMerc,
        Self::HauntedShip,
        Self::GasBomb,
        Self::LivingFog,
        Self::SewerClam,
        Self::TwoTailedRat,
        Self::PhantasmalGardener,
        Self::SkulkingColony,
        Self::TerrorEel,
        Self::WaterfallGiant,
        Self::SoulFysh,
        Self::LagavulinMatriarch,
    ];

    /// Python-name string for the parity exporter's `enemies[*].id` field.
    /// Mirrors `sts2_env/parity/bridge_replay.py:321`
    /// (`enemy.monster_id or "UNKNOWN"`).
    #[must_use]
    pub const fn python_name(self) -> &'static str {
        match self {
            MonsterKind::Nibbit => "Nibbit",
            // Cliext H3: STS2 act1_weak. PascalCase here matches the
            // existing parity rows; the Python source-of-truth `monster_id`
            // is UPPER_SNAKE (e.g. `SHRINKER_BEETLE`) — when the parity
            // bridge round-trips these end-to-end, a UPPER_SNAKE mapping
            // is needed. A separate parity bead owns that remap.
            MonsterKind::ShrinkerBeetle => "ShrinkerBeetle",
            MonsterKind::FuzzyWurmCrawler => "FuzzyWurmCrawler",
            MonsterKind::LeafSlimeS => "LeafSlimeS",
            MonsterKind::TwigSlimeS => "TwigSlimeS",
            MonsterKind::LeafSlimeM => "LeafSlimeM",
            MonsterKind::TwigSlimeM => "TwigSlimeM",
            // ── Act 1 — beads sts2-rs-h37x / mv7c / ckj8 ──
            MonsterKind::CubexConstruct => "CubexConstruct",
            MonsterKind::Flyconid => "Flyconid",
            MonsterKind::EyeWithTeeth => "EyeWithTeeth",
            MonsterKind::Fogmog => "Fogmog",
            MonsterKind::Inklet => "Inklet",
            MonsterKind::Mawler => "Mawler",
            MonsterKind::VineShambler => "VineShambler",
            MonsterKind::SlitheringStrangler => "SlitheringStrangler",
            MonsterKind::SnappingJaxfruit => "SnappingJaxfruit",
            MonsterKind::AssassinRubyRaider => "AssassinRubyRaider",
            MonsterKind::AxeRubyRaider => "AxeRubyRaider",
            MonsterKind::BruteRubyRaider => "BruteRubyRaider",
            MonsterKind::CrossbowRubyRaider => "CrossbowRubyRaider",
            MonsterKind::TrackerRubyRaider => "TrackerRubyRaider",
            MonsterKind::BygoneEffigy => "BygoneEffigy",
            MonsterKind::Byrdonis => "Byrdonis",
            MonsterKind::PhrogParasite => "PhrogParasite",
            MonsterKind::Parafright => "Parafright",
            MonsterKind::Vantom => "Vantom",
            MonsterKind::CeremonialBeast => "CeremonialBeast",
            MonsterKind::KinPriest => "KinPriest",
            MonsterKind::KinFollower => "KinFollower",
            MonsterKind::Wriggler => "Wriggler",
            // ── Act 2 (sts2-rs-6ynt.10) ──
            MonsterKind::ThievingHopper => "ThievingHopper",
            MonsterKind::Tunneler => "Tunneler",
            MonsterKind::BowlbugEgg => "BowlbugEgg",
            MonsterKind::BowlbugNectar => "BowlbugNectar",
            MonsterKind::BowlbugRock => "BowlbugRock",
            MonsterKind::BowlbugSilk => "BowlbugSilk",
            MonsterKind::Exoskeleton => "Exoskeleton",
            MonsterKind::Chomper => "Chomper",
            MonsterKind::HunterKiller => "HunterKiller",
            MonsterKind::LouseProgenitor => "LouseProgenitor",
            MonsterKind::Myte => "Myte",
            MonsterKind::ToughEgg => "ToughEgg",
            MonsterKind::Ovicopter => "Ovicopter",
            MonsterKind::SlumberingBeetle => "SlumberingBeetle",
            MonsterKind::SpinyToad => "SpinyToad",
            MonsterKind::TheObscura => "TheObscura",
            MonsterKind::DecimillipedeSegment => "DecimillipedeSegment",
            MonsterKind::Entomancer => "Entomancer",
            MonsterKind::InfestedPrism => "InfestedPrism",
            MonsterKind::TheInsatiable => "TheInsatiable",
            MonsterKind::KnowledgeDemon => "KnowledgeDemon",
            MonsterKind::Crusher => "Crusher",
            MonsterKind::Rocket => "Rocket",
            // ── Act 3 (sts2-rs-6ynt.10) ──
            MonsterKind::DevotedSculptor => "DevotedSculptor",
            MonsterKind::ScrollOfBiting => "ScrollOfBiting",
            MonsterKind::TurretOperator => "TurretOperator",
            MonsterKind::Axebot => "Axebot",
            MonsterKind::Zapbot => "Zapbot",
            MonsterKind::Stabbot => "Stabbot",
            MonsterKind::Guardbot => "Guardbot",
            MonsterKind::Noisebot => "Noisebot",
            MonsterKind::Fabricator => "Fabricator",
            MonsterKind::FrogKnight => "FrogKnight",
            MonsterKind::GlobeHead => "GlobeHead",
            MonsterKind::OwlMagistrate => "OwlMagistrate",
            MonsterKind::SlimedBerserker => "SlimedBerserker",
            MonsterKind::TheLost => "TheLost",
            MonsterKind::TheForgotten => "TheForgotten",
            MonsterKind::FlailKnight => "FlailKnight",
            MonsterKind::MysteriousKnight => "MysteriousKnight",
            MonsterKind::LivingShield => "LivingShield",
            MonsterKind::MagiKnight => "MagiKnight",
            MonsterKind::SpectralKnight => "SpectralKnight",
            MonsterKind::MechaKnight => "MechaKnight",
            MonsterKind::Osty => "Osty",
            MonsterKind::SoulNexus => "SoulNexus",
            MonsterKind::Aeonglass => "Aeonglass",
            MonsterKind::Queen => "Queen",
            MonsterKind::TestSubject => "TestSubject",
            // ── Shared (sts2-rs-qz5p) ──
            MonsterKind::Architect => "Architect",
            MonsterKind::Byrdpip => "Byrdpip",
            MonsterKind::PaelsLegion => "PaelsLegion",
            MonsterKind::FakeMerchantMonster => "FakeMerchantMonster",
            MonsterKind::TorchHeadAmalgam => "TorchHeadAmalgam",
            MonsterKind::TheAdversaryMkOne => "TheAdversaryMkOne",
            MonsterKind::TheAdversaryMkTwo => "TheAdversaryMkTwo",
            MonsterKind::TheAdversaryMkThree => "TheAdversaryMkThree",
            MonsterKind::BattleFriendV1 => "BattleFriendV1",
            MonsterKind::BattleFriendV2 => "BattleFriendV2",
            MonsterKind::BattleFriendV3 => "BattleFriendV3",
            MonsterKind::BigDummy => "BigDummy",
            MonsterKind::OneHpMonster => "OneHpMonster",
            MonsterKind::TenHpMonster => "TenHpMonster",
            MonsterKind::SingleAttackMoveMonster => "SingleAttackMoveMonster",
            MonsterKind::MultiAttackMoveMonster => "MultiAttackMoveMonster",
            // ── 78ks-slotargs (bead `sts2-rs-v9zv`) ──
            MonsterKind::DecimillipedeSegmentFront => "DecimillipedeSegmentFront",
            MonsterKind::DecimillipedeSegmentMiddle => "DecimillipedeSegmentMiddle",
            MonsterKind::DecimillipedeSegmentBack => "DecimillipedeSegmentBack",
            MonsterKind::DenseVegetationWriggler => "DenseVegetationWriggler",
            MonsterKind::PunchConstruct => "PunchConstruct",
            // ── act4 bulk wiring (bead `sts2-rs-y14x`) ──
            MonsterKind::CorpseSlug => "CorpseSlug",
            MonsterKind::Seapunk => "Seapunk",
            MonsterKind::SludgeSpinner => "SludgeSpinner",
            MonsterKind::Toadpole => "Toadpole",
            MonsterKind::CalcifiedCultist => "CalcifiedCultist",
            MonsterKind::DampCultist => "DampCultist",
            MonsterKind::FossilStalker => "FossilStalker",
            MonsterKind::SneakyGremlin => "SneakyGremlin",
            MonsterKind::FatGremlin => "FatGremlin",
            MonsterKind::GremlinMerc => "GremlinMerc",
            MonsterKind::HauntedShip => "HauntedShip",
            MonsterKind::GasBomb => "GasBomb",
            MonsterKind::LivingFog => "LivingFog",
            MonsterKind::SewerClam => "SewerClam",
            MonsterKind::TwoTailedRat => "TwoTailedRat",
            MonsterKind::PhantasmalGardener => "PhantasmalGardener",
            MonsterKind::SkulkingColony => "SkulkingColony",
            MonsterKind::TerrorEel => "TerrorEel",
            MonsterKind::WaterfallGiant => "WaterfallGiant",
            MonsterKind::SoulFysh => "SoulFysh",
            MonsterKind::LagavulinMatriarch => "LagavulinMatriarch",
        }
    }

    #[allow(clippy::match_same_arms)]
    fn hp_roll(self, ascension: u8) -> HpRoll {
        use crate::ascension::{get_value_if_ascension, AscensionLevel::ToughEnemies};
        match self {
            MonsterKind::Nibbit => HpRoll::Range(
                get_value_if_ascension(ascension, ToughEnemies, 44, 42),
                get_value_if_ascension(ascension, ToughEnemies, 48, 46),
            ),
            // Cliext H3 — ranges from `sts2_env/monsters/act1_weak.py`
            // (inclusive on both ends, matching `rng.next_int`).
            MonsterKind::ShrinkerBeetle => HpRoll::Range(
                get_value_if_ascension(ascension, ToughEnemies, 40, 38),
                get_value_if_ascension(ascension, ToughEnemies, 42, 40),
            ),
            MonsterKind::FuzzyWurmCrawler => HpRoll::Range(
                get_value_if_ascension(ascension, ToughEnemies, 58, 55),
                get_value_if_ascension(ascension, ToughEnemies, 59, 57),
            ),
            MonsterKind::LeafSlimeS => HpRoll::Range(
                get_value_if_ascension(ascension, ToughEnemies, 12, 11),
                get_value_if_ascension(ascension, ToughEnemies, 16, 15),
            ),
            MonsterKind::TwigSlimeS => HpRoll::Range(
                get_value_if_ascension(ascension, ToughEnemies, 8, 7),
                get_value_if_ascension(ascension, ToughEnemies, 12, 11),
            ),
            MonsterKind::LeafSlimeM => HpRoll::Range(
                get_value_if_ascension(ascension, ToughEnemies, 33, 32),
                get_value_if_ascension(ascension, ToughEnemies, 36, 35),
            ),
            MonsterKind::TwigSlimeM => HpRoll::Range(
                get_value_if_ascension(ascension, ToughEnemies, 27, 26),
                get_value_if_ascension(ascension, ToughEnemies, 29, 28),
            ),
            // ── Act 1 (sts2-rs-h37x / mv7c / ckj8) ── ranges mirror
            // `sts2_env/monsters/act1.py` at pin 01c094d. Fixed HPs
            // are `rng.gen_range(n..=n)` so the call still consumes an
            // rng read at the same call site.
            MonsterKind::CubexConstruct => HpRoll::Range(
                get_value_if_ascension(ascension, ToughEnemies, 70, 65),
                get_value_if_ascension(ascension, ToughEnemies, 70, 65),
            ),
            MonsterKind::Flyconid => HpRoll::Range(
                get_value_if_ascension(ascension, ToughEnemies, 51, 47),
                get_value_if_ascension(ascension, ToughEnemies, 53, 49),
            ),
            MonsterKind::EyeWithTeeth => HpRoll::Range(6, 6),
            MonsterKind::Fogmog => HpRoll::Range(
                get_value_if_ascension(ascension, ToughEnemies, 78, 74),
                get_value_if_ascension(ascension, ToughEnemies, 78, 74),
            ),
            MonsterKind::Inklet => HpRoll::Range(
                get_value_if_ascension(ascension, ToughEnemies, 12, 11),
                get_value_if_ascension(ascension, ToughEnemies, 18, 17),
            ),
            MonsterKind::Mawler => HpRoll::Range(
                get_value_if_ascension(ascension, ToughEnemies, 76, 72),
                get_value_if_ascension(ascension, ToughEnemies, 76, 72),
            ),
            MonsterKind::VineShambler => HpRoll::Range(
                get_value_if_ascension(ascension, ToughEnemies, 64, 61),
                get_value_if_ascension(ascension, ToughEnemies, 64, 61),
            ),
            MonsterKind::SlitheringStrangler => HpRoll::Range(
                get_value_if_ascension(ascension, ToughEnemies, 54, 53),
                get_value_if_ascension(ascension, ToughEnemies, 56, 55),
            ),
            MonsterKind::SnappingJaxfruit => HpRoll::Range(
                get_value_if_ascension(ascension, ToughEnemies, 34, 31),
                get_value_if_ascension(ascension, ToughEnemies, 36, 33),
            ),
            MonsterKind::AssassinRubyRaider => HpRoll::Range(
                get_value_if_ascension(ascension, ToughEnemies, 19, 18),
                get_value_if_ascension(ascension, ToughEnemies, 24, 23),
            ),
            MonsterKind::AxeRubyRaider => HpRoll::Range(
                get_value_if_ascension(ascension, ToughEnemies, 21, 20),
                get_value_if_ascension(ascension, ToughEnemies, 23, 22),
            ),
            MonsterKind::BruteRubyRaider => HpRoll::Range(
                get_value_if_ascension(ascension, ToughEnemies, 31, 30),
                get_value_if_ascension(ascension, ToughEnemies, 34, 33),
            ),
            MonsterKind::CrossbowRubyRaider => HpRoll::Range(
                get_value_if_ascension(ascension, ToughEnemies, 19, 18),
                get_value_if_ascension(ascension, ToughEnemies, 22, 21),
            ),
            MonsterKind::TrackerRubyRaider => HpRoll::Range(
                get_value_if_ascension(ascension, ToughEnemies, 22, 21),
                get_value_if_ascension(ascension, ToughEnemies, 26, 25),
            ),
            MonsterKind::BygoneEffigy => HpRoll::Range(
                get_value_if_ascension(ascension, ToughEnemies, 132, 127),
                get_value_if_ascension(ascension, ToughEnemies, 132, 127),
            ),
            MonsterKind::Byrdonis => HpRoll::Range(
                get_value_if_ascension(ascension, ToughEnemies, 90, 81),
                get_value_if_ascension(ascension, ToughEnemies, 90, 84),
            ),
            MonsterKind::PhrogParasite => HpRoll::Range(
                get_value_if_ascension(ascension, ToughEnemies, 66, 61),
                get_value_if_ascension(ascension, ToughEnemies, 68, 64),
            ),
            MonsterKind::Parafright => HpRoll::Range(21, 21),
            MonsterKind::Vantom => HpRoll::Range(
                get_value_if_ascension(ascension, ToughEnemies, 183, 173),
                get_value_if_ascension(ascension, ToughEnemies, 183, 173),
            ),
            MonsterKind::CeremonialBeast => HpRoll::Range(
                get_value_if_ascension(ascension, ToughEnemies, 262, 252),
                get_value_if_ascension(ascension, ToughEnemies, 262, 252),
            ),
            MonsterKind::KinPriest => HpRoll::Range(
                get_value_if_ascension(ascension, ToughEnemies, 199, 190),
                get_value_if_ascension(ascension, ToughEnemies, 199, 190),
            ),
            MonsterKind::KinFollower => HpRoll::Range(
                get_value_if_ascension(ascension, ToughEnemies, 62, 58),
                get_value_if_ascension(ascension, ToughEnemies, 63, 59),
            ),
            MonsterKind::Wriggler => HpRoll::Range(
                get_value_if_ascension(ascension, ToughEnemies, 18, 17),
                get_value_if_ascension(ascension, ToughEnemies, 22, 21),
            ),
            MonsterKind::ThievingHopper => HpRoll::Range(
                get_value_if_ascension(ascension, ToughEnemies, 84, 79),
                get_value_if_ascension(ascension, ToughEnemies, 84, 79),
            ),
            MonsterKind::Tunneler => HpRoll::Range(
                get_value_if_ascension(ascension, ToughEnemies, 92, 87),
                get_value_if_ascension(ascension, ToughEnemies, 92, 87),
            ),
            MonsterKind::BowlbugEgg => HpRoll::Range(
                get_value_if_ascension(ascension, ToughEnemies, 23, 21),
                get_value_if_ascension(ascension, ToughEnemies, 24, 22),
            ),
            MonsterKind::BowlbugNectar => HpRoll::Range(
                get_value_if_ascension(ascension, ToughEnemies, 36, 35),
                get_value_if_ascension(ascension, ToughEnemies, 39, 38),
            ),
            MonsterKind::BowlbugRock => HpRoll::Range(
                get_value_if_ascension(ascension, ToughEnemies, 46, 45),
                get_value_if_ascension(ascension, ToughEnemies, 49, 48),
            ),
            MonsterKind::BowlbugSilk => HpRoll::Range(
                get_value_if_ascension(ascension, ToughEnemies, 41, 40),
                get_value_if_ascension(ascension, ToughEnemies, 44, 43),
            ),
            MonsterKind::Exoskeleton => HpRoll::Range(
                get_value_if_ascension(ascension, ToughEnemies, 25, 24),
                get_value_if_ascension(ascension, ToughEnemies, 29, 28),
            ),
            MonsterKind::Chomper => HpRoll::Range(
                get_value_if_ascension(ascension, ToughEnemies, 63, 60),
                get_value_if_ascension(ascension, ToughEnemies, 67, 64),
            ),
            MonsterKind::HunterKiller => HpRoll::Range(
                get_value_if_ascension(ascension, ToughEnemies, 126, 121),
                get_value_if_ascension(ascension, ToughEnemies, 126, 121),
            ),
            MonsterKind::LouseProgenitor => HpRoll::Range(
                get_value_if_ascension(ascension, ToughEnemies, 138, 134),
                get_value_if_ascension(ascension, ToughEnemies, 141, 136),
            ),
            MonsterKind::Myte => HpRoll::Range(
                get_value_if_ascension(ascension, ToughEnemies, 64, 61),
                get_value_if_ascension(ascension, ToughEnemies, 69, 67),
            ),
            MonsterKind::ToughEgg => HpRoll::Range(
                get_value_if_ascension(ascension, ToughEnemies, 15, 14),
                get_value_if_ascension(ascension, ToughEnemies, 19, 18),
            ),
            MonsterKind::Ovicopter => HpRoll::Range(
                get_value_if_ascension(ascension, ToughEnemies, 126, 124),
                get_value_if_ascension(ascension, ToughEnemies, 132, 130),
            ),
            MonsterKind::SlumberingBeetle => HpRoll::Range(
                get_value_if_ascension(ascension, ToughEnemies, 89, 86),
                get_value_if_ascension(ascension, ToughEnemies, 89, 86),
            ),
            MonsterKind::SpinyToad => HpRoll::Range(
                get_value_if_ascension(ascension, ToughEnemies, 121, 116),
                get_value_if_ascension(ascension, ToughEnemies, 124, 119),
            ),
            MonsterKind::TheObscura => HpRoll::Range(
                get_value_if_ascension(ascension, ToughEnemies, 129, 123),
                get_value_if_ascension(ascension, ToughEnemies, 129, 123),
            ),
            MonsterKind::DecimillipedeSegment => HpRoll::Range(
                get_value_if_ascension(ascension, ToughEnemies, 46, 40),
                get_value_if_ascension(ascension, ToughEnemies, 52, 46),
            ),
            MonsterKind::Entomancer => HpRoll::Range(
                get_value_if_ascension(ascension, ToughEnemies, 155, 145),
                get_value_if_ascension(ascension, ToughEnemies, 155, 145),
            ),
            MonsterKind::InfestedPrism => HpRoll::Range(
                get_value_if_ascension(ascension, ToughEnemies, 171, 161),
                get_value_if_ascension(ascension, ToughEnemies, 171, 161),
            ),
            MonsterKind::TheInsatiable => HpRoll::Range(
                get_value_if_ascension(ascension, ToughEnemies, 341, 321),
                get_value_if_ascension(ascension, ToughEnemies, 341, 321),
            ),
            MonsterKind::KnowledgeDemon => HpRoll::Range(
                get_value_if_ascension(ascension, ToughEnemies, 399, 379),
                get_value_if_ascension(ascension, ToughEnemies, 399, 379),
            ),
            MonsterKind::Crusher => HpRoll::Range(
                get_value_if_ascension(ascension, ToughEnemies, 219, 209),
                get_value_if_ascension(ascension, ToughEnemies, 219, 209),
            ),
            MonsterKind::Rocket => HpRoll::Range(
                get_value_if_ascension(ascension, ToughEnemies, 209, 199),
                get_value_if_ascension(ascension, ToughEnemies, 209, 199),
            ),
            // ── Act 3 (sts2-rs-6ynt.10) ──
            MonsterKind::DevotedSculptor => HpRoll::Range(
                get_value_if_ascension(ascension, ToughEnemies, 172, 162),
                get_value_if_ascension(ascension, ToughEnemies, 172, 162),
            ),
            MonsterKind::ScrollOfBiting => HpRoll::Range(
                get_value_if_ascension(ascension, ToughEnemies, 33, 30),
                get_value_if_ascension(ascension, ToughEnemies, 39, 37),
            ),
            MonsterKind::TurretOperator => {
                HpRoll::Fixed(get_value_if_ascension(ascension, ToughEnemies, 51, 41))
            }
            MonsterKind::Axebot => HpRoll::Range(
                get_value_if_ascension(ascension, ToughEnemies, 76, 70),
                get_value_if_ascension(ascension, ToughEnemies, 86, 78),
            ),
            MonsterKind::Zapbot => HpRoll::Range(
                get_value_if_ascension(ascension, ToughEnemies, 19, 18),
                get_value_if_ascension(ascension, ToughEnemies, 24, 23),
            ),
            MonsterKind::Stabbot => HpRoll::Range(
                get_value_if_ascension(ascension, ToughEnemies, 19, 18),
                get_value_if_ascension(ascension, ToughEnemies, 24, 23),
            ),
            MonsterKind::Guardbot => HpRoll::Range(
                get_value_if_ascension(ascension, ToughEnemies, 17, 16),
                get_value_if_ascension(ascension, ToughEnemies, 21, 20),
            ),
            MonsterKind::Noisebot => HpRoll::Range(
                get_value_if_ascension(ascension, ToughEnemies, 19, 18),
                get_value_if_ascension(ascension, ToughEnemies, 24, 23),
            ),
            MonsterKind::Fabricator => HpRoll::Range(
                get_value_if_ascension(ascension, ToughEnemies, 155, 150),
                get_value_if_ascension(ascension, ToughEnemies, 155, 150),
            ),
            MonsterKind::FrogKnight => HpRoll::Range(
                get_value_if_ascension(ascension, ToughEnemies, 199, 191),
                get_value_if_ascension(ascension, ToughEnemies, 199, 191),
            ),
            MonsterKind::GlobeHead => HpRoll::Range(
                get_value_if_ascension(ascension, ToughEnemies, 158, 148),
                get_value_if_ascension(ascension, ToughEnemies, 158, 148),
            ),
            MonsterKind::OwlMagistrate => HpRoll::Range(
                get_value_if_ascension(ascension, ToughEnemies, 247, 231),
                get_value_if_ascension(ascension, ToughEnemies, 247, 231),
            ),
            MonsterKind::SlimedBerserker => HpRoll::Range(
                get_value_if_ascension(ascension, ToughEnemies, 281, 261),
                get_value_if_ascension(ascension, ToughEnemies, 281, 261),
            ),
            MonsterKind::TheLost => HpRoll::Range(
                get_value_if_ascension(ascension, ToughEnemies, 99, 93),
                get_value_if_ascension(ascension, ToughEnemies, 99, 93),
            ),
            MonsterKind::TheForgotten => HpRoll::Range(
                get_value_if_ascension(ascension, ToughEnemies, 111, 106),
                get_value_if_ascension(ascension, ToughEnemies, 111, 106),
            ),
            MonsterKind::FlailKnight => HpRoll::Range(
                get_value_if_ascension(ascension, ToughEnemies, 108, 101),
                get_value_if_ascension(ascension, ToughEnemies, 108, 101),
            ),
            MonsterKind::MysteriousKnight => HpRoll::Range(
                get_value_if_ascension(ascension, ToughEnemies, 108, 101),
                get_value_if_ascension(ascension, ToughEnemies, 108, 101),
            ),
            MonsterKind::LivingShield => HpRoll::Range(
                get_value_if_ascension(ascension, ToughEnemies, 65, 55),
                get_value_if_ascension(ascension, ToughEnemies, 65, 55),
            ),
            MonsterKind::MagiKnight => HpRoll::Range(
                get_value_if_ascension(ascension, ToughEnemies, 89, 82),
                get_value_if_ascension(ascension, ToughEnemies, 89, 82),
            ),
            MonsterKind::SpectralKnight => HpRoll::Range(
                get_value_if_ascension(ascension, ToughEnemies, 97, 93),
                get_value_if_ascension(ascension, ToughEnemies, 97, 93),
            ),
            MonsterKind::MechaKnight => HpRoll::Range(
                get_value_if_ascension(ascension, ToughEnemies, 320, 300),
                get_value_if_ascension(ascension, ToughEnemies, 320, 300),
            ),
            MonsterKind::Osty => HpRoll::Range(1, 1),
            MonsterKind::SoulNexus => HpRoll::Range(
                get_value_if_ascension(ascension, ToughEnemies, 254, 234),
                get_value_if_ascension(ascension, ToughEnemies, 254, 234),
            ),
            MonsterKind::Aeonglass => HpRoll::Range(
                get_value_if_ascension(ascension, ToughEnemies, 535, 512),
                get_value_if_ascension(ascension, ToughEnemies, 535, 512),
            ),
            MonsterKind::Queen => HpRoll::Range(
                get_value_if_ascension(ascension, ToughEnemies, 419, 400),
                get_value_if_ascension(ascension, ToughEnemies, 419, 400),
            ),
            MonsterKind::TestSubject => HpRoll::Range(
                get_value_if_ascension(ascension, ToughEnemies, 111, 100),
                get_value_if_ascension(ascension, ToughEnemies, 111, 100),
            ),
            // ── Shared (sts2-rs-qz5p) ── fixed HPs from
            // sts2_env/monsters/shared.py. `rng.gen_range(n..=n)` keeps
            // the call site rng-symmetric with the rest of the table.
            MonsterKind::Architect
            | MonsterKind::Byrdpip
            | MonsterKind::PaelsLegion
            | MonsterKind::BigDummy => HpRoll::Range(9999, 9999),
            MonsterKind::FakeMerchantMonster => HpRoll::Range(
                get_value_if_ascension(ascension, ToughEnemies, 175, 165),
                get_value_if_ascension(ascension, ToughEnemies, 175, 165),
            ),
            MonsterKind::TorchHeadAmalgam => HpRoll::Range(
                get_value_if_ascension(ascension, ToughEnemies, 211, 199),
                get_value_if_ascension(ascension, ToughEnemies, 211, 199),
            ),
            MonsterKind::TheAdversaryMkOne => HpRoll::Range(100, 100),
            MonsterKind::TheAdversaryMkTwo => HpRoll::Range(200, 200),
            MonsterKind::TheAdversaryMkThree => HpRoll::Range(300, 300),
            MonsterKind::BattleFriendV1 => HpRoll::Range(75, 75),
            MonsterKind::BattleFriendV2 => HpRoll::Range(150, 150),
            MonsterKind::BattleFriendV3 => HpRoll::Range(300, 300),
            MonsterKind::OneHpMonster => HpRoll::Range(1, 1),
            MonsterKind::TenHpMonster => HpRoll::Range(10, 10),
            MonsterKind::SingleAttackMoveMonster | MonsterKind::MultiAttackMoveMonster => {
                HpRoll::Range(999, 999)
            }
            MonsterKind::DecimillipedeSegmentFront
            | MonsterKind::DecimillipedeSegmentMiddle
            | MonsterKind::DecimillipedeSegmentBack => HpRoll::Range(
                get_value_if_ascension(ascension, ToughEnemies, 46, 40),
                get_value_if_ascension(ascension, ToughEnemies, 52, 46),
            ),
            MonsterKind::DenseVegetationWriggler => HpRoll::Range(
                get_value_if_ascension(ascension, ToughEnemies, 18, 17),
                get_value_if_ascension(ascension, ToughEnemies, 22, 21),
            ),
            MonsterKind::PunchConstruct => HpRoll::Range(
                get_value_if_ascension(ascension, ToughEnemies, 60, 55),
                get_value_if_ascension(ascension, ToughEnemies, 60, 55),
            ),
            // ── act4 bulk wiring (bead `sts2-rs-y14x`) ──
            MonsterKind::CorpseSlug => HpRoll::Range(
                get_value_if_ascension(ascension, ToughEnemies, 27, 25),
                get_value_if_ascension(ascension, ToughEnemies, 29, 27),
            ),
            MonsterKind::Seapunk => HpRoll::Range(
                get_value_if_ascension(ascension, ToughEnemies, 47, 44),
                get_value_if_ascension(ascension, ToughEnemies, 49, 46),
            ),
            MonsterKind::SludgeSpinner => HpRoll::Range(
                get_value_if_ascension(ascension, ToughEnemies, 41, 37),
                get_value_if_ascension(ascension, ToughEnemies, 42, 39),
            ),
            MonsterKind::Toadpole => HpRoll::Range(
                get_value_if_ascension(ascension, ToughEnemies, 22, 21),
                get_value_if_ascension(ascension, ToughEnemies, 26, 25),
            ),
            MonsterKind::CalcifiedCultist => HpRoll::Range(
                get_value_if_ascension(ascension, ToughEnemies, 39, 38),
                get_value_if_ascension(ascension, ToughEnemies, 42, 41),
            ),
            MonsterKind::DampCultist => HpRoll::Range(
                get_value_if_ascension(ascension, ToughEnemies, 52, 51),
                get_value_if_ascension(ascension, ToughEnemies, 54, 53),
            ),
            MonsterKind::FossilStalker => HpRoll::Range(
                get_value_if_ascension(ascension, ToughEnemies, 54, 51),
                get_value_if_ascension(ascension, ToughEnemies, 56, 53),
            ),
            MonsterKind::SneakyGremlin => HpRoll::Range(
                get_value_if_ascension(ascension, ToughEnemies, 11, 10),
                get_value_if_ascension(ascension, ToughEnemies, 15, 14),
            ),
            MonsterKind::FatGremlin => HpRoll::Range(
                get_value_if_ascension(ascension, ToughEnemies, 14, 13),
                get_value_if_ascension(ascension, ToughEnemies, 18, 17),
            ),
            MonsterKind::GremlinMerc => HpRoll::Range(
                get_value_if_ascension(ascension, ToughEnemies, 51, 47),
                get_value_if_ascension(ascension, ToughEnemies, 53, 49),
            ),
            MonsterKind::HauntedShip => HpRoll::Range(
                get_value_if_ascension(ascension, ToughEnemies, 67, 63),
                get_value_if_ascension(ascension, ToughEnemies, 67, 63),
            ),
            MonsterKind::GasBomb => HpRoll::Range(
                get_value_if_ascension(ascension, ToughEnemies, 8, 7),
                get_value_if_ascension(ascension, ToughEnemies, 8, 7),
            ),
            MonsterKind::LivingFog => HpRoll::Range(
                get_value_if_ascension(ascension, ToughEnemies, 82, 80),
                get_value_if_ascension(ascension, ToughEnemies, 82, 80),
            ),
            MonsterKind::SewerClam => HpRoll::Range(
                get_value_if_ascension(ascension, ToughEnemies, 58, 56),
                get_value_if_ascension(ascension, ToughEnemies, 58, 56),
            ),
            MonsterKind::TwoTailedRat => HpRoll::Range(
                get_value_if_ascension(ascension, ToughEnemies, 18, 17),
                get_value_if_ascension(ascension, ToughEnemies, 22, 21),
            ),
            MonsterKind::PhantasmalGardener => HpRoll::Range(
                get_value_if_ascension(ascension, ToughEnemies, 27, 26),
                get_value_if_ascension(ascension, ToughEnemies, 32, 31),
            ),
            MonsterKind::SkulkingColony => HpRoll::Range(
                get_value_if_ascension(ascension, ToughEnemies, 80, 75),
                get_value_if_ascension(ascension, ToughEnemies, 80, 75),
            ),
            MonsterKind::TerrorEel => HpRoll::Range(
                get_value_if_ascension(ascension, ToughEnemies, 150, 140),
                get_value_if_ascension(ascension, ToughEnemies, 150, 140),
            ),
            MonsterKind::WaterfallGiant => HpRoll::Range(
                get_value_if_ascension(ascension, ToughEnemies, 250, 240),
                get_value_if_ascension(ascension, ToughEnemies, 250, 240),
            ),
            MonsterKind::SoulFysh => HpRoll::Range(
                get_value_if_ascension(ascension, ToughEnemies, 221, 211),
                get_value_if_ascension(ascension, ToughEnemies, 221, 211),
            ),
            MonsterKind::LagavulinMatriarch => HpRoll::Range(
                get_value_if_ascension(ascension, ToughEnemies, 233, 222),
                get_value_if_ascension(ascension, ToughEnemies, 233, 222),
            ),
        }
    }

    fn hp_roll_for(self, ascension: u8, version: crate::GameVersion) -> HpRoll {
        use crate::ascension::{get_value_if_ascension, AscensionLevel::ToughEnemies};
        if version >= crate::GameVersion::V0_111_0 {
            match self {
                MonsterKind::Exoskeleton => {
                    return HpRoll::Range(
                        get_value_if_ascension(ascension, ToughEnemies, 26, 24),
                        get_value_if_ascension(ascension, ToughEnemies, 30, 28),
                    );
                }
                MonsterKind::Entomancer => {
                    let hp = get_value_if_ascension(ascension, ToughEnemies, 165, 145);
                    return HpRoll::Range(hp, hp);
                }
                _ => {}
            }
        }
        self.hp_roll(ascension)
    }

    #[must_use]
    pub fn starting_hp(self, rng: &mut CombatRng, ascension: u8) -> i32 {
        match self.hp_roll(ascension) {
            HpRoll::Fixed(v) => v,
            HpRoll::Range(min, max) => rng.next_int(min, max),
        }
    }

    #[must_use]
    pub fn min_initial_hp(self, ascension: u8) -> i32 {
        self.min_initial_hp_for(ascension, crate::GameVersion::V0_107_1)
    }

    /// [`Self::min_initial_hp`] for game build `version` (reads
    /// [`Self::hp_roll_for`]).
    #[must_use]
    pub fn min_initial_hp_for(self, ascension: u8, version: crate::GameVersion) -> i32 {
        match self.hp_roll_for(ascension, version) {
            HpRoll::Fixed(v) | HpRoll::Range(v, _) => v,
        }
    }

    /// The midpoint of [`Self::hp_roll`], rounded down: what a spawn of this
    /// species is expected to start with, read WITHOUT rolling anything.
    /// For a scorer forecasting a creature that does not exist yet (the
    /// Axebot a Stock respawn will roll, the Wrigglers an Infested death
    /// will add).
    #[must_use]
    pub fn mean_initial_hp(self, ascension: u8) -> i32 {
        match self.hp_roll(ascension) {
            HpRoll::Fixed(v) => v,
            HpRoll::Range(lo, hi) => lo + (hi - lo) / 2,
        }
    }

    #[must_use]
    pub fn max_initial_hp_for(self, ascension: u8, version: crate::GameVersion) -> i32 {
        match self.hp_roll_for(ascension, version) {
            HpRoll::Fixed(v) | HpRoll::Range(_, v) => v,
        }
    }

    #[must_use]
    pub fn starting_hp_unique(
        self,
        rng: &mut CombatRng,
        taken: &std::collections::HashSet<i32>,
        ascension: u8,
    ) -> i32 {
        self.starting_hp_unique_for(rng, taken, ascension, crate::GameVersion::V0_107_1)
    }

    /// [`Self::starting_hp_unique`] for game build `version`: the same
    /// unique-HP draw over [`Self::hp_roll_for`]'s range.
    #[must_use]
    pub fn starting_hp_unique_for(
        self,
        rng: &mut CombatRng,
        taken: &std::collections::HashSet<i32>,
        ascension: u8,
        version: crate::GameVersion,
    ) -> i32 {
        self.starting_hp_unique_with_bonus_for(rng, taken, ascension, version, 0)
    }

    #[must_use]
    pub fn starting_hp_unique_with_bonus_for(
        self,
        rng: &mut CombatRng,
        taken: &std::collections::HashSet<i32>,
        ascension: u8,
        version: crate::GameVersion,
        bonus: i32,
    ) -> i32 {
        let roll = match self.hp_roll_for(ascension, version) {
            HpRoll::Fixed(v) => HpRoll::Fixed(v + bonus),
            HpRoll::Range(min, max) => HpRoll::Range(min + bonus, max + bonus),
        };
        match roll {
            HpRoll::Fixed(v) => {
                let _ = rng.next_int_exclusive(0, 1);
                v
            }
            HpRoll::Range(min, max) => {
                let candidates: Vec<i32> = (min..=max).filter(|v| !taken.contains(v)).collect();
                if candidates.is_empty() {
                    rng.next_int(min, max)
                } else {
                    let count =
                        i32::try_from(candidates.len()).expect("HP candidate count fits in i32");
                    let idx = rng.next_int_exclusive(0, count);
                    candidates[usize::try_from(idx).expect("NextInt(0, count) is non-negative")]
                }
            }
        }
    }

    #[must_use]
    pub fn finalize_spawn_max_hp(
        self,
        rolled: i32,
        teammate_max_hps: &std::collections::HashSet<i32>,
        ascension: u8,
    ) -> i32 {
        use crate::ascension::{get_value_if_ascension, AscensionLevel::ToughEnemies};
        let (min_hp, max_hp) = match self {
            MonsterKind::DecimillipedeSegment
            | MonsterKind::DecimillipedeSegmentFront
            | MonsterKind::DecimillipedeSegmentMiddle
            | MonsterKind::DecimillipedeSegmentBack => (
                get_value_if_ascension(ascension, ToughEnemies, 46, 40),
                get_value_if_ascension(ascension, ToughEnemies, 52, 46),
            ),
            _ => return rolled,
        };
        let mut hp = if rolled % 2 == 1 { rolled + 1 } else { rolled };
        while teammate_max_hps.contains(&hp) {
            hp += 2;
            if hp > max_hp {
                hp = min_hp;
            }
        }
        hp
    }
}

#[must_use]
pub fn roll_unique_max_hps(
    kinds: &[MonsterKind],
    niche: &mut CombatRng,
    ascension: u8,
) -> Vec<i32> {
    roll_unique_max_hps_for(kinds, niche, ascension, crate::GameVersion::V0_107_1)
}

/// [`roll_unique_max_hps`] for game build `version`: the same two passes over
/// [`MonsterKind::starting_hp_unique_for`]'s per-version ranges.
#[must_use]
pub fn roll_unique_max_hps_for(
    kinds: &[MonsterKind],
    niche: &mut CombatRng,
    ascension: u8,
    version: crate::GameVersion,
) -> Vec<i32> {
    use std::collections::HashSet;
    // Pass 1: raw rolls, side-wide exclusion of prior creatures' RAW MaxHp.
    let mut taken_raw: HashSet<i32> = HashSet::new();
    let raws: Vec<i32> = kinds
        .iter()
        .map(|&kind| {
            let r = kind.starting_hp_unique_for(niche, &taken_raw, ascension, version);
            taken_raw.insert(r);
            r
        })
        .collect();
    let mut finals = raws.clone();
    for i in 0..kinds.len() {
        let teammates: HashSet<i32> = finals
            .iter()
            .enumerate()
            .filter(|&(j, _)| j != i)
            .map(|(_, &v)| v)
            .collect();
        finals[i] = kinds[i].finalize_spawn_max_hp(raws[i], &teammates, ascension);
    }
    finals
}

impl MonsterKind {
    #[must_use]
    pub fn on_spawn_self_buff_deadly(self, power: crate::powers::PowerKind) -> Option<i32> {
        use crate::powers::PowerKind;
        match (self, power) {
            (MonsterKind::CorpseSlug, PowerKind::Ravenous) => Some(5),
            (MonsterKind::TestSubject, PowerKind::Enrage) => Some(3),
            (MonsterKind::InfestedPrism, PowerKind::VitalSpark) => Some(3),
            _ => None,
        }
    }

    #[must_use]
    pub fn on_spawn_self_buff_deadly_for(
        self,
        power: crate::powers::PowerKind,
        version: crate::GameVersion,
    ) -> Option<i32> {
        use crate::powers::PowerKind;
        if version >= crate::GameVersion::V0_111_0 {
            if let (MonsterKind::GlobeHead, PowerKind::Galvanic) = (self, power) {
                return Some(8);
            }
        }
        self.on_spawn_self_buff_deadly(power)
    }

    #[must_use]
    pub fn on_spawn_self_buff_tough(self, power: crate::powers::PowerKind) -> Option<i32> {
        use crate::powers::PowerKind;
        match (self, power) {
            (MonsterKind::TerrorEel, PowerKind::Shriek) => Some(75),
            (MonsterKind::PhantasmalGardener, PowerKind::Skittish) => Some(7),
            (MonsterKind::Vantom, PowerKind::Slippery) => Some(9),
            (MonsterKind::FrogKnight, PowerKind::Plating) => Some(19),
            (MonsterKind::SlumberingBeetle, PowerKind::Plating) => Some(18),
            (MonsterKind::SewerClam, PowerKind::Plating) => Some(9),
            (MonsterKind::LouseProgenitor, PowerKind::CurlUp) => Some(18),
            _ => None,
        }
    }

    #[must_use]
    pub fn on_spawn_self_buff_amount(
        self,
        power: crate::powers::PowerKind,
        base: i32,
        ascension: u8,
        version: crate::GameVersion,
    ) -> i32 {
        use crate::ascension::AscensionLevel::{DeadlyEnemies, ToughEnemies};
        if ascension >= DeadlyEnemies as u8 {
            if let Some(v) = self.on_spawn_self_buff_deadly_for(power, version) {
                return v;
            }
        }
        if ascension >= ToughEnemies as u8 {
            if let Some(v) = self.on_spawn_self_buff_tough(power) {
                return v;
            }
        }
        base
    }

    #[must_use]
    pub fn on_spawn_self_buffs(self) -> &'static [(crate::powers::PowerKind, i32)] {
        use crate::powers::PowerKind;
        match self {

            MonsterKind::PhrogParasite => &[(PowerKind::Infested, 4)],
            MonsterKind::Vantom => &[(PowerKind::Slippery, 8)],
            MonsterKind::BygoneEffigy => &[(PowerKind::Slow, 1)],
            MonsterKind::EyeWithTeeth => &[(PowerKind::Illusion, 1), (PowerKind::Minion, 1)],
            MonsterKind::Byrdonis => &[(PowerKind::Territorial, 1)],
            MonsterKind::TerrorEel => &[(PowerKind::Shriek, 70)],
            MonsterKind::MechaKnight => &[(PowerKind::Artifact, 3)],
            MonsterKind::TestSubject => &[(PowerKind::Adaptable, 1), (PowerKind::Enrage, 2)],
            MonsterKind::Axebot => &[(PowerKind::Stock, 2)],
            MonsterKind::FrogKnight => &[(PowerKind::Plating, 15)],
            MonsterKind::SewerClam => &[(PowerKind::Plating, 8)],
            MonsterKind::BattleFriendV1 => &[(PowerKind::BattlewornDummyTimeLimit, 3)],
            MonsterKind::BattleFriendV2 => &[(PowerKind::BattlewornDummyTimeLimit, 3)],
            MonsterKind::BattleFriendV3 => &[(PowerKind::BattlewornDummyTimeLimit, 3)],
            MonsterKind::TorchHeadAmalgam => &[(PowerKind::Minion, 1)],
            MonsterKind::Rocket => &[(PowerKind::BackAttackRight, 1), (PowerKind::CrabRage, 1)],
            MonsterKind::Chomper => &[(PowerKind::Artifact, 2)],
            MonsterKind::CubexConstruct => &[(PowerKind::Artifact, 1)],
            MonsterKind::PunchConstruct => &[(PowerKind::Artifact, 1)],
            MonsterKind::Inklet => &[(PowerKind::Slippery, 1)],
            MonsterKind::GlobeHead => &[(PowerKind::Galvanic, 6)],
            MonsterKind::SlumberingBeetle => &[(PowerKind::Plating, 15), (PowerKind::Slumber, 3)],
            MonsterKind::Entomancer => &[(PowerKind::PersonalHive, 1)],
            MonsterKind::ThievingHopper => &[(PowerKind::EscapeArtist, 5)],
            MonsterKind::Zapbot => &[(PowerKind::HighVoltage, 2)],
            MonsterKind::Exoskeleton => &[(PowerKind::HardToKill, 9)],
            MonsterKind::InfestedPrism => &[(PowerKind::VitalSpark, 2)],
            MonsterKind::FossilStalker => &[(PowerKind::Suck, 3)],
            MonsterKind::BowlbugRock => &[(PowerKind::Imbalanced, 1)],
            MonsterKind::DecimillipedeSegment
            | MonsterKind::DecimillipedeSegmentFront
            | MonsterKind::DecimillipedeSegmentMiddle
            | MonsterKind::DecimillipedeSegmentBack => &[(PowerKind::Reattach, 25)],
            MonsterKind::SkulkingColony => &[(PowerKind::HardenedShell, 20)],
            MonsterKind::LouseProgenitor => &[(PowerKind::CurlUp, 14)],
            MonsterKind::PhantasmalGardener => &[(PowerKind::Skittish, 6)],
            MonsterKind::CorpseSlug => &[(PowerKind::Ravenous, 4)],
            MonsterKind::TheLost => &[(PowerKind::PossessStrength, 1)],
            MonsterKind::ScrollOfBiting => &[(PowerKind::PaperCuts, 2)],
            MonsterKind::MysteriousKnight => &[(PowerKind::Strength, 6), (PowerKind::Plating, 6)],
            MonsterKind::Crusher => &[(PowerKind::BackAttackLeft, 1), (PowerKind::CrabRage, 1)],
            MonsterKind::LivingShield => &[(PowerKind::Rampart, 25)],
            MonsterKind::LagavulinMatriarch => &[(PowerKind::Plating, 12), (PowerKind::Asleep, 3)],
            MonsterKind::Parafright => &[(PowerKind::Illusion, 1), (PowerKind::Minion, 1)],
            MonsterKind::GremlinMerc => &[(PowerKind::Surprise, 1), (PowerKind::Thievery, 20)],
            MonsterKind::TheAdversaryMkTwo => &[(PowerKind::Artifact, 1)],
            MonsterKind::TheAdversaryMkThree => &[(PowerKind::Artifact, 2)],
            MonsterKind::KinFollower => &[(PowerKind::Minion, 1)],
            MonsterKind::GasBomb => &[(PowerKind::Minion, 1)],
            MonsterKind::TheForgotten => &[(PowerKind::PossessSpeed, 1)],
            MonsterKind::Aeonglass => {
                &[(PowerKind::WitheringPresence, 6), (PowerKind::Artifact, 3)]
            }
            _ => &[],
        }
    }

    #[must_use]
    pub fn on_spawn_opponent_debuffs(self) -> &'static [(crate::powers::PowerKind, i32)] {
        use crate::powers::PowerKind;
        match self {
            MonsterKind::Rocket => &[(PowerKind::Surrounded, 1)],
            // Aeonglass's WitheringPresence is monster-owned (see
            // `on_spawn_self_buffs`), NOT an opponent debuff.
            _ => &[],
        }
    }

    #[must_use]
    pub fn on_spawn_block(self) -> i32 {
        match self {
            MonsterKind::CubexConstruct => 13,
            _ => 0,
        }
    }

    #[must_use]
    pub fn recommended_rollout_depth(self) -> Option<u32> {
        match self {
            MonsterKind::Vantom => Some(50),
            _ => None,
        }
    }

    #[must_use]
    #[allow(clippy::unused_self)]
    pub fn roll_intent(self, _rng: &mut CombatRng, _history: IntentHistory) -> Intent {
        Intent::Attack { damage: 5 }
    }
}

// ---------------------------------------------------------------------------
// Intent — first-class enum mirroring Python's IntentType + damage/hits
// ---------------------------------------------------------------------------

pub mod test_subject {
    pub const FIRST_FORM_HP: i32 = 100;
    pub const SECOND_FORM_HP: i32 = 200;
    pub const SECOND_FORM_HP_TOUGH: i32 = 212;
    pub const THIRD_FORM_HP: i32 = 300;
    pub const THIRD_FORM_HP_TOUGH: i32 = 313;

    #[must_use]
    pub fn second_form_hp(ascension: u8) -> i32 {
        crate::ascension::get_value_if_ascension(
            ascension,
            crate::ascension::AscensionLevel::ToughEnemies,
            SECOND_FORM_HP_TOUGH,
            SECOND_FORM_HP,
        )
    }

    #[must_use]
    pub fn third_form_hp(ascension: u8) -> i32 {
        crate::ascension::get_value_if_ascension(
            ascension,
            crate::ascension::AscensionLevel::ToughEnemies,
            THIRD_FORM_HP_TOUGH,
            THIRD_FORM_HP,
        )
    }


    pub const MULTI_CLAW_DAMAGE: i32 = 10;
    pub const BASE_MULTI_CLAW_COUNT: i32 = 3;

    // ── Phase-1 / phase-3 attack damage (sts2-rs-9o3gh) ────────────

    pub const BITE_DAMAGE: i32 = 20;
    pub const SKULL_BASH_DAMAGE: i32 = 14;
    pub const PHASE3_LACERATE_DAMAGE: i32 = 10;
    pub const BIG_POUNCE_DAMAGE: i32 = 45;
    pub const BURNING_GROWL_BURN_COUNT: i32 = 3;

    pub const BURNING_GROWL_BURN_COUNT_DEADLY: i32 = 5;

    pub const BURNING_GROWL_STRENGTH: i32 = 2;
    /// A9 `BurningGrowlStrengthGain`. See [`BURNING_GROWL_STRENGTH`].
    pub const BURNING_GROWL_STRENGTH_DEADLY: i32 = 3;


    pub const PAINFUL_STABS_AMOUNT: i32 = 1;
    pub const NEMESIS_AMOUNT: i32 = 1;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Intent {
    Attack { damage: i32 },
    MultiAttack { damage: i32, hits: u8 },
    Defend { block: i32 },
    Buff {
        kind: crate::powers::PowerKind,
        amount: i32,
    },
    Debuff {
        kind: crate::powers::PowerKind,
        amount: i32,
    },
    DebuffStrong,
    Sleep,
    Stun,
    StatusCard,
    Unknown,
    Summon,
    Heal,
    DeathBlow { damage: i32 },
    Escape,
}

impl Intent {
    /// Python `IntentType.<self>.name` exactly. Used by the parity
    /// exporter's `enemy_data["intent"]` field
    /// (`bridge_replay.py:337`).
    #[must_use]
    pub const fn python_name(self) -> &'static str {
        match self {
            Intent::Attack { .. } => "ATTACK",
            Intent::MultiAttack { .. } => "MULTI_ATTACK",
            Intent::Defend { .. } => "DEFEND",
            Intent::Buff { .. } => "BUFF",
            Intent::Debuff { .. } => "DEBUFF",
            Intent::DebuffStrong => "DEBUFF_STRONG",
            Intent::Sleep => "SLEEP",
            Intent::Stun => "STUN",
            Intent::StatusCard => "STATUS_CARD",
            Intent::Unknown => "UNKNOWN",
            Intent::Summon => "SUMMON",
            Intent::Heal => "HEAL",
            Intent::DeathBlow { .. } => "DEATH_BLOW",
            Intent::Escape => "ESCAPE",
        }
    }

    /// Damage component for the parity exporter's `intent_damage` field.
    /// Mirrors Python `Intent.damage` default of 0 for non-attack moves
    /// (`intents.py:15`).
    #[must_use]
    pub const fn damage(self) -> i32 {
        match self {
            Intent::Attack { damage }
            | Intent::MultiAttack { damage, .. }
            | Intent::DeathBlow { damage } => damage,
            _ => 0,
        }
    }

    /// Hit count for the parity exporter's `intent_hits` field. Mirrors
    /// Python `Intent.hits` default of 1 (`intents.py:16`).
    #[must_use]
    pub const fn hits(self) -> u8 {
        match self {
            Intent::MultiAttack { hits, .. } => hits,
            _ => 1,
        }
    }

    /// Discriminant tag — used by [`IntentHistory::last_kind`] to enforce
    /// "no two attacks in a row" / repeat-limit rules without the caller
    /// having to destructure the inner damage/hits fields.
    #[must_use]
    pub const fn kind(self) -> IntentKindTag {
        match self {
            Intent::Attack { .. } => IntentKindTag::Attack,
            Intent::MultiAttack { .. } => IntentKindTag::MultiAttack,
            Intent::Defend { .. } => IntentKindTag::Defend,
            Intent::Buff { .. } => IntentKindTag::Buff,
            Intent::Debuff { .. } => IntentKindTag::Debuff,
            Intent::DebuffStrong => IntentKindTag::DebuffStrong,
            Intent::Sleep => IntentKindTag::Sleep,
            Intent::Stun => IntentKindTag::Stun,
            Intent::StatusCard => IntentKindTag::StatusCard,
            Intent::Unknown => IntentKindTag::Unknown,
            Intent::Summon => IntentKindTag::Summon,
            Intent::Heal => IntentKindTag::Heal,
            Intent::DeathBlow { .. } => IntentKindTag::DeathBlow,
            Intent::Escape => IntentKindTag::Escape,
        }
    }
}

/// Variant tag for [`IntentHistory::last_kind`]. Strips the inner data so
/// the history struct stays POD-`Copy` and small.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum IntentKindTag {
    Attack,
    MultiAttack,
    Defend,
    Buff,
    Debuff,
    DebuffStrong,
    Sleep,
    Stun,
    StatusCard,
    Unknown,
    /// Companion of [`Intent::Summon`]. Bead `sts2-rs-47p5`.
    Summon,
    /// Companion of [`Intent::Heal`]. Bead `sts2-rs-va5r`.
    Heal,
    /// Companion of [`Intent::DeathBlow`]. Bead `sts2-rs-f99e7`.
    DeathBlow,
    /// Companion of [`Intent::Escape`]. Bead `sts2-rs-8f336`.
    Escape,
}

// ---------------------------------------------------------------------------
// IntentHistory — per-monster move-history state for repeat-limit rules
// ---------------------------------------------------------------------------

/// Per-monster intent-roll history. Used by the Phase-5 DSL state
/// machine to enforce repeat-limit rules ("no two attacks in a row",
/// "max 2 bites in a row", …).
///
/// Kept POD-`Copy` so callers can stash one in the per-enemy state without
/// dynamic allocation. `consecutive` tracks how many times in a row the
/// same `last_kind` has fired.
///
/// Mirrors Python's `MoveRepeatType::CAN_REPEAT_X_TIMES` /
/// `CANNOT_REPEAT` semantics
/// (`sts2_env/core/enums.py:174-178`,
/// `sts2_env/monsters/state_machine.py::RandomBranchState`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct IntentHistory {
    /// The previous intent's variant tag, if any. `None` on turn 0.
    pub last_kind: Option<IntentKindTag>,
    /// How many turns in a row `last_kind` has fired. `0` if `last_kind`
    /// is `None`; `1` if this is the first turn it fired.
    pub consecutive: u8,
    /// Zero-indexed turn count. Caller increments after each roll.
    pub turn_index: u32,
}

impl IntentHistory {
    /// Construct a fresh history for an enemy that has not yet rolled.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            last_kind: None,
            consecutive: 0,
            turn_index: 0,
        }
    }

    /// Record that `intent` just fired. Increments `consecutive` if the
    /// kind tag matches the previous one, otherwise resets to 1.
    /// `turn_index` advances by 1.
    pub fn record(&mut self, intent: Intent) {
        let tag = intent.kind();
        if self.last_kind == Some(tag) {
            self.consecutive = self.consecutive.saturating_add(1);
        } else {
            self.consecutive = 1;
        }
        self.last_kind = Some(tag);
        self.turn_index = self.turn_index.saturating_add(1);
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::powers::PowerKind;

    #[test]
    fn on_spawn_ascension_tables_target_spawned_powers() {
        let mut rows = 0;
        for &kind in MonsterKind::ALL_KNOWN {
            for &power in PowerKind::all() {
                let tough = kind.on_spawn_self_buff_tough(power);
                let deadly = crate::GameVersion::ALL
                    .iter()
                    .find_map(|&v| kind.on_spawn_self_buff_deadly_for(power, v));
                if tough.is_none() && deadly.is_none() {
                    continue;
                }
                rows += 1;
                assert!(
                    tough.is_none() || deadly.is_none(),
                    "{kind:?} {power:?} is in both the A8 and the A9 table"
                );
                let Some(&(_, base)) = kind.on_spawn_self_buffs().iter().find(|(p, _)| *p == power)
                else {
                    panic!("{kind:?} {power:?} has an override but no on-spawn row");
                };
                let scaled = tough.or(deadly).unwrap();
                assert_ne!(
                    scaled, base,
                    "{kind:?} {power:?} override equals the A0 amount"
                );
            }
        }
        // 7 ToughEnemies rows + CorpseSlug, TestSubject, InfestedPrism and
        // GlobeHead (v0.111.0) at A9.
        assert_eq!(rows, 11, "override rows seen");
    }
    fn rng() -> crate::dotnet_rng::Rng {
        crate::dotnet_rng::Rng::new(0)
    }

    #[test]
    fn mecha_knight_on_spawn_grants_artifact_three() {
        use crate::powers::PowerKind;
        assert_eq!(
            MonsterKind::MechaKnight.on_spawn_self_buffs(),
            &[(PowerKind::Artifact, 3)],
            "MechaKnight must gain Artifact(3) on spawn"
        );
    }

    #[test]
    fn normal_monsters_on_spawn_artifact_and_slippery() {
        use crate::powers::PowerKind;
        let cases = [
            (MonsterKind::Chomper, PowerKind::Artifact, 2),
            (MonsterKind::CubexConstruct, PowerKind::Artifact, 1),
            (MonsterKind::PunchConstruct, PowerKind::Artifact, 1),
            (MonsterKind::Inklet, PowerKind::Slippery, 1),
        ];
        for (kind, power, amount) in cases {
            assert_eq!(
                kind.on_spawn_self_buffs(),
                &[(power, amount)],
                "{kind:?} on-spawn power mismatch"
            );
        }
    }

    #[test]
    fn jj9gv_on_spawn_self_buffs_match_csharp() {
        use crate::powers::PowerKind;
        assert_eq!(
            MonsterKind::TheLost.on_spawn_self_buffs(),
            &[(PowerKind::PossessStrength, 1)]
        );
        assert_eq!(
            MonsterKind::ScrollOfBiting.on_spawn_self_buffs(),
            &[(PowerKind::PaperCuts, 2)]
        );
        assert_eq!(
            MonsterKind::MysteriousKnight.on_spawn_self_buffs(),
            &[(PowerKind::Strength, 6), (PowerKind::Plating, 6)],
            "Strength(6) before Plating(6), matching C# apply order"
        );
    }

    #[test]
    fn arn7n_on_spawn_self_buffs_match_csharp() {
        use crate::powers::PowerKind;
        assert_eq!(
            MonsterKind::Crusher.on_spawn_self_buffs(),
            &[(PowerKind::BackAttackLeft, 1), (PowerKind::CrabRage, 1)],
            "BackAttackLeft(1) before CrabRage(1), matching C# apply order"
        );
        assert_eq!(
            MonsterKind::LivingShield.on_spawn_self_buffs(),
            &[(PowerKind::Rampart, 25)]
        );
        assert_eq!(
            MonsterKind::Rocket.on_spawn_opponent_debuffs(),
            &[(PowerKind::Surrounded, 1)],
            "Rocket surrounds the player on spawn"
        );
        assert!(
            MonsterKind::Crusher.on_spawn_opponent_debuffs().is_empty(),
            "non-Rocket monsters have no opponent-targeted spawn powers"
        );
        assert_eq!(
            MonsterKind::LagavulinMatriarch.on_spawn_self_buffs(),
            &[(PowerKind::Plating, 12), (PowerKind::Asleep, 3)],
            "Plating(12) before Asleep(3), matching C# apply order"
        );
    }

    #[test]
    fn tfsj5_on_spawn_self_buffs_match_csharp() {
        use crate::powers::PowerKind;
        assert_eq!(
            MonsterKind::Parafright.on_spawn_self_buffs(),
            &[(PowerKind::Illusion, 1), (PowerKind::Minion, 1)]
        );
        assert_eq!(
            MonsterKind::GremlinMerc.on_spawn_self_buffs(),
            &[(PowerKind::Surprise, 1), (PowerKind::Thievery, 20)],
            "Surprise(1) before Thievery(20), matching C# apply order"
        );
        assert_eq!(
            MonsterKind::TheAdversaryMkTwo.on_spawn_self_buffs(),
            &[(PowerKind::Artifact, 1)]
        );
        assert_eq!(
            MonsterKind::TheAdversaryMkThree.on_spawn_self_buffs(),
            &[(PowerKind::Artifact, 2)]
        );
    }

    /// `sts2-rs-qw18q`: on-spawn MinionPower for minions reached via the
    /// auto-buffing `spawn_enemy` path (KinFollower encounter-placed,
    /// GasBomb via LivingFog BLOAT). Fabricator bots are excluded — they
    /// apply Minion manually in their summon effect.
    #[test]
    fn qw18q_on_spawn_minion_power_match_csharp() {
        use crate::powers::PowerKind;
        assert_eq!(
            MonsterKind::KinFollower.on_spawn_self_buffs(),
            &[(PowerKind::Minion, 1)]
        );
        assert_eq!(
            MonsterKind::GasBomb.on_spawn_self_buffs(),
            &[(PowerKind::Minion, 1)]
        );
    }

    #[test]
    fn u278v_the_forgotten_on_spawn_possess_speed_and_hp() {
        use crate::powers::PowerKind;
        assert_eq!(
            MonsterKind::TheForgotten.on_spawn_self_buffs(),
            &[(PowerKind::PossessSpeed, 1)]
        );
        assert_eq!(
            MonsterKind::TheForgotten.hp_roll(0),
            HpRoll::Range(106, 106),
            "C# MinInitialHp = MaxInitialHp = 106"
        );
    }

    #[test]
    fn g3vq4_monster_hp_matches_csharp() {
        let cases = [
            (MonsterKind::SpectralKnight, 93, 93),
            (MonsterKind::Crusher, 209, 209),
            (MonsterKind::TheLost, 93, 93),
            (MonsterKind::ScrollOfBiting, 30, 37),
            // sts2-rs-32pq0 (batch 2)
            (MonsterKind::MagiKnight, 82, 82),
            (MonsterKind::Rocket, 199, 199),
            // sts2-rs-brxpe (act2)
            (MonsterKind::Nibbit, 42, 46),
            // sts2-rs-4nv5r (act2/shared batch 3)
            (MonsterKind::LouseProgenitor, 134, 136),
            (MonsterKind::SlumberingBeetle, 86, 86),
            (MonsterKind::HauntedShip, 63, 63),
            (MonsterKind::PhantasmalGardener, 26, 31),
            (MonsterKind::DecimillipedeSegment, 40, 46),
            // sts2-rs-rbtn9
            (MonsterKind::Ovicopter, 124, 130),
            // sts2-rs-1k2w9 (Decimillipede trio inherits DecimillipedeSegment)
            (MonsterKind::DecimillipedeSegmentFront, 40, 46),
            (MonsterKind::DecimillipedeSegmentMiddle, 40, 46),
            (MonsterKind::DecimillipedeSegmentBack, 40, 46),
            // sts2-rs-hg6yy (act1_underdocks batch 4)
            (MonsterKind::SludgeSpinner, 37, 39),
            (MonsterKind::Toadpole, 21, 25),
            (MonsterKind::SneakyGremlin, 10, 14),
            (MonsterKind::GasBomb, 7, 7),
            (MonsterKind::SewerClam, 56, 56),
            (MonsterKind::SkulkingColony, 75, 75),
            (MonsterKind::SoulFysh, 211, 211),
            (MonsterKind::ThievingHopper, 79, 79),
            (MonsterKind::Tunneler, 87, 87),
            (MonsterKind::HunterKiller, 121, 121),
            (MonsterKind::TheObscura, 123, 123),
            (MonsterKind::InfestedPrism, 161, 161),
            // sts2-rs-odxkd; `…wb8lk.11`: v0.107.1 261 (was 266)
            (MonsterKind::SlimedBerserker, 261, 261),
        ];
        for (kind, lo, hi) in cases {
            assert_eq!(kind.hp_roll(0), HpRoll::Range(lo, hi), "{kind:?} HP");
        }
    }

    #[test]
    fn fuzzy_wurm_crawler_hp_scales_at_ascension_8() {
        use MonsterKind::FuzzyWurmCrawler as Wurm;
        assert_eq!(Wurm.hp_roll(0), HpRoll::Range(55, 57), "A0 base HP");
        assert_eq!(
            Wurm.hp_roll(7),
            HpRoll::Range(55, 57),
            "A7 below ToughEnemies"
        );
        assert_eq!(
            Wurm.hp_roll(8),
            HpRoll::Range(58, 59),
            "A8 activates ToughEnemies"
        );
        assert_eq!(
            Wurm.hp_roll(10),
            HpRoll::Range(58, 59),
            "A10 keeps scaled HP"
        );
    }

    #[test]
    fn hp_tough_enemies_scaling_matches_csharp() {
        let cases: &[(MonsterKind, i32, i32, i32, i32)] = &[
            (MonsterKind::AssassinRubyRaider, 18, 23, 19, 24),
            (MonsterKind::AxeRubyRaider, 20, 22, 21, 23),
            (MonsterKind::Axebot, 70, 78, 76, 86),
            (MonsterKind::BowlbugEgg, 21, 22, 23, 24),
            (MonsterKind::BowlbugNectar, 35, 38, 36, 39),
            (MonsterKind::BowlbugRock, 45, 48, 46, 49),
            (MonsterKind::BowlbugSilk, 40, 43, 41, 44),
            (MonsterKind::BruteRubyRaider, 30, 33, 31, 34),
            (MonsterKind::BygoneEffigy, 127, 127, 132, 132),
            (MonsterKind::Byrdonis, 81, 84, 90, 90),
            (MonsterKind::CalcifiedCultist, 38, 41, 39, 42),
            (MonsterKind::CeremonialBeast, 252, 252, 262, 262),
            (MonsterKind::Chomper, 60, 64, 63, 67),
            (MonsterKind::CorpseSlug, 25, 27, 27, 29),
            (MonsterKind::CrossbowRubyRaider, 18, 21, 19, 22),
            (MonsterKind::Crusher, 209, 209, 219, 219),
            (MonsterKind::CubexConstruct, 65, 65, 70, 70),
            (MonsterKind::DampCultist, 51, 53, 52, 54),
            (MonsterKind::DecimillipedeSegment, 40, 46, 46, 52),
            (MonsterKind::DecimillipedeSegmentFront, 40, 46, 46, 52),
            (MonsterKind::DecimillipedeSegmentMiddle, 40, 46, 46, 52),
            (MonsterKind::DecimillipedeSegmentBack, 40, 46, 46, 52),
            (MonsterKind::DenseVegetationWriggler, 17, 21, 18, 22),
            (MonsterKind::DevotedSculptor, 162, 162, 172, 172),
            (MonsterKind::Aeonglass, 512, 512, 535, 535),
            (MonsterKind::Entomancer, 145, 145, 155, 155),
            (MonsterKind::Exoskeleton, 24, 28, 25, 29),
            (MonsterKind::Fabricator, 150, 150, 155, 155),
            (MonsterKind::FakeMerchantMonster, 165, 165, 175, 175),
            (MonsterKind::FatGremlin, 13, 17, 14, 18),
            (MonsterKind::FlailKnight, 101, 101, 108, 108),
            (MonsterKind::Flyconid, 47, 49, 51, 53),
            (MonsterKind::Fogmog, 74, 74, 78, 78),
            (MonsterKind::FossilStalker, 51, 53, 54, 56),
            (MonsterKind::FrogKnight, 191, 191, 199, 199),
            (MonsterKind::FuzzyWurmCrawler, 55, 57, 58, 59),
            (MonsterKind::GasBomb, 7, 7, 8, 8),
            (MonsterKind::GlobeHead, 148, 148, 158, 158),
            (MonsterKind::GremlinMerc, 47, 49, 51, 53),
            (MonsterKind::Guardbot, 16, 20, 17, 21),
            (MonsterKind::HauntedShip, 63, 63, 67, 67),
            (MonsterKind::HunterKiller, 121, 121, 126, 126),
            (MonsterKind::InfestedPrism, 161, 161, 171, 171),
            (MonsterKind::Inklet, 11, 17, 12, 18),
            (MonsterKind::KinFollower, 58, 59, 62, 63),
            (MonsterKind::KinPriest, 190, 190, 199, 199),
            (MonsterKind::KnowledgeDemon, 379, 379, 399, 399),
            (MonsterKind::LagavulinMatriarch, 222, 222, 233, 233),
            (MonsterKind::LeafSlimeM, 32, 35, 33, 36),
            (MonsterKind::LeafSlimeS, 11, 15, 12, 16),
            (MonsterKind::LivingFog, 80, 80, 82, 82),
            (MonsterKind::LivingShield, 55, 55, 65, 65),
            (MonsterKind::LouseProgenitor, 134, 136, 138, 141),
            (MonsterKind::MagiKnight, 82, 82, 89, 89),
            (MonsterKind::Mawler, 72, 72, 76, 76),
            (MonsterKind::MechaKnight, 300, 300, 320, 320),
            (MonsterKind::MysteriousKnight, 101, 101, 108, 108),
            (MonsterKind::MysteriousKnight, 101, 101, 108, 108),
            (MonsterKind::Myte, 61, 67, 64, 69),
            (MonsterKind::Nibbit, 42, 46, 44, 48),
            (MonsterKind::Noisebot, 18, 23, 19, 24),
            (MonsterKind::Ovicopter, 124, 130, 126, 132),
            (MonsterKind::OwlMagistrate, 231, 231, 247, 247),
            (MonsterKind::PhantasmalGardener, 26, 31, 27, 32),
            (MonsterKind::PhrogParasite, 61, 64, 66, 68),
            (MonsterKind::PunchConstruct, 55, 55, 60, 60),
            (MonsterKind::Queen, 400, 400, 419, 419),
            (MonsterKind::Rocket, 199, 199, 209, 209),
            (MonsterKind::ScrollOfBiting, 30, 37, 33, 39),
            (MonsterKind::Seapunk, 44, 46, 47, 49),
            (MonsterKind::SewerClam, 56, 56, 58, 58),
            (MonsterKind::ShrinkerBeetle, 38, 40, 40, 42),
            (MonsterKind::SkulkingColony, 75, 75, 80, 80),
            (MonsterKind::SlimedBerserker, 261, 261, 281, 281),
            (MonsterKind::SlitheringStrangler, 53, 55, 54, 56),
            (MonsterKind::SludgeSpinner, 37, 39, 41, 42),
            (MonsterKind::SlumberingBeetle, 86, 86, 89, 89),
            (MonsterKind::SnappingJaxfruit, 31, 33, 34, 36),
            (MonsterKind::SneakyGremlin, 10, 14, 11, 15),
            (MonsterKind::SoulFysh, 211, 211, 221, 221),
            (MonsterKind::SoulNexus, 234, 234, 254, 254),
            (MonsterKind::SpectralKnight, 93, 93, 97, 97),
            (MonsterKind::SpinyToad, 116, 119, 121, 124),
            (MonsterKind::Stabbot, 18, 23, 19, 24),
            (MonsterKind::TerrorEel, 140, 140, 150, 150),
            (MonsterKind::TestSubject, 100, 100, 111, 111),
            (MonsterKind::TheForgotten, 106, 106, 111, 111),
            (MonsterKind::TheInsatiable, 321, 321, 341, 341),
            (MonsterKind::TheLost, 93, 93, 99, 99),
            (MonsterKind::TheObscura, 123, 123, 129, 129),
            (MonsterKind::ThievingHopper, 79, 79, 84, 84),
            (MonsterKind::Toadpole, 21, 25, 22, 26),
            (MonsterKind::TorchHeadAmalgam, 199, 199, 211, 211),
            (MonsterKind::ToughEgg, 14, 18, 15, 19),
            (MonsterKind::TrackerRubyRaider, 21, 25, 22, 26),
            (MonsterKind::Tunneler, 87, 87, 92, 92),
            (MonsterKind::TwigSlimeM, 26, 28, 27, 29),
            (MonsterKind::TwigSlimeS, 7, 11, 8, 12),
            (MonsterKind::TwoTailedRat, 17, 21, 18, 22),
            (MonsterKind::Vantom, 173, 173, 183, 183),
            (MonsterKind::VineShambler, 61, 61, 64, 64),
            (MonsterKind::WaterfallGiant, 240, 240, 250, 250),
            (MonsterKind::Wriggler, 17, 21, 18, 22),
            (MonsterKind::Zapbot, 18, 23, 19, 24),
        ];
        for (kind, blo, bhi, tlo, thi) in cases.iter().copied() {
            assert_eq!(
                kind.hp_roll(0),
                HpRoll::Range(blo, bhi),
                "{kind:?} A0 base HP"
            );
            assert_eq!(
                kind.hp_roll(7),
                HpRoll::Range(blo, bhi),
                "{kind:?} A7 below ToughEnemies"
            );
            assert_eq!(
                kind.hp_roll(8),
                HpRoll::Range(tlo, thi),
                "{kind:?} A8 ToughEnemies HP"
            );
        }
        assert_eq!(
            MonsterKind::TurretOperator.hp_roll(0),
            HpRoll::Fixed(41),
            "TurretOperator A0"
        );
        assert_eq!(
            MonsterKind::TurretOperator.hp_roll(8),
            HpRoll::Fixed(51),
            "TurretOperator A8 ToughEnemies"
        );
    }

    #[test]
    fn rop3f_on_spawn_self_buffs_match_csharp() {
        use crate::powers::PowerKind;
        assert_eq!(
            MonsterKind::GlobeHead.on_spawn_self_buffs(),
            &[(PowerKind::Galvanic, 6)]
        );
        assert_eq!(
            MonsterKind::SlumberingBeetle.on_spawn_self_buffs(),
            &[(PowerKind::Plating, 15), (PowerKind::Slumber, 3)],
            "Plating(15) before Slumber(3), matching C# apply order"
        );
        assert_eq!(
            MonsterKind::Entomancer.on_spawn_self_buffs(),
            &[(PowerKind::PersonalHive, 1)]
        );
        assert_eq!(
            MonsterKind::ThievingHopper.on_spawn_self_buffs(),
            &[(PowerKind::EscapeArtist, 5)]
        );
        assert_eq!(
            MonsterKind::Zapbot.on_spawn_self_buffs(),
            &[(PowerKind::HighVoltage, 2)]
        );
        assert_eq!(
            MonsterKind::Exoskeleton.on_spawn_self_buffs(),
            &[(PowerKind::HardToKill, 9)]
        );
        assert_eq!(
            MonsterKind::InfestedPrism.on_spawn_self_buffs(),
            &[(PowerKind::VitalSpark, 2)]
        );
        // batch 2
        assert_eq!(
            MonsterKind::FossilStalker.on_spawn_self_buffs(),
            &[(PowerKind::Suck, 3)]
        );
        assert_eq!(
            MonsterKind::BowlbugRock.on_spawn_self_buffs(),
            &[(PowerKind::Imbalanced, 1)]
        );
        assert_eq!(
            MonsterKind::DecimillipedeSegment.on_spawn_self_buffs(),
            &[(PowerKind::Reattach, 25)]
        );
        for k in [
            MonsterKind::DecimillipedeSegmentFront,
            MonsterKind::DecimillipedeSegmentMiddle,
            MonsterKind::DecimillipedeSegmentBack,
        ] {
            assert_eq!(k.on_spawn_self_buffs(), &[(PowerKind::Reattach, 25)]);
        }
        assert_eq!(
            MonsterKind::SkulkingColony.on_spawn_self_buffs(),
            &[(PowerKind::HardenedShell, 20)]
        );
        assert_eq!(
            MonsterKind::LouseProgenitor.on_spawn_self_buffs(),
            &[(PowerKind::CurlUp, 14)]
        );
        assert_eq!(
            MonsterKind::PhantasmalGardener.on_spawn_self_buffs(),
            &[(PowerKind::Skittish, 6)]
        );
        assert_eq!(
            MonsterKind::CorpseSlug.on_spawn_self_buffs(),
            &[(PowerKind::Ravenous, 4)]
        );
    }

    /// `sts2-rs-t6sh2`: with nothing taken in range, `starting_hp_unique`
    /// must return the *identical* value to `starting_hp` off the same RNG
    /// cursor (both compute `min + floor(sample * (max-min+1))`). This is
    /// what keeps single / distinct-kind encounters bit-identical.
    #[test]
    fn starting_hp_unique_matches_starting_hp_when_nothing_taken() {
        let empty = std::collections::HashSet::new();
        for kind in [
            MonsterKind::LeafSlimeS,
            MonsterKind::Inklet,
            MonsterKind::Byrdonis,
            MonsterKind::Nibbit, // range-HP species (42..=46): both paths roll identically
        ] {
            let mut a = rng();
            let mut b = rng();
            assert_eq!(
                kind.starting_hp(&mut a, 0),
                kind.starting_hp_unique(&mut b, &empty, 0),
                "{kind:?}: unique-with-empty-taken must equal plain starting_hp"
            );
        }
    }

    #[test]
    fn starting_hp_unique_excludes_taken_values() {
        let mut r = rng();
        let first = MonsterKind::LeafSlimeS.starting_hp_unique(
            &mut r,
            &std::collections::HashSet::new(),
            0,
        );
        let taken: std::collections::HashSet<i32> = [first].into_iter().collect();
        let second = MonsterKind::LeafSlimeS.starting_hp_unique(&mut r, &taken, 0);
        assert_ne!(first, second, "same-kind monsters must get distinct HP");
        assert!((11..=15).contains(&second), "second HP stays in range");
    }

    #[test]
    fn starting_hp_unique_falls_back_when_range_exhausted() {
        let taken: std::collections::HashSet<i32> = (11..=15).collect();
        let mut r = rng();
        let hp = MonsterKind::LeafSlimeS.starting_hp_unique(&mut r, &taken, 0);
        assert!(
            (11..=15).contains(&hp),
            "exhausted-set fallback stays in range"
        );
    }

    #[test]
    fn finalize_spawn_max_hp_decimillipede_even_unique() {
        use std::collections::HashSet;
        let mut taken: HashSet<i32> = HashSet::new();

        let front = MonsterKind::DecimillipedeSegmentFront.finalize_spawn_max_hp(44, &taken, 0);
        assert_eq!(front, 44);
        taken.insert(front);

        let middle = MonsterKind::DecimillipedeSegmentMiddle.finalize_spawn_max_hp(43, &taken, 0);
        assert_eq!(
            middle, 46,
            "43 rounds to 44, collides with front, bumps to 46"
        );
        taken.insert(middle);

        let back = MonsterKind::DecimillipedeSegmentBack.finalize_spawn_max_hp(41, &taken, 0);
        assert_eq!(back, 42, "41 rounds to 42, no collision");
    }

    #[test]
    fn roll_unique_max_hps_two_pass_matches_inline_for_non_decimillipede() {
        use crate::dotnet_rng::Rng;
        use std::collections::HashSet;

        // Two Ruby-Raider-ish range-HP kinds: no finalize transform, so the
        // two-pass result must equal the old inline loop exactly (same niche
        // reads in the same order, identity finalize).
        let kinds = [MonsterKind::LeafSlimeS, MonsterKind::LeafSlimeS];

        let mut rng_a = Rng::new(12345);
        let two_pass = roll_unique_max_hps(&kinds, &mut rng_a, 0);

        let mut rng_b = Rng::new(12345);
        let mut taken: HashSet<i32> = HashSet::new();
        let inline: Vec<i32> = kinds
            .iter()
            .map(|&k| {
                let rolled = k.starting_hp_unique(&mut rng_b, &taken, 0);
                let hp = k.finalize_spawn_max_hp(rolled, &taken, 0);
                taken.insert(hp);
                hp
            })
            .collect();

        assert_eq!(two_pass, inline);
        assert_eq!(
            rng_a.counter(),
            rng_b.counter(),
            "same niche cursor advance"
        );
    }

    #[test]
    fn roll_unique_max_hps_decimillipede_segments_distinct_even() {
        use crate::dotnet_rng::Rng;
        let kinds = [
            MonsterKind::DecimillipedeSegmentFront,
            MonsterKind::DecimillipedeSegmentMiddle,
            MonsterKind::DecimillipedeSegmentBack,
        ];
        for (ascension, lo, hi) in [(0_u8, 40_i32, 46_i32), (8, 46, 52)] {
            for seed in 0..64_i32 {
                let mut rng = Rng::new(seed);
                let hps = roll_unique_max_hps(&kinds, &mut rng, ascension);
                assert_eq!(hps.len(), 3);
                for &hp in &hps {
                    assert!(
                        (lo..=hi).contains(&hp) && hp % 2 == 0,
                        "A{ascension} seed {seed}: segment HP {hp} not an even value in [{lo},{hi}]"
                    );
                }
                let set: std::collections::HashSet<i32> = hps.iter().copied().collect();
                assert_eq!(
                    set.len(),
                    3,
                    "A{ascension} seed {seed}: segment HPs not distinct: {hps:?}"
                );
            }
        }
    }

    #[test]
    fn finalize_spawn_max_hp_wrap_band_follows_tough_enemies() {
        use std::collections::HashSet;
        let taken: HashSet<i32> = [52].into_iter().collect();
        assert_eq!(
            MonsterKind::DecimillipedeSegmentFront.finalize_spawn_max_hp(52, &taken, 8),
            46,
            "A8 ceiling collision wraps to the ToughEnemies floor"
        );
        // …and an A8 roll that lands mid-band still just bumps by 2.
        let taken2: HashSet<i32> = [48].into_iter().collect();
        assert_eq!(
            MonsterKind::DecimillipedeSegmentMiddle.finalize_spawn_max_hp(47, &taken2, 8),
            50,
            "47 rounds to 48, collides, bumps to 50"
        );
        // The A0 band is unchanged: 46 is the ceiling there, so it wraps to 40.
        let taken3: HashSet<i32> = [46].into_iter().collect();
        assert_eq!(
            MonsterKind::DecimillipedeSegmentBack.finalize_spawn_max_hp(46, &taken3, 0),
            40
        );
    }

    /// The fix-up wraps `Max`→`Min` when the even bump overshoots 46, and
    /// is the identity for non-segment kinds.
    #[test]
    fn finalize_spawn_max_hp_wraps_and_is_identity_elsewhere() {
        use std::collections::HashSet;
        // 46 even, but taken by a teammate → bump to 48 > 46 → wrap to 40.
        let taken: HashSet<i32> = [46].into_iter().collect();
        assert_eq!(
            MonsterKind::DecimillipedeSegment.finalize_spawn_max_hp(46, &taken, 0),
            40
        );
        // Non-segment kind: rolled value passes through untouched even with
        // a colliding "teammate".
        let taken2: HashSet<i32> = [13].into_iter().collect();
        assert_eq!(
            MonsterKind::LeafSlimeS.finalize_spawn_max_hp(13, &taken2, 0),
            13
        );
    }

    #[test]
    fn intent_python_names_match_python_intent_type() {
        // Mirrors `sts2_env/core/enums.py::IntentType` member .name
        // values. Each must be ASCII upper-snake-case.
        assert_eq!(Intent::Attack { damage: 6 }.python_name(), "ATTACK");
        assert_eq!(
            Intent::MultiAttack { damage: 4, hits: 2 }.python_name(),
            "MULTI_ATTACK"
        );
        assert_eq!(Intent::Defend { block: 0 }.python_name(), "DEFEND");
        assert_eq!(
            Intent::Buff {
                kind: PowerKind::Strength,
                amount: 0
            }
            .python_name(),
            "BUFF"
        );
        assert_eq!(
            Intent::Debuff {
                kind: PowerKind::Weak,
                amount: 0
            }
            .python_name(),
            "DEBUFF"
        );
        assert_eq!(Intent::DebuffStrong.python_name(), "DEBUFF_STRONG");
        assert_eq!(Intent::Sleep.python_name(), "SLEEP");
        assert_eq!(Intent::Stun.python_name(), "STUN");
        assert_eq!(Intent::StatusCard.python_name(), "STATUS_CARD");
        assert_eq!(Intent::Unknown.python_name(), "UNKNOWN");
        // Bead sts2-rs-47p5
        assert_eq!(Intent::Summon.python_name(), "SUMMON");
        // Bead sts2-rs-va5r
        assert_eq!(Intent::Heal.python_name(), "HEAL");
        // Bead sts2-rs-f99e7
        assert_eq!(Intent::DeathBlow { damage: 8 }.python_name(), "DEATH_BLOW");
        assert_eq!(Intent::DeathBlow { damage: 8 }.damage(), 8);
        assert_eq!(Intent::DeathBlow { damage: 8 }.hits(), 1);
        assert_eq!(
            Intent::DeathBlow { damage: 8 }.kind(),
            IntentKindTag::DeathBlow
        );
        // Bead sts2-rs-8f336
        assert_eq!(Intent::Escape.python_name(), "ESCAPE");
        assert_eq!(Intent::Escape.damage(), 0);
        assert_eq!(Intent::Escape.hits(), 1);
        assert_eq!(Intent::Escape.kind(), IntentKindTag::Escape);
    }

    #[test]
    fn intent_heal_zero_damage_and_unit_hits() {
        // Bead sts2-rs-va5r: Heal carries no damage; default hits=1
        // matches Python `Intent.hits` default at `intents.py:16`.
        assert_eq!(Intent::Heal.damage(), 0);
        assert_eq!(Intent::Heal.hits(), 1);
        assert_eq!(Intent::Heal.kind(), IntentKindTag::Heal);
    }

    #[test]
    fn intent_damage_and_hits_default_to_python_intent_defaults() {
        // Python `Intent.damage` default is 0; `Intent.hits` default is 1.
        assert_eq!(Intent::Defend { block: 0 }.damage(), 0);
        assert_eq!(Intent::Defend { block: 0 }.hits(), 1);
        assert_eq!(
            Intent::Buff {
                kind: PowerKind::Strength,
                amount: 0
            }
            .damage(),
            0
        );
        assert_eq!(
            Intent::Buff {
                kind: PowerKind::Strength,
                amount: 0
            }
            .hits(),
            1
        );
        assert_eq!(Intent::Attack { damage: 9 }.damage(), 9);
        assert_eq!(Intent::Attack { damage: 9 }.hits(), 1);
        assert_eq!(Intent::MultiAttack { damage: 4, hits: 3 }.damage(), 4);
        assert_eq!(Intent::MultiAttack { damage: 4, hits: 3 }.hits(), 3);
    }

    #[test]
    fn intent_history_tracks_consecutive_correctly() {
        let mut h = IntentHistory::new();
        assert_eq!(h.last_kind, None);
        assert_eq!(h.consecutive, 0);
        assert_eq!(h.turn_index, 0);

        h.record(Intent::Attack { damage: 6 });
        assert_eq!(h.last_kind, Some(IntentKindTag::Attack));
        assert_eq!(h.consecutive, 1);
        assert_eq!(h.turn_index, 1);

        h.record(Intent::Attack { damage: 6 });
        assert_eq!(h.consecutive, 2);
        assert_eq!(h.turn_index, 2);

        h.record(Intent::Defend { block: 0 });
        assert_eq!(h.last_kind, Some(IntentKindTag::Defend));
        assert_eq!(h.consecutive, 1);
        assert_eq!(h.turn_index, 3);
    }

    #[test]
    fn ttua_two_tailed_rat_starting_hp_matches_csharp_range() {
        let mut r = rng();
        for _ in 0..200 {
            let hp = MonsterKind::TwoTailedRat.starting_hp(&mut r, 0);
            assert!(
                (17..=21).contains(&hp),
                "TwoTailedRat hp {hp} out of 17..=21"
            );
        }
    }

    #[test]
    fn gizi_queen_starting_hp_matches_csharp() {
        let mut r = rng();
        for _ in 0..50 {
            let hp = MonsterKind::Queen.starting_hp(&mut r, 0);
            assert_eq!(hp, 400, "Queen hp {hp} not 400");
        }
    }

    #[test]
    fn b86_test_subject_starting_hp_is_first_form() {
        let mut r = rng();
        for _ in 0..50 {
            let hp = MonsterKind::TestSubject.starting_hp(&mut r, 0);
            assert_eq!(hp, 100, "TestSubject hp {hp} not FirstFormHp=100");
        }
    }

    #[test]
    fn p4oa_snapping_jaxfruit_starting_hp_matches_csharp() {
        let mut r = rng();
        for _ in 0..200 {
            let hp = MonsterKind::SnappingJaxfruit.starting_hp(&mut r, 0);
            assert!(
                (31..=33).contains(&hp),
                "SnappingJaxfruit hp {hp} out of 31..=33"
            );
        }
    }

    #[test]
    fn elt9_kin_follower_starting_hp_matches_csharp() {
        let mut r = rng();
        for _ in 0..200 {
            let hp = MonsterKind::KinFollower.starting_hp(&mut r, 0);
            assert!(
                (58..=59).contains(&hp),
                "KinFollower hp {hp} out of 58..=59"
            );
        }
    }

    #[test]
    fn h3_act1_weak_starting_hp_ranges_match_python_pin() {
        // Cliext H3 (bead sts2-rs-yioi). Ranges mirror
        // sts2_env/monsters/act1_weak.py at pin 01c094d.
        let mut r = rng();
        let cases: &[(MonsterKind, std::ops::RangeInclusive<i32>)] = &[
            (MonsterKind::ShrinkerBeetle, 38..=40),
            (MonsterKind::FuzzyWurmCrawler, 55..=57),
            (MonsterKind::LeafSlimeS, 11..=15),
            (MonsterKind::TwigSlimeS, 7..=11),
            (MonsterKind::LeafSlimeM, 32..=35),
            (MonsterKind::TwigSlimeM, 26..=28),
        ];
        for (kind, range) in cases {
            for _ in 0..200 {
                let hp = kind.starting_hp(&mut r, 0);
                assert!(range.contains(&hp), "{kind:?} hp {hp} out of {range:?}");
            }
        }
    }

    #[test]
    fn test_subject_constants_match_csharp_pin() {
        use super::test_subject::*;
        assert_eq!(FIRST_FORM_HP, 100, "TestSubject.cs:76 FirstFormHp non-asc");
        assert_eq!(
            SECOND_FORM_HP, 200,
            "TestSubject.cs:78 SecondFormHp non-asc"
        );
        assert_eq!(THIRD_FORM_HP, 300, "TestSubject.cs:80 ThirdFormHp non-asc");
        assert_eq!(
            MULTI_CLAW_DAMAGE, 10,
            "TestSubject.cs:88 MultiClawDamage non-asc"
        );
        assert_eq!(
            BASE_MULTI_CLAW_COUNT, 3,
            "TestSubject.cs:90 BaseMultiClawCount"
        );
        assert_eq!(BITE_DAMAGE, 20, "TestSubject.cs:84 BiteDamage non-asc");
        assert_eq!(
            SKULL_BASH_DAMAGE, 14,
            "TestSubject.cs:86 SkullBashDamage non-asc"
        );
        assert_eq!(
            PHASE3_LACERATE_DAMAGE, 10,
            "TestSubject.cs:92 Phase3LacerateDamage non-asc"
        );
        assert_eq!(
            BIG_POUNCE_DAMAGE, 45,
            "TestSubject.cs:94 BigPounceDamage (no asc)"
        );
        assert_eq!(
            BURNING_GROWL_BURN_COUNT, 3,
            "TestSubject.cs:96 BurningGrowlBurnCount non-asc"
        );
        assert_eq!(
            PAINFUL_STABS_AMOUNT, 1,
            "TestSubject.cs:268 first-Revive PainfulStabs amount"
        );
        assert_eq!(
            NEMESIS_AMOUNT, 1,
            "TestSubject.cs:272 second-Revive Nemesis amount"
        );
    }
}
