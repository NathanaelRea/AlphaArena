use super::prelude::*;

pub(crate) fn play_fetch(state: &mut CombatState, target: Option<CreatureUid>) -> EffectResult {
    let t = target.expect("Fetch: enemy target required");

    // OstyDamage: 3 base, +3 on upgrade. Computed here (the OstyDamage is not a
    // plain player-attack stat), gated on current_card_upgraded like the sibling
    // OstyAttack cards (poke/sic_em/unleash/bone_shards). No-op if the Osty is
    // missing (deal_damage_from_osty_to_enemy resolves to a no-op).
    let dmg = if current_card_upgraded(state) { 6 } else { 3 };
    // Osty only has to be there when the card is played: the draw still
    // happens if the hit kills it (Thorns on the target).
    let osty_present = osty_dealer_ref(state).is_some();
    deal_damage_from_osty_to_enemy(state, t, dmg);

    let this_card = sts2_core::card_effects::resolving_card_uid(state);
    if osty_present {
        let played_before =
            this_card.is_some_and(|uid| state.combat_log.fetch_played_this_turn.contains(&uid));
        if !played_before {
            let _ = sts2_core::cards::draw_via_state(state, 1);
        }
    }
    if let Some(uid) = this_card {
        if !state.combat_log.fetch_played_this_turn.contains(&uid) {
            state.combat_log.fetch_played_this_turn.push(uid);
        }
    }

    EffectResult::Resolved
}

#[must_use]
pub(crate) const fn spec() -> CardSpec {
    CardSpec {
        id: CardId::Fetch,
        name: "FETCH",
        cost: 0,
        card_type: CardType::Attack,
        target_type: TargetType::Enemy,
        rarity: CardRarity::Uncommon,
        base_damage: 3,
        base_block: 0,
        keywords: CardKeywords::NONE,
        ..CardSpec::base()
    }
}

#[allow(clippy::unnecessary_wraps, dead_code)]
pub(crate) fn upgrade() -> Option<CardUpgradeDelta> {
    None
}
