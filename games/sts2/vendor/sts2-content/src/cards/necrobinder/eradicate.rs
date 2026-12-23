use super::prelude::*;

pub(crate) fn play_eradicate(state: &mut CombatState, target: Option<CreatureUid>) -> EffectResult {
    let t = target.expect("Eradicate: Enemy-targeted");
    let dmg = current_damage(state);
    let hits = current_card_energy_spent(state);
    for _ in 0..hits {
        let _ = deal_damage_player_to_enemy(state, t, dmg);
    }
    EffectResult::Resolved
}

#[must_use]
pub(crate) const fn spec() -> CardSpec {
    CardSpec {
        id: CardId::Eradicate,
        name: "ERADICATE",
        cost: -1,
        card_type: CardType::Attack,
        target_type: TargetType::Enemy,
        rarity: CardRarity::Rare,
        base_damage: 11,
        base_block: 0,
        keywords: CardKeywords::RETAIN,
        ..CardSpec::base()
    }
}

#[allow(clippy::unnecessary_wraps, dead_code)]
pub(crate) fn upgrade() -> Option<CardUpgradeDelta> {
    None
}
