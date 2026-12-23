use crate::cards::CardType;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum CardAfflictionKind {
    Bound,
    Devoured,
    Entangled,
    Galvanized,
    Hexed,
    Ringing,
    Smog,
    Weighted,
    Tainted,
}

/// Per-card affliction state — the in-engine model of one
/// `AfflictionModel` instance attached to a `Card`.
///
/// Sub-type-specific state at this pin is rare: only Devoured carries
/// an `applied_exhaust` bool. Future per-affliction state can be
/// folded into this struct as additional optional fields — keeping
/// `CardAffliction` `Copy` is the design goal so it lives inline on
/// `Card` with no allocation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct CardAffliction {
    pub kind: CardAfflictionKind,
    /// Stack count. Mirrors `AfflictionModel._amount`.
    pub stacks: i32,
    pub applied_exhaust: bool,
}

impl CardAffliction {
    #[must_use]
    pub const fn can_afflict_card_type(kind: CardAfflictionKind, ct: CardType) -> bool {
        match kind {
            CardAfflictionKind::Devoured => matches!(ct, CardType::Attack | CardType::Skill),
            CardAfflictionKind::Tainted => matches!(ct, CardType::Skill),
            CardAfflictionKind::Bound
            | CardAfflictionKind::Entangled
            | CardAfflictionKind::Galvanized
            | CardAfflictionKind::Hexed
            | CardAfflictionKind::Ringing
            | CardAfflictionKind::Smog
            | CardAfflictionKind::Weighted => true,
        }
    }

    /// Construct a fresh affliction with no `applied_exhaust` side
    /// effect recorded. The Devoured round-trip (sub-bead
    /// [`sts2-rs-cd1zg`]) uses [`Self::devoured_with_exhaust`]
    /// instead, which records the keyword-application side effect.
    #[must_use]
    pub const fn new(kind: CardAfflictionKind, stacks: i32) -> Self {
        Self {
            kind,
            stacks,
            applied_exhaust: false,
        }
    }

    #[must_use]
    pub const fn devoured_with_exhaust(stacks: i32, applied_exhaust: bool) -> Self {
        Self {
            kind: CardAfflictionKind::Devoured,
            stacks,
            applied_exhaust,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn devoured_restricts_to_attack_or_skill() {
        assert!(CardAffliction::can_afflict_card_type(
            CardAfflictionKind::Devoured,
            CardType::Attack
        ));
        assert!(CardAffliction::can_afflict_card_type(
            CardAfflictionKind::Devoured,
            CardType::Skill
        ));
        assert!(!CardAffliction::can_afflict_card_type(
            CardAfflictionKind::Devoured,
            CardType::Power
        ));
    }

    #[test]
    fn tainted_restricts_to_skill_only() {
        assert!(CardAffliction::can_afflict_card_type(
            CardAfflictionKind::Tainted,
            CardType::Skill
        ));
        assert!(!CardAffliction::can_afflict_card_type(
            CardAfflictionKind::Tainted,
            CardType::Attack
        ));
        assert!(!CardAffliction::can_afflict_card_type(
            CardAfflictionKind::Tainted,
            CardType::Power
        ));
    }

    #[test]
    fn non_devoured_afflicts_any_card_type() {
        for kind in [
            CardAfflictionKind::Bound,
            CardAfflictionKind::Entangled,
            CardAfflictionKind::Galvanized,
            CardAfflictionKind::Hexed,
            CardAfflictionKind::Ringing,
            CardAfflictionKind::Smog,
            CardAfflictionKind::Weighted,
        ] {
            for ct in [CardType::Attack, CardType::Skill, CardType::Power] {
                assert!(
                    CardAffliction::can_afflict_card_type(kind, ct),
                    "{kind:?} should accept {ct:?}",
                );
            }
        }
    }

    #[test]
    fn devoured_with_exhaust_records_flag() {
        let d = CardAffliction::devoured_with_exhaust(3, true);
        assert_eq!(d.kind, CardAfflictionKind::Devoured);
        assert_eq!(d.stacks, 3);
        assert!(d.applied_exhaust);

        let d2 = CardAffliction::devoured_with_exhaust(1, false);
        assert!(!d2.applied_exhaust);
    }

    #[test]
    fn new_defaults_applied_exhaust_false() {
        let a = CardAffliction::new(CardAfflictionKind::Bound, 2);
        assert!(!a.applied_exhaust);
        assert_eq!(a.stacks, 2);
    }
}
