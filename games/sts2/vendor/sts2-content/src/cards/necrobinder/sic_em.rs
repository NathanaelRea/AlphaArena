use super::prelude::*;

pub(crate) fn play_sic_em(state: &mut CombatState, target: Option<CreatureUid>) -> EffectResult {
    let t = target.expect("Sic Em: enemy target required");

    // OstyDamage: 5 base, +1 on upgrade. Computed here (the OstyDamage is not a
    // plain player-attack stat), gated on current_card_upgraded like the sibling
    // OstyAttack cards (poke/unleash/bone_shards). No-op if the Osty is missing.
    let dmg = if current_card_upgraded(state) { 6 } else { 5 };
    deal_damage_from_osty_to_enemy(state, t, dmg);

    let mark = if current_card_upgraded(state) { 4 } else { 3 };
    apply_power_to_enemy(state, t, PowerKind::SicEmPower, mark);
    EffectResult::Resolved
}

#[must_use]
pub(crate) const fn spec() -> CardSpec {
    CardSpec {
        id: CardId::SicEm,
        name: "SIC_EM",
        cost: 1,
        card_type: CardType::Attack,
        target_type: TargetType::Enemy,
        rarity: CardRarity::Uncommon,
        base_damage: 5,
        base_block: 0,
        keywords: CardKeywords::NONE,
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
            crate::cards::spec_index::card_pod_from_id(CardId::SicEm, upgraded).expect("spec");
        let raw = u32::try_from(state.cards.len() + 1).expect("fits");
        let uid = sts2_core::CardUid::new(raw).expect("nz");
        card.uid = uid;
        state.cards.push(card);
        state.player.play.push(uid);
        uid
    }

    fn enemy_power(state: &CombatState, uid: CreatureUid, kind: PowerKind) -> Option<i32> {
        let creature = state.creatures.iter().find(|c| c.id == uid.0)?;
        creature.powers.iter().find_map(|pu| {
            state
                .powers
                .iter()
                .find(|p| p.id == pu.0 && p.kind == kind)
                .map(|p| p.amount)
        })
    }

    #[test]
    fn sic_em_triggers_on_direct_kills_but_not_sleight_of_flesh_kills() {
        crate::cards::dispatch::install_default_registry();
        // Poke deals 6. If the target survives, Reaper Form's Doom
        // triggers another 9 damage from Sleight of Flesh.
        for (hp_after_mark, expected_osty_hp) in [(6, 4), (8, 1)] {
            let mut state = CombatState::default();
            let enemy = state.spawn_enemy(sts2_core::MonsterKind::Nibbit);
            state.player.max_hp = 80;
            state.player.current_hp = 80;
            state.init_player_creature();
            let pet = state.summon_osty(1).unwrap();
            play_sic_em(&mut state, Some(enemy));
            state.creatures[0].current_hp = hp_after_mark;
            apply_power_to_player(&mut state, PowerKind::ReaperForm, 1);
            apply_power_to_player(&mut state, PowerKind::SleightOfFlesh, 9);

            super::super::poke::play_poke(&mut state, Some(enemy));

            assert_eq!(state.creatures[0].current_hp, 0);
            let osty = sts2_core::creature_by_id(&state.creatures, pet.0).unwrap();
            assert_eq!(osty.current_hp, expected_osty_hp);
        }
    }

    #[test]
    fn sic_em_marks_three_base_four_upgraded() {
        let mut state = CombatState::default();
        let enemy = state.spawn_enemy(sts2_core::MonsterKind::Nibbit);
        mint_into_play(&mut state, false);
        play_sic_em(&mut state, Some(enemy));
        assert_eq!(
            enemy_power(&state, enemy, PowerKind::SicEmPower),
            Some(3),
            "base SicEm applies 3"
        );

        let mut up_state = CombatState::default();
        let up_enemy = up_state.spawn_enemy(sts2_core::MonsterKind::Nibbit);
        mint_into_play(&mut up_state, true);
        play_sic_em(&mut up_state, Some(up_enemy));
        assert_eq!(
            enemy_power(&up_state, up_enemy, PowerKind::SicEmPower),
            Some(4),
            "upgraded SicEm applies 4"
        );
    }
}
