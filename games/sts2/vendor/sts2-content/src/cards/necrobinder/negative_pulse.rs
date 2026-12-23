use super::prelude::*;

pub(crate) fn play_negative_pulse(
    state: &mut CombatState,
    _target: Option<CreatureUid>,
) -> EffectResult {
    gain_block_player(state, current_block(state));
    let doom_amt = if current_card_upgraded(state) { 11 } else { 7 };
    let uids: Vec<CreatureUid> = state.enemy_uids.iter().copied().collect();
    for uid in uids {
        if state
            .creatures
            .iter()
            .any(|c| c.id == uid.0 && c.current_hp > 0)
        {
            apply_power_to_enemy(state, uid, PowerKind::Doom, doom_amt);
        }
    }
    EffectResult::Resolved
}

#[must_use]
pub(crate) const fn spec() -> CardSpec {
    CardSpec {
        id: CardId::NegativePulse,
        name: "NEGATIVE_PULSE",
        cost: 1,
        card_type: CardType::Skill,
        target_type: TargetType::AllEnemies,
        rarity: CardRarity::Common,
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
