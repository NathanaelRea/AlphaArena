use super::prelude::*;

pub(crate) fn play_oblivion(state: &mut CombatState, target: Option<CreatureUid>) -> EffectResult {
    let t = target.expect("Oblivion: enemy target required");
    let amount = if current_card_upgraded(state) { 4 } else { 3 };
    apply_power_to_enemy(state, t, PowerKind::Oblivion, amount);
    EffectResult::Resolved
}

#[must_use]
pub(crate) const fn spec() -> CardSpec {
    CardSpec {
        id: CardId::Oblivion,
        name: "OBLIVION",
        cost: 0,
        card_type: CardType::Skill,
        target_type: TargetType::Enemy,
        rarity: CardRarity::Rare,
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
fn curl_up_blocks_sleight_of_flesh_damage_from_oblivion() {
    super::install_pool();
    crate::monsters::act2_hive::install_curl_up_handlers();
    let mut state = CombatState {
        ascension: 9,
        ..Default::default()
    };
    let enemy = state.spawn_enemy(sts2_core::MonsterKind::LouseProgenitor);
    state.phase = sts2_core::CombatPhase::PlayerPlayPhase;
    state.player.max_hp = 80;
    state.player.current_hp = 80;
    state.player.energy = 1;
    state.init_player_creature();
    apply_power_to_player(&mut state, PowerKind::SleightOfFlesh, 9);
    play_oblivion(&mut state, Some(enemy));
    let hp = state.creatures[0].current_hp;
    let strike = card_from_spec(&super::strike_necrobinder::spec());
    card_effects::spawn_card_into_hand(&mut state, strike);

    let _ = sts2_core::combat_loop::play_card(&mut state, 0, Some(0));

    assert_eq!(creature_power_amount(&state, enemy, PowerKind::Doom), 3);
    assert_eq!(state.creatures[0].block, 18 - 9);
    assert_eq!(state.creatures[0].current_hp, hp - 6);
}
