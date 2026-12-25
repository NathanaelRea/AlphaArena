use super::prelude::*;

pub(crate) fn play_enfeebling_touch(
    state: &mut CombatState,
    target: Option<CreatureUid>,
) -> EffectResult {
    let t = target.expect("EnfeeblingTouch: enemy target required");
    let strength_loss = if current_card_upgraded(state) { 11 } else { 8 };
    let before = creature_power_amount(state, t, PowerKind::EnfeeblingTouch);
    apply_power_to_enemy(state, t, PowerKind::EnfeeblingTouch, strength_loss);
    let after = creature_power_amount(state, t, PowerKind::EnfeeblingTouch);
    if after > before {
        apply_power_signed_to_creature(state, t, PowerKind::Strength, -(after - before));
    }
    EffectResult::Resolved
}

#[must_use]
pub(crate) const fn spec() -> CardSpec {
    CardSpec {
        id: CardId::EnfeeblingTouch,
        name: "ENFEEBLING_TOUCH",
        cost: 1,
        card_type: CardType::Skill,
        target_type: TargetType::Enemy,
        rarity: CardRarity::Uncommon,
        base_damage: 0,
        base_block: 0,
        keywords: CardKeywords::ETHEREAL,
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

    /// Mint EnfeeblingTouch onto the Play pile (so `current_card_upgraded`
    /// resolves the resolving card).
    fn mint_enfeebling_into_play(state: &mut CombatState) {
        let mut card = crate::cards::spec_index::card_pod_from_id(CardId::EnfeeblingTouch, false)
            .expect("spec");
        let raw = u32::try_from(state.cards.len() + 1).expect("fits");
        card.uid = sts2_core::CardUid::new(raw).expect("nz");
        state.player.play.push(card.uid);
        state.cards.push(card);
    }

    /// On a normal (un-warded) enemy, EnfeeblingTouch lands its power and folds
    /// the −8 Strength.
    #[test]
    fn enfeebling_touch_lands_power_and_strength_on_unwarded_enemy() {
        let mut state = CombatState::default();
        let enemy = state.spawn_enemy(sts2_core::MonsterKind::Nibbit);
        mint_enfeebling_into_play(&mut state);

        play_enfeebling_touch(&mut state, Some(enemy));

        assert_eq!(
            creature_power_amount(&state, enemy, PowerKind::EnfeeblingTouch),
            8,
            "EnfeeblingTouch(8) applied"
        );
        assert_eq!(
            creature_power_amount(&state, enemy, PowerKind::Strength),
            -8,
            "BeforeApplied folds −8 Strength"
        );
    }

    #[test]
    fn lethal_sleight_of_flesh_during_enfeebling_touch_on_an_illusion() {
        for (hits, damage, expected_strength, expected_restore) in
            [(1, 22, -5, 0), (2, 13, -13, 16)]
        {
            let mut state = CombatState::default();
            state.spawn_enemy(sts2_core::MonsterKind::TheObscura);
            let enemy = state.spawn_enemy(sts2_core::MonsterKind::Parafright);
            apply_power_to_enemy(&mut state, enemy, PowerKind::Strength, 3);
            apply_power_to_player(&mut state, PowerKind::SleightOfFlesh, damage);
            for _ in 0..hits {
                mint_enfeebling_into_play(&mut state);
                play_enfeebling_touch(&mut state, Some(enemy));
            }

            assert_eq!(
                sts2_core::creature_by_id(&state.creatures, enemy.0)
                    .unwrap()
                    .current_hp,
                0
            );
            assert_eq!(
                creature_power_amount(&state, enemy, PowerKind::Strength),
                expected_strength
            );
            assert_eq!(
                creature_power_amount(&state, enemy, PowerKind::EnfeeblingTouch),
                expected_restore,
                "only a previously active debuff restores Strength on revival"
            );
        }
    }

    #[test]
    fn enfeebling_touch_is_fully_negated_by_artifact() {
        let mut state = CombatState::default();
        let enemy = state.spawn_enemy(sts2_core::MonsterKind::Nibbit);
        apply_power_to_enemy(&mut state, enemy, PowerKind::Artifact, 1);
        mint_enfeebling_into_play(&mut state);

        play_enfeebling_touch(&mut state, Some(enemy));

        assert_eq!(
            creature_power_amount(&state, enemy, PowerKind::EnfeeblingTouch),
            0,
            "Artifact negates the EnfeeblingTouch power entirely"
        );
        assert_eq!(
            creature_power_amount(&state, enemy, PowerKind::Strength),
            0,
            "no Strength fold when the parent debuff is negated"
        );
        assert_eq!(
            creature_power_amount(&state, enemy, PowerKind::Artifact),
            0,
            "exactly one Artifact stack consumed"
        );
    }
}
