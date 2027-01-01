use super::prelude::*;

pub(crate) fn after_osty_attack(state: &mut CombatState) {
    if player_owns_relic(state, crate::RelicKind::BoneFlute) {
        gain_block_player_unpowered(state, 2);
    }
}
