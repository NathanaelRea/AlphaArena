use super::prelude::*;

pub(crate) fn play_soul_storm(
    state: &mut CombatState,
    target: Option<CreatureUid>,
) -> EffectResult {
    let t = target.expect("Soul Storm: Enemy-targeted");

    let damage = resolving_preview(state, preview_soul_storm, target);

    let _ = deal_damage_player_to_enemy(state, t, damage);
    EffectResult::Resolved
}

pub(crate) fn preview_soul_storm(
    state: &CombatState,
    card: &Card,
    _target: Option<CreatureUid>,
) -> i32 {
    let soul_count: i32 = state
        .player
        .exhaust
        .iter()
        .filter(|uid| {
            let idx = uid.0.get() as usize - 1;
            state.cards[idx].card_id == CardId::Soul
        })
        .count()
        .try_into()
        .unwrap_or(i32::MAX);
    let extra = match (
        crate::cards::v0111::is_v0111(state.game_version),
        card.upgraded,
    ) {
        (false, false) => 2,
        (false, true) => 3,
        (true, false) => 4,
        (true, true) => 6,
    };
    9 + extra * soul_count
}

#[must_use]
pub(crate) const fn spec() -> CardSpec {
    CardSpec {
        id: CardId::SoulStorm,
        name: "SOUL_STORM",
        cost: 1,
        card_type: CardType::Attack,
        target_type: TargetType::Enemy,
        rarity: CardRarity::Rare,
        base_damage: 9,
        base_block: 0,
        keywords: CardKeywords::NONE,
        ..CardSpec::base()
    }
}

#[allow(clippy::unnecessary_wraps, dead_code)]
pub(crate) fn upgrade() -> Option<CardUpgradeDelta> {
    None
}
