use super::prelude::*;

pub(crate) fn preview_unleash(
    state: &CombatState,
    card: &Card,
    _target: Option<CreatureUid>,
) -> i32 {
    let osty_hp = state
        .player
        .pet_uid
        .and_then(|uid| state.creatures.iter().find(|c| c.id == uid.0))
        .filter(|c| c.current_hp > 0)
        .map_or(0, |c| c.current_hp);
    let base = if card.upgraded { 9 } else { 6 };
    base + osty_hp
}

pub(crate) fn play_unleash(state: &mut CombatState, target: Option<CreatureUid>) -> EffectResult {
    let target = target.expect("Unleash: Enemy-targeted card requires a target");

    let osty_hp = state
        .player
        .pet_uid
        .and_then(|uid| state.creatures.iter().find(|c| c.id == uid.0))
        .filter(|c| c.current_hp > 0)
        .map(|c| c.current_hp);

    let Some(osty_hp) = osty_hp else {
        return EffectResult::Resolved;
    };

    let _ = osty_hp;
    let dmg = resolving_preview(state, preview_unleash, Some(target));

    deal_damage_from_osty_to_enemy(state, target, dmg);
    EffectResult::Resolved
}

#[must_use]
pub(crate) const fn spec() -> CardSpec {
    CardSpec {
        id: CardId::Unleash,
        name: "UNLEASH",
        cost: 1,
        card_type: CardType::Attack,
        target_type: TargetType::Enemy,
        rarity: CardRarity::Basic,
        base_damage: 0,
        base_block: 0,
        keywords: CardKeywords::NONE,
        ..CardSpec::base()
    }
}

#[allow(clippy::unnecessary_wraps, dead_code)]
pub(crate) fn upgrade() -> Option<CardUpgradeDelta> {
    // OnUpgrade bumps CalculationBase by 3, but damage is computed in the
    // handler (base_damage is 0/computed), so the bump is applied via the
    // current_card_upgraded branch rather than a static base_damage delta.
    None
}
