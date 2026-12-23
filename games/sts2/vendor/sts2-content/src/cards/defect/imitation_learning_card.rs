//! Defect Imitation Learning — v0.111.0-only, MP-only (GH #793).
use super::prelude::*;

pub(crate) fn play_imitation_learning(
    state: &mut CombatState,
    _t: Option<CreatureUid>,
) -> EffectResult {
    if state.any_ally_card_target().is_none() {
        return EffectResult::Resolved;
    }
    let amt = if current_card_upgraded(state) { 3 } else { 2 };
    let existing = state.player_power_uids().into_iter().find(|p| {
        state
            .powers
            .get_by_id(p.0)
            .is_some_and(|p| p.kind == PowerKind::ImitationLearning)
    });
    match existing {
        Some(uid) => {
            if let Some(p) = state.powers.get_mut_by_id(uid.0) {
                p.amount += amt;
            }
        }
        None => apply_power_to_player(state, PowerKind::ImitationLearning, amt),
    }
    EffectResult::Resolved
}

#[must_use]
pub(crate) const fn spec() -> CardSpec {
    CardSpec {
        id: CardId::ImitationLearningCard,
        name: "IMITATION_LEARNING_CARD",
        cost: 1,
        card_type: CardType::Skill,
        target_type: TargetType::Self_,
        rarity: CardRarity::Rare,
        base_damage: 0,
        base_block: 0,
        keywords: CardKeywords::EXHAUST,
        ..CardSpec::base()
    }
}

#[allow(clippy::unnecessary_wraps, dead_code)]
pub(crate) fn upgrade() -> Option<CardUpgradeDelta> {
    None
}
