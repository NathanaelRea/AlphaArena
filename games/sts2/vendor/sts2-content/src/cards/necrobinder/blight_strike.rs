use super::prelude::*;

pub(crate) fn play_blight_strike(
    state: &mut CombatState,
    target: Option<CreatureUid>,
) -> EffectResult {
    let t = target.expect("Blight Strike: enemy target required");
    let dmg = current_damage(state);
    let outcome = card_effects::deal_damage_player_to_enemy_full(state, t, dmg);
    apply_power_to_enemy(state, t, PowerKind::Doom, outcome.total_damage);
    EffectResult::Resolved
}

#[must_use]
pub(crate) const fn spec() -> CardSpec {
    CardSpec {
        id: CardId::BlightStrike,
        name: "BLIGHT_STRIKE",
        cost: 1,
        card_type: CardType::Attack,
        target_type: TargetType::Enemy,
        rarity: CardRarity::Common,
        base_damage: 8,
        base_block: 0,
        keywords: CardKeywords::NONE,
        ..CardSpec::base()
    }
}

#[allow(clippy::unnecessary_wraps, dead_code)]
pub(crate) fn upgrade() -> Option<CardUpgradeDelta> {
    None
}
