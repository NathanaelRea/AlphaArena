use super::prelude::*;

pub(crate) fn play_cleanse(state: &mut CombatState, _target: Option<CreatureUid>) -> EffectResult {
    // 1. Summon the Osty (3 base / 5 upgraded).
    let amount = if current_card_upgraded(state) { 5 } else { 3 };
    let _ = state.summon_osty(amount);

    let mut keyed: Vec<(u8, &'static str, sts2_core::CardUid)> = state
        .player
        .draw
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

    state.request_card_choice(sts2_core::ChoiceKind::ExhaustFromHand, options, 1, 1, false);

    EffectResult::Resolved
}

#[must_use]
pub(crate) const fn spec() -> CardSpec {
    CardSpec {
        id: CardId::Cleanse,
        name: "CLEANSE",
        cost: 1,
        card_type: CardType::Skill,
        target_type: TargetType::Self_,
        rarity: CardRarity::Uncommon,
        base_damage: 0,
        base_block: 0,
        keywords: CardKeywords::NONE,
        ..CardSpec::base()
    }
}

#[allow(clippy::unnecessary_wraps, dead_code)]
pub(crate) fn upgrade() -> Option<CardUpgradeDelta> {
    // OnUpgrade bumps the SummonVar (3 → 5); applied in the handler via the
    // `current_card_upgraded` branch, so no stat-field delta here.
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mint(state: &mut CombatState, id: CardId, upgraded: bool) -> sts2_core::CardUid {
        let mut card =
            crate::cards::spec_index::card_pod_from_id(id, upgraded).expect("spec exists");
        let raw = u32::try_from(state.cards.len() + 1).expect("fits");
        let uid = sts2_core::CardUid::new(raw).expect("nz");
        card.uid = uid;
        state.cards.push(card);
        uid
    }

    #[test]
    fn cleanse_sorts_draw_exhaust_options_by_rarity_id_not_raw_order() {
        crate::cards::dispatch::install_default_registry();
        sts2_core::register_card_factory(crate::cards::spec_index::card_pod_from_id);
        let mut state = CombatState::default();
        // Alive player -- dead trips the request_card_choice ending guard.
        state.player.current_hp = 80;
        // Raw draw order [Strike, Defend, Defend] DIFFERS from the (rarity, id)
        // sort: both are Basic rarity so the sort keys on the entry-id string
        // ("DEFEND_NECROBINDER" < "STRIKE_NECROBINDER"), reordering the SCREEN to
        // [Defend, Defend, Strike] — option[0] must be a Defend, proving the sort.
        let s1 = mint(&mut state, CardId::StrikeNecrobinder, false);
        let d1 = mint(&mut state, CardId::DefendNecrobinder, false);
        let d2 = mint(&mut state, CardId::DefendNecrobinder, false);
        state.player.draw.extend([s1, d1, d2]);
        // The resolving (un-upgraded) CLEANSE sits on top of the Play pile so
        // `current_card_upgraded` resolves.
        let cleanse = mint(&mut state, CardId::Cleanse, false);
        state.player.play.push(cleanse);

        let r = play_cleanse(&mut state, None);
        assert_eq!(r, EffectResult::Resolved);
        let pc = state
            .pending_choice
            .as_ref()
            .expect("Cleanse opens a choice with draw-pile cards");
        assert_eq!(pc.kind, sts2_core::ChoiceKind::ExhaustFromHand);
        assert_eq!(pc.min_select, 1);
        assert_eq!(pc.max_select, 1);
        assert_eq!(pc.options.len(), 3, "all three draw cards are options");
        // Options follow the (Rarity, Id) sort the interactive FromCombatPile
        // Selector branch applies to Draw piles: both Defends (id
        // "DEFEND_NECROBINDER") sort before the Strike (id "STRIKE_NECROBINDER");
        // the two Defends tie so the stable sort keeps their pile order [d1, d2].
        let option_uids: Vec<_> = pc.options.iter().map(|o| o.card_uid).collect();
        assert_eq!(
            option_uids,
            vec![Some(d1), Some(d2), Some(s1)],
            "options in (rarity, id) order [Defend, Defend, Strike], NOT raw pile order"
        );
        assert_eq!(
            pc.options[0].card_id,
            CardId::DefendNecrobinder,
            "option[0] is the (rarity, id)-min Defend; raw pile order would have surfaced the Strike first"
        );
        for o in &pc.options {
            assert_eq!(o.source_pile, Some(sts2_core::cards::PileKind::Draw));
        }
    }
}
