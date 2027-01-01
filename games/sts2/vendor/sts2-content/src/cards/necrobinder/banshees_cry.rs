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
fn banshees_cry_keeps_the_full_discount_after_a_low_snecko_roll() {
    use sts2_core::cards::VarKey;
    use sts2_core::hooks::effective_card_cost;

    for roll in 0..=3 {
        let mut state = CombatState::default();
        let uid = card_effects::spawn_card_into_hand(&mut state, card_from_spec(&spec()));
        let card = &mut state.cards[0];
        card.set_combat_var(VarKey::SneckoRollLive, 1);
        card.set_combat_var(VarKey::SneckoCostDeltaThisTurn, roll - i32::from(card.cost));
        card.cost = roll as i8;
        state.combat_log.ethereal_cards_played_this_combat = 1;
        state.discount_banshees_cry_on_ethereal_played();
        assert_eq!(effective_card_cost(&state, uid), (roll - 2).max(0));
        state.restore_snecko_costs_for_turn_start();
        assert_eq!(effective_card_cost(&state, uid), 7);
        let copy = state.cards[0];
        let copy_uid = card_effects::spawn_card_into_hand(&mut state, copy);
        assert_eq!(effective_card_cost(&state, copy_uid), 7);
    }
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

#[test]
fn banshees_cry_from_calamity_counts_the_triggering_ethereal_attack() {
    use sts2_core::card_effects::spawn_card_into_hand;
    use sts2_core::combat_loop::{auto_play_specific_card, play_card};
    use sts2_core::hooks::effective_card_cost;
    use sts2_core::run_rng_set::RunRngSet;

    crate::cards::dispatch::ensure_installed();
    let version = sts2_core::GameVersion::V0_111_0;
    for auto in [false, true] {
        let mut state = CombatState {
            game_version: version,
            run_rng: RunRngSet::new_for(version, version.run_seed_hash("F5")),
            phase: sts2_core::CombatPhase::PlayerPlayPhase,
            ..Default::default()
        };
        state.player.character = Some(sts2_core::CharacterId::Necrobinder);
        state.player.current_hp = 50;
        state.player.energy = 3;
        state.spawn_enemy(sts2_core::MonsterKind::FlailKnight);
        apply_power_to_player(&mut state, PowerKind::Calamity, 1);
        let fear = card_from_spec(&super::fear::spec());
        let uid = spawn_card_into_hand(&mut state, fear);
        if auto {
            state.player.draw.push(state.player.hand.remove(0));
            assert!(auto_play_specific_card(&mut state, uid, false));
        } else {
            play_card(&mut state, 0, Some(0));
        }
        let cry = state.player.hand[0];
        assert_eq!(state.cards[cry.get() as usize - 1].card_id, CardId::BansheesCry);
        assert_eq!(effective_card_cost(&state, cry), 7);
        assert_eq!(state.run_rng.combat_card_generation.counter(), 1);
    }
}
