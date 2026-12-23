//! Colorless The Ball — v0.111.0-only, MP-only (GH #793).
use super::prelude::*;

pub(crate) fn play_the_ball(state: &mut CombatState, target: Option<CreatureUid>) -> EffectResult {
    let t = target.expect("TheBall: Enemy-targeted");
    let _ = deal_damage_player_to_enemy(state, t, current_damage(state));
    let increase = if current_upgraded(state) { 15 } else { 10 };
    if let Some(uid) = sts2_core::card_effects::resolving_card_uid(state) {
        if let Some(card) = state.cards.get_mut(uid.0.get() as usize - 1) {
            card.base_damage = card.base_damage.saturating_add(increase);
        }
    }
    EffectResult::Resolved
}

#[must_use]
pub(crate) const fn spec() -> CardSpec {
    CardSpec {
        id: CardId::TheBall,
        name: "THE_BALL",
        cost: 1,
        card_type: CardType::Attack,
        target_type: TargetType::Enemy,
        rarity: CardRarity::Uncommon,
        base_damage: 10,
        base_block: 0,
        keywords: CardKeywords::NONE,
        ..CardSpec::base()
    }
}

#[allow(clippy::unnecessary_wraps, dead_code)]
pub(crate) fn upgrade() -> Option<CardUpgradeDelta> {
    // Only the `Increase` var moves — read in the handler.
    None
}
