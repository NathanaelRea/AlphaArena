use sts2_content::cards::dispatch as content_dispatch;
use sts2_core::cards::CardId;
use sts2_core::{CardUid, CombatState, MonsterKind, PowerKind};

/// A play-ready Silent state with `cards` in hand, in order.
fn state_with_cards_in_hand(cards: &[CardId]) -> CombatState {
    content_dispatch::install_default_registry();
    // `install_default_registry` wires the effect dispatch but not the card POD
    // factory, which lives on its own OnceLock. Idempotent.
    sts2_core::register_card_factory(sts2_content::cards::spec_index::card_pod_from_id);
    let mut state = CombatState {
        run_rng: sts2_core::run_rng_set::RunRngSet::new(4242_i32),
        ..Default::default()
    };
    state.player.character = Some(sts2_core::potions::CharacterId::Silent);
    state.player.current_hp = 80;
    state.player.max_hp = 80;
    state.player.energy = 3;
    state.phase = sts2_core::CombatPhase::PlayerPlayPhase;
    // `play_sneaky` applies the power through `state.player.creature_uid`, so
    // the mirror Creature must exist or the card's own effect is a no-op.
    state.init_player_creature();

    let enemy = state.spawn_enemy(MonsterKind::Nibbit);
    if let Some(c) = state.creatures.iter_mut().find(|c| c.id == enemy.0) {
        c.max_hp = 200;
        c.current_hp = 200;
    }

    let factory = sts2_core::lookup_card_factory().expect("card factory installed");
    for &id in cards {
        let mut card = factory(id, false).expect("card factory has the card");
        let uid = CardUid::new(u32::try_from(state.cards.len() + 1).expect("fits")).expect("nz");
        card.uid = uid;
        state.cards.push(card);
        state.player.hand.push(uid);
    }
    state
}

#[test]
fn sneaky_grants_no_block_when_the_player_attacks() {
    let mut state = state_with_cards_in_hand(&[CardId::SneakyCard, CardId::StrikeSilent]);

    // Play Sneaky. Cost 2, Power, Self.
    let _ = sts2_core::combat_loop::play_card(&mut state, 0, Some(0));
    assert_eq!(
        state.player_power_amount(PowerKind::Sneaky),
        1,
        "the card really applied the power — without this the test below is \
         vacuous"
    );
    assert_eq!(state.player.block, 0, "applying the power grants no Block");

    let _ = sts2_core::combat_loop::play_card(&mut state, 0, Some(0));

    assert_eq!(
        state.player.block, 0,
        "the player's OWN Attack must not feed Sneaky: C# compares the card's \
         owning PLAYER against the power's owner, and in single-player they \
         are always the same creature"
    );
    assert_eq!(
        state.player_power_amount(PowerKind::Sneaky),
        1,
        "and the stack is untouched — SneakyPower is a Counter that never \
         decrements here"
    );
}
