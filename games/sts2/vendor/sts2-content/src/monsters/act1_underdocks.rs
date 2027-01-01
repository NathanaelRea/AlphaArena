// Doc comments use upper-snake-case DSL state names (e.g. `SLEEP_CHECK`,
// `RAMMING_SPEED`) that clippy flags as missing-backticks identifiers.
// They are state-id strings, not Rust paths.
#![allow(clippy::doc_markdown)]

//! Act-4 monster ports (bead sts2-rs-rgm).
//!
//! Ported from sts2-rl-agent@01c094d:sts2_env/monsters/act4.py
//!
//! Ports the 22 monsters from
//! `sts2-rl-agent@01c094d:sts2_env/monsters/act4.py` (630 LOC) to
//! data-driven `MonsterAi` instances. Conventions match [`super::act1_overgrowth`],
//! [`super::act2_hive`], and [`super::act3_glory`]:
//!
//! - Effect bodies are no-ops; intent metadata is preserved.
//! - Constructors return `MonsterAi` only.
//! - `Intent::Summon` landed via bead `sts2-rs-47p5` and is wired here
//!   (bead `sts2-rs-r9pl`) for LivingFog SPAWN.
//!   `Intent::Escape` / `Intent::DeathBlow` do not yet exist in
//!   [`sts2_core::monsters::Intent`]; FatGremlin FLEE and GasBomb
//!   EXPLODE continue to emit
//!   [`sts2_core::monsters::Intent::Unknown`] with a TODO referencing
//!   the follow-up bead that adds the variants.
//! - LagavulinMatriarch's `SLEEP_CHECK` is the parity-critical
//!   `ConditionalBranchState` for the `AsleepPower` mechanic. Python's
//!   predicate reads a per-instance `_state["asleep"]` flag; our
//!   `ConditionFn` can't close over that, so we adopt the
//!   combat-global proxy from [`super::act2_hive`]: `combat.round < 3` is
//!   the surrogate for the 3-turn ASLEEP duration applied at spawn. The
//!   parity test mutates `combat.round` to walk both branches.
//!
//! See [`super::act2_hive`] for the full predicate-evaluation contract.

use std::collections::BTreeMap;

use smallvec::smallvec;
use sts2_core::monster_ai::{
    ConditionFn, ConditionalBranch, ConditionalBranchState, MonsterAi, MonsterState,
    MoveRepeatType, RandomBranchState, WeightedBranch,
};
use sts2_core::monsters::Intent;
use sts2_core::powers::PowerKind;
use sts2_core::CombatState;

use super::dsl::{
    always_true, br, cb, cb_owner, mv, mv_eff, proto_ai, proto_ais, stun_mv, ProtoAis,
};
use super::{apply_power_to_player_via_legacy_surface, apply_signed_power_to_player};


fn thievery_steal(state: &mut CombatState, owner: sts2_core::CreatureUid) {
    if state.is_over || state.player.current_hp <= 0 || state.gold <= 0 {
        return;
    }
    // A thief that died during its own attack takes nothing.
    if !state.creatures.iter().any(|c| c.id == owner.0 && c.current_hp > 0) {
        return;
    }
    let uids: smallvec::SmallVec<[sts2_core::PowerUid; 8]> = state
        .creatures
        .iter()
        .find(|c| c.id == owner.0)
        .map(|c| c.powers.clone())
        .unwrap_or_default();
    for puid in uids {
        let Some(cap) = state
            .powers
            .get_by_id(puid.0)
            .filter(|p| p.kind == PowerKind::Thievery)
            .map(|p| p.amount)
        else {
            continue;
        };
        let take = cap.min(state.gold).max(0);
        if take == 0 {
            continue;
        }
        state.gold -= take;
        if let Some(p) = state.powers.get_mut_by_id(puid.0) {
            p.counter = p.counter.saturating_add(take);
        }
    }
}

fn gremlin_merc_gimme_effect(state: &mut CombatState, owner: sts2_core::CreatureUid) {
    thievery_steal(state, owner);
}

fn gremlin_merc_double_smash_effect(state: &mut CombatState, owner: sts2_core::CreatureUid) {
    thievery_steal(state, owner);
    apply_power_to_player_via_legacy_surface(state, PowerKind::Weak, 2);
}

fn gremlin_merc_hehe_effect(state: &mut CombatState, owner: sts2_core::CreatureUid) {
    thievery_steal(state, owner);
    sts2_core::card_effects::apply_power_to_creature(state, owner, PowerKind::Strength, 2);
}

fn corpse_slug_goop_effect(state: &mut CombatState, _owner: sts2_core::CreatureUid) {
    apply_power_to_player_via_legacy_surface(state, PowerKind::Frail, 2);
}

fn phantasmal_gardener_enlarge_effect(state: &mut CombatState, owner: sts2_core::CreatureUid) {
    let amount = crate::ascension_scaling::scaled_buff(
        state.ascension,
        state.game_version,
        sts2_core::MonsterKind::PhantasmalGardener,
        "ENLARGE",
        PowerKind::Strength,
        2,
    );
    sts2_core::card_effects::apply_power_to_creature(state, owner, PowerKind::Strength, amount);
}

fn skittish_after_damage(
    state: &mut CombatState,
    owner: sts2_core::CreatureUid,
    dealer: sts2_core::hooks::CreatureRef,
    props: sts2_core::hooks::ValueProps,
    unblocked_damage: i32,
) -> sts2_core::card_effects::EffectResult {
    use sts2_core::hooks::{CreatureRef, ValueProps};
    if unblocked_damage == 0 || !props.contains(ValueProps::MOVE) {
        return sts2_core::card_effects::EffectResult::NotImplemented;
    }
    let card_sourced = match dealer {
        CreatureRef::Player => true,
        CreatureRef::Enemy(uid) => state.player.pet_uid == Some(uid),
        CreatureRef::Ally(_) | CreatureRef::Nobody => false,
    };
    if !card_sourced {
        return sts2_core::card_effects::EffectResult::NotImplemented;
    }
    // `!HasGainedBlockThisTurn` (`counter == 0`) → arm the grant.
    let pid: Option<std::num::NonZeroU32> = state
        .creatures
        .iter()
        .find(|c| c.id == owner.0)
        .and_then(|c| {
            c.powers.iter().find_map(|puid| {
                state
                    .powers
                    .iter()
                    .find(|p| {
                        p.id == puid.0
                            && p.kind == PowerKind::Skittish
                            && p.amount > 0
                            && p.counter == 0
                    })
                    .map(|p| p.id)
            })
        });
    let Some(pid) = pid else {
        return sts2_core::card_effects::EffectResult::NotImplemented;
    };
    if let Some(p) = state.powers.get_mut_by_id(pid) {
        p.skip_next_tick = true;
    }
    sts2_core::card_effects::EffectResult::Resolved
}

/// Idempotent installer for SkittishPower's `AfterDamageReceived` latch.
/// Called via a `Once` guard from [`create_phantasmal_gardener_ai`] — every
/// gardener spawn flows through it, so the handler is present before any
/// combat damage event. Safe to call from multiple boot paths.
pub fn install_skittish_handlers() {
    sts2_core::monster_power_effects::register_after_damage_received_for_power(
        PowerKind::Skittish,
        skittish_after_damage,
    );
}

fn skulking_colony_inertia_effect(state: &mut CombatState, owner: sts2_core::CreatureUid) {
    let amount = crate::ascension_scaling::scaled_buff(
        state.ascension,
        state.game_version,
        sts2_core::MonsterKind::SkulkingColony,
        "INERTIA_MOVE",
        PowerKind::Strength,
        2,
    );
    sts2_core::card_effects::apply_power_to_creature(state, owner, PowerKind::Strength, amount);
}

fn calcified_cultist_incantation_effect(state: &mut CombatState, owner: sts2_core::CreatureUid) {
    sts2_core::card_effects::apply_power_to_creature(state, owner, PowerKind::Ritual, 2);
}

fn damp_cultist_incantation_effect(state: &mut CombatState, owner: sts2_core::CreatureUid) {
    let amount = crate::ascension_scaling::scaled_buff(
        state.ascension,
        state.game_version,
        sts2_core::MonsterKind::DampCultist,
        "INCANTATION",
        PowerKind::Ritual,
        5,
    );
    sts2_core::card_effects::apply_power_to_creature(state, owner, PowerKind::Ritual, amount);
}

fn fossil_stalker_tackle_effect(state: &mut CombatState, _owner: sts2_core::CreatureUid) {
    apply_power_to_player_via_legacy_surface(state, PowerKind::Frail, 1);
}

fn punch_construct_fast_punch_effect(state: &mut CombatState, _owner: sts2_core::CreatureUid) {
    apply_power_to_player_via_legacy_surface(state, PowerKind::Frail, 1);
}

fn sludge_spinner_oil_spray_effect(state: &mut CombatState, _owner: sts2_core::CreatureUid) {
    apply_power_to_player_via_legacy_surface(state, PowerKind::Weak, 1);
}

fn sludge_spinner_rage_effect(state: &mut CombatState, owner: sts2_core::CreatureUid) {
    sts2_core::card_effects::apply_power_to_creature(state, owner, PowerKind::Strength, 3);
}

fn sewer_clam_pressurize_effect(state: &mut CombatState, owner: sts2_core::CreatureUid) {
    sts2_core::card_effects::apply_power_to_creature(state, owner, PowerKind::Strength, 4);
}

fn lagavulin_soul_siphon_effect(state: &mut CombatState, owner: sts2_core::CreatureUid) {
    apply_signed_power_to_player(state, PowerKind::Strength, -2);
    apply_signed_power_to_player(state, PowerKind::Dexterity, -2);
    sts2_core::card_effects::apply_power_to_creature(state, owner, PowerKind::Strength, 2);
}

// ────────────────────────────────────────────────────────────────────────────
// Weak / Normal encounters
// ────────────────────────────────────────────────────────────────────────────

/// `CorpseSlug` — WHIP_SLAP → GLOMP → GOOP → WHIP_SLAP. `starter_idx`
/// rotates the initial state (0=WHIP_SLAP, 1=GLOMP, 2=GOOP).
pub fn create_corpse_slug_ai(starter_idx: u8) -> MonsterAi {
    let mut s = BTreeMap::new();
    s.insert(
        "WHIP_SLAP",
        mv(
            "WHIP_SLAP",
            smallvec![Intent::MultiAttack { damage: 3, hits: 2 }],
            "GLOMP",
        ),
    );
    s.insert("STUNNED", stun_mv("STUNNED", "WHIP_SLAP"));
    s.insert(
        "GLOMP",
        mv("GLOMP", smallvec![Intent::Attack { damage: 8 }], "GOOP"),
    );
    s.insert(
        "GOOP",
        mv_eff(
            "GOOP",
            smallvec![Intent::Debuff {
                kind: PowerKind::Frail,
                amount: 2
            }],
            "WHIP_SLAP",
            corpse_slug_goop_effect,
        ),
    );
    let initial = match starter_idx {
        1 => "GLOMP",
        2 => "GOOP",
        _ => "WHIP_SLAP",
    };
    MonsterAi::new(s, initial)
}

fn seapunk_bubble_burp_effect(state: &mut CombatState, owner: sts2_core::CreatureUid) {
    let block = crate::ascension_scaling::tough_block(
        state.ascension,
        sts2_core::MonsterKind::Seapunk,
        "BUBBLE_BURP",
        7,
    );
    sts2_core::hooks::apply_effects(
        state,
        &[sts2_core::hooks::Effect::GainBlockCreature {
            target: sts2_core::hooks::CreatureRef::Enemy(owner),
            amount: block,
        }],
    );
    let amount = crate::ascension_scaling::scaled_buff(
        state.ascension,
        state.game_version,
        sts2_core::MonsterKind::Seapunk,
        "BUBBLE_BURP",
        PowerKind::Strength,
        1,
    );
    sts2_core::card_effects::apply_power_to_creature(state, owner, PowerKind::Strength, amount);
}

pub fn create_seapunk_ai() -> MonsterAi {
    let mut s = BTreeMap::new();
    s.insert(
        "SEA_KICK",
        mv(
            "SEA_KICK",
            smallvec![Intent::Attack { damage: 11 }],
            "SPINNING_KICK",
        ),
    );
    s.insert(
        "SPINNING_KICK",
        mv(
            "SPINNING_KICK",
            smallvec![Intent::MultiAttack { damage: 2, hits: 4 }],
            "BUBBLE_BURP",
        ),
    );
    s.insert(
        "BUBBLE_BURP",
        mv_eff(
            "BUBBLE_BURP",
            smallvec![
                Intent::Buff {
                    kind: PowerKind::Strength,
                    amount: 1
                },
                Intent::Defend { block: 7 }
            ],
            "SEA_KICK",
            seapunk_bubble_burp_effect,
        ),
    );
    MonsterAi::new(s, "SEA_KICK")
}

pub fn create_sludge_spinner_ai() -> MonsterAi {
    let mut s = BTreeMap::new();
    s.insert(
        "RAND",
        MonsterState::RandomBranch(RandomBranchState {
            id: "RAND",
            branches: smallvec![
                br("OIL_SPRAY", MoveRepeatType::CannotRepeat, 1, 1.0),
                br("SLAM", MoveRepeatType::CannotRepeat, 1, 1.0),
                br("RAGE", MoveRepeatType::CannotRepeat, 1, 1.0),
            ],
        }),
    );
    s.insert(
        "OIL_SPRAY",
        mv_eff(
            "OIL_SPRAY",
            smallvec![
                Intent::Attack { damage: 8 },
                Intent::Debuff {
                    kind: PowerKind::Weak,
                    amount: 1
                }
            ],
            "RAND",
            sludge_spinner_oil_spray_effect,
        ),
    );
    s.insert(
        "SLAM",
        mv("SLAM", smallvec![Intent::Attack { damage: 11 }], "RAND"),
    );
    s.insert(
        "RAGE",
        mv_eff(
            "RAGE",
            smallvec![
                Intent::Attack { damage: 6 },
                Intent::Buff {
                    kind: PowerKind::Strength,
                    amount: 3
                }
            ],
            "RAND",
            sludge_spinner_rage_effect,
        ),
    );
    MonsterAi::new(s, "OIL_SPRAY")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToadpoleSlot {
    First,
    Second,
    Other,
}

const TOADPOLE_THORNS: i32 = 2;

fn toadpole_spiken_effect(state: &mut CombatState, owner: sts2_core::CreatureUid) {
    sts2_core::card_effects::apply_power_to_creature(
        state,
        owner,
        PowerKind::Thorns,
        TOADPOLE_THORNS,
    );
}

fn toadpole_spike_spit_effect(state: &mut CombatState, owner: sts2_core::CreatureUid) {
    decrement_creature_power(state, owner, PowerKind::Thorns, TOADPOLE_THORNS);
}

fn decrement_creature_power(
    state: &mut CombatState,
    owner: sts2_core::CreatureUid,
    kind: PowerKind,
    amount: i32,
) {
    let power_uids = match state.creatures.iter().find(|c| c.id == owner.0) {
        Some(c) => c.powers.clone(),
        None => return,
    };
    let pid = power_uids.iter().copied().find_map(|uid| {
        state
            .powers
            .get_by_id(uid.0)
            .filter(|p| p.kind == kind && p.amount > 0)
            .map(|_| uid.0)
    });
    let Some(pid) = pid else {
        return;
    };
    let mut remove = false;
    if let Some(p) = state.powers.get_mut_by_id(pid) {
        p.amount = (p.amount - amount).max(0);
        remove = p.amount == 0;
    }
    if remove {
        state.powers.retain(|p| p.id != pid);
        for c in &mut state.creatures {
            c.powers.retain(|u| u.0 != pid);
        }
    }
}

pub fn create_toadpole_ai(slot: ToadpoleSlot) -> MonsterAi {
    let mut s = BTreeMap::new();
    s.insert(
        "SPIKE_SPIT_MOVE",
        mv_eff(
            "SPIKE_SPIT_MOVE",
            smallvec![Intent::MultiAttack { damage: 3, hits: 3 }],
            "WHIRL_MOVE",
            toadpole_spike_spit_effect,
        ),
    );
    s.insert(
        "WHIRL_MOVE",
        mv(
            "WHIRL_MOVE",
            smallvec![Intent::Attack { damage: 7 }],
            "SPIKEN_MOVE",
        ),
    );
    s.insert(
        "SPIKEN_MOVE",
        mv_eff(
            "SPIKEN_MOVE",
            smallvec![Intent::Buff {
                kind: PowerKind::Thorns,
                amount: TOADPOLE_THORNS
            }],
            "SPIKE_SPIT_MOVE",
            toadpole_spiken_effect,
        ),
    );
    let initial = match slot {
        ToadpoleSlot::First => "SPIKEN_MOVE",
        ToadpoleSlot::Second | ToadpoleSlot::Other => "WHIRL_MOVE",
    };
    MonsterAi::new(s, initial)
}

/// `CalcifiedCultist` — INCANTATION → DARK_STRIKE (self-loop).
pub fn create_calcified_cultist_ai() -> MonsterAi {
    let mut s = BTreeMap::new();
    s.insert(
        "INCANTATION",
        mv_eff(
            "INCANTATION",
            smallvec![Intent::Buff {
                kind: PowerKind::Ritual,
                amount: 2
            }],
            "DARK_STRIKE",
            calcified_cultist_incantation_effect,
        ),
    );
    s.insert(
        "DARK_STRIKE",
        mv(
            "DARK_STRIKE",
            smallvec![Intent::Attack { damage: 9 }],
            "DARK_STRIKE",
        ),
    );
    MonsterAi::new(s, "INCANTATION")
}

/// `DampCultist` — INCANTATION (Ritual+5) → DARK_STRIKE (1 dmg
/// self-loop).
pub fn create_damp_cultist_ai() -> MonsterAi {
    let mut s = BTreeMap::new();
    s.insert(
        "INCANTATION",
        mv_eff(
            "INCANTATION",
            smallvec![Intent::Buff {
                kind: PowerKind::Ritual,
                amount: 5
            }],
            "DARK_STRIKE",
            damp_cultist_incantation_effect,
        ),
    );
    s.insert(
        "DARK_STRIKE",
        mv(
            "DARK_STRIKE",
            smallvec![Intent::Attack { damage: 1 }],
            "DARK_STRIKE",
        ),
    );
    MonsterAi::new(s, "INCANTATION")
}

pub fn create_fossil_stalker_ai() -> MonsterAi {
    let mut s = BTreeMap::new();
    s.insert(
        "RAND",
        MonsterState::RandomBranch(RandomBranchState {
            id: "RAND",
            branches: smallvec![
                br("LATCH", MoveRepeatType::CanRepeatXTimes, 2, 1.0),
                br("TACKLE", MoveRepeatType::CanRepeatXTimes, 2, 1.0),
                br("LASH", MoveRepeatType::CanRepeatXTimes, 2, 1.0),
            ],
        }),
    );
    s.insert(
        "TACKLE",
        mv_eff(
            "TACKLE",
            smallvec![
                Intent::Attack { damage: 9 },
                Intent::Debuff {
                    kind: PowerKind::Frail,
                    amount: 1
                }
            ],
            "RAND",
            fossil_stalker_tackle_effect,
        ),
    );
    s.insert(
        "LATCH",
        mv("LATCH", smallvec![Intent::Attack { damage: 12 }], "RAND"),
    );
    s.insert(
        "LASH",
        mv(
            "LASH",
            smallvec![Intent::MultiAttack { damage: 3, hits: 2 }],
            "RAND",
        ),
    );
    MonsterAi::new(s, "LATCH")
}

pub fn create_sneaky_gremlin_ai() -> MonsterAi {
    thread_local! {
        static PROTO: ProtoAis<1> = const { proto_ais() };
    }
    proto_ai(&PROTO, 0, build_sneaky_gremlin_ai)
}

pub(crate) fn build_sneaky_gremlin_ai() -> MonsterAi {
    let mut s = BTreeMap::new();
    s.insert("SPAWNED", mv("SPAWNED", smallvec![Intent::Stun], "TACKLE"));
    s.insert(
        "TACKLE",
        mv("TACKLE", smallvec![Intent::Attack { damage: 9 }], "TACKLE"),
    );
    MonsterAi::new(s, "SPAWNED")
}

pub fn create_fat_gremlin_ai() -> MonsterAi {
    thread_local! {
        static PROTO: ProtoAis<1> = const { proto_ais() };
    }
    proto_ai(&PROTO, 0, build_fat_gremlin_ai)
}

pub(crate) fn build_fat_gremlin_ai() -> MonsterAi {
    let mut s = BTreeMap::new();
    s.insert("SPAWNED", mv("SPAWNED", smallvec![Intent::Stun], "FLEE"));
    s.insert("FLEE", mv("FLEE", smallvec![Intent::Escape], "FLEE"));
    MonsterAi::new(s, "SPAWNED")
}

pub fn surprise_after_death_spawn(state: &mut CombatState, owner: sts2_core::CreatureUid) {
    use sts2_core::MonsterKind;

    let telegraph = state.side == sts2_core::Side::Player;

    if state.game_version >= sts2_core::GameVersion::V0_111_0 {
        surprise_after_death_spawn_v0111(state, owner, telegraph);
        return;
    }

    for kind in [MonsterKind::SneakyGremlin, MonsterKind::FatGremlin] {
        let uid = state.spawn_enemy(kind);
        // Scaled like the encounter's own monsters (GH #847).
        let ai = crate::monster_dispatch::build_spawned_ai(
            state,
            kind,
            crate::monster_dispatch::MonsterSpawnArgs::None,
        );
        let initial_intent = if telegraph {
            ai.current_move().intents.first().copied()
        } else {
            None
        };
        state.set_creature_ai(uid, ai);
        if let Some(c) = state.creatures.iter_mut().find(|c| c.id == uid.0) {
            c.intent = initial_intent;
        }
        if kind == MonsterKind::FatGremlin {
            transfer_thievery_gold_as_heist(state, owner, uid);
        }
    }
}

fn surprise_after_death_spawn_v0111(
    state: &mut CombatState,
    owner: sts2_core::CreatureUid,
    telegraph: bool,
) {
    use sts2_core::MonsterKind;

    let taken: std::collections::HashSet<i32> = state
        .enemy_uids
        .iter()
        .filter_map(|u| {
            state
                .creatures
                .iter()
                .find(|c| c.id == u.0 && c.current_hp > 0)
                .map(|c| c.max_hp)
        })
        .collect();
    let end = state.enemy_uids.len();
    let fat = state.spawn_enemy_at_index_with_taken(MonsterKind::FatGremlin, end, &taken);
    transfer_thievery_gold_as_heist(state, owner, fat);
    let fat_at = state
        .enemy_uids
        .iter()
        .position(|u| *u == fat)
        .unwrap_or(state.enemy_uids.len());
    let sneaky = state.spawn_enemy_at_index_with_taken(MonsterKind::SneakyGremlin, fat_at, &taken);
    for (uid, kind) in [
        (sneaky, MonsterKind::SneakyGremlin),
        (fat, MonsterKind::FatGremlin),
    ] {
        // Scaled like the encounter's own monsters (GH #847).
        let ai = crate::monster_dispatch::build_spawned_ai(
            state,
            kind,
            crate::monster_dispatch::MonsterSpawnArgs::None,
        );
        let initial_intent = if telegraph {
            ai.current_move().intents.first().copied()
        } else {
            None
        };
        state.set_creature_ai(uid, ai);
        if let Some(c) = state.creatures.iter_mut().find(|c| c.id == uid.0) {
            c.intent = initial_intent;
        }
    }
}

fn transfer_thievery_gold_as_heist(
    state: &mut CombatState,
    owner: sts2_core::CreatureUid,
    fat_gremlin: sts2_core::CreatureUid,
) {
    let stolen: Vec<i32> = state
        .creatures
        .iter()
        .find(|c| c.id == owner.0)
        .map(|c| {
            c.powers
                .iter()
                .filter_map(|puid| {
                    state
                        .powers
                        .iter()
                        .find(|p| p.id == puid.0 && p.kind == PowerKind::Thievery)
                        .map(|p| p.counter)
                })
                .collect()
        })
        .unwrap_or_default();
    for amount in stolen {
        if amount > 0 {
            sts2_core::card_effects::apply_power_to_creature(
                state,
                fat_gremlin,
                PowerKind::Heist,
                amount,
            );
        }
    }
}

/// `GremlinMerc` — GIMME → DOUBLE_SMASH → HEHE → GIMME.
pub fn create_gremlin_merc_ai() -> MonsterAi {
    let mut s = BTreeMap::new();
    s.insert(
        "GIMME",
        mv_eff(
            "GIMME",
            smallvec![Intent::MultiAttack { damage: 7, hits: 2 }],
            "DOUBLE_SMASH",
            gremlin_merc_gimme_effect,
        ),
    );
    s.insert(
        "DOUBLE_SMASH",
        mv_eff(
            "DOUBLE_SMASH",
            smallvec![
                Intent::MultiAttack { damage: 6, hits: 2 },
                Intent::Debuff {
                    kind: PowerKind::Weak,
                    amount: 2
                }
            ],
            "HEHE",
            gremlin_merc_double_smash_effect,
        ),
    );
    s.insert(
        "HEHE",
        mv_eff(
            "HEHE",
            smallvec![
                Intent::Attack { damage: 8 },
                Intent::Buff {
                    kind: PowerKind::Strength,
                    amount: 2
                }
            ],
            "GIMME",
            gremlin_merc_hehe_effect,
        ),
    );
    MonsterAi::new(s, "GIMME")
}

fn haunted_ship_haunt_effect(state: &mut CombatState, _owner: sts2_core::CreatureUid) {
    use sts2_core::card_effects::PileKind;
    apply_power_to_player_via_legacy_surface(state, PowerKind::Weak, 3);
    for _ in 0..5 {
        let _ = super::super::cards::status::spawn_dazed(state, PileKind::Discard);
    }
}

pub fn create_haunted_ship_ai() -> MonsterAi {
    let mut s = BTreeMap::new();
    s.insert(
        "HAUNT_MOVE",
        mv_eff(
            "HAUNT_MOVE",
            smallvec![
                Intent::Debuff {
                    kind: PowerKind::Weak,
                    amount: 3
                },
                Intent::StatusCard
            ],
            "SWIPE_MOVE",
            haunted_ship_haunt_effect,
        ),
    );
    s.insert(
        "SWIPE_MOVE",
        mv(
            "SWIPE_MOVE",
            smallvec![Intent::Attack { damage: 13 }],
            "STOMP_MOVE",
        ),
    );
    s.insert(
        "STOMP_MOVE",
        mv(
            "STOMP_MOVE",
            smallvec![Intent::MultiAttack { damage: 4, hits: 3 }],
            "SWIPE_MOVE",
        ),
    );
    MonsterAi::new(s, "HAUNT_MOVE")
}

pub fn create_gas_bomb_ai() -> MonsterAi {
    thread_local! {
        static PROTO: ProtoAis<1> = const { proto_ais() };
    }
    proto_ai(&PROTO, 0, build_gas_bomb_ai)
}

pub(crate) fn build_gas_bomb_ai() -> MonsterAi {
    let mut s = BTreeMap::new();
    s.insert(
        "EXPLODE",
        mv(
            "EXPLODE",
            smallvec![Intent::DeathBlow { damage: 8 }],
            "EXPLODE",
        ),
    );
    MonsterAi::new(s, "EXPLODE")
}

fn living_fog_advanced_gas_effect(state: &mut CombatState, _owner: sts2_core::CreatureUid) {
    apply_power_to_player_via_legacy_surface(state, PowerKind::Smoggy, 1);
}

const LIVING_FOG_BOMB_SLOTS: usize = 5;

fn living_fog_bloat_effect(state: &mut CombatState, owner: sts2_core::CreatureUid) {
    // Dead bombs stay in enemy_uids, but their slots are free for Bloat.
    let live_bombs = state
        .enemy_uids
        .iter()
        .filter_map(|u| sts2_core::creature_by_id(&state.creatures, u.0))
        .filter(|c| c.current_hp > 0 && c.species == Some(sts2_core::MonsterKind::GasBomb))
        .count();
    if live_bombs >= LIVING_FOG_BOMB_SLOTS {
        return;
    }
    let at = state
        .enemy_uids
        .iter()
        .position(|&u| u == owner)
        .unwrap_or(state.enemy_uids.len());
    let uid = state.spawn_enemy_at_index(sts2_core::MonsterKind::GasBomb, at);
    // EXPLODE scales at A9+ like an encounter member's attack (GH #847).
    let ai = crate::monster_dispatch::build_spawned_ai(
        state,
        sts2_core::MonsterKind::GasBomb,
        crate::monster_dispatch::MonsterSpawnArgs::None,
    );
    state.set_creature_ai(uid, ai);
}

pub fn create_living_fog_ai() -> MonsterAi {
    let mut s = BTreeMap::new();
    s.insert(
        "ADVANCED_GAS",
        mv_eff(
            "ADVANCED_GAS",
            smallvec![
                Intent::Attack { damage: 8 },
                Intent::Debuff {
                    kind: PowerKind::Smoggy,
                    amount: 1
                }
            ],
            "BLOAT",
            living_fog_advanced_gas_effect,
        ),
    );
    s.insert(
        "BLOAT",
        mv_eff(
            "BLOAT",
            smallvec![Intent::Attack { damage: 5 }, Intent::Summon],
            "SUPER_GAS_BLAST",
            living_fog_bloat_effect,
        ),
    );
    s.insert(
        "SUPER_GAS_BLAST",
        mv(
            "SUPER_GAS_BLAST",
            smallvec![Intent::Attack { damage: 8 }],
            "BLOAT",
        ),
    );
    MonsterAi::new(s, "ADVANCED_GAS")
}

pub fn create_punch_construct_ai(starts_with_fast_punch: bool) -> MonsterAi {
    let mut s = BTreeMap::new();
    s.insert(
        "READY",
        mv(
            "READY",
            smallvec![Intent::Defend { block: 10 }],
            "FAST_PUNCH",
        ),
    );
    s.insert(
        "FAST_PUNCH",
        mv_eff(
            "FAST_PUNCH",
            smallvec![
                Intent::MultiAttack { damage: 5, hits: 2 },
                Intent::Debuff {
                    kind: PowerKind::Frail,
                    amount: 1
                }
            ],
            "STRONG_PUNCH",
            punch_construct_fast_punch_effect,
        ),
    );
    s.insert(
        "STRONG_PUNCH",
        mv(
            "STRONG_PUNCH",
            smallvec![Intent::Attack { damage: 14 }],
            "READY",
        ),
    );
    let initial = if starts_with_fast_punch {
        "FAST_PUNCH"
    } else {
        "READY"
    };
    MonsterAi::new(s, initial)
}

pub fn create_sewer_clam_ai() -> MonsterAi {
    let mut s = BTreeMap::new();
    s.insert(
        "JET",
        mv(
            "JET",
            smallvec![Intent::Attack { damage: 10 }],
            "PRESSURIZE",
        ),
    );
    s.insert(
        "PRESSURIZE",
        mv_eff(
            "PRESSURIZE",
            smallvec![Intent::Buff {
                kind: PowerKind::Strength,
                amount: 4
            }],
            "JET",
            sewer_clam_pressurize_effect,
        ),
    );
    MonsterAi::new(s, "JET")
}

const TWO_TAILED_RAT_SLOTS: u8 = 5;
const TWO_TAILED_RAT_CALL_LIMIT: i32 = 3;
const TWO_TAILED_RAT_SUMMON_DELAY: i32 = 2;
/// Number of TwoTailedRats the `two_tailed_rats_normal` encounter seeds.
/// `CallForBackupCount` is derived from `(#rats) - this` (see
/// [`two_tailed_rat_can_summon`]).
const TWO_TAILED_RAT_SEED_COUNT: i32 = 3;

/// Alive enemy creatures — the free-slot denominator for `CanSummon` and
/// the re-check guard in [`two_tailed_rat_call_for_backup_effect`].
fn two_tailed_rat_alive_enemies(state: &CombatState) -> usize {
    state
        .enemy_uids
        .iter()
        .filter(|uid| {
            state
                .creatures
                .iter()
                .any(|c| c.id == uid.0 && c.current_hp > 0)
        })
        .count()
}

fn two_tailed_rat_can_summon(
    state: &CombatState,
    owner: sts2_core::CreatureUid,
    turns_until_summonable: i32,
) -> bool {
    if turns_until_summonable > 0 {
        return false;
    }
    let total_rats = state
        .creatures
        .iter()
        .filter(|c| c.species == Some(sts2_core::MonsterKind::TwoTailedRat))
        .count();
    if i32::try_from(total_rats).unwrap_or(i32::MAX) - TWO_TAILED_RAT_SEED_COUNT
        >= TWO_TAILED_RAT_CALL_LIMIT
    {
        return false;
    }
    if two_tailed_rat_alive_enemies(state) >= usize::from(TWO_TAILED_RAT_SLOTS) {
        return false;
    }
    let teammate_summoning = state.creatures.iter().any(|c| {
        c.id != owner.0
            && c.current_hp > 0
            && c.species == Some(sts2_core::MonsterKind::TwoTailedRat)
            && c.ai
                .as_ref()
                .is_some_and(|a| a.current_state_id() == "CALL_FOR_BACKUP")
    });
    !teammate_summoning
}

fn two_tailed_rat_tick_summon_timer(state: &mut CombatState, owner: sts2_core::CreatureUid) {
    if let Some(ai) = state
        .creatures
        .iter_mut()
        .find(|c| c.id == owner.0)
        .and_then(|c| c.ai.as_mut())
    {
        let n = ai.counter();
        ai.set_counter((n - 1).max(0));
    }
}

fn two_tailed_rat_scratch_effect(state: &mut CombatState, owner: sts2_core::CreatureUid) {
    two_tailed_rat_tick_summon_timer(state, owner);
}

fn two_tailed_rat_disease_bite_effect(state: &mut CombatState, owner: sts2_core::CreatureUid) {
    two_tailed_rat_tick_summon_timer(state, owner);
}

fn two_tailed_rat_screech_effect(state: &mut CombatState, owner: sts2_core::CreatureUid) {
    two_tailed_rat_tick_summon_timer(state, owner);
    apply_power_to_player_via_legacy_surface(state, PowerKind::Frail, 1);
}

fn two_tailed_rat_call_for_backup_effect(state: &mut CombatState, _owner: sts2_core::CreatureUid) {
    let Some(slot) = state.last_free_enemy_slot(TWO_TAILED_RAT_SLOTS) else {
        return;
    };
    let ai = crate::monster_dispatch::build_spawned_ai(
        state,
        sts2_core::MonsterKind::TwoTailedRat,
        crate::monster_dispatch::MonsterSpawnArgs::TwoTailedRat {
            slot: TwoTailedRatSlot::Other,
        },
    );
    state.spawn_enemy_in_slot(sts2_core::MonsterKind::TwoTailedRat, slot, ai);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TwoTailedRatSlot {
    /// StarterMoveIndex 0 → SCRATCH.
    First,
    /// StarterMoveIndex 1 → DISEASE_BITE.
    Second,
    /// StarterMoveIndex 2 → SCREECH.
    Third,
    /// StarterMoveIndex -1 → RAND (independent first roll; summoned rats).
    Other,
}

pub fn create_two_tailed_rat_ai(slot: TwoTailedRatSlot) -> MonsterAi {
    thread_local! {
        static PROTO: ProtoAis<4> = const { proto_ais() };
    }
    proto_ai(&PROTO, slot as usize, || build_two_tailed_rat_ai(slot))
}

pub(crate) fn build_two_tailed_rat_ai(slot: TwoTailedRatSlot) -> MonsterAi {
    let mut s = BTreeMap::new();
    s.insert(
        "RAND",
        MonsterState::ConditionalBranch(ConditionalBranchState {
            id: "RAND",
            branches: smallvec![
                ConditionalBranch {
                    condition: ConditionFn::CounterAware(two_tailed_rat_can_summon),
                    state_id: "RAND_SUMMON",
                },
                cb(always_true, "RAND_NORMAL"),
            ],
        }),
    );
    s.insert(
        "RAND_NORMAL",
        MonsterState::RandomBranch(RandomBranchState {
            id: "RAND_NORMAL",
            branches: smallvec![
                br("SCRATCH", MoveRepeatType::CannotRepeat, 1, 1.0),
                br("DISEASE_BITE", MoveRepeatType::CannotRepeat, 1, 1.0),
                WeightedBranch {
                    state_id: "SCREECH",
                    repeat_type: MoveRepeatType::CannotRepeat,
                    max_times: 1,
                    weight: 1.0,
                    cooldown: 3,
                },
            ],
        }),
    );
    s.insert(
        "RAND_SUMMON",
        MonsterState::RandomBranch(RandomBranchState {
            id: "RAND_SUMMON",
            branches: smallvec![
                br("SCRATCH", MoveRepeatType::CannotRepeat, 1, 1.0 / 12.0),
                br("DISEASE_BITE", MoveRepeatType::CannotRepeat, 1, 1.0 / 12.0),
                WeightedBranch {
                    state_id: "SCREECH",
                    repeat_type: MoveRepeatType::CannotRepeat,
                    max_times: 1,
                    weight: 1.0 / 12.0,
                    cooldown: 3,
                },
                br("CALL_FOR_BACKUP", MoveRepeatType::UseOnlyOnce, 1, 0.75),
            ],
        }),
    );
    s.insert(
        "SCRATCH",
        mv_eff(
            "SCRATCH",
            smallvec![Intent::Attack { damage: 8 }],
            "RAND",
            two_tailed_rat_scratch_effect,
        ),
    );
    s.insert(
        "DISEASE_BITE",
        mv_eff(
            "DISEASE_BITE",
            smallvec![Intent::Attack { damage: 6 }],
            "RAND",
            two_tailed_rat_disease_bite_effect,
        ),
    );
    s.insert(
        "SCREECH",
        mv_eff(
            "SCREECH",
            smallvec![Intent::Debuff {
                kind: PowerKind::Frail,
                amount: 1,
            }],
            "RAND",
            two_tailed_rat_screech_effect,
        ),
    );
    s.insert(
        "CALL_FOR_BACKUP",
        mv_eff(
            "CALL_FOR_BACKUP",
            smallvec![Intent::Summon],
            "RAND",
            two_tailed_rat_call_for_backup_effect,
        ),
    );
    let initial = match slot {
        TwoTailedRatSlot::First => "SCRATCH",
        TwoTailedRatSlot::Second => "DISEASE_BITE",
        TwoTailedRatSlot::Third => "SCREECH",
        TwoTailedRatSlot::Other => "RAND",
    };
    // `RAND` is a ConditionalBranch entry; `new_with_combat` resolves it
    // through the always-true RAND_NORMAL fallback (the CounterAware
    // summon branch resolves `false` with no owner set at ctor time, so a
    // fresh rat never opens on CALL_FOR_BACKUP). `set_owner` +
    // `resolve_initial_move_with_combat` re-resolve against the run RNG at
    // combat start (combat_loop.rs).
    let mut ai = MonsterAi::new_with_combat(s, initial, &CombatState::default());
    ai.set_counter(TWO_TAILED_RAT_SUMMON_DELAY);
    ai
}

// ────────────────────────────────────────────────────────────────────────────
// Elite encounters
// ────────────────────────────────────────────────────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PhantasmalGardenerSlot {
    /// SlotName "first" → FLAIL entry.
    First,
    /// SlotName "second" → BITE entry.
    Second,
    /// SlotName "third" → LASH entry.
    Third,
    /// SlotName "fourth" → ENLARGE entry.
    Fourth,
}

pub fn create_phantasmal_gardener_ai(slot: PhantasmalGardenerSlot) -> MonsterAi {
    // Register the Skittish latch once per process — every PhantasmalGardener
    // spawn flows through this factory, so the handler is in place before any
    // combat damage event (same shape as `install_curl_up_handlers`).
    {
        use std::sync::OnceLock;
        static INSTALL_SKITTISH: OnceLock<()> = OnceLock::new();
        INSTALL_SKITTISH.get_or_init(install_skittish_handlers);
    }
    let mut s = BTreeMap::new();
    s.insert(
        "BITE",
        mv("BITE", smallvec![Intent::Attack { damage: 5 }], "LASH"),
    );
    s.insert(
        "LASH",
        mv("LASH", smallvec![Intent::Attack { damage: 7 }], "FLAIL"),
    );
    s.insert(
        "FLAIL",
        mv(
            "FLAIL",
            smallvec![Intent::MultiAttack { damage: 1, hits: 3 }],
            "ENLARGE",
        ),
    );
    s.insert(
        "ENLARGE",
        mv_eff(
            "ENLARGE",
            smallvec![Intent::Buff {
                kind: PowerKind::Strength,
                amount: 2,
            }],
            "BITE",
            phantasmal_gardener_enlarge_effect,
        ),
    );
    let initial = match slot {
        PhantasmalGardenerSlot::First => "FLAIL",
        PhantasmalGardenerSlot::Second => "BITE",
        PhantasmalGardenerSlot::Third => "LASH",
        PhantasmalGardenerSlot::Fourth => "ENLARGE",
    };
    MonsterAi::new(s, initial)
}

pub fn create_skulking_colony_ai() -> MonsterAi {
    let mut s = BTreeMap::new();
    s.insert(
        "ZOOM_MOVE",
        mv(
            "ZOOM_MOVE",
            smallvec![Intent::Attack { damage: 14 }],
            "ZOOM_MOVE_2",
        ),
    );
    s.insert(
        "ZOOM_MOVE_2",
        mv(
            "ZOOM_MOVE_2",
            smallvec![Intent::Attack { damage: 14 }],
            "INERTIA_MOVE",
        ),
    );
    s.insert(
        "INERTIA_MOVE",
        mv_eff(
            "INERTIA_MOVE",
            smallvec![
                Intent::Attack { damage: 9 },
                Intent::Buff {
                    kind: PowerKind::Strength,
                    amount: 2,
                },
            ],
            "PIERCING_STABS_MOVE",
            skulking_colony_inertia_effect,
        ),
    );
    s.insert(
        "PIERCING_STABS_MOVE",
        mv(
            "PIERCING_STABS_MOVE",
            smallvec![Intent::MultiAttack { damage: 7, hits: 2 }],
            "ZOOM_MOVE",
        ),
    );
    MonsterAi::new(s, "ZOOM_MOVE")
}

fn terror_eel_thrash_effect(state: &mut CombatState, owner: sts2_core::CreatureUid) {
    sts2_core::card_effects::apply_power_to_creature(state, owner, PowerKind::Vigor, 6);
}

fn terror_eel_terror_effect(state: &mut CombatState, _owner: sts2_core::CreatureUid) {
    apply_power_to_player_via_legacy_surface(state, PowerKind::Vulnerable, 99);
}

pub fn create_terror_eel_ai() -> MonsterAi {
    let mut s = BTreeMap::new();
    s.insert(
        "CRASH_MOVE",
        mv(
            "CRASH_MOVE",
            smallvec![Intent::Attack { damage: 16 }],
            "ThrashMove",
        ),
    );
    s.insert(
        "ThrashMove",
        mv_eff(
            "ThrashMove",
            smallvec![
                Intent::MultiAttack { damage: 3, hits: 3 },
                Intent::Buff {
                    kind: PowerKind::Vigor,
                    amount: 6
                }
            ],
            "CRASH_MOVE",
            terror_eel_thrash_effect,
        ),
    );
    s.insert("STUN_MOVE", stun_mv("STUN_MOVE", "TERROR_MOVE"));
    s.insert(
        "TERROR_MOVE",
        mv_eff(
            "TERROR_MOVE",
            smallvec![Intent::Debuff {
                kind: PowerKind::Vulnerable,
                amount: 99
            }],
            "CRASH_MOVE",
            terror_eel_terror_effect,
        ),
    );
    MonsterAi::new(s, "CRASH_MOVE")
}

// ────────────────────────────────────────────────────────────────────────────
// Boss encounters
// ────────────────────────────────────────────────────────────────────────────


fn waterfall_giant_pressurize_effect(state: &mut CombatState, owner: sts2_core::CreatureUid) {
    let amount = crate::ascension_scaling::scaled_buff(
        state.ascension,
        state.game_version,
        sts2_core::MonsterKind::WaterfallGiant,
        "PRESSURIZE",
        PowerKind::SteamEruption,
        15,
    );
    sts2_core::card_effects::apply_power_to_creature(
        state,
        owner,
        PowerKind::SteamEruption,
        amount,
    );
}

fn waterfall_giant_stomp_effect(state: &mut CombatState, owner: sts2_core::CreatureUid) {
    apply_power_to_player_via_legacy_surface(state, PowerKind::Weak, 1);
    sts2_core::card_effects::apply_power_to_creature(state, owner, PowerKind::SteamEruption, 3);
}

fn waterfall_giant_steam_only_effect(state: &mut CombatState, owner: sts2_core::CreatureUid) {
    sts2_core::card_effects::apply_power_to_creature(state, owner, PowerKind::SteamEruption, 3);
}

fn waterfall_giant_siphon_effect(state: &mut CombatState, owner: sts2_core::CreatureUid) {
    let heal = sts2_core::ascension::get_value_if_ascension(
        state.ascension,
        sts2_core::ascension::AscensionLevel::ToughEnemies,
        15,
        10,
    );
    state.creature_heal(owner, heal);
    sts2_core::card_effects::apply_power_to_creature(state, owner, PowerKind::SteamEruption, 3);
}

fn waterfall_giant_pressure_gun_effect(state: &mut CombatState, owner: sts2_core::CreatureUid) {
    sts2_core::card_effects::apply_power_to_creature(state, owner, PowerKind::SteamEruption, 3);
    if let Some(idx) = state.creatures.iter().position(|c| c.id == owner.0) {
        if let Some(ai) = state.creatures[idx].ai.as_mut() {
            if let Some(MonsterState::Move(m)) =
                std::sync::Arc::make_mut(&mut ai.states).get_mut("PRESSURE_GUN")
            {
                for intent in &mut m.intents {
                    if let Intent::Attack { damage } = intent {
                        *damage = damage.saturating_add(5);
                    }
                }
            }
        }
    }
}

#[must_use]
pub fn waterfall_giant_explode_damage(state: &CombatState, owner: sts2_core::CreatureUid) -> i32 {
    state
        .creatures
        .iter()
        .find(|c| c.id == owner.0)
        .and_then(|c| {
            c.powers.iter().find_map(|pu| {
                state
                    .powers
                    .iter()
                    .find(|p| p.id == pu.0 && p.kind == PowerKind::SteamEruption)
                    .map(|p| p.amount)
            })
        })
        .unwrap_or(0)
}

fn waterfall_giant_about_to_blow_effect(state: &mut CombatState, owner: sts2_core::CreatureUid) {
    let captured = waterfall_giant_explode_damage(state, owner);

    if let Some(idx) = state.creatures.iter().position(|c| c.id == owner.0) {
        let drop_uids: smallvec::SmallVec<[sts2_core::PowerUid; 4]> = state.creatures[idx]
            .powers
            .iter()
            .copied()
            .filter(|pu| {
                state
                    .powers
                    .iter()
                    .any(|p| p.id == pu.0 && p.kind == PowerKind::SteamEruption)
            })
            .collect();
        state.creatures[idx]
            .powers
            .retain(|pu| !drop_uids.contains(pu));
        for pu in drop_uids {
            state.powers.retain(|p| p.id != pu.0);
        }

        // Step 3 — rewrite THIS creature's EXPLODE intent damage to the
        // captured value. The state is constructed with a placeholder
        // `Intent::DeathBlow { damage: 0 }`; ABOUT_TO_BLOW must run before
        // EXPLODE per the FollowUpState wiring, so the placeholder is
        // always overwritten before EXPLODE's `perform_intent` reads it.
        if let Some(ai) = state.creatures[idx].ai.as_mut() {
            if let Some(MonsterState::Move(m)) =
                std::sync::Arc::make_mut(&mut ai.states).get_mut("EXPLODE")
            {
                for intent in &mut m.intents {
                    if let Intent::DeathBlow { damage } = intent {
                        *damage = captured;
                    }
                }
            }
        }
    }
}

fn steam_eruption_death_interrupt(state: &mut CombatState, owner: sts2_core::CreatureUid) {
    let Some(c) = state.creatures.iter_mut().find(|c| c.id == owner.0) else {
        return;
    };
    c.max_hp = 999_999_999;
    c.current_hp = 999_999_999;
    sts2_core::hooks::apply_effects(
        state,
        &[sts2_core::hooks::Effect::ForceMonsterMove {
            target: owner,
            state_id: "ABOUT_TO_BLOW",
        }],
    );
    // The power strip is NOT done here: it is the kill's tail
    // (`remove_all_powers_after_steam_eruption_death`, registered with
    // `enemy_death_effects::register_after_kill`), which the damage chokepoint
    // runs after the killing hit's AfterDamageGiven hooks.
}

fn remove_all_powers_after_steam_eruption_death(
    state: &mut CombatState,
    owner: sts2_core::CreatureUid,
) {
    let survives = |kind: PowerKind| {
        matches!(
            kind,
            PowerKind::SteamEruption
                | PowerKind::Adaptable
                | PowerKind::DieForYou
                | PowerKind::PainfulStabs
                | PowerKind::Minion
                | PowerKind::Reattach
        )
    };
    let Some(idx) = state.creatures.iter().position(|c| c.id == owner.0) else {
        return;
    };
    let strip: smallvec::SmallVec<[std::num::NonZeroU32; 8]> = state.creatures[idx]
        .powers
        .iter()
        .filter_map(|pu| state.powers.get_by_id(pu.0))
        .filter(|p| !survives(p.kind))
        .map(|p| p.id)
        .collect();
    for pid in strip {
        state.powers.retain(|p| p.id != pid);
        state.creatures[idx].powers.retain(|u| u.0 != pid);
    }
}

/// Idempotent installer for the SteamEruption death-interrupt. Called via
/// a `OnceLock` from [`create_waterfall_giant_ai`] (every WaterfallGiant
/// spawn flows through it, so the handler is registered before any combat
/// damage event). Safe to call from multiple boot paths.
fn install_steam_eruption_handlers() {
    sts2_core::enemy_death_effects::register(
        PowerKind::SteamEruption,
        steam_eruption_death_interrupt,
    );
    sts2_core::enemy_death_effects::register_after_kill(
        PowerKind::SteamEruption,
        remove_all_powers_after_steam_eruption_death,
    );
}

pub fn create_waterfall_giant_ai() -> MonsterAi {
    // Register the SteamEruption death-interrupt once per process — every
    // WaterfallGiant spawn flows through this factory, so the handler is in
    // place before any combat damage event (same shape as the CeremonialBeast
    // `install_plow_handlers` guard).
    {
        use std::sync::OnceLock;
        static INSTALL_STEAM: OnceLock<()> = OnceLock::new();
        INSTALL_STEAM.get_or_init(install_steam_eruption_handlers);
    }
    let mut s = BTreeMap::new();
    s.insert(
        "PRESSURIZE",
        mv_eff(
            "PRESSURIZE",
            smallvec![Intent::Buff {
                kind: PowerKind::SteamEruption,
                amount: 15
            }],
            "STOMP",
            waterfall_giant_pressurize_effect,
        ),
    );
    s.insert(
        "STOMP",
        mv_eff(
            "STOMP",
            smallvec![
                Intent::Attack { damage: 15 },
                Intent::Debuff {
                    kind: PowerKind::Weak,
                    amount: 1
                },
                Intent::Buff {
                    kind: PowerKind::SteamEruption,
                    amount: 3
                }
            ],
            "RAM",
            waterfall_giant_stomp_effect,
        ),
    );
    s.insert(
        "RAM",
        mv_eff(
            "RAM",
            smallvec![
                Intent::Attack { damage: 10 },
                Intent::Buff {
                    kind: PowerKind::SteamEruption,
                    amount: 3
                }
            ],
            "SIPHON",
            waterfall_giant_steam_only_effect,
        ),
    );
    s.insert(
        "SIPHON",
        mv_eff(
            "SIPHON",
            smallvec![
                Intent::Heal,
                Intent::Buff {
                    kind: PowerKind::SteamEruption,
                    amount: 3
                }
            ],
            "PRESSURE_GUN",
            waterfall_giant_siphon_effect,
        ),
    );
    s.insert(
        "PRESSURE_GUN",
        mv_eff(
            "PRESSURE_GUN",
            smallvec![
                Intent::Attack { damage: 20 },
                Intent::Buff {
                    kind: PowerKind::SteamEruption,
                    amount: 3
                }
            ],
            "PRESSURE_UP",
            waterfall_giant_pressure_gun_effect,
        ),
    );
    s.insert(
        "PRESSURE_UP",
        mv_eff(
            "PRESSURE_UP",
            smallvec![
                Intent::Attack { damage: 13 },
                Intent::Buff {
                    kind: PowerKind::SteamEruption,
                    amount: 3
                }
            ],
            "STOMP",
            waterfall_giant_steam_only_effect,
        ),
    );
    s.insert(
        "ABOUT_TO_BLOW",
        MonsterState::Move(sts2_core::monster_ai::MoveState {
            id: "ABOUT_TO_BLOW",
            effect: waterfall_giant_about_to_blow_effect,
            intents: smallvec![Intent::Stun],
            follow_up: Some("EXPLODE"),
            must_perform_once: true,
        }),
    );
    s.insert(
        "EXPLODE",
        mv(
            "EXPLODE",
            smallvec![Intent::DeathBlow { damage: 0 }],
            "EXPLODE",
        ),
    );
    MonsterAi::new(s, "PRESSURIZE")
}

fn soul_fysh_beckon_effect(state: &mut CombatState, _owner: sts2_core::CreatureUid) {
    crate::cards::status::spawn_beckon_into_draw_at_random(state);
    crate::cards::status::spawn_beckon(state, sts2_core::card_effects::PileKind::Discard);
}

fn soul_fysh_gaze_effect(state: &mut CombatState, _owner: sts2_core::CreatureUid) {
    crate::cards::status::spawn_beckon(state, sts2_core::card_effects::PileKind::Discard);
}

fn soul_fysh_fade_effect(state: &mut CombatState, owner: sts2_core::CreatureUid) {
    sts2_core::card_effects::apply_power_to_creature(state, owner, PowerKind::Intangible, 2);
}

fn soul_fysh_scream_effect(state: &mut CombatState, _owner: sts2_core::CreatureUid) {
    apply_power_to_player_via_legacy_surface(state, PowerKind::Vulnerable, 3);
}

pub fn create_soul_fysh_ai() -> MonsterAi {
    let mut s = BTreeMap::new();
    s.insert(
        "BECKON",
        mv_eff(
            "BECKON",
            smallvec![Intent::StatusCard],
            "DE_GAS",
            soul_fysh_beckon_effect,
        ),
    );
    s.insert(
        "DE_GAS",
        mv("DE_GAS", smallvec![Intent::Attack { damage: 16 }], "GAZE"),
    );
    s.insert(
        "GAZE",
        mv_eff(
            "GAZE",
            smallvec![Intent::Attack { damage: 7 }, Intent::StatusCard],
            "FADE",
            soul_fysh_gaze_effect,
        ),
    );
    s.insert(
        "FADE",
        mv_eff(
            "FADE",
            smallvec![Intent::Buff {
                kind: PowerKind::Intangible,
                amount: 2
            }],
            "SCREAM",
            soul_fysh_fade_effect,
        ),
    );
    s.insert(
        "SCREAM",
        mv_eff(
            "SCREAM",
            smallvec![
                Intent::Attack { damage: 13 },
                Intent::Debuff {
                    kind: PowerKind::Vulnerable,
                    amount: 3
                }
            ],
            "BECKON",
            soul_fysh_scream_effect,
        ),
    );
    MonsterAi::new(s, "BECKON")
}

fn lagavulin_asleep(combat: &CombatState, owner: sts2_core::CreatureUid) -> bool {
    combat
        .creatures
        .iter()
        .find(|c| c.id == owner.0)
        .is_some_and(|c| {
            c.powers.iter().any(|u| {
                combat
                    .powers
                    .iter()
                    .any(|p| p.id == u.0 && p.kind == PowerKind::Asleep)
            })
        })
}

fn lagavulin_matriarch_slash2_effect(state: &mut CombatState, owner: sts2_core::CreatureUid) {
    let amount = crate::ascension_scaling::tough_block(
        state.ascension,
        sts2_core::MonsterKind::LagavulinMatriarch,
        "SLASH2",
        12,
    );
    sts2_core::hooks::apply_effects(
        state,
        &[sts2_core::hooks::Effect::GainBlockCreature {
            target: sts2_core::hooks::CreatureRef::Enemy(owner),
            amount,
        }],
    );
}

pub fn create_lagavulin_matriarch_ai() -> MonsterAi {
    let mut s = BTreeMap::new();
    s.insert(
        "SLEEP",
        mv("SLEEP", smallvec![Intent::Sleep], "SLEEP_CHECK"),
    );
    s.insert(
        "WAKE_UP_MOVE",
        // Must be performed once: a wake at the end of her own turn (Demise)
        // still costs her the next turn.
        super::dsl::stun_mv("WAKE_UP_MOVE", "SLASH"),
    );
    s.insert(
        "SLEEP_CHECK",
        MonsterState::ConditionalBranch(ConditionalBranchState {
            id: "SLEEP_CHECK",
            branches: smallvec![
                cb_owner(lagavulin_asleep, "SLEEP"),
                cb(always_true, "SLASH"),
            ],
        }),
    );
    s.insert(
        "SLASH",
        mv(
            "SLASH",
            smallvec![Intent::Attack { damage: 19 }],
            "DISEMBOWEL",
        ),
    );
    s.insert(
        "DISEMBOWEL",
        mv(
            "DISEMBOWEL",
            smallvec![Intent::MultiAttack { damage: 9, hits: 2 }],
            "SLASH2",
        ),
    );
    s.insert(
        "SLASH2",
        mv_eff(
            "SLASH2",
            smallvec![Intent::Attack { damage: 12 }, Intent::Defend { block: 12 }],
            "SOUL_SIPHON",
            lagavulin_matriarch_slash2_effect,
        ),
    );
    s.insert(
        "SOUL_SIPHON",
        mv_eff(
            "SOUL_SIPHON",
            smallvec![
                Intent::Debuff {
                    kind: PowerKind::Strength,
                    amount: 2
                },
                Intent::Buff {
                    kind: PowerKind::Strength,
                    amount: 2
                }
            ],
            "SLASH",
            lagavulin_soul_siphon_effect,
        ),
    );
    MonsterAi::new(s, "SLEEP")
}

// ────────────────────────────────────────────────────────────────────────────
// Tests
// ────────────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    use sts2_core::{Creature, CreatureUid, IntentHistory, MonsterId, MonsterKind};

    /// Build a 1-enemy combat state and return `(state, owner_uid)`.
    fn combat_with_one_enemy() -> (CombatState, CreatureUid) {
        let mut state = CombatState::default();
        state.player.current_hp = 70;
        state.player.max_hp = 70;
        let owner = CreatureUid::new(1).expect("nonzero");
        state.creatures.push(Creature {
            id: owner.0,
            current_hp: 100,
            max_hp: 100,
            block: 0,
            powers: smallvec::SmallVec::new(),
            species: Some(MonsterKind::SludgeSpinner),
            intent: None,
            intent_history: IntentHistory::default(),
            monster_id: MonsterId("SludgeSpinner"),
            ai: None,
        });
        state.enemy_uids.push(owner);
        (state, owner)
    }

    #[test]
    fn thievery_steal_banks_capped_gold_onto_the_instance_counter() {
        let (mut state, owner) = combat_with_one_enemy();
        state.gold = 55;
        sts2_core::card_effects::apply_power_to_creature(
            &mut state,
            owner,
            PowerKind::Thievery,
            20,
        );

        let counter = |st: &CombatState| {
            st.creatures
                .iter()
                .find(|c| c.id == owner.0)
                .and_then(|c| {
                    c.powers.iter().find_map(|pu| {
                        st.powers
                            .get_by_id(pu.0)
                            .filter(|p| p.kind == PowerKind::Thievery)
                            .map(|p| p.counter)
                    })
                })
                .expect("thievery instance")
        };

        // First steal: capped at Amount (20), not the whole 55.
        thievery_steal(&mut state, owner);
        assert_eq!(state.gold, 35, "capped at the power's Amount");
        assert_eq!(counter(&state), 20, "banked into the running total");

        // Second: another 20, accumulating rather than replacing.
        thievery_steal(&mut state, owner);
        assert_eq!(state.gold, 15);
        assert_eq!(counter(&state), 40, "accumulates across steals");

        // Third: only 15 left, so the take is the REMAINING gold.
        thievery_steal(&mut state, owner);
        assert_eq!(state.gold, 0);
        assert_eq!(counter(&state), 55);

        // Fourth: nothing left to take, and no phantom bank.
        thievery_steal(&mut state, owner);
        assert_eq!(state.gold, 0);
        assert_eq!(counter(&state), 55, "a broke player grants nothing");
    }

    #[test]
    fn every_gremlin_merc_move_steals() {
        let ai = create_gremlin_merc_ai();
        for id in ["GIMME", "DOUBLE_SMASH", "HEHE"] {
            let sts2_core::monster_ai::MonsterState::Move(mv) = ai.states.get(id).expect("state")
            else {
                panic!("{id} is not a Move state");
            };
            let (mut state, owner) = combat_with_one_enemy();
            state.gold = 99;
            sts2_core::card_effects::apply_power_to_creature(
                &mut state,
                owner,
                PowerKind::Thievery,
                20,
            );
            (mv.effect)(&mut state, owner);
            assert_eq!(state.gold, 79, "{id} runs ThieveryPower.Steal");
        }
    }

    #[test]
    fn seapunk_bubble_burp_buffs_first_and_blocks_from_its_body() {
        let ai = create_seapunk_ai();
        let sts2_core::monster_ai::MonsterState::Move(burp) =
            ai.states.get("BUBBLE_BURP").expect("BUBBLE_BURP state")
        else {
            panic!("BUBBLE_BURP is a plain move state");
        };
        assert_eq!(
            burp.intents.first(),
            Some(&Intent::Buff {
                kind: PowerKind::Strength,
                amount: 1
            }),
            "C# declares BuffIntent before DefendIntent (Seapunk.cs:56)"
        );
        assert_eq!(burp.intents.get(1), Some(&Intent::Defend { block: 7 }));

        let (mut state, owner) = combat_with_one_enemy();
        seapunk_bubble_burp_effect(&mut state, owner);
        let creature = state
            .creatures
            .iter()
            .find(|c| c.id == owner.0)
            .expect("owner");
        assert_eq!(creature.block, 7, "BubbleBlock is granted by the move body");
        assert_eq!(creature_power_amount(&state, owner, PowerKind::Strength), 1);
    }

    /// Player's total `kind` stacks (0 if absent).
    fn player_power_amount(state: &CombatState, kind: PowerKind) -> i32 {
        state
            .player
            .powers
            .iter()
            .find_map(|pu| {
                state
                    .powers
                    .iter()
                    .find(|p| p.id == pu.0 && p.kind == kind)
                    .map(|p| p.amount)
            })
            .unwrap_or(0)
    }

    /// Count of distinct player-attached powers of `kind`.
    fn player_power_count(state: &CombatState, kind: PowerKind) -> usize {
        state
            .player
            .powers
            .iter()
            .filter(|pu| state.powers.iter().any(|p| p.id == pu.0 && p.kind == kind))
            .count()
    }

    /// Owner creature's `kind` stacks (0 if absent).
    fn creature_power_amount(state: &CombatState, owner: CreatureUid, kind: PowerKind) -> i32 {
        state
            .creatures
            .iter()
            .find(|c| c.id == owner.0)
            .and_then(|c| {
                c.powers.iter().find_map(|pu| {
                    state
                        .powers
                        .iter()
                        .find(|p| p.id == pu.0 && p.kind == kind)
                        .map(|p| p.amount)
                })
            })
            .unwrap_or(0)
    }

    fn gremlin_merc_combat(hp: i32) -> (CombatState, CreatureUid) {
        let mut state = CombatState::default();
        state.player.current_hp = 70;
        state.player.max_hp = 70;
        state.side = sts2_core::Side::Player;
        let owner = CreatureUid::new(1).expect("nonzero");
        state.creatures.push(Creature {
            id: owner.0,
            current_hp: hp,
            max_hp: hp,
            block: 0,
            powers: smallvec::SmallVec::new(),
            species: Some(MonsterKind::GremlinMerc),
            intent: Some(Intent::MultiAttack { damage: 7, hits: 2 }),
            intent_history: IntentHistory::default(),
            monster_id: MonsterId("GremlinMerc"),
            ai: Some(create_gremlin_merc_ai()),
        });
        state.enemy_uids.push(owner);
        for (kind, amount) in MonsterKind::GremlinMerc.on_spawn_self_buffs() {
            sts2_core::card_effects::apply_power_to_creature(&mut state, owner, *kind, *amount);
        }
        // The SurprisePower death-spawn handler is registered by the content
        // boot pass; calling it here pins that registration too.
        crate::cards::dispatch::install_default_registry();
        (state, owner)
    }

    #[test]
    fn surprise_power_death_spawns_both_gremlins_and_keeps_combat_open() {
        use sts2_core::combat_loop::check_combat_end;
        use sts2_core::hooks::{CreatureRef, ValueProps};
        use sts2_core::StepResult;

        let (mut state, owner) = gremlin_merc_combat(30);
        assert_eq!(creature_power_amount(&state, owner, PowerKind::Surprise), 1);

        let _ = sts2_core::damage::apply_damage_with_final(
            &mut state,
            CreatureRef::Player,
            owner,
            999,
            ValueProps::MOVE,
        );

        assert!(
            state
                .creatures
                .iter()
                .any(|c| c.id == owner.0 && c.current_hp <= 0),
            "the merc stays dead (the power spawns allies, it does not revive)"
        );
        assert_eq!(
            state.enemy_uids.len(),
            3,
            "merc corpse + SneakyGremlin + FatGremlin"
        );

        let species: Vec<_> = state
            .enemy_uids
            .iter()
            .filter_map(|u| state.creatures.iter().find(|c| c.id == u.0))
            .map(|c| c.species)
            .collect();
        assert_eq!(
            species,
            vec![
                Some(MonsterKind::GremlinMerc),
                Some(MonsterKind::SneakyGremlin),
                Some(MonsterKind::FatGremlin),
            ]
        );

        for uid in state.enemy_uids.iter().skip(1) {
            let c = state
                .creatures
                .iter()
                .find(|c| c.id == uid.0)
                .expect("spawned gremlin present");
            assert!(c.current_hp > 0, "spawned gremlin is alive");
            assert_eq!(
                c.ai.as_ref().map(sts2_core::MonsterAi::current_state_id),
                Some("SPAWNED"),
                "both gremlins carry their real moveset, opening on SPAWNED (stun)"
            );
            assert_eq!(
                c.intent,
                Some(Intent::Stun),
                "spawned mid-player-turn, so C# `AfterCreatureAdded` rolls the move now"
            );
        }

        // THE FIX: `ShouldStopCombatFromEnding` — no phantom victory.
        assert_eq!(
            check_combat_end(&mut state),
            StepResult::Advanced,
            "combat must NOT resolve as a win while the spawned gremlins live"
        );
        assert!(!state.is_over, "combat stays open");
        assert!(!state.player_won, "no victory was stamped");

        let gremlins: Vec<_> = state.enemy_uids.iter().skip(1).copied().collect();
        for uid in gremlins {
            let _ = sts2_core::damage::apply_damage_with_final(
                &mut state,
                CreatureRef::Player,
                uid,
                999,
                ValueProps::MOVE,
            );
        }
        assert_eq!(
            check_combat_end(&mut state),
            StepResult::CombatWon,
            "with every gremlin dead the fight resolves as a normal victory"
        );
    }

    #[test]
    fn surprise_power_death_transfers_thievery_gold_as_heist() {
        use sts2_core::hooks::{CreatureRef, ValueProps};

        let (mut state, owner) = gremlin_merc_combat(30);
        let thievery_id = state
            .creatures
            .iter()
            .find(|c| c.id == owner.0)
            .and_then(|c| {
                c.powers.iter().find_map(|pu| {
                    state
                        .powers
                        .iter()
                        .find(|p| p.id == pu.0 && p.kind == PowerKind::Thievery)
                        .map(|p| p.id)
                })
            })
            .expect("merc carries ThieveryPower");
        state
            .powers
            .get_mut_by_id(thievery_id)
            .expect("thievery instance")
            .counter = 37;

        let _ = sts2_core::damage::apply_damage_with_final(
            &mut state,
            CreatureRef::Player,
            owner,
            999,
            ValueProps::MOVE,
        );

        let fat = *state.enemy_uids.last().expect("fat gremlin spawned");
        assert_eq!(
            state
                .creatures
                .iter()
                .find(|c| c.id == fat.0)
                .and_then(|c| c.species),
            Some(MonsterKind::FatGremlin)
        );
        assert_eq!(
            creature_power_amount(&state, fat, PowerKind::Heist),
            37,
            "the merc's stolen gold rides out on the FatGremlin as Heist"
        );
        assert_eq!(
            creature_power_amount(&state, state.enemy_uids[1], PowerKind::Heist),
            0,
            "only the FatGremlin receives the Heist (C#'s `fatGremlin` local)"
        );
    }

    #[test]
    fn surprise_power_death_grants_no_heist_when_nothing_was_stolen() {
        use sts2_core::hooks::{CreatureRef, ValueProps};

        let (mut state, owner) = gremlin_merc_combat(30);
        let _ = sts2_core::damage::apply_damage_with_final(
            &mut state,
            CreatureRef::Player,
            owner,
            999,
            ValueProps::MOVE,
        );
        let fat = *state.enemy_uids.last().expect("fat gremlin spawned");
        assert_eq!(
            state
                .creatures
                .iter()
                .find(|c| c.id == fat.0)
                .map_or(1, |c| c.powers.len()),
            0,
            "no Heist(0) on the FatGremlin when the merc stole nothing"
        );
    }

    /// Build a combat holding one WaterfallGiant (with its real AI) at
    /// `hp`, telegraphing STOMP.
    fn waterfall_giant_combat(hp: i32) -> (CombatState, CreatureUid) {
        let mut state = CombatState::default();
        state.player.current_hp = 70;
        state.player.max_hp = 70;
        let owner = CreatureUid::new(1).expect("nonzero");
        let mut ai = create_waterfall_giant_ai();
        ai.set_owner(owner);
        state.creatures.push(Creature {
            id: owner.0,
            current_hp: hp,
            max_hp: 240,
            block: 0,
            powers: smallvec::SmallVec::new(),
            species: Some(MonsterKind::WaterfallGiant),
            intent: Some(Intent::Attack { damage: 15 }),
            intent_history: IntentHistory::default(),
            monster_id: MonsterId("WaterfallGiant"),
            ai: Some(ai),
        });
        state.enemy_uids.push(owner);
        (state, owner)
    }

    #[test]
    fn waterfall_giant_death_is_interrupted_while_pressurized() {
        use sts2_core::combat_loop::check_combat_end;
        use sts2_core::hooks::{CreatureRef, ValueProps};
        use sts2_core::StepResult;

        let (mut state, owner) = waterfall_giant_combat(30);
        sts2_core::card_effects::apply_power_to_creature(
            &mut state,
            owner,
            PowerKind::SteamEruption,
            24,
        );

        // Lethal player hit through the real damage pipeline (the just-died
        // chokepoint fires `enemy_death_effects::fire_for_owner`).
        let _ = sts2_core::damage::apply_damage_with_final(
            &mut state,
            CreatureRef::Player,
            owner,
            999,
            ValueProps::MOVE,
        );

        let giant = state
            .creatures
            .iter()
            .find(|c| c.id == owner.0)
            .expect("giant present");
        assert_eq!(
            giant.current_hp, 999_999_999,
            "death interrupted: hp reset to C# SetMaxAndCurrentHp(999999999)"
        );
        assert_eq!(giant.max_hp, 999_999_999, "max hp reset too");
        assert_eq!(
            giant
                .ai
                .as_ref()
                .map(sts2_core::MonsterAi::current_state_id),
            Some("ABOUT_TO_BLOW"),
            "move forced to ABOUT_TO_BLOW"
        );
        assert_eq!(
            giant.intent,
            Some(Intent::Stun),
            "the telegraph is re-pointed to ABOUT_TO_BLOW's StunIntent"
        );
        assert_eq!(
            creature_power_amount(&state, owner, PowerKind::SteamEruption),
            24,
            "SteamEruption stays armed (fire_for_owner's revive exception) — \
             ABOUT_TO_BLOW's move body captures + strips it"
        );
        assert_eq!(
            check_combat_end(&mut state),
            StepResult::Advanced,
            "no victory while the interrupted giant lives at 999999999"
        );
        assert!(!state.is_over, "combat stays open");
    }

    #[test]
    fn waterfall_giant_restores_strength_only_when_crush_under_expires_after_lethal_demise() {
        use sts2_core::card_effects::{apply_power_to_creature, apply_signed_attr_power};
        use sts2_core::hooks::{dispatch_after_turn_end, TurnSideCtx};
        use sts2_core::PowerKind::{CrushUnder, Demise, SteamEruption, Strength};

        let demise = (Demise, 9);
        let steam = (SteamEruption, 30);
        let crush = (CrushUnder, 2);
        for (order, expected) in [
            ([demise, steam, crush], 2),
            ([steam, demise, crush], 2),
            ([steam, crush, demise], 0),
        ] {
            let (mut state, owner) = waterfall_giant_combat(5);
            for (kind, amount) in order {
                apply_power_to_creature(&mut state, owner, kind, amount);
                if kind == CrushUnder {
                    apply_signed_attr_power(&mut state, owner, Strength, -amount);
                }
            }
            dispatch_after_turn_end(
                &mut state,
                &TurnSideCtx {
                    side: sts2_core::Side::Enemy,
                },
            );
            assert_eq!(creature_power_amount(&state, owner, SteamEruption), 30);
            assert_eq!(creature_power_amount(&state, owner, Demise), 0);
            assert_eq!(creature_power_amount(&state, owner, CrushUnder), 0);
            assert_eq!(
                creature_power_amount(&state, owner, Strength),
                expected,
                "{order:?}"
            );
        }
    }

    #[test]
    fn waterfall_giant_revive_does_not_trigger_reaper_form_on_the_killing_hit() {
        use sts2_core::card_effects::apply_power_to_creature;
        use sts2_core::damage::apply_damage_with_final;
        use sts2_core::hooks::{CreatureRef, ValueProps};

        let (mut state, owner) = waterfall_giant_combat(30);
        state.init_player_creature();
        let player = state.player.creature_uid.unwrap();
        apply_power_to_creature(&mut state, owner, PowerKind::SteamEruption, 24);
        apply_power_to_creature(&mut state, player, PowerKind::ReaperForm, 1);
        apply_power_to_creature(&mut state, player, PowerKind::Shroud, 3);

        let hit = |state: &mut CombatState| {
            apply_damage_with_final(state, CreatureRef::Player, owner, 30, ValueProps::MOVE)
        };
        assert!(hit(&mut state).was_target_killed);
        assert_eq!(state.creatures[0].current_hp, 999_999_999);
        assert_eq!(state.player.block, 0);

        // A subsequent hit on the revived Giant can apply Doom as usual.
        assert!(!hit(&mut state).was_target_killed);
        assert_eq!(state.player.block, 3);
        assert_eq!(creature_power_amount(&state, owner, PowerKind::Doom), 30);
    }

    #[test]
    fn waterfall_giant_doom_kill_heals_before_explosion() {
        use sts2_core::card_effects::apply_power_to_creature;
        use sts2_core::{Relic, RelicKind};

        sts2_core::relic_effects::ensure_installed();
        let (mut state, owner) = waterfall_giant_combat(30);
        state.player.current_hp = 50;
        state.init_player_creature();
        state.relics.push(Relic::new(
            std::num::NonZeroU32::MIN,
            RelicKind::BookRepairKnife,
        ));
        apply_power_to_creature(&mut state, owner, PowerKind::SteamEruption, 24);
        apply_power_to_creature(&mut state, owner, PowerKind::Doom, 30);
        state.doom_kill_doomed_enemies();

        assert_eq!(state.creatures[0].current_hp, 999_999_999);
        assert_eq!(state.player.current_hp, 53);
    }

    #[test]
    fn waterfall_giant_dies_normally_without_steam_eruption() {
        use sts2_core::combat_loop::check_combat_end;
        use sts2_core::hooks::{CreatureRef, ValueProps};
        use sts2_core::StepResult;

        let (mut state, owner) = waterfall_giant_combat(30);
        let _ = sts2_core::damage::apply_damage_with_final(
            &mut state,
            CreatureRef::Player,
            owner,
            999,
            ValueProps::MOVE,
        );
        assert!(
            state
                .creatures
                .iter()
                .any(|c| c.id == owner.0 && c.current_hp <= 0),
            "unpressurized giant stays dead"
        );
        assert_eq!(
            check_combat_end(&mut state),
            StepResult::CombatWon,
            "normal victory when no SteamEruption interrupt applies"
        );
    }

    #[test]
    fn sludge_spinner_oil_spray_applies_weak_to_player() {
        let (mut state, owner) = combat_with_one_enemy();
        sludge_spinner_oil_spray_effect(&mut state, owner);
        assert_eq!(
            player_power_amount(&state, PowerKind::Weak),
            1,
            "OIL_SPRAY must apply 1 Weak to the player"
        );
    }

    #[test]
    fn sludge_spinner_rage_buffs_self_strength() {
        let (mut state, owner) = combat_with_one_enemy();
        sludge_spinner_rage_effect(&mut state, owner);
        assert_eq!(
            creature_power_amount(&state, owner, PowerKind::Strength),
            3,
            "RAGE must grant the monster 3 Strength"
        );
    }

    #[test]
    fn sewer_clam_pressurize_buffs_self_strength() {
        let (mut state, owner) = combat_with_one_enemy();
        sewer_clam_pressurize_effect(&mut state, owner);
        assert_eq!(
            creature_power_amount(&state, owner, PowerKind::Strength),
            4,
            "PRESSURIZE must grant the monster 4 Strength"
        );
    }

    /// Kills the `p.id == puid.0` (col 32) and `p.kind == kind` (col 52)
    /// existing-power lookup mutations in
    /// `apply_power_to_player_via_legacy_surface`: applying the SAME debuff
    /// twice must STACK into a single power (amount 2), not create a duplicate.
    /// Both `==→!=` mutants fail to find the existing Weak and would push a
    /// second Weak power.
    #[test]
    fn unsigned_surface_stacks_same_kind_into_one_power() {
        let (mut state, _owner) = combat_with_one_enemy();
        apply_power_to_player_via_legacy_surface(&mut state, PowerKind::Weak, 1);
        apply_power_to_player_via_legacy_surface(&mut state, PowerKind::Weak, 1);
        assert_eq!(
            player_power_amount(&state, PowerKind::Weak),
            2,
            "two Weak applications stack to amount 2"
        );
        assert_eq!(
            player_power_count(&state, PowerKind::Weak),
            1,
            "stacking must not create a duplicate Weak power"
        );
    }

    /// Kills the `&& → ||` mutation (col 42) in
    /// `apply_power_to_player_via_legacy_surface`'s existing-power lookup.
    /// With a pre-existing Strength power on the player, applying Weak must
    /// create a SEPARATE Weak power and leave Strength untouched. Under `||`
    /// the id-match alone would route the Weak amount onto the Strength power
    /// (Strength → 6, no Weak created).
    #[test]
    fn unsigned_surface_does_not_merge_across_kinds() {
        let (mut state, _owner) = combat_with_one_enemy();
        // Seed an unrelated player power of a different kind.
        apply_power_to_player_via_legacy_surface(&mut state, PowerKind::Strength, 5);
        apply_power_to_player_via_legacy_surface(&mut state, PowerKind::Weak, 1);
        assert_eq!(
            player_power_amount(&state, PowerKind::Strength),
            5,
            "applying Weak must not bleed into the Strength stack"
        );
        assert_eq!(
            player_power_amount(&state, PowerKind::Weak),
            1,
            "Weak must land as its own power"
        );
        assert_eq!(player_power_count(&state, PowerKind::Weak), 1);
    }

    #[test]
    fn soul_siphon_folds_into_a_card_granted_strength_and_removes_it_at_zero() {
        let (mut state, owner) = combat_with_one_enemy();
        state.init_player_creature();
        let player = state.player.creature_uid.expect("mirror creature");
        // The card-granted buff: `apply_power_to_creature` writes to the mirror
        // Creature, NOT to `state.player.powers` — the shape a legacy-only scan
        // cannot see.
        sts2_core::card_effects::apply_power_to_creature(
            &mut state,
            player,
            PowerKind::Strength,
            2,
        );

        lagavulin_soul_siphon_effect(&mut state, owner);

        let player_instances = |state: &CombatState, kind: PowerKind| {
            state
                .player_power_uids()
                .into_iter()
                .filter(|pu| state.powers.iter().any(|p| p.id == pu.0 && p.kind == kind))
                .count()
        };
        assert_eq!(
            player_instances(&state, PowerKind::Strength),
            0,
            "+2 (card) + -2 (siphon) nets to 0, so C# removes the instance",
        );
        assert!(
            !state.powers.iter().any(|p| p.kind == PowerKind::Strength
                && !state
                    .creatures
                    .iter()
                    .any(|c| c.id == owner.0 && c.powers.iter().any(|pu| pu.0 == p.id))),
            "the dead player Strength must be gone from the arena too — only \
             the matriarch's own +2 self-buff may remain",
        );
        // Dexterity has no card-granted counterpart, so it lands as a single
        // fresh instance rather than merging.
        assert_eq!(player_instances(&state, PowerKind::Dexterity), 1);
        assert_eq!(player_power_amount(&state, PowerKind::Dexterity), -2);
    }

    /// Kills the `p.id == puid.0 → !=` (col 32) lookup mutation in
    /// `apply_signed_power_to_player`: applying the same signed power
    /// (Strength) twice stacks into one power. Under `!=` the existing
    /// Strength is never found and a duplicate is pushed.
    #[test]
    fn signed_surface_stacks_same_kind_into_one_power() {
        let (mut state, _owner) = combat_with_one_enemy();
        apply_signed_power_to_player(&mut state, PowerKind::Strength, -2);
        apply_signed_power_to_player(&mut state, PowerKind::Strength, -2);
        assert_eq!(
            player_power_amount(&state, PowerKind::Strength),
            -4,
            "two signed Strength debuffs stack to -4"
        );
        assert_eq!(
            player_power_count(&state, PowerKind::Strength),
            1,
            "stacking must not create a duplicate Strength power"
        );
    }

    /// Seed `amount` stacks of `kind` directly onto the owner creature.
    fn seed_creature_power(
        state: &mut CombatState,
        owner: CreatureUid,
        kind: PowerKind,
        amount: i32,
    ) {
        sts2_core::card_effects::apply_power_to_creature(state, owner, kind, amount);
    }

    #[test]
    fn decrement_creature_power_targets_correct_positive_power() {
        let (mut state, owner) = combat_with_one_enemy();
        seed_creature_power(&mut state, owner, PowerKind::Strength, 4);
        seed_creature_power(&mut state, owner, PowerKind::Thorns, 5);
        decrement_creature_power(&mut state, owner, PowerKind::Thorns, 2);
        assert_eq!(
            creature_power_amount(&state, owner, PowerKind::Thorns),
            3,
            "Thorns 5 - 2 = 3"
        );
        assert_eq!(
            creature_power_amount(&state, owner, PowerKind::Strength),
            4,
            "the unrelated Strength power must be untouched"
        );
    }

    #[test]
    fn decrement_creature_power_removes_only_at_zero() {
        // Non-lethal decrement: power survives at amount 1.
        let (mut state, owner) = combat_with_one_enemy();
        seed_creature_power(&mut state, owner, PowerKind::Thorns, 3);
        decrement_creature_power(&mut state, owner, PowerKind::Thorns, 2);
        assert_eq!(creature_power_amount(&state, owner, PowerKind::Thorns), 1);
        let still_linked = state
            .creatures
            .iter()
            .find(|c| c.id == owner.0)
            .is_some_and(|c| {
                c.powers.iter().any(|pu| {
                    state
                        .powers
                        .iter()
                        .any(|p| p.id == pu.0 && p.kind == PowerKind::Thorns)
                })
            });
        assert!(
            still_linked,
            "non-zero power must remain linked to the creature"
        );

        // Exact-zero decrement: power instance must be removed + unlinked.
        let (mut state2, owner2) = combat_with_one_enemy();
        seed_creature_power(&mut state2, owner2, PowerKind::Thorns, 2);
        decrement_creature_power(&mut state2, owner2, PowerKind::Thorns, 2);
        assert_eq!(creature_power_amount(&state2, owner2, PowerKind::Thorns), 0);
        let any_thorns = state2.powers.iter().any(|p| p.kind == PowerKind::Thorns);
        assert!(!any_thorns, "a power reduced to 0 must be removed entirely");
        let linked = state2
            .creatures
            .iter()
            .find(|c| c.id == owner2.0)
            .is_some_and(|c| !c.powers.is_empty());
        assert!(!linked, "removed power must be unlinked from the creature");
    }

    /// Smoke test: every ctor produces an AI whose initial move resolves.
    #[test]
    fn every_ctor_has_resolvable_initial_move() {
        let smokes: Vec<MonsterAi> = vec![
            create_corpse_slug_ai(0),
            create_corpse_slug_ai(1),
            create_corpse_slug_ai(2),
            create_seapunk_ai(),
            create_sludge_spinner_ai(),
            create_toadpole_ai(ToadpoleSlot::First),
            create_toadpole_ai(ToadpoleSlot::Second),
            create_toadpole_ai(ToadpoleSlot::Other),
            create_calcified_cultist_ai(),
            create_damp_cultist_ai(),
            create_fossil_stalker_ai(),
            create_sneaky_gremlin_ai(),
            create_fat_gremlin_ai(),
            create_gremlin_merc_ai(),
            create_haunted_ship_ai(),
            create_gas_bomb_ai(),
            create_living_fog_ai(),
            create_punch_construct_ai(false),
            create_punch_construct_ai(true),
            create_sewer_clam_ai(),
            create_two_tailed_rat_ai(TwoTailedRatSlot::First),
            create_two_tailed_rat_ai(TwoTailedRatSlot::Second),
            create_two_tailed_rat_ai(TwoTailedRatSlot::Other),
            create_phantasmal_gardener_ai(PhantasmalGardenerSlot::First),
            create_skulking_colony_ai(),
            create_terror_eel_ai(),
            create_waterfall_giant_ai(),
            create_soul_fysh_ai(),
            create_lagavulin_matriarch_ai(),
        ];
        for ai in smokes {
            let _ = ai.current_move();
        }
    }

    #[test]
    fn soul_siphon_debuffs_player_str_and_dex_and_buffs_self() {
        use sts2_core::{Creature, CreatureUid, IntentHistory, MonsterId, MonsterKind};

        let mut state = CombatState::default();
        state.player.current_hp = 70;
        state.player.max_hp = 70;
        let owner = CreatureUid::new(1).expect("nonzero");
        state.creatures.push(Creature {
            id: owner.0,
            current_hp: 100,
            max_hp: 100,
            block: 0,
            powers: smallvec::SmallVec::new(),
            species: Some(MonsterKind::LagavulinMatriarch),
            intent: None,
            intent_history: IntentHistory::default(),
            monster_id: MonsterId("LagavulinMatriarch"),
            ai: None,
        });
        state.enemy_uids.push(owner);

        lagavulin_soul_siphon_effect(&mut state, owner);

        let player_amt = |kind: PowerKind| -> i32 {
            state
                .player
                .powers
                .iter()
                .find_map(|pu| {
                    state
                        .powers
                        .iter()
                        .find(|p| p.id == pu.0 && p.kind == kind)
                        .map(|p| p.amount)
                })
                .unwrap_or(0)
        };
        assert_eq!(
            player_amt(PowerKind::Strength),
            -2,
            "player loses 2 Strength"
        );
        assert_eq!(
            player_amt(PowerKind::Dexterity),
            -2,
            "player loses 2 Dexterity"
        );

        let owner_str = state
            .creatures
            .iter()
            .find(|c| c.id == owner.0)
            .and_then(|c| {
                c.powers.iter().find_map(|pu| {
                    state
                        .powers
                        .iter()
                        .find(|p| p.id == pu.0 && p.kind == PowerKind::Strength)
                        .map(|p| p.amount)
                })
            })
            .unwrap_or(0);
        assert_eq!(owner_str, 2, "LagavulinMatriarch gains 2 Strength");
    }

    #[test]
    fn soul_fysh_rebased_moveset_and_effects_match_csharp() {
        use sts2_core::cards::CardId;
        use sts2_core::{Creature, CreatureUid, IntentHistory, MonsterId, MonsterKind};

        // Linear move cycle.
        let mut ai = create_soul_fysh_ai();
        let mut seq = vec![ai.current_move().id];
        for seed in 0..5 {
            ai.on_move_performed();
            seq.push(ai.roll_move_seeded(seed).id);
        }
        assert_eq!(
            seq,
            vec!["BECKON", "DE_GAS", "GAZE", "FADE", "SCREAM", "BECKON"],
            "SoulFysh cycles BECKON→DE_GAS→GAZE→FADE→SCREAM"
        );

        let owner = CreatureUid::new(1).expect("nz");
        let mut state = CombatState::default();
        state.player.current_hp = 70;
        state.player.max_hp = 70;
        state.creatures.push(Creature {
            id: owner.0,
            current_hp: 211,
            max_hp: 211,
            block: 0,
            powers: smallvec::SmallVec::new(),
            species: Some(MonsterKind::SoulFysh),
            intent: None,
            intent_history: IntentHistory::default(),
            monster_id: MonsterId("SoulFysh"),
            ai: None,
        });
        state.enemy_uids.push(owner);

        soul_fysh_fade_effect(&mut state, owner);
        let intangible = state.creatures[0]
            .powers
            .iter()
            .find_map(|pu| {
                state
                    .powers
                    .iter()
                    .find(|p| p.id == pu.0 && p.kind == PowerKind::Intangible)
                    .map(|p| p.amount)
            })
            .unwrap_or(0);
        assert_eq!(intangible, 2, "FADE applies Intangible(2) to self");

        soul_fysh_scream_effect(&mut state, owner);
        let vuln = state
            .player
            .powers
            .iter()
            .find_map(|pu| {
                state
                    .powers
                    .iter()
                    .find(|p| p.id == pu.0 && p.kind == PowerKind::Vulnerable)
                    .map(|p| p.amount)
            })
            .unwrap_or(0);
        assert_eq!(vuln, 3, "SCREAM applies Vulnerable(3) to player");

        // BECKON adds two Beckon status cards: one Draw, one Discard.
        soul_fysh_beckon_effect(&mut state, owner);
        let beckons = state
            .cards
            .iter()
            .filter(|c| c.card_id == CardId::Beckon)
            .count();
        assert_eq!(beckons, 2, "BECKON spawns two Beckon status cards");
        assert_eq!(state.player.draw.len(), 1, "one Beckon to Draw");
        assert_eq!(state.player.discard.len(), 1, "one Beckon to Discard");
    }

    #[test]
    fn waterfall_giant_move_effects_apply_steam_weak_and_heal() {
        use sts2_core::{Creature, CreatureUid, IntentHistory, MonsterId, MonsterKind};
        let owner = CreatureUid::new(1).expect("nz");
        let mut state = CombatState::default();
        state.player.current_hp = 70;
        state.player.max_hp = 70;
        state.creatures.push(Creature {
            id: owner.0,
            current_hp: 200,
            max_hp: 240,
            block: 0,
            powers: smallvec::SmallVec::new(),
            species: Some(MonsterKind::WaterfallGiant),
            intent: None,
            intent_history: IntentHistory::default(),
            monster_id: MonsterId("WaterfallGiant"),
            ai: None,
        });
        state.enemy_uids.push(owner);

        let steam = |state: &CombatState| -> i32 {
            state.creatures[0]
                .powers
                .iter()
                .find_map(|pu| {
                    state
                        .powers
                        .iter()
                        .find(|p| p.id == pu.0 && p.kind == PowerKind::SteamEruption)
                        .map(|p| p.amount)
                })
                .unwrap_or(0)
        };

        // PRESSURIZE: SteamEruption +15 self.
        waterfall_giant_pressurize_effect(&mut state, owner);
        assert_eq!(steam(&state), 15, "PRESSURIZE stacks SteamEruption(15)");

        waterfall_giant_stomp_effect(&mut state, owner);
        assert_eq!(steam(&state), 18, "STOMP adds SteamEruption(+3) -> 18");
        let weak = state
            .player
            .powers
            .iter()
            .find_map(|pu| {
                state
                    .powers
                    .iter()
                    .find(|p| p.id == pu.0 && p.kind == PowerKind::Weak)
                    .map(|p| p.amount)
            })
            .unwrap_or(0);
        assert_eq!(weak, 1, "STOMP applies Weak(1) to player");

        // SIPHON: `…wb8lk.11` v0.107.1 SiphonHeal is 10 at A0 (200 -> 210,
        // clamped <= 240) + SteamEruption +3 (-> 21).
        waterfall_giant_siphon_effect(&mut state, owner);
        assert_eq!(state.creatures[0].current_hp, 210, "SIPHON heals 10 at A0");
        assert_eq!(steam(&state), 21, "SIPHON adds SteamEruption(+3) -> 21");
    }

    #[test]
    fn waterfall_giant_explode_damage_equals_steam_eruption_amount() {
        use sts2_core::{Creature, CreatureUid, IntentHistory, MonsterId, MonsterKind};
        let owner = CreatureUid::new(1).expect("nz");
        let mut state = CombatState::default();
        state.creatures.push(Creature {
            id: owner.0,
            current_hp: 240,
            max_hp: 240,
            block: 0,
            powers: smallvec::SmallVec::new(),
            species: Some(MonsterKind::WaterfallGiant),
            intent: None,
            intent_history: IntentHistory::default(),
            monster_id: MonsterId("WaterfallGiant"),
            ai: None,
        });
        state.enemy_uids.push(owner);

        // No SteamEruption yet → explode damage is 0.
        assert_eq!(waterfall_giant_explode_damage(&state, owner), 0);

        waterfall_giant_pressurize_effect(&mut state, owner);
        waterfall_giant_steam_only_effect(&mut state, owner);
        assert_eq!(
            waterfall_giant_explode_damage(&state, owner),
            18,
            "explode damage equals the accumulated SteamEruption amount",
        );
    }

    #[test]
    fn waterfall_giant_about_to_blow_captures_steam_into_explode_damage() {
        use sts2_core::{Creature, CreatureUid, IntentHistory, MonsterId, MonsterKind};
        let owner = CreatureUid::new(1).expect("nz");
        let mut state = CombatState::default();
        state.creatures.push(Creature {
            id: owner.0,
            current_hp: 240,
            max_hp: 240,
            block: 0,
            powers: smallvec::SmallVec::new(),
            species: Some(MonsterKind::WaterfallGiant),
            intent: None,
            intent_history: IntentHistory::default(),
            monster_id: MonsterId("WaterfallGiant"),
            // Attach the real AI so ABOUT_TO_BLOW can rewrite EXPLODE.
            ai: Some(create_waterfall_giant_ai()),
        });
        state.enemy_uids.push(owner);

        // Pressurize twice (15 + 3 = 18 SteamEruption).
        waterfall_giant_pressurize_effect(&mut state, owner);
        waterfall_giant_steam_only_effect(&mut state, owner);
        assert_eq!(waterfall_giant_explode_damage(&state, owner), 18);

        // Fire ABOUT_TO_BLOW: captures 18 into EXPLODE damage, strips power.
        waterfall_giant_about_to_blow_effect(&mut state, owner);
        assert_eq!(
            waterfall_giant_explode_damage(&state, owner),
            0,
            "SteamEruptionPower is removed after ABOUT_TO_BLOW"
        );

        // EXPLODE intent now telegraphs DeathBlow { damage: 18 }.
        let explode_damage = {
            let c = &state.creatures[0];
            let ai = c.ai.as_ref().expect("ai attached");
            let explode_state = ai.states.get("EXPLODE").expect("EXPLODE state");
            match explode_state {
                MonsterState::Move(m) => m
                    .intents
                    .iter()
                    .find_map(|i| match i {
                        Intent::DeathBlow { damage } => Some(*damage),
                        _ => None,
                    })
                    .expect("DeathBlow intent"),
                _ => panic!("EXPLODE must be a Move state"),
            }
        };
        assert_eq!(
            explode_damage, 18,
            "ABOUT_TO_BLOW rewrites EXPLODE DeathBlow damage to captured value"
        );

        // Zero-steam baseline: with no SteamEruption stacks, the capture
        // is 0 and EXPLODE telegraphs `DeathBlow { damage: 0 }` (still a
        // valid no-damage explosion that kills the dealer).
        let owner2 = CreatureUid::new(2).expect("nz");
        state.creatures.push(Creature {
            id: owner2.0,
            current_hp: 240,
            max_hp: 240,
            block: 0,
            powers: smallvec::SmallVec::new(),
            species: Some(MonsterKind::WaterfallGiant),
            intent: None,
            intent_history: IntentHistory::default(),
            monster_id: MonsterId("WaterfallGiant"),
            ai: Some(create_waterfall_giant_ai()),
        });
        state.enemy_uids.push(owner2);
        waterfall_giant_about_to_blow_effect(&mut state, owner2);
        let baseline_explode = match state.creatures[1]
            .ai
            .as_ref()
            .unwrap()
            .states
            .get("EXPLODE")
            .unwrap()
        {
            MonsterState::Move(m) => m
                .intents
                .iter()
                .find_map(|i| match i {
                    Intent::DeathBlow { damage } => Some(*damage),
                    _ => None,
                })
                .unwrap(),
            _ => unreachable!(),
        };
        assert_eq!(
            baseline_explode, 0,
            "no SteamEruption -> DeathBlow damage = 0"
        );
    }

    #[test]
    fn waterfall_giant_pressure_gun_ramps_stored_attack_by_five() {
        use sts2_core::{Creature, CreatureUid, IntentHistory, MonsterId, MonsterKind};
        let owner = CreatureUid::new(1).expect("nz");
        let mut state = CombatState::default();
        state.player.current_hp = 70;
        state.player.max_hp = 70;
        state.creatures.push(Creature {
            id: owner.0,
            current_hp: 240,
            max_hp: 240,
            block: 0,
            powers: smallvec::SmallVec::new(),
            species: Some(MonsterKind::WaterfallGiant),
            intent: None,
            intent_history: IntentHistory::default(),
            monster_id: MonsterId("WaterfallGiant"),
            // Attach the real AI so the effect can mutate its stored intent.
            ai: Some(create_waterfall_giant_ai()),
        });
        state.enemy_uids.push(owner);

        // Read the stored PRESSURE_GUN attack damage off the creature's AI.
        let gun_dmg = |state: &CombatState| -> i32 {
            state.creatures[0]
                .ai
                .as_ref()
                .and_then(|ai| match ai.states.get("PRESSURE_GUN") {
                    Some(MonsterState::Move(m)) => m.intents.iter().find_map(|i| match i {
                        Intent::Attack { damage } => Some(*damage),
                        _ => None,
                    }),
                    _ => None,
                })
                .expect("PRESSURE_GUN attack intent")
        };

        assert_eq!(gun_dmg(&state), 20, "base pressure-gun damage is 20");
        // Each PRESSURE_GUN resolution ramps the stored attack +5 (post-hit).
        waterfall_giant_pressure_gun_effect(&mut state, owner);
        assert_eq!(gun_dmg(&state), 25, "first use -> next telegraph 25");
        waterfall_giant_pressure_gun_effect(&mut state, owner);
        assert_eq!(gun_dmg(&state), 30, "second use -> next telegraph 30");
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
    fn corpse_slug_starter_dispatch() {
        assert_eq!(create_corpse_slug_ai(0).current_move().id, "WHIP_SLAP");
        assert_eq!(create_corpse_slug_ai(1).current_move().id, "GLOMP");
        assert_eq!(create_corpse_slug_ai(2).current_move().id, "GOOP");
    }

    #[test]
    fn seapunk_alternates() {
        let mut ai = create_seapunk_ai();
        assert_eq!(
            run_three_moves(&mut ai),
            vec!["SEA_KICK", "SPINNING_KICK", "BUBBLE_BURP"]
        );
    }

    #[test]
    fn sludge_spinner_oil_spray_init_then_cannot_repeat() {
        let mut ai = create_sludge_spinner_ai();
        let seq = run_three_moves(&mut ai);
        assert_eq!(seq[0], "OIL_SPRAY");
        let valid = ["OIL_SPRAY", "SLAM", "RAGE"];
        for id in &seq {
            assert!(valid.contains(id), "unexpected SludgeSpinner move {id}");
        }
        // CannotRepeat: the branch never re-selects the just-performed move.
        assert_ne!(seq[0], seq[1]);
        assert_ne!(seq[1], seq[2]);
    }

    #[test]
    fn calcified_cultist_then_self_loop() {
        let mut ai = create_calcified_cultist_ai();
        assert_eq!(
            run_three_moves(&mut ai),
            vec!["INCANTATION", "DARK_STRIKE", "DARK_STRIKE"]
        );
    }

    #[test]
    fn damp_cultist_then_self_loop() {
        let mut ai = create_damp_cultist_ai();
        assert_eq!(
            run_three_moves(&mut ai),
            vec!["INCANTATION", "DARK_STRIKE", "DARK_STRIKE"]
        );
    }

    #[test]
    fn fossil_stalker_initial_is_latch() {
        assert_eq!(create_fossil_stalker_ai().current_move().id, "LATCH");
    }

    #[test]
    fn fat_gremlin_spawned_then_flee_self_loop() {
        let mut ai = create_fat_gremlin_ai();
        assert_eq!(ai.current_move().id, "SPAWNED");
        ai.on_move_performed();
        assert_eq!(ai.roll_move_seeded(0).id, "FLEE");
        for _ in 0..3 {
            ai.on_move_performed();
            assert_eq!(ai.roll_move_seeded(0).id, "FLEE");
        }
    }

    #[test]
    fn gremlin_merc_three_chain() {
        let mut ai = create_gremlin_merc_ai();
        assert_eq!(
            run_three_moves(&mut ai),
            vec!["GIMME", "DOUBLE_SMASH", "HEHE"]
        );
    }


    #[test]
    fn gas_bomb_self_loop() {
        let mut ai = create_gas_bomb_ai();
        for _ in 0..5 {
            assert_eq!(ai.current_move().id, "EXPLODE");
            ai.on_move_performed();
            ai.roll_move_seeded(0);
        }
    }

    #[test]
    fn living_fog_alternates() {
        let mut ai = create_living_fog_ai();
        assert_eq!(
            run_three_moves(&mut ai),
            vec!["ADVANCED_GAS", "BLOAT", "SUPER_GAS_BLAST"]
        );
        // BLOAT ↔ SUPER_GAS_BLAST loops thereafter.
        ai.on_move_performed();
        assert_eq!(ai.roll_move_seeded(0).id, "BLOAT");
    }

    #[test]
    fn living_fog_bloat_summons_before_necro_mastery_reflects() {
        use sts2_core::{CombatPhase, MonsterKind};
        let mut state = CombatState::default();
        state.player.current_hp = 70;
        state.player.max_hp = 70;
        let player = state.init_player_creature();
        state.summon_osty(10);
        sts2_core::card_effects::apply_power_to_creature(
            &mut state,
            player,
            PowerKind::NecroMastery,
            1,
        );
        let fog = state.spawn_enemy(MonsterKind::LivingFog);
        let mut ai = create_living_fog_ai();
        ai.on_move_performed();
        let bloat = ai.roll_move_seeded(0);
        state.creatures.last_mut().unwrap().intent = Some(bloat.intents[0]);
        state.set_creature_ai(fog, ai);

        state.phase = CombatPhase::EnemyTurnExec;
        let _ = sts2_core::combat_loop::enemy_turn_exec(&mut state);

        let bomb = sts2_core::creature_by_id(&state.creatures, state.enemy_uids[0].0).unwrap();
        assert_eq!(bomb.species, Some(MonsterKind::GasBomb));
        assert_eq!(bomb.current_hp, bomb.max_hp - 5);
    }

    #[test]
    fn living_fog_move_effects_apply_smoggy_and_spawn_gasbomb() {
        use sts2_core::{Creature, CreatureUid, IntentHistory, MonsterId, MonsterKind};
        let owner = CreatureUid::new(1).expect("nz");
        let mut state = CombatState::default();
        state.player.current_hp = 70;
        state.player.max_hp = 70;
        state.creatures.push(Creature {
            id: owner.0,
            current_hp: 80,
            max_hp: 80,
            block: 0,
            powers: smallvec::SmallVec::new(),
            species: Some(MonsterKind::LivingFog),
            intent: None,
            intent_history: IntentHistory::default(),
            monster_id: MonsterId("LivingFog"),
            ai: None,
        });
        state.enemy_uids.push(owner);

        living_fog_advanced_gas_effect(&mut state, owner);
        let smoggy = state
            .player
            .powers
            .iter()
            .find_map(|pu| {
                state
                    .powers
                    .iter()
                    .find(|p| p.id == pu.0 && p.kind == PowerKind::Smoggy)
                    .map(|p| p.amount)
            })
            .unwrap_or(0);
        assert_eq!(smoggy, 1, "ADVANCED_GAS applies Smoggy(1) to player");

        // BLOAT: spawns one GasBomb running its own AI.
        living_fog_bloat_effect(&mut state, owner);
        let bombs = state
            .creatures
            .iter()
            .filter(|c| c.species == Some(MonsterKind::GasBomb))
            .count();
        assert_eq!(bombs, 1, "BLOAT spawns one GasBomb (BloatAmount=1)");
        let bomb = state
            .creatures
            .iter()
            .find(|c| c.species == Some(MonsterKind::GasBomb))
            .expect("gasbomb");
        assert!(bomb.ai.is_some(), "spawned GasBomb runs its own moveset");
        assert_eq!(
            state.enemy_uids.first().map(|u| u.0),
            Some(bomb.id),
            "the spawned bomb acts BEFORE the LivingFog that summoned it"
        );
        assert_eq!(
            state.enemy_uids.last(),
            Some(&owner),
            "and the summoner stays last"
        );
    }

    /// GH #366: at most five bombs can be alive at once, all before the fog.
    #[test]
    fn living_fog_bloat_fills_five_slots_in_order_and_reuses_vacancies() {
        use sts2_core::{Creature, CreatureUid, IntentHistory, MonsterId, MonsterKind};
        let owner = CreatureUid::new(1).expect("nz");
        let mut state = CombatState::default();
        state.player.current_hp = 70;
        state.player.max_hp = 70;
        state.creatures.push(Creature {
            id: owner.0,
            current_hp: 80,
            max_hp: 80,
            block: 0,
            powers: smallvec::SmallVec::new(),
            species: Some(MonsterKind::LivingFog),
            intent: None,
            intent_history: IntentHistory::default(),
            monster_id: MonsterId("LivingFog"),
            ai: None,
        });
        state.enemy_uids.push(owner);

        for expected in 1..=LIVING_FOG_BOMB_SLOTS {
            living_fog_bloat_effect(&mut state, owner);
            assert_eq!(
                state.enemy_uids.len(),
                expected + 1,
                "bloat {expected} spawned"
            );
            assert_eq!(
                state.enemy_uids.last(),
                Some(&owner),
                "every bomb lands LEFT of the fog, so the fog stays last"
            );
        }

        living_fog_bloat_effect(&mut state, owner);
        assert_eq!(
            state.enemy_uids.len(),
            LIVING_FOG_BOMB_SLOTS + 1,
            "the 6th bloat finds no free slot and spawns nothing"
        );

        let first = state.enemy_uids[0];
        sts2_core::creature_by_id_mut(&mut state.creatures, first.0)
            .unwrap()
            .current_hp = 0;
        living_fog_bloat_effect(&mut state, owner);
        assert_eq!(state.active_enemy_uids().len(), LIVING_FOG_BOMB_SLOTS + 1);
        assert_eq!(state.enemy_uids.last(), Some(&owner));
    }

    #[test]
    fn punch_construct_starter_dispatch() {
        // `…wb8lk.11`: v0.107.1 opener flag is StartsWithFastPunch (FAST_PUNCH),
        // and READY now follows up into FAST_PUNCH → STRONG_PUNCH → READY.
        assert_eq!(create_punch_construct_ai(false).current_move().id, "READY");
        assert_eq!(
            create_punch_construct_ai(true).current_move().id,
            "FAST_PUNCH"
        );
        let ai = create_punch_construct_ai(false);
        let follow = |id: &str| match ai.states.get(id) {
            Some(MonsterState::Move(m)) => m.follow_up,
            _ => None,
        };
        assert_eq!(follow("READY"), Some("FAST_PUNCH"));
        assert_eq!(follow("FAST_PUNCH"), Some("STRONG_PUNCH"));
        assert_eq!(follow("STRONG_PUNCH"), Some("READY"));
    }

    #[test]
    fn sewer_clam_jet_pressurize_loop() {
        let mut ai = create_sewer_clam_ai();
        assert_eq!(run_three_moves(&mut ai), vec!["JET", "PRESSURIZE", "JET"]);
        ai.on_move_performed();
        assert_eq!(ai.roll_move_seeded(0).id, "PRESSURIZE");
    }

    #[test]
    fn two_tailed_rat_slot_dispatch() {
        assert_eq!(
            create_two_tailed_rat_ai(TwoTailedRatSlot::First)
                .current_move()
                .id,
            "SCRATCH"
        );
        assert_eq!(
            create_two_tailed_rat_ai(TwoTailedRatSlot::Second)
                .current_move()
                .id,
            "DISEASE_BITE"
        );
        assert_eq!(
            create_two_tailed_rat_ai(TwoTailedRatSlot::Third)
                .current_move()
                .id,
            "SCREECH"
        );
        // `Other` opens on RAND, which resolves to a normal move (never
        // CALL_FOR_BACKUP: a fresh rat's TurnsUntilSummonable is 2).
        assert!(matches!(
            create_two_tailed_rat_ai(TwoTailedRatSlot::Other)
                .current_move()
                .id,
            "SCRATCH" | "DISEASE_BITE" | "SCREECH"
        ));
    }

    #[test]
    fn phantasmal_gardener_slot_selects_entry_move() {
        assert_eq!(
            create_phantasmal_gardener_ai(PhantasmalGardenerSlot::First)
                .current_move()
                .id,
            "FLAIL"
        );
        assert_eq!(
            create_phantasmal_gardener_ai(PhantasmalGardenerSlot::Second)
                .current_move()
                .id,
            "BITE"
        );
        assert_eq!(
            create_phantasmal_gardener_ai(PhantasmalGardenerSlot::Third)
                .current_move()
                .id,
            "LASH"
        );
        assert_eq!(
            create_phantasmal_gardener_ai(PhantasmalGardenerSlot::Fourth)
                .current_move()
                .id,
            "ENLARGE"
        );
    }

    #[test]
    fn phantasmal_gardener_cycle_follows_bite_lash_flail_enlarge() {
        // Enter at BITE (second slot); from there the ring is
        // deterministic. Walk 3 steps and check BITE→LASH→FLAIL→ENLARGE.
        let mut ai = create_phantasmal_gardener_ai(PhantasmalGardenerSlot::Second);
        let order = ["BITE", "LASH", "FLAIL", "ENLARGE"];
        let start = ai.current_move().id;
        let start_idx = order
            .iter()
            .position(|m| *m == start)
            .expect("init leaf must be one of the 4 moves");
        for step in 1..=3 {
            ai.on_move_performed();
            let want = order[(start_idx + step) % 4];
            assert_eq!(ai.roll_move_seeded(0).id, want, "step {step}");
        }
    }

    #[test]
    fn skulking_colony_four_move_cycle() {
        // `…wb8lk.11`: v0.107.1 chain — ZOOM -> ZOOM_2 -> INERTIA ->
        // PIERCING_STABS -> ZOOM (SMASH removed, second Zoom added).
        let mut ai = create_skulking_colony_ai();
        let mut got = Vec::new();
        for _ in 0..5 {
            got.push(ai.roll_move_seeded(0).id);
            ai.on_move_performed();
        }
        assert_eq!(
            got,
            vec![
                "ZOOM_MOVE",
                "ZOOM_MOVE_2",
                "INERTIA_MOVE",
                "PIERCING_STABS_MOVE",
                "ZOOM_MOVE",
            ]
        );
    }

    #[test]
    fn toadpole_front_and_nonfront_cycles_match_csharp() {
        let mut front = create_toadpole_ai(ToadpoleSlot::First);
        let mut got = Vec::new();
        for _ in 0..4 {
            got.push(front.roll_move_seeded(0).id);
            front.on_move_performed();
        }
        assert_eq!(
            got,
            vec![
                "SPIKEN_MOVE",
                "SPIKE_SPIT_MOVE",
                "WHIRL_MOVE",
                "SPIKEN_MOVE"
            ]
        );

        // Telegraph intents on the front cycle.
        let mut f = create_toadpole_ai(ToadpoleSlot::First);
        assert_eq!(
            f.roll_move_seeded(0).intents.as_slice(),
            &[Intent::Buff {
                kind: PowerKind::Thorns,
                amount: 2
            }]
        );
        f.on_move_performed();
        assert_eq!(
            f.roll_move_seeded(0).intents.as_slice(),
            &[Intent::MultiAttack { damage: 3, hits: 3 }]
        );
        f.on_move_performed();
        assert_eq!(
            f.roll_move_seeded(0).intents.as_slice(),
            &[Intent::Attack { damage: 7 }]
        );

        // Non-front (and the Other fallback) start at WHIRL_MOVE.
        assert_eq!(
            create_toadpole_ai(ToadpoleSlot::Second)
                .roll_move_seeded(0)
                .id,
            "WHIRL_MOVE"
        );
        assert_eq!(
            create_toadpole_ai(ToadpoleSlot::Other)
                .roll_move_seeded(0)
                .id,
            "WHIRL_MOVE"
        );
    }

    #[test]
    fn toadpole_spiken_grants_thorns_and_spike_spit_consumes_it() {
        use sts2_core::{Creature, CreatureUid, IntentHistory, MonsterId, MonsterKind};
        let owner = CreatureUid::new(1).expect("nz");
        let mut state = CombatState::default();
        state.creatures.push(Creature {
            id: owner.0,
            current_hp: 25,
            max_hp: 25,
            block: 0,
            powers: smallvec::SmallVec::new(),
            species: Some(MonsterKind::Toadpole),
            intent: None,
            intent_history: IntentHistory::default(),
            monster_id: MonsterId("Toadpole"),
            ai: None,
        });
        state.enemy_uids.push(owner);

        let thorns = |state: &CombatState| -> i32 {
            state.creatures[0]
                .powers
                .iter()
                .find_map(|pu| {
                    state
                        .powers
                        .iter()
                        .find(|p| p.id == pu.0 && p.kind == PowerKind::Thorns)
                        .map(|p| p.amount)
                })
                .unwrap_or(0)
        };

        // SPIKEN applies Thorns +2 to self.
        toadpole_spiken_effect(&mut state, owner);
        assert_eq!(thorns(&state), 2, "SPIKEN grants Thorns(2)");

        // SPIKE_SPIT consumes it back to 0 (and the instance is removed).
        toadpole_spike_spit_effect(&mut state, owner);
        assert_eq!(thorns(&state), 0, "SPIKE_SPIT consumes the Thorns");
        assert!(
            state.creatures[0].powers.is_empty(),
            "the depleted Thorns instance is unlinked at amount 0"
        );
    }

    #[test]
    fn sneaky_gremlin_spawned_stun_then_tackle_loop() {
        let mut ai = create_sneaky_gremlin_ai();
        let m0 = ai.roll_move_seeded(0);
        assert_eq!(m0.id, "SPAWNED");
        assert_eq!(m0.intents.as_slice(), &[Intent::Stun]);

        ai.on_move_performed();
        let m1 = ai.roll_move_seeded(0);
        assert_eq!(m1.id, "TACKLE");
        assert_eq!(m1.intents.as_slice(), &[Intent::Attack { damage: 9 }]);

        ai.on_move_performed();
        assert_eq!(
            ai.roll_move_seeded(0).id,
            "TACKLE",
            "TACKLE follows up on itself"
        );
    }

    #[test]
    fn haunted_ship_moveset_matches_csharp() {
        let mut ai = create_haunted_ship_ai();
        // HAUNT is the Move initial (0 RNG): Weak 3 telegraph + status card.
        assert_eq!(ai.current_move().id, "HAUNT_MOVE");
        assert_eq!(
            ai.current_move().intents.as_slice(),
            &[
                Intent::Debuff {
                    kind: PowerKind::Weak,
                    amount: 3
                },
                Intent::StatusCard
            ]
        );
        ai.on_move_performed();

        // Turn 1 HAUNT → then SWIPE ↔ STOMP alternating, HAUNT never recurs.
        let expected = ["SWIPE_MOVE", "STOMP_MOVE", "SWIPE_MOVE", "STOMP_MOVE"];
        for (i, want) in expected.iter().enumerate() {
            let m = ai.roll_move_seeded(0);
            assert_eq!(m.id, *want, "step {i}");
            match m.id {
                "SWIPE_MOVE" => {
                    assert_eq!(m.intents.as_slice(), &[Intent::Attack { damage: 13 }]);
                }
                "STOMP_MOVE" => assert_eq!(
                    m.intents.as_slice(),
                    &[Intent::MultiAttack { damage: 4, hits: 3 }]
                ),
                other => panic!("step {i}: HAUNT must not recur; got {other}"),
            }
            ai.on_move_performed();
        }
    }

    #[test]
    fn terror_eel_crash_thrash_cycle() {
        let mut ai = create_terror_eel_ai();
        assert_eq!(
            run_three_moves(&mut ai),
            vec!["CRASH_MOVE", "ThrashMove", "CRASH_MOVE"]
        );
        ai.on_move_performed();
        assert_eq!(ai.roll_move_seeded(0).id, "ThrashMove");
    }

    #[test]
    fn waterfall_giant_pressure_loop_chain() {
        let mut ai = create_waterfall_giant_ai();
        assert_eq!(run_three_moves(&mut ai), vec!["PRESSURIZE", "STOMP", "RAM"]);
        ai.on_move_performed();
        assert_eq!(ai.roll_move_seeded(0).id, "SIPHON");
        ai.on_move_performed();
        assert_eq!(ai.roll_move_seeded(0).id, "PRESSURE_GUN");
        ai.on_move_performed();
        assert_eq!(ai.roll_move_seeded(0).id, "PRESSURE_UP");
        // PRESSURE_UP loops back to STOMP (not PRESSURIZE).
        ai.on_move_performed();
        assert_eq!(ai.roll_move_seeded(0).id, "STOMP");
    }

    #[test]
    fn soul_fysh_three_chain() {
        let mut ai = create_soul_fysh_ai();
        assert_eq!(run_three_moves(&mut ai), vec!["BECKON", "DE_GAS", "GAZE"]);
        ai.on_move_performed();
        assert_eq!(ai.roll_move_seeded(0).id, "FADE");
    }

    /// Bead acceptance: LagavulinMatriarch sleep→wake transition locked
    /// by deterministic test walking ≥5 turns.
    #[test]
    fn lagavulin_sleep_then_wake_parity() {
        // GH #362: the branch reads the boss's own AsleepPower, so the sleep
        // window is driven by the real per-turn tick rather than the old
        // `combat.round < 3` proxy. Three enemy-side turn-ends strip the
        // power, and the machine falls through to the attack chain by itself.
        use sts2_core::{Creature, CreatureUid, IntentHistory, MonsterId, MonsterKind};
        let owner = CreatureUid::new(1).expect("nz");
        let mut combat = CombatState::default();
        combat.player.current_hp = 70;
        combat.player.max_hp = 70;
        combat.creatures.push(Creature {
            id: owner.0,
            current_hp: 90,
            max_hp: 90,
            block: 0,
            powers: smallvec::SmallVec::new(),
            species: Some(MonsterKind::LagavulinMatriarch),
            intent: None,
            intent_history: IntentHistory::default(),
            monster_id: MonsterId("LagavulinMatriarch"),
            ai: None,
        });
        combat.enemy_uids.push(owner);
        sts2_core::card_effects::apply_power_to_creature(
            &mut combat,
            owner,
            PowerKind::Plating,
            12,
        );
        sts2_core::card_effects::apply_power_to_creature(&mut combat, owner, PowerKind::Asleep, 3);

        let mut ai = create_lagavulin_matriarch_ai();
        ai.set_owner(owner);
        let mut trace = Vec::new();
        for turn in 0u64..10 {
            trace.push(ai.current_move().id);
            ai.on_move_performed();
            // The enemy-side turn end is what ticks Asleep.
            sts2_core::hooks::dispatch_after_turn_end(
                &mut combat,
                &sts2_core::hooks::TurnSideCtx {
                    side: sts2_core::Side::Enemy,
                },
            );
            ai.roll_move_with_combat_seeded(turn, &combat);
        }
        assert_eq!(
            trace,
            vec![
                "SLEEP",
                "SLEEP",
                "SLEEP",
                "SLASH",
                "DISEMBOWEL",
                "SLASH2",
                "SOUL_SIPHON",
                "SLASH",
                "DISEMBOWEL",
                "SLASH2",
            ],
            "Asleep(3) holds the SLEEP loop for three of the boss's own turns, \
             then the chain plays out"
        );
    }

    /// GH #362 — the tick itself: ASLEEP 3 → 2 → 1 → gone, with Plating shed
    /// on the last sleeping turn.
    ///
    /// The world ticks exactly this; pre-fix nothing decremented Asleep at all
    /// (the only `PowerKind::Asleep` sites in the workspace were the spawn
    /// table and the damage-wake), so the mirror sat +1 at every snapshot and
    /// still held ASLEEP 1 + PLATING 12 on the wake turn.
    #[test]
    fn lagavulin_asleep_ticks_down_and_sheds_plating_on_the_last_turn() {
        use sts2_core::{Creature, CreatureUid, IntentHistory, MonsterId, MonsterKind};
        let owner = CreatureUid::new(1).expect("nz");
        let mut state = CombatState::default();
        state.player.current_hp = 70;
        state.player.max_hp = 70;
        state.creatures.push(Creature {
            id: owner.0,
            current_hp: 90,
            max_hp: 90,
            block: 0,
            powers: smallvec::SmallVec::new(),
            species: Some(MonsterKind::LagavulinMatriarch),
            intent: None,
            intent_history: IntentHistory::default(),
            monster_id: MonsterId("LagavulinMatriarch"),
            ai: None,
        });
        state.enemy_uids.push(owner);
        sts2_core::card_effects::apply_power_to_creature(&mut state, owner, PowerKind::Plating, 12);
        sts2_core::card_effects::apply_power_to_creature(&mut state, owner, PowerKind::Asleep, 3);

        let end_enemy_turn = |s: &mut CombatState| {
            sts2_core::hooks::dispatch_after_turn_end(
                s,
                &sts2_core::hooks::TurnSideCtx {
                    side: sts2_core::Side::Enemy,
                },
            );
        };

        end_enemy_turn(&mut state);
        assert_eq!(creature_power_amount(&state, owner, PowerKind::Asleep), 2);
        assert_eq!(
            creature_power_amount(&state, owner, PowerKind::Plating),
            11,
            "Plating survives while Asleep > 1 — it is only shedding its own \
             per-turn point of decay"
        );

        end_enemy_turn(&mut state);
        assert_eq!(creature_power_amount(&state, owner, PowerKind::Asleep), 1);
        assert_eq!(
            creature_power_amount(&state, owner, PowerKind::Plating),
            10,
            "this is the PLATING 10 the mirror was still holding on the wake \
             turn in the live Necrobinder A1 corpus"
        );

        // Last sleeping turn: `BeforeSideTurnEndVeryEarly` sheds Plating at
        // Amount <= 1, then the decrement takes Asleep to 0 and removes it.
        end_enemy_turn(&mut state);
        assert_eq!(
            creature_power_amount(&state, owner, PowerKind::Asleep),
            0,
            "Asleep is gone after three of the boss's turn-ends"
        );
        assert_eq!(
            creature_power_amount(&state, owner, PowerKind::Plating),
            0,
            "and the Plating went with it"
        );
        let block = state
            .creatures
            .iter()
            .find(|c| c.id == owner.0)
            .map_or(-1, |c| c.block);
        assert_eq!(block, 0, "the wake turn grants no Plating block");
    }

    // ────────────────────────────────────────────────────────────────────
    // Telegraph-only Buff/Debuff power-application tests (bead sts2-rs-pdsdl)
    // ────────────────────────────────────────────────────────────────────

    /// Build a CombatState with a single monster Creature at uid 1.
    fn combat_with_monster(species: sts2_core::MonsterKind, name: &'static str) -> CombatState {
        use std::num::NonZeroU32;

        use smallvec::SmallVec;
        use sts2_core::{Creature, CreatureUid, IntentHistory, MonsterId, PowerUid};
        let mut combat = CombatState::default();
        let uid = NonZeroU32::new(1).expect("nz");
        combat.creatures.push(Creature {
            id: uid,
            current_hp: 80,
            max_hp: 80,
            block: 0,
            powers: SmallVec::<[PowerUid; 8]>::new(),
            species: Some(species),
            monster_id: MonsterId(name),
            intent: None,
            intent_history: IntentHistory::default(),
            ai: None,
        });
        combat.enemy_uids.push(CreatureUid(uid));
        combat
    }

    fn self_power(combat: &CombatState, kind: PowerKind) -> i32 {
        let owner = std::num::NonZeroU32::new(1).expect("nz");
        combat
            .creatures
            .iter()
            .find(|c| c.id == owner)
            .expect("monster present")
            .powers
            .iter()
            .filter_map(|puid| {
                combat
                    .powers
                    .iter()
                    .find(|p| p.id == puid.0 && p.kind == kind)
                    .map(|p| p.amount)
            })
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

    #[test]
    fn gremlin_merc_double_smash_applies_weak_two_to_player() {
        use sts2_core::CreatureUid;
        let mut state = CombatState::default();
        gremlin_merc_double_smash_effect(&mut state, CreatureUid::new(1).expect("nz"));
        assert_eq!(player_power(&state, PowerKind::Weak), 2);
    }

    #[test]
    fn gremlin_merc_hehe_applies_strength_two_to_self() {
        use sts2_core::{CreatureUid, MonsterKind};
        let mut combat = combat_with_monster(MonsterKind::GremlinMerc, "GremlinMerc");
        gremlin_merc_hehe_effect(&mut combat, CreatureUid::new(1).expect("nz"));
        assert_eq!(self_power(&combat, PowerKind::Strength), 2);
    }

    #[test]
    fn corpse_slug_goop_applies_frail_two_to_player() {
        use sts2_core::CreatureUid;
        let mut state = CombatState::default();
        corpse_slug_goop_effect(&mut state, CreatureUid::new(1).expect("nz"));
        assert_eq!(player_power(&state, PowerKind::Frail), 2);
    }

    #[test]
    fn phantasmal_gardener_enlarge_applies_strength_two_to_self() {
        use sts2_core::{CreatureUid, MonsterKind};
        let mut combat = combat_with_monster(MonsterKind::PhantasmalGardener, "PhantasmalGardener");
        phantasmal_gardener_enlarge_effect(&mut combat, CreatureUid::new(1).expect("nz"));
        assert_eq!(self_power(&combat, PowerKind::Strength), 2);
    }

    #[test]
    fn skulking_colony_inertia_applies_strength_two_to_self() {
        use sts2_core::{CreatureUid, MonsterKind};
        let mut combat = combat_with_monster(MonsterKind::SkulkingColony, "SkulkingColony");
        skulking_colony_inertia_effect(&mut combat, CreatureUid::new(1).expect("nz"));
        assert_eq!(self_power(&combat, PowerKind::Strength), 2);
    }

    /// `…wb8lk.11`: v0.107.1 SkulkingColony Zoom no longer grants Block
    /// (the `ZoomBlock` Defend rider was removed) and the colony now opens
    /// with two Zooms (ZOOM_MOVE → ZOOM_MOVE_2) before INERTIA. SMASH_MOVE
    /// was deleted.
    #[test]
    fn skulking_colony_v107_moveset_no_smash_double_zoom() {
        let ai = create_skulking_colony_ai();
        assert_eq!(ai.initial, "ZOOM_MOVE");
        assert!(
            !ai.states.contains_key("SMASH_MOVE"),
            "SMASH_MOVE removed in v0.107.1"
        );
        assert!(ai.states.contains_key("ZOOM_MOVE_2"), "second Zoom added");
        let follow = |id: &str| match ai.states.get(id) {
            Some(MonsterState::Move(m)) => m.follow_up,
            _ => None,
        };
        assert_eq!(follow("ZOOM_MOVE"), Some("ZOOM_MOVE_2"));
        assert_eq!(follow("ZOOM_MOVE_2"), Some("INERTIA_MOVE"));
        assert_eq!(follow("PIERCING_STABS_MOVE"), Some("ZOOM_MOVE"));
        // Zoom is a plain attack now — no secondary Defend intent.
        let Some(MonsterState::Move(zoom)) = ai.states.get("ZOOM_MOVE") else {
            panic!("ZOOM_MOVE missing");
        };
        assert!(
            !zoom
                .intents
                .iter()
                .any(|i| matches!(i, Intent::Defend { .. })),
            "Zoom no longer grants Block"
        );
    }

    #[test]
    fn lagavulin_matriarch_slash2_gains_twelve_block() {
        use sts2_core::{CreatureUid, MonsterKind};
        let owner = CreatureUid::new(1).expect("nz");
        let mut combat = combat_with_monster(MonsterKind::LagavulinMatriarch, "LagavulinMatriarch");
        let block_of = |c: &CombatState| {
            c.creatures
                .iter()
                .find(|cr| cr.id == owner.0)
                .map_or(0, |cr| cr.block)
        };
        assert_eq!(block_of(&combat), 0, "no block before SLASH2");
        lagavulin_matriarch_slash2_effect(&mut combat, owner);
        assert_eq!(block_of(&combat), 12, "SLASH2 grants 12 block to self");
    }

    #[test]
    fn calcified_cultist_incantation_applies_ritual_two_to_self() {
        use sts2_core::{CreatureUid, MonsterKind};
        let mut combat = combat_with_monster(MonsterKind::CalcifiedCultist, "CalcifiedCultist");
        calcified_cultist_incantation_effect(&mut combat, CreatureUid::new(1).expect("nz"));
        assert_eq!(self_power(&combat, PowerKind::Ritual), 2);
    }

    #[test]
    fn damp_cultist_incantation_applies_ritual_five_to_self() {
        use sts2_core::{CreatureUid, MonsterKind};
        let mut combat = combat_with_monster(MonsterKind::DampCultist, "DampCultist");
        damp_cultist_incantation_effect(&mut combat, CreatureUid::new(1).expect("nz"));
        assert_eq!(self_power(&combat, PowerKind::Ritual), 5);
    }

    #[test]
    fn fossil_stalker_tackle_applies_frail_one_to_player() {
        use sts2_core::CreatureUid;
        let mut state = CombatState::default();
        fossil_stalker_tackle_effect(&mut state, CreatureUid::new(1).expect("nz"));
        assert_eq!(player_power(&state, PowerKind::Frail), 1);
    }

    #[test]
    fn punch_construct_fast_punch_applies_frail_one_to_player() {
        // `…wb8lk.11`: v0.107.1 FastPunch applies Frail (was Weak).
        use sts2_core::CreatureUid;
        let mut state = CombatState::default();
        punch_construct_fast_punch_effect(&mut state, CreatureUid::new(1).expect("nz"));
        assert_eq!(player_power(&state, PowerKind::Frail), 1);
        assert_eq!(player_power(&state, PowerKind::Weak), 0);
    }

    // ── TwoTailedRat summoner (sts2-rs-dvude) ──────────────────────────

    #[test]
    fn two_tailed_rat_moveset_matches_csharp() {
        use sts2_core::monster_ai::MonsterState;
        let ai = create_two_tailed_rat_ai(TwoTailedRatSlot::First);
        let intent_of = |id: &str| match &ai.states[id] {
            MonsterState::Move(m) => m.intents.first().copied(),
            _ => None,
        };
        assert_eq!(intent_of("SCRATCH"), Some(Intent::Attack { damage: 8 }));
        assert_eq!(
            intent_of("DISEASE_BITE"),
            Some(Intent::Attack { damage: 6 })
        );
        assert_eq!(
            intent_of("SCREECH"),
            Some(Intent::Debuff {
                kind: PowerKind::Frail,
                amount: 1,
            })
        );
        assert_eq!(intent_of("CALL_FOR_BACKUP"), Some(Intent::Summon));
        // The fabricated stub's moves must be gone.
        assert!(!ai.states.contains_key("GNAW"));
        assert!(!ai.states.contains_key("TAIL_WHIP"));
    }

    #[test]
    fn two_tailed_rat_starts_with_summon_delay_two() {
        use sts2_core::monster_ai::MonsterAi;
        assert_eq!(
            MonsterAi::counter(&create_two_tailed_rat_ai(TwoTailedRatSlot::Other)),
            2
        );
    }

    /// Helper: a combat seeded with `n` alive TwoTailedRats, each with a
    /// full AI attached (so the teammate-telegraph guard can read them).
    ///
    /// Slots are stamped the way the encounter does it (GH #552). The real
    /// `TwoTailedRatsNormal` seeds its three rats into slots 2/3/4 of five,
    /// leaving 1 and 0 for summons; an `n`-rat helper fills the TOP `n` slots
    /// so the free ones are always the low indices, which is what
    /// `CallForBackup`'s `LastOrDefault` rule consumes. Without the stamp the
    /// summon sees an all-free board and the slot cap never engages.
    fn combat_with_n_rats(n: usize) -> (CombatState, Vec<sts2_core::CreatureUid>) {
        let mut state = CombatState::default();
        let mut uids = Vec::new();
        for _ in 0..n {
            let uid = state.spawn_enemy(sts2_core::MonsterKind::TwoTailedRat);
            state.set_creature_ai(uid, create_two_tailed_rat_ai(TwoTailedRatSlot::First));
            uids.push(uid);
        }
        // Over-full boards (used to exercise the backup-COUNT gate, which
        // binds before the slot gate) have no valid slot assignment — the
        // encounter only has five. Leave those unstamped; the count gate is
        // what those tests read.
        if n <= usize::from(TWO_TAILED_RAT_SLOTS) {
            let slots: Vec<u8> = (0..n)
                .map(|i| TWO_TAILED_RAT_SLOTS - u8::try_from(n - i).expect("n <= 5"))
                .collect();
            state.assign_encounter_slots(&slots);
        }
        (state, uids)
    }

    #[test]
    fn two_tailed_rat_cannot_summon_while_timer_positive() {
        let (state, uids) = combat_with_n_rats(3);
        assert!(!two_tailed_rat_can_summon(&state, uids[0], 2));
        assert!(!two_tailed_rat_can_summon(&state, uids[0], 1));
        // Timer elapsed, 3 alive of 5 slots, 0 prior backups → eligible.
        assert!(two_tailed_rat_can_summon(&state, uids[0], 0));
    }

    #[test]
    fn two_tailed_rat_cannot_summon_when_slots_full() {
        let (state, uids) = combat_with_n_rats(5);
        assert!(
            !two_tailed_rat_can_summon(&state, uids[0], 0),
            "5 alive == 5 slots, no free slot"
        );
    }

    #[test]
    fn two_tailed_rat_cannot_summon_at_backup_limit() {
        let (mut state, uids) = combat_with_n_rats(6);
        // Kill three so the slot gate is open but the count gate binds.
        for &uid in &uids[3..6] {
            if let Some(c) = state.creatures.iter_mut().find(|c| c.id == uid.0) {
                c.current_hp = 0;
            }
        }
        assert_eq!(two_tailed_rat_alive_enemies(&state), 3, "3 alive of 6");
        assert!(
            !two_tailed_rat_can_summon(&state, uids[0], 0),
            "6 rats == 3 backups spent == limit"
        );
    }

    /// CALL_FOR_BACKUP spawns another TwoTailedRat (with its own AI) when
    /// a slot is free, and is a no-op when all 5 slots are filled.
    #[test]
    fn two_tailed_rat_call_for_backup_spawns_rat() {
        let (mut state, uids) = combat_with_n_rats(3);
        two_tailed_rat_call_for_backup_effect(&mut state, uids[0]);
        let rat_count = state
            .creatures
            .iter()
            .filter(|c| c.species == Some(sts2_core::MonsterKind::TwoTailedRat))
            .count();
        assert_eq!(rat_count, 4, "summon adds a fourth rat");
        // GH #552: the newcomer takes the LAST FREE slot (1, with the seeds in
        // 2/3/4) and therefore lands at the FRONT of the turn order, not the
        // back. Asserting the position is the point — appending gave the same
        // rat count while handing the wrong monster each `monster_ai` draw.
        let newest = state.enemy_uids[0];
        assert!(
            !uids.contains(&newest),
            "the summon sorts ahead of all three seeded rats"
        );
        assert_eq!(state.enemy_slot(newest), Some(1), "last free slot of 0..=4");
        let ai_counter = state
            .creatures
            .iter()
            .find(|c| c.id == newest.0)
            .and_then(|c| c.ai.as_ref().map(sts2_core::monster_ai::MonsterAi::counter));
        assert_eq!(ai_counter, Some(2), "summoned rat starts with delay 2");

        // Fill to 5, then a further call is a no-op (slot cap).
        let (mut full, uids_full) = combat_with_n_rats(5);
        two_tailed_rat_call_for_backup_effect(&mut full, uids_full[0]);
        assert_eq!(
            full.creatures
                .iter()
                .filter(|c| c.species == Some(sts2_core::MonsterKind::TwoTailedRat))
                .count(),
            5,
            "no summon when slots are full"
        );
    }

    #[test]
    fn two_tailed_rat_backup_attacks_at_deadly_damage_847() {
        use crate::monster_dispatch::MonsterSpawnArgs;
        use crate::monsters::test_util::{
            ai_move_intent, assert_ai_is_dispatcher_build, creature_ai, SPAWN_ASC_MATRIX,
        };
        for (version, asc) in SPAWN_ASC_MATRIX {
            let (mut state, uids) = combat_with_n_rats(3);
            state.ascension = asc;
            state.game_version = version;
            two_tailed_rat_call_for_backup_effect(&mut state, uids[0]);
            assert_eq!(state.enemy_uids.len(), 4, "A{asc} {version:?}: one summon");
            let newest = state.enemy_uids[0];
            assert!(!uids.contains(&newest), "the summon sorts first");
            let (scratch, bite) = if asc >= 9 { (9, 7) } else { (8, 6) };
            assert_eq!(
                ai_move_intent(&state, newest, "SCRATCH"),
                Intent::Attack { damage: scratch },
                "A{asc} {version:?}: SCRATCH"
            );
            assert_eq!(
                ai_move_intent(&state, newest, "DISEASE_BITE"),
                Intent::Attack { damage: bite },
                "A{asc} {version:?}: DISEASE_BITE"
            );
            assert_ai_is_dispatcher_build(
                &state,
                newest,
                sts2_core::MonsterKind::TwoTailedRat,
                MonsterSpawnArgs::TwoTailedRat {
                    slot: TwoTailedRatSlot::Other,
                },
            );
            let ai = creature_ai(&state, newest);
            assert_eq!(ai.initial, "RAND", "summons open on the random branch");
            assert_eq!(ai.counter(), 2, "fresh TurnsUntilSummonable");
        }
    }

    #[test]
    fn living_fog_gas_bomb_explodes_at_deadly_damage_847() {
        use crate::monster_dispatch::MonsterSpawnArgs;
        use crate::monsters::test_util::{
            ai_move_intent, assert_ai_is_dispatcher_build, enemies_of_kind, SPAWN_ASC_MATRIX,
        };
        for (version, asc) in SPAWN_ASC_MATRIX {
            let mut state = CombatState {
                ascension: asc,
                game_version: version,
                ..CombatState::default()
            };
            let fog = state.spawn_enemy(MonsterKind::LivingFog);
            living_fog_bloat_effect(&mut state, fog);
            let bombs = enemies_of_kind(&state, MonsterKind::GasBomb);
            assert_eq!(bombs.len(), 1, "A{asc} {version:?}: one bomb");
            let dmg = if asc >= 9 { 9 } else { 8 };
            assert_eq!(
                ai_move_intent(&state, bombs[0], "EXPLODE"),
                Intent::DeathBlow { damage: dmg },
                "A{asc} {version:?}: EXPLODE"
            );
            assert_ai_is_dispatcher_build(
                &state,
                bombs[0],
                MonsterKind::GasBomb,
                MonsterSpawnArgs::None,
            );
        }
    }

    #[test]
    fn surprise_sneaky_gremlin_tackles_at_deadly_damage_847() {
        use crate::monster_dispatch::MonsterSpawnArgs;
        use crate::monsters::test_util::{
            ai_move_intent, assert_ai_is_dispatcher_build, enemies_of_kind, SPAWN_ASC_MATRIX,
        };
        use sts2_core::hooks::{CreatureRef, ValueProps};
        for (version, asc) in SPAWN_ASC_MATRIX {
            let (mut state, owner) = gremlin_merc_combat(30);
            state.ascension = asc;
            state.game_version = version;
            let _ = sts2_core::damage::apply_damage_with_final(
                &mut state,
                CreatureRef::Player,
                owner,
                999,
                ValueProps::MOVE,
            );
            let sneaky = enemies_of_kind(&state, MonsterKind::SneakyGremlin);
            let fat = enemies_of_kind(&state, MonsterKind::FatGremlin);
            assert_eq!(sneaky.len(), 1, "A{asc} {version:?}: one sneaky");
            assert_eq!(fat.len(), 1, "A{asc} {version:?}: one fat");
            let tackle = if asc >= 9 { 10 } else { 9 };
            assert_eq!(
                ai_move_intent(&state, sneaky[0], "TACKLE"),
                Intent::Attack { damage: tackle },
                "A{asc} {version:?}: TACKLE"
            );
            for (uid, kind) in [
                (sneaky[0], MonsterKind::SneakyGremlin),
                (fat[0], MonsterKind::FatGremlin),
            ] {
                assert_ai_is_dispatcher_build(&state, uid, kind, MonsterSpawnArgs::None);
                let c = state.creatures.iter().find(|c| c.id == uid.0).unwrap();
                assert_eq!(c.intent, Some(Intent::Stun), "{kind:?} telegraphs SPAWNED");
            }
        }
    }

    /// SCREECH applies Frail 1 to the player and decrements the summon
    /// timer; SCRATCH decrements the timer without touching the player.
    #[test]
    fn two_tailed_rat_screech_applies_frail_and_ticks_timer() {
        let (mut state, uids) = combat_with_n_rats(1);
        let counter_before = state
            .creatures
            .iter()
            .find(|c| c.id == uids[0].0)
            .and_then(|c| c.ai.as_ref().map(sts2_core::monster_ai::MonsterAi::counter));
        assert_eq!(counter_before, Some(2));

        two_tailed_rat_screech_effect(&mut state, uids[0]);
        assert_eq!(player_power(&state, PowerKind::Frail), 1);
        let counter_after = state
            .creatures
            .iter()
            .find(|c| c.id == uids[0].0)
            .and_then(|c| c.ai.as_ref().map(sts2_core::monster_ai::MonsterAi::counter));
        assert_eq!(counter_after, Some(1), "screech ticks the summon timer");

        two_tailed_rat_scratch_effect(&mut state, uids[0]);
        let counter_scratch = state
            .creatures
            .iter()
            .find(|c| c.id == uids[0].0)
            .and_then(|c| c.ai.as_ref().map(sts2_core::monster_ai::MonsterAi::counter));
        assert_eq!(counter_scratch, Some(0), "scratch ticks too");
        // No further Frail from scratch.
        assert_eq!(player_power(&state, PowerKind::Frail), 1);
    }

    #[test]
    fn two_tailed_rat_disease_bite_ticks_summon_timer() {
        let (mut state, uids) = combat_with_n_rats(1);
        // Fresh rat starts at summon delay 2; one DISEASE_BITE drops it to 1.
        two_tailed_rat_disease_bite_effect(&mut state, uids[0]);
        let counter = state
            .creatures
            .iter()
            .find(|c| c.id == uids[0].0)
            .and_then(|c| c.ai.as_ref().map(sts2_core::monster_ai::MonsterAi::counter));
        assert_eq!(counter, Some(1), "DISEASE_BITE ticks the summon timer");
    }

    #[test]
    fn two_tailed_rat_live_teammate_in_call_for_backup_blocks_summon() {
        let (mut state, uids) = combat_with_n_rats(2);
        // Owner is eligible on its own (timer 0, 2/5 slots, 0 prior backups)
        // — confirming the teammate is not yet counted as summoning.
        assert!(two_tailed_rat_can_summon(&state, uids[0], 0));
        // Put the *teammate* into CALL_FOR_BACKUP with positive HP.
        if let Some(c) = state.creatures.iter_mut().find(|c| c.id == uids[1].0) {
            c.current_hp = 5;
            assert!(c
                .ai
                .as_mut()
                .expect("teammate ai")
                .force_current_state_by_name("CALL_FOR_BACKUP"));
        }
        assert!(
            !two_tailed_rat_can_summon(&state, uids[0], 0),
            "a live teammate already summoning blocks this rat",
        );
    }

    /// Kills the `c.current_hp > 0` → `>=` arm of the teammate guard: a
    /// DEAD teammate (hp 0) sitting in `CALL_FOR_BACKUP` must NOT count as
    /// summoning, so this rat stays eligible.
    #[test]
    fn two_tailed_rat_dead_teammate_in_call_for_backup_does_not_block_summon() {
        let (mut state, uids) = combat_with_n_rats(2);
        if let Some(c) = state.creatures.iter_mut().find(|c| c.id == uids[1].0) {
            c.current_hp = 0;
            assert!(c
                .ai
                .as_mut()
                .expect("teammate ai")
                .force_current_state_by_name("CALL_FOR_BACKUP"));
        }
        assert!(
            two_tailed_rat_can_summon(&state, uids[0], 0),
            "a dead (hp 0) teammate does not block summoning",
        );
    }

    #[test]
    fn terror_eel_thrash_buffs_self_vigor() {
        let (mut state, owner) = combat_with_one_enemy();
        terror_eel_thrash_effect(&mut state, owner);
        assert_eq!(
            creature_power_amount(&state, owner, PowerKind::Vigor),
            6,
            "THRASH grants the eel 6 Vigor",
        );
    }

    #[test]
    fn terror_eel_terror_applies_vulnerable_to_player() {
        let (mut state, owner) = combat_with_one_enemy();
        terror_eel_terror_effect(&mut state, owner);
        assert_eq!(
            player_power_amount(&state, PowerKind::Vulnerable),
            99,
            "TERROR applies 99 Vulnerable to the player",
        );
    }

    #[test]
    fn soul_fysh_gaze_adds_one_beckon_to_discard() {
        use sts2_core::cards::CardId;
        let (mut state, owner) = combat_with_one_enemy();
        soul_fysh_gaze_effect(&mut state, owner);
        let beckons = state
            .cards
            .iter()
            .filter(|c| c.card_id == CardId::Beckon)
            .count();
        assert_eq!(beckons, 1, "GAZE spawns one Beckon status card");
        assert_eq!(state.player.discard.len(), 1, "the Beckon goes to Discard");
        assert!(state.player.draw.is_empty(), "GAZE adds nothing to Draw");
    }

    /// Kills `waterfall_giant_explode_damage` `&&`→`||` (line 1636): a
    /// non-SteamEruption power on the giant must NOT be read as explode
    /// damage. With `||` the reader would wrongly return the Strength
    /// amount; correct `&&` requires both id AND kind to match.
    #[test]
    fn waterfall_giant_explode_damage_ignores_non_steam_powers() {
        let (mut state, owner) = combat_with_one_enemy();
        // Strength on the giant, but NO SteamEruption.
        sts2_core::card_effects::apply_power_to_creature(&mut state, owner, PowerKind::Strength, 5);
        assert_eq!(
            waterfall_giant_explode_damage(&state, owner),
            0,
            "a non-Steam power must not be read as explode damage",
        );
    }

    /// Kills the power-stripping mutations in
    /// `waterfall_giant_about_to_blow_effect` (lines 1676/1681/1683): the
    /// move must remove ONLY SteamEruption from the owner and the arena,
    /// leaving co-resident non-Steam powers (here Strength) intact.
    #[test]
    fn waterfall_giant_about_to_blow_strips_only_steam_eruption() {
        let owner = CreatureUid::new(1).expect("nz");
        let mut state = CombatState::default();
        state.creatures.push(Creature {
            id: owner.0,
            current_hp: 240,
            max_hp: 240,
            block: 0,
            powers: smallvec::SmallVec::new(),
            species: Some(MonsterKind::WaterfallGiant),
            intent: None,
            intent_history: IntentHistory::default(),
            monster_id: MonsterId("WaterfallGiant"),
            ai: Some(create_waterfall_giant_ai()),
        });
        state.enemy_uids.push(owner);

        waterfall_giant_pressurize_effect(&mut state, owner);
        sts2_core::card_effects::apply_power_to_creature(&mut state, owner, PowerKind::Strength, 5);
        assert_eq!(waterfall_giant_explode_damage(&state, owner), 15);
        assert_eq!(creature_power_amount(&state, owner, PowerKind::Strength), 5);

        waterfall_giant_about_to_blow_effect(&mut state, owner);

        // SteamEruption gone from both owner.powers and the arena …
        assert_eq!(
            waterfall_giant_explode_damage(&state, owner),
            0,
            "SteamEruption removed from owner + arena",
        );
        // … but Strength is untouched (kills the `||`, inverted-retain, and
        // `==`-arena-retain mutants, all of which would drop Strength too).
        assert_eq!(
            creature_power_amount(&state, owner, PowerKind::Strength),
            5,
            "ABOUT_TO_BLOW must not strip non-Steam powers",
        );
    }

    /// Spawn a bare enemy creature with `ai` installed and its opening
    /// telegraph snapshotted, at the given uid. Shared scaffolding for the
    /// Shriek / Asleep / Ravenous reaction tests below (mirrors the
    /// ThievingHopper Flutter test's discipline: no player creature is
    /// initialized, so enemy uid 1 can't collide with the player mirror).
    fn spawn_enemy_with_ai(
        state: &mut CombatState,
        raw_uid: u32,
        kind: MonsterKind,
        monster_id: &'static str,
        hp: i32,
        ai: Option<MonsterAi>,
    ) -> CreatureUid {
        let uid = CreatureUid::new(raw_uid).expect("nonzero");
        state.creatures.push(Creature {
            id: uid.0,
            current_hp: hp,
            max_hp: hp,
            block: 0,
            powers: smallvec::SmallVec::new(),
            species: Some(kind),
            intent: None,
            intent_history: IntentHistory::default(),
            monster_id: MonsterId(monster_id),
            ai: None,
        });
        state.enemy_uids.push(uid);
        if let Some(mut ai) = ai {
            ai.set_owner(uid);
            let intent = ai.current_move().intents.first().copied();
            if let Some(c) = state.creatures.iter_mut().find(|c| c.id == uid.0) {
                c.ai = Some(ai);
                c.intent = intent;
            }
        }
        uid
    }

    fn current_state(state: &CombatState, uid: CreatureUid) -> Option<&'static str> {
        state
            .creatures
            .iter()
            .find(|c| c.id == uid.0)
            .and_then(|c| c.ai.as_ref())
            .map(sts2_core::MonsterAi::current_state_id)
    }

    fn creature_intent(state: &CombatState, uid: CreatureUid) -> Option<Intent> {
        state
            .creatures
            .iter()
            .find(|c| c.id == uid.0)
            .and_then(|c| c.intent)
    }

    #[test]
    fn terror_eel_shriek_stuns_at_hp_threshold() {
        use sts2_core::damage::apply_damage;
        use sts2_core::hooks::{CreatureRef, ValueProps};

        let mut state = CombatState::default();
        state.player.current_hp = 70;
        state.player.max_hp = 70;
        let uid = spawn_enemy_with_ai(
            &mut state,
            1,
            MonsterKind::TerrorEel,
            "TerrorEel",
            140,
            Some(create_terror_eel_ai()),
        );
        sts2_core::card_effects::apply_power_to_creature(&mut state, uid, PowerKind::Shriek, 70);

        // 140 → 100: above the threshold — no stun, Shriek intact.
        apply_damage(
            &mut state,
            CreatureRef::Player,
            uid,
            40,
            ValueProps::MOVE,
            None,
        );
        assert_eq!(creature_power_amount(&state, uid, PowerKind::Shriek), 70);
        assert_eq!(current_state(&state, uid), Some("CRASH_MOVE"));

        // 100 → 60 ≤ 70: Shriek removed, eel stunned into STUN_MOVE.
        apply_damage(
            &mut state,
            CreatureRef::Player,
            uid,
            40,
            ValueProps::MOVE,
            None,
        );
        assert_eq!(
            creature_power_amount(&state, uid, PowerKind::Shriek),
            0,
            "Shriek is removed when the threshold trips",
        );
        assert_eq!(current_state(&state, uid), Some("STUN_MOVE"));
        assert_eq!(
            creature_intent(&state, uid),
            Some(Intent::Stun),
            "the stale attack telegraph is re-pointed at the stun",
        );
        // Post-stun resume: STUN_MOVE's machine follow-up is TERROR_MOVE.
        {
            let c = state.creatures.iter_mut().find(|c| c.id == uid.0).unwrap();
            let ai = c.ai.as_mut().unwrap();
            ai.on_move_performed();
            assert_eq!(ai.roll_move_seeded(0).id, "TERROR_MOVE");
        }
    }

    #[test]
    fn lagavulin_matriarch_wakes_stunned_on_unblocked_damage() {
        use sts2_core::damage::apply_damage;
        use sts2_core::hooks::{CreatureRef, ValueProps};

        let mut state = CombatState::default();
        state.player.current_hp = 70;
        state.player.max_hp = 70;
        let uid = spawn_enemy_with_ai(
            &mut state,
            1,
            MonsterKind::LagavulinMatriarch,
            "LagavulinMatriarch",
            220,
            Some(create_lagavulin_matriarch_ai()),
        );
        sts2_core::card_effects::apply_power_to_creature(&mut state, uid, PowerKind::Plating, 12);
        sts2_core::card_effects::apply_power_to_creature(&mut state, uid, PowerKind::Asleep, 3);

        // Fully blocked hit: UnblockedDamage == 0 — still asleep.
        if let Some(c) = state.creatures.iter_mut().find(|c| c.id == uid.0) {
            c.block = 20;
        }
        apply_damage(
            &mut state,
            CreatureRef::Player,
            uid,
            5,
            ValueProps::MOVE,
            None,
        );
        assert_eq!(
            creature_power_amount(&state, uid, PowerKind::Asleep),
            3,
            "a Plating-blocked hit must not wake the boss",
        );
        assert_eq!(current_state(&state, uid), Some("SLEEP"));

        // Unblocked hit: wake — Asleep AND Plating stripped, stun telegraphed.
        apply_damage(
            &mut state,
            CreatureRef::Player,
            uid,
            20,
            ValueProps::MOVE,
            None,
        );
        assert_eq!(creature_power_amount(&state, uid, PowerKind::Asleep), 0);
        assert_eq!(
            creature_power_amount(&state, uid, PowerKind::Plating),
            0,
            "Plating is removed immediately on the damage wake (AsleepPower.cs:25-28)",
        );
        assert_eq!(current_state(&state, uid), Some("WAKE_UP_MOVE"));
        assert_eq!(creature_intent(&state, uid), Some(Intent::Stun));
        // Post-stun resume: WAKE_UP_MOVE's follow-up is SLASH.
        {
            let c = state.creatures.iter_mut().find(|c| c.id == uid.0).unwrap();
            let ai = c.ai.as_mut().unwrap();
            ai.on_move_performed();
            assert_eq!(ai.roll_move_seeded(0).id, "SLASH");
        }
    }

    #[test]
    fn corpse_slug_ravenous_ally_death_stuns_and_strengthens() {
        use sts2_core::damage::apply_damage;
        use sts2_core::hooks::{CreatureRef, ValueProps};

        let mut state = CombatState::default();
        state.player.current_hp = 70;
        state.player.max_hp = 70;
        // starter_idx 1 → the slug telegraphs GLOMP (the interrupted move).
        let slug = spawn_enemy_with_ai(
            &mut state,
            1,
            MonsterKind::CorpseSlug,
            "CorpseSlug",
            40,
            Some(create_corpse_slug_ai(1)),
        );
        let ally = spawn_enemy_with_ai(
            &mut state,
            2,
            MonsterKind::SludgeSpinner,
            "SludgeSpinner",
            5,
            None,
        );
        sts2_core::card_effects::apply_power_to_creature(&mut state, slug, PowerKind::Ravenous, 4);
        assert_eq!(current_state(&state, slug), Some("GLOMP"));

        // Kill the ally: the slug devours it.
        apply_damage(
            &mut state,
            CreatureRef::Player,
            ally,
            10,
            ValueProps::MOVE,
            None,
        );
        assert_eq!(
            creature_power_amount(&state, slug, PowerKind::Strength),
            4,
            "the devour grants Strength = the Ravenous amount",
        );
        assert_eq!(
            creature_power_amount(&state, slug, PowerKind::Ravenous),
            4,
            "Ravenous is NOT consumed by the devour",
        );
        assert_eq!(current_state(&state, slug), Some("STUNNED"));
        assert_eq!(creature_intent(&state, slug), Some(Intent::Stun));
        // Post-stun resume: the INTERRUPTED telegraph (GLOMP), not the
        // static follow-up.
        {
            let c = state.creatures.iter_mut().find(|c| c.id == slug.0).unwrap();
            let ai = c.ai.as_mut().unwrap();
            assert_eq!(ai.forced_next_state(), Some("GLOMP"));
            ai.on_move_performed();
            assert_eq!(ai.roll_move_seeded(0).id, "GLOMP");
        }
    }

    #[test]
    fn hardened_shell_caps_per_turn_hp_loss_and_resets_each_side_turn() {
        use sts2_core::damage::apply_damage;
        use sts2_core::hooks::{CreatureRef, TurnSideCtx, ValueProps};

        let mut state = CombatState::default();
        state.player.current_hp = 70;
        state.player.max_hp = 70;
        let uid = spawn_enemy_with_ai(
            &mut state,
            1,
            MonsterKind::SkulkingColony,
            "SkulkingColony",
            75,
            None,
        );
        sts2_core::card_effects::apply_power_to_creature(
            &mut state,
            uid,
            PowerKind::HardenedShell,
            20,
        );

        // Hit 1 (12): under the 20 budget — full damage.
        let loss = apply_damage(
            &mut state,
            CreatureRef::Player,
            uid,
            12,
            ValueProps::MOVE,
            None,
        );
        assert_eq!(loss, 12, "first hit passes untouched (12 < 20 budget)");
        apply_power_to_player_via_legacy_surface(&mut state, PowerKind::Envenom, 2);
        // Hit 2 (15): only 20-12=8 of the budget remains.
        let loss = apply_damage(
            &mut state,
            CreatureRef::Player,
            uid,
            15,
            ValueProps::MOVE,
            None,
        );
        assert_eq!(loss, 8, "second hit is capped at the remaining budget");
        assert_eq!(creature_power_amount(&state, uid, PowerKind::Poison), 2);
        // Hit 3: budget exhausted — 0.
        let loss = apply_damage(
            &mut state,
            CreatureRef::Player,
            uid,
            9,
            ValueProps::MOVE,
            None,
        );
        assert_eq!(loss, 0, "the shell absorbs everything past its budget");
        assert_eq!(
            creature_power_amount(&state, uid, PowerKind::Poison),
            2,
            "Envenom adds no Poison when the shell prevents all HP loss",
        );
        assert_eq!(
            state
                .creatures
                .iter()
                .find(|c| c.id == uid.0)
                .map(|c| c.current_hp),
            Some(75 - 20),
            "exactly Amount HP lost this turn in total",
        );

        sts2_core::hooks::dispatch_before_side_turn_start(&mut state, &TurnSideCtx::default());
        let loss = apply_damage(
            &mut state,
            CreatureRef::Player,
            uid,
            10,
            ValueProps::MOVE,
            None,
        );
        assert_eq!(loss, 10, "the absorption budget refreshes each side turn");
    }


    const BOTH_BUILDS: [sts2_core::GameVersion; 2] = [
        sts2_core::GameVersion::V0_107_1,
        sts2_core::GameVersion::V0_111_0,
    ];

    /// A combat with a real player creature (so Thorns has an owner) and the
    /// given `(kind, ai, hp)` enemies in slot order, each telegraphing its
    /// current move, the way `start_combat` leaves them.
    fn stun_fixture(
        version: sts2_core::GameVersion,
        enemies: Vec<(MonsterKind, MonsterAi, i32)>,
    ) -> (CombatState, CreatureUid, Vec<CreatureUid>) {
        let mut state = CombatState {
            game_version: version,
            ..CombatState::default()
        };
        state.player.current_hp = 200;
        state.player.max_hp = 200;
        let player = state.init_player_creature();
        let mut uids = Vec::new();
        for (kind, mut ai, hp) in enemies {
            let uid = state.spawn_enemy(kind);
            ai.set_owner(uid);
            let intent = ai.current_move().intents.first().copied();
            state.set_creature_ai(uid, ai);
            let c = state.creatures.iter_mut().find(|c| c.id == uid.0).unwrap();
            c.current_hp = hp;
            c.max_hp = hp;
            c.block = 0;
            c.intent = intent;
            uids.push(uid);
        }
        state.round = 1;
        (state, player, uids)
    }

    fn hp(state: &CombatState, uid: CreatureUid) -> i32 {
        state
            .creatures
            .iter()
            .find(|c| c.id == uid.0)
            .unwrap()
            .current_hp
    }

    fn ensure_power(state: &mut CombatState, uid: CreatureUid, kind: PowerKind, amount: i32) {
        let have = creature_power_amount(state, uid, kind);
        if have != amount {
            sts2_core::card_effects::apply_power_to_creature(state, uid, kind, amount - have);
        }
    }

    fn run_enemy_turn(state: &mut CombatState) {
        state.phase = sts2_core::CombatPhase::EnemyTurnExec;
        let _ = sts2_core::combat_loop::enemy_turn_exec(state);
        let _ = sts2_core::combat_loop::enemy_turn_end(state);
    }

    fn kill(state: &mut CombatState, uid: CreatureUid) {
        use sts2_core::damage::apply_damage;
        use sts2_core::hooks::{CreatureRef, ValueProps};
        let amount = hp(state, uid) + 10;
        apply_damage(
            state,
            CreatureRef::Player,
            uid,
            amount,
            ValueProps::UNPOWERED,
            None,
        );
    }

    /// Root cause 1 (must-perform-once) + the end-of-enemy-turn case: an ally
    /// dying AFTER the slug has acted (Demise at AfterSideTurnEnd; here a
    /// direct kill between the walk and the turn end) leaves STUNNED in place
    /// through the boundary roll. Rust used to build STUNNED with
    /// `must_perform_once: false`, so the roll went straight to the resume move
    /// and the stun was never served.
    #[test]
    fn corpse_slug_stun_from_end_of_enemy_turn_devour_survives_the_roll() {
        for version in BOTH_BUILDS {
            // starter 1 → GLOMP; the ally is a second slug starting on GOOP.
            let (mut state, player, uids) = stun_fixture(
                version,
                vec![
                    (MonsterKind::CorpseSlug, create_corpse_slug_ai(1), 40),
                    (MonsterKind::CorpseSlug, create_corpse_slug_ai(2), 40),
                ],
            );
            let (slug, ally) = (uids[0], uids[1]);
            ensure_power(&mut state, slug, PowerKind::Ravenous, 4);
            ensure_power(&mut state, ally, PowerKind::Ravenous, 0);
            state.phase = sts2_core::CombatPhase::EnemyTurnExec;
            let _ = sts2_core::combat_loop::enemy_turn_exec(&mut state);
            // The slug performed GLOMP this turn; now the ally dies.
            kill(&mut state, ally);
            assert_eq!(current_state(&state, slug), Some("STUNNED"), "{version:?}");
            let _ = sts2_core::combat_loop::enemy_turn_end(&mut state);
            assert_eq!(
                current_state(&state, slug),
                Some("STUNNED"),
                "{version:?}: an unserved stun must survive the boundary roll",
            );
            assert_eq!(creature_intent(&state, slug), Some(Intent::Stun));
            let before = hp(&state, player);
            run_enemy_turn(&mut state);
            assert_eq!(
                hp(&state, player),
                before,
                "{version:?}: a stunned slug deals nothing"
            );
            assert_eq!(current_state(&state, slug), Some("GLOMP"), "{version:?}");
        }
    }

    #[test]
    fn corpse_slug_second_devour_while_stunned_does_not_restun() {
        for version in BOTH_BUILDS {
            let (mut state, _player, uids) = stun_fixture(
                version,
                vec![
                    (MonsterKind::CorpseSlug, create_corpse_slug_ai(1), 40),
                    (MonsterKind::CorpseSlug, create_corpse_slug_ai(0), 40),
                    (MonsterKind::CorpseSlug, create_corpse_slug_ai(2), 40),
                ],
            );
            let slug = uids[0];
            ensure_power(&mut state, slug, PowerKind::Ravenous, 4);
            // Strip the allies' Ravenous so only `slug` devours.
            for &a in &uids[1..] {
                ensure_power(&mut state, a, PowerKind::Ravenous, 0);
            }
            // A real first enemy turn, so the opening move counts as performed.
            run_enemy_turn(&mut state);
            let telegraphed = current_state(&state, slug).unwrap();
            kill(&mut state, uids[1]);
            kill(&mut state, uids[2]);
            assert_eq!(creature_power_amount(&state, slug, PowerKind::Strength), 8);
            let ai = state
                .creatures
                .iter()
                .find(|c| c.id == slug.0)
                .and_then(|c| c.ai.as_ref())
                .unwrap();
            assert_eq!(ai.current_state_id(), "STUNNED", "{version:?}");
            assert_eq!(
                ai.forced_next_state(),
                Some(telegraphed),
                "{version:?}: the resume is still the interrupted telegraph",
            );
            // Serve the stun; the slug resumes, it is not stunned again.
            run_enemy_turn(&mut state);
            assert_eq!(
                current_state(&state, slug),
                Some(telegraphed),
                "{version:?}"
            );
        }
    }

    /// Root cause 3 (mark the move that RAN): Shriek tripping on Thorns damage
    /// in the middle of the eel's own Thrash installs a fresh, unperformed
    /// stun. Marking the CURRENT state performed after the walk flagged that
    /// stun as served, and the boundary roll skipped it.
    #[test]
    fn terror_eel_shriek_during_own_thrash_keeps_the_stun() {
        for version in BOTH_BUILDS {
            let mut ai = create_terror_eel_ai();
            ai.force_current_state("ThrashMove");
            let (mut state, player, uids) =
                stun_fixture(version, vec![(MonsterKind::TerrorEel, ai, 76)]);
            let eel = uids[0];
            ensure_power(&mut state, eel, PowerKind::Shriek, 70);
            ensure_power(&mut state, player, PowerKind::Thorns, 3);
            run_enemy_turn(&mut state);
            // 76 → 73 → 70 ≤ 70: Shriek trips on the second Thorns reflect.
            assert_eq!(creature_power_amount(&state, eel, PowerKind::Shriek), 0);
            assert_eq!(
                current_state(&state, eel),
                Some("STUN_MOVE"),
                "{version:?}: the mid-move stun must not be rolled away",
            );
            assert_eq!(creature_intent(&state, eel), Some(Intent::Stun));
            // Served next turn, then TERROR_MOVE.
            run_enemy_turn(&mut state);
            assert_eq!(
                current_state(&state, eel),
                Some("TERROR_MOVE"),
                "{version:?}"
            );
        }
    }

    #[test]
    fn corpse_slug_stunned_earlier_in_the_walk_performs_the_stun() {
        for version in BOTH_BUILDS {
            let (mut state, player, uids) = stun_fixture(
                version,
                vec![
                    // The ally attacks first (WHIP_SLAP 3x2) and dies to Thorns.
                    (MonsterKind::CorpseSlug, create_corpse_slug_ai(0), 3),
                    // The devourer telegraphs GLOMP (8).
                    (MonsterKind::CorpseSlug, create_corpse_slug_ai(1), 40),
                ],
            );
            let (ally, slug) = (uids[0], uids[1]);
            ensure_power(&mut state, slug, PowerKind::Ravenous, 4);
            ensure_power(&mut state, ally, PowerKind::Ravenous, 0);
            ensure_power(&mut state, player, PowerKind::Thorns, 5);
            let before = hp(&state, player);
            run_enemy_turn(&mut state);
            assert!(
                hp(&state, ally) <= 0,
                "the ally dies to Thorns on its first hit"
            );
            assert_eq!(
                hp(&state, player),
                before - 3,
                "{version:?}: only the ally's first hit lands; the stunned slug does not GLOMP",
            );
            // The stun was served this very turn, so the boundary roll resumes.
            assert_eq!(current_state(&state, slug), Some("GLOMP"), "{version:?}");
            assert_eq!(
                creature_intent(&state, slug),
                Some(Intent::Attack { damage: 8 })
            );
        }
    }
}
