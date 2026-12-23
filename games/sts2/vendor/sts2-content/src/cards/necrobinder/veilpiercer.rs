use super::prelude::*;

pub(crate) fn play_veilpiercer(
    state: &mut CombatState,
    target: Option<CreatureUid>,
) -> EffectResult {
    let t = target.expect("Veilpiercer: enemy target required");
    let dmg = current_damage(state);
    let _ = deal_damage_player_to_enemy(state, t, dmg);
    apply_power_to_player(state, PowerKind::Veilpiercer, 1);
    EffectResult::Resolved
}

#[must_use]
pub(crate) const fn spec() -> CardSpec {
    CardSpec {
        id: CardId::Veilpiercer,
        name: "VEILPIERCER",
        cost: 1,
        card_type: CardType::Attack,
        target_type: TargetType::Enemy,
        rarity: CardRarity::Uncommon,
        base_damage: 10,
        base_block: 0,
        // The card itself is NOT Ethereal — Ethereal appears only as an
        // ExtraHoverTip referencing the power's effect, not in CanonicalKeywords.
        keywords: CardKeywords::NONE,
        ..CardSpec::base()
    }
}

#[allow(clippy::unnecessary_wraps, dead_code)]
pub(crate) fn upgrade() -> Option<CardUpgradeDelta> {
    None
}
