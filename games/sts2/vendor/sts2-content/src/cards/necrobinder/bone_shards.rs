use super::prelude::*;

pub(crate) fn play_bone_shards(
    state: &mut CombatState,
    _target: Option<CreatureUid>,
) -> EffectResult {
    let osty_alive = state
        .player
        .pet_uid
        .and_then(|uid| state.creatures.iter().find(|c| c.id == uid.0))
        .is_some_and(|c| c.current_hp > 0);
    if !osty_alive {
        return EffectResult::Resolved;
    }

    let dmg = if current_card_upgraded(state) { 12 } else { 9 };
    deal_damage_from_osty_to_all_alive_enemies(state, dmg);

    // Killing Magi Knight can lift Dampen before the block resolves.
    let block = if current_card_upgraded(state) { 12 } else { 9 };
    gain_block_player(state, block);

    state.kill_osty();

    EffectResult::Resolved
}

#[must_use]
pub(crate) const fn spec() -> CardSpec {
    CardSpec {
        id: CardId::BoneShards,
        name: "BONE_SHARDS",
        cost: 1,
        card_type: CardType::Attack,
        target_type: TargetType::AllEnemies,
        rarity: CardRarity::Uncommon,
        base_damage: 9,
        base_block: 9,
        keywords: CardKeywords::NONE,
        ..CardSpec::base()
    }
}

#[allow(clippy::unnecessary_wraps, dead_code)]
pub(crate) fn upgrade() -> Option<CardUpgradeDelta> {
    None
}
