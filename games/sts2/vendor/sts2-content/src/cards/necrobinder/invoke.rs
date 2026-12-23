use super::prelude::*;

pub(crate) fn play_invoke(state: &mut CombatState, _target: Option<CreatureUid>) -> EffectResult {
    let upgraded = current_card_upgraded(state);
    let summon = if upgraded { 3 } else { 2 };
    let energy = if upgraded { 3 } else { 2 };
    apply_power_to_player(state, PowerKind::SummonNextTurn, summon);
    apply_power_to_player(state, PowerKind::EnergyNextTurn, energy);
    EffectResult::Resolved
}

#[must_use]
pub(crate) const fn spec() -> CardSpec {
    CardSpec {
        id: CardId::Invoke,
        name: "INVOKE",
        cost: 1,
        card_type: CardType::Skill,
        target_type: TargetType::Self_,
        rarity: CardRarity::Common,
        base_damage: 0,
        base_block: 0,
        keywords: CardKeywords::NONE,
        ..CardSpec::base()
    }
}

#[allow(clippy::unnecessary_wraps, dead_code)]
pub(crate) fn upgrade() -> Option<CardUpgradeDelta> {
    // OnUpgrade bumps Summon (2 → 3) and Energy (2 → 3). Both are magnitudes
    // applied in the handler's current_card_upgraded branch, so there is no
    // stat-field delta here.
    None
}
