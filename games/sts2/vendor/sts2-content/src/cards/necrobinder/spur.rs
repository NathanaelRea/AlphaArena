use super::prelude::*;

pub(crate) fn play_spur(state: &mut CombatState, _target: Option<CreatureUid>) -> EffectResult {
    let upgraded = current_card_upgraded(state);
    let summon = if upgraded { 5 } else { 3 };
    let heal = if upgraded { 7 } else { 5 };
    if let Some(osty) = state.summon_osty(summon) {
        let _ = state.creature_heal(osty, heal);
    }
    EffectResult::Resolved
}

#[must_use]
pub(crate) const fn spec() -> CardSpec {
    CardSpec {
        id: CardId::Spur,
        name: "SPUR",
        cost: 1,
        card_type: CardType::Skill,
        target_type: TargetType::Self_,
        rarity: CardRarity::Uncommon,
        base_damage: 0,
        base_block: 0,
        keywords: CardKeywords::RETAIN,
        ..CardSpec::base()
    }
}

#[allow(clippy::unnecessary_wraps, dead_code)]
pub(crate) fn upgrade() -> Option<CardUpgradeDelta> {
    // OnUpgrade bumps the SummonVar (3 → 5) and HealVar (5 → 7); both are
    // applied in the handler via the `current_card_upgraded` branch, so no
    // stat-field delta here.
    None
}
