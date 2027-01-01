use super::prelude::*;

/// Transfigure (Rare, 1 energy, Skill, Self, Exhaust). Choose a card in hand;
/// increase its cost by 1 this combat (unless X-cost or unplayable)
/// and make it Replay (play one extra time). Upgrade: removes Exhaust.
pub(crate) fn play_transfigure(state: &mut CombatState, _t: Option<CreatureUid>) -> EffectResult {
    match state.player.hand.as_slice() {
        [] => {}
        &[uid] => apply_transfigure_to(state, uid),
        _ => {
            let options: Vec<sts2_core::ChoiceOption> = state
                .player
                .hand
                .iter()
                .filter_map(|&uid| {
                    let idx = uid.0.get() as usize - 1;
                    let card = state.cards.get(idx)?;
                    Some(sts2_core::ChoiceOption {
                        card_id: card.card_id,
                        upgraded: card.upgraded,
                        card_uid: Some(uid),
                        source_pile: Some(sts2_core::cards::PileKind::Hand),
                    })
                })
                .collect();
            state.request_card_choice(
                sts2_core::ChoiceKind::TransfigureCardInHand,
                options,
                1,
                1,
                false,
            );
        }
    }
    EffectResult::Resolved
}

fn apply_transfigure_to(state: &mut CombatState, uid: sts2_core::CardUid) {
    let idx = uid.0.get() as usize - 1;
    if let Some(card) = state.cards.get_mut(idx) {
        card.transfigure();
    }
}

#[must_use]
pub(crate) const fn spec() -> CardSpec {
    CardSpec {
        id: CardId::Transfigure,
        name: "TRANSFIGURE",
        cost: 1,
        card_type: CardType::Skill,
        target_type: TargetType::Self_,
        rarity: CardRarity::Rare,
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

#[cfg(test)]
mod tests {
    use super::*;
    use smallvec::SmallVec;

    fn mint(state: &mut CombatState, id: CardId) -> sts2_core::CardUid {
        let mut card = crate::cards::spec_index::card_pod_from_id(id, false).expect("spec exists");
        let raw = u32::try_from(state.cards.len() + 1).expect("fits");
        let uid = sts2_core::CardUid::new(raw).expect("nz");
        card.uid = uid;
        state.cards.push(card);
        uid
    }

    #[test]
    fn transfigure_two_hand_cards_opens_select_and_mutates_chosen() {
        crate::cards::dispatch::install_default_registry();
        let mut state = CombatState::default();
        // Alive player -- dead trips the request_card_choice ending guard.
        state.player.current_hp = 80;
        // Two distinct, observable hand cards (both cost-1 base).
        let a = mint(&mut state, CardId::StrikeNecrobinder);
        let b = mint(&mut state, CardId::DefendNecrobinder);
        state.player.hand.extend([a, b]);
        let a_cost0 = state.cards[a.0.get() as usize - 1].cost;
        let b_cost0 = state.cards[b.0.get() as usize - 1].cost;
        // The resolving Transfigure sits on top of the Play pile.
        let trans = mint(&mut state, CardId::Transfigure);
        state.player.play.push(trans);

        let r = play_transfigure(&mut state, None);
        assert_eq!(r, EffectResult::Resolved);
        // 2+ hand cards → a single-pick choice opens (no auto-apply).
        let pc = state
            .pending_choice
            .as_ref()
            .expect("Transfigure opens a choice with 2+ hand cards");
        assert_eq!(pc.kind, sts2_core::ChoiceKind::TransfigureCardInHand);
        assert_eq!(pc.min_select, 1);
        assert_eq!(pc.max_select, 1);
        assert_eq!(
            pc.options.len(),
            2,
            "both hand cards are options, in hand order"
        );
        assert_eq!(pc.options[0].card_uid, Some(a));
        assert_eq!(pc.options[1].card_uid, Some(b));

        // Pick option 1 (the SECOND card) — must mutate `b`, not `a`.
        let selection: SmallVec<[u8; 4]> = [1u8].into_iter().collect();
        let res = sts2_core::apply(&mut state, sts2_core::Action::ResolveChoice { selection });
        assert_eq!(res, sts2_core::StepResult::Advanced);
        assert!(state.pending_choice.is_none());
        // `a` untouched; `b` got cost +1 and base_replay_count +1.
        assert_eq!(
            state.cards[a.0.get() as usize - 1].cost,
            a_cost0,
            "unchosen card untouched"
        );
        assert_eq!(state.cards[a.0.get() as usize - 1].base_replay_count, 0);
        assert_eq!(
            state.cards[b.0.get() as usize - 1].cost,
            b_cost0 + 1,
            "chosen card cost bumped +1"
        );
        assert_eq!(
            state.cards[b.0.get() as usize - 1].base_replay_count,
            1,
            "chosen card gains one replay"
        );
    }

    #[test]
    fn transfigure_one_hand_card_auto_applies_no_choice() {
        let mut state = CombatState::default();
        let a = mint(&mut state, CardId::StrikeNecrobinder);
        state.player.hand.push(a);
        let a_cost0 = state.cards[a.0.get() as usize - 1].cost;
        let trans = mint(&mut state, CardId::Transfigure);
        state.player.play.push(trans);

        let r = play_transfigure(&mut state, None);
        assert_eq!(r, EffectResult::Resolved);
        assert!(
            state.pending_choice.is_none(),
            "no choice surfaced for the lone card"
        );
        assert_eq!(
            state.cards[a.0.get() as usize - 1].cost,
            a_cost0 + 1,
            "lone card cost bumped +1"
        );
        assert_eq!(state.cards[a.0.get() as usize - 1].base_replay_count, 1);
    }

    #[test]
    fn transfigure_increases_temporary_and_combat_costs() {
        let mut state = CombatState::default();
        let uid = mint(&mut state, CardId::Bash);
        state.player.hand.push(uid);
        state.cards[0].set_combat_var(sts2_core::cards::VarKey::FreeThisTurn, 1);
        for expected in 1..=2 {
            play_transfigure(&mut state, None);
            assert_eq!(sts2_core::hooks::effective_card_cost(&state, uid), expected);
        }
        state.restore_wire_cost_expiring_on_play(uid);
        assert_eq!(sts2_core::hooks::effective_card_cost(&state, uid), 4);
    }

    #[test]
    fn transfigure_spends_melancholys_excess_discount_before_raising_cost() {
        let mut state = CombatState::default();
        let uid = mint(&mut state, CardId::Melancholy);
        state.player.hand.push(uid);
        for _ in 0..4 {
            state.reduce_melancholy_cost_on_death();
        }
        play_transfigure(&mut state, None);
        assert_eq!(state.cards[0].cost, 0);
        play_transfigure(&mut state, None);
        assert_eq!(state.cards[0].cost, 1);
        assert_eq!(state.cards[0].base_replay_count, 2);
    }

    #[test]
    fn transfigure_empty_hand_is_a_noop() {
        let mut state = CombatState::default();
        let trans = mint(&mut state, CardId::Transfigure);
        state.player.play.push(trans);
        let r = play_transfigure(&mut state, None);
        assert_eq!(r, EffectResult::Resolved);
        assert!(state.pending_choice.is_none());
    }
}
