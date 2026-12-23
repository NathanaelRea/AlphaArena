use super::prelude::*;

pub(crate) fn play_end_of_days(
    state: &mut CombatState,
    _target: Option<CreatureUid>,
) -> EffectResult {
    let doom = if current_card_upgraded(state) { 37 } else { 29 };
    let uids: Vec<CreatureUid> = state.enemy_uids.iter().copied().collect();
    for uid in uids {
        if state
            .creatures
            .iter()
            .any(|c| c.id == uid.0 && c.current_hp > 0)
        {
            apply_power_to_enemy(state, uid, PowerKind::Doom, doom);
        }
    }
    state.doom_kill_doomed_enemies();
    EffectResult::Resolved
}

#[must_use]
pub(crate) const fn spec() -> CardSpec {
    CardSpec {
        id: CardId::EndOfDays,
        name: "END_OF_DAYS",
        cost: 3,
        card_type: CardType::Skill,
        target_type: TargetType::AllEnemies,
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
