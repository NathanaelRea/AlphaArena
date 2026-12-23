use sts2_core::relics::RelicId;

/// True when a trade event may take `id` off you — see the module doc.
///
/// 137 of the 297 v0.107.1 relics qualify. The list is POSITIVE on purpose:
/// a relic added to the enum without being classified here reads as
/// untradable, which costs a trade option rather than offering a relic the
/// game would never put on the table.
#[must_use]
pub const fn relic_is_tradable(id: RelicId) -> bool {
    matches!(
        id,
        // None (2)
        RelicId::Circlet | RelicId::DeprecatedRelic |
        // Common (26)
        RelicId::AmethystAubergine | RelicId::Anchor | RelicId::BagOfMarbles |
        RelicId::BagOfPreparation | RelicId::BloodVial | RelicId::BoneFlute |
        RelicId::BookOfFiveRings | RelicId::BronzeScales | RelicId::CentennialPuzzle |
        RelicId::DataDisk | RelicId::FencingManual | RelicId::FestivePopper | RelicId::Gorget |
        RelicId::HappyFlower | RelicId::JuzuBracelet | RelicId::Lantern | RelicId::MealTicket |
        RelicId::OddlySmoothStone | RelicId::Pendulum | RelicId::RedMask | RelicId::RedSkull |
        RelicId::RegalPillow | RelicId::SneckoSkull | RelicId::StrikeDummy | RelicId::Vajra |
        RelicId::VenerableTeaSet |
        // Uncommon (39)
        RelicId::Akabeko | RelicId::BookRepairKnife | RelicId::BowlerHat |
        RelicId::Candelabra | RelicId::EternalFeather | RelicId::FuneraryMask |
        RelicId::GalacticDust | RelicId::GoldPlatedCables | RelicId::GremlinHorn |
        RelicId::HornCleat | RelicId::JossPaper | RelicId::Kusarigama | RelicId::LastingCandy |
        RelicId::LetterOpener | RelicId::LuckyFysh | RelicId::MercuryHourglass |
        RelicId::MiniatureCannon | RelicId::Nunchaku | RelicId::Orichalcum |
        RelicId::OrnamentalFan | RelicId::Pantograph | RelicId::PaperPhrog |
        RelicId::ParryingShield | RelicId::PenNib | RelicId::Permafrost |
        RelicId::PetrifiedToad | RelicId::Planisphere | RelicId::Regalite |
        RelicId::ReptileTrinket | RelicId::RippleBasin | RelicId::SelfFormingClay |
        RelicId::SparklingRouge | RelicId::StoneCracker | RelicId::SymbioticVirus |
        RelicId::Tingsha | RelicId::TinyMailbox | RelicId::TuningFork |
        RelicId::TwistedFunnel | RelicId::Vambrace |
        // Rare (48)
        RelicId::ArtOfWar | RelicId::BeatingRemnant | RelicId::Bellows | RelicId::BigHat |
        RelicId::Bookmark | RelicId::CaptainsWheel | RelicId::Chandelier |
        RelicId::CharonsAshes | RelicId::CloakClasp | RelicId::DemonTongue |
        RelicId::EmotionChip | RelicId::FrozenEgg | RelicId::GamblingChip |
        RelicId::GamePiece | RelicId::Girya | RelicId::HelicalDart | RelicId::IceCream |
        RelicId::IntimidatingHelmet | RelicId::IvoryTile | RelicId::Kunai |
        RelicId::LizardTail | RelicId::LunarPastry | RelicId::MeatOnTheBone |
        RelicId::Metronome | RelicId::MiniRegent | RelicId::MoltenEgg |
        RelicId::MummifiedHand | RelicId::OrangeDough | RelicId::PaperKrane |
        RelicId::Pocketwatch | RelicId::PowerCell | RelicId::PrayerWheel |
        RelicId::RainbowRing | RelicId::RazorTooth | RelicId::RuinedHelmet | RelicId::Shovel |
        RelicId::Shuriken | RelicId::StoneCalendar | RelicId::SturdyClamp |
        RelicId::TheCourier | RelicId::ToughBandages | RelicId::ToxicEgg |
        RelicId::TungstenRod | RelicId::UnceasingTop | RelicId::UnsettlingLamp |
        RelicId::VexingPuzzlebox | RelicId::WhiteBeastStatue | RelicId::WhiteStar |
        // Shop (22)
        RelicId::BeltBuckle | RelicId::Bread | RelicId::Brimstone | RelicId::BurningSticks |
        RelicId::ChemicalX | RelicId::DingyRug | RelicId::DragonFruit | RelicId::GhostSeed |
        RelicId::LavaLamp | RelicId::MembershipCard | RelicId::MiniatureTent |
        RelicId::MysticLighter | RelicId::NinjaScroll | RelicId::RingingTriangle |
        RelicId::RunicCapacitor | RelicId::ScreamingFlagon | RelicId::SlingOfCourage |
        RelicId::TheAbacus | RelicId::Toolbox | RelicId::UndyingSigil |
        RelicId::VitruvianMinion | RelicId::WingCharm
    )
}
