use smallvec::SmallVec;
use std::num::NonZeroU32;

use sts2_content::cards::dispatch as content_dispatch;
use sts2_core::card_effects::apply_power_to_creature;
use sts2_core::cards::{Card, CardId, CardType, TargetType};
use sts2_core::hooks::{dispatch_after_turn_end, TurnSideCtx};
use sts2_core::{
    CombatPhase, CombatState, Creature, CreatureUid, IntentHistory, MonsterId, MonsterKind, Power,
    PowerKind, PowerUid, Side,
};

const SKITTISH_PID: u32 = 50;

fn push_card(state: &mut CombatState, id: CardId, dmg: i32) -> sts2_core::CardUid {
    let raw = u32::try_from(state.cards.len() + 1).expect("u32");
    let uid = sts2_core::CardUid::new(raw).expect("nz");
    state.cards.push(Card {
        uid,
        card_id: id,
        cost: 0,
        card_type: CardType::Attack,
        target_type: TargetType::Enemy,
        upgraded: false,
        base_damage: dmg,
        base_block: 0,
        ..Card::pod_defaults()
    });
    uid
}

fn gardener_state(enemy_block: i32) -> CombatState {
    content_dispatch::ensure_installed();
    // The latch hook installs when a PhantasmalGardener AI is built; this test
    // mounts the power directly, so install it explicitly (same shape as the
    // CurlUp regression test).
    sts2_content::monsters::act1_underdocks::install_skittish_handlers();

    let mut state = CombatState::default();
    let eid = NonZeroU32::new(1).expect("nz");
    let pid = NonZeroU32::new(SKITTISH_PID).expect("nz");
    state.powers.push(Power {
        id: pid,
        kind: PowerKind::Skittish,
        amount: 6,
        counter: 0,
        applier: None,
        skip_next_tick: false,
    });
    let mut epowers: SmallVec<[PowerUid; 8]> = SmallVec::new();
    epowers.push(PowerUid(pid));
    state.creatures.push(Creature {
        id: eid,
        current_hp: 200,
        max_hp: 200,
        block: enemy_block,
        powers: epowers,
        species: Some(MonsterKind::PhantasmalGardener),
        intent: None,
        intent_history: IntentHistory::default(),
        monster_id: MonsterId("PhantasmalGardener"),
        ai: None,
    });
    state.enemy_uids.push(CreatureUid(eid));

    state.player.current_hp = 80;
    state.player.max_hp = 80;
    state.player.energy = 99;
    state.player.max_energy = 99;
    let _ = state.init_player_creature();
    state.phase = CombatPhase::PlayerPlayPhase;
    state.side = Side::Player;
    state
}

fn skittish_counter(state: &CombatState) -> i32 {
    state
        .powers
        .iter()
        .find(|p| p.kind == PowerKind::Skittish)
        .map_or(-1, |p| p.counter)
}

/// Play the card at `hand_idx` into enemy 0.
fn play(state: &mut CombatState, hand_idx: u8) {
    let step = sts2_core::combat_loop::play_card(state, hand_idx, Some(0));
    assert_ne!(
        step,
        sts2_core::StepResult::PendingChoice,
        "fixture cards must resolve without an interactive choice"
    );
}

#[test]
fn skittish_grants_block_once_per_turn_after_the_last_hit() {
    let mut state = gardener_state(0);

    // RIP_AND_TEAR hits the SAME target twice for `base_damage` each. If the
    // block were granted on the first hit (the shape the CurlUp port originally
    // had), the second hit would be absorbed and HP would drop by only 7.
    let rip = push_card(&mut state, CardId::RipAndTear, 7);
    state.player.hand.push(rip);
    play(&mut state, 0);

    assert_eq!(
        state.creatures[0].current_hp,
        200 - 14,
        "both hits land on HP before Skittish grants block"
    );
    assert_eq!(
        state.creatures[0].block, 6,
        "Skittish grants SkittishAmount=6 block (PhantasmalGardener.cs:92)"
    );
    assert_eq!(
        skittish_counter(&state),
        1,
        "hasGainedBlockThisTurn is set (SkittishPower.cs:63)"
    );

    // Second unblocked attack THIS turn: `!HasGainedBlockThisTurn` fails, so no
    // second grant. 20 damage vs 6 block → 14 to HP, block spent to 0.
    let big = push_card(&mut state, CardId::StrikeIronclad, 20);
    state.player.hand.push(big);
    play(&mut state, 0);
    assert_eq!(
        state.creatures[0].block, 0,
        "once per turn — the second unblocked hit grants nothing"
    );
    assert_eq!(state.creatures[0].current_hp, 200 - 14 - 14);

    dispatch_after_turn_end(&mut state, &TurnSideCtx { side: Side::Player });
    assert_eq!(skittish_counter(&state), 0, "the per-turn flag is cleared");

    // Next turn it re-arms — Skittish is NOT consumed like CurlUp.
    let again = push_card(&mut state, CardId::StrikeIronclad, 20);
    state.player.hand.push(again);
    play(&mut state, 0);
    assert_eq!(
        state.creatures[0].block, 6,
        "Skittish re-arms every turn (the power is never removed)"
    );
}

#[test]
fn skittish_blocks_sleight_of_flesh_from_blight_strikes_doom() {
    let mut state = gardener_state(0);
    let player = state.player.creature_uid.unwrap();
    apply_power_to_creature(&mut state, player, PowerKind::SleightOfFlesh, 9);
    let strike = push_card(&mut state, CardId::BlightStrike, 8);
    state.player.hand.push(strike);
    play(&mut state, 0);

    assert_eq!(state.creatures[0].current_hp, 200 - 8 - (9 - 6));
    assert_eq!(state.creatures[0].block, 0);
    assert_eq!(skittish_counter(&state), 1);
}

#[test]
fn skittish_waits_for_envenom_on_both_hits_of_twin_strike() {
    let mut state = gardener_state(0);
    let player = state.player.creature_uid.unwrap();
    apply_power_to_creature(&mut state, player, PowerKind::SleightOfFlesh, 9);
    apply_power_to_creature(&mut state, player, PowerKind::Envenom, 1);
    let strike = push_card(&mut state, CardId::TwinStrike, 5);
    state.player.hand.push(strike);
    play(&mut state, 0);

    assert_eq!(state.creatures[0].current_hp, 200 - 2 * (5 + 9));
    assert_eq!(state.creatures[0].block, 6);
}

#[test]
fn capture_spirit_leaves_skittish_ready_for_the_next_attack() {
    use sts2_content::cards::{spec_index::spec_for_card_id, status::card_from_spec};
    use sts2_core::card_effects::{spawn_card_into_pile, PileKind};

    let mut state = gardener_state(0);
    for id in [CardId::CaptureSpirit, CardId::StrikeNecrobinder] {
        let card = card_from_spec(&spec_for_card_id(id).unwrap());
        spawn_card_into_pile(&mut state, card, PileKind::Hand);
    }

    play(&mut state, 0);
    assert_eq!(state.creatures[0].current_hp, 197);
    assert_eq!(state.creatures[0].block, 0);
    assert_eq!(skittish_counter(&state), 0);

    play(&mut state, 0);
    assert_eq!(state.creatures[0].current_hp, 191);
    assert_eq!(state.creatures[0].block, 6);
}

#[test]
fn skittish_ignores_a_fully_blocked_attack() {
    let mut state = gardener_state(30);

    let strike = push_card(&mut state, CardId::StrikeIronclad, 6);
    state.player.hand.push(strike);
    play(&mut state, 0);

    assert_eq!(
        state.creatures[0].current_hp, 200,
        "the hit was fully absorbed"
    );
    assert_eq!(
        state.creatures[0].block, 24,
        "block only went down by the 6 it absorbed — no Skittish grant on top"
    );
    assert_eq!(
        skittish_counter(&state),
        0,
        "hasGainedBlockThisTurn stays false for a fully-blocked hit"
    );
}
