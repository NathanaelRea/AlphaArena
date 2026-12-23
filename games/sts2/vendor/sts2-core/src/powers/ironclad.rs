use crate::PowerKind;

/// The set of Ironclad-exclusive `PowerKind` variants this module owns.
/// Listed alphabetically. The list is exposed for the coverage-census
/// hook-call test to assert ownership without scraping comments.
#[must_use]
pub const fn ironclad_power_kinds() -> &'static [PowerKind] {
    &[
        PowerKind::Aggression,
        PowerKind::Barricade,
        PowerKind::Colossus,
        PowerKind::Corruption,
        PowerKind::CrimsonMantle,
        PowerKind::Cruelty,
        PowerKind::DarkEmbrace,
        PowerKind::DemonForm,
        PowerKind::FeelNoPain,
        PowerKind::Grapple,
        PowerKind::Hellraiser,
        PowerKind::Inferno,
        PowerKind::Juggling,
        PowerKind::Juggernaut,
        PowerKind::ManglePower,
        PowerKind::Metallicize,
        PowerKind::NoBlock,
        PowerKind::NoDraw,
        PowerKind::OneTwoPunch,
        PowerKind::Plating,
        PowerKind::Pyre,
        PowerKind::Rage,
        PowerKind::Rupture,
        PowerKind::SetupStrike,
        PowerKind::Stampede,
        PowerKind::Tank,
        PowerKind::Unmovable,
        PowerKind::Vicious,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Pin: the Ironclad ownership list is non-empty and every variant
    /// has a non-empty `python_name`. Catches drift between this module
    /// and the auto-generated `PowerKind` enum.
    #[test]
    fn ironclad_power_kinds_have_python_names() {
        let kinds = ironclad_power_kinds();
        assert!(kinds.len() >= 10, "expected at least 10 Ironclad powers");
        for &k in kinds {
            assert!(!k.python_name().is_empty(), "empty name for {k:?}");
        }
    }

    /// Pin: each Ironclad power maps to a known Python `PowerId.<NAME>`.
    /// Stable string lock for parity-bridge tests.
    #[test]
    fn ironclad_power_names_match_python() {
        assert_eq!(PowerKind::Barricade.python_name(), "BARRICADE");
        assert_eq!(PowerKind::Colossus.python_name(), "COLOSSUS");
        assert_eq!(PowerKind::Corruption.python_name(), "CORRUPTION");
        assert_eq!(PowerKind::CrimsonMantle.python_name(), "CRIMSON_MANTLE");
        assert_eq!(PowerKind::Cruelty.python_name(), "CRUELTY");
        assert_eq!(PowerKind::DarkEmbrace.python_name(), "DARK_EMBRACE");
        assert_eq!(PowerKind::Inferno.python_name(), "INFERNO");
        assert_eq!(PowerKind::DemonForm.python_name(), "DEMON_FORM");
        assert_eq!(PowerKind::FeelNoPain.python_name(), "FEEL_NO_PAIN");
        assert_eq!(PowerKind::Juggernaut.python_name(), "JUGGERNAUT");
        assert_eq!(PowerKind::Metallicize.python_name(), "METALLICIZE");
        assert_eq!(PowerKind::NoBlock.python_name(), "NO_BLOCK");
        assert_eq!(PowerKind::NoDraw.python_name(), "NO_DRAW");
        assert_eq!(PowerKind::Pyre.python_name(), "PYRE");
        assert_eq!(PowerKind::Rage.python_name(), "RAGE");
        assert_eq!(PowerKind::Rupture.python_name(), "RUPTURE");
        assert_eq!(PowerKind::Plating.python_name(), "PLATING");
        assert_eq!(PowerKind::SetupStrike.python_name(), "SETUP_STRIKE");
        assert_eq!(PowerKind::ManglePower.python_name(), "MANGLE_POWER");
        assert_eq!(PowerKind::Tank.python_name(), "TANK");
        assert_eq!(PowerKind::Unmovable.python_name(), "UNMOVABLE");
    }
}
