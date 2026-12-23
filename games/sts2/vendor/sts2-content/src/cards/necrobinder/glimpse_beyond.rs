use super::prelude::*;

pub(crate) fn play_glimpse_beyond(
    state: &mut CombatState,
    target: Option<CreatureUid>,
) -> EffectResult {
    let _ = target; // AllAllies → self in single-player; no explicit target needed.
    let count = if current_card_upgraded(state) { 4 } else { 3 };
    for _ in 0..count {
        let soul = card_from_spec(&status_specs::soul());
        spawn_card_into_draw_pile_random_position(state, soul);
    }
    EffectResult::Resolved
}

#[must_use]
pub(crate) const fn spec() -> CardSpec {
    CardSpec {
        id: CardId::GlimpseBeyond,
        name: "GLIMPSE_BEYOND",
        cost: 1,
        card_type: CardType::Skill,
        target_type: TargetType::Self_,
        rarity: CardRarity::Rare,
        base_damage: 0,
        base_block: 0,
        keywords: CardKeywords::EXHAUST,
        ..CardSpec::base()
    }
}

#[allow(clippy::unnecessary_wraps, dead_code)]
pub(crate) fn upgrade() -> Option<CardUpgradeDelta> {
    None
}
