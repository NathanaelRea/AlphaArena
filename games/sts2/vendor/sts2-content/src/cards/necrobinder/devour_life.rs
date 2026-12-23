use super::prelude::*;

pub(crate) fn play_devour_life(
    state: &mut CombatState,
    _target: Option<CreatureUid>,
) -> EffectResult {
    // DevourLifePower: 1 base, +1 on upgrade. The power amount is not a spec
    // field, so the upgrade bump is gated on current_card_upgraded.
    let amount = if current_card_upgraded(state) { 2 } else { 1 };
    apply_power_to_player(state, PowerKind::DevourLifePower, amount);
    EffectResult::Resolved
}

#[must_use]
pub(crate) const fn spec() -> CardSpec {
    CardSpec {
        id: CardId::DevourLifeCard,
        name: "DEVOUR_LIFE_CARD",
        cost: 1,
        card_type: CardType::Power,
        target_type: TargetType::Self_,
        rarity: CardRarity::Rare,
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
