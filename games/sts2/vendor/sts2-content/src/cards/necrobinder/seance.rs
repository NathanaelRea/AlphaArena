use super::prelude::*;

pub(crate) fn play_seance(state: &mut CombatState, _target: Option<CreatureUid>) -> EffectResult {
    let ordered: Vec<sts2_core::CardUid> = state.player.draw.iter().copied().collect();

    match ordered.as_slice() {
        [] => {}
        // FromSimpleGrid auto-applies to the lone draw card (count <= MinSelect):
        // transform it directly into a fresh (un-upgraded) Soul.
        &[uid] => {
            let soul = card_from_spec(&status_specs::soul());
            let _ = state.transform_card(uid, soul);
        }
        _ => {
            let mut keyed: Vec<(u8, &'static str, sts2_core::CardUid)> = ordered
                .iter()
                .filter_map(|&uid| {
                    let card = state.cards.get(uid.0.get() as usize - 1)?;
                    Some((
                        crate::cards::spec_index::card_rarity_rank_csharp_in(
                            card.card_id,
                            state.game_version,
                        ),
                        card.card_id.to_python_name(),
                        uid,
                    ))
                })
                .collect();
            keyed.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(b.1)));
            let options: Vec<sts2_core::ChoiceOption> = keyed
                .iter()
                .filter_map(|&(_, _, uid)| {
                    let card = state.cards.get(uid.0.get() as usize - 1)?;
                    Some(sts2_core::ChoiceOption {
                        card_id: card.card_id,
                        upgraded: card.upgraded,
                        card_uid: Some(uid),
                        source_pile: Some(sts2_core::cards::PileKind::Draw),
                    })
                })
                .collect();
            state.request_card_choice(
                sts2_core::ChoiceKind::TransformDrawCardToSoul,
                options,
                1,
                1,
                false,
            );
        }
    }

    EffectResult::Resolved
}

#[must_use]
pub(crate) const fn spec() -> CardSpec {
    CardSpec {
        id: CardId::Seance,
        name: "SEANCE",
        cost: 1,
        card_type: CardType::Skill,
        target_type: TargetType::Self_,
        rarity: CardRarity::Rare,
        base_damage: 0,
        base_block: 0,
        keywords: CardKeywords::ETHEREAL, // CanonicalKeywords { Ethereal }
        ..CardSpec::base()
    }
}

#[allow(clippy::unnecessary_wraps, dead_code)]
pub(crate) fn upgrade() -> Option<CardUpgradeDelta> {
    Some(CardUpgradeDelta {
        cost: Some(0),
        base_damage: None,
        base_block: None,
        keywords: None,
    })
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
    fn seance_two_draw_cards_opens_transform_choice_and_transforms_chosen() {
        crate::cards::dispatch::install_default_registry();
        // The core-side resolver mints Soul through the registered card factory.
        sts2_core::register_card_factory(crate::cards::spec_index::card_pod_from_id);
        let mut state = CombatState::default();
        // Alive player -- dead trips the request_card_choice ending guard.
        state.player.current_hp = 80;
        // Two observable draw-pile cards. The raw pile order [Strike, Defend]
        // DIFFERS from the (rarity, id) sort the interactive screen applies:
        // both are Basic rarity so the sort keys on the entry-id string
        // ("DEFEND_NECROBINDER" < "STRIKE_NECROBINDER"), reordering the SCREEN to
        // [Defend, Strike] — so option[0] must be the Defend, proving the sort
        // is applied (raw order would have put the Strike first).
        let strike = mint(&mut state, CardId::StrikeNecrobinder);
        let defend = mint(&mut state, CardId::DefendNecrobinder);
        state.player.draw.extend([strike, defend]);
        // The resolving Seance sits on top of the Play pile.
        let seance = mint(&mut state, CardId::Seance);
        state.player.play.push(seance);

        let r = play_seance(&mut state, None);
        assert_eq!(r, EffectResult::Resolved);
        // 2+ draw cards → a single-pick choice opens (no auto-apply).
        let pc = state
            .pending_choice
            .as_ref()
            .expect("Seance opens a choice with 2+ draw cards");
        assert_eq!(pc.kind, sts2_core::ChoiceKind::TransformDrawCardToSoul);
        assert_eq!(pc.min_select, 1);
        assert_eq!(pc.max_select, 1);
        assert_eq!(pc.options.len(), 2, "both draw cards are options");
        // Options follow the (Rarity, Id) sort the interactive FromCombatPile
        // Selector branch applies to Draw piles: the Defend (id
        // "DEFEND_NECROBINDER") sorts before the Strike (id
        // "STRIKE_NECROBINDER").
        assert_eq!(
            pc.options[0].card_uid,
            Some(defend),
            "options[0] is the (rarity, id)-sorted Defend, NOT the pile-first Strike"
        );
        assert_eq!(
            pc.options[0].card_id,
            CardId::DefendNecrobinder,
            "option[0] is the (rarity, id)-sorted Defend; raw pile order would have put the Strike first"
        );
        assert_eq!(pc.options[1].card_uid, Some(strike));
        assert_eq!(
            pc.options[0].source_pile,
            Some(sts2_core::cards::PileKind::Draw)
        );

        // Pick option 1 (the sorted-second card == the Strike) — must transform
        // `strike`, leaving `defend` untouched.
        let selection: SmallVec<[u8; 4]> = [1u8].into_iter().collect();
        let res = sts2_core::apply(&mut state, sts2_core::Action::ResolveChoice { selection });
        assert_eq!(res, sts2_core::StepResult::Advanced);
        assert!(state.pending_choice.is_none());
        // `transform_card` rebinds the chosen draw-pile SLOT to a fresh card
        // (new uid), leaving `defend`'s uid untouched and removing `strike`'s.
        assert!(
            state.player.draw.contains(&defend),
            "unchosen draw card untouched"
        );
        assert_ne!(
            state.cards[defend.0.get() as usize - 1].card_id,
            CardId::Soul,
            "unchosen draw card not transformed"
        );
        assert!(
            !state.player.draw.contains(&strike),
            "chosen draw card slot rebound to the new Soul"
        );
        let soul_uid = *state
            .player
            .draw
            .iter()
            .find(|&&u| u != defend)
            .expect("transformed draw slot present");
        assert_eq!(
            state.cards[soul_uid.0.get() as usize - 1].card_id,
            CardId::Soul,
            "chosen draw card transformed into Soul"
        );
        assert!(
            !state.cards[soul_uid.0.get() as usize - 1].upgraded,
            "TransformTo<Soul> mints a fresh un-upgraded Soul"
        );
    }

    #[test]
    fn seance_one_draw_card_auto_applies_no_choice() {
        crate::cards::dispatch::install_default_registry();
        let mut state = CombatState::default();
        let a = mint(&mut state, CardId::StrikeNecrobinder);
        state.player.draw.push(a);
        let seance = mint(&mut state, CardId::Seance);
        state.player.play.push(seance);

        let r = play_seance(&mut state, None);
        assert_eq!(r, EffectResult::Resolved);
        assert!(
            state.pending_choice.is_none(),
            "no choice surfaced for the lone draw card"
        );
        // The lone draw SLOT is rebound to a fresh Soul (new uid); `a`'s old
        // uid is gone from the draw pile.
        assert!(!state.player.draw.contains(&a), "draw slot rebound");
        assert_eq!(state.player.draw.len(), 1, "still one draw card");
        let soul_uid = state.player.draw[0];
        assert_eq!(
            state.cards[soul_uid.0.get() as usize - 1].card_id,
            CardId::Soul,
            "lone draw card transformed into Soul"
        );
    }

    #[test]
    fn seance_empty_draw_is_a_noop() {
        let mut state = CombatState::default();
        let seance = mint(&mut state, CardId::Seance);
        state.player.play.push(seance);
        let r = play_seance(&mut state, None);
        assert_eq!(r, EffectResult::Resolved);
        assert!(state.pending_choice.is_none());
    }
}
