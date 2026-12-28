use super::prelude::*;

pub(crate) fn play_eidolon(state: &mut CombatState, _target: Option<CreatureUid>) -> EffectResult {
    if state.game_version >= sts2_core::GameVersion::V0_111_0 {
        return play_eidolon_v0111(state);
    }
    let hand: Vec<sts2_core::CardUid> = state.player.hand.to_vec();
    let mut exhausted_count: i32 = 0;
    for uid in hand {
        if sts2_core::card_effects::exhaust_card_uid(state, uid) {
            exhausted_count += 1;
        }
    }
    if exhausted_count >= 9 {
        apply_power_to_player(state, PowerKind::Intangible, 1);
    }
    EffectResult::Resolved
}

#[must_use]
pub(crate) const fn spec() -> CardSpec {
    CardSpec {
        id: CardId::Eidolon,
        name: "EIDOLON",
        cost: 2,
        card_type: CardType::Skill,
        target_type: TargetType::Self_,
        rarity: CardRarity::Rare,
        base_damage: 0,
        base_block: 0,
        keywords: CardKeywords::NONE,
        ..CardSpec::base()
    }
}

#[allow(clippy::unnecessary_wraps, dead_code)]
pub(crate) fn upgrade() -> Option<CardUpgradeDelta> {
    Some(CardUpgradeDelta {
        cost: Some(1),
        base_damage: None,
        base_block: None,
        keywords: None,
    })
}

fn play_eidolon_v0111(state: &mut CombatState) -> EffectResult {
    let picks: Vec<sts2_core::CardUid> = state
        .player
        .exhaust
        .iter()
        .copied()
        .filter(|&u| {
            let card = &state.cards[u.0.get() as usize - 1];
            sts2_core::combat_loop::card_is_ethereal_at_play(state, card)
                && !sts2_core::card_effects::card_unplayable_inst(card)
        })
        .collect();
    play_ethereal_cards(state, 0, &picks, false);
    EffectResult::Resolved
}

fn play_ethereal_cards(
    state: &mut CombatState,
    _iters: u32,
    mut cards: &[sts2_core::CardUid],
    force_exhaust: bool,
) {
    while let Some((&uid, rest)) = cards.split_first() {
        if sts2_core::combat_loop::combat_is_ending(state) || state.player.current_hp <= 0 {
            break;
        }
        let _ =
            sts2_core::combat_loop::auto_play_specific_card_from_discard(state, uid, force_exhaust);
        // A choice such as Seance must resolve before the next card leaves
        // Exhaust. Keep the original order even if the choice changes a pile.
        if let Some(resume) = state.pending_autoplay_resume.as_mut() {
            if !rest.is_empty() {
                resume.continuation = Some(sts2_core::AutoPlayLoopCont {
                    resume_fn: play_ethereal_cards,
                    iters: 0,
                    uids: rest.iter().copied().collect(),
                    force_exhaust,
                });
            }
            break;
        }
        cards = rest;
    }
}

#[test]
fn eidolon_waits_for_each_seance_before_playing_fear() {
    use crate::cards::spec_index::card_pod_from_id;
    use sts2_core::{resolve_choice_atomic_apply, ChoiceKind, GameVersion, MonsterKind};

    crate::cards::dispatch::install_default_registry();
    sts2_core::register_card_factory(card_pod_from_id);
    let mut state = CombatState::default();
    state.game_version = GameVersion::V0_111_0;
    state.player.current_hp = 80;
    state.spawn_enemy(MonsterKind::Nibbit);
    let hp = state.creatures[0].current_hp;
    for id in [CardId::StrikeNecrobinder, CardId::DefendNecrobinder] {
        spawn_card_into_pile(
            &mut state,
            card_pod_from_id(id, false).unwrap(),
            PileKind::Draw,
        );
    }
    for id in [CardId::Seance, CardId::Seance, CardId::Fear] {
        spawn_card_into_pile(
            &mut state,
            card_pod_from_id(id, false).unwrap(),
            PileKind::Exhaust,
        );
    }

    play_eidolon(&mut state, None);
    for remaining in [2, 1] {
        assert_eq!(
            state.pending_choice.as_ref().unwrap().kind,
            ChoiceKind::TransformDrawCardToSoul
        );
        assert_eq!(state.player.exhaust.len(), remaining);
        assert_eq!(state.creatures[0].current_hp, hp);
        assert_eq!(state.run_rng.combat_targets.counter(), 0);
        resolve_choice_atomic_apply(&mut state, &[0]);
    }
    assert!(state.pending_choice.is_none());
    assert!(state.pending_autoplay_resume.is_none());
    assert!(state.player.exhaust.is_empty());
    assert_eq!(state.creatures[0].current_hp, hp - 7);
    assert_eq!(state.run_rng.combat_targets.counter(), 1);
}
