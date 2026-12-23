use super::prelude::*;

pub(crate) fn play_high_five(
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

    let (dmg, vuln) = if current_card_upgraded(state) {
        (13, 3)
    } else {
        (11, 2)
    };

    deal_damage_from_osty_to_all_alive_enemies(state, dmg);

    let enemy_uids: Vec<CreatureUid> = state.enemy_uids.iter().copied().collect();
    for uid in enemy_uids {
        if state
            .creatures
            .iter()
            .any(|c| c.id == uid.0 && c.current_hp > 0)
        {
            apply_power_to_enemy(state, uid, PowerKind::Vulnerable, vuln);
        }
    }

    EffectResult::Resolved
}

#[must_use]
pub(crate) const fn spec() -> CardSpec {
    CardSpec {
        id: CardId::HighFive,
        name: "HIGH_FIVE",
        cost: 2,
        card_type: CardType::Attack,
        target_type: TargetType::AllEnemies,
        rarity: CardRarity::Uncommon,
        base_damage: 11,
        base_block: 0,
        keywords: CardKeywords::NONE,
        ..CardSpec::base()
    }
}

#[allow(clippy::unnecessary_wraps, dead_code)]
pub(crate) fn upgrade() -> Option<CardUpgradeDelta> {
    None
}
