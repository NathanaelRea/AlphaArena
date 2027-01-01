use super::prelude::*;

/// SculptingStrike (Common, 1 energy, Attack). Deal 9 damage, then apply
/// Ethereal to a chosen non-Ethereal card in hand. Upgrade: +3 damage (→12).
pub(crate) fn play_sculpting_strike(
    state: &mut CombatState,
    target: Option<CreatureUid>,
) -> EffectResult {
    let t = target.expect("SculptingStrike: Enemy-targeted");
    let _ = deal_damage_player_to_enemy(state, t, current_damage(state));

    if sts2_core::combat_loop::combat_is_ending(state) {
        return EffectResult::Resolved;
    }

    let candidates: Vec<sts2_core::CardUid> = state
        .player
        .hand
        .iter()
        .copied()
        .filter(|uid| {
            let idx = uid.0.get() as usize - 1;
            state
                .cards
                .get(idx)
                // A card made Ethereal for this combat (Ghost Seed) is not offered either.
                .is_some_and(|c| {
                    !card_effects::card_ethereal_inst(c)
                        && c.combat_var(sts2_core::cards::VarKey::EtherealThisCombat) == 0
                })
        })
        .collect();
    match candidates.as_slice() {
        [] => {}
        &[uid] => {
            let idx = uid.0.get() as usize - 1;
            if let Some(card) = state.cards.get_mut(idx) {
                card_effects::apply_ethereal_keyword(card);
            }
        }
        _ => {
            let options: Vec<sts2_core::ChoiceOption> = candidates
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
                sts2_core::ChoiceKind::ApplyEtherealInHand,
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
        id: CardId::SculptingStrike,
        name: "SCULPTING_STRIKE",
        cost: 1,
        card_type: CardType::Attack,
        target_type: TargetType::Enemy,
        rarity: CardRarity::Common,
        base_damage: 9,
        base_block: 0,
        keywords: CardKeywords::NONE,
        ..CardSpec::base()
    }
}

#[allow(clippy::unnecessary_wraps, dead_code)]
pub(crate) fn upgrade() -> Option<CardUpgradeDelta> {
    Some(CardUpgradeDelta {
        cost: None,
        base_damage: Some(12),
        base_block: None,
        keywords: None,
    })
}
