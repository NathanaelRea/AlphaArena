//! Regent Plot — v0.111.0-only, MP-only (GH #793).
use super::prelude::*;

pub(crate) fn play_plot(state: &mut CombatState, _t: Option<CreatureUid>) -> EffectResult {
    let n = if current_card_upgraded(state) { 3 } else { 2 };
    apply_power_to_player(state, PowerKind::DrawCardsNextTurn, n);
    EffectResult::Resolved
}

#[must_use]
pub(crate) const fn spec() -> CardSpec {
    CardSpec {
        id: CardId::Plot,
        name: "PLOT",
        cost: 1,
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
