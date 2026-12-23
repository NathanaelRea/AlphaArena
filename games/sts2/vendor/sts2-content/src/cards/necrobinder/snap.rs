use super::prelude::*;
use sts2_core::cards::KeywordOverride;

pub(crate) fn play_snap(state: &mut CombatState, target: Option<CreatureUid>) -> EffectResult {
    let t = target.expect("Snap: Enemy-targeted");

    let osty_alive = state
        .player
        .pet_uid
        .and_then(|uid| state.creatures.iter().find(|c| c.id == uid.0))
        .is_some_and(|c| c.current_hp > 0);
    if osty_alive {
        let dmg = if current_card_upgraded(state) { 10 } else { 7 };
        let _ = deal_damage_from_osty_to_enemy(state, t, dmg);
    }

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
                .is_some_and(|c| !card_effects::card_retain_inst(c))
        })
        .collect();
    match candidates.as_slice() {
        [] => {}
        &[uid] => {
            let idx = uid.0.get() as usize - 1;
            if let Some(card) = state.cards.get_mut(idx) {
                card_effects::apply_retain_keyword(card);
            }
        }
        // 2+ candidates: open a single-pick choice in hand order.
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
                sts2_core::ChoiceKind::ApplyRetainInHand,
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
        id: CardId::Snap,
        name: "SNAP",
        cost: 1,
        card_type: CardType::Attack,
        target_type: TargetType::Enemy,
        rarity: CardRarity::Common,
        base_damage: 7,
        base_block: 0,
        keywords: CardKeywords::NONE,
        ..CardSpec::base()
    }
}

#[allow(clippy::unnecessary_wraps, dead_code)]
pub(crate) fn upgrade() -> Option<CardUpgradeDelta> {
    Some(CardUpgradeDelta {
        cost: None,
        base_damage: Some(10),
        base_block: None,
        keywords: None,
    })
}
