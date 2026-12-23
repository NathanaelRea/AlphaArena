//! Necrobinder — Haunt.
use super::prelude::*;

pub(crate) fn play_haunt(state: &mut CombatState, _target: Option<CreatureUid>) -> EffectResult {
    let base = if crate::cards::v0111::is_v0111(state.game_version) {
        7
    } else {
        6
    };
    let amount = if current_card_upgraded(state) {
        base + 2
    } else {
        base
    };
    apply_power_to_player(state, PowerKind::Haunt, amount);
    EffectResult::Resolved
}

#[must_use]
pub(crate) const fn spec() -> CardSpec {
    CardSpec {
        id: CardId::Haunt,
        name: "HAUNT",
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
