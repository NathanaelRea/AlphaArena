use super::prelude::*;

pub(crate) fn play_melancholy(
    state: &mut CombatState,
    _target: Option<CreatureUid>,
) -> EffectResult {
    let block = if current_card_upgraded(state) { 17 } else { 13 };
    gain_block_player(state, block);
    EffectResult::Resolved
}

#[must_use]
pub(crate) const fn spec() -> CardSpec {
    CardSpec {
        id: CardId::Melancholy,
        name: "MELANCHOLY",
        cost: 3,
        card_type: CardType::Skill,
        target_type: TargetType::Self_,
        rarity: CardRarity::Uncommon,
        base_damage: 0,
        base_block: 13,
        keywords: CardKeywords::NONE,
        ..CardSpec::base()
    }
}

#[allow(clippy::unnecessary_wraps, dead_code)]
pub(crate) fn upgrade() -> Option<CardUpgradeDelta> {
    Some(CardUpgradeDelta {
        cost: None,
        base_damage: None,
        base_block: Some(17),
        keywords: None,
    })
}
