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

#[test]
fn danse_macabre_checks_borrowed_time_cost_again_on_replay() {
    super::install_pool();
    let mut state = CombatState::default();
    state.phase = sts2_core::CombatPhase::PlayerPlayPhase;
    state.player.current_hp = 80;
    state.player.energy = 1;
    apply_power_to_player(&mut state, PowerKind::DanseMacabre, 4);
    apply_power_to_player(&mut state, PowerKind::Burst, 1);
    card_effects::spawn_card_into_hand(&mut state, card_from_spec(&spec()));

    let _ = sts2_core::combat_loop::play_card(&mut state, 0, None);
    assert_eq!(state.player.energy, 8);
    assert_eq!(state.player.block, 4);
}
