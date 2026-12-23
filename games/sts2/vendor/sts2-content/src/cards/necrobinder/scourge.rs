use super::prelude::*;

pub(crate) fn play_scourge(state: &mut CombatState, target: Option<CreatureUid>) -> EffectResult {
    let upgraded = current_card_upgraded(state);
    let doom = if upgraded { 16 } else { 13 };
    let cards = if upgraded { 2 } else { 1 };

    let t = target.expect("Scourge: AnyEnemy-targeted");
    apply_power_to_enemy(state, t, PowerKind::Doom, doom);
    let _ = sts2_core::cards::draw_via_state(state, cards);
    EffectResult::Resolved
}

#[must_use]
pub(crate) const fn spec() -> CardSpec {
    CardSpec {
        id: CardId::Scourge,
        name: "SCOURGE",
        cost: 1,
        card_type: CardType::Skill,
        target_type: TargetType::Enemy,
        rarity: CardRarity::Common,
        base_damage: 0,
        base_block: 0,
        keywords: CardKeywords::NONE,
        ..CardSpec::base()
    }
}

#[allow(clippy::unnecessary_wraps, dead_code)]
pub(crate) fn upgrade() -> Option<CardUpgradeDelta> {
    // OnUpgrade bumps only PowerVar (Doom) and CardsVar (Cards), both applied
    // in the handler via the current_card_upgraded branch — no spec-stat delta.
    None
}
