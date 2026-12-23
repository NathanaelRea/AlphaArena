use super::prelude::*;

pub(crate) fn play_severance(state: &mut CombatState, target: Option<CreatureUid>) -> EffectResult {
    let t = target.expect("Severance: AnyEnemy-targeted");
    let _ = deal_damage_player_to_enemy(state, t, current_damage(state));

    let soul_draw = card_from_spec(&status_specs::soul());
    let _ = spawn_card_into_draw_pile_random_position(state, soul_draw);

    // souls[1] -> Discard (append, back of pile).
    let soul_discard = card_from_spec(&status_specs::soul());
    let _ = spawn_card_into_pile(state, soul_discard, PileKind::Discard);

    // souls[2] -> Hand.
    let soul_hand = card_from_spec(&status_specs::soul());
    let _ = spawn_card_into_pile(state, soul_hand, PileKind::Hand);

    EffectResult::Resolved
}

#[must_use]
pub(crate) const fn spec() -> CardSpec {
    CardSpec {
        id: CardId::Severance,
        name: "SEVERANCE",
        cost: 2,
        card_type: CardType::Attack,
        target_type: TargetType::Enemy,
        rarity: CardRarity::Uncommon,
        base_damage: 13,
        base_block: 0,
        keywords: CardKeywords::NONE,
        ..CardSpec::base()
    }
}

#[allow(clippy::unnecessary_wraps, dead_code)]
pub(crate) fn upgrade() -> Option<CardUpgradeDelta> {
    Some(CardUpgradeDelta {
        cost: None,
        base_damage: Some(18),
        base_block: None,
        keywords: None,
    })
}
