// Doc comments use upper-snake-case DSL state names (e.g. `FAB_BRANCH`,
// `DRAMATIC_OPEN`) that clippy flags as missing-backticks identifiers.
// They are state-id strings, not Rust paths.
#![allow(clippy::doc_markdown)]

use std::collections::BTreeMap;

use smallvec::smallvec;
use sts2_core::monster_ai::{
    ConditionFn, ConditionalBranch, ConditionalBranchState, MonsterAi, MonsterState,
    MoveRepeatType, MoveState, RandomBranchState,
};
use sts2_core::monsters::Intent;
use sts2_core::powers::PowerKind;
use sts2_core::{CombatState, CreatureUid};

use super::dsl::{always_true, br, cb, mv, mv_eff, noop_effect, proto_ai, proto_ais, ProtoAis};
use super::{apply_power_to_player_via_legacy_surface, apply_signed_power_to_player};

fn noisebot_noise_effect(state: &mut CombatState, _owner: CreatureUid) {
    use sts2_core::card_effects::PileKind;
    let _ = crate::cards::status::spawn_dazed(state, PileKind::Discard);
    let _ = crate::cards::status::spawn_dazed_into_draw_random(state);
}

fn guardbot_guard_effect(state: &mut CombatState, _owner: CreatureUid) {
    let fabricator_uids: smallvec::SmallVec<[CreatureUid; 2]> = state
        .creatures
        .iter()
        .filter(|c| c.species == Some(sts2_core::MonsterKind::Fabricator) && c.current_hp > 0)
        .filter_map(|c| CreatureUid::new(c.id.get()))
        .collect();
    for uid in fabricator_uids {
        sts2_core::hooks::apply_effects(
            state,
            &[sts2_core::hooks::Effect::GainBlockCreature {
                target: sts2_core::hooks::CreatureRef::Enemy(uid),
                amount: 15,
            }],
        );
    }
}

fn mecha_knight_flamethrower_effect(state: &mut CombatState, _owner: CreatureUid) {
    use sts2_core::card_effects::PileKind;
    for _ in 0..4 {
        let _ = crate::cards::status::spawn_burn(state, PileKind::Hand);
    }
}


fn devoted_sculptor_forbidden_incantation_effect(state: &mut CombatState, owner: CreatureUid) {
    sts2_core::card_effects::apply_power_to_creature(state, owner, PowerKind::Ritual, 9);
}

fn axebot_boot_up_strength(state: &CombatState, owner: CreatureUid) -> i32 {
    use sts2_core::ascension::{get_value_if_ascension, AscensionLevel::DeadlyEnemies};
    let str_gain = get_value_if_ascension(state.ascension, DeadlyEnemies, 4, 3);
    let stock_amount: i32 = state
        .creatures
        .iter()
        .find(|c| c.id == owner.0)
        .and_then(|c| {
            c.powers.iter().find_map(|puid| {
                state
                    .powers
                    .iter()
                    .find(|p| p.id == puid.0 && p.kind == PowerKind::Stock)
                    .map(|p| p.amount)
            })
        })
        .unwrap_or(0);
    str_gain * (2 - stock_amount)
}

/// BOOT_UP's Strength grant; the amount is [`axebot_boot_up_strength`].
fn axebot_boot_up_effect(state: &mut CombatState, owner: CreatureUid) {
    let amount = axebot_boot_up_strength(state, owner);
    if amount != 0 {
        sts2_core::card_effects::apply_power_to_creature(state, owner, PowerKind::Strength, amount);
    }
}

pub(crate) fn axebot_stock_after_death(state: &mut CombatState, owner: CreatureUid) {
    // Read the dying bot's Stock amount.
    let dead_stock: i32 = state
        .creatures
        .iter()
        .find(|c| c.id == owner.0)
        .and_then(|c| {
            c.powers.iter().find_map(|puid| {
                state
                    .powers
                    .iter()
                    .find(|p| p.id == puid.0 && p.kind == PowerKind::Stock)
                    .map(|p| p.amount)
            })
        })
        .unwrap_or(0);
    if dead_stock <= 0 {
        return;
    }
    let new_stock = dead_stock - 1;

    let dead_index = state
        .enemy_uids
        .iter()
        .position(|u| u.0 == owner.0)
        .unwrap_or(state.enemy_uids.len());
    let taken: std::collections::HashSet<i32> = state
        .enemy_uids
        .iter()
        .filter_map(|u| state.creatures.iter().find(|c| c.id == u.0))
        .filter(|c| c.current_hp > 0 || c.id == owner.0)
        .map(|c| c.max_hp)
        .collect();
    let v0111 = state.game_version >= sts2_core::GameVersion::V0_111_0;
    let new_uid = if v0111 {
        let hp_bonus = (2 - new_stock) * 10;
        state.spawn_enemy_at_index_with_taken_hp_bonus(
            sts2_core::MonsterKind::Axebot,
            dead_index,
            &taken,
            hp_bonus,
        )
    } else {
        state.spawn_enemy_at_index_with_taken(sts2_core::MonsterKind::Axebot, dead_index, &taken)
    };
    let ai = crate::monster_dispatch::build_spawned_ai(
        state,
        sts2_core::MonsterKind::Axebot,
        crate::monster_dispatch::MonsterSpawnArgs::Axebot {
            start_with_boot_up: true,
        },
    );
    let initial_intent = if state.side == sts2_core::Side::Player {
        ai.current_move().intents.first().copied()
    } else {
        None
    };
    state.set_creature_ai(new_uid, ai);
    if let Some(c) = state.creatures.iter_mut().find(|c| c.id == new_uid.0) {
        c.intent = initial_intent;
    }

    let stock_pid: Option<std::num::NonZeroU32> = state
        .creatures
        .iter()
        .find(|c| c.id == new_uid.0)
        .and_then(|c| {
            c.powers.iter().find_map(|puid| {
                state
                    .powers
                    .iter()
                    .find(|p| p.id == puid.0 && p.kind == PowerKind::Stock)
                    .map(|p| p.id)
            })
        });
    if let Some(pid) = stock_pid {
        if new_stock > 0 {
            if let Some(p) = state.powers.get_mut_by_id(pid) {
                p.amount = new_stock;
            }
        } else {
            // Remove the power record and its uid from the creature.
            state.powers.retain(|p| p.id != pid);
            if let Some(c) = state.creatures.iter_mut().find(|c| c.id == new_uid.0) {
                c.powers.retain(|puid| puid.0 != pid);
            }
        }
    }
    // BOOT_UP grants `BootUpStrGain * (2 - StockAmount)`, which only the
    // stock just set decides, so telegraph that instead of the factory 0.
    let boot_up = axebot_boot_up_strength(state, new_uid);
    crate::monsters::act2_hive::set_buff_intent_amount(
        state,
        new_uid,
        "BOOT_UP",
        PowerKind::Strength,
        boot_up,
    );
}

fn turret_operator_reload_effect(state: &mut CombatState, owner: CreatureUid) {
    sts2_core::card_effects::apply_power_to_creature(state, owner, PowerKind::Strength, 1);
}

fn spectral_knight_hex_effect(state: &mut CombatState, owner: CreatureUid) {
    apply_power_to_player_via_legacy_surface(state, PowerKind::Hex, 2);
    if let Some(p) = state
        .powers
        .iter_mut()
        .filter(|p| p.kind == PowerKind::Hex)
        .last()
    {
        p.applier = Some(owner);
    }
}

fn axebot_hammer_uppercut_effect(state: &mut CombatState, _owner: CreatureUid) {
    apply_power_to_player_via_legacy_surface(state, PowerKind::Weak, 2);
    apply_power_to_player_via_legacy_surface(state, PowerKind::Frail, 2);
}

fn frog_knight_for_the_queen_effect(state: &mut CombatState, owner: CreatureUid) {
    sts2_core::card_effects::apply_power_to_creature(state, owner, PowerKind::Strength, 5);
}

fn frog_knight_tongue_lash_effect(state: &mut CombatState, _owner: CreatureUid) {
    apply_power_to_player_via_legacy_surface(state, PowerKind::Frail, 2);
}

fn globe_head_shocking_slap_effect(state: &mut CombatState, _owner: CreatureUid) {
    apply_power_to_player_via_legacy_surface(state, PowerKind::Frail, 2);
}

fn globe_head_galvanic_burst_effect(state: &mut CombatState, owner: CreatureUid) {
    sts2_core::card_effects::apply_power_to_creature(state, owner, PowerKind::Strength, 2);
}

fn slimed_berserker_leeching_hug_effect(state: &mut CombatState, owner: CreatureUid) {
    apply_power_to_player_via_legacy_surface(state, PowerKind::Weak, 3);
    sts2_core::card_effects::apply_power_to_creature(state, owner, PowerKind::Strength, 3);
}

fn slimed_berserker_vomit_ichor_effect(state: &mut CombatState, _owner: CreatureUid) {
    use sts2_core::card_effects::PileKind;
    for _ in 0..10 {
        let _ = crate::cards::status::spawn_slimed(state, PileKind::Discard);
    }
}

fn stabbot_stab_effect(state: &mut CombatState, _owner: CreatureUid) {
    apply_power_to_player_via_legacy_surface(state, PowerKind::Frail, 1);
}

fn knight_war_chant_effect(state: &mut CombatState, owner: CreatureUid) {
    sts2_core::card_effects::apply_power_to_creature(state, owner, PowerKind::Strength, 3);
}

fn living_shield_smash_effect(state: &mut CombatState, owner: CreatureUid) {
    sts2_core::card_effects::apply_power_to_creature(state, owner, PowerKind::Strength, 3);
}

fn mecha_knight_windup_effect(state: &mut CombatState, owner: CreatureUid) {
    sts2_core::card_effects::apply_power_to_creature(state, owner, PowerKind::Strength, 5);
}

fn owl_magistrate_verdict_effect(state: &mut CombatState, owner: CreatureUid) {
    apply_power_to_player_via_legacy_surface(state, PowerKind::Vulnerable, 4);
    remove_power_from_creature(state, owner, PowerKind::Soar);
}

fn owl_magistrate_judicial_flight_effect(state: &mut CombatState, owner: CreatureUid) {
    sts2_core::card_effects::apply_power_to_creature(state, owner, PowerKind::Soar, 1);
}

fn remove_power_from_creature(state: &mut CombatState, creature: CreatureUid, kind: PowerKind) {
    let remove_ids: Vec<std::num::NonZeroU32> = state
        .creatures
        .iter()
        .find(|c| c.id == creature.0)
        .map(|c| {
            c.powers
                .iter()
                .filter(|pu| state.powers.iter().any(|p| p.id == pu.0 && p.kind == kind))
                .map(|pu| pu.0)
                .collect()
        })
        .unwrap_or_default();
    for id in remove_ids {
        state.powers.retain(|p| p.id != id);
        if let Some(c) = state.creatures.iter_mut().find(|c| c.id == creature.0) {
            c.powers.retain(|pu| pu.0 != id);
        }
    }
}

fn aeonglass_bump_existing_withers(state: &mut CombatState) {
    use sts2_core::cards::{CardId, VarKey};
    let wither_uids: smallvec::SmallVec<[usize; 8]> = state
        .cards
        .iter()
        .enumerate()
        .filter(|(_, c)| c.card_id == CardId::Wither)
        .map(|(i, _)| i)
        .collect();
    for i in wither_uids {
        if let Some(card) = state.cards.get_mut(i) {
            let next = card.combat_var(VarKey::WitherFakeUpgradeLevel) + 1;
            card.set_combat_var(VarKey::WitherFakeUpgradeLevel, next);
        }
    }
}

fn aeonglass_ebb_effect(state: &mut CombatState, owner: CreatureUid) {
    sts2_core::hooks::apply_effects(
        state,
        &[sts2_core::hooks::Effect::GainBlockCreature {
            target: sts2_core::hooks::CreatureRef::Enemy(owner),
            amount: 33,
        }],
    );
}

fn aeonglass_increasing_intensity_effect(state: &mut CombatState, owner: CreatureUid) {
    use sts2_core::ascension::{get_value_if_ascension, AscensionLevel::DeadlyEnemies};
    use sts2_core::card_effects::PileKind;

    let base_strength = crate::ascension_scaling::scaled_buff(
        state.ascension,
        state.game_version,
        sts2_core::MonsterKind::Aeonglass,
        "INCREASING_INTENSITY_MOVE",
        PowerKind::Strength,
        3,
    );
    let wither_amount = get_value_if_ascension(state.ascension, DeadlyEnemies, 2, 1);

    aeonglass_bump_existing_withers(state);
    // Increase intensity before generating Withers so they enter at the new level.
    let ai = state
        .creatures
        .iter_mut()
        .find(|c| c.id == owner.0)
        .and_then(|c| c.ai.as_mut());
    let count_before = ai.as_deref().map_or(0, MonsterAi::counter);
    let count_after = count_before + 1;
    if let Some(ai) = ai {
        ai.set_counter(count_after);
    }
    for _ in 0..wither_amount {
        crate::cards::status::spawn_wither(state, PileKind::Discard);
    }
    sts2_core::card_effects::apply_power_to_creature(
        state,
        owner,
        PowerKind::Strength,
        base_strength + count_before,
    );
    // The next use grants one more (`AdditionalStrength` is the upgrade
    // count), so re-telegraph it.
    crate::monsters::act2_hive::set_buff_intent_amount(
        state,
        owner,
        "INCREASING_INTENSITY_MOVE",
        PowerKind::Strength,
        base_strength + count_after,
    );
}

fn soul_nexus_drain_life_effect(state: &mut CombatState, _owner: CreatureUid) {
    apply_power_to_player_via_legacy_surface(state, PowerKind::Vulnerable, 2);
    apply_power_to_player_via_legacy_surface(state, PowerKind::Weak, 2);
}

/// FrogKnight CHARGE_CHECK predicate (bead `sts2-rs-k27e`). Mirrors
/// Python `act3.py:294`:
/// `not _state["beetle_charged"] and creature.current_hp < creature.max_hp // 2`.
/// Counter == 0 ↔ `beetle_charged == False`; the BEETLE_CHARGE effect
/// flips it to 1 so the predicate fires at most once per combat.
fn frog_knight_should_charge(
    combat: &CombatState,
    owner: sts2_core::CreatureUid,
    counter: i32,
) -> bool {
    if counter != 0 {
        return false;
    }
    let Some(creature) = combat.creatures.iter().find(|c| c.id == owner.0) else {
        return false;
    };
    creature.current_hp < creature.max_hp / 2
}

/// BEETLE_CHARGE effect (bead `sts2-rs-k27e`). Sets the FrogKnight's
/// AI counter to 1 — Rust analogue of Python's
/// `_state["beetle_charged"] = True` at `act3.py:289`. Damage delivery
/// is handled by the `Intent::Attack { damage: 35 }` slot upstream;
/// this effect only flips the once-per-combat gate.
fn frog_knight_beetle_charge_effect(state: &mut CombatState, owner: sts2_core::CreatureUid) {
    if let Some(creature) = state.creatures.iter_mut().find(|c| c.id == owner.0) {
        if let Some(ai) = creature.ai.as_mut() {
            ai.set_counter(1);
        }
    }
}

// ────────────────────────────────────────────────────────────────────────────
// Weak encounters
// ────────────────────────────────────────────────────────────────────────────

/// `DevotedSculptor` — FORBIDDEN_INCANTATION → SAVAGE (self-loop).
pub fn create_devoted_sculptor_ai() -> MonsterAi {
    let mut s = BTreeMap::new();
    s.insert(
        "FORBIDDEN_INCANTATION",
        MonsterState::Move(MoveState {
            id: "FORBIDDEN_INCANTATION",
            effect: devoted_sculptor_forbidden_incantation_effect,
            intents: smallvec![Intent::Buff {
                kind: PowerKind::Ritual,
                amount: 9
            }],
            follow_up: Some("SAVAGE"),
            must_perform_once: false,
        }),
    );
    s.insert(
        "SAVAGE",
        mv("SAVAGE", smallvec![Intent::Attack { damage: 12 }], "SAVAGE"),
    );
    MonsterAi::new(s, "FORBIDDEN_INCANTATION")
}

fn scroll_of_biting_more_teeth_effect(state: &mut CombatState, owner: CreatureUid) {
    sts2_core::card_effects::apply_power_to_creature(state, owner, PowerKind::Strength, 2);
}

pub fn create_scroll_of_biting_ai(starter_idx: u8) -> MonsterAi {
    let mut s = BTreeMap::new();
    s.insert(
        "CHOMP",
        mv(
            "CHOMP",
            smallvec![Intent::Attack { damage: 14 }],
            "MORE_TEETH",
        ),
    );
    s.insert(
        "CHEW",
        mv(
            "CHEW",
            smallvec![Intent::MultiAttack { damage: 5, hits: 2 }],
            "rand",
        ),
    );
    s.insert(
        "MORE_TEETH",
        MonsterState::Move(MoveState {
            id: "MORE_TEETH",
            effect: scroll_of_biting_more_teeth_effect,
            intents: smallvec![Intent::Buff {
                kind: PowerKind::Strength,
                amount: 2,
            }],
            follow_up: Some("CHEW"),
            must_perform_once: false,
        }),
    );
    s.insert(
        "rand",
        MonsterState::RandomBranch(RandomBranchState {
            id: "rand",
            branches: smallvec![
                br("CHOMP", MoveRepeatType::CannotRepeat, 0, 1.0),
                br("CHEW", MoveRepeatType::CanRepeatXTimes, 2, 1.0),
            ],
        }),
    );
    let initial = match starter_idx % 3 {
        0 => "CHOMP",
        1 => "CHEW",
        _ => "MORE_TEETH",
    };
    MonsterAi::new(s, initial)
}

pub fn create_turret_operator_ai() -> MonsterAi {
    let mut s = BTreeMap::new();
    s.insert(
        "UNLOAD_MOVE_1",
        mv(
            "UNLOAD_MOVE_1",
            smallvec![Intent::MultiAttack { damage: 3, hits: 5 }],
            "UNLOAD_MOVE_2",
        ),
    );
    s.insert(
        "UNLOAD_MOVE_2",
        mv(
            "UNLOAD_MOVE_2",
            smallvec![Intent::MultiAttack { damage: 3, hits: 5 }],
            "RELOAD_MOVE",
        ),
    );
    s.insert(
        "RELOAD_MOVE",
        mv_eff(
            "RELOAD_MOVE",
            smallvec![Intent::Buff {
                kind: PowerKind::Strength,
                amount: 1
            }],
            "UNLOAD_MOVE_1",
            turret_operator_reload_effect,
        ),
    );
    MonsterAi::new(s, "UNLOAD_MOVE_1")
}

// ────────────────────────────────────────────────────────────────────────────
// Normal encounters
// ────────────────────────────────────────────────────────────────────────────

pub fn create_axebot_ai(start_with_boot_up: bool) -> MonsterAi {
    thread_local! {
        static PROTO: ProtoAis<2> = const { proto_ais() };
    }
    proto_ai(&PROTO, usize::from(start_with_boot_up), || {
        build_axebot_ai(start_with_boot_up)
    })
}

pub(crate) fn build_axebot_ai(start_with_boot_up: bool) -> MonsterAi {
    let mut s = BTreeMap::new();
    s.insert(
        "BOOT_UP",
        MonsterState::Move(MoveState {
            id: "BOOT_UP",
            effect: axebot_boot_up_effect,
            intents: smallvec![
                Intent::Defend { block: 10 },
                Intent::Buff {
                    kind: PowerKind::Strength,
                    amount: 0
                }
            ],
            follow_up: Some("HAMMER_UPPERCUT"),
            must_perform_once: false,
        }),
    );
    s.insert(
        "ONE_TWO",
        mv(
            "ONE_TWO",
            smallvec![Intent::MultiAttack { damage: 9, hits: 2 }],
            "HAMMER_UPPERCUT",
        ),
    );
    s.insert(
        "HAMMER_UPPERCUT",
        MonsterState::Move(MoveState {
            id: "HAMMER_UPPERCUT",
            effect: axebot_hammer_uppercut_effect,
            intents: smallvec![
                Intent::Attack { damage: 12 },
                Intent::Debuff {
                    kind: PowerKind::Weak,
                    amount: 2
                }
            ],
            follow_up: Some("ONE_TWO"),
            must_perform_once: false,
        }),
    );
    let initial = if start_with_boot_up {
        "BOOT_UP"
    } else {
        "HAMMER_UPPERCUT"
    };
    MonsterAi::new(s, initial)
}

/// `Zapbot` — ZAP self-loop. Fabricator-spawned ally.
pub fn create_zapbot_ai() -> MonsterAi {
    let mut s = BTreeMap::new();
    s.insert(
        "ZAP",
        mv("ZAP", smallvec![Intent::Attack { damage: 14 }], "ZAP"),
    );
    MonsterAi::new(s, "ZAP")
}

pub fn create_stabbot_ai() -> MonsterAi {
    let mut s = BTreeMap::new();
    s.insert(
        "STAB",
        MonsterState::Move(MoveState {
            id: "STAB",
            effect: stabbot_stab_effect,
            intents: smallvec![
                Intent::Attack { damage: 11 },
                Intent::Debuff {
                    kind: PowerKind::Frail,
                    amount: 1,
                },
            ],
            follow_up: Some("STAB"),
            must_perform_once: false,
        }),
    );
    MonsterAi::new(s, "STAB")
}

pub fn create_guardbot_ai() -> MonsterAi {
    let mut s = BTreeMap::new();
    s.insert(
        "GUARD",
        mv_eff(
            "GUARD",
            smallvec![Intent::Defend { block: 0 }],
            "GUARD",
            guardbot_guard_effect,
        ),
    );
    MonsterAi::new(s, "GUARD")
}

/// `Noisebot` — NOISE (status-card) self-loop. Fabricator-spawned ally.
pub fn create_noisebot_ai() -> MonsterAi {
    let mut s = BTreeMap::new();
    s.insert(
        "NOISE",
        mv_eff(
            "NOISE",
            smallvec![Intent::StatusCard],
            "NOISE",
            noisebot_noise_effect,
        ),
    );
    MonsterAi::new(s, "NOISE")
}

const FABRICATOR_AGGRO: [sts2_core::MonsterKind; 2] = [
    sts2_core::MonsterKind::Zapbot,
    sts2_core::MonsterKind::Stabbot,
];

const FABRICATOR_DEFENSE: [sts2_core::MonsterKind; 2] = [
    sts2_core::MonsterKind::Guardbot,
    sts2_core::MonsterKind::Noisebot,
];

/// Encode a Fabricator bot kind as a small non-zero int for storage in the
/// Fabricator's `MonsterAi.counter` (the per-instance `_lastSpawned` slot);
/// 0 means "nothing spawned yet". Only the four bot kinds are mapped.
///
/// `pub` because wire reconstruction (`sts2-py::state_dict`) re-infers
/// `_lastSpawned` from the roster (the wire does not carry it) and must
/// write the SAME encoding this module's `fabricator_spawn_bot` reads.
pub fn fabricator_bot_code(kind: sts2_core::MonsterKind) -> i32 {
    use sts2_core::MonsterKind::{Guardbot, Noisebot, Stabbot, Zapbot};
    match kind {
        Zapbot => 1,
        Stabbot => 2,
        Guardbot => 3,
        Noisebot => 4,
        _ => 0,
    }
}

fn fabricator_spawn_bot(
    state: &mut CombatState,
    owner: CreatureUid,
    pool: &[sts2_core::MonsterKind],
) {
    let last_code = state
        .creatures
        .iter()
        .find(|c| c.id == owner.0)
        .and_then(|c| c.ai.as_ref().map(sts2_core::monster_ai::MonsterAi::counter))
        .unwrap_or(0);
    // Candidates = pool minus the last-spawned bot. Falls back to the full
    // pool if exclusion would empty it (cannot happen for the 2-elem pools).
    let candidates: smallvec::SmallVec<[sts2_core::MonsterKind; 4]> = pool
        .iter()
        .copied()
        .filter(|&k| fabricator_bot_code(k) != last_code)
        .collect();
    let candidates: &[sts2_core::MonsterKind] = if candidates.is_empty() {
        pool
    } else {
        &candidates
    };
    let idx = state
        .run_rng
        .monster_ai
        .next_int_exclusive(0, candidates.len() as i32) as usize;
    let kind = candidates[idx];
    const FAB_SLOT_COUNT: u8 = 5;
    const LAST_BOT_SLOT: u8 = 4;
    let slot = state
        .first_free_enemy_slot(FAB_SLOT_COUNT)
        .unwrap_or(LAST_BOT_SLOT);
    // Scaled like an encounter member at A9+ (GH #847); the dispatcher's bot
    // arms are this file's per-thread `create_bot_ai` prototypes.
    let ai = crate::monster_dispatch::build_spawned_ai(
        state,
        kind,
        crate::monster_dispatch::MonsterSpawnArgs::None,
    );
    let uid = state.spawn_enemy_in_slot(kind, slot, ai);
    sts2_core::card_effects::apply_power_to_creature(state, uid, PowerKind::Minion, 1);
    // Record _lastSpawned on the Fabricator's own AI.
    if let Some(idx) = state.creatures.iter().position(|c| c.id == owner.0) {
        if let Some(ai) = state.creatures[idx].ai.as_mut() {
            ai.set_counter(fabricator_bot_code(kind));
        }
    }
}

/// Resolve a bot kind to its moveset ctor — the summon-site AI
/// attachment (`sts2-rs-cuocf` contract: AI attachment is the spawn
/// caller's responsibility). Bead `sts2-rs-z4jsg`.
///
/// The Fabricator summons inside the search, so each bot is a clone of a
/// per-thread prototype ([`proto_ai`]).
pub(crate) fn create_bot_ai(kind: sts2_core::MonsterKind) -> MonsterAi {
    use sts2_core::MonsterKind::{Guardbot, Noisebot, Stabbot};
    thread_local! {
        static PROTO: ProtoAis<4> = const { proto_ais() };
    }
    let (variant, build): (usize, fn() -> MonsterAi) = match kind {
        Stabbot => (0, create_stabbot_ai),
        Guardbot => (1, create_guardbot_ai),
        Noisebot => (2, create_noisebot_ai),
        _ => (3, create_zapbot_ai),
    };
    proto_ai(&PROTO, variant, build)
}

fn fabricator_fabricate_effect(state: &mut CombatState, owner: CreatureUid) {
    fabricator_spawn_bot(state, owner, &FABRICATOR_DEFENSE);
    fabricator_spawn_bot(state, owner, &FABRICATOR_AGGRO);
}

fn fabricator_fabricating_strike_effect(state: &mut CombatState, owner: CreatureUid) {
    fabricator_spawn_bot(state, owner, &FABRICATOR_AGGRO);
}

fn fabricator_can_fabricate(combat: &CombatState) -> bool {
    let alive_side = combat
        .enemy_uids
        .iter()
        .filter(|uid| {
            combat
                .creatures
                .iter()
                .any(|c| c.id == uid.0 && c.current_hp > 0)
        })
        .count();
    alive_side < 4
}

pub fn create_fabricator_ai() -> MonsterAi {
    let mut s = BTreeMap::new();
    s.insert(
        "FAB_BRANCH",
        MonsterState::ConditionalBranch(ConditionalBranchState {
            id: "FAB_BRANCH",
            branches: smallvec![
                cb(fabricator_can_fabricate, "FAB_RAND"),
                cb(always_true, "DISINTEGRATE"),
            ],
        }),
    );
    s.insert(
        "FAB_RAND",
        MonsterState::RandomBranch(RandomBranchState {
            id: "FAB_RAND",
            branches: smallvec![
                br("FABRICATE", MoveRepeatType::CanRepeatForever, 0, 1.0),
                br(
                    "FABRICATING_STRIKE",
                    MoveRepeatType::CanRepeatForever,
                    0,
                    1.0
                ),
            ],
        }),
    );
    s.insert(
        "FABRICATE",
        mv_eff(
            "FABRICATE",
            smallvec![Intent::Summon],
            "FAB_BRANCH",
            fabricator_fabricate_effect,
        ),
    );
    s.insert(
        "FABRICATING_STRIKE",
        mv_eff(
            "FABRICATING_STRIKE",
            smallvec![Intent::Attack { damage: 18 }, Intent::Summon],
            "FAB_BRANCH",
            fabricator_fabricating_strike_effect,
        ),
    );
    s.insert(
        "DISINTEGRATE",
        mv(
            "DISINTEGRATE",
            smallvec![Intent::Attack { damage: 11 }],
            "FAB_BRANCH",
        ),
    );
    // FAB_BRANCH is itself the entry point; new_with_combat would be the
    // ideal ctor but new() resolves through ConditionalBranch using the
    // always-true branch, which yields FAB_RAND → first move.
    let combat = CombatState::default();
    MonsterAi::new_with_combat(s, "FAB_BRANCH", &combat)
}

pub fn create_frog_knight_ai() -> MonsterAi {
    let mut s = BTreeMap::new();
    s.insert(
        "TONGUE_LASH",
        MonsterState::Move(MoveState {
            id: "TONGUE_LASH",
            effect: frog_knight_tongue_lash_effect,
            intents: smallvec![
                Intent::Attack { damage: 13 },
                Intent::Debuff {
                    kind: PowerKind::Frail,
                    amount: 2
                }
            ],
            follow_up: Some("STRIKE_DOWN_EVIL"),
            must_perform_once: false,
        }),
    );
    s.insert(
        "STRIKE_DOWN_EVIL",
        mv(
            "STRIKE_DOWN_EVIL",
            smallvec![Intent::Attack { damage: 21 }],
            "FOR_THE_QUEEN",
        ),
    );
    s.insert(
        "FOR_THE_QUEEN",
        MonsterState::Move(MoveState {
            id: "FOR_THE_QUEEN",
            effect: frog_knight_for_the_queen_effect,
            intents: smallvec![Intent::Buff {
                kind: PowerKind::Strength,
                amount: 5
            }],
            follow_up: Some("CHARGE_CHECK"),
            must_perform_once: false,
        }),
    );
    s.insert(
        "CHARGE_CHECK",
        MonsterState::ConditionalBranch(ConditionalBranchState {
            id: "CHARGE_CHECK",
            branches: smallvec![
                ConditionalBranch {
                    condition: ConditionFn::CounterAware(frog_knight_should_charge),
                    state_id: "BEETLE_CHARGE",
                },
                cb(always_true, "TONGUE_LASH"),
            ],
        }),
    );
    s.insert(
        "BEETLE_CHARGE",
        MonsterState::Move(MoveState {
            id: "BEETLE_CHARGE",
            effect: frog_knight_beetle_charge_effect,
            intents: smallvec![Intent::Attack { damage: 35 }],
            follow_up: Some("TONGUE_LASH"),
            must_perform_once: false,
        }),
    );
    MonsterAi::new(s, "TONGUE_LASH")
}

/// `GlobeHead` — SHOCKING_SLAP → THUNDER_STRIKE → GALVANIC_BURST →
/// SHOCKING_SLAP.
pub fn create_globe_head_ai() -> MonsterAi {
    let mut s = BTreeMap::new();
    s.insert(
        "SHOCKING_SLAP",
        MonsterState::Move(MoveState {
            id: "SHOCKING_SLAP",
            effect: globe_head_shocking_slap_effect,
            intents: smallvec![
                Intent::Attack { damage: 13 },
                Intent::Debuff {
                    kind: PowerKind::Frail,
                    amount: 2
                }
            ],
            follow_up: Some("THUNDER_STRIKE"),
            must_perform_once: false,
        }),
    );
    s.insert(
        "THUNDER_STRIKE",
        mv(
            "THUNDER_STRIKE",
            smallvec![Intent::MultiAttack { damage: 6, hits: 3 }],
            "GALVANIC_BURST",
        ),
    );
    s.insert(
        "GALVANIC_BURST",
        MonsterState::Move(MoveState {
            id: "GALVANIC_BURST",
            effect: globe_head_galvanic_burst_effect,
            intents: smallvec![
                Intent::Attack { damage: 16 },
                Intent::Buff {
                    kind: PowerKind::Strength,
                    amount: 2
                }
            ],
            follow_up: Some("SHOCKING_SLAP"),
            must_perform_once: false,
        }),
    );
    MonsterAi::new(s, "SHOCKING_SLAP")
}

pub fn create_owl_magistrate_ai() -> MonsterAi {
    let mut s = BTreeMap::new();
    s.insert(
        "MAGISTRATE_SCRUTINY",
        mv(
            "MAGISTRATE_SCRUTINY",
            smallvec![Intent::Attack { damage: 16 }],
            "PECK_ASSAULT",
        ),
    );
    s.insert(
        "PECK_ASSAULT",
        mv(
            "PECK_ASSAULT",
            smallvec![Intent::MultiAttack { damage: 4, hits: 6 }],
            "JUDICIAL_FLIGHT",
        ),
    );
    s.insert(
        "JUDICIAL_FLIGHT",
        MonsterState::Move(MoveState {
            id: "JUDICIAL_FLIGHT",
            effect: owl_magistrate_judicial_flight_effect,
            intents: smallvec![Intent::Buff {
                kind: PowerKind::Soar,
                amount: 1
            }],
            follow_up: Some("VERDICT"),
            must_perform_once: false,
        }),
    );
    s.insert(
        "VERDICT",
        MonsterState::Move(MoveState {
            id: "VERDICT",
            effect: owl_magistrate_verdict_effect,
            intents: smallvec![
                Intent::Attack { damage: 33 },
                Intent::Debuff {
                    kind: PowerKind::Vulnerable,
                    amount: 4
                }
            ],
            follow_up: Some("MAGISTRATE_SCRUTINY"),
            must_perform_once: false,
        }),
    );
    MonsterAi::new(s, "MAGISTRATE_SCRUTINY")
}

pub fn create_slimed_berserker_ai() -> MonsterAi {
    let mut s = BTreeMap::new();
    s.insert(
        "VOMIT_ICHOR_MOVE",
        mv_eff(
            "VOMIT_ICHOR_MOVE",
            smallvec![Intent::StatusCard],
            "FURIOUS_PUMMELING_MOVE",
            slimed_berserker_vomit_ichor_effect,
        ),
    );
    s.insert(
        "FURIOUS_PUMMELING_MOVE",
        mv(
            "FURIOUS_PUMMELING_MOVE",
            smallvec![Intent::MultiAttack { damage: 4, hits: 4 }],
            "LEECHING_HUG_MOVE",
        ),
    );
    s.insert(
        "LEECHING_HUG_MOVE",
        MonsterState::Move(MoveState {
            id: "LEECHING_HUG_MOVE",
            effect: slimed_berserker_leeching_hug_effect,
            intents: smallvec![
                Intent::Debuff {
                    kind: PowerKind::Weak,
                    amount: 3,
                },
                Intent::Buff {
                    kind: PowerKind::Strength,
                    amount: 3,
                },
            ],
            follow_up: Some("SMOTHER_MOVE"),
            must_perform_once: false,
        }),
    );
    s.insert(
        "SMOTHER_MOVE",
        mv(
            "SMOTHER_MOVE",
            smallvec![Intent::Attack { damage: 30 }],
            "VOMIT_ICHOR_MOVE",
        ),
    );
    MonsterAi::new(s, "VOMIT_ICHOR_MOVE")
}

fn the_lost_debilitating_smog_effect(state: &mut CombatState, owner: CreatureUid) {
    apply_signed_power_to_player(state, PowerKind::Strength, -2);
    sts2_core::card_effects::apply_power_to_creature(state, owner, PowerKind::Strength, 2);
    record_possess_steal(state, owner, PowerKind::PossessStrength, 2);
}

fn record_possess_steal(
    state: &mut CombatState,
    owner: CreatureUid,
    possess_kind: PowerKind,
    stolen: i32,
) {
    let pid = state
        .creatures
        .iter()
        .find(|c| c.id == owner.0)
        .and_then(|c| {
            c.powers.iter().find_map(|puid| {
                state
                    .powers
                    .iter()
                    .find(|p| p.id == puid.0 && p.kind == possess_kind)
                    .map(|p| p.id)
            })
        });
    if let Some(pid) = pid {
        if let Some(p) = state.powers.get_mut_by_id(pid) {
            p.counter = p.counter.saturating_add(stolen);
        }
    }
}

/// Read `owner`'s accumulated possess-steal total (the `counter` on its
/// `possess_kind` power; 0 if absent).
fn possess_stolen_total(state: &CombatState, owner: CreatureUid, possess_kind: PowerKind) -> i32 {
    state
        .creatures
        .iter()
        .find(|c| c.id == owner.0)
        .and_then(|c| {
            c.powers.iter().find_map(|puid| {
                state
                    .powers
                    .iter()
                    .find(|p| p.id == puid.0 && p.kind == possess_kind)
                    .map(|p| p.counter)
            })
        })
        .unwrap_or(0)
}

pub(crate) fn possess_strength_after_death(state: &mut CombatState, owner: CreatureUid) {
    let stolen = possess_stolen_total(state, owner, PowerKind::PossessStrength);
    if stolen != 0 {
        apply_signed_power_to_player(state, PowerKind::Strength, stolen);
    }
}

pub(crate) fn possess_speed_after_death(state: &mut CombatState, owner: CreatureUid) {
    let stolen = possess_stolen_total(state, owner, PowerKind::PossessSpeed);
    if stolen != 0 {
        apply_signed_power_to_player(state, PowerKind::Dexterity, stolen);
    }
}

pub fn create_the_lost_ai() -> MonsterAi {
    let mut s = BTreeMap::new();
    s.insert(
        "DEBILITATING_SMOG",
        MonsterState::Move(MoveState {
            id: "DEBILITATING_SMOG",
            effect: the_lost_debilitating_smog_effect,
            intents: smallvec![
                Intent::Debuff {
                    kind: PowerKind::Strength,
                    amount: 2,
                },
                Intent::Buff {
                    kind: PowerKind::Strength,
                    amount: 2,
                },
            ],
            follow_up: Some("EYE_LASERS"),
            must_perform_once: false,
        }),
    );
    s.insert(
        "EYE_LASERS",
        mv(
            "EYE_LASERS",
            smallvec![Intent::MultiAttack { damage: 4, hits: 2 }],
            "DEBILITATING_SMOG",
        ),
    );
    MonsterAi::new(s, "DEBILITATING_SMOG")
}

fn the_forgotten_dexterity(state: &CombatState, owner: CreatureUid) -> i32 {
    state
        .creatures
        .iter()
        .find(|c| c.id == owner.0)
        .map_or(0, |c| {
            c.powers
                .iter()
                .find_map(|pu| {
                    state
                        .powers
                        .iter()
                        .find(|p| p.id == pu.0 && p.kind == PowerKind::Dexterity)
                        .map(|p| p.amount)
                })
                .unwrap_or(0)
        })
}

fn the_forgotten_miasma_effect(state: &mut CombatState, owner: CreatureUid) {
    apply_signed_power_to_player(state, PowerKind::Dexterity, -2);
    record_possess_steal(state, owner, PowerKind::PossessSpeed, 2);
    sts2_core::hooks::apply_effects(
        state,
        &[sts2_core::hooks::Effect::GainBlockCreature {
            target: sts2_core::hooks::CreatureRef::Enemy(owner),
            amount: 8,
        }],
    );
    sts2_core::card_effects::apply_power_to_creature(state, owner, PowerKind::Dexterity, 2);
    let dread_base = crate::ascension_scaling::scaled_damage(
        state.ascension,
        state.game_version,
        sts2_core::MonsterKind::TheForgotten,
        "DREAD",
        13,
    );
    let dread = dread_base + the_forgotten_dexterity(state, owner);
    if let Some(idx) = state.creatures.iter().position(|c| c.id == owner.0) {
        if let Some(ai) = state.creatures[idx].ai.as_mut() {
            if let Some(MonsterState::Move(m)) =
                std::sync::Arc::make_mut(&mut ai.states).get_mut("DREAD")
            {
                for intent in &mut m.intents {
                    if let Intent::Attack { damage } = intent {
                        *damage = dread;
                    }
                }
            }
        }
    }
}

pub fn create_the_forgotten_ai() -> MonsterAi {
    let mut s = BTreeMap::new();
    s.insert(
        "MIASMA",
        mv_eff(
            "MIASMA",
            smallvec![
                Intent::Debuff {
                    kind: PowerKind::Dexterity,
                    amount: -2
                },
                Intent::Defend { block: 8 },
                Intent::Buff {
                    kind: PowerKind::Dexterity,
                    amount: 2
                }
            ],
            "DREAD",
            the_forgotten_miasma_effect,
        ),
    );
    s.insert(
        "DREAD",
        mv("DREAD", smallvec![Intent::Attack { damage: 13 }], "MIASMA"),
    );
    MonsterAi::new(s, "MIASMA")
}

// ────────────────────────────────────────────────────────────────────────────
// Elite encounters
// ────────────────────────────────────────────────────────────────────────────

fn knight_states() -> BTreeMap<&'static str, MonsterState> {
    let mut s = BTreeMap::new();
    s.insert(
        "RAND",
        MonsterState::RandomBranch(RandomBranchState {
            id: "RAND",
            branches: smallvec![
                br("WAR_CHANT", MoveRepeatType::CannotRepeat, 1, 1.0),
                br("FLAIL", MoveRepeatType::CanRepeatXTimes, 2, 1.0),
                br("RAM", MoveRepeatType::CanRepeatXTimes, 2, 1.0),
            ],
        }),
    );
    s.insert(
        "WAR_CHANT",
        MonsterState::Move(MoveState {
            id: "WAR_CHANT",
            effect: knight_war_chant_effect,
            intents: smallvec![Intent::Buff {
                kind: PowerKind::Strength,
                amount: 3
            }],
            follow_up: Some("RAND"),
            must_perform_once: false,
        }),
    );
    s.insert(
        "FLAIL",
        mv(
            "FLAIL",
            smallvec![Intent::MultiAttack { damage: 9, hits: 2 }],
            "RAND",
        ),
    );
    s.insert(
        "RAM",
        mv("RAM", smallvec![Intent::Attack { damage: 15 }], "RAND"),
    );
    s
}

pub fn create_flail_knight_ai() -> MonsterAi {
    MonsterAi::new(knight_states(), "RAM")
}

pub fn create_mysterious_knight_ai() -> MonsterAi {
    MonsterAi::new(knight_states(), "RAM")
}

fn living_shield_alive_enemy_count(combat: &CombatState) -> usize {
    combat
        .enemy_uids
        .iter()
        .filter(|&&uid| {
            combat
                .creatures
                .iter()
                .any(|c| c.id == uid.0 && c.current_hp > 0)
        })
        .count()
}

fn living_shield_has_allies(combat: &CombatState) -> bool {
    living_shield_alive_enemy_count(combat) > 1
}

fn living_shield_alone(combat: &CombatState) -> bool {
    living_shield_alive_enemy_count(combat) <= 1
}

pub fn create_living_shield_ai() -> MonsterAi {
    let mut s = BTreeMap::new();
    s.insert(
        "SHIELD_SLAM_BRANCH",
        MonsterState::ConditionalBranch(ConditionalBranchState {
            id: "SHIELD_SLAM_BRANCH",
            branches: smallvec![
                cb(living_shield_has_allies, "SHIELD_SLAM"),
                cb(living_shield_alone, "SMASH"),
            ],
        }),
    );
    s.insert(
        "SHIELD_SLAM",
        mv(
            "SHIELD_SLAM",
            smallvec![Intent::Attack { damage: 6 }],
            "SHIELD_SLAM_BRANCH",
        ),
    );
    s.insert(
        "SMASH",
        MonsterState::Move(MoveState {
            id: "SMASH",
            effect: living_shield_smash_effect,
            intents: smallvec![
                Intent::Attack { damage: 16 },
                Intent::Buff {
                    kind: PowerKind::Strength,
                    amount: 3
                }
            ],
            follow_up: Some("SMASH"),
            must_perform_once: false,
        }),
    );
    MonsterAi::new(s, "SHIELD_SLAM")
}

pub fn create_magi_knight_ai() -> MonsterAi {
    let mut s = BTreeMap::new();
    s.insert(
        "FIRST_POWER_SHIELD",
        mv_eff(
            "FIRST_POWER_SHIELD",
            smallvec![Intent::Attack { damage: 6 }, Intent::Defend { block: 5 }],
            "DAMPEN",
            magi_knight_power_shield_effect,
        ),
    );
    s.insert(
        "DAMPEN",
        mv_eff(
            "DAMPEN",
            smallvec![Intent::Debuff {
                kind: PowerKind::Dampen,
                amount: 1
            }],
            "RAM",
            magi_knight_dampen_effect,
        ),
    );
    s.insert(
        "RAM",
        mv("RAM", smallvec![Intent::Attack { damage: 10 }], "PREP"),
    );
    s.insert(
        "PREP",
        mv("PREP", smallvec![Intent::Defend { block: 5 }], "BOMB"),
    );
    s.insert(
        "BOMB",
        mv("BOMB", smallvec![Intent::Attack { damage: 35 }], "RAM"),
    );
    MonsterAi::new(s, "FIRST_POWER_SHIELD")
}

fn magi_knight_power_shield_effect(state: &mut CombatState, owner: CreatureUid) {
    let amount = crate::ascension_scaling::tough_block(
        state.ascension,
        sts2_core::MonsterKind::MagiKnight,
        "FIRST_POWER_SHIELD",
        5,
    );
    sts2_core::hooks::apply_effects(
        state,
        &[sts2_core::hooks::Effect::GainBlockCreature {
            target: sts2_core::hooks::CreatureRef::Enemy(owner),
            amount,
        }],
    );
}

fn magi_knight_dampen_effect(state: &mut CombatState, owner: CreatureUid) {
    // Ensure the dampen power handlers are registered (idempotent via Once guard).
    static INSTALL: std::sync::OnceLock<()> = std::sync::OnceLock::new();
    let () = INSTALL.get_or_init(|| {
        sts2_core::monster_power_effects::install_dampen_power_handlers();
    });

    // Apply the power via the legacy surface, which triggers the apply path.
    apply_power_to_player_via_legacy_surface(state, PowerKind::Dampen, 1);

    if let Some(pid) = state.player_power_uids().into_iter().find_map(|puid| {
        state
            .powers
            .iter()
            .find(|p| p.id == puid.0 && p.kind == PowerKind::Dampen)
            .map(|p| p.id)
    }) {
        if let Some(pow) = state.powers.get_mut_by_id(pid) {
            pow.applier = Some(owner);
        }
    }

    // Manually dispatch the after_applied hook for Dampen targeting the player.
    // (The regular apply path doesn't trigger the after_applied dispatch for
    // player-debuffs via legacy surface, so we dispatch it here.)
    let player_uid = state
        .player
        .creature_uid
        .expect("player should have a creature_uid by this phase");
    let _ = sts2_core::monster_power_effects::dispatch_after_applied_for_power(
        state,
        player_uid,
        PowerKind::Dampen,
        Some(owner),
    );
}

pub fn create_spectral_knight_ai() -> MonsterAi {
    let mut s = BTreeMap::new();
    s.insert(
        "HEX",
        mv_eff(
            "HEX",
            smallvec![Intent::Debuff {
                kind: PowerKind::Hex,
                amount: 2
            }],
            "SOUL_SLASH",
            spectral_knight_hex_effect,
        ),
    );
    s.insert(
        "SOUL_SLASH",
        mv(
            "SOUL_SLASH",
            smallvec![Intent::Attack { damage: 15 }],
            "RAND",
        ),
    );
    s.insert(
        "SOUL_FLAME",
        mv(
            "SOUL_FLAME",
            smallvec![Intent::MultiAttack { damage: 3, hits: 3 }],
            "RAND",
        ),
    );
    s.insert(
        "RAND",
        MonsterState::RandomBranch(RandomBranchState {
            id: "RAND",
            branches: smallvec![
                br("SOUL_SLASH", MoveRepeatType::CanRepeatXTimes, 2, 1.0),
                br("SOUL_FLAME", MoveRepeatType::CannotRepeat, 1, 1.0),
            ],
        }),
    );
    MonsterAi::new(s, "HEX")
}

pub fn create_mecha_knight_ai() -> MonsterAi {
    let mut s = BTreeMap::new();
    s.insert(
        "CHARGE",
        mv(
            "CHARGE",
            smallvec![Intent::Attack { damage: 25 }],
            "FLAMETHROWER",
        ),
    );
    s.insert(
        "FLAMETHROWER",
        mv_eff(
            "FLAMETHROWER",
            smallvec![Intent::StatusCard],
            "WINDUP",
            mecha_knight_flamethrower_effect,
        ),
    );
    s.insert(
        "WINDUP",
        MonsterState::Move(MoveState {
            id: "WINDUP",
            effect: mecha_knight_windup_effect,
            intents: smallvec![
                Intent::Defend { block: 15 },
                Intent::Buff {
                    kind: PowerKind::Strength,
                    amount: 5
                }
            ],
            follow_up: Some("HEAVY_CLEAVE"),
            must_perform_once: false,
        }),
    );
    s.insert(
        "HEAVY_CLEAVE",
        mv(
            "HEAVY_CLEAVE",
            smallvec![Intent::Attack { damage: 35 }],
            "FLAMETHROWER",
        ),
    );
    MonsterAi::new(s, "CHARGE")
}

pub fn create_mecha_knight_v0111_ai() -> MonsterAi {
    let mut ai = create_mecha_knight_ai();
    if let Some(MonsterState::Move(m)) =
        std::sync::Arc::make_mut(&mut ai.states).get_mut("FLAMETHROWER")
    {
        m.intents = smallvec![Intent::Attack { damage: 8 }, Intent::StatusCard];
    }
    ai
}

pub fn create_osty_ai() -> MonsterAi {
    let mut s = BTreeMap::new();
    s.insert("HAUNT", mv("HAUNT", smallvec![Intent::Sleep], "HAUNT"));
    MonsterAi::new(s, "HAUNT")
}

pub fn create_soul_nexus_ai() -> MonsterAi {
    let mut s = BTreeMap::new();
    s.insert(
        "SOUL_BURN_MOVE",
        mv(
            "SOUL_BURN_MOVE",
            smallvec![Intent::Attack { damage: 29 }],
            "RAND",
        ),
    );
    s.insert(
        "MAELSTROM_MOVE",
        mv(
            "MAELSTROM_MOVE",
            smallvec![Intent::MultiAttack { damage: 6, hits: 4 }],
            "RAND",
        ),
    );
    s.insert(
        "DRAIN_LIFE_MOVE",
        MonsterState::Move(MoveState {
            id: "DRAIN_LIFE_MOVE",
            effect: soul_nexus_drain_life_effect,
            intents: smallvec![Intent::Attack { damage: 18 }, Intent::DebuffStrong],
            follow_up: Some("RAND"),
            must_perform_once: false,
        }),
    );
    s.insert(
        "RAND",
        MonsterState::RandomBranch(RandomBranchState {
            id: "RAND",
            branches: smallvec![
                br("SOUL_BURN_MOVE", MoveRepeatType::CannotRepeat, 1, 1.0),
                br("MAELSTROM_MOVE", MoveRepeatType::CannotRepeat, 1, 1.0),
                br("DRAIN_LIFE_MOVE", MoveRepeatType::CannotRepeat, 1, 1.0),
            ],
        }),
    );
    MonsterAi::new(s, "SOUL_BURN_MOVE")
}

// ────────────────────────────────────────────────────────────────────────────
// Boss encounters
// ────────────────────────────────────────────────────────────────────────────

pub fn create_aeonglass_ai() -> MonsterAi {
    let mut s = BTreeMap::new();
    s.insert(
        "EBB_MOVE",
        MonsterState::Move(MoveState {
            id: "EBB_MOVE",
            effect: aeonglass_ebb_effect,
            intents: smallvec![Intent::Attack { damage: 26 }, Intent::Defend { block: 33 },],
            follow_up: Some("EYE_LASERS_MOVE"),
            must_perform_once: false,
        }),
    );
    s.insert(
        "EYE_LASERS_MOVE",
        mv(
            "EYE_LASERS_MOVE",
            smallvec![Intent::MultiAttack {
                damage: 11,
                hits: 2
            }],
            "INCREASING_INTENSITY_MOVE",
        ),
    );
    s.insert(
        "INCREASING_INTENSITY_MOVE",
        MonsterState::Move(MoveState {
            id: "INCREASING_INTENSITY_MOVE",
            effect: aeonglass_increasing_intensity_effect,
            intents: smallvec![
                Intent::StatusCard,
                Intent::Buff {
                    kind: PowerKind::Strength,
                    amount: 3,
                },
            ],
            follow_up: Some("EBB_MOVE"),
            must_perform_once: false,
        }),
    );
    MonsterAi::new(s, "EBB_MOVE")
}

fn queen_youre_mine_effect(state: &mut CombatState, _owner: CreatureUid) {
    apply_power_to_player_via_legacy_surface(state, PowerKind::Frail, 99);
    apply_power_to_player_via_legacy_surface(state, PowerKind::Weak, 99);
    apply_power_to_player_via_legacy_surface(state, PowerKind::Vulnerable, 99);
}

fn queen_burn_bright_effect(state: &mut CombatState, owner: CreatureUid) {
    use sts2_core::CreatureKind;
    let teammates: Vec<CreatureUid> = state
        .creatures
        .iter()
        .filter(|c| c.current_hp > 0)
        .map(|c| CreatureUid(c.id))
        .filter(|&uid| uid != owner && state.creature_kind(uid) == CreatureKind::Monster)
        .collect();
    for uid in teammates {
        sts2_core::card_effects::apply_power_to_creature(state, uid, PowerKind::Strength, 1);
    }
    sts2_core::hooks::apply_effects(
        state,
        &[sts2_core::hooks::Effect::GainBlockCreature {
            target: sts2_core::hooks::CreatureRef::Enemy(owner),
            amount: 20,
        }],
    );
}

fn queen_enrage_effect(state: &mut CombatState, owner: CreatureUid) {
    sts2_core::card_effects::apply_power_to_creature(state, owner, PowerKind::Strength, 2);
}

fn queen_has_amalgam_died(_state: &CombatState, _owner: CreatureUid, counter: i32) -> bool {
    counter > 0
}

fn queen_puppet_strings_effect(state: &mut CombatState, _owner: CreatureUid) {
    apply_power_to_player_via_legacy_surface(state, PowerKind::ChainsOfBinding, 3);
}

fn queen_after_death(
    state: &mut sts2_core::CombatState,
    dead: sts2_core::CreatureUid,
    owner: sts2_core::CreatureUid,
) {
    let dead_species = state
        .creatures
        .iter()
        .find(|c| c.id == dead.0)
        .and_then(|c| c.species);
    if dead_species != Some(sts2_core::MonsterKind::TorchHeadAmalgam) {
        return;
    }
    let Some(owner_idx) = state.creatures.iter().position(|c| c.id == owner.0) else {
        return;
    };
    let Some(ai) = state.creatures[owner_idx].ai.as_mut() else {
        return;
    };
    ai.set_counter(1);
    if ai.current_state_id() == "BURN_BRIGHT_FOR_ME_MOVE" {
        ai.override_until_stunned("ENRAGE_MOVE");
    }
}

pub fn create_queen_ai() -> MonsterAi {
    let mut s = BTreeMap::new();
    s.insert(
        "PUPPET_STRINGS_MOVE",
        MonsterState::Move(MoveState {
            id: "PUPPET_STRINGS_MOVE",
            effect: queen_puppet_strings_effect,
            intents: smallvec![Intent::Debuff {
                kind: PowerKind::ChainsOfBinding,
                amount: 3,
            }],
            follow_up: Some("YOURE_MINE_MOVE"),
            must_perform_once: false,
        }),
    );
    s.insert(
        "YOURE_MINE_MOVE",
        MonsterState::Move(MoveState {
            id: "YOURE_MINE_MOVE",
            effect: queen_youre_mine_effect,
            intents: smallvec![
                Intent::Debuff {
                    kind: PowerKind::Frail,
                    amount: 99,
                },
                Intent::Debuff {
                    kind: PowerKind::Weak,
                    amount: 99,
                },
                Intent::Debuff {
                    kind: PowerKind::Vulnerable,
                    amount: 99,
                },
            ],
            follow_up: Some("YOURE_MINE_NOW_BRANCH"),
            must_perform_once: false,
        }),
    );
    s.insert(
        "YOURE_MINE_NOW_BRANCH",
        MonsterState::ConditionalBranch(ConditionalBranchState {
            id: "YOURE_MINE_NOW_BRANCH",
            branches: smallvec![
                ConditionalBranch {
                    condition: ConditionFn::CounterAware(queen_has_amalgam_died),
                    state_id: "OFF_WITH_YOUR_HEAD_MOVE",
                },
                ConditionalBranch {
                    condition: ConditionFn::Stateless(|_| true),
                    state_id: "BURN_BRIGHT_FOR_ME_MOVE",
                },
            ],
        }),
    );
    s.insert(
        "BURN_BRIGHT_FOR_ME_MOVE",
        MonsterState::Move(MoveState {
            id: "BURN_BRIGHT_FOR_ME_MOVE",
            effect: queen_burn_bright_effect,
            intents: smallvec![
                Intent::Buff {
                    kind: PowerKind::Strength,
                    amount: 1,
                },
                Intent::Defend { block: 20 },
            ],
            follow_up: Some("BURN_BRIGHT_FOR_ME_BRANCH"),
            must_perform_once: false,
        }),
    );
    s.insert(
        "BURN_BRIGHT_FOR_ME_BRANCH",
        MonsterState::ConditionalBranch(ConditionalBranchState {
            id: "BURN_BRIGHT_FOR_ME_BRANCH",
            branches: smallvec![
                ConditionalBranch {
                    condition: ConditionFn::CounterAware(queen_has_amalgam_died),
                    state_id: "OFF_WITH_YOUR_HEAD_MOVE",
                },
                ConditionalBranch {
                    condition: ConditionFn::Stateless(|_| true),
                    state_id: "BURN_BRIGHT_FOR_ME_MOVE",
                },
            ],
        }),
    );
    s.insert(
        "OFF_WITH_YOUR_HEAD_MOVE",
        mv(
            "OFF_WITH_YOUR_HEAD_MOVE",
            smallvec![Intent::MultiAttack { damage: 3, hits: 5 }],
            "EXECUTION_MOVE",
        ),
    );
    s.insert(
        "EXECUTION_MOVE",
        mv(
            "EXECUTION_MOVE",
            smallvec![Intent::Attack { damage: 15 }],
            "ENRAGE_MOVE",
        ),
    );
    s.insert(
        "ENRAGE_MOVE",
        MonsterState::Move(MoveState {
            id: "ENRAGE_MOVE",
            effect: queen_enrage_effect,
            intents: smallvec![Intent::Buff {
                kind: PowerKind::Strength,
                amount: 2,
            }],
            follow_up: Some("OFF_WITH_YOUR_HEAD_MOVE"),
            must_perform_once: false,
        }),
    );
    let mut ai = MonsterAi::new(s, "PUPPET_STRINGS_MOVE");
    ai.after_death = Some(queen_after_death);
    ai
}

fn test_subject_skull_bash_effect(state: &mut CombatState, _owner: CreatureUid) {
    apply_power_to_player_via_legacy_surface(state, PowerKind::Vulnerable, 1);
}

fn test_subject_burning_growl_effect(state: &mut CombatState, owner: CreatureUid) {
    use sts2_core::ascension::{get_value_if_ascension, AscensionLevel::DeadlyEnemies};
    use sts2_core::card_effects::PileKind;
    use sts2_core::monsters::test_subject;
    let burns = get_value_if_ascension(
        state.ascension,
        DeadlyEnemies,
        test_subject::BURNING_GROWL_BURN_COUNT_DEADLY,
        test_subject::BURNING_GROWL_BURN_COUNT,
    );
    for _ in 0..burns {
        let _ = crate::cards::status::spawn_burn(state, PileKind::Discard);
    }
    let strength = crate::ascension_scaling::scaled_buff(
        state.ascension,
        state.game_version,
        sts2_core::MonsterKind::TestSubject,
        "BURNING_GROWL",
        PowerKind::Strength,
        test_subject::BURNING_GROWL_STRENGTH,
    );
    sts2_core::card_effects::apply_power_to_creature(state, owner, PowerKind::Strength, strength);
}

fn test_subject_multi_claw_effect(state: &mut CombatState, owner: CreatureUid) {
    let painful_stabs_pid = state
        .creatures
        .iter()
        .find(|c| c.id == owner.0)
        .and_then(|c| {
            c.powers.iter().find_map(|pu| {
                state
                    .powers
                    .iter()
                    .find(|p| p.id == pu.0 && p.kind == PowerKind::PainfulStabs)
                    .map(|p| p.id)
            })
        });
    if let Some(pid) = painful_stabs_pid {
        if let Some(p) = state.powers.get_mut_by_id(pid) {
            p.counter = p.counter.saturating_add(1);
        }
    }
}

pub(crate) fn adaptable_after_death(state: &mut CombatState, owner: CreatureUid) {
    use sts2_core::card_effects::apply_power_to_creature;
    use sts2_core::monsters::test_subject;

    // Snapshot the power-uid list for the owner so we can look up power data
    // without holding a borrow on `state.creatures` while we mutate `state`.
    let owner_power_uids: smallvec::SmallVec<[std::num::NonZeroU32; 8]> = state
        .creatures
        .iter()
        .find(|c| c.id == owner.0)
        .map(|c| c.powers.iter().map(|pu| pu.0).collect())
        .unwrap_or_default();

    // Find the Adaptable power's (id, counter) on this owner.
    let adaptable_entry: Option<(std::num::NonZeroU32, i32)> =
        owner_power_uids.iter().find_map(|&pid| {
            state
                .powers
                .iter()
                .find(|p| p.id == pid && p.kind == PowerKind::Adaptable)
                .map(|p| (p.id, p.counter))
        });

    let Some((adaptable_pid, respawns_before)) = adaptable_entry else {
        return; // no Adaptable power — nothing to do
    };

    let respawns_after = respawns_before + 1;

    // Increment the respawn counter on the Adaptable power.
    if let Some(p) = state.powers.get_mut_by_id(adaptable_pid) {
        p.counter = respawns_after;
    }

    let form_hp = if respawns_after == 1 {
        test_subject::second_form_hp(state.ascension)
    } else {
        test_subject::third_form_hp(state.ascension)
    };

    if let Some(c) = state.creatures.iter_mut().find(|c| c.id == owner.0) {
        c.max_hp = form_hp;
        c.current_hp = form_hp;
        c.block = 0;
    }

    // Apply form-transition powers.
    if respawns_after == 1 {
        apply_power_to_creature(state, owner, PowerKind::PainfulStabs, 1);
    } else {
        apply_power_to_creature(state, owner, PowerKind::Nemesis, 1);

        // Re-snapshot power uids after Nemesis was applied (apply may push new power).
        let updated_power_uids: smallvec::SmallVec<[std::num::NonZeroU32; 8]> = state
            .creatures
            .iter()
            .find(|c| c.id == owner.0)
            .map(|c| c.powers.iter().map(|pu| pu.0).collect())
            .unwrap_or_default();

        let painful_stabs_id: Option<std::num::NonZeroU32> =
            updated_power_uids.iter().find_map(|&pid| {
                state
                    .powers
                    .iter()
                    .find(|p| p.id == pid && p.kind == PowerKind::PainfulStabs)
                    .map(|p| p.id)
            });
        if let Some(pid) = painful_stabs_id {
            state.powers.retain(|p| p.id != pid);
            for c in &mut state.creatures {
                c.powers.retain(|u| u.0 != pid);
            }
            state.player.powers.retain(|u| u.0 != pid);
        }

        state.powers.retain(|p| p.id != adaptable_pid);
        for c in &mut state.creatures {
            c.powers.retain(|u| u.0 != adaptable_pid);
        }
        state.player.powers.retain(|u| u.0 != adaptable_pid);
    }

    if let Some(c) = state.creatures.iter_mut().find(|c| c.id == owner.0) {
        if let Some(ai) = c.ai.as_mut() {
            ai.set_counter(respawns_after);
            ai.force_current_state("RESPAWN");
            ai.on_move_performed();
        }
    }
}

pub fn create_test_subject_ai() -> MonsterAi {
    let mut s = BTreeMap::new();
    s.insert(
        "BITE",
        mv(
            "BITE",
            smallvec![Intent::Attack { damage: 20 }],
            "SKULL_BASH",
        ),
    );
    s.insert(
        "SKULL_BASH",
        mv_eff(
            "SKULL_BASH",
            smallvec![
                Intent::Attack { damage: 14 },
                Intent::Debuff {
                    kind: PowerKind::Vulnerable,
                    amount: 1
                }
            ],
            "BITE",
            test_subject_skull_bash_effect,
        ),
    );
    s.insert(
        "MULTI_CLAW",
        mv_eff(
            "MULTI_CLAW",
            smallvec![Intent::MultiAttack {
                damage: sts2_core::monsters::test_subject::MULTI_CLAW_DAMAGE,
                hits: sts2_core::monsters::test_subject::BASE_MULTI_CLAW_COUNT as u8,
            }],
            "MULTI_CLAW",
            test_subject_multi_claw_effect,
        ),
    );
    s.insert(
        "PHASE3_LACERATE",
        mv(
            "PHASE3_LACERATE",
            smallvec![Intent::MultiAttack {
                damage: sts2_core::monsters::test_subject::PHASE3_LACERATE_DAMAGE,
                hits: 3u8,
            }],
            "BIG_POUNCE",
        ),
    );
    s.insert(
        "BIG_POUNCE",
        mv(
            "BIG_POUNCE",
            smallvec![Intent::Attack {
                damage: sts2_core::monsters::test_subject::BIG_POUNCE_DAMAGE
            }],
            "BURNING_GROWL",
        ),
    );
    s.insert(
        "BURNING_GROWL",
        mv_eff(
            "BURNING_GROWL",
            smallvec![
                Intent::StatusCard,
                Intent::Buff {
                    kind: PowerKind::Strength,
                    amount: 2,
                },
            ],
            "PHASE3_LACERATE",
            test_subject_burning_growl_effect,
        ),
    );
    s.insert(
        "RESPAWN",
        MonsterState::Move(MoveState {
            id: "RESPAWN",
            effect: noop_effect,
            intents: smallvec![
                Intent::Heal,
                Intent::Buff {
                    kind: PowerKind::Strength,
                    amount: 0,
                },
            ],
            follow_up: Some("REVIVE_BRANCH"),
            must_perform_once: true,
        }),
    );
    s.insert(
        "REVIVE_BRANCH",
        MonsterState::ConditionalBranch(ConditionalBranchState {
            id: "REVIVE_BRANCH",
            branches: smallvec![
                ConditionalBranch {
                    condition: ConditionFn::CounterAware(test_subject_respawns_lt_two),
                    state_id: "MULTI_CLAW",
                },
                ConditionalBranch {
                    condition: ConditionFn::Stateless(always_true),
                    state_id: "PHASE3_LACERATE",
                },
            ],
        }),
    );
    MonsterAi::new(s, "BITE")
}

fn test_subject_respawns_lt_two(_: &CombatState, _: CreatureUid, counter: i32) -> bool {
    counter < 2
}

// ────────────────────────────────────────────────────────────────────────────
// Tests
// ────────────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    /// Smoke test: every ctor produces an AI whose initial move resolves
    /// without panicking.
    #[test]
    fn every_ctor_has_resolvable_initial_move() {
        let smokes: Vec<MonsterAi> = vec![
            create_devoted_sculptor_ai(),
            create_scroll_of_biting_ai(0),
            create_turret_operator_ai(),
            create_axebot_ai(false),
            create_axebot_ai(true),
            create_zapbot_ai(),
            create_stabbot_ai(),
            create_guardbot_ai(),
            create_noisebot_ai(),
            create_fabricator_ai(),
            create_frog_knight_ai(),
            create_globe_head_ai(),
            create_owl_magistrate_ai(),
            create_slimed_berserker_ai(),
            create_the_lost_ai(),
            create_the_forgotten_ai(),
            create_flail_knight_ai(),
            create_mysterious_knight_ai(),
            create_living_shield_ai(),
            create_magi_knight_ai(),
            create_spectral_knight_ai(),
            create_mecha_knight_ai(),
            create_osty_ai(),
            create_soul_nexus_ai(),
            create_aeonglass_ai(),
            create_queen_ai(),
            create_test_subject_ai(),
        ];
        for ai in smokes {
            let _ = ai.current_move();
        }
    }

    #[test]
    fn scroll_of_biting_starter_idx_rotates_initial_state() {
        for (idx, expected) in [(0u8, "CHOMP"), (1, "CHEW"), (2, "MORE_TEETH")] {
            let ai = create_scroll_of_biting_ai(idx);
            assert_eq!(
                ai.current_state_id(),
                expected,
                "StarterMoveIdx({idx}) should open in {expected}"
            );
        }
        assert_eq!(create_scroll_of_biting_ai(3).current_state_id(), "CHOMP");
    }

    fn run_three_moves(ai: &mut MonsterAi) -> Vec<&'static str> {
        let mut out = Vec::new();
        out.push(ai.current_move().id);
        for seed in 0..2 {
            ai.on_move_performed();
            out.push(ai.roll_move_seeded(seed).id);
        }
        out
    }

    #[test]
    fn noisebot_noise_adds_one_dazed_to_discard_and_draw() {
        use sts2_core::cards::CardId;
        let mut state = CombatState::default();
        let pre_discard = state.player.discard.len();
        let pre_draw = state.player.draw.len();
        let pre_shuffle = state.run_rng.shuffle.counter();

        noisebot_noise_effect(&mut state, CreatureUid::new(1).expect("nz"));

        assert_eq!(
            state.player.discard.len(),
            pre_discard + 1,
            "1 Dazed added to discard"
        );
        assert_eq!(
            state.player.draw.len(),
            pre_draw + 1,
            "1 Dazed added to draw"
        );
        assert_eq!(
            state.run_rng.shuffle.counter(),
            pre_shuffle + 1,
            "exactly one shuffle read (random-position draw insert only)"
        );
        for &uid in state
            .player
            .discard
            .iter()
            .skip(pre_discard)
            .chain(state.player.draw.iter())
            .take(2)
        {
            assert_eq!(
                state.cards[uid.0.get() as usize - 1].card_id,
                CardId::Dazed,
                "spawned cards are Dazed"
            );
        }
    }

    #[test]
    fn mecha_knight_flamethrower_adds_four_burn_to_hand() {
        use sts2_core::cards::CardId;
        let mut state = CombatState::default();
        let pre = state.player.hand.len();

        mecha_knight_flamethrower_effect(&mut state, CreatureUid::new(1).expect("nz"));

        assert_eq!(
            state.player.hand.len(),
            pre + 4,
            "FLAMETHROWER adds 4 Burn to hand"
        );
        for &uid in state.player.hand.iter().skip(pre) {
            assert_eq!(
                state.cards[uid.0.get() as usize - 1].card_id,
                CardId::Burn,
                "spawned cards are Burn"
            );
        }
    }

    #[test]
    fn test_subject_phase3_state_machine_scaffold_shape() {
        use sts2_core::cards::CardId;
        use sts2_core::monster_ai::MonsterState;
        let ai = create_test_subject_ai();

        for (id, expected_follow) in [
            ("MULTI_CLAW", "MULTI_CLAW"),
            ("PHASE3_LACERATE", "BIG_POUNCE"),
            ("BIG_POUNCE", "BURNING_GROWL"),
            ("BURNING_GROWL", "PHASE3_LACERATE"),
        ] {
            let st = ai.states.get(id).expect("phase-3 state present");
            let MonsterState::Move(mv) = st else {
                panic!("{id} must be Move");
            };
            assert_eq!(
                mv.follow_up,
                Some(expected_follow),
                "{id} follow_up mismatch"
            );
        }

        // Intent shapes (non-ascension).
        let multi_claw = ai.states.get("MULTI_CLAW").expect("present");
        if let MonsterState::Move(mv) = multi_claw {
            assert_eq!(
                mv.intents.as_slice(),
                &[Intent::MultiAttack {
                    damage: 10,
                    hits: 3
                }][..]
            );
        }
        let lacerate = ai.states.get("PHASE3_LACERATE").expect("present");
        if let MonsterState::Move(mv) = lacerate {
            assert_eq!(
                mv.intents.as_slice(),
                &[Intent::MultiAttack {
                    damage: 10,
                    hits: 3
                }][..]
            );
        }
        let pounce = ai.states.get("BIG_POUNCE").expect("present");
        if let MonsterState::Move(mv) = pounce {
            assert_eq!(mv.intents.as_slice(), &[Intent::Attack { damage: 45 }][..]);
        }
        let growl = ai.states.get("BURNING_GROWL").expect("present");
        if let MonsterState::Move(mv) = growl {
            assert_eq!(
                mv.intents.as_slice(),
                &[
                    Intent::StatusCard,
                    Intent::Buff {
                        kind: PowerKind::Strength,
                        amount: 2,
                    },
                ][..]
            );
        }

        let mut combat = combat_with_monster(sts2_core::MonsterKind::TestSubject, "TestSubject");
        let owner = sts2_core::CreatureUid::new(1).expect("nz");
        let pre_hand = combat.player.hand.len();
        let pre_discard = combat.player.discard.len();
        test_subject_burning_growl_effect(&mut combat, owner);
        assert_eq!(self_power(&combat, PowerKind::Strength), 2);
        assert_eq!(combat.player.hand.len(), pre_hand, "no Burn lands in hand");
        assert_eq!(combat.player.discard.len(), pre_discard + 3);
        for &uid in combat.player.discard.iter().skip(pre_discard) {
            assert_eq!(
                combat.cards[uid.0.get() as usize - 1].card_id,
                CardId::Burn,
                "spawned cards are Burn"
            );
        }
    }

    #[test]
    fn test_subject_multi_claw_effect_increments_painful_stabs_counter() {
        use std::num::NonZeroU32;

        use sts2_core::{Power, PowerUid};

        let mut combat = combat_with_monster(sts2_core::MonsterKind::TestSubject, "TestSubject");
        let owner = sts2_core::CreatureUid::new(1).expect("nz");

        // No PainfulStabs yet → no-op, no panic.
        test_subject_multi_claw_effect(&mut combat, owner);
        assert!(combat.powers.iter().all(|p| p.counter == 0));

        let pid = NonZeroU32::new(7).expect("nz");
        combat
            .powers
            .push(Power::new(pid, PowerKind::PainfulStabs, 1));
        combat.creatures[0].powers.push(PowerUid(pid));

        test_subject_multi_claw_effect(&mut combat, owner);
        test_subject_multi_claw_effect(&mut combat, owner);
        let ctr = combat
            .powers
            .iter()
            .find(|p| p.kind == PowerKind::PainfulStabs)
            .map_or(-1, |p| p.counter);
        assert_eq!(ctr, 2, "one increment per MULTI_CLAW performance");
    }

    #[test]
    fn test_subject_phase1_bite_skull_bash_loop() {
        use std::num::NonZeroU32;

        use smallvec::SmallVec;
        use sts2_core::{
            CombatState, Creature, CreatureUid, IntentHistory, MonsterId, MonsterKind, PowerUid,
        };

        let mut combat = CombatState::default();
        let owner_uid_raw = NonZeroU32::new(1).expect("nz");
        let test_subject_powers: SmallVec<[PowerUid; 8]> = SmallVec::new();
        combat.creatures.push(Creature {
            id: owner_uid_raw,
            current_hp: 50, // below half (max 200)
            max_hp: 200,
            block: 0,
            powers: test_subject_powers,
            species: Some(MonsterKind::TestSubject),
            monster_id: MonsterId("TestSubject"),
            intent: None,
            intent_history: IntentHistory::default(),
            ai: Some(create_test_subject_ai()),
        });
        let owner = CreatureUid(owner_uid_raw);

        let mut ai = combat.creatures[0].ai.take().expect("ai");
        ai.set_owner(owner);
        let mut trace = Vec::new();
        for turn in 0u64..4 {
            trace.push(ai.current_move().id);
            ai.on_move_performed();
            ai.roll_move_with_combat_seeded(turn, &combat);
        }
        assert_eq!(trace, vec!["BITE", "SKULL_BASH", "BITE", "SKULL_BASH"]);
    }

    #[test]
    fn frog_knight_charge_gate_fires_once_below_half_hp() {
        // Bead sts2-rs-k27e: CHARGE_CHECK fires BEETLE_CHARGE exactly
        // once when (counter == 0 && current_hp < max_hp / 2). After
        // the BEETLE_CHARGE move performs, counter flips to 1 and the
        // predicate must degrade to false, returning the rotation to
        // TONGUE_LASH.
        use std::num::NonZeroU32;

        use smallvec::SmallVec;
        use sts2_core::{
            CombatState, Creature, CreatureUid, IntentHistory, MonsterId, MonsterKind, PowerUid,
        };

        let mut combat = CombatState::default();
        let owner_uid_raw = NonZeroU32::new(1).expect("nz");
        let mut frog_powers: SmallVec<[PowerUid; 8]> = SmallVec::new();
        frog_powers.clear();
        combat.creatures.push(Creature {
            id: owner_uid_raw,
            current_hp: 80, // below max/2 = 95
            max_hp: 191,
            block: 0,
            powers: frog_powers,
            species: Some(MonsterKind::FrogKnight),
            monster_id: MonsterId("FrogKnight"),
            intent: None,
            intent_history: IntentHistory::default(),
            ai: Some(create_frog_knight_ai()),
        });
        let owner = CreatureUid(owner_uid_raw);

        let mut ai = combat.creatures[0].ai.take().expect("ai");
        ai.set_owner(owner);
        assert_eq!(ai.current_move().id, "TONGUE_LASH");
        ai.on_move_performed();
        assert_eq!(
            ai.roll_move_with_combat_seeded(0, &combat).id,
            "STRIKE_DOWN_EVIL"
        );
        ai.on_move_performed();
        assert_eq!(
            ai.roll_move_with_combat_seeded(0, &combat).id,
            "FOR_THE_QUEEN"
        );
        ai.on_move_performed();
        assert_eq!(
            ai.roll_move_with_combat_seeded(0, &combat).id,
            "BEETLE_CHARGE",
            "CHARGE_CHECK must fire BEETLE_CHARGE when counter==0 and hp<max/2"
        );

        // Manually flip the counter to simulate the BEETLE_CHARGE
        // effect_fn firing (the combat-loop dispatcher invokes it
        // after the Attack intent — covered by perform_intent tests).
        ai.set_counter(1);
        ai.on_move_performed();
        // Next rotation: BEETLE_CHARGE → TONGUE_LASH → STRIKE_DOWN_EVIL
        // → FOR_THE_QUEEN → CHARGE_CHECK; this time CounterAware
        // returns false (counter==1), so we fall through to TONGUE_LASH.
        for expected in ["TONGUE_LASH", "STRIKE_DOWN_EVIL", "FOR_THE_QUEEN"] {
            assert_eq!(ai.roll_move_with_combat_seeded(0, &combat).id, expected);
            ai.on_move_performed();
        }
        assert_eq!(
            ai.roll_move_with_combat_seeded(0, &combat).id,
            "TONGUE_LASH",
            "CHARGE_CHECK must skip BEETLE_CHARGE after counter flips to 1"
        );
    }

    #[test]
    fn frog_knight_charge_gate_skips_above_half_hp() {
        // Counter is 0 but HP is above max/2 → predicate returns false,
        // CHARGE_CHECK falls through to TONGUE_LASH.
        use std::num::NonZeroU32;

        use smallvec::SmallVec;
        use sts2_core::{
            CombatState, Creature, CreatureUid, IntentHistory, MonsterId, MonsterKind, PowerUid,
        };

        let mut combat = CombatState::default();
        let owner_uid_raw = NonZeroU32::new(1).expect("nz");
        let frog_powers: SmallVec<[PowerUid; 8]> = SmallVec::new();
        combat.creatures.push(Creature {
            id: owner_uid_raw,
            current_hp: 191, // full HP
            max_hp: 191,
            block: 0,
            powers: frog_powers,
            species: Some(MonsterKind::FrogKnight),
            monster_id: MonsterId("FrogKnight"),
            intent: None,
            intent_history: IntentHistory::default(),
            ai: Some(create_frog_knight_ai()),
        });

        let mut ai = combat.creatures[0].ai.take().expect("ai");
        ai.set_owner(CreatureUid(owner_uid_raw));
        assert_eq!(ai.current_move().id, "TONGUE_LASH");
        ai.on_move_performed();
        assert_eq!(
            ai.roll_move_with_combat_seeded(0, &combat).id,
            "STRIKE_DOWN_EVIL"
        );
        ai.on_move_performed();
        assert_eq!(
            ai.roll_move_with_combat_seeded(0, &combat).id,
            "FOR_THE_QUEEN"
        );
        ai.on_move_performed();
        let _ = ai.roll_move_with_combat_seeded(0, &combat);
        assert_eq!(
            ai.current_move().id,
            "TONGUE_LASH",
            "CHARGE_CHECK must skip BEETLE_CHARGE when hp >= max/2"
        );
    }

    #[test]
    fn devoted_sculptor_then_savage_self_loop() {
        let mut ai = create_devoted_sculptor_ai();
        assert_eq!(
            run_three_moves(&mut ai),
            vec!["FORBIDDEN_INCANTATION", "SAVAGE", "SAVAGE"]
        );
    }

    #[test]
    fn turret_operator_unload_unload_reload_loop() {
        let mut ai = create_turret_operator_ai();
        assert_eq!(
            run_three_moves(&mut ai),
            vec!["UNLOAD_MOVE_1", "UNLOAD_MOVE_2", "RELOAD_MOVE"]
        );
        // Fourth move loops back to UNLOAD_MOVE_1.
        ai.on_move_performed();
        assert_eq!(ai.roll_move_seeded(2).id, "UNLOAD_MOVE_1");
    }

    #[test]
    fn axebot_boot_up_flag() {
        assert_eq!(
            create_axebot_ai(false).current_move().id,
            "HAMMER_UPPERCUT",
            "start_with_boot_up=false opens on HAMMER_UPPERCUT (v0.107.1)"
        );
        assert_eq!(create_axebot_ai(true).current_move().id, "BOOT_UP");
    }

    #[test]
    fn fabricator_emits_summon_intent_on_fabricate() {
        let combat = CombatState::default();
        for seed in 0..40 {
            let mut ai = create_fabricator_ai();
            let m = ai.roll_move_with_combat_seeded(seed, &combat);
            assert!(
                matches!(m.id, "FABRICATE" | "FABRICATING_STRIKE"),
                "expected SUMMON leaf, got {} (seed {seed})",
                m.id,
            );
            assert!(
                m.intents.contains(&Intent::Summon),
                "{} should carry Intent::Summon",
                m.id,
            );
        }
    }

    #[test]
    fn frog_knight_charge_check_collapses_to_tongue_lash() {
        let mut ai = create_frog_knight_ai();
        let combat = CombatState::default();
        assert_eq!(ai.current_move().id, "TONGUE_LASH");
        ai.on_move_performed();
        assert_eq!(
            ai.roll_move_with_combat_seeded(0, &combat).id,
            "STRIKE_DOWN_EVIL"
        );
        ai.on_move_performed();
        assert_eq!(
            ai.roll_move_with_combat_seeded(0, &combat).id,
            "FOR_THE_QUEEN"
        );
        ai.on_move_performed();
        assert_eq!(
            ai.roll_move_with_combat_seeded(0, &combat).id,
            "TONGUE_LASH",
            "CHARGE_CHECK should collapse to TONGUE_LASH"
        );
    }

    #[test]
    fn globe_head_three_chain() {
        let mut ai = create_globe_head_ai();
        assert_eq!(
            run_three_moves(&mut ai),
            vec!["SHOCKING_SLAP", "THUNDER_STRIKE", "GALVANIC_BURST"]
        );
    }

    #[test]
    fn owl_magistrate_four_move_cycle() {
        let mut ai = create_owl_magistrate_ai();
        let mut got = Vec::new();
        for _ in 0..5 {
            got.push(ai.roll_move_seeded(0).id);
            ai.on_move_performed();
        }
        assert_eq!(
            got,
            vec![
                "MAGISTRATE_SCRUTINY",
                "PECK_ASSAULT",
                "JUDICIAL_FLIGHT",
                "VERDICT",
                "MAGISTRATE_SCRUTINY",
            ]
        );
    }

    #[test]
    fn slimed_berserker_four_move_chain_loops() {
        let mut ai = create_slimed_berserker_ai();
        let expected = [
            "VOMIT_ICHOR_MOVE",
            "FURIOUS_PUMMELING_MOVE",
            "LEECHING_HUG_MOVE",
            "SMOTHER_MOVE",
        ];
        for (i, want) in expected.iter().enumerate() {
            assert_eq!(ai.current_move().id, *want, "step {i}");
            ai.on_move_performed();
            ai.roll_move_seeded(0);
        }
        // After SMOTHER, the chain loops back to VOMIT_ICHOR.
        assert_eq!(ai.current_move().id, "VOMIT_ICHOR_MOVE");
    }

    #[test]
    fn the_lost_alternates() {
        let mut ai = create_the_lost_ai();
        assert_eq!(
            run_three_moves(&mut ai),
            vec!["DEBILITATING_SMOG", "EYE_LASERS", "DEBILITATING_SMOG"]
        );
    }

    #[test]
    fn the_forgotten_miasma_dread_loop() {
        let mut ai = create_the_forgotten_ai();
        assert_eq!(run_three_moves(&mut ai), vec!["MIASMA", "DREAD", "MIASMA"]);
    }

    #[test]
    fn the_forgotten_miasma_steals_dex_blocks_and_ramps_dread() {
        use sts2_core::{Creature, CreatureUid, IntentHistory, MonsterId, MonsterKind};
        let owner = CreatureUid::new(1).expect("nz");
        let mut state = CombatState::default();
        state.player.current_hp = 70;
        state.player.max_hp = 70;
        state.creatures.push(Creature {
            id: owner.0,
            current_hp: 106,
            max_hp: 106,
            block: 0,
            powers: smallvec::SmallVec::new(),
            species: Some(MonsterKind::TheForgotten),
            intent: None,
            intent_history: IntentHistory::default(),
            monster_id: MonsterId("TheForgotten"),
            ai: Some(create_the_forgotten_ai()),
        });
        state.enemy_uids.push(owner);

        let dread_dmg = |state: &CombatState| -> i32 {
            state.creatures[0]
                .ai
                .as_ref()
                .and_then(|ai| match ai.states.get("DREAD") {
                    Some(MonsterState::Move(m)) => m.intents.iter().find_map(|i| match i {
                        Intent::Attack { damage } => Some(*damage),
                        _ => None,
                    }),
                    _ => None,
                })
                .expect("DREAD attack intent")
        };
        let player_dex = |state: &CombatState| -> i32 {
            state
                .player
                .powers
                .iter()
                .find_map(|pu| {
                    state
                        .powers
                        .iter()
                        .find(|p| p.id == pu.0 && p.kind == PowerKind::Dexterity)
                        .map(|p| p.amount)
                })
                .unwrap_or(0)
        };

        assert_eq!(dread_dmg(&state), 13, "base DreadDamage is 13 (+0 Dex)");
        the_forgotten_miasma_effect(&mut state, owner);
        assert_eq!(
            player_dex(&state),
            -2,
            "MIASMA steals 2 Dexterity from player"
        );
        assert_eq!(state.creatures[0].block, 8, "MIASMA gains 8 block");
        assert_eq!(
            dread_dmg(&state),
            15,
            "DREAD ramps to 13 + self Dex(2) = 15"
        );
        // Second MIASMA: self Dex 2->4, DREAD -> 17.
        state.creatures[0].block = 0;
        the_forgotten_miasma_effect(&mut state, owner);
        assert_eq!(
            dread_dmg(&state),
            17,
            "DREAD ramps to 13 + self Dex(4) = 17"
        );
    }

    #[test]
    fn flail_knight_counts_interrupted_ram_toward_repeat_limit() {
        let mut ai = create_flail_knight_ai();
        assert!(ai.stun_generic());
        ai.on_move_performed();
        assert_eq!(ai.roll_move_seeded(0).id, "RAM");
        ai.on_move_performed();
        for seed in 0..32 {
            assert_ne!(ai.clone().roll_move_seeded(seed).id, "RAM", "seed {seed}");
        }
    }

    #[test]
    fn flail_knight_war_chant_never_consecutive() {
        let mut ai = create_flail_knight_ai();
        let mut last = "";
        let mut wc_streak = 0u32;
        for seed in 0..200 {
            let id = ai.roll_move_seeded(seed).id;
            if id == "WAR_CHANT" && id == last {
                wc_streak += 1;
                assert!(
                    wc_streak == 0,
                    "WAR_CHANT repeated at seed {seed} (CannotRepeat broken)"
                );
            }
            last = id;
            ai.on_move_performed();
        }
    }

    #[test]
    fn mysterious_knight_starts_on_ram() {
        // Same state machine as FlailKnight; both share `RAM` initial.
        assert_eq!(create_mysterious_knight_ai().current_move().id, "RAM");
        assert_eq!(create_flail_knight_ai().current_move().id, "RAM");
    }

    #[test]
    fn living_shield_branch_swaps_on_ally_count() {
        use sts2_core::{Creature, CreatureUid, IntentHistory, MonsterId, MonsterKind};
        // SHIELD_SLAM_BRANCH(allies>0 → SHIELD_SLAM ; else → SMASH).
        // Walk one full cycle in each combat state.
        let mut combat = CombatState::default();
        let u1 = CreatureUid::new(1).expect("non-zero");
        let u2 = CreatureUid::new(2).expect("non-zero");
        let live = |id: CreatureUid| Creature {
            id: id.0,
            current_hp: 10,
            max_hp: 10,
            block: 0,
            powers: smallvec::SmallVec::new(),
            species: Some(MonsterKind::LivingShield),
            monster_id: MonsterId("LivingShield"),
            intent: None,
            intent_history: IntentHistory::default(),
            ai: None,
        };
        // Allies present: one Living Shield + one extra (alive) enemy.
        combat.enemy_uids.push(u1);
        combat.enemy_uids.push(u2);
        combat.creatures.push(live(u1));
        combat.creatures.push(live(u2));
        let mut ai = create_living_shield_ai();
        assert_eq!(ai.current_move().id, "SHIELD_SLAM");
        ai.on_move_performed();
        let nxt = ai.roll_move_with_combat_seeded(0, &combat).id;
        assert_eq!(
            nxt, "SHIELD_SLAM",
            "with allies present the branch returns to SHIELD_SLAM"
        );

        // No allies: only the Living Shield itself alive.
        combat.enemy_uids.clear();
        combat.enemy_uids.push(u1);
        let mut ai2 = create_living_shield_ai();
        ai2.on_move_performed();
        let nxt2 = ai2.roll_move_with_combat_seeded(0, &combat).id;
        assert_eq!(
            nxt2, "SMASH",
            "with no allies, the branch should fall through to SMASH"
        );
    }

    #[test]
    fn magi_knight_initial_is_first_power_shield() {
        let ai = create_magi_knight_ai();
        let mv = ai.current_move();
        assert_eq!(mv.id, "FIRST_POWER_SHIELD");
        assert_eq!(
            mv.intents.as_slice(),
            &[Intent::Attack { damage: 6 }, Intent::Defend { block: 5 }],
        );
    }

    #[test]
    fn fabricator_summon_effects_spawn_minion_bots() {
        use sts2_core::MonsterKind;
        let owner = CreatureUid::new(1).expect("nz");
        let mut state = CombatState::default();

        // FABRICATE: one defensive bot + one aggro bot, each a Minion.
        fabricator_fabricate_effect(&mut state, owner);
        assert_eq!(state.creatures.len(), 2, "FABRICATE spawns two bots");
        let kinds: Vec<MonsterKind> = state.creatures.iter().filter_map(|c| c.species).collect();
        assert!(
            kinds
                .iter()
                .any(|k| matches!(k, MonsterKind::Guardbot | MonsterKind::Noisebot)),
            "FABRICATE spawns a defensive bot, got {kinds:?}"
        );
        assert!(
            kinds
                .iter()
                .any(|k| matches!(k, MonsterKind::Zapbot | MonsterKind::Stabbot)),
            "FABRICATE spawns an aggro bot, got {kinds:?}"
        );
        let all_minions = state.creatures.iter().all(|c| {
            c.powers.iter().any(|pu| {
                state
                    .powers
                    .iter()
                    .any(|p| p.id == pu.0 && p.kind == PowerKind::Minion && p.amount == 1)
            })
        });
        assert!(all_minions, "each spawned bot carries Minion(1)");

        // FABRICATING_STRIKE: one more aggro bot.
        fabricator_fabricating_strike_effect(&mut state, owner);
        assert_eq!(
            state.creatures.len(),
            3,
            "FABRICATING_STRIKE spawns one aggro bot"
        );
    }

    #[test]
    fn fabricator_lastspawned_excludes_consecutive_same_pool() {
        use sts2_core::{Creature, CreatureUid, IntentHistory, MonsterId, MonsterKind};
        let owner = CreatureUid::new(1).expect("nz");
        let mut state = CombatState::default();
        state.creatures.push(Creature {
            id: owner.0,
            current_hp: 150,
            max_hp: 150,
            block: 0,
            powers: smallvec::SmallVec::new(),
            species: Some(MonsterKind::Fabricator),
            intent: None,
            intent_history: IntentHistory::default(),
            monster_id: MonsterId("Fabricator"),
            ai: Some(create_fabricator_ai()),
        });
        state.enemy_uids.push(owner);
        // The Fabricator sits in slot 2 of
        // `[bot1, bot2, fabricator, bot3, bot4]`; combat entry stamps that, and
        // the slot model needs it to place bots either side (GH #552).
        state.assign_encounter_slots(&[2]);

        let aggro = |k: MonsterKind| matches!(k, MonsterKind::Zapbot | MonsterKind::Stabbot);
        fabricator_fabricating_strike_effect(&mut state, owner);
        fabricator_fabricating_strike_effect(&mut state, owner);
        let spawned: Vec<MonsterKind> = state
            .creatures
            .iter()
            .filter_map(|c| c.species)
            .filter(|&k| aggro(k))
            .collect();
        assert_eq!(spawned.len(), 2, "two aggro bots spawned");
        assert_ne!(
            spawned[0], spawned[1],
            "_lastSpawned exclusion alternates consecutive aggro bots, got {spawned:?}"
        );
    }

    #[test]
    fn fabricator_bots_attack_at_deadly_damage_847() {
        use crate::monster_dispatch::MonsterSpawnArgs;
        use crate::monsters::test_util::{
            ai_move_intent, assert_ai_is_dispatcher_build, enemies_of_kind, SPAWN_ASC_MATRIX,
        };
        use sts2_core::monsters::Intent;
        use sts2_core::{Creature, CreatureUid, IntentHistory, MonsterId, MonsterKind};

        for (version, asc) in SPAWN_ASC_MATRIX {
            let owner = CreatureUid::new(1).expect("nz");
            let mut state = CombatState {
                ascension: asc,
                game_version: version,
                ..CombatState::default()
            };
            state.creatures.push(Creature {
                id: owner.0,
                current_hp: 150,
                max_hp: 150,
                block: 0,
                powers: smallvec::SmallVec::new(),
                species: Some(MonsterKind::Fabricator),
                intent: None,
                intent_history: IntentHistory::default(),
                monster_id: MonsterId("Fabricator"),
                ai: Some(create_fabricator_ai()),
            });
            state.enemy_uids.push(owner);
            state.assign_encounter_slots(&[2]);
            // Single-kind pools pin the pick.
            for kind in [
                MonsterKind::Zapbot,
                MonsterKind::Stabbot,
                MonsterKind::Guardbot,
                MonsterKind::Noisebot,
            ] {
                fabricator_spawn_bot(&mut state, owner, &[kind]);
            }
            let at = format!("A{asc} {version:?}");
            let deadly = asc >= 9;
            for (kind, move_id, want) in [
                (
                    MonsterKind::Zapbot,
                    "ZAP",
                    Some(Intent::Attack {
                        damage: if deadly { 15 } else { 14 },
                    }),
                ),
                (
                    MonsterKind::Stabbot,
                    "STAB",
                    Some(Intent::Attack {
                        damage: if deadly { 12 } else { 11 },
                    }),
                ),
                (MonsterKind::Guardbot, "GUARD", None),
                (MonsterKind::Noisebot, "NOISE", None),
            ] {
                let bots = enemies_of_kind(&state, kind);
                assert_eq!(bots.len(), 1, "{at}: one {kind:?}");
                if let Some(want) = want {
                    assert_eq!(
                        ai_move_intent(&state, bots[0], move_id),
                        want,
                        "{at}: {kind:?} {move_id}"
                    );
                }
                assert_ai_is_dispatcher_build(&state, bots[0], kind, MonsterSpawnArgs::None);
            }
        }
    }

    #[test]
    fn fabricator_refills_freed_lower_slot_ahead_of_surviving_bot() {
        use sts2_core::{Creature, CreatureUid, IntentHistory, MonsterId, MonsterKind};
        let owner = CreatureUid::new(1).expect("nz");
        let mut state = CombatState::default();
        state.creatures.push(Creature {
            id: owner.0,
            current_hp: 150,
            max_hp: 150,
            block: 0,
            powers: smallvec::SmallVec::new(),
            species: Some(MonsterKind::Fabricator),
            intent: None,
            intent_history: IntentHistory::default(),
            monster_id: MonsterId("Fabricator"),
            ai: Some(create_fabricator_ai()),
        });
        state.enemy_uids.push(owner);
        // The Fabricator sits in slot 2 of
        // `[bot1, bot2, fabricator, bot3, bot4]`; combat entry stamps that, and
        // the slot model needs it to place bots either side (GH #552).
        state.assign_encounter_slots(&[2]);

        // FabricateMove: one defensive bot (slot 0) + one aggro bot (slot 1),
        // both ahead of the Fabricator (slot 2). Living order:
        // [bot@slot0, bot@slot1, FABRICATOR].
        fabricator_fabricate_effect(&mut state, owner);
        let living: Vec<CreatureUid> = state
            .enemy_uids
            .iter()
            .copied()
            .filter(|u| {
                state
                    .creatures
                    .iter()
                    .any(|c| c.id == u.0 && c.current_hp > 0)
            })
            .collect();
        assert_eq!(living.len(), 3, "two bots + Fabricator alive");
        let (bot0, bot1) = (living[0], living[1]);
        assert_eq!(state.enemy_slot(bot0), Some(0));
        assert_eq!(state.enemy_slot(bot1), Some(1));

        // Kill the bot occupying the LOWER slot (slot 0).
        let idx0 = state
            .creatures
            .iter()
            .position(|c| c.id == bot0.0)
            .expect("bot0 present");
        state.creatures[idx0].current_hp = 0;

        // Spawn another bot; the freed slot 0 must be reused.
        let before: std::collections::HashSet<u32> =
            state.creatures.iter().map(|c| c.id.get()).collect();
        fabricator_spawn_bot(&mut state, owner, &FABRICATOR_DEFENSE);
        let new_uid = state
            .creatures
            .iter()
            .find(|c| !before.contains(&c.id.get()))
            .map(|c| CreatureUid(c.id))
            .expect("new bot spawned");

        assert_eq!(
            state.enemy_slot(new_uid),
            Some(0),
            "refilled bot reuses the freed lower slot 0"
        );
        let living_after: Vec<CreatureUid> = state
            .enemy_uids
            .iter()
            .copied()
            .filter(|u| {
                state
                    .creatures
                    .iter()
                    .any(|c| c.id == u.0 && c.current_hp > 0)
            })
            .collect();
        let pos_new = living_after
            .iter()
            .position(|&u| u == new_uid)
            .expect("new bot in living order");
        let pos_bot1 = living_after
            .iter()
            .position(|&u| u == bot1)
            .expect("surviving bot in living order");
        assert!(
            pos_new < pos_bot1,
            "refilled slot-0 bot must sort AHEAD of the surviving slot-1 bot, got {living_after:?}"
        );
    }

    #[test]
    fn fabricator_can_fabricate_gate_routes_to_disintegrate_when_full() {
        use sts2_core::MonsterKind;
        let mut combat = CombatState::default();
        // 1 alive enemy (the Fabricator stand-in) → can fabricate.
        combat.spawn_enemy(MonsterKind::Fabricator);
        assert!(
            fabricator_can_fabricate(&combat),
            "with <5 alive enemies the boss fabricates"
        );
        // Fill to 5 alive enemies → ally cap reached → DISINTEGRATE.
        for _ in 0..4 {
            combat.spawn_enemy(MonsterKind::Zapbot);
        }
        assert_eq!(combat.enemy_uids.len(), 5);
        assert!(
            !fabricator_can_fabricate(&combat),
            "with 5 alive enemies the boss must DISINTEGRATE instead"
        );
    }

    #[test]
    fn spectral_knight_hex_then_soul_slash_then_rand() {
        let mut ai = create_spectral_knight_ai();
        assert_eq!(ai.current_move().id, "HEX");
        ai.on_move_performed();
        assert_eq!(ai.roll_move_seeded(0).id, "SOUL_SLASH");
        ai.on_move_performed();
        // From RAND, both branches are valid SOUL_SLASH/SOUL_FLAME moves.
        let third = ai.roll_move_seeded(1).id;
        assert!(
            third == "SOUL_SLASH" || third == "SOUL_FLAME",
            "RAND must roll SOUL_SLASH or SOUL_FLAME, got {third}"
        );
    }

    /// Bead `sts2-rs-dpov`: post-rebaseline MechaKnight runs
    /// CHARGE once then loops FLAMETHROWER → WINDUP → HEAVY_CLEAVE
    /// → FLAMETHROWER → … (HEAVY_CLEAVE follows back to
    /// FLAMETHROWER, NOT to CHARGE). Replaces the pre-rebaseline
    /// STEEL_SLASH/MISSILE_SALVO/SHIELD_UP/OVERDRIVE_STRIKE chain.
    #[test]
    fn mecha_knight_charge_then_flamethrower_loop() {
        let mut ai = create_mecha_knight_ai();
        assert_eq!(
            run_three_moves(&mut ai),
            vec!["CHARGE", "FLAMETHROWER", "WINDUP"]
        );
        ai.on_move_performed();
        assert_eq!(ai.roll_move_seeded(0).id, "HEAVY_CLEAVE");
        // HEAVY_CLEAVE loops back to FLAMETHROWER (not CHARGE).
        ai.on_move_performed();
        assert_eq!(ai.roll_move_seeded(0).id, "FLAMETHROWER");
        // Continue the loop.
        ai.on_move_performed();
        assert_eq!(ai.roll_move_seeded(0).id, "WINDUP");
        ai.on_move_performed();
        assert_eq!(ai.roll_move_seeded(0).id, "HEAVY_CLEAVE");
    }

    #[test]
    fn mecha_knight_intent_payloads_match_csharp() {
        let mut ai = create_mecha_knight_ai();
        assert_eq!(
            ai.current_move().intents.as_slice(),
            &[Intent::Attack { damage: 25 }]
        );
        ai.on_move_performed();
        assert_eq!(
            ai.roll_move_seeded(0).intents.as_slice(),
            &[Intent::StatusCard]
        );
        ai.on_move_performed();
        assert_eq!(
            ai.roll_move_seeded(0).intents.as_slice(),
            &[
                Intent::Defend { block: 15 },
                Intent::Buff {
                    kind: PowerKind::Strength,
                    amount: 5
                }
            ]
        );
        ai.on_move_performed();
        assert_eq!(
            ai.roll_move_seeded(0).intents.as_slice(),
            &[Intent::Attack { damage: 35 }]
        );
    }

    #[test]
    fn osty_self_loop() {
        let mut ai = create_osty_ai();
        for _ in 0..5 {
            assert_eq!(ai.current_move().id, "HAUNT");
            ai.on_move_performed();
            ai.roll_move_seeded(0);
        }
    }

    #[test]
    fn soul_nexus_initial_soul_burn_then_rand_cannot_repeat() {
        let mut ai = create_soul_nexus_ai();
        assert_eq!(ai.current_move().id, "SOUL_BURN_MOVE");
        ai.on_move_performed();
        let mut last = "";
        for seed in 0..300 {
            let id = ai.roll_move_seeded(seed).id;
            assert_ne!(id, last, "CannotRepeat violation at seed {seed}");
            last = id;
            ai.on_move_performed();
        }
    }

    #[test]
    fn aeonglass_cycles_ebb_eye_lasers_increasing_intensity() {
        let mut ai = create_aeonglass_ai();
        let mut got = Vec::new();
        for _ in 0..4 {
            got.push(ai.roll_move_seeded(0).id);
            ai.on_move_performed();
        }
        assert_eq!(
            got,
            vec![
                "EBB_MOVE",
                "EYE_LASERS_MOVE",
                "INCREASING_INTENSITY_MOVE",
                "EBB_MOVE",
            ]
        );
    }

    #[test]
    fn aeonglass_move_intents_match_csharp_values() {
        let ai = create_aeonglass_ai();
        let intents = |id: &str| -> smallvec::SmallVec<[Intent; 4]> {
            match ai.states.get(id) {
                Some(MonsterState::Move(m)) => m.intents.clone(),
                _ => panic!("no move {id}"),
            }
        };
        assert_eq!(
            &intents("EBB_MOVE")[..],
            &[Intent::Attack { damage: 26 }, Intent::Defend { block: 33 }]
        );
        assert_eq!(
            &intents("EYE_LASERS_MOVE")[..],
            &[Intent::MultiAttack {
                damage: 11,
                hits: 2
            }]
        );
        assert!(matches!(
            intents("INCREASING_INTENSITY_MOVE")[0],
            Intent::StatusCard
        ));
    }

    #[test]
    fn aeonglass_ebb_gains_thirtythree_block_self() {
        use sts2_core::{CreatureUid, MonsterKind};
        let mut combat = combat_with_monster(MonsterKind::Aeonglass, "Aeonglass");
        aeonglass_ebb_effect(&mut combat, CreatureUid::new(1).expect("nz"));
        let block = combat
            .creatures
            .iter()
            .find(|c| c.id.get() == 1)
            .map_or(0, |c| c.block);
        assert_eq!(block, 33, "Ebb grants 33 block to self");
    }

    #[test]
    fn aeonglass_increasing_intensity_grows_strength_and_wither_level() {
        use sts2_core::cards::{CardId, VarKey};
        use sts2_core::{CombatState, MonsterKind};

        let mut state = CombatState::default();
        state.player.current_hp = 70;
        state.player.max_hp = 70;
        let _player = state.init_player_creature();
        let owner = state.spawn_enemy(MonsterKind::Aeonglass);
        state.set_creature_ai(owner, create_aeonglass_ai());

        let self_strength = |state: &CombatState| -> i32 {
            state
                .creatures
                .iter()
                .find(|c| c.id == owner.0)
                .map_or(0, |c| {
                    c.powers
                        .iter()
                        .filter_map(|p| state.powers.get_by_id(p.0))
                        .filter(|p| p.kind == PowerKind::Strength)
                        .map(|p| p.amount)
                        .sum()
                })
        };
        let wither_levels = |state: &CombatState| -> Vec<i32> {
            state
                .cards
                .iter()
                .filter(|c| c.card_id == CardId::Wither)
                .map(|c| c.combat_var(VarKey::WitherFakeUpgradeLevel))
                .collect()
        };

        // 1st INCREASING_INTENSITY: +Strength 3 (base 3 + AdditionalStrength 0);
        // 1 Wither (A0) added at FakeUpgrade level 1.
        aeonglass_increasing_intensity_effect(&mut state, owner);
        assert_eq!(self_strength(&state), 3);
        assert_eq!(wither_levels(&state), vec![1]);

        aeonglass_increasing_intensity_effect(&mut state, owner);
        assert_eq!(self_strength(&state), 7);
        let mut levels = wither_levels(&state);
        levels.sort_unstable();
        assert_eq!(levels, vec![2, 2], "both Withers synced to upgrade count 2");
    }

    #[test]
    fn aeonglass_nightmare_copies_add_current_intensity_to_saved_wither_level() {
        use sts2_core::cards::CardId;
        use sts2_core::{CombatState, MonsterKind};

        crate::cards::silent::install_pool();
        let mut state = CombatState::default();
        state.player.current_hp = 80;
        state.player.max_hp = 80;
        state.init_player_creature();
        let owner = state.spawn_enemy(MonsterKind::Aeonglass);
        state.set_creature_ai(owner, create_aeonglass_ai());

        aeonglass_increasing_intensity_effect(&mut state, owner);
        let wither = state.player.discard.pop().unwrap();
        state.player.hand.push(wither);
        let nightmare = sts2_core::card_effects::lookup(CardId::Nightmare).unwrap();
        let _ = nightmare(&mut state, None);
        state.player.discard.push(state.player.hand.pop().unwrap());

        // Nightmare saved level 1. Aeonglass reaches intensity 2 before the copies arrive.
        aeonglass_increasing_intensity_effect(&mut state, owner);
        sts2_core::hooks::dispatch_before_hand_draw_powers(&mut state);
        assert_eq!(state.player.hand.len(), 3);
        state.phase = sts2_core::CombatPhase::PlayerEndTurnPhaseOne;
        let _ = sts2_core::combat_loop::end_player_turn_phase_two(&mut state);
        assert_eq!(state.player.current_hp, 80 - 3 * 12);
    }

    #[test]
    fn queen_opens_with_puppet_strings_then_youre_mine_then_burn_bright() {
        let mut ai = create_queen_ai();
        assert_eq!(
            run_three_moves(&mut ai),
            vec![
                "PUPPET_STRINGS_MOVE",
                "YOURE_MINE_MOVE",
                "BURN_BRIGHT_FOR_ME_MOVE",
            ]
        );
    }

    #[test]
    fn igdhp_queen_puppet_strings_applies_chains_of_binding_three_to_player() {
        let mut state = CombatState::default();
        let owner = CreatureUid::new(1).expect("nz");
        super::queen_puppet_strings_effect(&mut state, owner);
        let amt = state
            .player
            .powers
            .iter()
            .filter_map(|puid| {
                state
                    .powers
                    .iter()
                    .find(|p| p.id == puid.0 && p.kind == PowerKind::ChainsOfBinding)
                    .map(|p| p.amount)
            })
            .sum::<i32>();
        assert_eq!(
            amt, 3,
            "PUPPET_STRINGS grants player ChainsOfBinding(3) — C# Queen.cs:156-161",
        );
    }

    #[test]
    fn queen_after_death_flips_counter_and_forces_enrage_when_in_burn_bright() {
        use std::num::NonZeroU32;

        use smallvec::SmallVec;
        use sts2_core::{Creature, CreatureUid, IntentHistory, MonsterId, PowerUid};

        let mut combat = CombatState::default();
        let queen_uid = CreatureUid(NonZeroU32::new(1).expect("nz"));
        let amalgam_uid = CreatureUid(NonZeroU32::new(2).expect("nz"));

        let mut queen_ai = create_queen_ai();
        // Walk the AI to BURN_BRIGHT_FOR_ME_MOVE so the listener's
        // `SetMoveImmediate` branch fires.
        assert_eq!(
            run_three_moves(&mut queen_ai),
            vec![
                "PUPPET_STRINGS_MOVE",
                "YOURE_MINE_MOVE",
                "BURN_BRIGHT_FOR_ME_MOVE",
            ]
        );
        assert_eq!(queen_ai.current_state_id(), "BURN_BRIGHT_FOR_ME_MOVE");
        assert_eq!(queen_ai.counter(), 0);

        combat.creatures.push(Creature {
            id: queen_uid.0,
            current_hp: 200,
            max_hp: 200,
            block: 0,
            powers: SmallVec::<[PowerUid; 8]>::new(),
            species: Some(sts2_core::MonsterKind::Queen),
            monster_id: MonsterId("Queen"),
            intent: None,
            intent_history: IntentHistory::default(),
            ai: Some(queen_ai),
        });
        combat.creatures.push(Creature {
            id: amalgam_uid.0,
            current_hp: 0,
            max_hp: 199,
            block: 0,
            powers: SmallVec::<[PowerUid; 8]>::new(),
            species: Some(sts2_core::MonsterKind::TorchHeadAmalgam),
            monster_id: MonsterId("TorchHeadAmalgam"),
            intent: None,
            intent_history: IntentHistory::default(),
            ai: None,
        });
        combat.enemy_uids.push(queen_uid);
        combat.enemy_uids.push(amalgam_uid);

        super::queen_after_death(&mut combat, amalgam_uid, queen_uid);

        let queen = combat
            .creatures
            .iter()
            .find(|c| c.id == queen_uid.0)
            .expect("queen present");
        let ai = queen.ai.as_ref().expect("queen has ai");
        assert_eq!(ai.counter(), 1, "HasAmalgamDied counter flips to 1");
        assert_eq!(
            ai.forced_next_state(),
            Some("ENRAGE_MOVE"),
            "BURN_BRIGHT → ENRAGE short-circuit",
        );
    }

    #[test]
    fn queen_stun_resumes_the_move_selected_before_the_amalgam_died() {
        use sts2_core::MonsterKind;

        let mut combat = CombatState::default();
        let queen = push_enemy(&mut combat, 1, MonsterKind::Queen, 400);
        let amalgam = push_enemy(&mut combat, 2, MonsterKind::TorchHeadAmalgam, 0);
        let mut ai = create_queen_ai();
        ai.set_owner(queen);
        run_three_moves(&mut ai);
        combat.set_creature_ai(queen, ai);
        queen_after_death(&mut combat, amalgam, queen);

        let mut ai = combat.creatures[0].ai.take().unwrap();
        let advance = |ai: &mut MonsterAi| {
            ai.on_move_performed();
            ai.roll_move_with_combat_seeded(0, &combat).id
        };
        assert_eq!(ai.current_state_id(), "ENRAGE_MOVE");
        assert_eq!(advance(&mut ai.clone()), "OFF_WITH_YOUR_HEAD_MOVE");

        assert!(ai.stun_generic());
        assert_eq!(advance(&mut ai), "BURN_BRIGHT_FOR_ME_MOVE");
        assert_eq!(advance(&mut ai), "OFF_WITH_YOUR_HEAD_MOVE");
        assert_eq!(advance(&mut ai), "EXECUTION_MOVE");
        assert_eq!(advance(&mut ai), "ENRAGE_MOVE");

        // A regularly scheduled Enrage resumes as usual.
        assert!(ai.stun_generic());
        assert_eq!(advance(&mut ai), "ENRAGE_MOVE");
    }

    #[test]
    fn queen_after_death_ignores_non_amalgam_deaths() {
        use std::num::NonZeroU32;

        use smallvec::SmallVec;
        use sts2_core::{Creature, CreatureUid, IntentHistory, MonsterId, PowerUid};

        let mut combat = CombatState::default();
        let queen_uid = CreatureUid(NonZeroU32::new(1).expect("nz"));
        let other_uid = CreatureUid(NonZeroU32::new(2).expect("nz"));

        let queen_ai = create_queen_ai();
        combat.creatures.push(Creature {
            id: queen_uid.0,
            current_hp: 200,
            max_hp: 200,
            block: 0,
            powers: SmallVec::<[PowerUid; 8]>::new(),
            species: Some(sts2_core::MonsterKind::Queen),
            monster_id: MonsterId("Queen"),
            intent: None,
            intent_history: IntentHistory::default(),
            ai: Some(queen_ai),
        });
        combat.creatures.push(Creature {
            id: other_uid.0,
            current_hp: 0,
            max_hp: 30,
            block: 0,
            powers: SmallVec::<[PowerUid; 8]>::new(),
            species: Some(sts2_core::MonsterKind::FrogKnight),
            monster_id: MonsterId("FrogKnight"),
            intent: None,
            intent_history: IntentHistory::default(),
            ai: None,
        });

        super::queen_after_death(&mut combat, other_uid, queen_uid);

        let queen = combat
            .creatures
            .iter()
            .find(|c| c.id == queen_uid.0)
            .expect("queen present");
        let ai = queen.ai.as_ref().expect("queen has ai");
        assert_eq!(ai.counter(), 0, "counter unchanged for non-Amalgam death");
        assert_eq!(ai.forced_next_state(), None, "no forced override");
    }

    #[test]
    fn soul_nexus_intents_match_c_sharp_payloads() {
        let ai = create_soul_nexus_ai();
        let cases = [
            ("SOUL_BURN_MOVE", &[Intent::Attack { damage: 29 }][..]),
            (
                "MAELSTROM_MOVE",
                &[Intent::MultiAttack { damage: 6, hits: 4 }][..],
            ),
            (
                "DRAIN_LIFE_MOVE",
                &[Intent::Attack { damage: 18 }, Intent::DebuffStrong][..],
            ),
        ];
        for (id, expected) in cases {
            let m = ai.states.get(id).expect("state present");
            match m {
                sts2_core::monster_ai::MonsterState::Move(mv) => {
                    assert_eq!(mv.intents.as_slice(), expected, "{id} intents");
                }
                _ => panic!("{id} must be a MoveState"),
            }
        }
    }

    // ────────────────────────────────────────────────────────────────────
    // Telegraph-only Buff/Debuff effect_fn tests (bead sts2-rs-pdsdl)
    // ────────────────────────────────────────────────────────────────────

    /// Builds a single-monster combat with the monster at uid=1 and
    /// returns it for self-buff assertions.
    fn combat_with_monster(kind: sts2_core::MonsterKind, id: &'static str) -> CombatState {
        use std::num::NonZeroU32;

        use smallvec::SmallVec;
        use sts2_core::{Creature, CreatureUid, IntentHistory, MonsterId, PowerUid};

        let mut combat = CombatState::default();
        let owner_raw = NonZeroU32::new(1).expect("nz");
        combat.creatures.push(Creature {
            id: owner_raw,
            current_hp: 100,
            max_hp: 100,
            block: 0,
            powers: SmallVec::<[PowerUid; 8]>::new(),
            species: Some(kind),
            monster_id: MonsterId(id),
            intent: None,
            intent_history: IntentHistory::default(),
            ai: None,
        });
        combat.enemy_uids.push(CreatureUid(owner_raw));
        combat
    }

    fn self_power(state: &CombatState, kind: PowerKind) -> i32 {
        let owner_raw = std::num::NonZeroU32::new(1).expect("nz");
        let creature = state
            .creatures
            .iter()
            .find(|c| c.id == owner_raw)
            .expect("monster present");
        creature
            .powers
            .iter()
            .filter_map(|puid| {
                state
                    .powers
                    .iter()
                    .find(|p| p.id == puid.0 && p.kind == kind)
            })
            .map(|p| p.amount)
            .sum()
    }

    fn player_power(state: &CombatState, kind: PowerKind) -> i32 {
        state
            .player
            .powers
            .iter()
            .filter_map(|puid| {
                state
                    .powers
                    .iter()
                    .find(|p| p.id == puid.0 && p.kind == kind)
                    .map(|p| p.amount)
            })
            .sum()
    }

    fn stock_amount(state: &CombatState, uid: sts2_core::CreatureUid) -> i32 {
        state
            .creatures
            .iter()
            .find(|c| c.id == uid.0)
            .and_then(|c| {
                c.powers.iter().find_map(|puid| {
                    state
                        .powers
                        .iter()
                        .find(|p| p.id == puid.0 && p.kind == PowerKind::Stock)
                        .map(|p| p.amount)
                })
            })
            .unwrap_or(0)
    }

    /// The respawned Axebot after a bot carrying `dead_stock` Stock dies.
    fn axebot_respawn(
        version: sts2_core::GameVersion,
        dead_stock: i32,
        seed: i32,
    ) -> sts2_core::Creature {
        use sts2_core::card_effects::apply_power_to_creature;
        use sts2_core::{CreatureUid, MonsterKind};
        let mut combat = combat_with_monster(MonsterKind::Axebot, "Axebot");
        combat.game_version = version;
        combat.run_rng = sts2_core::run_rng_set::RunRngSet::new(seed);
        let dead = CreatureUid::new(1).expect("nz");
        apply_power_to_creature(&mut combat, dead, PowerKind::Stock, dead_stock);
        if let Some(c) = combat.creatures.iter_mut().find(|c| c.id == dead.0) {
            c.current_hp = 0;
        }
        axebot_stock_after_death(&mut combat, dead);
        combat
            .creatures
            .iter()
            .find(|c| c.id != dead.0 && c.current_hp > 0)
            .cloned()
            .expect("respawn present")
    }

    #[test]
    fn axebot_respawn_hp_is_the_plain_band() {
        for seed in 0..60 {
            for stock in [2, 1] {
                let c = axebot_respawn(sts2_core::GameVersion::V0_107_1, stock, seed);
                assert!((70..=78).contains(&c.max_hp), "stock {stock}: {}", c.max_hp);
            }
        }
    }

    #[test]
    fn axebot_respawn_hp_carries_respawn_bonus_v0111() {
        let v = sts2_core::GameVersion::V0_111_0;
        for seed in 0..60 {
            let first = axebot_respawn(v, 2, seed);
            assert!(
                (80..=88).contains(&first.max_hp),
                "1st respawn {}",
                first.max_hp
            );
            assert_eq!(first.current_hp, first.max_hp);
            let second = axebot_respawn(v, 1, seed);
            assert!(
                (90..=98).contains(&second.max_hp),
                "2nd respawn {}",
                second.max_hp
            );
        }
        let ai = axebot_respawn(v, 2, 0).ai.expect("respawn AI");
        assert_eq!(ai.current_move().id, "BOOT_UP");
        let head = |id: &str| match ai.states.get(id) {
            Some(sts2_core::monster_ai::MonsterState::Move(m)) => m.intents.first().copied(),
            _ => None,
        };
        assert_eq!(
            head("ONE_TWO"),
            Some(Intent::MultiAttack {
                damage: 10,
                hits: 2
            })
        );
        assert_eq!(head("HAMMER_UPPERCUT"), Some(Intent::Attack { damage: 14 }));
    }

    #[test]
    fn axebot_stock_death_respawns_fresh_bot_with_decremented_stock() {
        use sts2_core::card_effects::apply_power_to_creature;
        use sts2_core::{CreatureUid, MonsterKind};

        let mut combat = combat_with_monster(MonsterKind::Axebot, "Axebot");
        let dead = CreatureUid::new(1).expect("nz");
        apply_power_to_creature(&mut combat, dead, PowerKind::Stock, 2);
        assert_eq!(stock_amount(&combat, dead), 2);
        if let Some(c) = combat.creatures.iter_mut().find(|c| c.id == dead.0) {
            c.current_hp = 0;
        }

        axebot_stock_after_death(&mut combat, dead);

        // The dead bot's Stock is consumed (zeroed by the per-death fire path
        // is the engine's job; the handler itself leaves the dead bot a
        // corpse) and a NEW live Axebot now exists.
        let live: Vec<_> = combat
            .enemy_uids
            .iter()
            .filter(|u| {
                combat.creatures.iter().any(|c| {
                    c.id == u.0 && c.current_hp > 0 && c.species == Some(MonsterKind::Axebot)
                })
            })
            .copied()
            .collect();
        assert_eq!(live.len(), 1, "exactly one live Axebot respawned");
        let new_uid = live[0];
        assert_ne!(
            new_uid.0, dead.0,
            "respawn is a NEW creature, not the corpse"
        );
        assert_eq!(
            stock_amount(&combat, new_uid),
            1,
            "respawn's Stock is decremented (2 -> 1)"
        );
        // Respawn is full-HP (fresh roll in [70,78] — `…wb8lk.11` v0.107.1 HP).
        let new_c = combat
            .creatures
            .iter()
            .find(|c| c.id == new_uid.0)
            .expect("respawn present");
        assert!(
            (70..=78).contains(&new_c.current_hp) && new_c.current_hp == new_c.max_hp,
            "respawn is at full fresh HP in the Axebot range, got {}",
            new_c.current_hp
        );
        // Respawn opens on BOOT_UP (telegraphed Defend 10).
        assert_eq!(
            new_c.intent,
            Some(sts2_core::monsters::Intent::Defend { block: 10 }),
            "respawn telegraphs BOOT_UP's Defend(10)"
        );
        let ai = new_c.ai.as_ref().expect("respawn has an AI");
        assert_eq!(ai.current_move().id, "BOOT_UP", "respawn opens on BOOT_UP");
        // Respawn occupies the dead bot's slot index (0).
        assert_eq!(
            combat.enemy_uids.iter().position(|u| u.0 == new_uid.0),
            Some(0),
            "respawn lands at the dead bot's slot"
        );
    }

    #[test]
    fn axebot_respawn_scales_at_a9_on_both_builds_847() {
        use crate::monster_dispatch::MonsterSpawnArgs;
        use crate::monsters::test_util::{
            ai_move_intent, assert_ai_is_dispatcher_build_with, SPAWN_ASC_MATRIX,
        };
        use sts2_core::card_effects::apply_power_to_creature;
        use sts2_core::monsters::Intent;
        use sts2_core::{CreatureUid, GameVersion, MonsterKind};

        for (version, asc) in SPAWN_ASC_MATRIX {
            let mut combat = combat_with_monster(MonsterKind::Axebot, "Axebot");
            combat.ascension = asc;
            combat.game_version = version;
            combat.side = sts2_core::Side::Player;
            let dead = CreatureUid::new(1).expect("nz");
            apply_power_to_creature(&mut combat, dead, PowerKind::Stock, 2);
            if let Some(c) = combat.creatures.iter_mut().find(|c| c.id == dead.0) {
                c.current_hp = 0;
            }
            axebot_stock_after_death(&mut combat, dead);

            let live: Vec<_> = combat
                .enemy_uids
                .iter()
                .copied()
                .filter(|u| {
                    combat.creatures.iter().any(|c| {
                        c.id == u.0 && c.current_hp > 0 && c.species == Some(MonsterKind::Axebot)
                    })
                })
                .collect();
            assert_eq!(live.len(), 1, "A{asc} {version:?}: one respawn");
            let bot = live[0];

            let deadly = asc >= 9;
            let (block, one_two, uppercut) = match (version, deadly) {
                (GameVersion::V0_107_1, false) => (10, 9, 12),
                (GameVersion::V0_107_1, true) => (15, 10, 14),
                (_, false) => (10, 10, 14),
                (_, true) => (15, 11, 18),
            };
            let at = format!("A{asc} {version:?}");
            assert_eq!(
                ai_move_intent(&combat, bot, "BOOT_UP"),
                Intent::Defend { block },
                "{at}: BOOT_UP"
            );
            assert_eq!(
                ai_move_intent(&combat, bot, "ONE_TWO"),
                Intent::MultiAttack {
                    damage: one_two,
                    hits: 2
                },
                "{at}: ONE_TWO"
            );
            assert_eq!(
                ai_move_intent(&combat, bot, "HAMMER_UPPERCUT"),
                Intent::Attack { damage: uppercut },
                "{at}: HAMMER_UPPERCUT"
            );
            // BOOT_UP's Strength is `BootUpStrGain (4/3) * (2 - StockAmount)`
            // and this respawn has stock 1; the death effect re-telegraphs
            // it (GH #893), the dispatcher build carries the factory 0.
            let boot_up_str = if deadly { 4 } else { 3 };
            assert_ai_is_dispatcher_build_with(
                &combat,
                bot,
                MonsterKind::Axebot,
                MonsterSpawnArgs::Axebot {
                    start_with_boot_up: true,
                },
                |ai| ai.set_buff_amount("BOOT_UP", PowerKind::Strength, boot_up_str),
            );
            // A player-turn respawn telegraphs BOOT_UP at once — the block
            // the player sees, and the block `perform_intent` grants.
            let c = combat.creatures.iter().find(|c| c.id == bot.0).unwrap();
            assert_eq!(c.intent, Some(Intent::Defend { block }), "{at}: telegraph");
        }
    }

    #[test]
    fn ruined_helmet_doubles_strength_returned_by_the_lost_once() {
        use sts2_core::card_effects::apply_power_to_creature;
        use sts2_core::{MonsterKind, Relic, RelicKind};

        sts2_core::relic_effects::install_default_registry();
        let mut combat = combat_with_monster(MonsterKind::TheLost, "TheLost");
        let lost = combat.enemy_uids[0];
        combat.player.current_hp = 80;
        combat.player.max_hp = 80;
        let player = combat.init_player_creature();
        combat.relics.push(Relic {
            id: std::num::NonZeroU32::new(1).unwrap(),
            kind: RelicKind::RuinedHelmet,
            counter: 0,
            is_wax: false,
            is_melted: false,
        });
        apply_power_to_creature(&mut combat, lost, PowerKind::PossessStrength, 1);
        the_lost_debilitating_smog_effect(&mut combat, lost);
        assert_eq!(player_power(&combat, PowerKind::Strength), -2);
        combat.creatures[0].current_hp = 0;
        possess_strength_after_death(&mut combat, lost);
        assert_eq!(player_power(&combat, PowerKind::Strength), 2);
        apply_power_to_creature(&mut combat, player, PowerKind::Strength, 1);
        assert_eq!(player_power(&combat, PowerKind::Strength), 3);
    }

    #[test]
    fn the_lost_possess_strength_restored_to_player_on_death() {
        use sts2_core::card_effects::apply_power_to_creature;
        use sts2_core::{CreatureUid, MonsterKind};

        let mut combat = combat_with_monster(MonsterKind::TheLost, "TheLost");
        let lost = CreatureUid::new(1).expect("nz");
        apply_power_to_creature(&mut combat, lost, PowerKind::PossessStrength, 1);

        the_lost_debilitating_smog_effect(&mut combat, lost);
        the_lost_debilitating_smog_effect(&mut combat, lost);
        assert_eq!(
            player_power(&combat, PowerKind::Strength),
            -4,
            "two DEBILITATING_SMOG casts steal 4 Strength from the player"
        );
        assert_eq!(
            possess_stolen_total(&combat, lost, PowerKind::PossessStrength),
            4,
            "the steal accumulates in PossessStrength's counter"
        );

        if let Some(c) = combat.creatures.iter_mut().find(|c| c.id == lost.0) {
            c.current_hp = 0;
        }
        possess_strength_after_death(&mut combat, lost);

        assert_eq!(
            player_power(&combat, PowerKind::Strength),
            0,
            "death restores the stolen Strength (net 0)"
        );
        assert!(
            !combat.player.powers.iter().any(|u| combat
                .powers
                .iter()
                .any(|p| p.id == u.0 && p.kind == PowerKind::Strength)),
            "the net-zero Strength instance is removed (ShouldRemoveDueToAmount)"
        );
    }

    #[test]
    fn axebot_stock_death_during_enemy_turn_leaves_intent_unset() {
        use sts2_core::card_effects::apply_power_to_creature;
        use sts2_core::{CreatureUid, MonsterKind, Side};

        let mut combat = combat_with_monster(MonsterKind::Axebot, "Axebot");
        // Simulate the poison death happening DURING the enemy turn.
        combat.side = Side::Enemy;
        let dead = CreatureUid::new(1).expect("nz");
        apply_power_to_creature(&mut combat, dead, PowerKind::Stock, 2);
        if let Some(c) = combat.creatures.iter_mut().find(|c| c.id == dead.0) {
            c.current_hp = 0;
        }

        axebot_stock_after_death(&mut combat, dead);

        let new_uid = combat
            .enemy_uids
            .iter()
            .find(|u| {
                combat.creatures.iter().any(|c| {
                    c.id == u.0 && c.current_hp > 0 && c.species == Some(MonsterKind::Axebot)
                })
            })
            .copied()
            .expect("a fresh Axebot respawned");
        let new_c = combat
            .creatures
            .iter()
            .find(|c| c.id == new_uid.0)
            .expect("respawn present");
        // Suppressed this turn: no intent, so `enemy_turn_exec`'s
        // `creature.intent`-filter excludes it (mirrors SpawnedThisTurn).
        assert_eq!(
            new_c.intent, None,
            "enemy-turn respawn sits out this turn — intent stays None"
        );
        // But the AI is wired and opens on BOOT_UP, so the end-of-turn re-roll
        // will telegraph it for the FOLLOWING enemy turn.
        let ai = new_c.ai.as_ref().expect("respawn has an AI");
        assert_eq!(
            ai.current_move().id,
            "BOOT_UP",
            "respawn's AI still opens on BOOT_UP for the next-turn roll"
        );
    }

    #[test]
    fn axebot_stock_zero_does_not_respawn() {
        use sts2_core::card_effects::apply_power_to_creature;
        use sts2_core::{CreatureUid, MonsterKind};

        let mut combat = combat_with_monster(MonsterKind::Axebot, "Axebot");
        let dead = CreatureUid::new(1).expect("nz");
        // No Stock applied at all → amount 0.
        let _ = apply_power_to_creature; // keep import used
        if let Some(c) = combat.creatures.iter_mut().find(|c| c.id == dead.0) {
            c.current_hp = 0;
        }
        let before = combat.enemy_uids.len();
        axebot_stock_after_death(&mut combat, dead);
        assert_eq!(
            combat.enemy_uids.len(),
            before,
            "no respawn when the dead bot has no Stock"
        );
    }

    /// Push an Axebot with independent `current_hp` / `max_hp` (the shared
    /// `push_enemy` clamps `max_hp` to `current_hp.max(1)`, which can't model
    /// a corpse whose `max_hp` lands in the respawn HP range). Used by the
    /// `axebot_stock_after_death` taken-set tests below.
    fn push_axebot_hp(
        combat: &mut CombatState,
        id: u32,
        current_hp: i32,
        max_hp: i32,
    ) -> sts2_core::CreatureUid {
        use std::num::NonZeroU32;

        use smallvec::SmallVec;
        use sts2_core::{Creature, CreatureUid, IntentHistory, MonsterId, MonsterKind, PowerUid};

        let raw = NonZeroU32::new(id).expect("nz");
        combat.creatures.push(Creature {
            id: raw,
            current_hp,
            max_hp,
            block: 0,
            powers: SmallVec::<[PowerUid; 8]>::new(),
            species: Some(MonsterKind::Axebot),
            monster_id: MonsterId("Axebot"),
            intent: None,
            intent_history: IntentHistory::default(),
            ai: None,
        });
        let uid = CreatureUid(raw);
        combat.enemy_uids.push(uid);
        uid
    }

    fn creature_max_hp(state: &CombatState, uid: sts2_core::CreatureUid) -> i32 {
        state
            .creatures
            .iter()
            .find(|c| c.id == uid.0)
            .map_or(0, |c| c.max_hp)
    }

    #[test]
    fn axebot_respawn_taken_set_excludes_corpses_and_keeps_alive_plus_owner() {
        use sts2_core::card_effects::apply_power_to_creature;
        use sts2_core::{CreatureUid, MonsterKind};

        let mut combat = combat_with_monster(MonsterKind::Axebot, "Axebot");
        let owner = CreatureUid::new(1).expect("nz");
        if let Some(c) = combat.creatures.iter_mut().find(|c| c.id == owner.0) {
            c.max_hp = 100;
        }
        apply_power_to_creature(&mut combat, owner, PowerKind::Stock, 2);
        if let Some(c) = combat.creatures.iter_mut().find(|c| c.id == owner.0) {
            c.current_hp = 0;
        }
        // `…wb8lk.11`: v0.107.1 Axebot HP range is [70,78]. Eight ALIVE
        // siblings fill 70..77, and a CORPSE sits at 78.
        push_axebot_hp(&mut combat, 2, 50, 70);
        push_axebot_hp(&mut combat, 3, 50, 71);
        push_axebot_hp(&mut combat, 4, 50, 72);
        push_axebot_hp(&mut combat, 5, 50, 73);
        push_axebot_hp(&mut combat, 6, 50, 74);
        push_axebot_hp(&mut combat, 7, 50, 75);
        push_axebot_hp(&mut combat, 8, 50, 76);
        push_axebot_hp(&mut combat, 9, 50, 77);
        let corpse = push_axebot_hp(&mut combat, 10, 0, 78);
        assert_eq!(creature_max_hp(&combat, corpse), 78);

        let before: std::collections::HashSet<u32> =
            combat.creatures.iter().map(|c| c.id.get()).collect();
        axebot_stock_after_death(&mut combat, owner);
        let respawn = combat
            .creatures
            .iter()
            .find(|c| !before.contains(&c.id.get()))
            .map(|c| CreatureUid(c.id))
            .expect("a respawn was created");

        assert_eq!(
            creature_max_hp(&combat, respawn),
            78,
            "respawn rolls the only candidate (78) left after excluding the eight \
             alive siblings; corpse max_hp 78 must NOT enter `taken`"
        );
    }

    #[test]
    fn axebot_respawn_reads_stock_not_other_powers() {
        use sts2_core::card_effects::apply_power_to_creature;
        use sts2_core::{CreatureUid, MonsterKind};

        let mut combat = combat_with_monster(MonsterKind::Axebot, "Axebot");
        let owner = CreatureUid::new(1).expect("nz");
        // Strength FIRST so it precedes the Stock record in `state.powers`.
        apply_power_to_creature(&mut combat, owner, PowerKind::Strength, 7);
        apply_power_to_creature(&mut combat, owner, PowerKind::Stock, 2);
        if let Some(c) = combat.creatures.iter_mut().find(|c| c.id == owner.0) {
            c.current_hp = 0;
        }

        let before: std::collections::HashSet<u32> =
            combat.creatures.iter().map(|c| c.id.get()).collect();
        axebot_stock_after_death(&mut combat, owner);
        let respawn = combat
            .creatures
            .iter()
            .find(|c| {
                !before.contains(&c.id.get())
                    && c.current_hp > 0
                    && c.species == Some(MonsterKind::Axebot)
            })
            .map(|c| CreatureUid(c.id))
            .expect("a respawn was created");

        assert_eq!(
            stock_amount(&combat, respawn),
            1,
            "respawn Stock = dead Stock(2) - 1; reading Strength(7) would yield 6"
        );
    }

    #[test]
    fn axebot_respawn_zero_stock_removes_power_record_and_uid() {
        use sts2_core::card_effects::apply_power_to_creature;
        use sts2_core::{CreatureUid, MonsterKind};

        let mut combat = combat_with_monster(MonsterKind::Axebot, "Axebot");
        let owner = CreatureUid::new(1).expect("nz");
        apply_power_to_creature(&mut combat, owner, PowerKind::Stock, 1);
        if let Some(c) = combat.creatures.iter_mut().find(|c| c.id == owner.0) {
            c.current_hp = 0;
        }

        let before: std::collections::HashSet<u32> =
            combat.creatures.iter().map(|c| c.id.get()).collect();
        axebot_stock_after_death(&mut combat, owner);
        let respawn = combat
            .creatures
            .iter()
            .find(|c| {
                !before.contains(&c.id.get())
                    && c.current_hp > 0
                    && c.species == Some(MonsterKind::Axebot)
            })
            .expect("a respawn was created");

        assert!(
            respawn.powers.is_empty(),
            "zero-stock respawn must hold NO power uids, got {:?}",
            respawn.powers
        );
        let stock_records: Vec<i32> = combat
            .powers
            .iter()
            .filter(|p| p.kind == PowerKind::Stock)
            .map(|p| p.amount)
            .collect();
        assert_eq!(
            stock_records,
            vec![1],
            "only the dying owner's Stock(1) record survives; the respawn's \
             auto-applied Stock(2) record must be removed (not retained)"
        );
    }

    #[test]
    fn axebot_boot_up_strength_scales_with_respawn_stock() {
        use sts2_core::card_effects::apply_power_to_creature;
        use sts2_core::{CreatureUid, MonsterKind, PowerKind};

        let strength = |combat: &CombatState, owner: CreatureUid| -> i32 {
            combat
                .creatures
                .iter()
                .find(|c| c.id == owner.0)
                .and_then(|c| {
                    c.powers.iter().find_map(|puid| {
                        combat
                            .powers
                            .iter()
                            .find(|p| p.id == puid.0 && p.kind == PowerKind::Strength)
                            .map(|p| p.amount)
                    })
                })
                .unwrap_or(0)
        };

        let mut combat = combat_with_monster(MonsterKind::Axebot, "Axebot");
        let owner = CreatureUid::new(1).expect("nz");
        apply_power_to_creature(&mut combat, owner, PowerKind::Stock, 1);
        axebot_boot_up_effect(&mut combat, owner);
        assert_eq!(
            strength(&combat, owner),
            3,
            "Stock(1) respawn BOOT_UP grants 3 * (2 - 1) = 3 Strength"
        );

        // 2nd respawn: NO StockPower (stock 0) → 3 * (2 - 0) = 6 Strength.
        let mut combat = combat_with_monster(MonsterKind::Axebot, "Axebot");
        let owner = CreatureUid::new(1).expect("nz");
        axebot_boot_up_effect(&mut combat, owner);
        assert_eq!(
            strength(&combat, owner),
            6,
            "stock-0 respawn (no StockPower) BOOT_UP grants 3 * (2 - 0) = 6 Strength"
        );
    }

    #[test]
    fn fabricator_reads_lastspawned_from_owner() {
        use sts2_core::{Creature, CreatureUid, IntentHistory, MonsterId, MonsterKind};

        let owner = CreatureUid::new(1).expect("nz");
        let mut state = CombatState::default();
        let mut fab_ai = create_fabricator_ai();
        fab_ai.set_counter(2); // last spawned = Stabbot (code 2)
        state.creatures.push(Creature {
            id: owner.0,
            current_hp: 150,
            max_hp: 150,
            block: 0,
            powers: smallvec::SmallVec::new(),
            species: Some(MonsterKind::Fabricator),
            intent: None,
            intent_history: IntentHistory::default(),
            monster_id: MonsterId("Fabricator"),
            ai: Some(fab_ai),
        });
        state.enemy_uids.push(owner);
        // The Fabricator sits in slot 2 of
        // `[bot1, bot2, fabricator, bot3, bot4]`; combat entry stamps that, and
        // the slot model needs it to place bots either side (GH #552).
        state.assign_encounter_slots(&[2]);
        // A dummy non-owner enemy (no counter → reads as 0) sits ahead of the
        // spawn so a `!=` read latches onto IT instead of the Fabricator.
        let dummy = push_enemy(&mut state, 2, MonsterKind::Zapbot, 30);
        let _ = dummy;

        let before: std::collections::HashSet<u32> =
            state.creatures.iter().map(|c| c.id.get()).collect();
        fabricator_spawn_bot(&mut state, owner, &FABRICATOR_AGGRO);
        let spawned = state
            .creatures
            .iter()
            .find(|c| !before.contains(&c.id.get()))
            .and_then(|c| c.species)
            .expect("a bot spawned");

        assert_eq!(
            spawned,
            MonsterKind::Zapbot,
            "excluding the owner's last-spawned code 2 leaves only Zapbot"
        );
    }

    /// `fabricator_spawn_bot` records the just-spawned bot's code as
    /// `_lastSpawned` on the OWNER's AI (`position(|c| c.id == owner.0)`, line
    /// 1282). With `!=` it writes the counter onto the first NON-owner creature,
    /// leaving the Fabricator's counter stale.
    ///
    /// Fixture: Fabricator counter 0; a dummy non-owner enemy sits ahead of the
    /// spawn. One AGGRO spawn rolls Zapbot (code 1) under v0.107.1 MegaRandom
    /// (was Stabbot=2 under v0.103.2). Correct stamps 1 on the Fabricator's AI;
    /// under `!=` the Fabricator keeps 0 (the dummy is stamped instead).
    /// Asserting the Fabricator's counter == 1 distinguishes them.
    #[test]
    fn fabricator_records_lastspawned_on_owner() {
        use sts2_core::{Creature, CreatureUid, IntentHistory, MonsterId, MonsterKind};

        let owner = CreatureUid::new(1).expect("nz");
        let mut state = CombatState::default();
        state.creatures.push(Creature {
            id: owner.0,
            current_hp: 150,
            max_hp: 150,
            block: 0,
            powers: smallvec::SmallVec::new(),
            species: Some(MonsterKind::Fabricator),
            intent: None,
            intent_history: IntentHistory::default(),
            monster_id: MonsterId("Fabricator"),
            ai: Some(create_fabricator_ai()),
        });
        state.enemy_uids.push(owner);
        // The Fabricator sits in slot 2 of
        // `[bot1, bot2, fabricator, bot3, bot4]`; combat entry stamps that, and
        // the slot model needs it to place bots either side (GH #552).
        state.assign_encounter_slots(&[2]);
        // Dummy non-owner enemy WITH an AI carrying a sentinel counter, so a
        // mis-targeted write is observable (and doesn't read back as the
        // Fabricator's value).
        let mut dummy = Creature {
            id: std::num::NonZeroU32::new(2).expect("nz"),
            current_hp: 30,
            max_hp: 30,
            block: 0,
            powers: smallvec::SmallVec::new(),
            species: Some(MonsterKind::Zapbot),
            intent: None,
            intent_history: IntentHistory::default(),
            monster_id: MonsterId("Zapbot"),
            ai: Some(create_zapbot_ai()),
        };
        if let Some(ai) = dummy.ai.as_mut() {
            ai.set_counter(99);
        }
        state.creatures.push(dummy);
        state
            .enemy_uids
            .push(CreatureUid(std::num::NonZeroU32::new(2).expect("nz")));

        fabricator_spawn_bot(&mut state, owner, &FABRICATOR_AGGRO);

        // The first AGGRO spawn (no prior exclusion) rolls Zapbot (code 1).
        let fab_counter = state
            .creatures
            .iter()
            .find(|c| c.id == owner.0)
            .and_then(|c| c.ai.as_ref().map(sts2_core::monster_ai::MonsterAi::counter))
            .expect("fabricator has an AI counter");
        assert_eq!(
            fab_counter, 1,
            "the spawned bot's code (Zapbot = 1) is recorded on the OWNER's AI"
        );
    }

    /// `fabricator_spawn_bot`'s insert-position scan uses `key > slot` (line
    /// 1274) so the new bot sorts AHEAD of living enemies in HIGHER slots and
    /// BEHIND those in equal-or-lower slots. The `>`-vs-`>=` distinction only
    /// bites when a LIVING enemy already occupies the chosen slot — which the
    /// fallback "all four bot slots held, reuse slot 4" overshoot produces.
    ///
    /// Fixture: living bots at slots 0,1,3,4 plus the Fabricator (slot 2). A
    /// fifth spawn finds no free bot slot and falls back to slot 4. With `>`
    /// the scan finds no living enemy with `key > 4` → the bot APPENDS after
    /// the slot-4 bot. With `>=` the scan stops at the existing slot-4 bot →
    /// the new bot inserts BEFORE it. The two orderings differ, so asserting
    /// the new bot lands AFTER the pre-existing slot-4 bot kills `>=`.
    #[test]
    fn fabricator_insert_slot_strict_greater_than() {
        use sts2_core::{Creature, CreatureUid, IntentHistory, MonsterId, MonsterKind};

        let owner = CreatureUid::new(1).expect("nz");
        let mut state = CombatState::default();
        state.creatures.push(Creature {
            id: owner.0,
            current_hp: 150,
            max_hp: 150,
            block: 0,
            powers: smallvec::SmallVec::new(),
            species: Some(MonsterKind::Fabricator),
            intent: None,
            intent_history: IntentHistory::default(),
            monster_id: MonsterId("Fabricator"),
            ai: Some(create_fabricator_ai()),
        });
        state.enemy_uids.push(owner);
        // The Fabricator sits in slot 2 of
        // `[bot1, bot2, fabricator, bot3, bot4]`; combat entry stamps that, and
        // the slot model needs it to place bots either side (GH #552).
        state.assign_encounter_slots(&[2]);

        // Living bots occupying ALL four bot slots {0,1,3,4}; record each slot.
        let mut slot4_bot = None;
        for (raw, slot) in [(2u32, 0u8), (3, 1), (4, 3), (5, 4)] {
            let uid = push_enemy(&mut state, raw, MonsterKind::Zapbot, 30);
            state.set_creature_ai(uid, create_zapbot_ai());
            state.set_enemy_slot(uid, slot);
            if slot == 4 {
                slot4_bot = Some(uid);
            }
        }
        let slot4_bot = slot4_bot.expect("slot-4 bot");

        let before: std::collections::HashSet<u32> =
            state.creatures.iter().map(|c| c.id.get()).collect();
        // All bot slots held → fallback slot 4. Spawn an aggro bot.
        fabricator_spawn_bot(&mut state, owner, &FABRICATOR_AGGRO);
        let new_uid = state
            .creatures
            .iter()
            .find(|c| !before.contains(&c.id.get()))
            .map(|c| CreatureUid(c.id))
            .expect("new bot spawned");

        let pos_new = state
            .enemy_uids
            .iter()
            .position(|u| *u == new_uid)
            .expect("new bot in enemy order");
        let pos_slot4 = state
            .enemy_uids
            .iter()
            .position(|u| *u == slot4_bot)
            .expect("slot-4 bot in enemy order");
        assert!(
            pos_new > pos_slot4,
            "with strict `key > slot` the overshoot bot appends AFTER the \
             existing slot-4 bot (got new at {pos_new}, slot-4 at {pos_slot4})"
        );
    }

    #[test]
    fn devoted_sculptor_forbidden_incantation_applies_ritual_nine_self() {
        use sts2_core::{CreatureUid, MonsterKind};
        let mut combat = combat_with_monster(MonsterKind::DevotedSculptor, "DevotedSculptor");
        devoted_sculptor_forbidden_incantation_effect(
            &mut combat,
            CreatureUid::new(1).expect("nz"),
        );
        assert_eq!(self_power(&combat, PowerKind::Ritual), 9);
    }

    #[test]
    fn owl_magistrate_judicial_flight_soars_then_verdict_drops_it() {
        use sts2_core::damage::apply_damage;
        use sts2_core::hooks::{CreatureRef, ValueProps};
        use sts2_core::{CreatureUid, MonsterKind};

        let owner = CreatureUid::new(1).expect("nz");
        let mut combat = combat_with_monster(MonsterKind::OwlMagistrate, "OwlMagistrate");

        owl_magistrate_judicial_flight_effect(&mut combat, owner);
        assert_eq!(
            self_power(&combat, PowerKind::Soar),
            1,
            "Soar(1) applied on JUDICIAL_FLIGHT"
        );

        // Soar halves a powered attack received by the owl (10 → 5).
        let halved = apply_damage(
            &mut combat,
            CreatureRef::Player,
            owner,
            10,
            ValueProps::MOVE,
            None,
        );
        assert_eq!(halved, 5, "Soar halves powered damage received");

        owl_magistrate_verdict_effect(&mut combat, owner);
        assert_eq!(
            self_power(&combat, PowerKind::Soar),
            0,
            "VERDICT removes Soar"
        );
        assert_eq!(
            player_power(&combat, PowerKind::Vulnerable),
            4,
            "VERDICT applies Vulnerable(4)"
        );

        // With Soar gone the next powered attack lands in full.
        let full = apply_damage(
            &mut combat,
            CreatureRef::Player,
            owner,
            10,
            ValueProps::MOVE,
            None,
        );
        assert_eq!(full, 10, "no Soar → full damage");
    }

    #[test]
    fn axebot_v107_moveset_no_sharpen_no_rand() {
        // `…wb8lk.11`: v0.107.1 removed SHARPEN and the RAND RandomBranch.
        // A normal Axebot opens on HAMMER_UPPERCUT and alternates with
        // ONE_TWO; the stock-respawn opener is BOOT_UP.
        let ai = create_axebot_ai(false);
        assert_eq!(ai.initial, "HAMMER_UPPERCUT");
        assert!(!ai.states.contains_key("SHARPEN"), "SHARPEN removed");
        assert!(!ai.states.contains_key("RAND"), "RAND removed");
        let follow = |id: &str| match ai.states.get(id) {
            Some(MonsterState::Move(m)) => m.follow_up,
            _ => None,
        };
        assert_eq!(follow("HAMMER_UPPERCUT"), Some("ONE_TWO"));
        assert_eq!(follow("ONE_TWO"), Some("HAMMER_UPPERCUT"));
        assert_eq!(follow("BOOT_UP"), Some("HAMMER_UPPERCUT"));
        let Some(MonsterState::Move(one_two)) = ai.states.get("ONE_TWO") else {
            panic!("ONE_TWO missing");
        };
        assert_eq!(
            one_two.intents.as_slice(),
            &[Intent::MultiAttack { damage: 9, hits: 2 }]
        );
        assert_eq!(create_axebot_ai(true).initial, "BOOT_UP");
    }

    #[test]
    fn axebot_hammer_uppercut_applies_weak2_and_frail2_player() {
        // `…wb8lk.11`: v0.107.1 HammerUppercut debuffs bumped 1→2.
        use sts2_core::CreatureUid;
        let mut state = CombatState::default();
        axebot_hammer_uppercut_effect(&mut state, CreatureUid::new(1).expect("nz"));
        assert_eq!(player_power(&state, PowerKind::Weak), 2);
        assert_eq!(player_power(&state, PowerKind::Frail), 2);
    }

    #[test]
    fn frog_knight_for_the_queen_applies_strength_five_self() {
        use sts2_core::{CreatureUid, MonsterKind};
        let mut combat = combat_with_monster(MonsterKind::FrogKnight, "FrogKnight");
        frog_knight_for_the_queen_effect(&mut combat, CreatureUid::new(1).expect("nz"));
        assert_eq!(self_power(&combat, PowerKind::Strength), 5);
    }

    #[test]
    fn frog_knight_tongue_lash_applies_frail_two_player() {
        use sts2_core::CreatureUid;
        let mut state = CombatState::default();
        frog_knight_tongue_lash_effect(&mut state, CreatureUid::new(1).expect("nz"));
        assert_eq!(player_power(&state, PowerKind::Frail), 2);
    }

    #[test]
    fn globe_head_shocking_slap_applies_frail_two_player() {
        use sts2_core::CreatureUid;
        let mut state = CombatState::default();
        globe_head_shocking_slap_effect(&mut state, CreatureUid::new(1).expect("nz"));
        assert_eq!(player_power(&state, PowerKind::Frail), 2);
    }

    #[test]
    fn globe_head_galvanic_burst_applies_strength_two_self() {
        use sts2_core::{CreatureUid, MonsterKind};
        let mut combat = combat_with_monster(MonsterKind::GlobeHead, "GlobeHead");
        globe_head_galvanic_burst_effect(&mut combat, CreatureUid::new(1).expect("nz"));
        assert_eq!(self_power(&combat, PowerKind::Strength), 2);
    }

    #[test]
    fn slimed_berserker_leeching_hug_applies_weak_player_and_strength_self() {
        use sts2_core::{CreatureUid, MonsterKind};
        let mut combat = combat_with_monster(MonsterKind::SlimedBerserker, "SlimedBerserker");
        slimed_berserker_leeching_hug_effect(&mut combat, CreatureUid::new(1).expect("nz"));
        assert_eq!(player_power(&combat, PowerKind::Weak), 3);
        assert_eq!(self_power(&combat, PowerKind::Strength), 3);
    }

    #[test]
    fn stabbot_stab_applies_frail_one_player() {
        use sts2_core::CreatureUid;
        let mut state = CombatState::default();
        stabbot_stab_effect(&mut state, CreatureUid::new(1).expect("nz"));
        assert_eq!(player_power(&state, PowerKind::Frail), 1);
    }

    #[test]
    fn knight_war_chant_applies_strength_three_self() {
        use sts2_core::{CreatureUid, MonsterKind};
        let mut combat = combat_with_monster(MonsterKind::FlailKnight, "FlailKnight");
        knight_war_chant_effect(&mut combat, CreatureUid::new(1).expect("nz"));
        assert_eq!(self_power(&combat, PowerKind::Strength), 3);
    }

    #[test]
    fn living_shield_smash_applies_strength_three_self() {
        use sts2_core::{CreatureUid, MonsterKind};
        let mut combat = combat_with_monster(MonsterKind::LivingShield, "LivingShield");
        living_shield_smash_effect(&mut combat, CreatureUid::new(1).expect("nz"));
        assert_eq!(self_power(&combat, PowerKind::Strength), 3);
    }

    #[test]
    fn mecha_knight_windup_applies_strength_five_self() {
        use sts2_core::{CreatureUid, MonsterKind};
        let mut combat = combat_with_monster(MonsterKind::MechaKnight, "MechaKnight");
        mecha_knight_windup_effect(&mut combat, CreatureUid::new(1).expect("nz"));
        assert_eq!(self_power(&combat, PowerKind::Strength), 5);
    }

    #[test]
    fn owl_magistrate_verdict_applies_vulnerable_four_player() {
        use sts2_core::CreatureUid;
        let mut state = CombatState::default();
        owl_magistrate_verdict_effect(&mut state, CreatureUid::new(1).expect("nz"));
        assert_eq!(player_power(&state, PowerKind::Vulnerable), 4);
    }

    #[test]
    fn soul_nexus_drain_life_applies_vulnerable_two_and_weak_two_player() {
        use sts2_core::CreatureUid;
        let mut state = CombatState::default();
        soul_nexus_drain_life_effect(&mut state, CreatureUid::new(1).expect("nz"));
        assert_eq!(player_power(&state, PowerKind::Vulnerable), 2);
        assert_eq!(player_power(&state, PowerKind::Weak), 2);
    }

    #[test]
    fn adaptable_revives_test_subject_twice_then_allows_combat_to_end() {
        use std::num::NonZeroU32;

        use smallvec::SmallVec;
        use sts2_core::enemy_death_effects;
        use sts2_core::monsters::test_subject;
        use sts2_core::{
            CombatState, Creature, CreatureUid, IntentHistory, MonsterId, MonsterKind, Power,
            PowerUid,
        };

        crate::cards::dispatch::ensure_installed();

        let owner_raw = NonZeroU32::new(1).expect("nz");
        let owner = CreatureUid(owner_raw);

        let mut state = CombatState::default();

        // Mint power ids.
        let adaptable_pid = NonZeroU32::new(1).expect("nz");
        let enrage_pid = NonZeroU32::new(2).expect("nz");
        let mut ts_powers: SmallVec<[PowerUid; 8]> = SmallVec::new();
        ts_powers.push(PowerUid(adaptable_pid));
        ts_powers.push(PowerUid(enrage_pid));
        state
            .powers
            .push(Power::new(adaptable_pid, PowerKind::Adaptable, 1));
        state
            .powers
            .push(Power::new(enrage_pid, PowerKind::Enrage, 2));

        state.creatures.push(Creature {
            id: owner_raw,
            current_hp: 0, // dead
            max_hp: test_subject::FIRST_FORM_HP,
            block: 0,
            powers: ts_powers,
            species: Some(MonsterKind::TestSubject),
            monster_id: MonsterId("TestSubject"),
            intent: None,
            intent_history: IntentHistory::default(),
            ai: None,
        });
        state.enemy_uids.push(owner);

        // The revive is driven from the enemy-turn pass via the registered
        // handler lookup (NOT `fire_pending`, which now skips Adaptable).
        let revive = enemy_death_effects::lookup(PowerKind::Adaptable)
            .expect("Adaptable revive handler registered");

        // ── Revive 1 (corpse on its next enemy turn) ────────────────────────
        revive(&mut state, owner);

        {
            let ts = state
                .creatures
                .iter()
                .find(|c| c.id == owner_raw)
                .expect("ts present");
            assert_eq!(
                ts.current_hp,
                test_subject::SECOND_FORM_HP,
                "revived to SecondFormHp on first death"
            );
            assert_eq!(ts.max_hp, test_subject::SECOND_FORM_HP);
        }
        // Adaptable must still have amount > 0 (no-zero-on-revive fix).
        {
            let adaptable_amt = state
                .powers
                .iter()
                .find(|p| p.id == adaptable_pid)
                .map_or(0, |p| p.amount);
            assert!(
                adaptable_amt > 0,
                "Adaptable.amount must remain > 0 after first revive so it fires again"
            );
            let adaptable_ctr = state
                .powers
                .iter()
                .find(|p| p.id == adaptable_pid)
                .map_or(0, |p| p.counter);
            assert_eq!(
                adaptable_ctr, 1,
                "counter incremented to 1 after first death"
            );
        }
        assert_eq!(
            self_power(&state, PowerKind::PainfulStabs),
            1,
            "PainfulStabs(1) applied on first revive"
        );

        // ── Revive 2 ────────────────────────────────────────────────────────
        // Kill the creature again, then run the next-turn revive pass.
        state
            .creatures
            .iter_mut()
            .find(|c| c.id == owner_raw)
            .expect("ts")
            .current_hp = 0;

        revive(&mut state, owner);

        {
            let ts = state
                .creatures
                .iter()
                .find(|c| c.id == owner_raw)
                .expect("ts present");
            assert_eq!(
                ts.current_hp,
                test_subject::THIRD_FORM_HP,
                "revived to ThirdFormHp on second death"
            );
            assert_eq!(ts.max_hp, test_subject::THIRD_FORM_HP);
        }
        // Adaptable removed after second revive.
        assert!(
            !state.powers.iter().any(|p| p.id == adaptable_pid),
            "Adaptable power removed from arena after second revive"
        );
        assert!(
            !state
                .creatures
                .iter()
                .find(|c| c.id == owner_raw)
                .expect("ts")
                .powers
                .iter()
                .any(|pu| pu.0 == adaptable_pid),
            "Adaptable uid removed from creature's power list"
        );
        // PainfulStabs removed.
        assert_eq!(
            self_power(&state, PowerKind::PainfulStabs),
            0,
            "PainfulStabs removed on second revive"
        );
        // Nemesis applied.
        assert_eq!(
            self_power(&state, PowerKind::Nemesis),
            1,
            "Nemesis(1) applied on second revive"
        );

        // ── Death 3 ────────────────────────────────────────────────────────
        // Kill the creature a third time; Adaptable is gone, so the revive
        // handler no-ops and the corpse stays dead (combat can end).
        state
            .creatures
            .iter_mut()
            .find(|c| c.id == owner_raw)
            .expect("ts")
            .current_hp = 0;

        revive(&mut state, owner);
        assert_eq!(
            state
                .creatures
                .iter()
                .find(|c| c.id == owner_raw)
                .expect("ts")
                .current_hp,
            0,
            "no Adaptable on third death → handler no-ops, corpse stays dead → combat ends"
        );
    }

    // ────────────────────────────────────────────────────────────────────
    // Mutant-coverage tests (issue #65)
    // ────────────────────────────────────────────────────────────────────

    /// Push a bare enemy `Creature` of `kind` at `id` with the given hp into
    /// `combat.creatures` + `enemy_uids`. Returns its uid.
    fn push_enemy(
        combat: &mut CombatState,
        id: u32,
        kind: sts2_core::MonsterKind,
        hp: i32,
    ) -> sts2_core::CreatureUid {
        use std::num::NonZeroU32;

        use smallvec::SmallVec;
        use sts2_core::{Creature, CreatureUid, IntentHistory, MonsterId, PowerUid};

        let raw = NonZeroU32::new(id).expect("nz");
        combat.creatures.push(Creature {
            id: raw,
            current_hp: hp,
            max_hp: hp.max(1),
            block: 0,
            powers: SmallVec::<[PowerUid; 8]>::new(),
            species: Some(kind),
            monster_id: MonsterId("X"),
            intent: None,
            intent_history: IntentHistory::default(),
            ai: None,
        });
        let uid = CreatureUid(raw);
        combat.enemy_uids.push(uid);
        uid
    }

    fn creature_block(state: &CombatState, uid: sts2_core::CreatureUid) -> i32 {
        state
            .creatures
            .iter()
            .find(|c| c.id == uid.0)
            .map_or(0, |c| c.block)
    }

    #[test]
    fn guardbot_blocks_only_alive_fabricators() {
        use sts2_core::{CreatureUid, MonsterKind};
        let mut combat = CombatState::default();
        let alive_fab = push_enemy(&mut combat, 1, MonsterKind::Fabricator, 100);
        let dead_fab = push_enemy(&mut combat, 2, MonsterKind::Fabricator, 0);
        let alive_other = push_enemy(&mut combat, 3, MonsterKind::Zapbot, 50);

        guardbot_guard_effect(&mut combat, CreatureUid::new(1).expect("nz"));

        assert_eq!(
            creature_block(&combat, alive_fab),
            15,
            "alive Fabricator gains 15 block"
        );
        assert_eq!(
            creature_block(&combat, dead_fab),
            0,
            "dead Fabricator (hp 0) gains no block — `> 0` guard"
        );
        assert_eq!(
            creature_block(&combat, alive_other),
            0,
            "non-Fabricator gains no block — species `==` guard"
        );
    }

    /// `apply_power_to_player_via_legacy_surface` (line 197): the existing-power
    /// merge searches for `p.id == puid.0 && p.kind == kind`. A SECOND
    /// application of the same kind must MERGE (amount add) rather than push a
    /// duplicate power. Kills the `==`→`!=` on `p.id == puid.0` (a `!=` would
    /// fail to find the existing instance and push a duplicate).
    #[test]
    fn legacy_surface_merges_same_kind_instead_of_duplicating() {
        let mut state = CombatState::default();
        apply_power_to_player_via_legacy_surface(&mut state, PowerKind::Weak, 1);
        apply_power_to_player_via_legacy_surface(&mut state, PowerKind::Weak, 2);
        let weak_instances = state
            .player
            .powers
            .iter()
            .filter(|pu| {
                state
                    .powers
                    .iter()
                    .any(|p| p.id == pu.0 && p.kind == PowerKind::Weak)
            })
            .count();
        assert_eq!(
            weak_instances, 1,
            "same-kind powers merge into one instance"
        );
        assert_eq!(
            player_power(&state, PowerKind::Weak),
            3,
            "amounts add (1+2)"
        );
    }

    /// `apply_signed_power_to_player` line 255 (`p.id == puid.0 && p.kind ==
    /// kind`): the existing-power lookup must match BOTH id and kind. With an
    /// unrelated Dexterity already on the player, applying Strength must create
    /// a SEPARATE Strength power and leave Dexterity untouched. Under `&&`→`||`
    /// the lookup matches the Dexterity power by id alone and folds the
    /// Strength amount INTO Dexterity instead — caught by the midpoint
    /// assertions below.
    #[test]
    fn signed_power_lookup_requires_id_and_kind() {
        let mut state = CombatState::default();
        apply_signed_power_to_player(&mut state, PowerKind::Dexterity, 1);
        apply_signed_power_to_player(&mut state, PowerKind::Strength, 2);
        // Under `&&`→`||` the +2 would have merged into Dexterity (→3) and no
        // distinct Strength power would exist.
        assert_eq!(
            player_power(&state, PowerKind::Dexterity),
            1,
            "Dexterity untouched — Strength must not fold into it"
        );
        assert_eq!(
            player_power(&state, PowerKind::Strength),
            2,
            "a separate Strength(2) power was created"
        );
    }

    /// `apply_signed_power_to_player` lines 269-272: when a signed power nets to
    /// exactly 0 it is removed from the arena (269), the player legacy list
    /// (270), AND every creature's power list (271-273). Build a player whose
    /// MIRROR creature carries the to-be-zeroed Strength uid alongside a decoy
    /// power, then apply -2. Kills the three retain mutants by asserting on raw
    /// uid membership (the deleted-power record can't be observed via an
    /// existence filter, so a dangling uid would otherwise survive unseen):
    /// the zeroed uid must be gone from the creature while the decoy uid stays.
    #[test]
    fn signed_power_net_zero_strips_uid_from_creatures_keeping_others() {
        use std::num::NonZeroU32;

        use smallvec::SmallVec;
        use sts2_core::{Creature, CreatureUid, IntentHistory, MonsterId, Power, PowerUid};

        let mut state = CombatState::default();
        let player_raw = NonZeroU32::new(1).expect("nz");
        let str_pid = NonZeroU32::new(10).expect("nz");
        let decoy_pid = NonZeroU32::new(11).expect("nz");
        state
            .powers
            .push(Power::new(str_pid, PowerKind::Strength, 2));
        state
            .powers
            .push(Power::new(decoy_pid, PowerKind::Dexterity, 3));
        let mut pw: SmallVec<[PowerUid; 8]> = SmallVec::new();
        pw.push(PowerUid(str_pid));
        pw.push(PowerUid(decoy_pid));
        state.creatures.push(Creature {
            id: player_raw,
            current_hp: 70,
            max_hp: 70,
            block: 0,
            powers: pw,
            species: None,
            monster_id: MonsterId("Player"),
            intent: None,
            intent_history: IntentHistory::default(),
            ai: None,
        });
        state.player.creature_uid = Some(CreatureUid(player_raw));
        state.player.powers.push(PowerUid(str_pid));
        state.player.powers.push(PowerUid(decoy_pid));

        // Net the Strength to 0 → it must be stripped everywhere.
        apply_signed_power_to_player(&mut state, PowerKind::Strength, -2);

        let player_c = state.creatures.iter().find(|c| c.id == player_raw).unwrap();
        assert!(
            !player_c.powers.iter().any(|u| u.0 == str_pid),
            "zeroed Strength uid removed from the creature's power list (retain `!=`)"
        );
        assert!(
            player_c.powers.iter().any(|u| u.0 == decoy_pid),
            "the decoy Dexterity uid SURVIVES on the creature (retain keeps u.0 != id)"
        );
        assert!(
            !state.powers.iter().any(|p| p.id == str_pid),
            "zeroed Strength record removed from arena"
        );
        assert!(
            !state.player.powers.iter().any(|u| u.0 == str_pid),
            "zeroed Strength uid removed from the player legacy list"
        );
        assert!(
            state.powers.iter().any(|p| p.id == decoy_pid),
            "decoy Dexterity record survives in arena"
        );
    }

    /// `fabricator_bot_code` (lines 1150-1156): each bot kind maps to a
    /// distinct non-zero code; non-bot kinds map to 0. Kills the
    /// constant-return mutants and every per-arm deletion.
    #[test]
    fn fabricator_bot_code_maps_each_kind() {
        use sts2_core::MonsterKind;
        assert_eq!(fabricator_bot_code(MonsterKind::Zapbot), 1);
        assert_eq!(fabricator_bot_code(MonsterKind::Stabbot), 2);
        assert_eq!(fabricator_bot_code(MonsterKind::Guardbot), 3);
        assert_eq!(fabricator_bot_code(MonsterKind::Noisebot), 4);
        assert_eq!(
            fabricator_bot_code(MonsterKind::Fabricator),
            0,
            "non-bot kinds encode 0"
        );
    }

    /// `create_bot_ai` (lines 1295-1298): resolves each bot kind to its
    /// moveset ctor. Kills the per-arm deletions (a deleted arm falls through
    /// to the Zapbot/"ZAP" default).
    #[test]
    fn create_bot_ai_resolves_each_kind_to_its_moveset() {
        use sts2_core::MonsterKind;
        assert_eq!(
            create_bot_ai(MonsterKind::Stabbot).current_state_id(),
            "STAB"
        );
        assert_eq!(
            create_bot_ai(MonsterKind::Guardbot).current_state_id(),
            "GUARD"
        );
        assert_eq!(
            create_bot_ai(MonsterKind::Noisebot).current_state_id(),
            "NOISE"
        );
        assert_eq!(create_bot_ai(MonsterKind::Zapbot).current_state_id(), "ZAP");
    }

    /// `fabricator_can_fabricate` (lines 1335, 1338): the live-enemy count
    /// (`c.id == uid.0 && c.current_hp > 0`) must EXCLUDE dead enemies, and
    /// the gate is `< 4`. With 3 alive + 1 dead enemy the gate is OPEN
    /// (3 < 4); the dead enemy must not be counted. Kills `==`→`!=`,
    /// `&&`→`||`, and `> 0`→`>=` (each would count the corpse → 4 → closed).
    #[test]
    fn fabricator_can_fabricate_excludes_dead_enemies() {
        use sts2_core::MonsterKind;
        let mut combat = CombatState::default();
        push_enemy(&mut combat, 1, MonsterKind::Fabricator, 100);
        push_enemy(&mut combat, 2, MonsterKind::Zapbot, 10);
        push_enemy(&mut combat, 3, MonsterKind::Stabbot, 10);
        push_enemy(&mut combat, 4, MonsterKind::Guardbot, 0); // corpse
        assert!(
            fabricator_can_fabricate(&combat),
            "3 alive + 1 corpse → gate open; corpse not counted"
        );
    }

    /// `fabricator_can_fabricate` line 1338: the threshold is strictly `< 4`.
    /// Exactly 4 alive enemies must CLOSE the gate (kills `<`→`<=`).
    #[test]
    fn fabricator_can_fabricate_closes_at_exactly_four_alive() {
        use sts2_core::MonsterKind;
        let mut combat = CombatState::default();
        push_enemy(&mut combat, 1, MonsterKind::Fabricator, 100);
        push_enemy(&mut combat, 2, MonsterKind::Zapbot, 10);
        push_enemy(&mut combat, 3, MonsterKind::Stabbot, 10);
        push_enemy(&mut combat, 4, MonsterKind::Guardbot, 10);
        assert!(
            !fabricator_can_fabricate(&combat),
            "exactly 4 alive → gate closed (strict `< 4`)"
        );
    }

    /// `frog_knight_should_charge` (lines 797-803): fires only when the AI
    /// counter is 0 AND `current_hp < max_hp / 2`. Kills the `< `→`<=` on the
    /// HP threshold (at exactly half HP it must NOT charge) and exercises the
    /// counter gate.
    #[test]
    fn frog_knight_should_charge_threshold_and_counter() {
        use sts2_core::{CreatureUid, MonsterKind};
        let owner = CreatureUid::new(1).expect("nz");
        let mut combat = CombatState::default();
        push_enemy(&mut combat, 1, MonsterKind::FrogKnight, 0);
        let set_hp = |combat: &mut CombatState, hp: i32, max: i32| {
            let c = combat
                .creatures
                .iter_mut()
                .find(|c| c.id == owner.0)
                .unwrap();
            c.current_hp = hp;
            c.max_hp = max;
        };
        // Below half (hp 9, max 20 → half 10): charges.
        set_hp(&mut combat, 9, 20);
        assert!(frog_knight_should_charge(&combat, owner, 0));
        // Exactly half (hp 10, max 20 → 10 < 10 is false): does NOT charge.
        set_hp(&mut combat, 10, 20);
        assert!(
            !frog_knight_should_charge(&combat, owner, 0),
            "at exactly half HP the strict `<` must not charge"
        );
        // Below half but counter already 1 (already charged): does NOT charge.
        set_hp(&mut combat, 5, 20);
        assert!(
            !frog_knight_should_charge(&combat, owner, 1),
            "counter != 0 gates out a second charge"
        );
    }

    /// `frog_knight_beetle_charge_effect` (line 812): flips the owner's AI
    /// counter to 1 (once-per-combat gate). Kills the body→`()` and the
    /// `c.id == owner.0`→`!=` mutants.
    #[test]
    fn frog_knight_beetle_charge_sets_counter() {
        use sts2_core::{CreatureUid, MonsterKind};
        let owner = CreatureUid::new(1).expect("nz");
        let mut combat = CombatState::default();
        // The owner must carry an AI for the counter to be set.
        push_enemy(&mut combat, 1, MonsterKind::FrogKnight, 30);
        // A second creature ensures `c.id == owner.0` (not `!=`) is required.
        push_enemy(&mut combat, 2, MonsterKind::FrogKnight, 30);
        if let Some(c) = combat.creatures.iter_mut().find(|c| c.id == owner.0) {
            c.ai = Some(create_frog_knight_ai());
        }
        frog_knight_beetle_charge_effect(&mut combat, owner);
        let ctr = combat
            .creatures
            .iter()
            .find(|c| c.id == owner.0)
            .and_then(|c| c.ai.as_ref().map(MonsterAi::counter))
            .expect("owner ai");
        assert_eq!(ctr, 1, "BEETLE_CHARGE sets the owner's counter to 1");
    }

    /// `remove_power_from_creature` (lines 628, 635-636): removes only the
    /// given creature's instances of `kind`. Kills the `&&`/`==`/`!=` mutants
    /// on the lookup + the per-creature retain — a Soar on a DIFFERENT
    /// creature must be untouched, and the owner's Soar must be gone while its
    /// other powers survive.
    #[test]
    fn remove_power_from_creature_targets_only_owner_and_kind() {
        use sts2_core::card_effects::apply_power_to_creature;
        use sts2_core::{CreatureUid, MonsterKind};
        let mut combat = CombatState::default();
        let owner = push_enemy(&mut combat, 1, MonsterKind::OwlMagistrate, 50);
        let other = push_enemy(&mut combat, 2, MonsterKind::OwlMagistrate, 50);
        apply_power_to_creature(&mut combat, owner, PowerKind::Soar, 1);
        apply_power_to_creature(&mut combat, owner, PowerKind::Strength, 3);
        apply_power_to_creature(&mut combat, other, PowerKind::Soar, 1);

        // Capture the owner's Soar power uid so we can assert it is stripped
        // from the OWNER's list specifically (line 635 `c.id == creature.0`).
        // The power record itself is deleted regardless, so an existence
        // filter would miss a dangling uid left on the owner under `!=`.
        let owner_soar_uid = combat
            .creatures
            .iter()
            .find(|c| c.id == owner.0)
            .and_then(|c| {
                c.powers.iter().copied().find(|pu| {
                    combat
                        .powers
                        .iter()
                        .any(|p| p.id == pu.0 && p.kind == PowerKind::Soar)
                })
            })
            .expect("owner has a Soar uid");

        remove_power_from_creature(&mut combat, owner, PowerKind::Soar);

        // Raw-uid check: the owner's Soar uid is gone from the OWNER (a `!=`
        // find would retain on the wrong creature, leaving it dangling here).
        assert!(
            !combat
                .creatures
                .iter()
                .find(|c| c.id == owner.0)
                .unwrap()
                .powers
                .contains(&owner_soar_uid),
            "owner's Soar uid stripped from the owner's own power list"
        );

        let soar_of = |s: &CombatState, uid: CreatureUid| {
            s.creatures.iter().find(|c| c.id == uid.0).map_or(0, |c| {
                c.powers
                    .iter()
                    .filter(|pu| {
                        s.powers
                            .iter()
                            .any(|p| p.id == pu.0 && p.kind == PowerKind::Soar)
                    })
                    .count()
            })
        };
        assert_eq!(soar_of(&combat, owner), 0, "owner's Soar removed");
        assert_eq!(
            soar_of(&combat, other),
            1,
            "other creature's Soar untouched"
        );
        // Owner keeps its non-Soar power.
        let owner_str = combat
            .creatures
            .iter()
            .find(|c| c.id == owner.0)
            .map_or(0, |c| {
                c.powers
                    .iter()
                    .filter(|pu| {
                        combat
                            .powers
                            .iter()
                            .any(|p| p.id == pu.0 && p.kind == PowerKind::Strength)
                    })
                    .count()
            });
        assert_eq!(
            owner_str, 1,
            "owner keeps its Strength (kind-scoped removal)"
        );
    }

    /// `record_possess_steal` + `possess_stolen_total` (lines 1704, 1727):
    /// the steal accumulates in the matching possess power's `counter`, keyed
    /// by `c.id == owner.0 && p.kind == possess_kind`. Kills the `==`/`!=`/`&&`
    /// mutants on both lookups — a non-owner creature's same-kind power must
    /// not be read, and a different kind must not match.
    #[test]
    fn possess_steal_records_and_reads_owner_kind_only() {
        use sts2_core::card_effects::apply_power_to_creature;
        use sts2_core::MonsterKind;
        let mut combat = CombatState::default();
        let owner = push_enemy(&mut combat, 1, MonsterKind::TheLost, 100);
        let other = push_enemy(&mut combat, 2, MonsterKind::TheForgotten, 100);
        // Apply a DIFFERENT possess kind (PossessSpeed) to the owner FIRST, so
        // its uid sorts ahead of PossessStrength in the owner's power list.
        // Under the `&&`→`||` mutant the PossessStrength lookup would match
        // PossessSpeed by id alone (it's the first uid) and write the steal
        // into the WRONG power — caught by the PossessSpeed assertion below.
        apply_power_to_creature(&mut combat, owner, PowerKind::PossessSpeed, 1);
        apply_power_to_creature(&mut combat, owner, PowerKind::PossessStrength, 1);
        // Decoy: another creature with the same possess kind must not be read.
        apply_power_to_creature(&mut combat, other, PowerKind::PossessStrength, 1);

        record_possess_steal(&mut combat, owner, PowerKind::PossessStrength, 2);
        record_possess_steal(&mut combat, owner, PowerKind::PossessStrength, 3);

        assert_eq!(
            possess_stolen_total(&combat, owner, PowerKind::PossessStrength),
            5,
            "owner's PossessStrength counter accumulates 2+3"
        );
        assert_eq!(
            possess_stolen_total(&combat, other, PowerKind::PossessStrength),
            0,
            "decoy creature's same-kind counter is untouched"
        );
        assert_eq!(
            possess_stolen_total(&combat, owner, PowerKind::PossessSpeed),
            0,
            "owner's other possess kind is untouched (kind scoping)"
        );
    }

    /// `possess_speed_after_death` (lines 1752-1753): restores stolen
    /// Dexterity to the player only when the accumulated total is non-zero.
    /// Kills the body→`()` and the `!= 0`→`== 0` guard mutants.
    #[test]
    fn possess_speed_after_death_restores_stolen_dexterity() {
        use sts2_core::card_effects::apply_power_to_creature;
        use sts2_core::MonsterKind;
        let mut combat = CombatState::default();
        let owner = push_enemy(&mut combat, 1, MonsterKind::TheForgotten, 100);
        apply_power_to_creature(&mut combat, owner, PowerKind::PossessSpeed, 1);
        // Player previously lost 3 Dexterity; the steal total is +3.
        apply_signed_power_to_player(&mut combat, PowerKind::Dexterity, -3);
        record_possess_steal(&mut combat, owner, PowerKind::PossessSpeed, 3);
        // The bot is now dead when the AfterDeath handler runs.
        if let Some(c) = combat.creatures.iter_mut().find(|c| c.id == owner.0) {
            c.current_hp = 0;
        }

        possess_speed_after_death(&mut combat, owner);

        assert_eq!(
            player_power(&combat, PowerKind::Dexterity),
            0,
            "death restores the stolen Dexterity (net 0)"
        );
    }

    /// `living_shield_alive_enemy_count` / `living_shield_alone` (lines 1986,
    /// 1996): the count filters `c.id == uid.0 && c.current_hp > 0`; `alone`
    /// is `count <= 1`. With one alive Living Shield + one corpse the count is
    /// 1 → alone. Kills the `==`/`&&`/`>`→`>=` filter mutants (each would
    /// count the corpse → 2 → not alone) and the `alone`→`true` body mutant.
    #[test]
    fn living_shield_alone_ignores_corpses() {
        use sts2_core::MonsterKind;
        let mut combat = CombatState::default();
        push_enemy(&mut combat, 1, MonsterKind::LivingShield, 30);
        push_enemy(&mut combat, 2, MonsterKind::Zapbot, 0); // corpse
        assert_eq!(
            living_shield_alive_enemy_count(&combat),
            1,
            "corpse not counted"
        );
        assert!(living_shield_alone(&combat), "one alive → alone");

        // Add a second LIVE enemy → no longer alone (kills `alone`→`true`).
        push_enemy(&mut combat, 3, MonsterKind::Zapbot, 30);
        assert_eq!(living_shield_alive_enemy_count(&combat), 2);
        assert!(
            !living_shield_alone(&combat),
            "two alive → not alone (kills constant `true`)"
        );
    }

    fn magi_knight_combat() -> (CombatState, CreatureUid) {
        use std::num::NonZeroU32;

        use smallvec::SmallVec;
        use sts2_core::{Creature, CreatureUid, IntentHistory, MonsterId, PowerUid};

        let mut combat = CombatState::default();
        let owner = push_enemy(&mut combat, 1, sts2_core::MonsterKind::MagiKnight, 50);
        let player_raw = NonZeroU32::new(2).expect("nz");
        combat.creatures.push(Creature {
            id: player_raw,
            current_hp: 70,
            max_hp: 70,
            block: 0,
            powers: SmallVec::<[PowerUid; 8]>::new(),
            species: None,
            monster_id: MonsterId("Player"),
            intent: None,
            intent_history: IntentHistory::default(),
            ai: None,
        });
        combat.player.creature_uid = Some(CreatureUid(player_raw));
        combat.player.current_hp = 70;
        combat.player.max_hp = 70;
        (combat, owner)
    }

    #[test]
    fn lethal_drain_power_restores_dampened_cards_only_if_combat_continues() {
        use crate::cards::necrobinder::drain_power::play_drain_power;
        use crate::cards::spec_index::card_pod_from_id;
        use sts2_core::cards::{move_card, CardId, PileKind};

        crate::cards::dispatch::install_default_registry();
        for another_knight_alive in [false, true] {
            let (mut combat, owner) = magi_knight_combat();
            combat.creatures[0].current_hp = 5;
            if another_knight_alive {
                push_enemy(&mut combat, 3, sts2_core::MonsterKind::SpectralKnight, 50);
            }
            for _ in 0..3 {
                let card = card_pod_from_id(CardId::DefendNecrobinder, true).unwrap();
                let uid = combat.add_card_to_draw_pile(card);
                move_card(&mut combat.player, uid, PileKind::Draw, PileKind::Discard).unwrap();
            }
            magi_knight_dampen_effect(&mut combat, owner);
            assert!(combat.cards.iter().all(|c| !c.upgraded));

            let drain = card_pod_from_id(CardId::DrainPower, false).unwrap();
            let uid = combat.add_card_to_draw_pile(drain);
            move_card(&mut combat.player, uid, PileKind::Draw, PileKind::Play).unwrap();
            let before = combat.run_rng.combat_card_selection.counter();
            let _ = play_drain_power(&mut combat, Some(owner));

            assert_eq!(combat.creatures[0].current_hp, 0);
            // Restoring the three Defends leaves nothing to shuffle. On the
            // final kill they are still eligible when Drain chooses upgrades.
            assert_eq!(
                combat.run_rng.combat_card_selection.counter() - before,
                if another_knight_alive { 0 } else { 2 }
            );
        }
    }

    #[test]
    fn high_five_checks_its_upgrade_again_after_dampen_ends() {
        use crate::cards::necrobinder::high_five::play_high_five;
        use crate::cards::spec_index::card_pod_from_id;
        use sts2_core::cards::{move_card, CardId, PileKind};

        crate::cards::dispatch::ensure_installed();
        for (upgraded, magi_hp, expected_vulnerable) in
            [(true, 11, 3), (true, 12, 2), (false, 11, 2)]
        {
            let (mut combat, owner) = magi_knight_combat();
            combat.creatures[0].current_hp = magi_hp;
            let target = push_enemy(&mut combat, 3, sts2_core::MonsterKind::SpectralKnight, 50);
            combat.summon_osty(1).unwrap();
            let card = card_pod_from_id(CardId::HighFive, upgraded).unwrap();
            let uid = combat.add_card_to_draw_pile(card);
            magi_knight_dampen_effect(&mut combat, owner);
            move_card(&mut combat.player, uid, PileKind::Draw, PileKind::Play).unwrap();

            let _ = play_high_five(&mut combat, None);
            let survivor = sts2_core::creature_by_id(&combat.creatures, target.0).unwrap();
            assert_eq!(survivor.current_hp, 50 - 11);
            let vulnerable = survivor
                .powers
                .iter()
                .filter_map(|uid| combat.powers.get_by_id(uid.0))
                .find(|p| p.kind == PowerKind::Vulnerable)
                .unwrap();
            assert_eq!(vulnerable.amount, expected_vulnerable);
        }
    }

    #[test]
    fn magi_knight_dampen_preserves_banshees_cry_discounts_below_zero() {
        use crate::cards::spec_index::card_pod_from_id;
        use sts2_core::cards::CardId;

        sts2_core::register_card_factory(card_pod_from_id);
        for (plays, expected) in [(3, 3), (4, 1), (5, 0)] {
            let (mut combat, owner) = magi_knight_combat();
            let card = card_pod_from_id(CardId::BansheesCry, true).unwrap();
            combat.add_card_to_draw_pile(card);
            for _ in 0..plays {
                combat.combat_log.ethereal_cards_played_this_combat += 1;
                combat.discount_banshees_cry_on_ethereal_played();
            }
            magi_knight_dampen_effect(&mut combat, owner);
            assert!(!combat.cards[0].upgraded);
            assert_eq!(combat.cards[0].cost, expected, "{plays} Ethereal plays");
        }
    }

    #[test]
    fn magi_knight_dampen_preserves_absolute_costs() {
        use crate::cards::spec_index::card_pod_from_id;
        use sts2_core::cards::{CardId, VarKey};

        sts2_core::register_card_factory(card_pod_from_id);
        let (mut combat, owner) = magi_knight_combat();
        for roll in [None, Some(0), Some(1), Some(3)] {
            let mut card = card_pod_from_id(CardId::Feral, true).unwrap();
            if let Some(cost) = roll {
                card.cost = cost;
                card.set_combat_var(VarKey::CostAbsolutelySet, 1);
            }
            combat.add_card_to_draw_pile(card);
        }
        magi_knight_dampen_effect(&mut combat, owner);
        assert!(combat.cards.iter().all(|c| !c.upgraded));
        let costs: Vec<_> = combat.cards.iter().map(|c| c.cost).collect();
        assert_eq!(costs, [2, 0, 1, 3]);
    }

    #[test]
    fn magi_knight_dampen_applies_and_stamps_applier() {
        let (mut combat, owner) = magi_knight_combat();
        magi_knight_dampen_effect(&mut combat, owner);

        assert_eq!(
            player_power(&combat, PowerKind::Dampen),
            1,
            "MagiKnight applies Dampen(1) to the player"
        );
        // Dampen is the player's SOLE power here: this is what kills the
        // `p.id == puid.0`→`!=` mutant (line 2151:28) — under `!=` the lookup
        // can't locate the only Dampen power, leaving the applier unset.
        let applier = combat
            .powers
            .iter()
            .find(|p| p.kind == PowerKind::Dampen)
            .and_then(|p| p.applier);
        assert_eq!(
            applier,
            Some(owner),
            "the MagiKnight is stamped as Dampen's applier"
        );
    }

    /// `magi_knight_dampen_effect` line 2151:38 (`&&`): with a DECOY player
    /// power whose uid precedes Dampen, the applier-stamp lookup must still
    /// reject the decoy (kind != Dampen) and stamp the Dampen power. Under
    /// `&&`→`||` the lookup matches the decoy by id alone and stamps it,
    /// leaving Dampen's applier unset. (Kept separate from the no-decoy test
    /// above, which kills the `p.id == puid.0`→`!=` mutant on the same line —
    /// that one requires Dampen to be the player's sole power.)
    #[test]
    fn magi_knight_dampen_stamps_dampen_not_a_decoy_power() {
        let (mut combat, owner) = magi_knight_combat();
        // Decoy player power whose uid sorts AHEAD of Dampen.
        apply_power_to_player_via_legacy_surface(&mut combat, PowerKind::Weak, 1);

        magi_knight_dampen_effect(&mut combat, owner);

        // The Weak decoy must NOT be stamped; only Dampen carries the applier.
        let weak_applier = combat
            .powers
            .iter()
            .find(|p| p.kind == PowerKind::Weak)
            .and_then(|p| p.applier);
        assert_eq!(weak_applier, None, "decoy Weak power must not be stamped");
        let dampen_applier = combat
            .powers
            .iter()
            .find(|p| p.kind == PowerKind::Dampen)
            .and_then(|p| p.applier);
        assert_eq!(
            dampen_applier,
            Some(owner),
            "Dampen (not the decoy) is stamped — kind guard required"
        );
    }

    #[test]
    fn queen_burn_bright_buffs_only_alive_other_monsters() {
        use sts2_core::{CreatureUid, MonsterKind};
        let mut combat = CombatState::default();
        let queen = push_enemy(&mut combat, 1, MonsterKind::Queen, 200);
        let ally = push_enemy(&mut combat, 2, MonsterKind::FrogKnight, 30);
        let dead_ally = push_enemy(&mut combat, 3, MonsterKind::FrogKnight, 0);

        queen_burn_bright_effect(&mut combat, queen);

        let str_of = |s: &CombatState, uid: CreatureUid| {
            s.creatures.iter().find(|c| c.id == uid.0).map_or(0, |c| {
                c.powers
                    .iter()
                    .filter_map(|pu| {
                        s.powers
                            .iter()
                            .find(|p| p.id == pu.0 && p.kind == PowerKind::Strength)
                            .map(|p| p.amount)
                    })
                    .sum()
            })
        };
        assert_eq!(str_of(&combat, ally), 1, "alive teammate gains Strength(1)");
        assert_eq!(str_of(&combat, dead_ally), 0, "dead teammate not buffed");
        assert_eq!(str_of(&combat, queen), 0, "Queen does not buff herself");
        assert_eq!(creature_block(&combat, queen), 20, "Queen gains 20 block");
    }

    /// `queen_has_amalgam_died` (line 2529): `counter > 0`. Kills the
    /// constant body mutants and the `>`→`==`/`<`/`>=` comparison mutants:
    /// counter 0 → false, counter 1 → true. (`>=` would make 0 → true.)
    #[test]
    fn queen_has_amalgam_died_reads_counter_strictly_positive() {
        use sts2_core::CreatureUid;
        let combat = CombatState::default();
        let owner = CreatureUid::new(1).expect("nz");
        assert!(
            !queen_has_amalgam_died(&combat, owner, 0),
            "counter 0 → false"
        );
        assert!(
            queen_has_amalgam_died(&combat, owner, 1),
            "counter 1 → true"
        );
    }

    /// `test_subject_respawns_lt_two` (line 3094): `counter < 2`. Kills the
    /// constant body mutants and the `<`→`==`/`>`/`<=` mutants: counter 1 →
    /// true, counter 2 → false. (`<=` would make 2 → true; `==` would make
    /// 0 → false.)
    #[test]
    fn test_subject_respawns_lt_two_boundary() {
        use sts2_core::CreatureUid;
        let combat = CombatState::default();
        let owner = CreatureUid::new(1).expect("nz");
        assert!(test_subject_respawns_lt_two(&combat, owner, 0), "0 < 2");
        assert!(test_subject_respawns_lt_two(&combat, owner, 1), "1 < 2");
        assert!(
            !test_subject_respawns_lt_two(&combat, owner, 2),
            "2 is NOT < 2"
        );
    }

    #[test]
    fn test_subject_skull_bash_applies_vulnerable_one() {
        use sts2_core::CreatureUid;
        let mut state = CombatState::default();
        test_subject_skull_bash_effect(&mut state, CreatureUid::new(1).expect("nz"));
        assert_eq!(player_power(&state, PowerKind::Vulnerable), 1);
    }

    #[test]
    fn turret_operator_reload_applies_strength_one_self() {
        use sts2_core::{CreatureUid, MonsterKind};
        let mut combat = combat_with_monster(MonsterKind::TurretOperator, "TurretOperator");
        turret_operator_reload_effect(&mut combat, CreatureUid::new(1).expect("nz"));
        assert_eq!(self_power(&combat, PowerKind::Strength), 1);
    }

    #[test]
    fn spectral_knight_hex_applies_two_and_stamps_applier() {
        use sts2_core::CreatureUid;
        let owner = CreatureUid::new(1).expect("nz");
        let mut state = CombatState::default();
        spectral_knight_hex_effect(&mut state, owner);
        assert_eq!(player_power(&state, PowerKind::Hex), 2, "Hex(2) applied");
        let applier = state
            .powers
            .iter()
            .find(|p| p.kind == PowerKind::Hex)
            .and_then(|p| p.applier);
        assert_eq!(applier, Some(owner), "Hex's applier stamped");
    }

    /// `slimed_berserker_vomit_ichor_effect` (line 561): adds 10 Slimed cards
    /// to the player's discard pile. Kills the body→`()` mutant.
    #[test]
    fn slimed_berserker_vomit_ichor_adds_ten_slimed_to_discard() {
        use sts2_core::cards::CardId;
        use sts2_core::CreatureUid;
        let mut state = CombatState::default();
        let pre = state.player.discard.len();
        slimed_berserker_vomit_ichor_effect(&mut state, CreatureUid::new(1).expect("nz"));
        assert_eq!(
            state.player.discard.len(),
            pre + 10,
            "VOMIT_ICHOR adds 10 Slimed to discard"
        );
        for &uid in state.player.discard.iter().skip(pre) {
            assert_eq!(
                state.cards[uid.0.get() as usize - 1].card_id,
                CardId::Slimed,
                "spawned cards are Slimed"
            );
        }
    }

    #[test]
    fn scroll_of_biting_more_teeth_applies_strength_two_self() {
        use sts2_core::{CreatureUid, MonsterKind};
        let mut combat = combat_with_monster(MonsterKind::ScrollOfBiting, "ScrollOfBiting");
        scroll_of_biting_more_teeth_effect(&mut combat, CreatureUid::new(1).expect("nz"));
        assert_eq!(self_power(&combat, PowerKind::Strength), 2);
    }

    /// `magi_knight_power_shield_effect` (line 2116): gains 5 block on self.
    /// Kills the body→`()` mutant.
    #[test]
    fn magi_knight_power_shield_gains_five_block_self() {
        use sts2_core::MonsterKind;
        let mut combat = CombatState::default();
        let owner = push_enemy(&mut combat, 1, MonsterKind::MagiKnight, 50);
        magi_knight_power_shield_effect(&mut combat, owner);
        assert_eq!(
            creature_block(&combat, owner),
            5,
            "PowerShield gains 5 block"
        );
    }

    /// `queen_youre_mine_effect` (line 2486): applies Frail/Weak/Vulnerable
    /// (99 each) to the player. Kills the body→`()` mutant.
    #[test]
    fn queen_youre_mine_applies_max_debuffs_to_player() {
        use sts2_core::CreatureUid;
        let mut state = CombatState::default();
        queen_youre_mine_effect(&mut state, CreatureUid::new(1).expect("nz"));
        assert_eq!(player_power(&state, PowerKind::Frail), 99);
        assert_eq!(player_power(&state, PowerKind::Weak), 99);
        assert_eq!(player_power(&state, PowerKind::Vulnerable), 99);
    }

    #[test]
    fn queen_enrage_applies_strength_two_self() {
        use sts2_core::{CreatureUid, MonsterKind};
        let mut combat = combat_with_monster(MonsterKind::Queen, "Queen");
        queen_enrage_effect(&mut combat, CreatureUid::new(1).expect("nz"));
        assert_eq!(self_power(&combat, PowerKind::Strength), 2);
    }

    /// `adaptable_after_death` (lines 2840, 2897, 2905, 2916, 2929): on the
    /// FIRST revive the Adaptable lookup (`p.id == pid && p.kind ==
    /// Adaptable`) must find the power, revive to SecondFormHp, apply
    /// PainfulStabs, increment the counter, and seed the AI counter. Kills the
    /// `==`/`!=` mutants on the various power-id/kind lookups by asserting the
    /// observable first-revive outcome with an AI attached.
    #[test]
    fn adaptable_first_revive_reads_power_and_seeds_ai_counter() {
        use std::num::NonZeroU32;

        use smallvec::SmallVec;
        use sts2_core::monsters::test_subject;
        use sts2_core::{
            Creature, CreatureUid, IntentHistory, MonsterId, MonsterKind, Power, PowerUid,
        };

        let mut state = CombatState::default();
        let owner_raw = NonZeroU32::new(1).expect("nz");
        let owner = CreatureUid(owner_raw);
        let adaptable_pid = NonZeroU32::new(1).expect("nz");
        let mut powers: SmallVec<[PowerUid; 8]> = SmallVec::new();
        powers.push(PowerUid(adaptable_pid));
        state
            .powers
            .push(Power::new(adaptable_pid, PowerKind::Adaptable, 1));
        state.creatures.push(Creature {
            id: owner_raw,
            current_hp: 0,
            max_hp: test_subject::FIRST_FORM_HP,
            block: 0,
            powers,
            species: Some(MonsterKind::TestSubject),
            monster_id: MonsterId("TestSubject"),
            intent: None,
            intent_history: IntentHistory::default(),
            ai: Some(create_test_subject_ai()),
        });
        state.enemy_uids.push(owner);

        adaptable_after_death(&mut state, owner);

        let ts = state.creatures.iter().find(|c| c.id == owner_raw).unwrap();
        assert_eq!(
            ts.current_hp,
            test_subject::SECOND_FORM_HP,
            "first revive heals to SecondFormHp"
        );
        assert_eq!(
            self_power(&state, PowerKind::PainfulStabs),
            1,
            "first revive applies PainfulStabs(1)"
        );
        let adaptable_ctr = state
            .powers
            .iter()
            .find(|p| p.id == adaptable_pid)
            .map_or(-1, |p| p.counter);
        assert_eq!(adaptable_ctr, 1, "Adaptable counter incremented to 1");
        let ai_ctr = ts.ai.as_ref().map(MonsterAi::counter);
        assert_eq!(ai_ctr, Some(1), "AI counter seeded with respawn count");
    }

    /// `adaptable_after_death` SECOND-revive branch (lines 2905, 2916).
    /// Driving the revive with the Adaptable counter already at 1 routes into
    /// the `respawns_after == 2` arm, which retains `state.player.powers`
    /// dropping the PainfulStabs uid (2905) and the Adaptable uid (2916) — a
    /// `==` retain would instead keep ONLY that uid and drop every other
    /// player-list entry. We seed the PainfulStabs + Adaptable uids onto
    /// `state.player.powers` (alongside a decoy) so the player-list retains are
    /// observable, and assert the decoy survives while both target uids are
    /// stripped. (The `p.id == pid`→`!=` mutant on line 2897 is equivalent: the
    /// `&& p.kind == PainfulStabs` guard uniquely identifies the single
    /// PainfulStabs power, so inverting the id-match still locates it via any
    /// other power-uid.)
    #[test]
    fn adaptable_second_revive_strips_painful_stabs_and_adaptable_from_all_lists() {
        use std::num::NonZeroU32;

        use smallvec::SmallVec;
        use sts2_core::monsters::test_subject;
        use sts2_core::{
            Creature, CreatureUid, IntentHistory, MonsterId, MonsterKind, Power, PowerUid,
        };

        let mut state = CombatState::default();
        let owner_raw = NonZeroU32::new(1).expect("nz");
        let owner = CreatureUid(owner_raw);
        let adaptable_pid = NonZeroU32::new(10).expect("nz");
        let painful_pid = NonZeroU32::new(11).expect("nz");
        let decoy_pid = NonZeroU32::new(12).expect("nz");

        // Adaptable counter already 1 → this revive is the SECOND.
        let mut adaptable = Power::new(adaptable_pid, PowerKind::Adaptable, 1);
        adaptable.counter = 1;
        state.powers.push(adaptable);
        state
            .powers
            .push(Power::new(painful_pid, PowerKind::PainfulStabs, 1));
        state
            .powers
            .push(Power::new(decoy_pid, PowerKind::Strength, 5));

        let mut owner_powers: SmallVec<[PowerUid; 8]> = SmallVec::new();
        owner_powers.push(PowerUid(adaptable_pid));
        owner_powers.push(PowerUid(painful_pid));
        state.creatures.push(Creature {
            id: owner_raw,
            current_hp: 0,
            max_hp: test_subject::SECOND_FORM_HP,
            block: 0,
            powers: owner_powers,
            species: Some(MonsterKind::TestSubject),
            monster_id: MonsterId("TestSubject"),
            intent: None,
            intent_history: IntentHistory::default(),
            ai: Some(create_test_subject_ai()),
        });
        state.enemy_uids.push(owner);
        // Mirror the target uids + a decoy onto the player legacy list so the
        // `state.player.powers.retain` lines have observable effect.
        state.player.powers.push(PowerUid(painful_pid));
        state.player.powers.push(PowerUid(adaptable_pid));
        state.player.powers.push(PowerUid(decoy_pid));

        adaptable_after_death(&mut state, owner);

        // Second revive heals to ThirdFormHp.
        let ts = state.creatures.iter().find(|c| c.id == owner_raw).unwrap();
        assert_eq!(ts.current_hp, test_subject::THIRD_FORM_HP);
        // PainfulStabs removed from the arena (kills the 2897 `==`→`!=`).
        assert!(
            !state.powers.iter().any(|p| p.id == painful_pid),
            "PainfulStabs record removed (kind-scoped find)"
        );
        // Adaptable removed from the arena.
        assert!(!state.powers.iter().any(|p| p.id == adaptable_pid));
        // Player legacy list: both target uids stripped, decoy survives
        // (kills the 2905 + 2916 `!=`→`==` retains).
        assert!(
            !state.player.powers.iter().any(|u| u.0 == painful_pid),
            "PainfulStabs uid stripped from player list (2905)"
        );
        assert!(
            !state.player.powers.iter().any(|u| u.0 == adaptable_pid),
            "Adaptable uid stripped from player list (2916)"
        );
        assert!(
            state.player.powers.iter().any(|u| u.0 == decoy_pid),
            "decoy player power survives both retains"
        );
    }
}
