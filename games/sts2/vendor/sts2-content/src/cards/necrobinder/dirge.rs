use super::prelude::*;

pub(crate) fn play_dirge(state: &mut CombatState, _target: Option<CreatureUid>) -> EffectResult {
    let x = current_card_energy_spent(state);
    let upgraded = current_card_upgraded(state);

    let summon = if upgraded { 4 } else { 3 };
    for _ in 0..x {
        state.summon_osty(summon);
    }

    let soul_spec = status_specs::soul();
    for _ in 0..x {
        let mut soul = card_from_spec(&soul_spec);
        soul.upgraded = upgraded;
        spawn_card_into_draw_pile_random_position(state, soul);
    }
    EffectResult::Resolved
}

#[must_use]
pub(crate) const fn spec() -> CardSpec {
    CardSpec {
        id: CardId::Dirge,
        name: "DIRGE",
        cost: -1,
        card_type: CardType::Skill,
        target_type: TargetType::Self_,
        rarity: CardRarity::Uncommon,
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
