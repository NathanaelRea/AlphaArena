use super::prelude::*;

pub(crate) fn play_death_march(
    state: &mut CombatState,
    target: Option<CreatureUid>,
) -> EffectResult {
    let t = target.expect("DeathMarch: Enemy-targeted");

    let dmg = resolving_preview(state, preview_death_march, target);
    let _ = deal_damage_player_to_enemy(state, t, dmg);
    EffectResult::Resolved
}

pub(crate) fn preview_death_march(
    state: &CombatState,
    card: &Card,
    _target: Option<CreatureUid>,
) -> i32 {
    let extra = if card.upgraded { 6 } else { 4 };
    let non_hand_draws_this_turn =
        i32::try_from(state.combat_log.cards_drawn_by_effect_this_turn).unwrap_or(i32::MAX);
    card.base_damage + extra * non_hand_draws_this_turn
}

#[must_use]
pub(crate) const fn spec() -> CardSpec {
    CardSpec {
        id: CardId::DeathMarch,
        name: "DEATH_MARCH",
        cost: 1,
        card_type: CardType::Attack,
        target_type: TargetType::Enemy,
        rarity: CardRarity::Uncommon,
        base_damage: 8,
        base_block: 0,
        keywords: CardKeywords::NONE,
        ..CardSpec::base()
    }
}

#[allow(clippy::unnecessary_wraps, dead_code)]
pub(crate) fn upgrade() -> Option<CardUpgradeDelta> {
    // OnUpgrade: CalculationBase 8->9 (here, the spec base). ExtraDamage 3->4
    // is gated in the handler on `current_card_upgraded`, not a stat field.
    Some(CardUpgradeDelta {
        cost: None,
        base_damage: Some(9),
        base_block: None,
        keywords: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mint(state: &mut CombatState, id: CardId) -> sts2_core::CardUid {
        let mut card = crate::cards::spec_index::card_pod_from_id(id, false).expect("spec exists");
        let raw = u32::try_from(state.cards.len() + 1).expect("fits");
        let uid = sts2_core::CardUid::new(raw).expect("nz");
        card.uid = uid;
        state.cards.push(card);
        uid
    }

    #[test]
    fn pagestorm_extra_draw_counts_toward_death_march_multiplier() {
        let mut state = CombatState::default();
        state.player.current_hp = 10;
        // Player needs a mirror creature so the draw/power accessors resolve.
        state.player.energy = 3;

        // Ethereal keyword is a runtime-populated registry; install the
        // default registry (walks every spec slice, registering ETHEREAL)
        // so `card_ethereal(Defy)` resolves in this isolated unit test.
        crate::cards::dispatch::install_default_registry();

        apply_power_to_player(&mut state, PowerKind::Pagestorm, 1);

        // Draw pile (FIFO from front): an Ethereal Defy that triggers the
        // Pagestorm rider, plus a plain card for the rider to pull.
        let defy = mint(&mut state, CardId::Defy);
        let filler = mint(&mut state, CardId::StrikeNecrobinder);
        state.player.draw.push(defy);
        state.player.draw.push(filler);

        // A single card-effect draw: pulls Defy (counted) → Pagestorm pulls
        // the filler (also a `fromHandDraw = false` draw, so also counted).
        sts2_core::cards::draw_via_state(&mut state, 1);

        assert_eq!(
            state.combat_log.cards_drawn_by_effect_this_turn, 2,
            "Defy + the Pagestorm-triggered filler are both non-hand draws"
        );
    }

    #[test]
    fn pagestorm_draws_before_the_turn_draw_fills_the_hand() {
        crate::cards::dispatch::install_default_registry();
        let mut state = CombatState::default();
        state.player.current_hp = 10;
        apply_power_to_player(&mut state, PowerKind::Pagestorm, 1);
        for i in 0..10 {
            let id = if i == 0 || i == 2 {
                CardId::Defy
            } else {
                CardId::StrikeNecrobinder
            };
            let uid = mint(&mut state, id);
            state.player.draw.push(uid);
        }

        // Both Defys trigger before the ninth regular draw runs out of space.
        state.draw_into_hand(9);
        assert_eq!(state.player.hand.len(), 10);
        assert_eq!(state.combat_log.cards_drawn_by_effect_this_turn, 2);
    }

    #[test]
    fn iteration_draws_before_the_turn_draw_fills_the_hand() {
        let mut state = CombatState::default();
        state.player.current_hp = 10;
        apply_power_to_player(&mut state, PowerKind::Iteration, 3);
        for i in 0..10 {
            let id = if i == 2 {
                CardId::Dazed
            } else {
                CardId::StrikeNecrobinder
            };
            let uid = mint(&mut state, id);
            state.player.draw.push(uid);
        }

        // Dazed triggers all three effect draws, leaving room for only
        // seven of the nine regular draws.
        assert_eq!(state.draw_into_hand(9), 7);
        assert_eq!(state.player.hand.len(), 10);
        assert_eq!(state.combat_log.cards_drawn_by_effect_this_turn, 3);
    }

    fn mint_into_play(state: &mut CombatState, upgraded: bool) -> sts2_core::CardUid {
        let mut card =
            crate::cards::spec_index::card_pod_from_id(CardId::DeathMarch, upgraded).expect("spec");
        let raw = u32::try_from(state.cards.len() + 1).expect("fits");
        let uid = sts2_core::CardUid::new(raw).expect("nz");
        card.uid = uid;
        state.cards.push(card);
        state.player.play.push(uid);
        uid
    }

    fn enemy_hp(state: &CombatState, uid: CreatureUid) -> i32 {
        state
            .creatures
            .iter()
            .find(|c| c.id == uid.0)
            .expect("enemy present")
            .current_hp
    }

    /// v0.107.1 ExtraDamage 4 (was 3) / upgraded 6 (was 4). With 2 non-hand
    /// draws this turn: base 8 + 4×2 = 16, upgraded 9 + 6×2 = 21.
    #[test]
    fn death_march_extra_damage_scales_per_v107() {
        let mut state = CombatState::default();
        let enemy = state.spawn_enemy(sts2_core::MonsterKind::Nibbit);
        state.combat_log.cards_drawn_by_effect_this_turn = 2;
        mint_into_play(&mut state, false);
        let hp0 = enemy_hp(&state, enemy);
        play_death_march(&mut state, Some(enemy));
        assert_eq!(hp0 - enemy_hp(&state, enemy), 16, "8 + 4×2 = 16");

        let mut up_state = CombatState::default();
        let up_enemy = up_state.spawn_enemy(sts2_core::MonsterKind::Nibbit);
        up_state.combat_log.cards_drawn_by_effect_this_turn = 2;
        mint_into_play(&mut up_state, true);
        let up_hp0 = enemy_hp(&up_state, up_enemy);
        play_death_march(&mut up_state, Some(up_enemy));
        assert_eq!(up_hp0 - enemy_hp(&up_state, up_enemy), 21, "9 + 6×2 = 21");
    }
}
