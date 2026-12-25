pub const MAX_POTIONS: usize = 10;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CharacterId {
    Ironclad,
    Silent,
    Defect,
    Regent,
    Necrobinder,
}

/// Potion rarity bucket. Mirrors
/// `sts2-rl-agent@01c094d:sts2_env/core/enums.py::PotionRarity` exactly.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PotionRarity {
    None,
    Common,
    Uncommon,
    Rare,
    Event,
    Token,
}

/// When a potion is drinkable. Mirrors `PotionUsageType`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PotionUsageType {
    /// Only legal inside `PlayerPlayPhase`.
    CombatOnly,
    /// Legal inside combat AND on the map.
    AnyTime,
    /// Auto-fires when triggered (`FairyInABottle` on lethal damage).
    Automatic,
}

/// Required target shape for a potion. Mirrors `PotionTargetType`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PotionTargetType {
    Self_,
    AnyEnemy,
    AllEnemies,
    AnyPlayer,
}

/// Potion discriminant. One variant per Python `PotionModel` registered
/// in `sts2_env/potions/all.py` at pin `01c094d` (63 total).
///
/// Variant order matches the Python file's `_r(...)` declaration order
/// so the (eventual) parity exporter walks the same sequence.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[non_exhaustive]
pub enum PotionKind {
    // ── Common (20) ─────────────────────────────────────────────────
    AttackPotion,
    BlockPotion,
    BloodPotion,
    ColorlessPotion,
    DexterityPotion,
    EnergyPotion,
    ExplosiveAmpoule,
    FirePotion,
    FlexPotion,
    FocusPotion,
    PoisonPotion,
    PotionOfDoom,
    PowerPotion,
    SkillPotion,
    SpeedPotion,
    StarPotion,
    StrengthPotion,
    SwiftPotion,
    VulnerablePotion,
    WeakPotion,
    // ── Uncommon (20) ──────────────────────────────────────────────
    Ashwater,
    BlessingOfTheForge,
    BoneBrew,
    Clarity,
    CunningPotion,
    CureAll,
    Duplicator,
    Fortifier,
    FyshOil,
    GamblersBrew,
    HeartOfIron,
    KingsCourage,
    LiquidBronze,
    PotionOfBinding,
    PotionOfCapacity,
    PowderedDemise,
    RadiantTincture,
    RegenPotion,
    StableSerum,
    TouchOfInsanity,
    // ── Rare (20) ──────────────────────────────────────────────────
    BeetleJuice,
    BottledPotential,
    CosmicConcoction,
    DistilledChaos,
    DropletOfPrecognition,
    EntropicBrew,
    EssenceOfDarkness,
    FairyInABottle,
    FruitJuice,
    GhostInAJar,
    GigantificationPotion,
    LiquidMemories,
    LuckyTonic,
    MazalethsGift,
    OrobicAcid,
    PotOfGhouls,
    ShacklingPotion,
    ShipInABottle,
    SneckoOil,
    SoldiersStew,
    // ── Event / Token (3) ──────────────────────────────────────────
    FoulPotion,
    GlowwaterPotion,
    PotionShapedRock,
    Ambergris,
}

impl PotionKind {
    /// Python `PotionId.<self>.name` — the string the parity exporter
    /// writes (future Phase-7 work). Upper-snake-case mirroring
    /// Python's `enum.auto()` member naming.
    #[must_use]
    pub const fn python_name(self) -> &'static str {
        match self {
            PotionKind::AttackPotion => "ATTACK_POTION",
            PotionKind::BlockPotion => "BLOCK_POTION",
            PotionKind::BloodPotion => "BLOOD_POTION",
            PotionKind::ColorlessPotion => "COLORLESS_POTION",
            PotionKind::DexterityPotion => "DEXTERITY_POTION",
            PotionKind::EnergyPotion => "ENERGY_POTION",
            PotionKind::ExplosiveAmpoule => "EXPLOSIVE_AMPOULE",
            PotionKind::FirePotion => "FIRE_POTION",
            PotionKind::FlexPotion => "FLEX_POTION",
            PotionKind::FocusPotion => "FOCUS_POTION",
            PotionKind::PoisonPotion => "POISON_POTION",
            PotionKind::PotionOfDoom => "POTION_OF_DOOM",
            PotionKind::PowerPotion => "POWER_POTION",
            PotionKind::SkillPotion => "SKILL_POTION",
            PotionKind::SpeedPotion => "SPEED_POTION",
            PotionKind::StarPotion => "STAR_POTION",
            PotionKind::StrengthPotion => "STRENGTH_POTION",
            PotionKind::SwiftPotion => "SWIFT_POTION",
            PotionKind::VulnerablePotion => "VULNERABLE_POTION",
            PotionKind::WeakPotion => "WEAK_POTION",
            PotionKind::Ashwater => "ASHWATER",
            PotionKind::BlessingOfTheForge => "BLESSING_OF_THE_FORGE",
            PotionKind::BoneBrew => "BONE_BREW",
            PotionKind::Clarity => "CLARITY",
            PotionKind::CunningPotion => "CUNNING_POTION",
            PotionKind::CureAll => "CURE_ALL",
            PotionKind::Duplicator => "DUPLICATOR",
            PotionKind::Fortifier => "FORTIFIER",
            PotionKind::FyshOil => "FYSH_OIL",
            PotionKind::GamblersBrew => "GAMBLERS_BREW",
            PotionKind::HeartOfIron => "HEART_OF_IRON",
            PotionKind::KingsCourage => "KINGS_COURAGE",
            PotionKind::LiquidBronze => "LIQUID_BRONZE",
            PotionKind::PotionOfBinding => "POTION_OF_BINDING",
            PotionKind::PotionOfCapacity => "POTION_OF_CAPACITY",
            PotionKind::PowderedDemise => "POWDERED_DEMISE",
            PotionKind::RadiantTincture => "RADIANT_TINCTURE",
            PotionKind::RegenPotion => "REGEN_POTION",
            PotionKind::StableSerum => "STABLE_SERUM",
            PotionKind::TouchOfInsanity => "TOUCH_OF_INSANITY",
            PotionKind::BeetleJuice => "BEETLE_JUICE",
            PotionKind::BottledPotential => "BOTTLED_POTENTIAL",
            PotionKind::CosmicConcoction => "COSMIC_CONCOCTION",
            PotionKind::DistilledChaos => "DISTILLED_CHAOS",
            PotionKind::DropletOfPrecognition => "DROPLET_OF_PRECOGNITION",
            PotionKind::EntropicBrew => "ENTROPIC_BREW",
            PotionKind::EssenceOfDarkness => "ESSENCE_OF_DARKNESS",
            PotionKind::FairyInABottle => "FAIRY_IN_A_BOTTLE",
            PotionKind::FruitJuice => "FRUIT_JUICE",
            PotionKind::GhostInAJar => "GHOST_IN_A_JAR",
            PotionKind::GigantificationPotion => "GIGANTIFICATION_POTION",
            PotionKind::LiquidMemories => "LIQUID_MEMORIES",
            PotionKind::LuckyTonic => "LUCKY_TONIC",
            PotionKind::MazalethsGift => "MAZALETHS_GIFT",
            PotionKind::OrobicAcid => "OROBIC_ACID",
            PotionKind::PotOfGhouls => "POT_OF_GHOULS",
            PotionKind::ShacklingPotion => "SHACKLING_POTION",
            PotionKind::ShipInABottle => "SHIP_IN_A_BOTTLE",
            PotionKind::SneckoOil => "SNECKO_OIL",
            PotionKind::SoldiersStew => "SOLDIERS_STEW",
            PotionKind::FoulPotion => "FOUL_POTION",
            PotionKind::GlowwaterPotion => "GLOWWATER_POTION",
            PotionKind::PotionShapedRock => "POTION_SHAPED_ROCK",
            PotionKind::Ambergris => "AMBERGRIS",
        }
    }

    #[must_use]
    pub const fn character_lock(self) -> Option<CharacterId> {
        match self {
            // Ironclad
            PotionKind::BloodPotion | PotionKind::Ashwater | PotionKind::SoldiersStew => {
                Some(CharacterId::Ironclad)
            }
            // Silent
            PotionKind::PoisonPotion | PotionKind::CunningPotion | PotionKind::GhostInAJar => {
                Some(CharacterId::Silent)
            }
            // Defect
            PotionKind::FocusPotion
            | PotionKind::PotionOfCapacity
            | PotionKind::EssenceOfDarkness => Some(CharacterId::Defect),
            // Regent
            PotionKind::StarPotion | PotionKind::KingsCourage | PotionKind::CosmicConcoction => {
                Some(CharacterId::Regent)
            }
            // Necrobinder
            PotionKind::PotionOfDoom | PotionKind::BoneBrew | PotionKind::PotOfGhouls => {
                Some(CharacterId::Necrobinder)
            }
            _ => None,
        }
    }

    #[must_use]
    pub const fn is_automatic(self) -> bool {
        matches!(self, PotionKind::FairyInABottle)
    }

    /// Self-targeted potions available even outside combat.
    #[must_use]
    pub const fn usable_any_time(self) -> bool {
        matches!(self, Self::Ambergris | Self::FruitJuice | Self::EntropicBrew | Self::BloodPotion)
    }

    /// `true` for the three event-only / token rarities
    /// (`FoulPotion`, `GlowwaterPotion`, `PotionShapedRock`) and for
    /// any potion whose Python source carried
    /// `can_be_generated_in_combat=False` (`RegenPotion`,
    /// `FairyInABottle`, `FruitJuice`). Used by the (eventual)
    /// reward-roller to filter the
    /// common drop pool.
    #[must_use]
    pub const fn is_event_only(self) -> bool {
        matches!(
            self,
            PotionKind::FoulPotion
                | PotionKind::GlowwaterPotion
                | PotionKind::PotionShapedRock
                | PotionKind::Ambergris
                | PotionKind::RegenPotion
                | PotionKind::FairyInABottle
                | PotionKind::FruitJuice
        )
    }

    /// All 63 potion kinds in Python declaration order. Load-bearing
    /// for the per-potion dispatch unit test (macro-generated in
    /// `sts2-content::potions::dispatch`).
    pub const ALL: [PotionKind; 63] = [
        PotionKind::AttackPotion,
        PotionKind::BlockPotion,
        PotionKind::BloodPotion,
        PotionKind::ColorlessPotion,
        PotionKind::DexterityPotion,
        PotionKind::EnergyPotion,
        PotionKind::ExplosiveAmpoule,
        PotionKind::FirePotion,
        PotionKind::FlexPotion,
        PotionKind::FocusPotion,
        PotionKind::PoisonPotion,
        PotionKind::PotionOfDoom,
        PotionKind::PowerPotion,
        PotionKind::SkillPotion,
        PotionKind::SpeedPotion,
        PotionKind::StarPotion,
        PotionKind::StrengthPotion,
        PotionKind::SwiftPotion,
        PotionKind::VulnerablePotion,
        PotionKind::WeakPotion,
        PotionKind::Ashwater,
        PotionKind::BlessingOfTheForge,
        PotionKind::BoneBrew,
        PotionKind::Clarity,
        PotionKind::CunningPotion,
        PotionKind::CureAll,
        PotionKind::Duplicator,
        PotionKind::Fortifier,
        PotionKind::FyshOil,
        PotionKind::GamblersBrew,
        PotionKind::HeartOfIron,
        PotionKind::KingsCourage,
        PotionKind::LiquidBronze,
        PotionKind::PotionOfBinding,
        PotionKind::PotionOfCapacity,
        PotionKind::PowderedDemise,
        PotionKind::RadiantTincture,
        PotionKind::RegenPotion,
        PotionKind::StableSerum,
        PotionKind::TouchOfInsanity,
        PotionKind::BeetleJuice,
        PotionKind::BottledPotential,
        PotionKind::CosmicConcoction,
        PotionKind::DistilledChaos,
        PotionKind::DropletOfPrecognition,
        PotionKind::EntropicBrew,
        PotionKind::EssenceOfDarkness,
        PotionKind::FairyInABottle,
        PotionKind::FruitJuice,
        PotionKind::GhostInAJar,
        PotionKind::GigantificationPotion,
        PotionKind::LiquidMemories,
        PotionKind::LuckyTonic,
        PotionKind::MazalethsGift,
        PotionKind::OrobicAcid,
        PotionKind::PotOfGhouls,
        PotionKind::ShacklingPotion,
        PotionKind::ShipInABottle,
        PotionKind::SneckoOil,
        PotionKind::SoldiersStew,
        PotionKind::FoulPotion,
        PotionKind::GlowwaterPotion,
        PotionKind::PotionShapedRock,
    ];

    /// Potions that exist only in game build v0.111.0 (GH #792).
    pub const V0111_ONLY: [PotionKind; 1] = [PotionKind::Ambergris];
}

/// Player-facing potion-slot index. Mirrors the existing `Option<u8>`
/// target shape used by `Action::PlayCard` / `Action::UsePotion`.
pub type TargetIndex = u8;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_has_63_entries() {
        assert_eq!(PotionKind::ALL.len(), 63);
    }

    #[test]
    fn python_names_are_unique_and_upper_snake() {
        let mut seen: std::collections::HashSet<&'static str> = std::collections::HashSet::new();
        for &k in &PotionKind::ALL {
            let name = k.python_name();
            assert!(seen.insert(name), "duplicate name {name}");
            assert!(
                name.chars()
                    .all(|c| c.is_ascii_uppercase() || c == '_' || c.is_ascii_digit()),
                "non upper-snake-case for {k:?}: {name}"
            );
        }
    }

    #[test]
    fn potion_kind_is_copy_eq_hash() {
        fn assert_bounds<T: Copy + Eq + std::hash::Hash>() {}
        assert_bounds::<PotionKind>();
        assert_bounds::<PotionRarity>();
        assert_bounds::<PotionUsageType>();
        assert_bounds::<PotionTargetType>();
        assert_bounds::<CharacterId>();
    }
}
