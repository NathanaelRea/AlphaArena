use super::prelude::*;

pub(crate) fn play_pull_aggro(
    state: &mut CombatState,
    _target: Option<CreatureUid>,
) -> EffectResult {
    let summon_amount = if current_card_upgraded(state) { 5 } else { 4 };
    let _ = state.summon_osty(summon_amount);
    gain_block_player(state, current_block(state));
    EffectResult::Resolved
}

#[must_use]
pub(crate) const fn spec() -> CardSpec {
    CardSpec {
        id: CardId::PullAggro,
        name: "PULL_AGGRO",
        cost: 2,
        card_type: CardType::Skill,
        target_type: TargetType::Self_,
        rarity: CardRarity::Common,
        base_damage: 0,
        base_block: 7,
        keywords: CardKeywords::NONE,
        ..CardSpec::base()
    }
}

#[allow(clippy::unnecessary_wraps, dead_code)]
pub(crate) fn upgrade() -> Option<CardUpgradeDelta> {
    // OnUpgrade: Block 7 → 9 (stat field, delta here); Summon 4 → 5 is gated
    // in the handler via `current_card_upgraded`, so no delta for it.
    Some(CardUpgradeDelta {
        cost: None,
        base_damage: None,
        base_block: Some(9),
        keywords: None,
    })
}
