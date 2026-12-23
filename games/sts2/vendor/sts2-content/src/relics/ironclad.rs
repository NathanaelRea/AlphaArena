//! Ironclad starter relic: `BurningBlood`.
//!
//! Ported from `sts2-rl-agent@01c094d:sts2_env/relics/starter.py:24-33`.
//!
//! Bead P4-2 (sts2-rs-u4u) ships pure data — no relic-effect
//! interpreter, no after-combat-victory dispatch. The Phase 7
//! umbrella bead (sts2-rs-h9u) wires `RelicSpec.effect` into a
//! runtime executor that fires on `dispatch_after_combat_victory`.

use sts2_core::RelicKind;

use crate::relics::{RelicEffect, RelicRarity, RelicSpec};

// ---------------------------------------------------------------------------
// Factories — one per distinct relic
// ---------------------------------------------------------------------------

#[must_use]
pub const fn burning_blood() -> RelicSpec {
    RelicSpec {
        id: RelicKind::BurningBlood,
        name: "BURNING_BLOOD",
        rarity: RelicRarity::Starter,
        effect: RelicEffect::HealAtCombatEnd { amount: 6 },
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn burning_blood_spec_matches_python_pin() {
        let r = burning_blood();
        assert_eq!(r.id, RelicKind::BurningBlood);
        assert_eq!(r.name, "BURNING_BLOOD");
        assert_eq!(r.rarity, RelicRarity::Starter);
        assert_eq!(r.effect, RelicEffect::HealAtCombatEnd { amount: 6 });
    }

    #[test]
    fn burning_blood_is_starter_rarity() {
        assert_eq!(burning_blood().rarity, RelicRarity::Starter);
    }

    /// `RelicKind::BurningBlood::python_name()` agrees with the
    /// `name` field of [`burning_blood()`]. This is the parity-output
    /// invariant: the (future Phase-7) parity exporter must emit the
    /// same string regardless of whether it asks the runtime
    /// `RelicKind` or the static `RelicSpec`.
    #[test]
    fn burning_blood_id_round_trips_through_relickind_python_name() {
        assert_eq!(burning_blood().name, RelicKind::BurningBlood.python_name(),);
    }

    /// Factory is pure: returns the same data on every call. Important
    /// because the engine clones `RelicSpec`s into runtime `Relic`
    /// POD by value at relic-pickup time.
    #[test]
    fn factory_is_pure() {
        assert_eq!(burning_blood(), burning_blood());
    }
}
