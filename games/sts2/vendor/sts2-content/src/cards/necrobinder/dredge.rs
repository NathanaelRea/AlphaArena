use super::prelude::*;

pub(crate) fn play_dredge(state: &mut CombatState, _target: Option<CreatureUid>) -> EffectResult {
    let cards_var: usize = 3;
    let hand_space = sts2_core::cards::HAND_LIMIT.saturating_sub(state.player.hand.len());
    let num = cards_var.min(hand_space);

    if num == 0 {
        return EffectResult::Resolved;
    }

    if state.player.discard.len() <= num {
        while !state.player.discard.is_empty() {
            let uid = state.player.discard[0];
            card_effects::move_card_to_pile(state, uid, PileKind::Hand, false);
        }
    } else {
        let options: Vec<sts2_core::ChoiceOption> = state
            .player
            .discard
            .iter()
            .filter_map(|&uid| {
                let card = state.cards.iter().find(|c| c.uid == uid)?;
                Some(sts2_core::ChoiceOption {
                    card_id: card.card_id,
                    upgraded: card.upgraded,
                    card_uid: Some(uid),
                    source_pile: Some(sts2_core::cards::PileKind::Discard),
                })
            })
            .collect();
        let n = num as u8;
        state.request_card_choice(
            sts2_core::ChoiceKind::AddFromDiscardToHand,
            options,
            n,
            n,
            false,
        );
    }
    EffectResult::Resolved
}

#[must_use]
pub(crate) const fn spec() -> CardSpec {
    CardSpec {
        id: CardId::Dredge,
        name: "DREDGE",
        cost: 1,
        card_type: CardType::Skill,
        target_type: TargetType::Self_,
        rarity: CardRarity::Uncommon,
        base_damage: 0,
        base_block: 0,
        keywords: CardKeywords::EXHAUST, // CanonicalKeywords { Exhaust }
        ..CardSpec::base()
    }
}

#[allow(clippy::unnecessary_wraps, dead_code)]
pub(crate) fn upgrade() -> Option<CardUpgradeDelta> {
    None
}
