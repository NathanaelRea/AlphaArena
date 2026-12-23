use super::prelude::*;

pub(crate) fn play_necro_mastery(
    state: &mut CombatState,
    _target: Option<CreatureUid>,
) -> EffectResult {
    // Summon: grow/revive/spawn the Osty by the Summon var (5, or 8 upgraded).
    let summon = if current_card_upgraded(state) { 8 } else { 5 };
    state.summon_osty(summon);
    apply_power_to_player(state, PowerKind::NecroMastery, 1);
    EffectResult::Resolved
}

#[must_use]
pub(crate) const fn spec() -> CardSpec {
    CardSpec {
        id: CardId::NecroMasteryCard,
        name: "NECRO_MASTERY_CARD",
        cost: 2,
        card_type: CardType::Power,
        target_type: TargetType::Self_,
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
