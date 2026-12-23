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
    for uid in picks {
        if sts2_core::combat_loop::combat_is_ending(state) || state.player.current_hp <= 0 {
            break;
        }
        let _ = sts2_core::combat_loop::auto_play_specific_card_from_discard(state, uid, false);
    }
    EffectResult::Resolved
}
