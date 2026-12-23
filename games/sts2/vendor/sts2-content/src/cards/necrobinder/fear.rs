use super::prelude::*;

pub(crate) fn play_fear(state: &mut CombatState, target: Option<CreatureUid>) -> EffectResult {
    let t = target.expect("Fear: enemy target required");
    let dmg = current_damage(state);
    let _ = deal_damage_player_to_enemy(state, t, dmg);
    let vuln = if current_card_upgraded(state) { 2 } else { 1 };
    apply_power_to_enemy(state, t, PowerKind::Vulnerable, vuln);
    EffectResult::Resolved
}

#[must_use]
pub(crate) const fn spec() -> CardSpec {
    CardSpec {
        id: CardId::Fear,
        name: "FEAR",
        cost: 1,
        card_type: CardType::Attack,
        target_type: TargetType::Enemy,
        rarity: CardRarity::Common,
        base_damage: 7,
        base_block: 0,
        keywords: CardKeywords::ETHEREAL,
        ..CardSpec::base()
    }
}

#[allow(clippy::unnecessary_wraps, dead_code)]
pub(crate) fn upgrade() -> Option<CardUpgradeDelta> {
    None
}
