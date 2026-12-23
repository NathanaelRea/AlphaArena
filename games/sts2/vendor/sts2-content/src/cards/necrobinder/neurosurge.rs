use super::prelude::*;

pub(crate) fn play_neurosurge(
    state: &mut CombatState,
    _target: Option<CreatureUid>,
) -> EffectResult {
    let gain = if current_card_upgraded(state) { 4 } else { 3 };
    state.gain_energy(gain);

    let _ = sts2_core::cards::draw_via_state(state, 2);

    apply_power_to_player(state, PowerKind::Neurosurge, 3);

    EffectResult::Resolved
}

#[must_use]
pub(crate) const fn spec() -> CardSpec {
    CardSpec {
        id: CardId::Neurosurge,
        name: "NEUROSURGE",
        cost: 0,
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
