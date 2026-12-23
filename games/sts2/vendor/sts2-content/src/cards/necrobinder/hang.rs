use super::prelude::*;

pub(crate) fn play_hang(state: &mut CombatState, target: Option<CreatureUid>) -> EffectResult {
    let t = target.expect("Hang: Enemy-targeted");
    let _ = deal_damage_player_to_enemy(state, t, current_damage(state));

    let power_amount = creature_power_amount(state, t, PowerKind::Hang);
    let mut num = power_amount.max(2);
    if power_amount.saturating_add(num) > 999_999_999 {
        num = (999_999_999 - power_amount).max(0);
    }
    apply_power_to_enemy(state, t, PowerKind::Hang, num);
    EffectResult::Resolved
}

#[must_use]
pub(crate) const fn spec() -> CardSpec {
    CardSpec {
        id: CardId::Hang,
        name: "HANG",
        cost: 1,
        card_type: CardType::Attack,
        target_type: TargetType::Enemy,
        rarity: CardRarity::Rare,
        base_damage: 10,
        base_block: 0,
        keywords: CardKeywords::NONE,
        ..CardSpec::base()
    }
}

#[allow(clippy::unnecessary_wraps, dead_code)]
pub(crate) fn upgrade() -> Option<CardUpgradeDelta> {
    None
}
