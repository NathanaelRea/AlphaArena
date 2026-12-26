use super::prelude::*;

pub(crate) fn play_banshees_cry(
    state: &mut CombatState,
    _target: Option<CreatureUid>,
) -> EffectResult {
    deal_damage_all_enemies(state, current_damage(state));
    EffectResult::Resolved
}

#[must_use]
pub(crate) const fn spec() -> CardSpec {
    CardSpec {
        id: CardId::BansheesCry,
        name: "BANSHEES_CRY",
        cost: 9,
        card_type: CardType::Attack,
        target_type: TargetType::AllEnemies,
        rarity: CardRarity::Rare,
        base_damage: 33,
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
fn banshees_cry_counts_ethereal_plays_before_generation() {
    let mut state = CombatState::default();
    state.combat_log.ethereal_cards_played_this_combat = 2;
    let uid = card_effects::spawn_card_into_hand(&mut state, card_from_spec(&spec()));
    assert_eq!(sts2_core::hooks::effective_card_cost(&state, uid), 5);
    state.combat_log.ethereal_cards_played_this_combat += 1;
    state.discount_banshees_cry_on_ethereal_played();
    let template = state.cards[0];
    let copy = card_effects::spawn_card_into_hand(&mut state, template);
    assert_eq!(sts2_core::hooks::effective_card_cost(&state, copy), 3);
    state.combat_log.ethereal_cards_played_this_combat = 5;
    let uid = card_effects::spawn_card_into_hand(&mut state, card_from_spec(&spec()));
    assert_eq!(sts2_core::hooks::effective_card_cost(&state, uid), 0);
}

#[test]
fn banshees_cry_only_ignores_surcharges_when_discounted_past_zero() {
    use sts2_core::hooks::effective_card_cost;

    let mut state = CombatState::default();
    apply_power_to_player(&mut state, PowerKind::BorrowedTime, 2);
    state.combat_log.ethereal_cards_played_this_combat = 4;
    let uid = card_effects::spawn_card_into_hand(&mut state, card_from_spec(&spec()));
    assert_eq!(effective_card_cost(&state, uid), 3);
    state.combat_log.ethereal_cards_played_this_combat += 1;
    state.discount_banshees_cry_on_ethereal_played();
    assert_eq!(effective_card_cost(&state, uid), 0);
    let generated = card_effects::spawn_card_into_hand(&mut state, card_from_spec(&spec()));
    assert_eq!(effective_card_cost(&state, generated), 0);
}
