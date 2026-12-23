use super::prelude::*;

pub(crate) fn play_parse(state: &mut CombatState, _t: Option<CreatureUid>) -> EffectResult {
    let draws = if current_card_upgraded(state) { 4 } else { 3 };
    let _ = sts2_core::cards::draw_via_state(state, draws);
    EffectResult::Resolved
}

#[must_use]
pub(crate) const fn spec() -> CardSpec {
    CardSpec {
        id: CardId::Parse,
        name: "PARSE",
        cost: 1,
        card_type: CardType::Skill,
        target_type: TargetType::Self_,
        rarity: CardRarity::Uncommon,
        base_damage: 0,
        base_block: 0,
        keywords: CardKeywords::ETHEREAL,
        ..CardSpec::base()
    }
}

#[allow(clippy::unnecessary_wraps, dead_code)]
pub(crate) fn upgrade() -> Option<CardUpgradeDelta> {
    // OnUpgrade bumps the CardsVar (draw count), handled in play_parse via
    // current_card_upgraded — no spec stat delta.
    None
}
