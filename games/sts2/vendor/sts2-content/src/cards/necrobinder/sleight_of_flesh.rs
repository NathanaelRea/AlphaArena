use super::prelude::*;

pub(crate) fn play_sleight_of_flesh(
    state: &mut CombatState,
    _target: Option<CreatureUid>,
) -> EffectResult {
    // Apply SleightOfFleshPower to the player. PowerVar base 9, +4 upgraded.
    let amount = if current_card_upgraded(state) { 13 } else { 9 };
    apply_power_to_player(state, PowerKind::SleightOfFlesh, amount);
    EffectResult::Resolved
}

#[must_use]
pub(crate) const fn spec() -> CardSpec {
    CardSpec {
        id: CardId::SleightOfFlesh,
        name: "SLEIGHT_OF_FLESH",
        cost: 2,
        card_type: CardType::Power,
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
