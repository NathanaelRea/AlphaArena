use super::prelude::*;

pub(crate) fn play_deaths_door(
    state: &mut CombatState,
    _target: Option<CreatureUid>,
) -> EffectResult {
    let block = current_block(state);
    let mut block_gains = 1;
    if state.combat_log.doom_applied_by_player_this_turn {
        block_gains += 2;
    }
    for _ in 0..block_gains {
        gain_block_player(state, block);
    }
    EffectResult::Resolved
}

#[must_use]
pub(crate) const fn spec() -> CardSpec {
    CardSpec {
        id: CardId::DeathsDoor,
        name: "DEATHS_DOOR",
        cost: 1,
        card_type: CardType::Skill,
        target_type: TargetType::Self_,
        rarity: CardRarity::Uncommon,
        base_damage: 0,
        base_block: 6,
        keywords: CardKeywords::NONE,
        ..CardSpec::base()
    }
}

#[allow(clippy::unnecessary_wraps, dead_code)]
pub(crate) fn upgrade() -> Option<CardUpgradeDelta> {
    None
}
