use super::prelude::*;

pub(crate) fn play_friendship(
    state: &mut CombatState,
    _target: Option<CreatureUid>,
) -> EffectResult {
    let strength_loss = if current_card_upgraded(state) { 1 } else { 2 };
    if let Some(uid) = state.player.creature_uid {
        apply_power_signed_to_creature(state, uid, PowerKind::Strength, -strength_loss);
    }

    apply_power_to_player(state, PowerKind::Friendship, 1);

    EffectResult::Resolved
}

#[must_use]
pub(crate) const fn spec() -> CardSpec {
    CardSpec {
        id: CardId::Friendship,
        name: "FRIENDSHIP",
        cost: 1,
        card_type: CardType::Power,
        target_type: TargetType::Self_,
        rarity: CardRarity::Uncommon,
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
