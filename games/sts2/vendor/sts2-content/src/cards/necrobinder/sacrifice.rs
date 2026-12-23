use super::prelude::*;

pub(crate) fn preview_sacrifice(
    state: &CombatState,
    _card: &Card,
    _target: Option<CreatureUid>,
) -> i32 {
    state
        .player
        .pet_uid
        .and_then(|pet_uid| {
            state
                .creatures
                .iter()
                .find(|c| c.id == pet_uid.0 && c.current_hp > 0)
        })
        .map_or(0, |pet| {
            pet.max_hp
                .saturating_mul(if crate::cards::v0111::is_v0111(state.game_version) {
                    3
                } else {
                    2
                })
        })
}

pub(crate) fn play_sacrifice(
    state: &mut CombatState,
    _target: Option<CreatureUid>,
) -> EffectResult {
    let Some(pet_uid) = state.player.pet_uid else {
        return EffectResult::Resolved;
    };
    let Some(pet) = state
        .creatures
        .iter()
        .find(|c| c.id == pet_uid.0 && c.current_hp > 0)
    else {
        return EffectResult::Resolved;
    };

    let _ = pet;
    let block_gain = resolving_preview(state, preview_sacrifice, None);

    state.kill_osty();
    gain_block_player(state, block_gain);

    EffectResult::Resolved
}

#[must_use]
pub(crate) const fn spec() -> CardSpec {
    CardSpec {
        id: CardId::Sacrifice,
        name: "SACRIFICE",
        cost: 1,
        card_type: CardType::Skill,
        target_type: TargetType::Self_,
        rarity: CardRarity::Rare,
        base_damage: 0,
        base_block: 0,
        keywords: CardKeywords::RETAIN,
        ..CardSpec::base()
    }
}

#[allow(clippy::unnecessary_wraps, dead_code)]
pub(crate) fn upgrade() -> Option<CardUpgradeDelta> {
    None
}
