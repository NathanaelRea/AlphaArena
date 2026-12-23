//! Regent Constellation — v0.111.0-only, MP-only (GH #793).
use super::prelude::*;

pub(crate) fn play_constellation(state: &mut CombatState, _t: Option<CreatureUid>) -> EffectResult {
    if let Some(ally) = state.any_ally_card_target() {
        let _ = sts2_core::card_effects::gain_block_ally(state, ally, current_block(state));
    }
    EffectResult::Resolved
}

#[must_use]
pub(crate) const fn spec() -> CardSpec {
    CardSpec {
        id: CardId::Constellation,
        name: "CONSTELLATION",
        cost: 0,
        card_type: CardType::Skill,
        target_type: TargetType::Self_,
        rarity: CardRarity::Uncommon,
        base_damage: 0,
        base_block: 9,
        keywords: CardKeywords::NONE,
        ..CardSpec::base()
    }
}

#[allow(clippy::unnecessary_wraps, dead_code)]
pub(crate) fn upgrade() -> Option<CardUpgradeDelta> {
    // Block 9 -> 12 — the row lives in `card_upgrades_generated`.
    None
}
