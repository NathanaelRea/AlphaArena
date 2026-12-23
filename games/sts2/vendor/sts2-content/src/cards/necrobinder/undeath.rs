use super::prelude::*;

pub(crate) fn play_undeath(state: &mut CombatState, target: Option<CreatureUid>) -> EffectResult {
    let _ = target; // Self-targeted; no explicit enemy target.
    gain_block_player(state, current_block(state));
    if let Some(clone) = current_card_idx(state).and_then(|i| state.cards.get(i).copied()) {
        spawn_card_into_pile(state, clone, PileKind::Discard);
    }
    EffectResult::Resolved
}

#[must_use]
pub(crate) const fn spec() -> CardSpec {
    CardSpec {
        id: CardId::Undeath,
        name: "UNDEATH",
        cost: 0,
        card_type: CardType::Skill,
        target_type: TargetType::Self_,
        rarity: CardRarity::Rare,
        base_damage: 0,
        base_block: 7,
        keywords: CardKeywords::NONE,
        ..CardSpec::base()
    }
}

#[allow(clippy::unnecessary_wraps, dead_code)]
pub(crate) fn upgrade() -> Option<CardUpgradeDelta> {
    None
}
