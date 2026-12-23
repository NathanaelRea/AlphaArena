use super::prelude::*;

/// DefendNecrobinder (Basic, 1 energy, Skill). Gain 5 block. Upgrade: +3 (→8).
pub(crate) fn play_defend_necrobinder(
    state: &mut CombatState,
    _target: Option<CreatureUid>,
) -> EffectResult {
    gain_block_player(state, current_block(state));
    EffectResult::Resolved
}

#[must_use]
pub(crate) const fn spec() -> CardSpec {
    CardSpec {
        id: CardId::DefendNecrobinder,
        name: "DEFEND_NECROBINDER",
        cost: 1,
        card_type: CardType::Skill,
        target_type: TargetType::Self_,
        rarity: CardRarity::Basic,
        base_damage: 0,
        base_block: 5,
        keywords: CardKeywords::NONE,
        ..CardSpec::base()
    }
}

#[allow(clippy::unnecessary_wraps, dead_code)]
pub(crate) fn upgrade() -> Option<CardUpgradeDelta> {
    None
}
