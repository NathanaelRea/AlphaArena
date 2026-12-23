use super::prelude::*;

/// Defile (Common, 1 energy, Attack, Ethereal). Deal 13 damage. Upgrade: +4 (→17).
pub(crate) fn play_defile(state: &mut CombatState, target: Option<CreatureUid>) -> EffectResult {
    let t = target.expect("Defile: AnyEnemy-targeted");
    let _ = deal_damage_player_to_enemy(state, t, current_damage(state));
    EffectResult::Resolved
}

#[must_use]
pub(crate) const fn spec() -> CardSpec {
    CardSpec {
        id: CardId::Defile,
        name: "DEFILE",
        cost: 1,
        card_type: CardType::Attack,
        target_type: TargetType::Enemy,
        rarity: CardRarity::Common,
        base_damage: 13,
        base_block: 0,
        keywords: CardKeywords::ETHEREAL,
        ..CardSpec::base()
    }
}

#[allow(clippy::unnecessary_wraps, dead_code)]
pub(crate) fn upgrade() -> Option<CardUpgradeDelta> {
    None
}
