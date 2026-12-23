use super::prelude::*;

pub(crate) fn play_wisp(state: &mut CombatState, _target: Option<CreatureUid>) -> EffectResult {
    state.gain_energy(1);
    EffectResult::Resolved
}

#[must_use]
pub(crate) const fn spec() -> CardSpec {
    CardSpec {
        id: CardId::Wisp,
        name: "WISP",
        cost: 0,
        card_type: CardType::Skill,
        target_type: TargetType::Self_,
        rarity: CardRarity::Common,
        base_damage: 0,
        base_block: 0,
        keywords: CardKeywords::EXHAUST,
        ..CardSpec::base()
    }
}

#[allow(clippy::unnecessary_wraps, dead_code)]
pub(crate) fn upgrade() -> Option<CardUpgradeDelta> {
    Some(CardUpgradeDelta {
        cost: None,
        base_damage: None,
        base_block: None,
        keywords: Some(CardKeywords::EXHAUST.with(CardKeywords::RETAIN)),
    })
}
