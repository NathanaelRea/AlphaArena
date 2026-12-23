use super::prelude::*;

pub(crate) fn play_flatten(state: &mut CombatState, target: Option<CreatureUid>) -> EffectResult {
    let t = target.expect("Flatten: enemy target required");

    // OstyDamage: 12 base, +4 on upgrade. Computed here (the OstyDamage is not a
    // plain player-attack stat), gated on current_card_upgraded like the sibling
    // OstyAttack cards (sic_em/poke/unleash/bone_shards). No-op if Osty missing.
    let dmg = if current_card_upgraded(state) { 16 } else { 12 };
    deal_damage_from_osty_to_enemy(state, t, dmg);
    EffectResult::Resolved
}

#[must_use]
pub(crate) const fn spec() -> CardSpec {
    CardSpec {
        id: CardId::Flatten,
        name: "FLATTEN",
        cost: 2,
        card_type: CardType::Attack,
        target_type: TargetType::Enemy,
        rarity: CardRarity::Common,
        base_damage: 12,
        base_block: 0,
        keywords: CardKeywords::NONE,
        ..CardSpec::base()
    }
}

#[allow(clippy::unnecessary_wraps, dead_code)]
pub(crate) fn upgrade() -> Option<CardUpgradeDelta> {
    None
}
