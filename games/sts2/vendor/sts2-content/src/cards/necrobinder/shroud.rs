use super::prelude::*;

pub(crate) fn play_shroud(state: &mut CombatState, _target: Option<CreatureUid>) -> EffectResult {
    let amount = current_block(state);
    apply_power_to_player(state, PowerKind::Shroud, amount);
    EffectResult::Resolved
}

#[must_use]
pub(crate) const fn spec() -> CardSpec {
    CardSpec {
        id: CardId::Shroud,
        name: "SHROUD",
        cost: 1,
        card_type: CardType::Power,
        target_type: TargetType::Self_,
        rarity: CardRarity::Uncommon,
        base_damage: 0,
        base_block: 2,
        keywords: CardKeywords::NONE,
        ..CardSpec::base()
    }
}

#[allow(clippy::unnecessary_wraps, dead_code)]
pub(crate) fn upgrade() -> Option<CardUpgradeDelta> {
    None
}
