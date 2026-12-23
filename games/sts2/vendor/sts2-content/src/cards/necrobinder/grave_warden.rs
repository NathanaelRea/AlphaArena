use super::prelude::*;

pub(crate) fn play_grave_warden(
    state: &mut CombatState,
    _target: Option<CreatureUid>,
) -> EffectResult {
    gain_block_player(state, current_block(state));

    let soul = card_from_spec(&status_specs::soul());
    let _ = spawn_card_into_draw_pile_random_position(state, soul);

    EffectResult::Resolved
}

#[must_use]
pub(crate) const fn spec() -> CardSpec {
    CardSpec {
        id: CardId::GraveWarden,
        name: "GRAVE_WARDEN",
        cost: 1,
        card_type: CardType::Skill,
        target_type: TargetType::Self_,
        rarity: CardRarity::Common,
        base_damage: 0,
        base_block: 8,
        keywords: CardKeywords::NONE,
        ..CardSpec::base()
    }
}

#[allow(clippy::unnecessary_wraps, dead_code)]
pub(crate) fn upgrade() -> Option<CardUpgradeDelta> {
    Some(CardUpgradeDelta {
        cost: None,
        base_damage: None,
        base_block: Some(11),
        keywords: None,
    })
}
