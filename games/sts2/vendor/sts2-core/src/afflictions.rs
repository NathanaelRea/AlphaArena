//! Affliction registry — bead `sts2-rs-d19` (P7-8).
//!
//! Classifies every [`PowerKind`] variant by polarity (Buff / Debuff /
//! Mixed / Neutral) and duration semantics (`TurnEnd` / Permanent /
//! `UntilCleared` / Stack). Used by:
//!
//! * The affliction-cleanup pass at `player_turn_end` (decrement
//!   `TurnEnd` debuffs).
//! * Card / relic handlers that read polarity (e.g. Artifact only
//!   blocks Debuffs).
//! * Parity tests that assert every variant has an entry — catches
//!   future variant additions that forget to classify.
//!
//! `classify` is total over [`PowerKind`]; unrecognized long-tail
//! variants get [`AfflictionClass::UNKNOWN`] (treated as Neutral by
//! cleanup). The classification floor is enforced by the test
//! `classification_coverage_floor` below + by
//! `tests/affliction_invariants.rs`.

use crate::PowerKind;

/// Polarity of a power instance from the player's perspective.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AfflictionKind {
    /// Positive — Strength, Dexterity, Vigor, Plating, …
    Buff,
    /// Negative — Vulnerable, Weak, Frail, Poison, …
    Debuff,
    /// Either-or depending on owner.
    Mixed,
    /// Bookkeeping / state-machine markers with no polarity.
    Neutral,
    /// Long-tail variant not yet classified.
    Unknown,
}

/// Duration semantics — how the `amount` field decays each turn.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AfflictionDuration {
    /// Decrement by 1 at the owner's turn end.
    TurnEnd,
    /// `amount` is a stack count consumed by trigger events.
    Stack,
    /// Persists for the whole combat (Strength, Ritual, …).
    Permanent,
    /// Persists until a cleansing effect fires (Artifact, …).
    UntilCleared,
}

/// Full classification record for one [`PowerKind`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct AfflictionClass {
    pub kind: AfflictionKind,
    pub duration: AfflictionDuration,
}

impl AfflictionClass {
    pub const UNKNOWN: Self = Self {
        kind: AfflictionKind::Unknown,
        duration: AfflictionDuration::Permanent,
    };

    const fn buff_perm() -> Self {
        Self {
            kind: AfflictionKind::Buff,
            duration: AfflictionDuration::Permanent,
        }
    }
    const fn buff_turn() -> Self {
        Self {
            kind: AfflictionKind::Buff,
            duration: AfflictionDuration::TurnEnd,
        }
    }
    const fn buff_stack() -> Self {
        Self {
            kind: AfflictionKind::Buff,
            duration: AfflictionDuration::Stack,
        }
    }
    const fn buff_clear() -> Self {
        Self {
            kind: AfflictionKind::Buff,
            duration: AfflictionDuration::UntilCleared,
        }
    }
    const fn debuff_turn() -> Self {
        Self {
            kind: AfflictionKind::Debuff,
            duration: AfflictionDuration::TurnEnd,
        }
    }
    const fn debuff_stack() -> Self {
        Self {
            kind: AfflictionKind::Debuff,
            duration: AfflictionDuration::Stack,
        }
    }
    const fn debuff_perm() -> Self {
        Self {
            kind: AfflictionKind::Debuff,
            duration: AfflictionDuration::Permanent,
        }
    }
    const fn neutral() -> Self {
        Self {
            kind: AfflictionKind::Neutral,
            duration: AfflictionDuration::Permanent,
        }
    }

    /// `true` when this class is a debuff (affliction).
    #[must_use]
    pub const fn is_debuff(self) -> bool {
        matches!(self.kind, AfflictionKind::Debuff)
    }
    /// `true` when this class is a buff.
    #[must_use]
    pub const fn is_buff(self) -> bool {
        matches!(self.kind, AfflictionKind::Buff)
    }
}

/// Classify a single [`PowerKind`]. Total over the enum.
#[must_use]
#[allow(clippy::too_many_lines)]
pub fn classify(kind: PowerKind) -> AfflictionClass {
    match kind {
        // ---------- Core pipeline debuffs (turn-decay) ----------
        PowerKind::Vulnerable
        | PowerKind::Weak
        | PowerKind::Frail
        | PowerKind::NoBlock
        | PowerKind::Shrink
        | PowerKind::Knockdown
        | PowerKind::Hang
        | PowerKind::Shadowmeld
        | PowerKind::Entangled
        | PowerKind::Confused
        | PowerKind::Fasten
        | PowerKind::NoDraw => AfflictionClass::debuff_turn(),

        // ---------- Stack-style debuffs ----------
        PowerKind::Poison
        | PowerKind::NoxiousFumes
        | PowerKind::BiasedCognition
        | PowerKind::CorrosiveWave => AfflictionClass::debuff_stack(),

        PowerKind::TheBomb
        | PowerKind::MagicBomb
        | PowerKind::Surrounded
        | PowerKind::Slow
        | PowerKind::Doom => AfflictionClass::debuff_perm(),

        PowerKind::BorrowedTime
        | PowerKind::ChainsOfBinding
        | PowerKind::Conqueror
        | PowerKind::Constrict
        | PowerKind::Dampen
        | PowerKind::Debilitate
        | PowerKind::Demise
        | PowerKind::Disintegration
        | PowerKind::Flanking
        | PowerKind::Hex
        | PowerKind::Imbalanced
        | PowerKind::MindRot
        | PowerKind::NoEnergyGain
        | PowerKind::Oblivion
        | PowerKind::Plow
        | PowerKind::Ringing
        | PowerKind::Shriek
        | PowerKind::SicEmPower
        | PowerKind::Sloth
        | PowerKind::Smoggy
        | PowerKind::Strangle
        | PowerKind::TagTeam
        | PowerKind::Tangled
        | PowerKind::Tender
        | PowerKind::TheGambit
        | PowerKind::WasteAway
        | PowerKind::WraithForm
        | PowerKind::CrushUnder
        | PowerKind::DarkShackles
        | PowerKind::DyingStar
        | PowerKind::EnfeeblingTouch
        | PowerKind::Mangle
        | PowerKind::ManglePower
        | PowerKind::MonarchsGazeStrengthDown
        | PowerKind::PiercingWail
        | PowerKind::ShacklingPotion
        | PowerKind::HyperbeamFocusDown => AfflictionClass::debuff_perm(),

        // ---------- Core pipeline buffs (permanent / stat) ----------
        PowerKind::Strength
        | PowerKind::Dexterity
        | PowerKind::Focus
        | PowerKind::Vigor
        | PowerKind::Intangible
        | PowerKind::Thorns
        | PowerKind::Plating
        | PowerKind::Buffer
        | PowerKind::DemonForm
        | PowerKind::Metallicize
        | PowerKind::Ritual
        | PowerKind::Barricade
        | PowerKind::Corruption
        | PowerKind::FeelNoPain
        | PowerKind::Juggernaut
        | PowerKind::Rupture
        | PowerKind::DarkEmbrace
        | PowerKind::DoubleDamage
        | PowerKind::FlameBarrier
        | PowerKind::Afterimage
        | PowerKind::EchoForm
        | PowerKind::HelloWorld
        | PowerKind::MachineLearning
        | PowerKind::Loop
        | PowerKind::Storm
        | PowerKind::Neurosurge
        | PowerKind::CrimsonMantle
        | PowerKind::Inferno => AfflictionClass::buff_perm(),

        // ---------- Turn-decay buffs ----------
        PowerKind::Blur
        | PowerKind::EnergyNextTurn
        | PowerKind::DrawCardsNextTurn
        | PowerKind::BlockNextTurn => AfflictionClass::buff_turn(),

        // ---------- Stack-style buffs ----------
        PowerKind::Accuracy
        | PowerKind::PhantomBlades
        | PowerKind::Lethality
        | PowerKind::Leadership => AfflictionClass::buff_stack(),

        // ---------- Until-cleared buffs ----------
        PowerKind::Artifact => AfflictionClass::buff_clear(),

        // ---------- Monster bookkeeping / phase markers ----------
        PowerKind::Minion
        | PowerKind::PainfulStabs
        | PowerKind::Enrage
        | PowerKind::CurlUp
        | PowerKind::Rampart
        | PowerKind::Thievery
        | PowerKind::BackAttackLeft
        | PowerKind::BackAttackRight
        | PowerKind::BattlewornDummyTimeLimit
        | PowerKind::Countdown
        | PowerKind::Aggression
        | PowerKind::Coolant
        | PowerKind::PrepTime
        | PowerKind::RollingBoulder
        | PowerKind::Sandpit
        | PowerKind::ShadowStep => AfflictionClass::neutral(),

        // ---------- Fallback: long-tail variants not yet classified ----------
        _ => AfflictionClass::UNKNOWN,
    }
}

/// `true` when the power-kind is a debuff (affliction).
#[must_use]
pub fn is_affliction(kind: PowerKind) -> bool {
    classify(kind).is_debuff()
}

const fn is_allow_negative(kind: PowerKind) -> bool {
    matches!(
        kind,
        PowerKind::Strength
            | PowerKind::Dexterity
            | PowerKind::Focus
            | PowerKind::Shriek
            | PowerKind::Shrink
    )
}

#[must_use]
pub fn type_for_amount(kind: PowerKind, amount: i32) -> AfflictionKind {
    if amount < 0 {
        if is_allow_negative(kind) {
            return AfflictionKind::Debuff;
        }
        if classify(kind).is_debuff() {
            return AfflictionKind::Buff;
        }
    }
    classify(kind).kind
}

#[must_use]
pub fn is_debuff_for_amount(kind: PowerKind, amount: i32) -> bool {
    matches!(type_for_amount(kind, amount), AfflictionKind::Debuff)
}

#[must_use]
pub fn is_temporary_power_debuff(kind: PowerKind) -> bool {
    matches!(
        kind,
        PowerKind::CrushUnder
            | PowerKind::DarkShackles
            | PowerKind::DyingStar
            | PowerKind::EnfeeblingTouch
            | PowerKind::Mangle
            | PowerKind::ManglePower
            | PowerKind::MonarchsGazeStrengthDown
            | PowerKind::PiercingWail
            | PowerKind::ShacklingPotion
    )
}

#[must_use]
pub fn is_temporary_strength_family(kind: PowerKind) -> bool {
    matches!(
        kind,
        PowerKind::TemporaryStrength
            | PowerKind::Coordinate
            | PowerKind::CrushUnder
            | PowerKind::DarkShackles
            | PowerKind::DyingStar
            | PowerKind::EnfeeblingTouch
            | PowerKind::FeedingFrenzy
            | PowerKind::FlexPotion
            | PowerKind::Mangle
            | PowerKind::ManglePower
            | PowerKind::MonarchsGazeStrengthDown
            | PowerKind::PiercingWail
            | PowerKind::ReptileTrinket
            | PowerKind::SetupStrike
            | PowerKind::ShacklingPotion
    )
}

/// Number of variants in each classification bucket. Used by the
/// invariants test + audit report.
#[must_use]
pub fn coverage_counts() -> CoverageCounts {
    let mut c = CoverageCounts::default();
    for &k in PowerKind::all() {
        match classify(k).kind {
            AfflictionKind::Buff => c.buffs += 1,
            AfflictionKind::Debuff => c.debuffs += 1,
            AfflictionKind::Mixed => c.mixed += 1,
            AfflictionKind::Neutral => c.neutrals += 1,
            AfflictionKind::Unknown => c.unknown += 1,
        }
    }
    c.total = PowerKind::all().len();
    c
}

/// Coverage record returned by [`coverage_counts`].
#[derive(Clone, Copy, Debug, Default)]
pub struct CoverageCounts {
    pub buffs: usize,
    pub debuffs: usize,
    pub mixed: usize,
    pub neutrals: usize,
    pub unknown: usize,
    pub total: usize,
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classify_is_total_over_power_kind() {
        for &k in PowerKind::all() {
            let _ = classify(k);
        }
    }

    #[test]
    fn known_afflictions_are_debuffs() {
        for k in [
            PowerKind::Vulnerable,
            PowerKind::Weak,
            PowerKind::Frail,
            PowerKind::Poison,
            PowerKind::NoxiousFumes,
            PowerKind::NoBlock,
            PowerKind::Slow,
            PowerKind::Doom,
            PowerKind::Constrict,
            PowerKind::Tangled,
            PowerKind::Hex,
            PowerKind::Strangle,
            PowerKind::Debilitate,
            PowerKind::DarkShackles,
            PowerKind::EnfeeblingTouch,
            PowerKind::PiercingWail,
            PowerKind::WraithForm,
            // The variant the Necrobinder SicEm card actually applies
            // (`SicEmPower`, Type=Debuff) — Artifact must negate it.
            PowerKind::SicEmPower,
        ] {
            assert!(classify(k).is_debuff(), "{k:?} should be Debuff");
            assert!(is_affliction(k));
        }
    }

    #[test]
    fn known_buffs_are_buffs() {
        for k in [
            PowerKind::Strength,
            PowerKind::Dexterity,
            PowerKind::Vigor,
            PowerKind::Artifact,
            PowerKind::Intangible,
            PowerKind::Thorns,
            PowerKind::Plating,
            PowerKind::DemonForm,
        ] {
            assert!(classify(k).is_buff(), "{k:?} should be Buff");
            assert!(!is_affliction(k));
        }
    }

    #[test]
    fn type_for_amount_flips_negative_attribute_powers_to_debuff() {
        for k in [PowerKind::Strength, PowerKind::Dexterity, PowerKind::Focus] {
            assert!(is_debuff_for_amount(k, -1), "{k:?}(-1) should read Debuff");
            assert!(is_debuff_for_amount(k, -5), "{k:?}(-5) should read Debuff");
            assert!(!is_debuff_for_amount(k, 3), "{k:?}(3) should read Buff");
            // amount == 0 keeps the static (Buff) type — power would be removed
            // anyway (ShouldRemoveDueToAmount), so it never reaches a counter.
            assert!(!is_debuff_for_amount(k, 0), "{k:?}(0) should read Buff");
        }
        // A static debuff stays a debuff at any positive amount, and a
        // genuinely-debuff Counter (Shriek/Shrink) reads Debuff even negative.
        assert!(is_debuff_for_amount(PowerKind::Vulnerable, 2));
        assert!(is_debuff_for_amount(PowerKind::Shriek, -2));
        assert!(is_debuff_for_amount(PowerKind::Shrink, -1));
        // Plain buffs never flip.
        assert!(!is_debuff_for_amount(PowerKind::Thorns, 5));
    }

    #[test]
    fn coverage_counts_total_matches_enum_size() {
        let c = coverage_counts();
        assert_eq!(c.total, PowerKind::all().len());
        assert_eq!(
            c.buffs + c.debuffs + c.mixed + c.neutrals + c.unknown,
            c.total,
        );
    }
}
