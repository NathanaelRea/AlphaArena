use super::prelude::*;

pub(crate) fn play_protector(state: &mut CombatState, target: Option<CreatureUid>) -> EffectResult {
    let t = target.expect("Protector: enemy target required");

    let dmg = resolving_preview(state, preview_protector, target);
    deal_damage_from_osty_to_enemy(state, t, dmg);
    EffectResult::Resolved
}

pub(crate) fn preview_protector(
    state: &CombatState,
    card: &Card,
    _target: Option<CreatureUid>,
) -> i32 {
    let base = if card.upgraded { 15 } else { 10 };
    let osty_max_hp = state
        .player
        .pet_uid
        .and_then(|pet_uid| {
            state
                .creatures
                .iter()
                .find(|c| c.id == pet_uid.0 && c.current_hp > 0)
        })
        .map_or(0, |pet| pet.max_hp);
    base + osty_max_hp
}

#[must_use]
pub(crate) const fn spec() -> CardSpec {
    CardSpec {
        id: CardId::Protector,
        name: "PROTECTOR",
        cost: 1,
        card_type: CardType::Attack,
        target_type: TargetType::Enemy,
        rarity: CardRarity::Ancient,
        base_damage: 10,
        base_block: 0,
        keywords: CardKeywords::NONE,
        ..CardSpec::base()
    }
}

#[allow(clippy::unnecessary_wraps, dead_code)]
pub(crate) fn upgrade() -> Option<CardUpgradeDelta> {
    Some(CardUpgradeDelta {
        cost: Some(0),
        base_damage: None,
        base_block: None,
        keywords: None,
    })
}
