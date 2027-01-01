use super::prelude::*;

pub(crate) fn play_melancholy(
    state: &mut CombatState,
    _target: Option<CreatureUid>,
) -> EffectResult {
    let block = if current_card_upgraded(state) { 17 } else { 13 };
    gain_block_player(state, block);
    EffectResult::Resolved
}

#[must_use]
pub(crate) const fn spec() -> CardSpec {
    CardSpec {
        id: CardId::Melancholy,
        name: "MELANCHOLY",
        cost: 3,
        card_type: CardType::Skill,
        target_type: TargetType::Self_,
        rarity: CardRarity::Uncommon,
        base_damage: 0,
        base_block: 13,
        keywords: CardKeywords::NONE,
        ..CardSpec::base()
    }
}

#[allow(clippy::unnecessary_wraps, dead_code)]
pub(crate) fn upgrade() -> Option<CardUpgradeDelta> {
    Some(CardUpgradeDelta {
        cost: None,
        base_damage: None,
        base_block: Some(17),
        keywords: None,
    })
}

#[test]
fn melancholy_ignores_surcharges_only_after_a_discount_past_zero() {
    use sts2_core::hooks::effective_card_cost;

    let mut state = CombatState::default();
    let uid = card_effects::spawn_card_into_hand(&mut state, card_from_spec(&spec()));
    for _ in 0..3 {
        state.reduce_melancholy_cost_on_death();
    }
    apply_power_to_player(&mut state, PowerKind::BorrowedTime, 2);
    assert_eq!(effective_card_cost(&state, uid), 2);
    state.reduce_melancholy_cost_on_death();
    assert_eq!(effective_card_cost(&state, uid), 0);

    state.snecko_randomize_hand_costs();
    assert_eq!(
        effective_card_cost(&state, uid),
        i32::from(state.cards[0].cost) + 2
    );
    state.restore_snecko_costs_for_turn_start();
    assert_eq!(effective_card_cost(&state, uid), 0);
    assert!(!state.cards[0].is_x_cost());
}
