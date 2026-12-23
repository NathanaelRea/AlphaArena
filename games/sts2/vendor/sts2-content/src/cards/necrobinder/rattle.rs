use super::prelude::*;

pub(crate) fn preview_rattle(
    state: &CombatState,
    _card: &Card,
    _target: Option<CreatureUid>,
) -> i32 {
    1 + state.combat_log.osty_attacks_this_turn.max(0)
}

pub(crate) fn play_rattle(state: &mut CombatState, target: Option<CreatureUid>) -> EffectResult {
    let t = target.expect("Rattle: enemy target required");

    // OstyDamage: 7 base, +2 on upgrade. Computed here (the OstyDamage is not a
    // plain player-attack stat), gated on current_card_upgraded like the sibling
    // OstyAttack cards (poke/flatten/sic_em/unleash/bone_shards). No-op if the
    // Osty is missing.
    let dmg = if current_card_upgraded(state) { 9 } else { 7 };

    let hits = resolving_preview(state, preview_rattle, target);
    for _ in 0..hits {
        deal_damage_from_osty_to_enemy(state, t, dmg);
    }

    EffectResult::Resolved
}

#[must_use]
pub(crate) const fn spec() -> CardSpec {
    CardSpec {
        id: CardId::Rattle,
        name: "RATTLE",
        cost: 1,
        card_type: CardType::Attack,
        target_type: TargetType::Enemy,
        rarity: CardRarity::Uncommon,
        base_damage: 7,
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

    /// Mint card `id` and push it onto the Play pile (so `current_card_*`
    /// helpers read it as the resolving card).
    fn mint_into_play(state: &mut CombatState, id: CardId) -> sts2_core::CardUid {
        let mut card = crate::cards::spec_index::card_pod_from_id(id, false).expect("spec exists");
        let raw = u32::try_from(state.cards.len() + 1).expect("fits");
        let uid = sts2_core::CardUid::new(raw).expect("nz");
        card.uid = uid;
        state.cards.push(card);
        state.player.play.push(uid);
        uid
    }

    /// Current HP of the enemy creature `uid`.
    fn enemy_hp(state: &CombatState, uid: CreatureUid) -> i32 {
        state
            .creatures
            .iter()
            .find(|c| c.id == uid.0)
            .expect("enemy present")
            .current_hp
    }

    /// Regression (`sts2-rs-osty-attacks-this-turn`): Rattle's hit count is
    /// `1 + (Osty attacks already made this turn)`. With no prior Osty attack
    /// it lands ONE 7-damage hit; the hit itself then bumps the per-turn tally
    /// (so the next OstyAttack card scales).
    #[test]
    fn rattle_lands_one_hit_when_osty_has_not_attacked_yet() {
        let mut state = CombatState::default();
        state.summon_osty(20).expect("Osty summoned");
        let enemy = state.spawn_enemy(sts2_core::MonsterKind::Nibbit);
        let hp0 = enemy_hp(&state, enemy);
        mint_into_play(&mut state, CardId::Rattle);
        assert_eq!(state.combat_log.osty_attacks_this_turn, 0);

        let r = play_rattle(&mut state, Some(enemy));
        assert_eq!(r, EffectResult::Resolved);
        assert_eq!(
            enemy_hp(&state, enemy),
            hp0 - 7,
            "1 + 0 prior Osty attacks → a single 7-damage Osty hit"
        );
        assert_eq!(
            state.combat_log.osty_attacks_this_turn, 1,
            "the Osty hit bumps the per-turn tally"
        );
    }

    /// One prior Osty attack this turn ⇒ Rattle lands `1 + 1 = 2` hits (14
    /// damage). The hit count is snapshotted BEFORE looping, so the card's own
    /// hits do not feed back into their own count (no runaway).
    #[test]
    fn rattle_scales_with_prior_osty_attacks_this_turn() {
        let mut state = CombatState::default();
        state.summon_osty(20).expect("Osty summoned");
        let enemy = state.spawn_enemy(sts2_core::MonsterKind::Nibbit);
        let hp0 = enemy_hp(&state, enemy);
        mint_into_play(&mut state, CardId::Rattle);
        // Pretend the Osty already attacked once this turn.
        state.combat_log.osty_attacks_this_turn = 1;

        play_rattle(&mut state, Some(enemy));
        assert_eq!(
            enemy_hp(&state, enemy),
            hp0 - 14,
            "1 + 1 prior Osty attack → two 7-damage hits"
        );
        assert_eq!(
            state.combat_log.osty_attacks_this_turn, 3,
            "snapshot=2 hits added to the existing 1 → 3 total this turn"
        );
    }
}
