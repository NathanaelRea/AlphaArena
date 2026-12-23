use super::prelude::*;

pub(crate) fn play_borrowed_time(
    state: &mut CombatState,
    _target: Option<CreatureUid>,
) -> EffectResult {
    let gain = if current_card_upgraded(state) { 6 } else { 4 };
    state.gain_energy(gain);

    apply_power_to_player(state, PowerKind::BorrowedTime, 1);

    EffectResult::Resolved
}

#[must_use]
pub(crate) const fn spec() -> CardSpec {
    CardSpec {
        id: CardId::BorrowedTime,
        name: "BORROWED_TIME",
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
