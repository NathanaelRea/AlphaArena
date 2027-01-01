use super::prelude::*;

pub(crate) fn play_deathbringer(
    state: &mut CombatState,
    _target: Option<CreatureUid>,
) -> EffectResult {
    let doom = if current_card_upgraded(state) { 26 } else { 21 };
    // Doom can kill via Sleight of Flesh. Weak sees the new lineup, including
    // any replacements that spawned during the Doom pass.
    for (kind, amount) in [(PowerKind::Doom, doom), (PowerKind::Weak, 1)] {
        for uid in state.enemy_uids.clone() {
            apply_power_to_enemy(state, uid, kind, amount);
        }
    }
    EffectResult::Resolved
}

#[must_use]
pub(crate) const fn spec() -> CardSpec {
    CardSpec {
        id: CardId::Deathbringer,
        name: "DEATHBRINGER",
        cost: 2,
        card_type: CardType::Skill,
        target_type: TargetType::AllEnemies,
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

#[test]
fn deathbringer_applies_weak_to_replacements_after_doom() {
    crate::cards::dispatch::install_default_registry();
    let mut state = CombatState::default();
    let bot = state.spawn_enemy(sts2_core::MonsterKind::Axebot);
    state.creatures[0].current_hp = 3;
    apply_power_to_player(&mut state, PowerKind::SleightOfFlesh, 9);

    play_deathbringer(&mut state, None);

    let replacement = state.enemy_uids[0];
    assert_ne!(replacement, bot);
    let revived = sts2_core::creature_by_id(&state.creatures, replacement.0).unwrap();
    assert_eq!(
        creature_power_amount(&state, replacement, PowerKind::Doom),
        0
    );
    assert_eq!(
        creature_power_amount(&state, replacement, PowerKind::Weak),
        1
    );
    assert_eq!(revived.current_hp, revived.max_hp - 9);
}
