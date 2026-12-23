#[path = "../power_ids_generated.rs"]
mod power_ids_generated;
pub use power_ids_generated::PowerKind;

// P6-3 (sts2-rs-le3)
pub mod ironclad;
// P6-7 (sts2-rs-ltq)
pub mod colorless;
// sts2-rs-jxz (umbrella; jxz.1 stars-resource first slice)
pub mod regent;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn python_names_match_python_core() {
        assert_eq!(PowerKind::Strength.python_name(), "STRENGTH");
        assert_eq!(PowerKind::Vulnerable.python_name(), "VULNERABLE");
        assert_eq!(PowerKind::Weak.python_name(), "WEAK");
        assert_eq!(PowerKind::Dexterity.python_name(), "DEXTERITY");
        assert_eq!(PowerKind::Frail.python_name(), "FRAIL");
        assert_eq!(PowerKind::Intangible.python_name(), "INTANGIBLE");
        assert_eq!(PowerKind::Thorns.python_name(), "THORNS");
        assert_eq!(PowerKind::FlameBarrier.python_name(), "FLAME_BARRIER");
        assert_eq!(PowerKind::Poison.python_name(), "POISON");
        assert_eq!(PowerKind::Artifact.python_name(), "ARTIFACT");
        assert_eq!(PowerKind::Minion.python_name(), "MINION");
        assert_eq!(PowerKind::Ritual.python_name(), "RITUAL");
        assert_eq!(
            PowerKind::BattlewornDummyTimeLimit.python_name(),
            "BATTLEWORN_DUMMY_TIME_LIMIT",
        );
        assert_eq!(PowerKind::BackAttackLeft.python_name(), "BACK_ATTACK_LEFT");
    }

    #[test]
    fn every_variant_has_python_name() {
        for &k in PowerKind::all() {
            let name = k.python_name();
            assert!(!name.is_empty(), "empty Python name for {k:?}");
            assert!(
                name.chars()
                    .all(|c| c.is_ascii_uppercase() || c == '_' || c.is_ascii_digit()),
                "non upper-snake-case Python name for {k:?}: {name}",
            );
        }
    }

    #[test]
    fn all_has_expected_variant_count() {
        assert_eq!(PowerKind::all().len(), 272);
    }
}
