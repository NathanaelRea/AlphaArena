use super::prelude::*;

pub(crate) fn play_delay(state: &mut CombatState, _target: Option<CreatureUid>) -> EffectResult {
    gain_block_player(state, current_block(state));
    let energy = if current_card_upgraded(state) { 2 } else { 1 };
    apply_power_to_player(state, PowerKind::EnergyNextTurn, energy);
    EffectResult::Resolved
}

#[must_use]
pub(crate) const fn spec() -> CardSpec {
    CardSpec {
        id: CardId::Delay,
        name: "DELAY",
        cost: 2,
        card_type: CardType::Skill,
        target_type: TargetType::Self_,
        rarity: CardRarity::Uncommon,
        base_damage: 0,
        base_block: 11,
        keywords: CardKeywords::NONE,
        ..CardSpec::base()
    }
}

#[allow(clippy::unnecessary_wraps, dead_code)]
pub(crate) fn upgrade() -> Option<CardUpgradeDelta> {
    Some(CardUpgradeDelta {
        cost: None,
        base_damage: None,
        base_block: Some(13),
        keywords: None,
    })
}
