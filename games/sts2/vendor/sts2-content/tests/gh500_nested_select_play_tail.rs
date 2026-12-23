use sts2_content::cards::dispatch as content_dispatch;
use sts2_core::cards::{Card, CardId, CardType, TargetType};
use sts2_core::{Action, CombatPhase, CombatState, StepResult};

fn push_card(state: &mut CombatState, id: CardId, card_type: CardType) -> sts2_core::CardUid {
    let raw = u32::try_from(state.cards.len() + 1).expect("u32");
    let uid = sts2_core::CardUid::new(raw).expect("nz");
    state.cards.push(Card {
        uid,
        card_id: id,
        cost: 0,
        card_type,
        target_type: TargetType::Self_,
        upgraded: false,
        base_damage: 0,
        base_block: 0,
        ..Card::pod_defaults()
    });
    uid
}

/// CATASTROPHE auto-plays two ARMAMENTS off the draw pile. The first one's
/// upgrade select SURFACES (3 upgradable hand cards) and parks both the
/// auto-play tail and CATASTROPHE's own play tail; resolving it resumes the
/// loop, whose second ARMAMENTS opens another upgrade select that is drained
/// INLINE. CATASTROPHE must still be the LAST of the three cards to reach the
/// discard pile.
#[test]
fn catastrophe_discards_after_the_auto_plays_it_is_still_awaiting() {
    content_dispatch::ensure_installed();

    let mut state = CombatState::default();
    state.player.current_hp = 50;
    state.player.max_hp = 50;
    state.player.energy = 99;
    state.player.max_energy = 99;
    let _ = state.init_player_creature();
    state.phase = CombatPhase::PlayerPlayPhase;
    state.side = sts2_core::Side::Player;

    let catastrophe = push_card(&mut state, CardId::Catastrophe, CardType::Skill);
    state.player.hand.push(catastrophe);
    for _ in 0..3 {
        let fodder = push_card(&mut state, CardId::StrikeIronclad, CardType::Attack);
        state.player.hand.push(fodder);
    }
    // Draw pile: exactly the two cards CATASTROPHE will auto-play. Identical
    // ids, so the `StableShuffle` pick order cannot change what the test sees.
    let arm_a = push_card(&mut state, CardId::Armaments, CardType::Skill);
    let arm_b = push_card(&mut state, CardId::Armaments, CardType::Skill);
    state.player.draw.push(arm_a);
    state.player.draw.push(arm_b);

    let step = sts2_core::apply(
        &mut state,
        Action::PlayCard {
            hand_index: 0,
            target: None,
        },
    );
    assert_eq!(
        step,
        StepResult::PendingChoice,
        "the first auto-played ARMAMENTS surfaces its upgrade select"
    );
    assert!(
        state.pending_play.is_some(),
        "CATASTROPHE's own play tail is deferred behind the surfaced choice"
    );
    assert!(
        !state.player.discard.contains(&catastrophe),
        "CATASTROPHE must not reach discard while its OnPlay is still suspended"
    );

    let selection: smallvec::SmallVec<[u8; 4]> = [0u8].into_iter().collect();
    let _ = sts2_core::apply(&mut state, Action::ResolveChoice { selection });

    assert!(
        state.pending_choice.is_none(),
        "the second ARMAMENTS' select is drained inline during the resume"
    );
    assert!(
        state.pending_play.is_none(),
        "CATASTROPHE's deferred tail ran once the whole batch finished"
    );
    assert!(
        state.player.play.is_empty(),
        "no card is stranded on the Play pile"
    );

    let discard_ids: Vec<CardId> = state
        .player
        .discard
        .iter()
        .map(|u| state.cards[u.0.get() as usize - 1].card_id)
        .collect();
    assert_eq!(
        discard_ids,
        vec![CardId::Armaments, CardId::Armaments, CardId::Catastrophe],
        "C# awaits both auto-plays inside Catastrophe's OnPlay, so Catastrophe \
         is the LAST of the three to reach the discard pile"
    );

    let upgraded = state
        .player
        .hand
        .iter()
        .filter(|u| state.cards[u.0.get() as usize - 1].upgraded)
        .count();
    assert_eq!(upgraded, 2, "each ARMAMENTS upgraded exactly one hand card");
}
