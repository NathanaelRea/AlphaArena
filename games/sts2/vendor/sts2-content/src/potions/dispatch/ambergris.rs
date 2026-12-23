use super::prelude::*;

pub(crate) fn drink_ambergris(state: &mut CombatState, _target: Option<u8>) -> EffectResult {
    let Some(uid) = state.player.creature_uid else {
        return EffectResult::Resolved;
    };
    let max_hp = state
        .creatures
        .iter()
        .find(|c| c.id == uid.0)
        .map_or(0, |c| c.max_hp);
    let amount = max_hp.saturating_mul(AMBERGRIS_HEAL_PERCENT) / 100;
    if amount > 0 {
        state.creature_heal(uid, amount);
    }
    if !state.is_over {
        sts2_core::card_effects::apply_power_to_creature(state, uid, PowerKind::Ambergris, 1);
    }
    EffectResult::Resolved
}

const AMBERGRIS_HEAL_PERCENT: i32 = 50;
