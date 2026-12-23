use super::prelude::*;

pub(crate) fn preview_pull_from_below(
    state: &CombatState,
    _card: &Card,
    _target: Option<CreatureUid>,
) -> i32 {
    ethereal_cards_played_this_combat(state)
}

pub(crate) fn play_pull_from_below(
    state: &mut CombatState,
    target: Option<CreatureUid>,
) -> EffectResult {
    let t = target.expect("PullFromBelow: Enemy-targeted");
    let dmg = current_damage(state);
    let hits = resolving_preview(state, preview_pull_from_below, target);
    for _ in 0..hits {
        let _ = deal_damage_player_to_enemy(state, t, dmg);
    }
    EffectResult::Resolved
}

fn ethereal_cards_played_this_combat(state: &CombatState) -> i32 {
    i32::try_from(state.combat_log.ethereal_cards_played_this_combat).unwrap_or(i32::MAX)
}

#[must_use]
pub(crate) const fn spec() -> CardSpec {
    CardSpec {
        id: CardId::PullFromBelow,
        name: "PULL_FROM_BELOW",
        cost: 1,
        card_type: CardType::Attack,
        target_type: TargetType::Enemy,
        rarity: CardRarity::Uncommon,
        base_damage: 5,
        base_block: 0,
        keywords: CardKeywords::NONE,
        ..CardSpec::base()
    }
}

#[allow(clippy::unnecessary_wraps, dead_code)]
pub(crate) fn upgrade() -> Option<CardUpgradeDelta> {
    None
}
