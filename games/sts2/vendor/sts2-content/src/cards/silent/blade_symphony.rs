//! Silent Blade Symphony — v0.111.0-only, MP-only (GH #793).
use super::prelude::*;

pub(crate) fn play_blade_symphony(
    state: &mut CombatState,
    _t: Option<CreatureUid>,
) -> EffectResult {
    for _ in 0..2 {
        let _ = spawn_shiv(state, PileKind::Hand);
    }
    EffectResult::Resolved
}

#[must_use]
pub(crate) const fn spec() -> CardSpec {
    CardSpec {
        id: CardId::BladeSymphony,
        name: "BLADE_SYMPHONY",
        cost: 2,
        card_type: CardType::Skill,
        target_type: TargetType::Self_,
        rarity: CardRarity::Uncommon,
        base_damage: 0,
        base_block: 0,
        keywords: CardKeywords::NONE,
        ..CardSpec::base()
    }
}

#[allow(clippy::unnecessary_wraps, dead_code)]
pub(crate) fn upgrade() -> Option<CardUpgradeDelta> {
    None
}
