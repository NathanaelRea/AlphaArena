use super::prelude::*;

pub(crate) fn play_reaper_form(
    state: &mut CombatState,
    _target: Option<CreatureUid>,
) -> EffectResult {
    apply_power_to_player(state, PowerKind::ReaperForm, 1);
    EffectResult::Resolved
}

#[must_use]
pub(crate) const fn spec() -> CardSpec {
    CardSpec {
        id: CardId::ReaperForm,
        name: "REAPER_FORM",
        cost: 3,
        card_type: CardType::Power,
        target_type: TargetType::Self_,
        rarity: CardRarity::Rare,
        base_damage: 0,
        base_block: 0,
        keywords: CardKeywords::NONE,
        ..CardSpec::base()
    }
}

#[allow(clippy::unnecessary_wraps, dead_code)]
pub(crate) fn upgrade() -> Option<CardUpgradeDelta> {
    None
}
