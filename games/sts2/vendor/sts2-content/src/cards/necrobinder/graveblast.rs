use super::prelude::*;

pub(crate) fn play_graveblast(
    state: &mut CombatState,
    target: Option<CreatureUid>,
) -> EffectResult {
    let t = target.expect("Graveblast: Enemy-targeted");
    let _ = deal_damage_player_to_enemy(state, t, current_damage(state));
    if sts2_core::combat_loop::combat_is_ending(state) {
        return EffectResult::Resolved;
    }
    match state.player.discard.as_slice() {
        [] => {}
        &[uid] => {
            card_effects::move_card_to_pile(state, uid, PileKind::Hand, false);
        }
        // 2+ cards: open a single-pick choice in discard-pile order.
        _ => {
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
            state.request_card_choice(
                sts2_core::ChoiceKind::AddFromDiscardToHand,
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
        id: CardId::Graveblast,
        name: "GRAVEBLAST",
        cost: 1,
        card_type: CardType::Attack,
        target_type: TargetType::Enemy,
        rarity: CardRarity::Common,
        base_damage: 4,
        base_block: 0,
        keywords: CardKeywords::EXHAUST, // CanonicalKeywords { Exhaust }
        ..CardSpec::base()
    }
}

#[allow(clippy::unnecessary_wraps, dead_code)]
pub(crate) fn upgrade() -> Option<CardUpgradeDelta> {
    None
}
