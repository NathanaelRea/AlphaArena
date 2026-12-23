use super::prelude::*;

pub(crate) fn play_the_scythe(
    state: &mut CombatState,
    target: Option<CreatureUid>,
) -> EffectResult {
    let t = target.expect("TheScythe: Enemy-targeted");
    let dmg = current_damage(state);
    let _ = deal_damage_player_to_enemy(state, t, dmg);
    let increase = match (
        crate::cards::v0111::is_v0111(state.game_version),
        current_card_upgraded(state),
    ) {
        (false, false) => 4,
        (false, true) => 5,
        (true, false) => 5,
        (true, true) => 7,
    };
    if let Some(idx) = current_card_idx(state) {
        if let Some(card) = state.cards.get_mut(idx) {
            card.base_damage = card.base_damage.saturating_add(increase);
        }
    }
    EffectResult::Resolved
}

#[must_use]
pub(crate) const fn spec() -> CardSpec {
    CardSpec {
        id: CardId::TheScythe,
        name: "THE_SCYTHE",
        cost: 2,
        card_type: CardType::Attack,
        target_type: TargetType::Enemy,
        rarity: CardRarity::Rare,
        base_damage: 13,
        base_block: 0,
        keywords: CardKeywords::EXHAUST,
        ..CardSpec::base()
    }
}

#[allow(clippy::unnecessary_wraps, dead_code)]
pub(crate) fn upgrade() -> Option<CardUpgradeDelta> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mint_into_play(state: &mut CombatState, upgraded: bool) -> sts2_core::CardUid {
        let mut card =
            crate::cards::spec_index::card_pod_from_id(CardId::TheScythe, upgraded).expect("spec");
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

    #[test]
    fn the_scythe_grows_base_damage_per_play() {
        let mut state = CombatState::default();
        let enemy = state.spawn_enemy(sts2_core::MonsterKind::Nibbit);
        let uid = mint_into_play(&mut state, false);
        let idx = uid.0.get() as usize - 1;
        assert_eq!(state.cards[idx].base_damage, 13);

        let hp0 = enemy_hp(&state, enemy);
        play_the_scythe(&mut state, Some(enemy));
        assert_eq!(
            enemy_hp(&state, enemy),
            hp0 - 13,
            "first play deals base 13"
        );
        assert_eq!(state.cards[idx].base_damage, 17, "base grows +4 to 17");

        let hp1 = enemy_hp(&state, enemy);
        play_the_scythe(&mut state, Some(enemy));
        assert_eq!(enemy_hp(&state, enemy), hp1 - 17, "second play deals 17");
        assert_eq!(state.cards[idx].base_damage, 21, "base grows +4 to 21");
    }

    /// Upgraded Scythe grows by +5 per play (`Increase` IntVar 4 → 5).
    #[test]
    fn the_scythe_upgraded_grows_by_five() {
        let mut state = CombatState::default();
        let enemy = state.spawn_enemy(sts2_core::MonsterKind::Nibbit);
        let uid = mint_into_play(&mut state, true);
        let idx = uid.0.get() as usize - 1;
        assert_eq!(state.cards[idx].base_damage, 13);
        play_the_scythe(&mut state, Some(enemy));
        assert_eq!(state.cards[idx].base_damage, 18, "upgraded base grows +5");
    }
}
