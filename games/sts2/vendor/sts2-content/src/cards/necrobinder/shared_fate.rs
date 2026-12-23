use super::prelude::*;

pub(crate) fn play_shared_fate(
    state: &mut CombatState,
    target: Option<CreatureUid>,
) -> EffectResult {
    // Player loses PlayerStrengthLoss = 2 Strength. OnUpgrade does NOT touch
    // this var, so it is always 2.
    let player_loss = 2;
    if let Some(uid) = state.player.creature_uid {
        apply_power_signed_to_creature(state, uid, PowerKind::Strength, -player_loss);
    }

    let enemy_loss = if current_card_upgraded(state) { 3 } else { 2 };
    let t = target.expect("SharedFate: Enemy-targeted");
    apply_power_signed_to_creature(state, t, PowerKind::Strength, -enemy_loss);

    EffectResult::Resolved
}

#[must_use]
pub(crate) const fn spec() -> CardSpec {
    CardSpec {
        id: CardId::SharedFate,
        name: "SHARED_FATE",
        cost: 0,
        card_type: CardType::Skill,
        target_type: TargetType::Enemy,
        rarity: CardRarity::Rare,
        base_damage: 0,
        base_block: 0,
        keywords: CardKeywords::EXHAUST,
        ..CardSpec::base()
    }
}

#[allow(clippy::unnecessary_wraps, dead_code)]
pub(crate) fn upgrade() -> Option<CardUpgradeDelta> {
    None
}
