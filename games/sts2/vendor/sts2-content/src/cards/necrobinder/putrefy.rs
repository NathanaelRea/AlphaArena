use super::prelude::*;

pub(crate) fn play_putrefy(state: &mut CombatState, target: Option<CreatureUid>) -> EffectResult {
    let t = target.expect("Putrefy: enemy target required");
    let amount = if current_card_upgraded(state) { 3 } else { 2 };
    apply_power_to_enemy(state, t, PowerKind::Weak, amount);
    apply_power_to_enemy(state, t, PowerKind::Vulnerable, amount);
    EffectResult::Resolved
}

#[must_use]
pub(crate) const fn spec() -> CardSpec {
    CardSpec {
        id: CardId::Putrefy,
        name: "PUTREFY",
        cost: 1,
        card_type: CardType::Skill,
        target_type: TargetType::Enemy,
        rarity: CardRarity::Uncommon,
        base_damage: 0,
        base_block: 0,
        keywords: CardKeywords::EXHAUST, // CanonicalKeywords { Exhaust }
        ..CardSpec::base()
    }
}

#[allow(clippy::unnecessary_wraps, dead_code)]
pub(crate) fn upgrade() -> Option<CardUpgradeDelta> {
    None
}
