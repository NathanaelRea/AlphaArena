use super::prelude::*;

pub(crate) fn play_right_hand_hand(
    state: &mut CombatState,
    target: Option<CreatureUid>,
) -> EffectResult {
    let t = target.expect("Right Hand Hand: enemy target required");

    // OstyDamage: 4 base, +2 on upgrade. Computed here (the OstyDamage is not a
    // plain player-attack stat), gated on current_card_upgraded like the sibling
    // OstyAttack cards (sic_em/poke/unleash/bone_shards).
    let dmg = if current_card_upgraded(state) { 6 } else { 4 };
    deal_damage_from_osty_to_enemy(state, t, dmg);
    EffectResult::Resolved
}

const RIGHT_HAND_HAND_ENERGY_THRESHOLD: i32 = 2;

pub(crate) fn right_hand_hand_late_effect(
    state: &mut CombatState,
    watched_uid: sts2_core::CardUid,
    played_ctx: &sts2_core::hooks::CardCtx,
) {
    let Some(played_uid) = played_ctx.card_uid else {
        return;
    };
    let played_idx = played_uid.0.get() as usize - 1;
    let Some(played) = state.cards.get(played_idx) else {
        return;
    };
    if played.energy_spent < RIGHT_HAND_HAND_ENERGY_THRESHOLD {
        return;
    }

    if !state.player.discard.contains(&watched_uid) {
        return;
    }
    let _moved = card_effects::scan_piles_and_move_to_hand(
        state,
        state
            .player
            .creature_uid
            .unwrap_or_else(|| CreatureUid::new(1).expect("non-zero")),
        &[PileKind::Discard],
        |c| c.uid == watched_uid,
    );
}

#[must_use]
pub(crate) const fn spec() -> CardSpec {
    CardSpec {
        id: CardId::RightHandHand,
        name: "RIGHT_HAND_HAND",
        cost: 0,
        card_type: CardType::Attack,
        target_type: TargetType::Enemy,
        rarity: CardRarity::Uncommon,
        base_damage: 4,
        base_block: 0,
        keywords: CardKeywords::NONE,
        ..CardSpec::base()
    }
}

#[allow(clippy::unnecessary_wraps, dead_code)]
pub(crate) fn upgrade() -> Option<CardUpgradeDelta> {
    None
}
