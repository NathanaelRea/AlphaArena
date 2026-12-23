use super::prelude::*;

pub(crate) fn play_sidestep(state: &mut CombatState, _t: Option<CreatureUid>) -> EffectResult {
    let amt = if current_card_upgraded(state) { 2 } else { 1 };
    apply_power_to_player(state, PowerKind::EnergyNextTurn, amt);
    EffectResult::Resolved
}

#[must_use]
pub(crate) const fn spec() -> CardSpec {
    CardSpec {
        id: CardId::Sidestep,
        name: "SIDESTEP",
        cost: 0,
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
    // Energy var only — read in the handler.
    None
}
