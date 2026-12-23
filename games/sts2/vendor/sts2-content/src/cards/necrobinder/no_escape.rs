use super::prelude::*;

pub(crate) fn play_no_escape(state: &mut CombatState, target: Option<CreatureUid>) -> EffectResult {
    let t = target.expect("No Escape: enemy target required");
    let doom_amt = resolving_preview(state, preview_no_escape, target);
    apply_power_to_enemy(state, t, PowerKind::Doom, doom_amt);
    EffectResult::Resolved
}

pub(crate) fn preview_no_escape(
    state: &CombatState,
    card: &Card,
    target: Option<CreatureUid>,
) -> i32 {
    let existing_doom = target.map_or(0, |t| creature_power_amount(state, t, PowerKind::Doom));
    let base_amt = if card.upgraded { 15 } else { 10 };
    base_amt + 5 * (existing_doom / 10)
}

#[must_use]
pub(crate) const fn spec() -> CardSpec {
    CardSpec {
        id: CardId::NoEscape,
        name: "NO_ESCAPE",
        cost: 1,
        card_type: CardType::Skill,
        target_type: TargetType::Enemy,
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
