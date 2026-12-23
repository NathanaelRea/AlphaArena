use super::prelude::*;

pub(crate) fn play_oblivion(state: &mut CombatState, target: Option<CreatureUid>) -> EffectResult {
    let t = target.expect("Oblivion: enemy target required");
    let amount = if current_card_upgraded(state) { 4 } else { 3 };
    apply_power_to_enemy(state, t, PowerKind::Oblivion, amount);
    EffectResult::Resolved
}

#[must_use]
pub(crate) const fn spec() -> CardSpec {
    CardSpec {
        id: CardId::Oblivion,
        name: "OBLIVION",
        cost: 0,
        card_type: CardType::Skill,
        target_type: TargetType::Enemy,
        rarity: CardRarity::Rare,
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
