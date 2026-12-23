use sts2_core::monster_ai::{MonsterAi, MonsterState};
use sts2_core::monsters::{Intent, MonsterKind};
use sts2_core::powers::PowerKind;
use sts2_core::AscensionLevel;

/// `(MonsterKind, MoveState id, base damage, DeadlyEnemies damage)`.
/// Only attacks whose damage actually scales (deadly != base) are listed.
#[rustfmt::skip]
pub(crate) const ASCENSION_ATTACK_SCALING: &[(MonsterKind, &str, i32, i32)] = &[
    (MonsterKind::Aeonglass, "EBB_MOVE", 26, 32),
    (MonsterKind::Aeonglass, "EYE_LASERS_MOVE", 11, 12),
    (MonsterKind::AssassinRubyRaider, "KILLSHOT", 10, 11),
    (MonsterKind::AxeRubyRaider, "BIG_SWING", 12, 13),
    (MonsterKind::AxeRubyRaider, "SWING_1", 5, 6),
    (MonsterKind::AxeRubyRaider, "SWING_2", 5, 6),
    (MonsterKind::Axebot, "HAMMER_UPPERCUT", 12, 14),
    (MonsterKind::Axebot, "ONE_TWO", 9, 10),
    (MonsterKind::BowlbugEgg, "BITE", 7, 8),
    (MonsterKind::BowlbugRock, "HEADBUTT", 15, 16),
    (MonsterKind::BowlbugSilk, "THRASH", 4, 5),
    (MonsterKind::BruteRubyRaider, "BEAT", 7, 8),
    (MonsterKind::BygoneEffigy, "SLASHES", 13, 15),
    (MonsterKind::Byrdonis, "PECK", 3, 4),
    (MonsterKind::Byrdonis, "SWOOP", 17, 19),
    (MonsterKind::CalcifiedCultist, "DARK_STRIKE", 9, 11),
    (MonsterKind::CeremonialBeast, "CRUSH", 17, 19),
    (MonsterKind::CeremonialBeast, "PLOW", 18, 20),
    (MonsterKind::CeremonialBeast, "STOMP", 15, 17),
    (MonsterKind::Chomper, "CLAMP", 8, 9),
    (MonsterKind::CorpseSlug, "GLOMP", 8, 9),
    (MonsterKind::CrossbowRubyRaider, "FIRE", 14, 16),
    (MonsterKind::Crusher, "BUG_STING", 6, 7),
    (MonsterKind::Crusher, "GUARDED_STRIKE", 12, 14),
    (MonsterKind::Crusher, "THRASH", 12, 14),
    (MonsterKind::CubexConstruct, "EXPEL_BLAST", 5, 6),
    (MonsterKind::CubexConstruct, "REPEATER", 7, 8),
    (MonsterKind::CubexConstruct, "REPEATER_2", 7, 8),
    (MonsterKind::DampCultist, "DARK_STRIKE", 1, 3),
    (MonsterKind::DecimillipedeSegment, "BULK", 6, 7),
    (MonsterKind::DecimillipedeSegment, "CONSTRICT", 8, 9),
    (MonsterKind::DecimillipedeSegment, "WRITHE", 5, 6),
    (MonsterKind::DecimillipedeSegmentBack, "BULK", 6, 7),
    (MonsterKind::DecimillipedeSegmentBack, "CONSTRICT", 8, 9),
    (MonsterKind::DecimillipedeSegmentBack, "WRITHE", 5, 6),
    (MonsterKind::DecimillipedeSegmentFront, "BULK", 6, 7),
    (MonsterKind::DecimillipedeSegmentFront, "CONSTRICT", 8, 9),
    (MonsterKind::DecimillipedeSegmentFront, "WRITHE", 5, 6),
    (MonsterKind::DecimillipedeSegmentMiddle, "BULK", 6, 7),
    (MonsterKind::DecimillipedeSegmentMiddle, "CONSTRICT", 8, 9),
    (MonsterKind::DecimillipedeSegmentMiddle, "WRITHE", 5, 6),
    (MonsterKind::DenseVegetationWriggler, "NASTY_BITE", 6, 7),
    (MonsterKind::DevotedSculptor, "SAVAGE", 12, 15),
    (MonsterKind::Entomancer, "SPEAR", 18, 20),
    (MonsterKind::Exoskeleton, "MANDIBLE", 8, 9),
    (MonsterKind::Fabricator, "DISINTEGRATE", 11, 13),
    (MonsterKind::Fabricator, "FABRICATING_STRIKE", 18, 21),
    (MonsterKind::FakeMerchantMonster, "SWIPE", 13, 15),
    (MonsterKind::FakeMerchantMonster, "THROW_RELIC", 9, 10),
    (MonsterKind::FlailKnight, "FLAIL", 9, 10),
    (MonsterKind::FlailKnight, "RAM", 15, 17),
    (MonsterKind::Flyconid, "FRAIL_SPORES", 8, 9),
    (MonsterKind::Flyconid, "SMASH", 11, 12),
    (MonsterKind::Fogmog, "HEADBUTT", 14, 16),
    (MonsterKind::Fogmog, "SWIPE", 8, 9),
    (MonsterKind::Fogmog, "SWIPE_RANDOM", 8, 9),
    (MonsterKind::FossilStalker, "LASH", 3, 4),
    (MonsterKind::FossilStalker, "LATCH", 12, 14),
    (MonsterKind::FossilStalker, "TACKLE", 9, 11),
    (MonsterKind::FrogKnight, "BEETLE_CHARGE", 35, 40),
    (MonsterKind::FrogKnight, "STRIKE_DOWN_EVIL", 21, 23),
    (MonsterKind::FrogKnight, "TONGUE_LASH", 13, 14),
    (MonsterKind::FuzzyWurmCrawler, "ACID_GOOP", 4, 6),
    (MonsterKind::FuzzyWurmCrawler, "FIRST_ACID_GOOP", 4, 6),
    (MonsterKind::GasBomb, "EXPLODE", 8, 9),
    (MonsterKind::GlobeHead, "GALVANIC_BURST", 16, 17),
    (MonsterKind::GlobeHead, "SHOCKING_SLAP", 13, 14),
    (MonsterKind::GlobeHead, "THUNDER_STRIKE", 6, 7),
    (MonsterKind::HauntedShip, "SWIPE_MOVE", 13, 14),
    (MonsterKind::HauntedShip, "STOMP_MOVE", 4, 5),
    (MonsterKind::HunterKiller, "BITE_MOVE", 17, 19),
    (MonsterKind::HunterKiller, "PUNCTURE_MOVE", 7, 8),
    (MonsterKind::InfestedPrism, "JAB", 15, 17),
    (MonsterKind::InfestedPrism, "PULSATE", 8, 10),
    (MonsterKind::InfestedPrism, "RADIATE", 11, 13),
    (MonsterKind::InfestedPrism, "WHIRLWIND", 5, 6),
    (MonsterKind::Inklet, "JAB", 3, 4),
    (MonsterKind::Inklet, "PIERCING_GAZE", 10, 11),
    (MonsterKind::Inklet, "WHIRLWIND", 2, 3),
    (MonsterKind::KinPriest, "ORB_OF_FRAILTY_MOVE", 8, 9),
    (MonsterKind::KinPriest, "ORB_OF_WEAKNESS_MOVE", 8, 9),
    (MonsterKind::KnowledgeDemon, "KNOWLEDGE_OVERWHELMING", 8, 9),
    (MonsterKind::KnowledgeDemon, "PONDER", 11, 13),
    (MonsterKind::KnowledgeDemon, "SLAP", 17, 18),
    (MonsterKind::LagavulinMatriarch, "DISEMBOWEL", 9, 10),
    (MonsterKind::LagavulinMatriarch, "SLASH", 19, 21),
    (MonsterKind::LagavulinMatriarch, "SLASH2", 12, 14),
    (MonsterKind::LeafSlimeM, "CLUMP_SHOT", 8, 9),
    (MonsterKind::LeafSlimeS, "BUTT", 3, 4),
    (MonsterKind::LivingFog, "ADVANCED_GAS", 8, 9),
    (MonsterKind::LivingFog, "BLOAT", 5, 6),
    (MonsterKind::LivingFog, "SUPER_GAS_BLAST", 8, 9),
    (MonsterKind::LivingShield, "SMASH", 16, 18),
    (MonsterKind::LouseProgenitor, "POUNCE_MOVE", 14, 16),
    (MonsterKind::LouseProgenitor, "WEB_CANNON_MOVE", 9, 10),
    (MonsterKind::MagiKnight, "BOMB", 35, 40),
    (MonsterKind::MagiKnight, "FIRST_POWER_SHIELD", 6, 7),
    (MonsterKind::MagiKnight, "RAM", 10, 11),
    (MonsterKind::Mawler, "CLAW", 4, 5),
    (MonsterKind::Mawler, "RIP_AND_TEAR", 14, 16),
    (MonsterKind::MechaKnight, "CHARGE", 25, 30),
    (MonsterKind::MechaKnight, "HEAVY_CLEAVE", 35, 40),
    (MonsterKind::MysteriousKnight, "FLAIL", 9, 10),
    (MonsterKind::MysteriousKnight, "RAM", 15, 17),
    (MonsterKind::Myte, "BITE_MOVE", 13, 15),
    (MonsterKind::Myte, "SUCK_MOVE", 4, 6),
    (MonsterKind::Nibbit, "BUTT", 12, 13),
    (MonsterKind::Nibbit, "SLICE", 6, 7),
    (MonsterKind::Ovicopter, "SMASH_MOVE", 16, 17),
    (MonsterKind::Ovicopter, "TENDERIZER_MOVE", 7, 8),
    (MonsterKind::OwlMagistrate, "MAGISTRATE_SCRUTINY", 16, 17),
    (MonsterKind::OwlMagistrate, "VERDICT", 33, 36),
    (MonsterKind::Parafright, "SLAM", 16, 17),
    (MonsterKind::PhrogParasite, "LASH", 4, 5),
    (MonsterKind::PunchConstruct, "FAST_PUNCH", 5, 6),
    (MonsterKind::PunchConstruct, "STRONG_PUNCH", 14, 16),
    (MonsterKind::Queen, "EXECUTION_MOVE", 15, 18),
    (MonsterKind::Queen, "OFF_WITH_YOUR_HEAD_MOVE", 3, 4),
    (MonsterKind::Rocket, "LASER_MOVE", 31, 35),
    (MonsterKind::Rocket, "PRECISION_BEAM_MOVE", 18, 20),
    (MonsterKind::Rocket, "TARGETING_RETICLE_MOVE", 3, 4),
    (MonsterKind::ScrollOfBiting, "CHEW", 5, 6),
    (MonsterKind::ScrollOfBiting, "CHOMP", 14, 16),
    (MonsterKind::Seapunk, "SEA_KICK", 11, 13),
    (MonsterKind::SewerClam, "JET", 10, 11),
    (MonsterKind::ShrinkerBeetle, "CHOMP", 7, 8),
    (MonsterKind::ShrinkerBeetle, "STOMP", 13, 14),
    // `…wb8lk.11`: v0.107.1 SkulkingColony removed SMASH_MOVE and added a
    // second Zoom (ZOOM_MOVE_2, same ZoomDamage). InertiaDamage/Zoom/
    // PiercingStabs values are unchanged from v0.103.2.
    (MonsterKind::SkulkingColony, "INERTIA_MOVE", 9, 11),
    (MonsterKind::SkulkingColony, "PIERCING_STABS_MOVE", 7, 8),
    (MonsterKind::SkulkingColony, "ZOOM_MOVE", 14, 16),
    (MonsterKind::SkulkingColony, "ZOOM_MOVE_2", 14, 16),
    (MonsterKind::SlimedBerserker, "FURIOUS_PUMMELING_MOVE", 4, 5),
    (MonsterKind::SlimedBerserker, "SMOTHER_MOVE", 30, 33),
    (MonsterKind::SlitheringStrangler, "LASH", 12, 13),
    (MonsterKind::SlitheringStrangler, "TWACK", 7, 8),
    (MonsterKind::SludgeSpinner, "OIL_SPRAY", 8, 9),
    (MonsterKind::SludgeSpinner, "RAGE", 6, 7),
    (MonsterKind::SludgeSpinner, "SLAM", 11, 12),
    (MonsterKind::SlumberingBeetle, "ROLL_OUT_MOVE", 16, 18),
    (MonsterKind::SneakyGremlin, "TACKLE", 9, 10),
    (MonsterKind::SnappingJaxfruit, "ENERGY_ORB_MOVE", 3, 4),
    (MonsterKind::SoulFysh, "DE_GAS", 16, 17),
    (MonsterKind::SoulFysh, "GAZE", 7, 8),
    (MonsterKind::SoulFysh, "SCREAM", 13, 15),
    (MonsterKind::SoulNexus, "DRAIN_LIFE_MOVE", 18, 19),
    (MonsterKind::SoulNexus, "MAELSTROM_MOVE", 6, 7),
    (MonsterKind::SoulNexus, "SOUL_BURN_MOVE", 29, 31),
    (MonsterKind::SpectralKnight, "SOUL_FLAME", 3, 4),
    (MonsterKind::SpectralKnight, "SOUL_SLASH", 15, 17),
    (MonsterKind::SpinyToad, "EXPLOSION", 23, 25),
    (MonsterKind::SpinyToad, "LASH", 17, 19),
    (MonsterKind::Stabbot, "STAB", 11, 12),
    (MonsterKind::TerrorEel, "CRASH_MOVE", 16, 18),
    (MonsterKind::TerrorEel, "ThrashMove", 3, 4),
    (MonsterKind::TestSubject, "BITE", 20, 22),
    (MonsterKind::TestSubject, "SKULL_BASH", 14, 16),
    (MonsterKind::TestSubject, "MULTI_CLAW", 10, 11),
    (MonsterKind::TestSubject, "PHASE3_LACERATE", 10, 11),
    (MonsterKind::TheForgotten, "DREAD", 13, 15),
    (MonsterKind::TheInsatiable, "LUNGING_BITE", 28, 31),
    (MonsterKind::TheInsatiable, "THRASH_1", 8, 9),
    (MonsterKind::TheInsatiable, "THRASH_2", 8, 9),
    (MonsterKind::TheLost, "EYE_LASERS", 4, 5),
    (MonsterKind::TheObscura, "HARDENING_STRIKE_MOVE", 6, 7),
    (MonsterKind::TheObscura, "PIERCING_GAZE_MOVE", 10, 11),
    (MonsterKind::ThievingHopper, "HAT_TRICK_MOVE", 21, 23),
    (MonsterKind::ThievingHopper, "NAB_MOVE", 14, 16),
    (MonsterKind::ThievingHopper, "THIEVERY_MOVE", 17, 19),
    (MonsterKind::TorchHeadAmalgam, "TACKLE_1", 18, 19),
    (MonsterKind::TorchHeadAmalgam, "TACKLE_2", 18, 19),
    (MonsterKind::TorchHeadAmalgam, "TACKLE_3", 14, 15),
    (MonsterKind::TorchHeadAmalgam, "TACKLE_4", 14, 15),
    (MonsterKind::Toadpole, "SPIKE_SPIT_MOVE", 3, 4),
    (MonsterKind::Toadpole, "WHIRL_MOVE", 7, 8),
    (MonsterKind::ToughEgg, "NIBBLE_MOVE", 4, 5),
    (MonsterKind::Tunneler, "BELOW_MOVE_1", 23, 26),
    (MonsterKind::Tunneler, "BITE_MOVE", 13, 15),
    (MonsterKind::TurretOperator, "UNLOAD_MOVE_1", 3, 4),
    (MonsterKind::TurretOperator, "UNLOAD_MOVE_2", 3, 4),
    (MonsterKind::TwigSlimeM, "CLUMP_SHOT", 11, 12),
    (MonsterKind::TwigSlimeS, "BUTT", 4, 5),
    (MonsterKind::TwoTailedRat, "DISEASE_BITE", 6, 7),
    (MonsterKind::TwoTailedRat, "SCRATCH", 8, 9),
    (MonsterKind::Vantom, "DISMEMBER", 26, 30),
    (MonsterKind::Vantom, "INKY_LANCE", 6, 7),
    (MonsterKind::Vantom, "INK_BLOT", 7, 8),
    (MonsterKind::VineShambler, "CHOMP", 16, 18),
    (MonsterKind::VineShambler, "GRASPING_VINES", 8, 9),
    (MonsterKind::VineShambler, "SWIPE", 6, 7),
    (MonsterKind::WaterfallGiant, "PRESSURE_GUN", 20, 23),
    (MonsterKind::WaterfallGiant, "PRESSURE_UP", 13, 14),
    (MonsterKind::WaterfallGiant, "RAM", 10, 11),
    (MonsterKind::WaterfallGiant, "STOMP", 15, 16),
    (MonsterKind::Wriggler, "NASTY_BITE", 6, 7),
    (MonsterKind::Zapbot, "ZAP", 14, 15),
];

#[rustfmt::skip]
pub(crate) const ASCENSION_TOUGH_ATTACK_SCALING: &[(MonsterKind, &str, i32, i32)] = &[
    (MonsterKind::GremlinMerc, "DOUBLE_SMASH", 6, 7),
    (MonsterKind::GremlinMerc, "GIMME", 7, 8),
    (MonsterKind::GremlinMerc, "HEHE", 8, 9),
];

#[rustfmt::skip]
pub(crate) const ASCENSION_TOUGH_BLOCK_SCALING: &[(MonsterKind, &str, i32, i32)] = &[
    (MonsterKind::InfestedPrism, "PULSATE", 20, 22),
    (MonsterKind::LagavulinMatriarch, "SLASH2", 12, 14),
    (MonsterKind::LouseProgenitor, "CURL_AND_GROW_MOVE", 14, 18),
    (MonsterKind::MagiKnight, "FIRST_POWER_SHIELD", 5, 9),
    (MonsterKind::MagiKnight, "PREP", 5, 9),
    (MonsterKind::Seapunk, "BUBBLE_BURP", 7, 8),
    (MonsterKind::Tunneler, "BURROW_MOVE", 32, 37),
];

#[must_use]
pub fn tough_block(ascension: u8, kind: MonsterKind, move_id: &str, base: i32) -> i32 {
    if ascension < AscensionLevel::ToughEnemies as u8 {
        return base;
    }
    ASCENSION_TOUGH_BLOCK_SCALING
        .iter()
        .find(|e| e.0 == kind && e.1 == move_id)
        .map_or(base, |e| e.3)
}

pub(crate) const ASCENSION_BLOCK_SCALING: &[(MonsterKind, &str, i32, i32)] = &[
    (MonsterKind::AxeRubyRaider, "SWING_1", 5, 6),
    (MonsterKind::AxeRubyRaider, "SWING_2", 5, 6),
    (MonsterKind::Axebot, "BOOT_UP", 10, 15),
    (MonsterKind::BowlbugEgg, "BITE", 7, 8),
    (MonsterKind::InfestedPrism, "RADIATE", 11, 13),
    (MonsterKind::TheObscura, "HARDENING_STRIKE_MOVE", 6, 7),
];

#[must_use]
pub fn deadly_block(ascension: u8, kind: MonsterKind, move_id: &str, base: i32) -> i32 {
    if ascension < AscensionLevel::DeadlyEnemies as u8 {
        return base;
    }
    ASCENSION_BLOCK_SCALING
        .iter()
        .find(|e| e.0 == kind && e.1 == move_id)
        .map_or(base, |e| e.3)
}

/// Monsters whose `DeadlyEnemies` (A9) scaling bumps a MultiAttack's HIT
/// COUNT rather than its per-hit damage. The intent's `hits` drives BOTH
/// the telegraph and the number of `apply_damage_to_player` calls in
/// `perform_intent`, so patching it scales the dealt damage too — the
/// hits-side analogue of [`ASCENSION_ATTACK_SCALING`].
///
/// `(kind, move_id, base_hits, deadly_hits)`.
const ASCENSION_HITS_SCALING: &[(MonsterKind, &str, u8, u8)] = &[
    (MonsterKind::Entomancer, "BEES", 7, 8),
    (MonsterKind::Exoskeleton, "SKITTER", 3, 4),
    (MonsterKind::TrackerRubyRaider, "HOUNDS", 8, 9),
];

/// One move's granted-power amount: `(kind, move_id, power, base, scaled)`.
pub(crate) type BuffRow = (MonsterKind, &'static str, PowerKind, i32, i32);

#[rustfmt::skip]
pub(crate) const ASCENSION_BUFF_SCALING: &[BuffRow] = &[
    // Aeonglass `IncreasingIntensityBaseStrength => (.., 4, 3)` on the FIRST
    // use (AdditionalStrength == 0); the effect adds the upgrade count after
    // that and re-telegraphs the next use.
    (MonsterKind::Aeonglass, "INCREASING_INTENSITY_MOVE", PowerKind::Strength, 3, 4),
    (MonsterKind::BowlbugNectar, "BUFF", PowerKind::Strength, 15, 16),
    (MonsterKind::CeremonialBeast, "CRUSH", PowerKind::Strength, 3, 4),
    (MonsterKind::CeremonialBeast, "STAMP", PowerKind::Plow, 150, 160),
    (MonsterKind::Crusher, "ADAPT", PowerKind::Strength, 2, 3),
    (MonsterKind::DampCultist, "INCANTATION", PowerKind::Ritual, 5, 6),
    // `…wb8lk.11`: v0.107.1 PULSATE re-applies VitalSpark (the Tainted
    // applier), not Strength. `VitalSparkAmount => (.., 3, 2)`.
    (MonsterKind::InfestedPrism, "PULSATE", PowerKind::VitalSpark, 2, 3),
    (MonsterKind::KinFollower, "POWER_DANCE", PowerKind::Strength, 2, 3),
    (MonsterKind::KinPriest, "RITUAL_MOVE", PowerKind::Strength, 2, 3),
    (MonsterKind::KnowledgeDemon, "PONDER", PowerKind::Strength, 2, 3),
    // NOTE: MagiKnight FIRST_POWER_SHIELD's PowerShieldBlock (5→9) is a
    // ToughEnemies BLOCK (ASCENSION_TOUGH_BLOCK_SCALING, GH #858); its
    // attack damage (6→7) is covered by the attack table.
    (MonsterKind::Myte, "SUCK_MOVE", PowerKind::Strength, 2, 3),
    (MonsterKind::Nibbit, "HISS", PowerKind::Strength, 2, 3),
    (MonsterKind::Ovicopter, "NUTRITIONAL_PASTE_MOVE", PowerKind::Strength, 3, 4),
    (MonsterKind::PhantasmalGardener, "ENLARGE", PowerKind::Strength, 2, 3),
    (MonsterKind::Rocket, "CHARGE_UP_MOVE", PowerKind::Strength, 2, 3),
    (MonsterKind::Seapunk, "BUBBLE_BURP", PowerKind::Strength, 1, 2),
    (MonsterKind::SkulkingColony, "INERTIA_MOVE", PowerKind::Strength, 2, 4),
    (MonsterKind::TestSubject, "BURNING_GROWL", PowerKind::Strength, 2, 3),
    (MonsterKind::TheInsatiable, "SALIVATE", PowerKind::Strength, 2, 3),
    (MonsterKind::WaterfallGiant, "PRESSURIZE", PowerKind::SteamEruption, 15, 20),
];

/// v0.111.0 buff amounts that differ from v0.107.1, as the full
/// `(kind, move_id, power, base, deadly)` pair of the 0.111 property. Applied
/// by [`apply_v0111_attack_values`] and [`scaled_buff`] only when the
/// combat's `game_version` is `V0_111_0` or later.
#[rustfmt::skip]
pub(crate) const V0111_BUFF_VALUES: &[BuffRow] = &[
    (MonsterKind::LouseProgenitor, "CURL_AND_GROW_MOVE", PowerKind::Strength, 5, 7),
];

fn buff_row(
    rows: &[BuffRow],
    kind: MonsterKind,
    move_id: &str,
    power: PowerKind,
) -> Option<BuffRow> {
    rows.iter()
        .find(|e| e.0 == kind && e.1 == move_id && e.2 == power)
        .copied()
}

#[must_use]
pub fn scaled_buff(
    ascension: u8,
    version: sts2_core::GameVersion,
    kind: MonsterKind,
    move_id: &str,
    power: PowerKind,
    base: i32,
) -> i32 {
    let deadly = ascension >= AscensionLevel::DeadlyEnemies as u8;
    let pick = |r: BuffRow| if deadly { r.4 } else { r.3 };
    if version >= sts2_core::GameVersion::V0_111_0 {
        if let Some(r) = buff_row(V0111_BUFF_VALUES, kind, move_id, power) {
            return pick(r);
        }
    }
    buff_row(ASCENSION_BUFF_SCALING, kind, move_id, power).map_or(base, pick)
}

/// The `ascension`-resolved attack damage of move `(kind, move_id)` on
/// build `version` — the value the spawn-time patch
/// ([`apply_ascension_attack_scaling`] then [`apply_v0111_attack_values`])
/// telegraphs — or `base` when no row scales it. For an effect_fn that
/// re-derives a stored attack intent mid-combat (TheForgotten's DREAD), so
/// the recompute starts from the scaled value, not the A0 constant.
#[must_use]
pub fn scaled_damage(
    ascension: u8,
    version: sts2_core::GameVersion,
    kind: MonsterKind,
    move_id: &str,
    base: i32,
) -> i32 {
    let row = |t: &[(MonsterKind, &'static str, i32, i32)]| {
        t.iter()
            .find(|e| e.0 == kind && e.1 == move_id)
            .map(|e| (e.2, e.3))
    };
    let deadly = ascension >= AscensionLevel::DeadlyEnemies as u8;
    if version >= sts2_core::GameVersion::V0_111_0 {
        if let Some((v0111_base, v0111_deadly)) = row(V0111_ATTACK_VALUES) {
            return if deadly { v0111_deadly } else { v0111_base };
        }
    }
    let mut value = base;
    if ascension >= AscensionLevel::ToughEnemies as u8 {
        if let Some((_, tough)) = row(ASCENSION_TOUGH_ATTACK_SCALING) {
            value = tough;
        }
    }
    if deadly {
        if let Some((_, deadly_value)) = row(ASCENSION_ATTACK_SCALING) {
            value = deadly_value;
        }
    }
    value
}

pub fn apply_ascension_attack_scaling(ai: &mut MonsterAi, kind: MonsterKind, ascension: u8) {
    let tough = ascension >= AscensionLevel::ToughEnemies as u8;
    let deadly = ascension >= AscensionLevel::DeadlyEnemies as u8;
    if !tough {
        return;
    }
    // Most kinds carry no row: leave the shared (prototype) table alone
    // rather than copy it on write for nothing — a summon of a row-less kind
    // (EyeWithTeeth, FatGremlin, Guardbot, Noisebot) stays a refcount bump.
    let has_row = |t: &[(MonsterKind, &str, i32, i32)]| t.iter().any(|e| e.0 == kind);
    let tough_rows =
        has_row(ASCENSION_TOUGH_ATTACK_SCALING) || has_row(ASCENSION_TOUGH_BLOCK_SCALING);
    let deadly_rows = has_row(ASCENSION_ATTACK_SCALING)
        || has_row(ASCENSION_BLOCK_SCALING)
        || ASCENSION_HITS_SCALING.iter().any(|e| e.0 == kind)
        || ASCENSION_BUFF_SCALING.iter().any(|e| e.0 == kind);
    if !(tough_rows || (deadly && deadly_rows)) {
        return;
    }
    let row = |t: &[(MonsterKind, &str, i32, i32)], id: &str| {
        t.iter().find(|e| e.0 == kind && e.1 == id).map(|e| e.3)
    };
    let set_damage = |intents: &mut [Intent], value: i32| {
        for intent in intents {
            match intent {
                Intent::Attack { damage }
                | Intent::DeathBlow { damage }
                | Intent::MultiAttack { damage, .. } => *damage = value,
                _ => {}
            }
        }
    };
    let set_block = |intents: &mut [Intent], value: i32| {
        for intent in intents {
            if let Intent::Defend { block } = intent {
                *block = value;
            }
        }
    };
    for state in std::sync::Arc::make_mut(&mut ai.states).values_mut() {
        let MonsterState::Move(m) = state else {
            continue;
        };
        if let Some(v) = row(ASCENSION_TOUGH_ATTACK_SCALING, m.id) {
            set_damage(&mut m.intents[..], v);
        }
        if let Some(v) = row(ASCENSION_TOUGH_BLOCK_SCALING, m.id) {
            set_block(&mut m.intents[..], v);
        }
        if !deadly {
            continue;
        }
        if let Some(v) = row(ASCENSION_ATTACK_SCALING, m.id) {
            set_damage(&mut m.intents[..], v);
        }
        if let Some(v) = row(ASCENSION_BLOCK_SCALING, m.id) {
            set_block(&mut m.intents[..], v);
        }
        if let Some(entry) = ASCENSION_HITS_SCALING
            .iter()
            .find(|e| e.0 == kind && e.1 == m.id)
        {
            let deadly_hits = entry.3;
            for intent in &mut m.intents {
                if let Intent::MultiAttack { hits, .. } = intent {
                    *hits = deadly_hits;
                }
            }
        }
        for intent in &mut m.intents {
            if let Intent::Buff {
                kind: power,
                amount,
            } = intent
            {
                if let Some(r) = buff_row(ASCENSION_BUFF_SCALING, kind, m.id, *power) {
                    *amount = r.4;
                }
            }
        }
    }
}

#[rustfmt::skip]
pub(crate) const V0111_ATTACK_VALUES: &[(MonsterKind, &str, i32, i32)] = &[
    (MonsterKind::Aeonglass, "EBB_MOVE", 22, 26),
    (MonsterKind::Axebot, "HAMMER_UPPERCUT", 14, 18),
    (MonsterKind::Axebot, "ONE_TWO", 10, 11),
    (MonsterKind::MechaKnight, "FLAMETHROWER", 8, 12),
    (MonsterKind::SoulFysh, "DE_GAS", 16, 18),
    (MonsterKind::TorchHeadAmalgam, "STRONG_TACKLE", 26, 32),
    (MonsterKind::TorchHeadAmalgam, "TACKLE_2", 18, 22),
    (MonsterKind::TorchHeadAmalgam, "TACKLE_3", 14, 16),
    (MonsterKind::TorchHeadAmalgam, "TACKLE_4", 14, 16),
];

/// Overwrite every [`V0111_ATTACK_VALUES`] move's attack damage and every
/// [`V0111_BUFF_VALUES`] move's `Intent::Buff` amount with its v0.111.0
/// value at `ascension`. A no-op for any other build, so v0.107.1
/// combats keep exactly what [`apply_ascension_attack_scaling`] produced.
pub fn apply_v0111_attack_values(
    ai: &mut MonsterAi,
    kind: MonsterKind,
    ascension: u8,
    version: sts2_core::GameVersion,
) {
    if version < sts2_core::GameVersion::V0_111_0 {
        return;
    }
    if !V0111_ATTACK_VALUES.iter().any(|e| e.0 == kind)
        && !V0111_BUFF_VALUES.iter().any(|e| e.0 == kind)
    {
        return;
    }
    let deadly = ascension >= AscensionLevel::DeadlyEnemies as u8;
    for state in std::sync::Arc::make_mut(&mut ai.states).values_mut() {
        let MonsterState::Move(m) = state else {
            continue;
        };
        if let Some(&(_, _, base, deadly_value)) = V0111_ATTACK_VALUES
            .iter()
            .find(|e| e.0 == kind && e.1 == m.id)
        {
            let value = if deadly { deadly_value } else { base };
            for intent in &mut m.intents {
                match intent {
                    Intent::Attack { damage }
                    | Intent::DeathBlow { damage }
                    | Intent::MultiAttack { damage, .. } => *damage = value,
                    _ => {}
                }
            }
        }
        // v0.111.0 buff amounts (the whole pair, so A0 too).
        for intent in &mut m.intents {
            if let Intent::Buff {
                kind: power,
                amount,
            } = intent
            {
                if let Some(r) = buff_row(V0111_BUFF_VALUES, kind, m.id, *power) {
                    *amount = if deadly { r.4 } else { r.3 };
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use sts2_core::powers::PowerKind;

    use super::*;
    use crate::monster_dispatch::{
        build_ai, build_ai_with_ascension, MonsterSpawnArgs, SpawnPosition,
    };

    fn move_attack_damage(ai: &MonsterAi, move_id: &str) -> Option<i32> {
        ai.states.values().find_map(|s| match s {
            MonsterState::Move(m) if m.id == move_id => m.intents.iter().find_map(|i| match i {
                Intent::Attack { damage } | Intent::DeathBlow { damage } => Some(*damage),
                Intent::MultiAttack { damage, .. } => Some(*damage),
                _ => None,
            }),
            _ => None,
        })
    }

    #[test]
    fn ascension_attack_table_matches_real_moves() {
        let mut fails = Vec::new();
        for &(kind, move_id, base, deadly) in ASCENSION_ATTACK_SCALING {
            if deadly <= base {
                fails.push(format!(
                    "{kind:?} {move_id}: deadly {deadly} <= base {base}"
                ));
                continue;
            }
            let ai = build_ai(kind, MonsterSpawnArgs::None, SpawnPosition::default());
            match move_attack_damage(&ai, move_id) {
                None => fails.push(format!("{kind:?} {move_id}: no attack move with that id")),
                Some(dmg) if dmg != base => {
                    fails.push(format!(
                        "{kind:?} {move_id}: A0 damage {dmg} != table base {base}"
                    ));
                }
                Some(_) => {
                    let mut ai9 = build_ai(kind, MonsterSpawnArgs::None, SpawnPosition::default());
                    apply_ascension_attack_scaling(&mut ai9, kind, 9);
                    let dmg9 = move_attack_damage(&ai9, move_id).unwrap();
                    if dmg9 != deadly {
                        fails.push(format!(
                            "{kind:?} {move_id}: A9 damage {dmg9} != table deadly {deadly}"
                        ));
                    }
                }
            }
        }
        assert!(
            fails.is_empty(),
            "{} bad rows:\n{}",
            fails.len(),
            fails.join("\n")
        );
    }

    /// Every ToughEnemies (A8) row resolves to a real move whose A0 value is
    /// `base` and whose A8 value is `tough` — and stays `base` at A7 — through
    /// `build_ai_for_version`, the path combat uses; `tough_block` agrees
    /// with the block table on both sides of the threshold. The A8 sibling of
    /// `ascension_attack_table_matches_real_moves` / `_block_table_` (GH #858).
    #[test]
    fn ascension_tough_tables_match_real_moves() {
        fn first_value(ai: &MonsterAi, move_id: &str, block: bool) -> Option<i32> {
            let Some(MonsterState::Move(m)) = ai.states.get(move_id) else {
                return None;
            };
            m.intents.iter().find_map(|i| match (block, i) {
                (true, Intent::Defend { block }) => Some(*block),
                (false, Intent::Attack { damage } | Intent::MultiAttack { damage, .. }) => {
                    Some(*damage)
                }
                _ => None,
            })
        }
        let mut fails = Vec::new();
        for (table, block) in [
            (ASCENSION_TOUGH_ATTACK_SCALING, false),
            (ASCENSION_TOUGH_BLOCK_SCALING, true),
        ] {
            for &(kind, move_id, base, tough) in table {
                if tough <= base {
                    fails.push(format!("{kind:?} {move_id}: tough {tough} <= base {base}"));
                }
                for version in sts2_core::GameVersion::ALL {
                    for (asc, want) in [(0u8, base), (7, base), (8, tough), (10, tough)] {
                        let ai = crate::monster_dispatch::build_ai_for_version(
                            kind,
                            MonsterSpawnArgs::None,
                            SpawnPosition::default(),
                            asc,
                            version,
                        );
                        let got = first_value(&ai, move_id, block);
                        if got != Some(want) {
                            fails.push(format!(
                                "{kind:?} {move_id} A{asc} {version:?}: {got:?} != {want}"
                            ));
                        }
                    }
                }
                if block {
                    for (asc, want) in [(7u8, base), (8u8, tough)] {
                        let got = tough_block(asc, kind, move_id, base);
                        if got != want {
                            fails.push(format!(
                                "{kind:?} {move_id}: tough_block(A{asc}) = {got} != {want}"
                            ));
                        }
                    }
                }
            }
        }
        assert!(
            fails.is_empty(),
            "{} bad rows:\n{}",
            fails.len(),
            fails.join("\n")
        );
    }

    #[test]
    fn byrdonis_peck_and_swoop_scale_at_a9() {
        fn move_intent<'a>(ai: &'a MonsterAi, id: &str) -> &'a Intent {
            let Some(MonsterState::Move(m)) = ai.states.get(id) else {
                panic!("no move {id}");
            };
            &m.intents[0]
        }

        let a0 = build_ai_with_ascension(
            MonsterKind::Byrdonis,
            MonsterSpawnArgs::None,
            SpawnPosition::default(),
            0,
        );
        assert!(matches!(
            move_intent(&a0, "PECK"),
            Intent::MultiAttack { damage: 3, hits: 3 }
        ));
        assert!(matches!(
            move_intent(&a0, "SWOOP"),
            Intent::Attack { damage: 17 }
        ));

        let a9 = build_ai_with_ascension(
            MonsterKind::Byrdonis,
            MonsterSpawnArgs::None,
            SpawnPosition::default(),
            9,
        );
        assert!(
            matches!(
                move_intent(&a9, "PECK"),
                Intent::MultiAttack { damage: 4, hits: 3 }
            ),
            "PECK must scale per-hit 3->4 and keep hits=3 at A9"
        );
        assert!(matches!(
            move_intent(&a9, "SWOOP"),
            Intent::Attack { damage: 19 }
        ));
    }

    #[test]
    fn exoskeleton_skitter_hits_scale_at_a9() {
        fn move_intent<'a>(ai: &'a MonsterAi, id: &str) -> &'a Intent {
            let Some(MonsterState::Move(m)) = ai.states.get(id) else {
                panic!("no move {id}");
            };
            &m.intents[0]
        }

        let a0 = build_ai_with_ascension(
            MonsterKind::Exoskeleton,
            MonsterSpawnArgs::None,
            SpawnPosition::default(),
            0,
        );
        assert!(matches!(
            move_intent(&a0, "SKITTER"),
            Intent::MultiAttack { damage: 1, hits: 3 }
        ));
        assert!(matches!(
            move_intent(&a0, "MANDIBLE"),
            Intent::Attack { damage: 8 }
        ));

        let a9 = build_ai_with_ascension(
            MonsterKind::Exoskeleton,
            MonsterSpawnArgs::None,
            SpawnPosition::default(),
            9,
        );
        assert!(
            matches!(
                move_intent(&a9, "SKITTER"),
                Intent::MultiAttack { damage: 1, hits: 4 }
            ),
            "SKITTER must scale hits 3->4 (per-hit stays 1) at A9"
        );
        assert!(matches!(
            move_intent(&a9, "MANDIBLE"),
            Intent::Attack { damage: 9 }
        ));

        // A8 (ToughEnemies) is below the DeadlyEnemies threshold — no bump.
        let a8 = build_ai_with_ascension(
            MonsterKind::Exoskeleton,
            MonsterSpawnArgs::None,
            SpawnPosition::default(),
            8,
        );
        assert!(matches!(
            move_intent(&a8, "SKITTER"),
            Intent::MultiAttack { damage: 1, hits: 3 }
        ));
    }

    /// Every hits-scaling row must resolve to a real MultiAttack move whose
    /// A0 hit count equals `base_hits`, bumped to `deadly_hits` at A9 —
    /// the hits-lane analogue of `ascension_attack_table_matches_real_moves`.
    #[test]
    fn ascension_hits_table_matches_real_moves() {
        fn move_hits(ai: &MonsterAi, move_id: &str) -> Option<u8> {
            ai.states.values().find_map(|s| match s {
                MonsterState::Move(m) if m.id == move_id => {
                    m.intents.iter().find_map(|i| match i {
                        Intent::MultiAttack { hits, .. } => Some(*hits),
                        _ => None,
                    })
                }
                _ => None,
            })
        }
        let mut fails = Vec::new();
        for &(kind, move_id, base, deadly) in ASCENSION_HITS_SCALING {
            if deadly <= base {
                fails.push(format!(
                    "{kind:?} {move_id}: deadly {deadly} <= base {base}"
                ));
                continue;
            }
            let ai = build_ai(kind, MonsterSpawnArgs::None, SpawnPosition::default());
            match move_hits(&ai, move_id) {
                None => fails.push(format!(
                    "{kind:?} {move_id}: no MultiAttack move with that id"
                )),
                Some(h) if h != base => {
                    fails.push(format!(
                        "{kind:?} {move_id}: A0 hits {h} != table base {base}"
                    ));
                }
                Some(_) => {
                    let mut ai9 = build_ai(kind, MonsterSpawnArgs::None, SpawnPosition::default());
                    apply_ascension_attack_scaling(&mut ai9, kind, 9);
                    let h9 = move_hits(&ai9, move_id).unwrap();
                    if h9 != deadly {
                        fails.push(format!(
                            "{kind:?} {move_id}: A9 hits {h9} != table deadly {deadly}"
                        ));
                    }
                }
            }
        }
        assert!(
            fails.is_empty(),
            "{} bad rows:\n{}",
            fails.len(),
            fails.join("\n")
        );
    }

    #[test]
    fn toadpole_attacks_scale_at_a9() {
        fn move_intent<'a>(ai: &'a MonsterAi, id: &str) -> &'a Intent {
            let Some(MonsterState::Move(m)) = ai.states.get(id) else {
                panic!("no move {id}");
            };
            &m.intents[0]
        }

        let a0 = build_ai_with_ascension(
            MonsterKind::Toadpole,
            MonsterSpawnArgs::None,
            SpawnPosition::default(),
            0,
        );
        assert!(matches!(
            move_intent(&a0, "SPIKE_SPIT_MOVE"),
            Intent::MultiAttack { damage: 3, hits: 3 }
        ));
        assert!(matches!(
            move_intent(&a0, "WHIRL_MOVE"),
            Intent::Attack { damage: 7 }
        ));

        let a9 = build_ai_with_ascension(
            MonsterKind::Toadpole,
            MonsterSpawnArgs::None,
            SpawnPosition::default(),
            9,
        );
        assert!(
            matches!(
                move_intent(&a9, "SPIKE_SPIT_MOVE"),
                Intent::MultiAttack { damage: 4, hits: 3 }
            ),
            "SPIKE_SPIT must be 4x3 at A9 (DeadlyEnemies), not 3x3"
        );
        assert!(
            matches!(move_intent(&a9, "WHIRL_MOVE"), Intent::Attack { damage: 8 }),
            "WHIRL must be 8 at A9 (DeadlyEnemies), not 7"
        );
    }

    /// Every [`ASCENSION_BLOCK_SCALING`] row must resolve to a real move
    /// whose A0 `Intent::Defend` block equals `base`, bumped to `deadly` at
    /// A9 — the block-lane analogue of
    /// `ascension_attack_table_matches_real_moves`.
    #[test]
    fn ascension_block_table_matches_real_moves() {
        fn move_block(ai: &MonsterAi, move_id: &str) -> Option<i32> {
            ai.states.values().find_map(|s| match s {
                MonsterState::Move(m) if m.id == move_id => {
                    m.intents.iter().find_map(|i| match i {
                        Intent::Defend { block } => Some(*block),
                        _ => None,
                    })
                }
                _ => None,
            })
        }
        let mut fails = Vec::new();
        for &(kind, move_id, base, deadly) in ASCENSION_BLOCK_SCALING {
            if deadly <= base {
                fails.push(format!(
                    "{kind:?} {move_id}: deadly {deadly} <= base {base}"
                ));
                continue;
            }
            let ai = build_ai(kind, MonsterSpawnArgs::None, SpawnPosition::default());
            match move_block(&ai, move_id) {
                None => fails.push(format!(
                    "{kind:?} {move_id}: no Defend intent on a move with that id"
                )),
                Some(b) if b != base => fails.push(format!(
                    "{kind:?} {move_id}: A0 block {b} != table base {base}"
                )),
                Some(_) => {
                    let mut ai9 = build_ai(kind, MonsterSpawnArgs::None, SpawnPosition::default());
                    apply_ascension_attack_scaling(&mut ai9, kind, 9);
                    let b9 = move_block(&ai9, move_id).unwrap();
                    if b9 != deadly {
                        fails.push(format!(
                            "{kind:?} {move_id}: A9 block {b9} != table deadly {deadly}"
                        ));
                    }
                }
            }
            // `deadly_block` — the seam the secondary-defend effect_fns use —
            // must agree with the table on both sides of the threshold.
            for (asc, want) in [(8u8, base), (9u8, deadly)] {
                let got = deadly_block(asc, kind, move_id, base);
                if got != want {
                    fails.push(format!(
                        "{kind:?} {move_id}: deadly_block(A{asc}) = {got} != {want}"
                    ));
                }
            }
        }
        assert!(
            fails.is_empty(),
            "{} bad block rows:\n{}",
            fails.len(),
            fails.join("\n")
        );
    }

    /// The four monsters whose Defend is a SECONDARY intent grant their
    /// block from an `effect_fn` (`perform_intent` only applies a move's
    /// PRIMARY intent), so the intent patch alone would leave the telegraph
    /// and the granted block disagreeing at A9. Drive the effect_fn itself.
    #[test]
    fn secondary_defend_block_grants_scale_at_a9() {
        use sts2_core::{CombatState, MonsterKind};

        let cases: &[(MonsterKind, &str, i32, i32)] = &[
            (MonsterKind::AxeRubyRaider, "SWING_1", 5, 6),
            (MonsterKind::AxeRubyRaider, "SWING_2", 5, 6),
            (MonsterKind::BowlbugEgg, "BITE", 7, 8),
            (MonsterKind::InfestedPrism, "RADIATE", 11, 13),
            (MonsterKind::TheObscura, "HARDENING_STRIKE_MOVE", 6, 7),
        ];
        let mut fails = Vec::new();
        for &(kind, move_id, base, deadly) in cases {
            for (asc, want) in [(0u8, base), (9u8, deadly)] {
                let mut state = CombatState {
                    ascension: asc,
                    ..CombatState::default()
                };
                let uid = state.spawn_enemy(kind);
                let ai = build_ai(kind, MonsterSpawnArgs::None, SpawnPosition::default());
                let Some(MonsterState::Move(m)) = ai.states.get(move_id) else {
                    fails.push(format!("{kind:?} {move_id}: no such move"));
                    continue;
                };
                (m.effect)(&mut state, uid);
                let got = state
                    .creatures
                    .iter()
                    .find(|c| c.id == uid.0)
                    .map_or(-1, |c| c.block);
                if got != want {
                    fails.push(format!(
                        "{kind:?} {move_id} A{asc}: granted {got} block != {want}"
                    ));
                }
            }
        }
        assert!(
            fails.is_empty(),
            "{} secondary-block mismatches:\n{}",
            fails.len(),
            fails.join("\n")
        );
    }

    #[test]
    fn entomancer_bees_hits_scale_at_a9() {
        fn move_intent<'a>(ai: &'a MonsterAi, id: &str) -> &'a Intent {
            let Some(MonsterState::Move(m)) = ai.states.get(id) else {
                panic!("no move {id}");
            };
            &m.intents[0]
        }
        let a0 = build_ai_with_ascension(
            MonsterKind::Entomancer,
            MonsterSpawnArgs::None,
            SpawnPosition::default(),
            0,
        );
        assert!(matches!(
            move_intent(&a0, "BEES"),
            Intent::MultiAttack { damage: 3, hits: 7 }
        ));
        let a9 = build_ai_with_ascension(
            MonsterKind::Entomancer,
            MonsterSpawnArgs::None,
            SpawnPosition::default(),
            9,
        );
        assert!(
            matches!(
                move_intent(&a9, "BEES"),
                Intent::MultiAttack { damage: 3, hits: 8 }
            ),
            "BEES must be 3x8 at A9 (per-hit stays 3)"
        );
    }

    #[test]
    fn on_spawn_self_buffs_scale_at_a9() {
        use sts2_core::powers::PowerKind;
        use sts2_core::{CombatState, MonsterKind};

        fn spawned_amount(kind: MonsterKind, asc: u8, power: PowerKind) -> i32 {
            let mut state = CombatState {
                ascension: asc,
                ..CombatState::default()
            };
            let uid = state.spawn_enemy(kind);
            let creature = state.creatures.iter().find(|c| c.id == uid.0).unwrap();
            let owned: Vec<_> = creature.powers.to_vec();
            state
                .powers
                .iter()
                .filter(|p| p.kind == power && owned.iter().any(|u| u.0 == p.id))
                .map(|p| p.amount)
                .sum()
        }

        for (kind, power, base, deadly) in [
            (MonsterKind::CorpseSlug, PowerKind::Ravenous, 4, 5),
            (MonsterKind::TestSubject, PowerKind::Enrage, 2, 3),
        ] {
            assert_eq!(
                spawned_amount(kind, 8, power),
                base,
                "{kind:?} {power:?} at A8 (below DeadlyEnemies)"
            );
            assert_eq!(
                spawned_amount(kind, 9, power),
                deadly,
                "{kind:?} {power:?} at A9 (DeadlyEnemies)"
            );
        }
    }

    /// The summed `power` stacks a fresh `kind` carries straight after
    /// `CombatState::spawn_enemy` — the real spawn path, which runs
    /// `apply_creature_spawn_buffs` — at `asc` on `version`.
    fn spawned_power(
        kind: MonsterKind,
        asc: u8,
        version: sts2_core::GameVersion,
        power: PowerKind,
    ) -> i32 {
        let mut state = sts2_core::CombatState {
            ascension: asc,
            game_version: version,
            ..sts2_core::CombatState::default()
        };
        let uid = state.spawn_enemy(kind);
        let creature = state.creatures.iter().find(|c| c.id == uid.0).unwrap();
        creature
            .powers
            .iter()
            .filter_map(|pu| state.powers.get_by_id(pu.0))
            .filter(|p| p.kind == power)
            .map(|p| p.amount)
            .sum()
    }

    fn decomp_monsters_dir(version: sts2_core::GameVersion) -> Option<std::path::PathBuf> {
        let tag = match version {
            sts2_core::GameVersion::V0_107_1 => "v0.107.1",
            sts2_core::GameVersion::V0_111_0 => "v0.111.0",
        };
        let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(format!(
            "../../../sts2-wiki/decompiled/{tag}/MegaCrit.Sts2.Core.Models.Monsters"
        ));
        dir.is_dir().then_some(dir)
    }

    fn ported_monster_sources(dir: &std::path::Path) -> Vec<(MonsterKind, String)> {
        let mut out = Vec::new();
        let mut entries: Vec<_> = std::fs::read_dir(dir)
            .expect("decomp dir readable")
            .flatten()
            .map(|e| e.path())
            .collect();
        entries.sort();
        for path in entries {
            if path.extension().is_none_or(|e| e != "cs") {
                continue;
            }
            let Some(class) = path.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            let Some(&kind) = MonsterKind::ALL_KNOWN
                .iter()
                .find(|k| k.python_name() == class)
            else {
                continue;
            };
            out.push((
                kind,
                std::fs::read_to_string(&path).expect("decomp readable"),
            ));
        }
        out
    }

    fn ascension_pair(line: &str) -> Option<(&str, i32, i32)> {
        let (_, rest) = line.split_once("AscensionHelper.GetValueIfAscension(AscensionLevel.")?;
        let (level, rest) = rest.split_once(", ")?;
        let args = rest.split(')').next()?;
        let (scaled, base) = args.split_once(", ")?;
        Some((
            level,
            scaled.trim().parse().ok()?,
            base.trim().parse().ok()?,
        ))
    }

    #[test]
    fn on_spawn_powers_match_every_scaling_after_added_to_room_amount() {
        use sts2_core::GameVersion;

        for (version, floor) in [(GameVersion::V0_107_1, 10), (GameVersion::V0_111_0, 11)] {
            let Some(dir) = decomp_monsters_dir(version) else {
                eprintln!("skipping: decomp for {version:?} not present");
                return;
            };
            let mut rows = 0usize;
            let mut fails = Vec::new();
            for (kind, src) in ported_monster_sources(&dir) {
                // Class-level properties: name -> (level, scaled, base).
                let mut pairs: Vec<(String, (String, i32, i32))> = Vec::new();
                for line in src.lines() {
                    let Some((level, scaled, base)) = ascension_pair(line) else {
                        continue;
                    };
                    let head = line
                        .split("AscensionHelper.")
                        .next()
                        .unwrap_or("")
                        .trim_end()
                        .trim_end_matches(['=', '>', ' ']);
                    let name = head
                        .rsplit(|c: char| !c.is_alphanumeric() && c != '_')
                        .next()
                        .unwrap_or("")
                        .to_string();
                    pairs.push((name, (level.to_string(), scaled, base)));
                }
                // The `AfterAddedToRoom` body, by brace matching.
                let Some(start) = src.find("Task AfterAddedToRoom()") else {
                    continue;
                };
                let open = start + src[start..].find('{').expect("body brace");
                let mut depth = 0i32;
                let mut end = open;
                for (i, c) in src[open..].char_indices() {
                    match c {
                        '{' => depth += 1,
                        '}' => {
                            depth -= 1;
                            if depth == 0 {
                                end = open + i;
                                break;
                            }
                        }
                        _ => {}
                    }
                }
                for line in src[open..end].lines() {
                    let Some((_, after)) = line.split_once("PowerCmd.Apply<") else {
                        continue;
                    };
                    let Some((power_class, args)) = after.split_once(">(") else {
                        continue;
                    };
                    let Some((_, amount_tail)) = args.split_once("base.Creature, ") else {
                        continue;
                    };
                    let amount = amount_tail.split(',').next().unwrap_or("").trim();
                    let Some((_, (level, scaled, base))) = pairs.iter().find(|(n, _)| n == amount)
                    else {
                        continue; // a literal amount
                    };
                    if scaled == base {
                        continue;
                    }
                    rows += 1;
                    let stem = power_class
                        .strip_suffix("Power")
                        .unwrap_or(power_class)
                        .to_ascii_uppercase();
                    let Some(power) = PowerKind::all_for(version)
                        .into_iter()
                        .find(|p| p.python_name().replace('_', "") == stem)
                    else {
                        fails.push(format!("{kind:?}: no PowerKind for {power_class}"));
                        continue;
                    };
                    let threshold = match level.as_str() {
                        "ToughEnemies" => sts2_core::AscensionLevel::ToughEnemies as u8,
                        "DeadlyEnemies" => sts2_core::AscensionLevel::DeadlyEnemies as u8,
                        other => {
                            fails.push(format!("{kind:?} {power:?}: unexpected level {other}"));
                            continue;
                        }
                    };
                    if !kind.on_spawn_self_buffs().contains(&(power, *base)) {
                        fails.push(format!(
                            "{kind:?}: on_spawn_self_buffs lacks ({power:?}, {base})"
                        ));
                    }
                    for (asc, want) in [(threshold - 1, *base), (threshold, *scaled), (10, *scaled)]
                    {
                        let got = spawned_power(kind, asc, version, power);
                        if got != want {
                            fails.push(format!(
                                "{kind:?} {power:?} A{asc} {version:?}: spawned {got} != C# {want}"
                            ));
                        }
                    }
                }
            }
            assert!(
                rows >= floor,
                "{version:?}: only {rows} scaled AfterAddedToRoom applies parsed (floor {floor})"
            );
            assert!(
                fails.is_empty(),
                "{version:?}: {} on-spawn amount(s) differ from the decomp:\n{}",
                fails.len(),
                fails.join("\n")
            );
        }
    }

    /// The first intent of `move_id` matching `pick`, and its index.
    fn move_intent_where(
        ai: &MonsterAi,
        move_id: &str,
        pick: impl Fn(&Intent) -> bool,
    ) -> Option<(usize, Intent)> {
        let Some(MonsterState::Move(m)) = ai.states.get(move_id) else {
            return None;
        };
        m.intents
            .iter()
            .enumerate()
            .find(|(_, i)| pick(i))
            .map(|(n, i)| (n, *i))
    }

    /// Run `kind`'s `move_id` effect_fn on a fresh `kind` (spawned at `asc` on
    /// `version`, then cut to 1 HP) and return the block + HP it gained.
    fn effect_gain(
        kind: MonsterKind,
        move_id: &str,
        asc: u8,
        version: sts2_core::GameVersion,
    ) -> Option<i32> {
        let mut state = sts2_core::CombatState {
            ascension: asc,
            game_version: version,
            ..sts2_core::CombatState::default()
        };
        let uid = state.spawn_enemy(kind);
        let ai = crate::monster_dispatch::build_ai_for_version(
            kind,
            MonsterSpawnArgs::None,
            SpawnPosition::default(),
            asc,
            version,
        );
        let Some(MonsterState::Move(m)) = ai.states.get(move_id) else {
            return None;
        };
        let effect = m.effect;
        let snapshot = |st: &sts2_core::CombatState| {
            st.creatures
                .iter()
                .find(|c| c.id == uid.0)
                .map(|c| (c.block, c.current_hp))
                .unwrap()
        };
        if let Some(c) = state.creatures.iter_mut().find(|c| c.id == uid.0) {
            c.current_hp = 1;
        }
        let (b0, h0) = snapshot(&state);
        effect(&mut state, uid);
        let (b1, h1) = snapshot(&state);
        Some((b1 - b0) + (h1 - h0))
    }

    /// The block a move grants at `asc`: its `Intent::Defend` telegraph, and —
    /// when the Defend is not the primary intent, so `perform_intent` drops
    /// it — what its effect_fn actually grants (the two must agree).
    fn move_block(
        kind: MonsterKind,
        move_id: &str,
        asc: u8,
        version: sts2_core::GameVersion,
    ) -> Result<i32, String> {
        let ai = crate::monster_dispatch::build_ai_for_version(
            kind,
            MonsterSpawnArgs::None,
            SpawnPosition::default(),
            asc,
            version,
        );
        let Some((at, Intent::Defend { block })) =
            move_intent_where(&ai, move_id, |i| matches!(i, Intent::Defend { .. }))
        else {
            return Err(format!("{kind:?} {move_id}: no Defend intent"));
        };
        if at == 0 {
            return Ok(block);
        }
        let granted = effect_gain(kind, move_id, asc, version)
            .ok_or_else(|| format!("{kind:?} {move_id}: no such move"))?;
        if granted == block {
            Ok(block)
        } else {
            Err(format!(
                "{kind:?} {move_id} A{asc} {version:?}: telegraphs {block} but grants {granted}"
            ))
        }
    }

    #[test]
    fn tough_enemies_move_blocks_scale_at_a8_858() {
        use sts2_core::GameVersion;
        let cases: &[(MonsterKind, &str, i32, i32)] = &[
            (MonsterKind::LouseProgenitor, "CURL_AND_GROW_MOVE", 14, 18),
            (MonsterKind::InfestedPrism, "PULSATE", 20, 22),
            (MonsterKind::Tunneler, "BURROW_MOVE", 32, 37),
            (MonsterKind::MagiKnight, "FIRST_POWER_SHIELD", 5, 9),
            (MonsterKind::MagiKnight, "PREP", 5, 9),
            (MonsterKind::LagavulinMatriarch, "SLASH2", 12, 14),
        ];
        let mut fails = Vec::new();
        for &(kind, move_id, base, tough) in cases {
            for version in GameVersion::ALL {
                for (asc, want) in [(0u8, base), (7, base), (8, tough), (10, tough)] {
                    match move_block(kind, move_id, asc, version) {
                        Ok(got) if got == want => {}
                        Ok(got) => fails.push(format!(
                            "{kind:?} {move_id} A{asc} {version:?}: block {got} != {want}"
                        )),
                        Err(e) => fails.push(e),
                    }
                }
            }
        }
        assert!(
            fails.is_empty(),
            "{} wrong:\n{}",
            fails.len(),
            fails.join("\n")
        );
    }

    #[test]
    fn gremlin_merc_attacks_scale_at_a8_858() {
        use sts2_core::GameVersion;
        let mut fails = Vec::new();
        for (move_id, base, tough) in [("GIMME", 7, 8), ("DOUBLE_SMASH", 6, 7), ("HEHE", 8, 9)] {
            for version in GameVersion::ALL {
                for (asc, want) in [(0u8, base), (7, base), (8, tough), (9, tough)] {
                    let ai = crate::monster_dispatch::build_ai_for_version(
                        MonsterKind::GremlinMerc,
                        MonsterSpawnArgs::None,
                        SpawnPosition::default(),
                        asc,
                        version,
                    );
                    let got = move_attack_damage(&ai, move_id);
                    if got != Some(want) {
                        fails.push(format!("{move_id} A{asc} {version:?}: {got:?} != {want}"));
                    }
                }
            }
        }
        assert!(fails.is_empty(), "{}", fails.join("\n"));
    }

    #[derive(Debug)]
    enum Tough {
        /// An `AfterAddedToRoom` self-power, read after `spawn_enemy`.
        SpawnPower(PowerKind),
        /// A move's block — see [`move_block`].
        Block(&'static str),
        /// A move's attack damage.
        Damage(&'static str),
        /// Block + HP a move's effect_fn gives its owner (read inline).
        Effect(&'static str),
        MinHp,
        /// ToughEgg's hatchling HP band ends.
        HatchlingMin,
        HatchlingMax,
        ReviveHp(u8),
    }

    const TOUGH_ENEMIES_MEMBERS: &[(&str, &str, i32, i32, &[Tough])] = &[
        (
            "FrogKnight",
            "PlatingAmount",
            15,
            19,
            &[Tough::SpawnPower(PowerKind::Plating)],
        ),
        (
            "GremlinMerc",
            "GimmeDamage",
            7,
            8,
            &[Tough::Damage("GIMME")],
        ),
        (
            "GremlinMerc",
            "DoubleSmashDamage",
            6,
            7,
            &[Tough::Damage("DOUBLE_SMASH")],
        ),
        ("GremlinMerc", "HeheDamage", 8, 9, &[Tough::Damage("HEHE")]),
        (
            "InfestedPrism",
            "PulsateBlock",
            20,
            22,
            &[Tough::Block("PULSATE")],
        ),
        (
            "LagavulinMatriarch",
            "Slash2Block",
            12,
            14,
            &[Tough::Block("SLASH2")],
        ),
        (
            "LouseProgenitor",
            "CurlBlock",
            14,
            18,
            &[
                Tough::SpawnPower(PowerKind::CurlUp),
                Tough::Block("CURL_AND_GROW_MOVE"),
            ],
        ),
        (
            "MagiKnight",
            "PowerShieldBlock",
            5,
            9,
            &[Tough::Block("FIRST_POWER_SHIELD"), Tough::Block("PREP")],
        ),
        ("Nibbit", "SliceBlock", 5, 6, &[Tough::Effect("SLICE")]),
        (
            "PhantasmalGardener",
            "SkittishAmount",
            6,
            7,
            &[Tough::SpawnPower(PowerKind::Skittish)],
        ),
        (
            "Seapunk",
            "BubbleBlock",
            7,
            8,
            &[Tough::Block("BUBBLE_BURP")],
        ),
        (
            "SewerClam",
            "valueIfAscension",
            8,
            9,
            &[Tough::SpawnPower(PowerKind::Plating)],
        ),
        (
            "SlumberingBeetle",
            "PlatingAmount",
            15,
            18,
            &[Tough::SpawnPower(PowerKind::Plating)],
        ),
        (
            "TerrorEel",
            "ShriekAmount",
            70,
            75,
            &[Tough::SpawnPower(PowerKind::Shriek)],
        ),
        ("TestSubject", "FirstFormHp", 100, 111, &[Tough::MinHp]),
        (
            "TestSubject",
            "SecondFormHp",
            200,
            212,
            &[Tough::ReviveHp(1)],
        ),
        (
            "TestSubject",
            "ThirdFormHp",
            300,
            313,
            &[Tough::ReviveHp(2)],
        ),
        ("ToughEgg", "HatchlingMinHp", 19, 20, &[Tough::HatchlingMin]),
        ("ToughEgg", "HatchlingMaxHp", 22, 23, &[Tough::HatchlingMax]),
        (
            "Tunneler",
            "BlockGain",
            32,
            37,
            &[Tough::Block("BURROW_MOVE")],
        ),
        (
            "Vantom",
            "SlipperyAmt",
            8,
            9,
            &[Tough::SpawnPower(PowerKind::Slippery)],
        ),
        (
            "WaterfallGiant",
            "SiphonHeal",
            10,
            15,
            &[Tough::Effect("SIPHON")],
        ),
    ];

    fn hatchling_band(asc: u8, version: sts2_core::GameVersion) -> (i32, i32) {
        let ai = crate::monster_dispatch::build_ai_for_version(
            MonsterKind::ToughEgg,
            MonsterSpawnArgs::None,
            SpawnPosition::default(),
            asc,
            version,
        );
        let Some(MonsterState::Move(hatch)) = ai.states.get("HATCH_MOVE") else {
            panic!("ToughEgg has no HATCH_MOVE");
        };
        let hatch = hatch.effect;
        let rolls: Vec<i32> = (0..400)
            .map(|seed| {
                let mut state = sts2_core::CombatState {
                    ascension: asc,
                    game_version: version,
                    run_rng: sts2_core::run_rng_set::RunRngSet::new(seed),
                    ..sts2_core::CombatState::default()
                };
                let egg = state.spawn_enemy(MonsterKind::ToughEgg);
                hatch(&mut state, egg);
                state
                    .creatures
                    .iter()
                    .find(|c| c.id == egg.0)
                    .unwrap()
                    .max_hp
            })
            .collect();
        let lo = *rolls.iter().min().unwrap();
        let hi = *rolls.iter().max().unwrap();
        let exclusive = version < sts2_core::GameVersion::V0_111_0;
        (lo, if exclusive { hi + 1 } else { hi })
    }

    /// What the engine yields for one counterpart at `asc` on `version`.
    fn tough_observed(
        kind: MonsterKind,
        use_: &Tough,
        asc: u8,
        version: sts2_core::GameVersion,
    ) -> Result<i32, String> {
        Ok(match use_ {
            Tough::SpawnPower(p) => spawned_power(kind, asc, version, *p),
            Tough::Block(m) => move_block(kind, m, asc, version)?,
            Tough::Damage(m) => {
                let ai = crate::monster_dispatch::build_ai_for_version(
                    kind,
                    MonsterSpawnArgs::None,
                    SpawnPosition::default(),
                    asc,
                    version,
                );
                move_attack_damage(&ai, m).ok_or_else(|| format!("{kind:?} {m}: no attack"))?
            }
            Tough::Effect(m) => effect_gain(kind, m, asc, version)
                .ok_or_else(|| format!("{kind:?} {m}: no such move"))?,
            Tough::MinHp => kind.min_initial_hp_for(asc, version),
            Tough::HatchlingMin => hatchling_band(asc, version).0,
            Tough::HatchlingMax => hatchling_band(asc, version).1,
            Tough::ReviveHp(n) => {
                let mut state = sts2_core::CombatState {
                    ascension: asc,
                    game_version: version,
                    ..sts2_core::CombatState::default()
                };
                let uid = state.spawn_enemy(kind);
                for _ in 0..*n {
                    if let Some(c) = state.creatures.iter_mut().find(|c| c.id == uid.0) {
                        c.current_hp = 0;
                    }
                    crate::monsters::act3_glory::adaptable_after_death(&mut state, uid);
                }
                let c = state.creatures.iter().find(|c| c.id == uid.0).unwrap();
                if c.current_hp != c.max_hp {
                    return Err(format!(
                        "{kind:?} revive {n}: hp {}/{}",
                        c.current_hp, c.max_hp
                    ));
                }
                c.max_hp
            }
        })
    }

    #[test]
    fn tough_enemies_members_all_have_an_engine_counterpart_858() {
        use sts2_core::GameVersion;

        for version in GameVersion::ALL {
            let Some(dir) = decomp_monsters_dir(version) else {
                eprintln!("skipping: decomp for {version:?} not present");
                return;
            };
            let mut hp_members = 0usize;
            let mut other_members = 0usize;
            let mut seen_rows = vec![false; TOUGH_ENEMIES_MEMBERS.len()];
            let mut fails = Vec::new();
            for (kind, src) in ported_monster_sources(&dir) {
                let class = kind.python_name();
                let mut enclosing = String::new();
                for line in src.lines() {
                    // The member a lowercase local belongs to is the last
                    // declared property / method name.
                    let trimmed = line.trim_start();
                    if trimmed.starts_with("public ") || trimmed.starts_with("private ") {
                        if let Some(name) = trimmed
                            .split('(')
                            .next()
                            .and_then(|h| h.split(" =>").next())
                            .and_then(|h| h.split_whitespace().last())
                        {
                            enclosing = name.to_string();
                        }
                    }
                    let Some(("ToughEnemies", tough, base)) = ascension_pair(line) else {
                        continue;
                    };
                    if tough == base {
                        continue;
                    }
                    let head = line
                        .split("AscensionHelper.")
                        .next()
                        .unwrap_or("")
                        .trim_end()
                        .trim_end_matches(['=', '>', ' ']);
                    let member = head
                        .rsplit(|c: char| !c.is_alphanumeric() && c != '_')
                        .next()
                        .unwrap_or("");
                    if member == "MinInitialHp" || member == "MaxInitialHp" {
                        hp_members += 1;
                        for (asc, want) in [(7u8, base), (8, tough), (10, tough)] {
                            let got = if member == "MinInitialHp" {
                                kind.min_initial_hp_for(asc, version)
                            } else {
                                kind.max_initial_hp_for(asc, version)
                            };
                            if got != want {
                                fails.push(format!(
                                    "{class}.{member} A{asc} {version:?}: engine {got} != C# {want}"
                                ));
                            }
                        }
                        continue;
                    }
                    other_members += 1;
                    let Some(row) = TOUGH_ENEMIES_MEMBERS
                        .iter()
                        .position(|r| r.0 == class && r.1 == member)
                    else {
                        fails.push(format!(
                            "{class}.{member} (ToughEnemies {tough}/{base}, in `{enclosing}`) \
                             has no TOUGH_ENEMIES_MEMBERS row — is it modelled?"
                        ));
                        continue;
                    };
                    seen_rows[row] = true;
                    let (_, _, row_base, row_tough, uses) = TOUGH_ENEMIES_MEMBERS[row];
                    if (row_base, row_tough) != (base, tough) {
                        fails.push(format!(
                            "{class}.{member}: row says {row_base}/{row_tough}, C# {base}/{tough}"
                        ));
                    }
                    // Every read of the member, minus its declaration and the
                    // intent constructors (a telegraph, not an application).
                    let reads = src
                        .lines()
                        .filter(|l| {
                            !l.contains("GetValueIfAscension") && !l.contains("new MoveState(")
                        })
                        .filter(|l| {
                            l.split(|c: char| !c.is_alphanumeric() && c != '_')
                                .any(|w| w == member)
                        })
                        .count();
                    if reads != uses.len() {
                        fails.push(format!(
                            "{class}.{member}: C# reads it {reads}x, the row lists {} use(s)",
                            uses.len()
                        ));
                    }
                    for use_ in uses {
                        for (asc, want) in [(7u8, base), (8, tough), (10, tough)] {
                            match tough_observed(kind, use_, asc, version) {
                                Ok(got) if got == want => {}
                                Ok(got) => fails.push(format!(
                                    "{class}.{member} {use_:?} A{asc} {version:?}: engine {got} != C# {want}"
                                )),
                                Err(e) => fails.push(e),
                            }
                        }
                    }
                }
            }
            for (row, seen) in TOUGH_ENEMIES_MEMBERS.iter().zip(&seen_rows) {
                if !seen {
                    fails.push(format!(
                        "{}.{}: row not found in the {version:?} decomp",
                        row.0, row.1
                    ));
                }
            }
            assert!(
                hp_members >= 149 && other_members >= 22,
                "{version:?}: scan found only {hp_members} HP / {other_members} other \
                 ToughEnemies members — is the parse broken?"
            );
            assert!(
                fails.is_empty(),
                "{version:?}: {} ToughEnemies member(s) not honoured:\n{}",
                fails.len(),
                fails.join("\n")
            );
        }
    }

    /// Properties whose A9 value is honoured somewhere other than the four
    /// tables, listed so the completeness guard below stays exhaustive
    /// instead of silently ignoring a lane. `(class, property, where)`.
    const ACCOUNTED_ELSEWHERE: &[(&str, &str, &str)] = &[
        (
            "Axebot",
            "BootUpStrGain",
            "axebot_boot_up_strength reads it directly; the amount is multiplied \
             by (2 - StockAmount), which the flat buff-case harness cannot express, \
             so axebot_stock_after_death re-telegraphs BOOT_UP once the stock is set",
        ),
        (
            "CorpseSlug",
            "RavenousStr",
            "AfterAddedToRoom power — MonsterKind::on_spawn_self_buff_deadly",
        ),
        (
            "TestSubject",
            "EnrageAmount",
            "AfterAddedToRoom power — MonsterKind::on_spawn_self_buff_deadly",
        ),
        (
            "TestSubject",
            "BurningGrowlBurnCount",
            "a Burn STATUS-CARD count, not a power — \
             test_subject::BURNING_GROWL_BURN_COUNT_DEADLY",
        ),
        (
            "Aeonglass",
            "WitherAmount",
            "a Wither STATUS-CARD count, not a power — read inline by \
             aeonglass_increasing_intensity_effect",
        ),
    ];

    #[test]
    fn ascension_attack_table_covers_every_scaling_decomp_property() {
        use std::collections::BTreeMap;

        let Some(dir) = decomp_monsters_dir(sts2_core::GameVersion::V0_107_1) else {
            eprintln!("skipping: v0.107.1 decomp dir not present");
            return;
        };
        let Ok(entries) = std::fs::read_dir(&dir) else {
            eprintln!("skipping: decomp dir not readable at {}", dir.display());
            return;
        };

        // lane name -> class name -> how many values we carry for it.
        let mut have: BTreeMap<&str, BTreeMap<&str, usize>> = BTreeMap::new();
        for &(kind, ..) in ASCENSION_ATTACK_SCALING {
            *have
                .entry("damage")
                .or_default()
                .entry(kind.python_name())
                .or_default() += 1;
        }
        for &(kind, ..) in ASCENSION_BLOCK_SCALING {
            *have
                .entry("block")
                .or_default()
                .entry(kind.python_name())
                .or_default() += 1;
        }
        for &(kind, ..) in ASCENSION_HITS_SCALING {
            *have
                .entry("hits")
                .or_default()
                .entry(kind.python_name())
                .or_default() += 1;
        }
        for &(kind, ..) in ASCENSION_BUFF_SCALING {
            *have
                .entry("other")
                .or_default()
                .entry(kind.python_name())
                .or_default() += 1;
        }
        for &(class, ..) in ACCOUNTED_ELSEWHERE {
            *have.entry("other").or_default().entry(class).or_default() += 1;
        }

        let mut want: BTreeMap<&str, BTreeMap<String, usize>> = BTreeMap::new();
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().is_none_or(|e| e != "cs") {
                continue;
            }
            let Some(class) = path.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            // Only classes we have actually ported.
            if !MonsterKind::ALL_KNOWN
                .iter()
                .any(|k| k.python_name() == class)
            {
                continue;
            }
            let Ok(src) = std::fs::read_to_string(&path) else {
                continue;
            };
            let mut member = "";
            for line in src.lines() {
                if let Some(rest) = line.trim().strip_prefix("private int ") {
                    member = rest
                        .split(|c: char| !c.is_alphanumeric() && c != '_')
                        .next()
                        .unwrap_or("");
                }
                let Some((head, args)) = line.split_once(
                    "AscensionHelper.GetValueIfAscension(AscensionLevel.DeadlyEnemies, ",
                ) else {
                    continue;
                };
                let Some(args) = args.split(')').next() else {
                    continue;
                };
                let Some((deadly, base)) = args.split_once(", ") else {
                    continue;
                };
                if deadly.trim() == base.trim() {
                    continue;
                }
                // Member name: the last identifier before `=>` / `=`.
                let token = head
                    .trim_end()
                    .trim_end_matches(['=', '>', ' '])
                    .rsplit(|c: char| !c.is_alphanumeric() && c != '_')
                    .next()
                    .unwrap_or("");
                let name = if token.starts_with(|c: char| c.is_lowercase()) {
                    member
                } else {
                    token
                };
                let lane = if name.ends_with("Damage") {
                    "damage"
                } else if name.ends_with("Block") {
                    "block"
                } else if name.ends_with("Repeat") || name.ends_with("Repeats") {
                    "hits"
                } else {
                    "other"
                };
                *want
                    .entry(lane)
                    .or_default()
                    .entry(class.to_string())
                    .or_default() += 1;
            }
        }

        let mut fails = Vec::new();
        for (lane, classes) in &want {
            for (class, n) in classes {
                let got = have
                    .get(lane)
                    .and_then(|m| m.get(class.as_str()))
                    .copied()
                    .unwrap_or(0);
                if got < *n {
                    fails.push(format!(
                        "{class}: {n} scaling `{lane}` member(s) in the decomp, \
                         but we carry only {got}"
                    ));
                }
            }
        }
        assert!(
            fails.is_empty(),
            "{} monster/lane pair(s) under-covered by the ascension tables:\n{}",
            fails.len(),
            fails.join("\n")
        );
    }

    /// GH #796: every [`V0111_ATTACK_VALUES`] row resolves to a real attack
    /// move of the v0.111.0 build whose A0 damage is `base` and whose A9
    /// damage is `deadly`.
    #[test]
    fn v0111_attack_table_matches_real_moves_v0111() {
        use sts2_core::GameVersion;
        let mut fails = Vec::new();
        for &(kind, move_id, base, deadly) in V0111_ATTACK_VALUES {
            for (asc, want) in [(0_u8, base), (9_u8, deadly)] {
                let ai = crate::monster_dispatch::build_ai_for_version(
                    kind,
                    MonsterSpawnArgs::None,
                    SpawnPosition::default(),
                    asc,
                    GameVersion::V0_111_0,
                );
                match move_attack_damage(&ai, move_id) {
                    Some(d) if d == want => {}
                    got => fails.push(format!("{kind:?} {move_id} A{asc}: {got:?} != {want}")),
                }
            }
        }
        assert!(fails.is_empty(), "{}", fails.join("\n"));
    }

    /// The v0.111.0 table never touches a v0.107.1 build: for every kind it
    /// names, the v0.107.1 AI is exactly what `build_ai_with_ascension` built
    /// before the table existed.
    #[test]
    fn v0111_attack_table_leaves_v0107_untouched() {
        use sts2_core::GameVersion;
        for &(kind, ..) in V0111_ATTACK_VALUES {
            for asc in [0_u8, 9] {
                let mut legacy = build_ai(kind, MonsterSpawnArgs::None, SpawnPosition::default());
                apply_ascension_attack_scaling(&mut legacy, kind, asc);
                let built = crate::monster_dispatch::build_ai_for_version(
                    kind,
                    MonsterSpawnArgs::None,
                    SpawnPosition::default(),
                    asc,
                    GameVersion::V0_107_1,
                );
                let ids: Vec<_> = legacy.states.keys().copied().collect();
                assert_eq!(ids, built.states.keys().copied().collect::<Vec<_>>());
                for id in ids {
                    assert_eq!(
                        move_attack_damage(&legacy, id),
                        move_attack_damage(&built, id),
                        "{kind:?} {id} A{asc}"
                    );
                }
            }
        }
    }

    /// Below the DeadlyEnemies threshold the patch is a no-op.
    #[test]
    fn ascension_attack_scaling_noop_below_a9() {
        if let Some(&(kind, move_id, base, _)) = ASCENSION_ATTACK_SCALING.first() {
            let mut ai = build_ai(kind, MonsterSpawnArgs::None, SpawnPosition::default());
            apply_ascension_attack_scaling(&mut ai, kind, 8);
            assert_eq!(move_attack_damage(&ai, move_id), Some(base));
        }
    }
    #[test]
    fn ascension_buff_scaling_matches_csharp() {
        use sts2_core::powers::PowerKind;
        use sts2_core::CombatState;

        fn total_power(state: &CombatState, kind: PowerKind) -> i32 {
            state
                .powers
                .iter()
                .filter(|p| p.kind == kind)
                .map(|p| p.amount)
                .sum()
        }

        let cases = ASCENSION_BUFF_SCALING;
        let mut fails = Vec::new();
        for &(kind, move_id, power, base, deadly) in cases {
            for (asc, expected) in [(0u8, base), (9u8, deadly)] {
                let mut state = CombatState {
                    ascension: asc,
                    ..CombatState::default()
                };
                let uid = state.spawn_enemy(kind);
                let ai = build_ai(kind, MonsterSpawnArgs::None, SpawnPosition::default());
                let Some(MonsterState::Move(m)) = ai.states.get(move_id) else {
                    fails.push(format!("{kind:?} {move_id}: no such move"));
                    continue;
                };
                let effect = m.effect;
                let before = total_power(&state, power);
                effect(&mut state, uid);
                let got = total_power(&state, power) - before;
                if got != expected {
                    fails.push(format!(
                        "{kind:?} {move_id} {power:?} A{asc}: applied {got} != {expected}"
                    ));
                }
                // The row also drives the telegraph (GH #893).
                for version in sts2_core::GameVersion::ALL {
                    let built = crate::monster_dispatch::build_ai_for_version(
                        kind,
                        MonsterSpawnArgs::None,
                        SpawnPosition::default(),
                        asc,
                        version,
                    );
                    let shown = move_intent_where(
                        &built,
                        move_id,
                        |i| matches!(i, Intent::Buff { kind: p, .. } if *p == power),
                    );
                    if !matches!(shown, Some((_, Intent::Buff { amount, .. })) if amount == expected)
                    {
                        fails.push(format!(
                            "{kind:?} {move_id} {power:?} A{asc} {version:?}: telegraph \
                             {shown:?} != {expected}"
                        ));
                    }
                }
            }
        }
        // v0.111.0-only rows: telegraph and grant on that build, and the
        // v0.107.1 build keeps its own (unscaled) value.
        for &(kind, move_id, power, base, deadly) in V0111_BUFF_VALUES {
            for (asc, expected) in [(0u8, base), (9u8, deadly)] {
                assert_eq!(
                    scaled_buff(
                        asc,
                        sts2_core::GameVersion::V0_111_0,
                        kind,
                        move_id,
                        power,
                        -1
                    ),
                    expected,
                    "{kind:?} {move_id} A{asc}"
                );
                assert_eq!(
                    scaled_buff(
                        asc,
                        sts2_core::GameVersion::V0_107_1,
                        kind,
                        move_id,
                        power,
                        -1
                    ),
                    -1,
                    "{kind:?} {move_id} A{asc} must not scale on v0.107.1"
                );
            }
        }
        assert!(
            fails.is_empty(),
            "{} buff mismatches:\n{}",
            fails.len(),
            fails.join("\n")
        );
    }
}
