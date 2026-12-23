//! LizardTail — one-shot death-prevention revive.
use super::prelude::*;

pub(crate) fn on_should_die_late_lizard_tail(state: &mut CombatState) -> EffectResult {
    let Some(relic_idx) = state
        .relics
        .iter()
        .position(|r| !r.is_melted && r.kind == crate::RelicKind::LizardTail && r.counter == 0)
    else {
        return EffectResult::NotImplemented;
    };
    let Some(uid) = state.player.creature_uid else {
        return EffectResult::NotImplemented;
    };
    let Some(creature_idx) = state.creatures.iter().position(|c| c.id == uid.0) else {
        return EffectResult::NotImplemented;
    };
    state.relics[relic_idx].counter = 1;
    let max_hp = state.creatures[creature_idx].max_hp;
    // `max(1, MaxHp * 50/100)` healed from the 0-HP death floor ==
    // `max(1, floor(MaxHp / 2))`, capped at MaxHp (MaxHp=1 edge).
    let revive = (max_hp.saturating_mul(50) / 100).max(1).min(max_hp);
    state.creatures[creature_idx].current_hp = revive;
    state.player.current_hp = revive;
    if player_owns_relic(state, crate::RelicKind::RedSkull) {
        red_skull_check_hp(state);
    }
    EffectResult::Resolved
}

pub(crate) fn install() {
    register_owned_should_die_late(
        RelicId::LizardTail,
        crate::RelicKind::LizardTail,
        on_should_die_late_lizard_tail as ShouldDieLateFn,
    );
}
