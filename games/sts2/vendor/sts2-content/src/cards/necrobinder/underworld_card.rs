//! Necrobinder Underworld — v0.111.0-only, MP-only (GH #793).
use super::prelude::*;

pub(crate) fn play_underworld(state: &mut CombatState, _t: Option<CreatureUid>) -> EffectResult {
    apply_power_to_player(state, PowerKind::Underworld, 1);
    EffectResult::Resolved
}

#[must_use]
pub(crate) const fn spec() -> CardSpec {
    CardSpec {
        id: CardId::UnderworldCard,
        name: "UNDERWORLD_CARD",
        cost: 2,
        card_type: CardType::Skill,
        target_type: TargetType::Self_,
        rarity: CardRarity::Uncommon,
        base_damage: 0,
        base_block: 0,
        keywords: CardKeywords::EXHAUST,
        ..CardSpec::base()
    }
}

#[allow(clippy::unnecessary_wraps, dead_code)]
pub(crate) fn upgrade() -> Option<CardUpgradeDelta> {
    None
}
