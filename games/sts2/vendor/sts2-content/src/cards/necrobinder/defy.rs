use super::prelude::*;

pub(crate) fn play_defy(state: &mut CombatState, target: Option<CreatureUid>) -> EffectResult {
    let t = target.expect("Defy: Enemy-targeted");
    gain_block_player(state, current_block(state));
    apply_power_to_enemy(state, t, PowerKind::Weak, 1);
    EffectResult::Resolved
}

#[must_use]
pub(crate) const fn spec() -> CardSpec {
    CardSpec {
        id: CardId::Defy,
        name: "DEFY",
        cost: 1,
        card_type: CardType::Skill,
        target_type: TargetType::Enemy,
        rarity: CardRarity::Common,
        base_damage: 0,
        base_block: 6,
        keywords: CardKeywords::ETHEREAL,
        ..CardSpec::base()
    }
}

#[allow(clippy::unnecessary_wraps, dead_code)]
pub(crate) fn upgrade() -> Option<CardUpgradeDelta> {
    Some(CardUpgradeDelta {
        cost: None,
        base_damage: None,
        base_block: Some(9),
        keywords: None,
    })
}
