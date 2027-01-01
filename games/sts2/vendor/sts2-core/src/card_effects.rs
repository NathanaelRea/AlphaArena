//! Card-play effect primitives + the `EffectResult` ADT consumed by the
//! `PlayCard` dispatch registry (bead `sts2-rs-ov4` / P6-1).
//!
//! Ports the player-side primitives Python keeps inline inside the
//! `sts2-rl-agent@01c094d:sts2_env/cards/*` factory bodies — `apply_power`,
//! `gain_block`, `deal_damage`. The dispatch registry lives in
//! `sts2-content::cards::dispatch`; the actual game-state mutation lives
//! here so that downstream beads can call these primitives directly
//! without a registry round-trip.

use std::collections::BTreeMap;
use std::num::NonZeroU32;
use std::sync::{OnceLock, RwLock};

use crate::cards::{Card, CardId, KeywordOverride, VarKey};
use crate::damage;
use crate::hooks::{self, BlockCtx, BlockGainedCtx, CreatureRef, ValueProps};
use crate::relic_effects::channels::{
    dispatch_if_live, fold_if_live, relic_channel_live, relic_guarded_channel_live, GuardedChannel,
    PlannedChannel,
};
use crate::{CardUid, CombatState, CreatureUid, Power, PowerKind, PowerUid};

// ---------------------------------------------------------------------------
// EffectResult
// ---------------------------------------------------------------------------

/// Outcome of a single dispatched `PlayCard` effect.
///
/// The registry handler returns one of these; `combat_loop::play_card`
/// merges the result into its terminal-or-advanced answer. `NotImplemented`
/// is the explicit "this `CardId` has no registered handler" sentinel — the
/// fallback path falls through to the same energy/hand/discard plumbing as
/// a no-op effect, matching Python's behaviour for unimplemented cards.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EffectResult {
    /// Effect ran successfully (or was a deliberate no-op like `AscendersBane`).
    Resolved,
    /// No registered handler for this `CardId`. Caller treats this the same as
    /// `Resolved` for the purposes of the play sequence but downstream tests
    /// can assert which cards still need wiring.
    NotImplemented,
}

// ---------------------------------------------------------------------------
// Damage / block / power primitives shared by every dispatch handler
// ---------------------------------------------------------------------------

/// Deal `base` damage from the player to `target_uid` through the canonical
/// `apply_damage` pipeline. Returns the resulting HP loss.
///
/// **Bead sts2-rs-4nh5**: the originating [`CardId`] is auto-derived from
/// `state.player.play.last()` — i.e. the card currently mid-resolution
/// (`combat_loop::play_card` moves the played card into `Play` BEFORE
/// dispatching the effect, and back out to `Discard` AFTER). Turn-end orb
/// passive ticks and other non-card damage paths that route through this
/// helper will see an empty play pile and thread `None`. Orb evoke effects
/// fired from inside a card's dispatch (Catalyst/Discharge equivalents)
/// ARE card-sourced and correctly carry the played card's id — that
/// matches "what is the proximate damage source?" semantics relied on by
/// `FakeStrikeDummy`'s card-tag gate (46ms).
pub fn deal_damage_player_to_enemy(
    state: &mut CombatState,
    target_uid: CreatureUid,
    base: i32,
) -> i32 {
    let card = originating_card_id(state);
    damage::apply_damage(
        state,
        CreatureRef::Player,
        target_uid,
        base,
        ValueProps::MOVE,
        card,
    )
}

pub fn deal_damage_player_to_enemy_frac(
    state: &mut CombatState,
    target_uid: CreatureUid,
    base_num: i64,
    base_den: i64,
) -> i32 {
    let card = originating_card_id(state);
    damage::apply_damage_full_frac(
        state,
        CreatureRef::Player,
        target_uid,
        base_num,
        base_den,
        ValueProps::MOVE,
        card,
    )
    .hp_loss
}

#[must_use]
pub fn player_modified_card_damage(state: &CombatState, base: i32) -> i32 {
    let ctx = hooks::DamageCtx {
        dealer: CreatureRef::Player,
        target: CreatureRef::Nobody,
        props: ValueProps::MOVE,
    };
    hooks::modify_damage(state, base, &ctx)
}

/// Un-floored RATIONAL twin of [`player_modified_card_damage`]: returns the
/// player's outgoing-modified `base` as `(num, den)` without flooring, so a
/// caller (Thrash's decimal fold) can accumulate the true fraction. Delegates
/// to [`hooks::player_modified_card_damage_frac`]. Bead `sts2-rs-thrash-decimal`.
#[must_use]
pub fn player_modified_card_damage_frac(state: &CombatState, base: i32) -> (i64, i64) {
    hooks::player_modified_card_damage_frac(state, base)
}

/// Like [`deal_damage_player_to_enemy`] but returns the full
/// [`damage::DamageOutcome`] so callers that need the unclamped post-block
/// damage (incl. overkill) — e.g. Fisticuffs' block-on-damage rider
/// (bead `sts2-rs-67yqf`) — can read `total_damage` rather than the clamped
/// `hp_loss` scalar.
pub fn deal_damage_player_to_enemy_full(
    state: &mut CombatState,
    target_uid: CreatureUid,
    base: i32,
) -> damage::DamageOutcome {
    let card = originating_card_id(state);
    damage::apply_damage_full(
        state,
        CreatureRef::Player,
        target_uid,
        base,
        ValueProps::MOVE,
        card,
    )
}

pub fn deal_damage_to_all_alive_enemies(
    state: &mut CombatState,
    base: i32,
    props: ValueProps,
    card: Option<CardId>,
) -> i32 {
    deal_damage_to_all_alive_enemies_counting_kills(state, base, props, card).0
}

pub fn deal_damage_to_all_alive_enemies_counting_kills(
    state: &mut CombatState,
    base: i32,
    props: ValueProps,
    card: Option<CardId>,
) -> (i32, usize) {
    deal_area_damage(state, CreatureRef::Player, base, props, card)
}

// Resolve the whole hit before death reactions such as Crab Rage can shield
// another target, whether the attack comes from the player or Osty.
pub(crate) fn deal_area_damage(
    state: &mut CombatState,
    dealer: CreatureRef,
    base: i32,
    props: ValueProps,
    card: Option<CardId>,
) -> (i32, usize) {
    // Snapshot the iteration set up-front. Subsequent listener fan-out
    // (e.g. on_damage_received → Thorns reflection → Combust) can mutate
    // `state.enemy_uids` between iterations; the Python pin reads
    // `combat.get_alive_enemies()` once and iterates that list, so the
    // snapshot mirrors the Python semantics exactly.
    let targets: smallvec::SmallVec<[CreatureUid; 8]> = state
        .enemy_uids
        .iter()
        .copied()
        .filter(|uid| {
            state
                .creatures
                .iter()
                .any(|c| c.id == uid.0 && c.current_hp > 0)
        })
        .collect();
    let mut precomputed: smallvec::SmallVec<[(CreatureUid, i32); 8]> = smallvec::SmallVec::new();
    for uid in targets {
        let dmg = damage::compute_modified_damage_flashing(
            state,
            dealer,
            uid,
            base,
            props,
            card,
        );
        precomputed.push((uid, dmg));
    }
    let mut total = 0_i32;
    let mut kills = 0_usize;
    let outer_aoe = state.combat_log.aoe_hit_in_progress;
    state.combat_log.aoe_hit_in_progress = true;
    for (target_uid, final_damage) in precomputed {
        // Per-iteration alive recheck: a previous iteration may have
        // killed a chained-listener target (or this very target through
        // reflection). Skip dead targets so the pipeline doesn't write
        // a no-op HP-loss event with the dead-creature row.
        let alive = state
            .creatures
            .iter()
            .any(|c| c.id == target_uid.0 && c.current_hp > 0);
        if !alive {
            continue;
        }
        let outcome = damage::apply_damage_with_final(
            state,
            dealer,
            target_uid,
            final_damage,
            props,
        );
        total = total.saturating_add(outcome.hp_loss);
        kills += usize::from(outcome.was_target_killed);
    }
    state.combat_log.aoe_hit_in_progress = outer_aoe;
    if !outer_aoe {
        // Isolate this hit's deaths from any nested attack played by the
        // Horn draw. The survivors react only after the draw resolves.
        let deaths = std::mem::take(&mut state.combat_log.aoe_deferred_deaths);
        let mut owed = std::mem::take(&mut state.combat_log.aoe_deferred_horn_draws);
        for &(dead, dead_side, _) in &deaths {
            // Each death's Horn draw precedes its Melancholy discount. A
            // later draw may replace that discount with a new random cost.
            if dead_side == crate::Side::Enemy && owed > 0 {
                owed -= 1;
                let draw_already_pending = state.pending_draw_resume.is_some();
                let _ = crate::cards::draw_via_state(state, 1);
                if !draw_already_pending
                    && state.pending_draw_resume.is_some()
                    && hooks::power_kind_live(state, PowerKind::CrabRage)
                {
                    state.combat_log.after_death_resume = Some(dead);
                }
            }
            hooks::dispatch_card_after_death(state);
        }
        for (dead, dead_side, defer_possess) in deaths {
            crate::hooks::dispatch_after_death(
                state,
                &crate::hooks::AfterDeathCtx { dead, dead_side },
            );
            if defer_possess {
                if let Some(kind) = crate::enemy_death_effects::fire_for_owner(state, dead) {
                    crate::enemy_death_effects::finish_kill(state, dead, kind);
                }
            }
        }
    }
    (total, kills)
}

#[must_use]
pub fn osty_dealer_ref(state: &CombatState) -> Option<CreatureRef> {
    let pet_uid = state.player.pet_uid?;
    let alive = state
        .creatures
        .iter()
        .any(|c| c.id == pet_uid.0 && c.current_hp > 0);
    alive.then_some(CreatureRef::Enemy(pet_uid))
}

pub fn deal_damage_from_osty_to_enemy(
    state: &mut CombatState,
    target_uid: CreatureUid,
    base: i32,
) -> i32 {
    resolve_osty_attack(state, &[target_uid], base, 1)
}

pub fn deal_damage_from_osty_to_all_alive_enemies(state: &mut CombatState, base: i32) -> i32 {
    let Some(dealer) = osty_dealer_ref(state) else {
        return 0;
    };
    let card = originating_card_id(state);
    let (total, _) = deal_area_damage(state, dealer, base, ValueProps::MOVE, card);
    finish_osty_attack(state);
    total
}

fn finish_osty_attack(state: &mut CombatState) {
    state.combat_log.osty_attacks_this_turn =
        state.combat_log.osty_attacks_this_turn.saturating_add(1);
    crate::relic_effects::bone_flute::after_osty_attack(state);
}

/// Rattle and Bone Flute count attacks, while damage effects count individual hits.
pub fn resolve_osty_attack(
    state: &mut CombatState,
    targets: &[CreatureUid],
    base: i32,
    hits: i32,
) -> i32 {
    let card = originating_card_id(state);
    let mut total = 0_i32;
    let mut attacked = false;
    for _ in 0..hits {
        let Some(dealer) = osty_dealer_ref(state) else {
            break;
        };
        // Osty still attacks when an all-enemy card has no living targets.
        attacked = true;
        for &target in targets {
            if !state
                .creatures
                .iter()
                .any(|c| c.id == target.0 && c.current_hp > 0)
            {
                continue;
            }
            total = total.saturating_add(damage::apply_damage(
                state, dealer, target, base, ValueProps::MOVE, card,
            ));
        }
    }
    if attacked {
        finish_osty_attack(state);
    }
    total
}

/// Sample a uniform-random alive enemy from `state.enemy_uids`, filtered
/// to `current_hp > 0`, using `state.rng`. Returns `None` when no enemy
/// is alive.
///
/// Mirrors Python's `combat.rng.choice(combat.alive_enemies)` shape at
/// `sts2-rl-agent@01c094d:sts2_env/core/combat.py` (the `alive_enemies`
/// view + `rng.choice` call used by handlers like
/// `cards/regent.py:L549-555` Stardust). Takes `&mut CombatState` rather
/// than a separate `&mut RngCore` so callers don't have to manually
/// split-borrow against `state.rng` mid-loop.
///
/// Companion to [`CombatState::get_random_enemy`] (bead `sts2-rs-v7mp`,
/// same iteration shape) — this is the `card_effects`-level
/// re-export so card handlers don't have to reach into combat-state
/// methods for the same primitive.
///
/// Bead `sts2-rs-c46l`: the canonical random-target picker for
/// `card_effects`-level fan-out (Stardust today; future random-target
/// cards follow the same shape).
#[must_use]
pub fn pick_random_alive_enemy(state: &mut CombatState) -> Option<CreatureUid> {
    let alive: smallvec::SmallVec<[CreatureUid; 8]> = state
        .enemy_uids
        .iter()
        .copied()
        .filter(|uid| {
            state
                .creatures
                .iter()
                .any(|c| c.id == uid.0 && c.current_hp > 0)
        })
        .collect();
    if alive.is_empty() {
        return None;
    }
    let idx = state
        .run_rng
        .combat_targets
        .next_int_exclusive(0, alive.len() as i32) as usize;
    Some(alive[idx])
}

/// Derive the originating [`CardId`] from the play pile — the card on top
/// of `state.player.play` is the one whose dispatch is currently executing
/// (see `combat_loop::play_card`: `Hand → Play` happens before dispatch,
/// `Play → Discard` after). Public so the per-character `deal_damage_all_enemies`
/// content helpers can thread the same card source into
/// [`deal_damage_to_all_alive_enemies`] that the single-target
/// [`deal_damage_player_to_enemy`] derives internally.
#[must_use]
pub fn originating_card_id(state: &CombatState) -> Option<CardId> {
    resolving_card_inst(state).map(|c| c.card_id)
}

/// Add `base` block to the player after running the canonical `modify_block`
/// listener chain (Frail / Dexterity / Inflame-equivalents fold in there).
pub fn gain_block_player(state: &mut CombatState, base: i32) -> i32 {
    gain_block_player_with_props(state, base, ValueProps::MOVE)
}

#[must_use]
pub fn modify_player_block_move(state: &CombatState, base: i32) -> i32 {
    let ctx = BlockCtx {
        target: CreatureRef::Player,
        props: ValueProps::MOVE,
        card_source: resolving_card_uid(state),
    };
    hooks::modify_block(state, base, &ctx)
}

pub fn gain_block_ally(state: &mut CombatState, ally: u8, base: i32) -> i32 {
    let ctx = BlockCtx {
        target: CreatureRef::Ally(ally),
        props: ValueProps::MOVE,
        card_source: resolving_card_uid(state),
    };
    let gained = hooks::modify_block(state, base, &ctx).max(0);
    if let Some(a) = state.allies.get_mut(usize::from(ally)) {
        a.block += gained;
    }
    gained
}

pub fn gain_block_player_unpowered(state: &mut CombatState, base: i32) -> i32 {
    gain_block_player_with_props(state, base, ValueProps::UNPOWERED)
}

/// Shared body for player block gain. `props` selects whether the block is
/// `Move` (powered → Frail's 0.75× applies) or `Unpowered` (Frail-exempt).
pub fn gain_block_player_with_props(state: &mut CombatState, base: i32, props: ValueProps) -> i32 {
    let card_source = if props.contains(ValueProps::MOVE) {
        resolving_card_uid(state)
    } else {
        None
    };
    gain_block_player_with_source(state, base, props, card_source)
}

/// Unpowered Block a card's own effect grants (Entrench's doubling): Dexterity
/// and Frail leave it alone, but it is still Block gained from a card, so
/// Vambrace doubles it and is used up by it.
pub fn gain_block_player_unpowered_from_card(state: &mut CombatState, base: i32) -> i32 {
    let card_source = resolving_card_uid(state);
    gain_block_player_with_source(state, base, ValueProps::UNPOWERED, card_source)
}

fn gain_block_player_with_source(
    state: &mut CombatState,
    base: i32,
    props: ValueProps,
    card_source: Option<CardUid>,
) -> i32 {
    let ctx = BlockCtx {
        target: CreatureRef::Player,
        props,
        card_source,
    };
    let final_block = hooks::modify_block(state, base, &ctx);
    if crate::event_log::armed(state) && state.player_power_amount(PowerKind::Fasten) > 0 {
        crate::event_log::flash_player_power(state, PowerKind::Fasten);
    }
    state.player.block = state.player.block.saturating_add(final_block);
    if final_block > 0 && crate::event_log::armed(state) {
        let receiver = crate::event_log::LogCreature::Player(state.player.character);
        crate::event_log::record(
            state,
            crate::event_log::EventLogEntry::BlockGained {
                receiver,
                amount: final_block,
            },
        );
    }
    // Bead `sts2-rs-73up8` (d03 Phase-2 prereq): back-sync the legacy
    // player block into the mirror Creature row so the Phase-2
    // inversion (Creature as read source of truth) stays coherent.
    state.sync_creature_block_from_player();
    // Bead `sts2-rs-6ynt.6.7.1`: fire `after_block_gained` so listeners
    // (e.g. `GrapplePower` per bead `sts2-rs-6ynt.6.7`) can react. Only
    // dispatched when block actually landed (>0) — matches Python's
    // `creature.gain_block` short-circuit when the post-modifier amount
    // clamps to zero.
    if final_block > 0 {
        let gained_ctx = BlockGainedCtx {
            target: CreatureRef::Player,
            amount: final_block,
            card_source,
        };
        hooks::dispatch_after_block_gained(state, &gained_ctx);
        // Bead `sts2-rs-fopk` (6z05.3) — relic-side mirror of
        // `after_block_gained`. Empty-bus early-out keeps the no-
        // listener fast path lock-free.
        if relic_channel_live(state, PlannedChannel::AfterBlockGained) {
            let _ = crate::relic_effects::dispatch_after_block_gained(state, &gained_ctx);
        }
    }
    final_block
}

pub fn remove_creature_power(state: &mut CombatState, creature: CreatureUid, kind: PowerKind) {
    let Some(idx) = state.creatures.iter().position(|c| c.id == creature.0) else {
        return;
    };
    let pids: smallvec::SmallVec<[core::num::NonZeroU32; 4]> = state.creatures[idx]
        .powers
        .iter()
        .filter_map(|uid| {
            state
                .powers
                .iter()
                .find(|p| p.id == uid.0 && p.kind == kind)
                .map(|p| p.id)
        })
        .collect();
    for pid in pids {
        state.powers.retain(|p| p.id != pid);
        state.player.powers.retain(|u| u.0 != pid);
        for c in &mut state.creatures {
            c.powers.retain(|u| u.0 != pid);
        }
    }
}

/// Consume one Artifact stack on the creature at `creature_idx`, returning
/// `true` when a stack was present (and decremented / removed at 0). Shared
/// by the affliction- and signed-attribute Artifact gates.
fn consume_one_artifact_stack(state: &mut CombatState, creature_idx: usize) -> bool {
    if !state.powers.present_kinds().contains(PowerKind::Artifact) {
        return false;
    }
    let Some(art_pid) = state.creatures[creature_idx].powers.iter().find_map(|uid| {
        state
            .powers
            .get_by_id(uid.0)
            .filter(|p| p.kind == PowerKind::Artifact && p.amount > 0)
            .map(|p| p.id)
    }) else {
        return false;
    };
    let mut remove = false;
    if let Some(p) = state.powers.get_mut_by_id(art_pid) {
        p.amount -= 1;
        remove = p.amount == 0;
    }
    if remove {
        state.powers.retain(|p| p.id != art_pid);
        state.player.powers.retain(|u| u.0 != art_pid);
        for c in &mut state.creatures {
            c.powers.retain(|u| u.0 != art_pid);
        }
    }
    true
}

fn try_consume_artifact_for_debuff(
    state: &mut CombatState,
    creature_idx: usize,
    kind: PowerKind,
) -> bool {
    if !crate::afflictions::is_affliction(kind) {
        return false;
    }
    consume_one_artifact_stack(state, creature_idx)
}

#[must_use]
pub fn try_consume_artifact_for_signed_debuff(
    state: &mut CombatState,
    target_uid: CreatureUid,
    amount: i32,
) -> bool {
    if amount >= 0 {
        return false;
    }
    let Some(creature_idx) = state
        .creatures
        .iter()
        .position(|c| c.id == target_uid.0 && c.current_hp > 0)
    else {
        return false;
    };
    consume_one_artifact_stack(state, creature_idx)
}

#[must_use]
pub const fn power_kind_is_instanced(kind: PowerKind) -> bool {
    matches!(
        kind,
        PowerKind::TheBomb
            | PowerKind::Sandpit
            | PowerKind::Panache
            | PowerKind::TagTeam
            | PowerKind::Knockdown
            | PowerKind::Flanking
            | PowerKind::Automation
            | PowerKind::Cacophony
            | PowerKind::ImitationLearning
            | PowerKind::RollingBoulder
            | PowerKind::ToricToughness
            | PowerKind::Orbit
            | PowerKind::Monologue
            | PowerKind::Nightmare
    )
}

fn existing_power_uid_unioned(
    state: &CombatState,
    creature_idx: usize,
    target_uid: CreatureUid,
    kind: PowerKind,
) -> Option<PowerUid> {
    if !state.powers.present_kinds().contains(kind) {
        return None;
    }
    let has_kind = |uid: PowerUid| {
        state
            .powers
            .get_by_id(uid.0)
            .is_some_and(|p| p.kind == kind)
    };
    if let Some(uid) = state.creatures[creature_idx]
        .powers
        .iter()
        .copied()
        .find(|&uid| has_kind(uid))
    {
        return Some(uid);
    }
    if state.player.creature_uid == Some(target_uid) {
        return state
            .player
            .powers
            .iter()
            .copied()
            .find(|&uid| has_kind(uid));
    }
    None
}

pub fn apply_power_to_creature(
    state: &mut CombatState,
    target_uid: CreatureUid,
    kind: PowerKind,
    amount: i32,
) {
    apply_power_to_creature_inner(state, target_uid, kind, amount, /*allow_dead=*/ false);
}

pub fn apply_power_to_creature_allow_dead(
    state: &mut CombatState,
    target_uid: CreatureUid,
    kind: PowerKind,
    amount: i32,
) {
    apply_power_to_creature_inner(state, target_uid, kind, amount, /*allow_dead=*/ true);
}

/// Signed power fold onto a **dead-but-present** creature — the `allow_dead`
/// twin of the `Effect::ApplyPower` negative-amount arm, used by MonarchsGaze's
/// `-Strength` leg so it lands on a corpse killed by the same powered attack
/// (see [`apply_power_to_creature_allow_dead`]). Mirrors that arm's mirror+legacy
/// union find: stacks into an existing instance (saturating), drops it at
/// exactly 0, or creates a fresh instance when absent. Scoped to the corpse
/// case; the alive path stays on `Effect::ApplyPower`.
pub fn apply_signed_power_to_creature_allow_dead(
    state: &mut CombatState,
    target_uid: CreatureUid,
    kind: PowerKind,
    amount: i32,
) {
    if amount == 0 || state.is_over {
        return;
    }
    let Some(creature_idx) = state.creatures.iter().position(|c| c.id == target_uid.0) else {
        return;
    };
    let has_kind = |state: &CombatState, u: PowerUid| {
        state.powers.iter().any(|p| p.id == u.0 && p.kind == kind)
    };
    let existing_uid = state.creatures[creature_idx]
        .powers
        .iter()
        .copied()
        .find(|&u| has_kind(state, u))
        .or_else(|| {
            if state.player.creature_uid == Some(target_uid) {
                state
                    .player
                    .powers
                    .iter()
                    .copied()
                    .find(|&u| has_kind(state, u))
            } else {
                None
            }
        });
    if let Some(power_uid) = existing_uid {
        let mut remove_pid = None;
        if let Some(pow) = state.powers.get_mut_by_id(power_uid.0) {
            pow.amount = pow.amount.saturating_add(amount);
            if pow.amount == 0 {
                remove_pid = Some(power_uid.0);
            }
        }
        if let Some(pid) = remove_pid {
            state.powers.retain(|p| p.id != pid);
            state.creatures[creature_idx].powers.retain(|u| u.0 != pid);
            if state.player.creature_uid == Some(target_uid) {
                state.player.powers.retain(|u| u.0 != pid);
            }
        }
    } else {
        let next_id_raw = state
            .powers
            .iter()
            .map(|p| p.id.get())
            .max()
            .map_or(1, |m| m.saturating_add(1));
        let new_id = std::num::NonZeroU32::new(next_id_raw).expect("power id non-zero");
        state.powers.push(crate::Power {
            id: new_id,
            kind,
            amount,
            counter: 0,
            applier: None,
            skip_next_tick: false,
        });
        state.creatures[creature_idx]
            .powers
            .push(crate::PowerUid(new_id));
    }
}

fn apply_power_to_creature_inner(
    state: &mut CombatState,
    target_uid: CreatureUid,
    kind: PowerKind,
    amount: i32,
    allow_dead: bool,
) {
    if amount <= 0 {
        return;
    }
    if state.is_over {
        return;
    }
    let Some(creature_idx) = crate::creature_pos(&state.creatures, target_uid.0)
        .filter(|&i| allow_dead || state.creatures[i].current_hp > 0)
    else {
        return;
    };

    if try_consume_artifact_for_debuff(state, creature_idx, kind) {
        return;
    }

    fire_power_amount_observer_channels(
        state,
        None,
        target_uid,
        kind,
        amount,
        PowerAmountObserverPhase::Before,
    );
    let amount = pipe_power_amount_through_modify_chain(state, None, target_uid, kind, amount);
    if amount <= 0 {
        return;
    }

    if crate::event_log::armed(state) {
        let receiver = crate::event_log::LogCreature::of_uid(state, target_uid);
        crate::event_log::record(
            state,
            crate::event_log::EventLogEntry::PowerReceived {
                applier: None,
                receiver,
                power: kind,
                amount,
            },
        );
    }

    let existing_uid = if power_kind_is_instanced(kind) {
        None
    } else if crate::coop::tracks_applier_seat(kind) && crate::coop::has_seats(state) {
        state.creatures[creature_idx]
            .powers
            .iter()
            .copied()
            .find(|&u| {
                state.powers.get_by_id(u.0).is_some_and(|p| p.kind == kind)
                    && crate::coop::applied_by_seated(state, u.0)
            })
    } else {
        existing_power_uid_unioned(state, creature_idx, target_uid, kind)
    };

    if let Some(uid) = existing_uid {
        let mut remove_pid = None;
        if let Some(pow) = state.powers.get_mut_by_id(uid.0) {
            pow.amount = pow.amount.saturating_add(amount);
            if pow.amount == 0 {
                remove_pid = Some(uid.0);
            }
        }
        fire_power_amount_observer_channels(
            state,
            None,
            target_uid,
            kind,
            amount,
            PowerAmountObserverPhase::After,
        );
        fire_after_power_applied(state, target_uid, kind, amount, None);
        if let Some(pid) = remove_pid {
            state.powers.retain(|p| p.id != pid);
            state.player.powers.retain(|u| u.0 != pid);
            for c in &mut state.creatures {
                c.powers.retain(|u| u.0 != pid);
            }
        }
        return;
    }

    let next_id_raw = state
        .powers
        .iter()
        .map(|p| p.id.get())
        .max()
        .map_or(1, |m| m.saturating_add(1));
    let new_id = NonZeroU32::new(next_id_raw).expect("power id non-zero");
    state.powers.push(Power {
        id: new_id,
        kind,
        amount,
        counter: 0,
        applier: None,
        skip_next_tick: arm_skip_next_tick(state, target_uid, kind),
    });
    state.creatures[creature_idx].powers.push(PowerUid(new_id));
    crate::coop::stamp_power_seat(state, new_id, kind);
    fire_power_amount_observer_channels(
        state,
        None,
        target_uid,
        kind,
        amount,
        PowerAmountObserverPhase::After,
    );
    fire_after_power_applied(state, target_uid, kind, amount, Some(new_id));
    let _ = crate::monster_power_effects::dispatch_after_applied_for_power(
        state, target_uid, kind, None,
    );
}

pub fn apply_signed_attr_power(
    state: &mut CombatState,
    target_uid: CreatureUid,
    kind: PowerKind,
    delta: i32,
) {
    debug_assert!(
        matches!(
            kind,
            PowerKind::Strength | PowerKind::Dexterity | PowerKind::Focus
        ),
        "apply_signed_attr_power is only for AllowNegative attribute powers"
    );
    if delta == 0 {
        return;
    }
    let Some(creature_idx) = state
        .creatures
        .iter()
        .position(|c| c.id == target_uid.0 && c.current_hp > 0)
    else {
        return;
    };

    // Stack into an existing instance when present (matches the existing /
    // negative-`ApplyPower` stack policy: saturating-add, drop at exactly 0).
    let existing_uid = existing_power_uid_unioned(state, creature_idx, target_uid, kind);
    if let Some(uid) = existing_uid {
        let mut remove_pid = None;
        if let Some(pow) = state.powers.get_mut_by_id(uid.0) {
            pow.amount = pow.amount.saturating_add(delta);
            if pow.amount == 0 {
                remove_pid = Some(uid.0);
            }
        }
        if let Some(pid) = remove_pid {
            state.powers.retain(|p| p.id != pid);
            state.player.powers.retain(|u| u.0 != pid);
            for c in &mut state.creatures {
                c.powers.retain(|u| u.0 != pid);
            }
        }
        return;
    }

    // No instance: allocate a fresh one carrying the (possibly negative)
    // delta. Mirrors the new-power branch of `apply_power_to_creature` minus
    // the modify chain / observer channels (silent, per above).
    let next_id_raw = state
        .powers
        .iter()
        .map(|p| p.id.get())
        .max()
        .map_or(1, |m| m.saturating_add(1));
    let new_id = NonZeroU32::new(next_id_raw).expect("power id non-zero");
    state.powers.push(Power {
        id: new_id,
        kind,
        amount: delta,
        counter: 0,
        applier: None,
        skip_next_tick: false,
    });
    state.creatures[creature_idx].powers.push(PowerUid(new_id));
}

/// A card's Strength (Dexterity, Focus) loss on an enemy after Artifact and relics.
/// Artifact consumes one stack and returns zero before Unsettling Lamp can trigger.
/// [`apply_signed_attr_power`] and the content-side signed appliers skip the
/// relic chain; callers scale the loss here first.
pub fn signed_debuff_amount_after_relics(
    state: &mut CombatState,
    target_uid: CreatureUid,
    kind: PowerKind,
    amount: i32,
) -> i32 {
    if amount >= 0 {
        return amount;
    }
    if try_consume_artifact_for_signed_debuff(state, target_uid, amount) {
        return 0;
    }
    fire_power_amount_observer_channels(
        state,
        None,
        target_uid,
        kind,
        amount,
        PowerAmountObserverPhase::Before,
    );
    pipe_power_amount_through_modify_chain(state, None, target_uid, kind, amount)
}

/// Gold gained during a fight (Hand of Greed). The run's gold lives on the
/// combat state until the fight ends, so the run-level gold listeners do not
/// see it. Ectoplasm blocks the gain before Bowler Hat adds 25% (rounded
/// down) and Dragon Fruit raises Max HP by 1.
pub fn gain_gold_in_combat(state: &mut CombatState, amount: i32) {
    if amount <= 0 || state.relics.owns(crate::RelicKind::Ectoplasm) {
        return;
    }
    let mut total = amount;
    if state.relics.owns(crate::RelicKind::BowlerHat) {
        total = total.saturating_add(amount.saturating_mul(25) / 100);
    }
    state.gold = state.gold.saturating_add(total);
    if state.relics.owns(crate::RelicKind::DragonFruit) {
        if let Some(player_uid) = state.player.creature_uid {
            let _ = state.creature_gain_max_hp(player_uid, 1);
        }
    }
}

fn creature_ref_for(state: &CombatState, target_uid: CreatureUid) -> hooks::CreatureRef {
    if state.player.creature_uid.map(|u| u.0) == Some(target_uid.0) {
        hooks::CreatureRef::Player
    } else {
        hooks::CreatureRef::Enemy(target_uid)
    }
}

fn target_is_player(state: &CombatState, target_uid: CreatureUid) -> bool {
    state.player.creature_uid.map(|u| u.0) == Some(target_uid.0)
}

fn arm_skip_next_tick(state: &CombatState, target_uid: CreatureUid, kind: PowerKind) -> bool {
    let is_player = target_is_player(state, target_uid);
    (is_player
        && matches!(
            kind,
            PowerKind::Vulnerable | PowerKind::Weak | PowerKind::Frail
        ))
        || (!is_player && kind == PowerKind::Ritual)
}

fn pipe_power_amount_through_modify_chain(
    state: &CombatState,
    applier: Option<CreatureUid>,
    target_uid: CreatureUid,
    kind: PowerKind,
    amount: i32,
) -> i32 {
    // J03: with both relic folds dead (no owned handler) both return
    // `amount`; skip building their context.
    let live = relic_guarded_channel_live(state, GuardedChannel::ModifyPowerAmountGiven)
        || relic_guarded_channel_live(state, GuardedChannel::ModifyPowerAmountReceived);
    fold_if_live(state, live, amount, |state| {
        let target_ref = creature_ref_for(state, target_uid);
        let applier_ref = applier.map(|uid| creature_ref_for(state, uid));
        let ctx = hooks::PowerAmountCtx {
            source_card: resolving_card(state),
            ..hooks::PowerAmountCtx::new(applier_ref, target_ref, kind, amount)
        };
        let amt = crate::relic_effects::dispatch_modify_power_amount_given(state, &ctx);
        let ctx = hooks::PowerAmountCtx { amount: amt, ..ctx };
        crate::relic_effects::dispatch_modify_power_amount_received(state, &ctx)
    })
}

fn resolving_card(state: &CombatState) -> Option<CardUid> {
    if state.combat_log.non_card_power_application {
        return None;
    }
    resolving_card_uid(state)
}

/// Bead `sts2-rs-47jv`: fire the observer channels (before-changed +
/// after-modifying-given + after-modifying-received) around the
/// power-amount mutation. `before_power_amount_changed` runs before
/// the caller mutates the power; the two `after_modifying_*` channels
/// run after. The amount passed in is the final post-fold amount.
fn fire_power_amount_observer_channels(
    state: &mut CombatState,
    applier: Option<CreatureUid>,
    target_uid: CreatureUid,
    kind: PowerKind,
    amount: i32,
    when: PowerAmountObserverPhase,
) {
    // J03: the observers' answers are discarded, so channels with no owned
    // handler need neither the context nor the dispatch.
    let live = match when {
        PowerAmountObserverPhase::Before => {
            relic_guarded_channel_live(state, GuardedChannel::BeforePowerAmountChanged)
        }
        PowerAmountObserverPhase::After => {
            relic_guarded_channel_live(state, GuardedChannel::AfterModifyingPowerAmountGiven)
                || relic_guarded_channel_live(
                    state,
                    GuardedChannel::AfterModifyingPowerAmountReceived,
                )
        }
    };
    dispatch_if_live(state, live, (), |state| {
        let target_ref = creature_ref_for(state, target_uid);
        let applier_ref = applier.map(|uid| creature_ref_for(state, uid));
        let ctx = hooks::PowerAmountCtx {
            source_card: resolving_card(state),
            ..hooks::PowerAmountCtx::new(applier_ref, target_ref, kind, amount)
        };
        match when {
            PowerAmountObserverPhase::Before => {
                let _ = crate::relic_effects::dispatch_before_power_amount_changed(state, &ctx);
            }
            PowerAmountObserverPhase::After => {
                let _ =
                    crate::relic_effects::dispatch_after_modifying_power_amount_given(state, &ctx);
                let _ = crate::relic_effects::dispatch_after_modifying_power_amount_received(
                    state, &ctx,
                );
            }
        }
    });
}

#[derive(Debug, Clone, Copy)]
enum PowerAmountObserverPhase {
    Before,
    After,
}

fn fire_after_power_applied(
    state: &mut CombatState,
    target_uid: CreatureUid,
    kind: PowerKind,
    delta: i32,
    new_id: Option<NonZeroU32>,
) {
    let target_ref = if state.player.creature_uid.map(|u| u.0) == Some(target_uid.0) {
        hooks::CreatureRef::Player
    } else {
        hooks::CreatureRef::Enemy(target_uid)
    };
    let ctx = hooks::PowerAppliedCtx {
        target: target_ref,
        power_kind: kind,
        delta,
        applier: Some(hooks::CreatureRef::Player),
    };
    let live_illusion = crate::afflictions::is_temporary_power_debuff(kind)
        && crate::creature_pos(&state.creatures, target_uid.0).is_some_and(|idx| {
            state.creatures[idx].current_hp > 0
                && existing_power_uid_unioned(state, idx, target_uid, PowerKind::Illusion).is_some()
        });
    hooks::dispatch_after_power_applied(state, &ctx);

    // Sleight of Flesh can kill an illusion before the card's live-target
    // Strength adjustment. The loss still lands, but only an already active
    // temporary power restores Strength on the turn the illusion revives.
    if live_illusion
        && crate::creature_by_id(&state.creatures, target_uid.0).is_some_and(|c| c.current_hp <= 0)
    {
        if let Some(pid) = new_id {
            state.drop_power(pid);
        }
        apply_signed_power_to_creature_allow_dead(state, target_uid, PowerKind::Strength, -delta);
    }
}

fn fire_after_power_applied_with(
    state: &mut CombatState,
    target_uid: CreatureUid,
    kind: PowerKind,
    delta: i32,
    applier: Option<CreatureUid>,
) {
    let target_ref = if state.player.creature_uid.map(|u| u.0) == Some(target_uid.0) {
        hooks::CreatureRef::Player
    } else {
        hooks::CreatureRef::Enemy(target_uid)
    };
    let ctx = hooks::PowerAppliedCtx {
        target: target_ref,
        power_kind: kind,
        delta,
        applier: applier.map(|uid| creature_ref_for(state, uid)),
    };
    hooks::dispatch_after_power_applied(state, &ctx);
}

/// Apply a power to `target_uid` while recording the `applier` on the
/// resulting [`Power`] instance. Mirrors [`apply_power_to_creature`]
/// exactly except that the `applier` field is set on the new instance
/// (or **overwritten latest-wins** when stacking into an existing
/// instance of the same `kind`). No-op when `amount <= 0` or the
/// target is dead/missing — matches the base helper's contract.
///
/// Bead `sts2-rs-6ynt.6.7`: dedicated apply-with-applier surface so
/// `GrapplePower`'s `after_block_gained` listener can gate on
/// `creature == self.applier` (Python pin
/// `sts2-rl-agent@01c094d:sts2_env/powers/remaining_a.py:1450-1485`).
///
/// [`Power`]: crate::Power
pub fn apply_power_to_creature_with_applier(
    state: &mut CombatState,
    target_uid: CreatureUid,
    kind: PowerKind,
    amount: i32,
    applier: Option<CreatureUid>,
) {
    if amount <= 0 {
        return;
    }
    if state.is_over {
        return;
    }
    let Some(creature_idx) = state
        .creatures
        .iter()
        .position(|c| c.id == target_uid.0 && c.current_hp > 0)
    else {
        return;
    };

    // Bead `sts2-rs-zdjjx`: Artifact debuff-negation gate (see
    // `apply_power_to_creature`). Scoped to the target creature, so a
    // player-applied debuff onto an Artifact-bearing monster is consumed here.
    if try_consume_artifact_for_debuff(state, creature_idx, kind) {
        return;
    }

    fire_power_amount_observer_channels(
        state,
        applier,
        target_uid,
        kind,
        amount,
        PowerAmountObserverPhase::Before,
    );
    let amount = pipe_power_amount_through_modify_chain(state, applier, target_uid, kind, amount);
    if amount <= 0 {
        return;
    }

    if crate::event_log::armed(state) {
        let receiver = crate::event_log::LogCreature::of_uid(state, target_uid);
        let by = applier.map(|a| crate::event_log::LogCreature::of_uid(state, a));
        crate::event_log::record(
            state,
            crate::event_log::EventLogEntry::PowerReceived {
                applier: by,
                receiver,
                power: kind,
                amount,
            },
        );
    }

    if kind == PowerKind::Doom && applier.is_some() && applier == state.player.creature_uid {
        state.combat_log.doom_applied_by_player_this_turn = true;
    }

    let existing_uid = if state.powers.present_kinds().contains(kind) {
        state.creatures[creature_idx]
            .powers
            .iter()
            .copied()
            .find(|uid| {
                state
                    .powers
                    .get_by_id(uid.0)
                    .is_some_and(|p| p.kind == kind)
            })
    } else {
        None
    };
    if let Some(uid) = existing_uid {
        let mut remove_pid = None;
        if let Some(pow) = state.powers.get_mut_by_id(uid.0) {
            pow.amount = pow.amount.saturating_add(amount);
            pow.applier = applier;
            // q6bix F-D: remove-at-0 mirror (see `apply_power_to_creature`).
            if pow.amount == 0 {
                remove_pid = Some(uid.0);
            }
        }
        fire_power_amount_observer_channels(
            state,
            applier,
            target_uid,
            kind,
            amount,
            PowerAmountObserverPhase::After,
        );
        fire_after_power_applied_with(state, target_uid, kind, amount, applier);
        if let Some(pid) = remove_pid {
            state.powers.retain(|p| p.id != pid);
            state.player.powers.retain(|u| u.0 != pid);
            for c in &mut state.creatures {
                c.powers.retain(|u| u.0 != pid);
            }
        }
        return;
    }

    let next_id_raw = state
        .powers
        .iter()
        .map(|p| p.id.get())
        .max()
        .map_or(1, |m| m.saturating_add(1));
    let new_id = NonZeroU32::new(next_id_raw).expect("power id non-zero");
    state.powers.push(Power {
        id: new_id,
        kind,
        amount,
        counter: 0,
        applier,
        // Beads `sts2-rs-st9tl` (player V/W/F) + `sts2-rs-ybtmu` (enemy
        // Ritual): same skip-first-tick semantics as
        // [`apply_power_to_creature`]. See [`arm_skip_next_tick`].
        skip_next_tick: arm_skip_next_tick(state, target_uid, kind),
    });
    state.creatures[creature_idx].powers.push(PowerUid(new_id));
    fire_power_amount_observer_channels(
        state,
        applier,
        target_uid,
        kind,
        amount,
        PowerAmountObserverPhase::After,
    );
    fire_after_power_applied_with(state, target_uid, kind, amount, applier);
    // Bead `sts2-rs-ig66w`: parallel AfterApplied dispatch for the
    // `_with_applier` surface. Threads the applier through to the
    // listener so future Hunger-shaped powers can gate on the giver.
    let _ = crate::monster_power_effects::dispatch_after_applied_for_power(
        state, target_uid, kind, applier,
    );
}

#[must_use]
pub fn should_owner_death_trigger_fatal(state: &CombatState, target: CreatureUid) -> bool {
    let Some(creature) = state.creatures.iter().find(|c| c.id == target.0) else {
        return true;
    };
    creature.powers.iter().all(|pu| {
        state.powers.get_by_id(pu.0).is_none_or(|p| match p.kind {
            PowerKind::Minion => false,
            PowerKind::Reattach => all_other_segments_dead(state, target),
            _ => true,
        })
    })
}

fn all_other_segments_dead(state: &CombatState, owner: CreatureUid) -> bool {
    !state.enemy_uids.iter().any(|uid| {
        *uid != owner
            && state.creatures.iter().any(|c| {
                c.id == uid.0
                    && c.current_hp > 0
                    && c.powers.iter().any(|pu| {
                        state
                            .powers
                            .get_by_id(pu.0)
                            .is_some_and(|p| p.kind == PowerKind::Reattach)
                    })
            })
    })
}

/// Apply a power to an enemy as a separate card effect. Reactions during
/// an attack (e.g. Envenom on each hit) use [`apply_power_to_creature`]
/// directly so the attack can finish before Skittish grants block.
pub fn apply_power_to_enemy(
    state: &mut CombatState,
    target_uid: CreatureUid,
    kind: PowerKind,
    amount: i32,
) {
    // The preceding attack has finished. Its block can absorb damage
    // triggered by the debuff, such as Sleight of Flesh on Blight Strike.
    hooks::grant_latched_skittish(state);
    let target_has_artifact = |state: &CombatState| {
        state.creatures.iter().any(|c| {
            c.id == target_uid.0
                && c.current_hp > 0
                && c.powers.iter().any(|uid| {
                    state
                        .powers
                        .get_by_id(uid.0)
                        .is_some_and(|p| p.kind == PowerKind::Artifact && p.amount > 0)
                })
        })
    };
    let doom_landed = kind == PowerKind::Doom
        && amount > 0
        && !state.is_over
        && !target_has_artifact(state)
        && state
            .creatures
            .iter()
            .any(|c| c.id == target_uid.0 && c.current_hp > 0);
    if doom_landed {
        state.combat_log.doom_applied_by_player_this_turn = true;
    }
    apply_power_to_creature(state, target_uid, kind, amount);
}

/// Set / overwrite a `combat_vars` slot on the card identified by `card_uid`.
///
/// Bead sts2-rs-pmf (P6-1b): pool-bead handlers (Rampage, Claw, Genetic
/// Algorithm, ...) reach for `state.cards[idx].set_combat_var(...)` enough
/// times that hand-inlining the UID -> index translation is a paper-cut
/// source of off-by-one bugs. This thin wrapper centralises the lookup
/// (UID's `NonZeroU32` is 1-based against `CombatState::cards`) so pool
/// authors never write the index math themselves.
///
/// No-op if `card_uid` is out of bounds.
pub fn set_card_var(state: &mut CombatState, card_uid: CardUid, key: VarKey, value: i32) {
    let idx = card_uid.0.get() as usize - 1;
    if let Some(card) = state.cards.get_mut(idx) {
        card.set_combat_var(key, value);
    }
}

// ---------------------------------------------------------------------------
// Hand-search primitives (bead sts2-rs-oac / G3 plumbing)
// ---------------------------------------------------------------------------
//
// Several Python card effects request a player-driven card choice from
// hand via `combat.request_card_choice(...)` / `request_multi_card_choice`
// (e.g. Survivor "discard a hand card", Armaments "upgrade a hand card",
// Acrobatics "discard 1 of N drawn"). The full pending-choice surface
// (action enumeration over `cards-in-hand`, choice deferral across
// engine ticks) is deferred to a separate bead; meanwhile the parity-
// approximation we ship is **auto-pick the first match**.
//
// Why "first match" and not "random pick":
// - Python's `request_card_choice` is *agent-driven* — the choice is
//   exposed as an Action and consumed at the policy layer. Auto-picking
//   randomly would make the engine's behaviour non-deterministic for a
//   given seed in a way that diverges from Python (which never picks at
//   all without an agent prompt). Auto-picking the first match is a
//   stable, deterministic stand-in that keeps the rest of the effect
//   (block, draw, power-grant) reachable from card play.
// - Once `sts2-rs-oac`'s sibling pending-choice bead lands, these call
//   sites swap their auto-pick for a pending-choice push without
//   changing the search predicate.
//
// Mirrors the predicate-based hand iteration shape Python uses in line
// (`[c for c in combat.hand if c.is_skill]` / `if not c.upgraded`).

/// Iterate hand cards matching `predicate`, returning their `CardUid`s in
/// hand order. The predicate receives the resolved [`crate::cards::Card`]
/// POD (looked up via `state.cards[uid - 1]`).
///
/// Bead `sts2-rs-oac` (G3 plumbing). Mirrors the inline
/// `[c for c in combat.hand if <predicate>]` shape that Python factories
/// use across `sts2-rl-agent@01c094d:sts2_env/cards/{silent,ironclad}.py`
/// (Armaments / Flechettes / Prepared / etc.).
///
/// Hand-order is the canonical iteration order — Python preserves
/// insertion order in `combat.hand: list[CardInstance]`, and the Rust
/// `PlayerCombatState.hand: SmallVec<[CardUid; 16]>` matches.
#[must_use]
pub fn search_hand<F>(state: &CombatState, mut predicate: F) -> smallvec::SmallVec<[CardUid; 8]>
where
    F: FnMut(&crate::cards::Card) -> bool,
{
    let mut out = smallvec::SmallVec::<[CardUid; 8]>::new();
    for &uid in &state.player.hand {
        let idx = uid.0.get() as usize - 1;
        if let Some(card) = state.cards.get(idx) {
            if predicate(card) {
                out.push(uid);
            }
        }
    }
    out
}

/// Pick the first hand card matching `predicate` (the auto-pick parity
/// approximation — see module-level note above).
///
/// Bead `sts2-rs-oac`. Returns `None` when no hand card matches (which
/// includes the empty-hand case). Per Python's
/// `if not combat.hand: return` early-out shape — callers should treat
/// `None` as a no-op tail (the rest of the effect already ran).
#[must_use]
pub fn pick_first_in_hand<F>(state: &CombatState, mut predicate: F) -> Option<CardUid>
where
    F: FnMut(&crate::cards::Card) -> bool,
{
    state.player.hand.iter().copied().find(|uid| {
        let idx = uid.0.get() as usize - 1;
        match state.cards.get(idx) {
            Some(card) => predicate(card),
            None => false,
        }
    })
}

pub fn request_discard_from_hand(state: &mut CombatState, count: usize) {
    if count == 0 || state.player.hand.is_empty() || state.pending_choice.is_some() {
        return;
    }
    if crate::combat_loop::combat_is_ending(state) {
        return;
    }
    if state.player.hand.len() <= count {
        let hand: smallvec::SmallVec<[CardUid; 16]> = state.player.hand.iter().copied().collect();
        let _ = discard_hand_cards_with_hooks(state, &hand);
        return;
    }
    let n = u8::try_from(count).unwrap_or(u8::MAX);
    request_hand_selection(state, crate::ChoiceKind::DiscardFromHand, n);
}

pub(crate) fn request_hand_selection(state: &mut CombatState, kind: crate::ChoiceKind, n: u8) {
    let options: Vec<crate::ChoiceOption> = state
        .player
        .hand
        .iter()
        .copied()
        .map(|uid| {
            let idx = uid.0.get() as usize - 1;
            crate::ChoiceOption {
                card_id: state.cards[idx].card_id,
                upgraded: state.cards[idx].upgraded,
                card_uid: Some(uid),
                source_pile: Some(crate::cards::PileKind::Hand),
            }
        })
        .collect();
    state.request_card_choice(kind, options, n, n, false);
}

pub fn discard_hand_cards_with_hooks(state: &mut CombatState, uids: &[CardUid]) -> i32 {
    discard_and_draw_with_hooks(state, uids, 0)
}

pub fn discard_and_draw_with_hooks(
    state: &mut CombatState,
    uids: &[CardUid],
    draw_count: i32,
) -> i32 {
    discard_and_draw_inner(state, uids, draw_count, |state, uid| {
        crate::cards::discard(&mut state.player, uid).is_ok()
    })
}

/// Only Scrape's own draws count, even when Hellraiser plays a Strike
/// that draws another card or Stratagem moves a card to hand.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScrapeDraw {
    drawn: [Option<CardUid>; 5],
    upgraded: bool,
}

pub fn draw_for_scrape(state: &mut CombatState, upgraded: bool) {
    ScrapeDraw {
        drawn: [None; 5],
        upgraded,
    }
    .resolve(state);
}

impl ScrapeDraw {
    pub(crate) fn resolve(mut self, state: &mut CombatState) {
        let count = if self.upgraded { 5 } else { 4 };
        for slot in &mut self.drawn[..count] {
            if slot.is_some() {
                continue;
            }
            let moved = crate::cards::draw_via_state(state, 1);
            *slot = state.last_drawn_card;
            if let Some(draw) = state.pending_draw_resume.as_mut() {
                // A reshuffle interrupted this slot before it was drawn.
                // Retry it here after the pick so we capture its UID. If the
                // card already arrived, let its nested draw finish first.
                if moved == 0 {
                    draw.remaining = 0;
                }
                draw.scrape = Some(self);
                return;
            }
            if moved == 0 {
                break;
            }
        }
        let drawn = self.drawn;
        let v0111 = state.game_version >= crate::GameVersion::V0_111_0;
        let to_discard: smallvec::SmallVec<[crate::CardUid; 8]> = drawn
            .into_iter()
            .flatten()
            .filter(|&uid| {
                let idx = uid.0.get() as usize - 1;
                let Some(card) = state.cards.get(idx) else {
                    return false;
                };
                if v0111 {
                    card.is_x_cost()
                        || card.cost < 0
                        || crate::hooks::effective_card_cost_inst(state, card, uid) != 0
                } else {
                    card.cost != 0
                }
            })
            .collect();
        discard_drawn_cards_with_hooks(state, &to_discard);
    }
}

/// Scrape discards in draw order, including cards already played on draw.
/// Each draw counts, even if a reshuffle let it draw the same card again.
pub fn discard_drawn_cards_with_hooks(state: &mut CombatState, uids: &[CardUid]) {
    discard_and_draw_inner(state, uids, 0, |state, uid| {
        let source = move_card_to_pile(state, uid, PileKind::Discard, false);
        if source == Some(PileKind::Draw) {
            crate::cards::unpin(&mut state.player, uid);
        }
        source.is_some()
    });
}

fn discard_and_draw_inner(
    state: &mut CombatState,
    uids: &[CardUid],
    draw_count: i32,
    move_to_discard: impl Fn(&mut CombatState, CardUid) -> bool,
) -> i32 {
    let mut sly: smallvec::SmallVec<[CardUid; 8]> = smallvec::SmallVec::new();
    let mut discarded: i32 = 0;
    for &uid in uids {
        if !move_to_discard(state, uid) {
            continue;
        }
        let idx = uid.0.get() as usize - 1;
        let (card_id, card_tags, card_type) = state.cards.get(idx).map_or_else(
            || (None, crate::cards::CardTags::NONE, None),
            |c| (Some(c.card_id), c.tags, Some(c.card_type)),
        );
        if card_is_sly(state, uid) {
            sly.push(uid);
        }
        discarded += 1;
        let hook_ctx = crate::hooks::CardCtx {
            card_id,
            card_uid: Some(uid),
            card_tags,
            card_type,
        };
        crate::hooks::dispatch_after_card_discarded(state, &hook_ctx);
    }
    if draw_count > 0 {
        let _ = crate::cards::draw_via_state(state, draw_count);
    }
    crate::auto_play_sly_discards(state, &sly);
    discarded
}

// ---------------------------------------------------------------------------
// Pile-search + card-spawn primitives (bead sts2-rs-5om / G3 plumbing)
// ---------------------------------------------------------------------------
//
// Companion to the hand-search primitives in `sts2-rs-oac` above. Several
// Python card effects either iterate a non-hand pile (Headbutt picks from
// discard; Liquid Memories returns a card from exhaust; Apparition asks
// the agent for a specific Shiv in draw/discard) or spawn a brand-new
// card into a target pile (Hidden Daggers → 3 Shivs into discard;
// Gunk Up → Slimed into discard; Hotfix → a Hotfix into hand; Turbo →
// Void into discard; Cinder → Burn into discard; Anger → copy of itself
// into discard).
//
// As with `search_hand`, the full agent-driven `request_card_choice`
// surface is deferred — the parity-approximation here is **auto-pick
// the first match** (deterministic given a seed, matches the rest of
// the dispatch shape). `spawn_card_into_pile` is the engine-side
// arena-allocation surface; `sts2-content` builds the [`Card`] POD
// from its per-character spec factory and hands it in (sts2-core
// can't take the reverse dependency).

/// Which pile a search / spawn targets. Mirrors Python's
/// `_zones_for_creature(owner)["draw"|"discard"|"exhaust"]` indirection
/// at `sts2-rl-agent@01c094d:sts2_env/core/combat.py`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PileKind {
    /// `state.player.draw` — top of pile is index 0 (next-drawn).
    Draw,
    /// `state.player.discard` — append-order (back).
    Discard,
    /// `state.player.exhaust` — append-order (back).
    Exhaust,
    /// `state.player.hand` — append-order. Provided for symmetry with the
    /// `search_hand` surface; new callers should prefer `search_hand`.
    Hand,
}

fn pile_uids(state: &CombatState, pile: PileKind) -> &[CardUid] {
    match pile {
        PileKind::Draw => &state.player.draw,
        PileKind::Discard => &state.player.discard,
        PileKind::Exhaust => &state.player.exhaust,
        PileKind::Hand => &state.player.hand,
    }
}

/// Iterate `pile` for cards matching `predicate`. Returns their `CardUid`s
/// in canonical pile order. Auto-pick parity rationale — see the module-
/// level note on `search_hand` above.
///
/// Bead `sts2-rs-5om`. Mirrors the inline
/// `[c for c in combat.<pile> if <predicate>]` shape used across
/// `sts2-rl-agent@01c094d:sts2_env/cards/*.py` for non-hand pile lookups
/// (Headbutt / Liquid Memories / Apparition / Reboot).
#[must_use]
pub fn search_pile<F>(
    state: &CombatState,
    pile: PileKind,
    mut predicate: F,
) -> smallvec::SmallVec<[CardUid; 8]>
where
    F: FnMut(&crate::cards::Card) -> bool,
{
    let mut out = smallvec::SmallVec::<[CardUid; 8]>::new();
    for &uid in pile_uids(state, pile) {
        let idx = uid.0.get() as usize - 1;
        if let Some(card) = state.cards.get(idx) {
            if predicate(card) {
                out.push(uid);
            }
        }
    }
    out
}

/// Pick the first card in `pile` matching `predicate` (auto-pick
/// approximation). Returns `None` on empty pile / no match.
/// Bead `sts2-rs-5om`.
#[must_use]
pub fn pick_first_in_pile<F>(
    state: &CombatState,
    pile: PileKind,
    mut predicate: F,
) -> Option<CardUid>
where
    F: FnMut(&crate::cards::Card) -> bool,
{
    for &uid in pile_uids(state, pile) {
        let idx = uid.0.get() as usize - 1;
        if let Some(card) = state.cards.get(idx) {
            if predicate(card) {
                return Some(uid);
            }
        }
    }
    None
}

/// Allocate a fresh [`CardUid`] in `state.cards` for the supplied `card`
/// POD and enqueue it into `pile`. Returns the assigned `CardUid` so the
/// caller can bookkeep (tests, attached-power references).
///
/// The caller supplies a [`crate::cards::Card`] whose `uid` field is
/// ignored — `state.cards.len() + 1` is the next 1-based slot. Insertion
/// order mirrors Python:
///   - `PileKind::Draw`: `insert(0, …)` (top — same as
///     [`CombatState::add_card_to_draw_pile`]).
///   - `PileKind::Discard` / `Exhaust` / `Hand`: `push` (back).
///
/// Mirrors `sts2-rl-agent@01c094d:sts2_env/core/combat.py::
/// CombatState.create_card` + `_zones_for_creature(owner)[<pile>].append/insert`.
/// Bead `sts2-rs-5om`.
pub fn spawn_card_into_pile(
    state: &mut CombatState,
    card: crate::cards::Card,
    pile: PileKind,
) -> CardUid {
    let added_by_player = !state.player.play.is_empty();
    spawn_card_into_pile_with_origin(state, card, pile, added_by_player)
}

pub fn spawn_card_into_pile_with_origin(
    state: &mut CombatState,
    card: crate::cards::Card,
    pile: PileKind,
    added_by_player: bool,
) -> CardUid {
    let raw = u32::try_from(state.cards.len() + 1).expect("cards arena fits in u32");
    let uid = CardUid::new(raw).expect("non-zero uid");
    let mut card = card;
    card.uid = uid;
    card.set_combat_var(crate::cards::VarKey::GeneratedInCombat, 1);
    // A copy of a card Dampen downgraded is a new card: Dampen's removal
    // does not upgrade it.
    card
        .combat_vars
        .zero(crate::cards::VarKey::DampenDowngradedMarker);
    // v0.111.0 values for a card minted on a v0.107.1-only path (GH #793).
    card.normalize_for_version(state.game_version);
    state.cards.push(card);
    let pile = if pile == PileKind::Hand && state.player.hand.len() >= crate::cards::HAND_LIMIT {
        PileKind::Discard
    } else {
        pile
    };
    match pile {
        PileKind::Draw => state.player.draw.insert(0, uid),
        PileKind::Discard => state.player.discard.push(uid),
        PileKind::Exhaust => state.player.exhaust.push(uid),
        PileKind::Hand => state.player.hand.push(uid),
    }
    // A card the player creates counts as generated this combat whichever
    // pile it lands in (read by Supermassive).
    if added_by_player {
        state.player.generated_cards_this_combat =
            state.player.generated_cards_this_combat.saturating_add(1);
    }
    fire_card_generation_listeners(state, uid, pile, added_by_player);
    uid
}

pub fn spawn_card_into_draw_pile_random(
    state: &mut CombatState,
    card: crate::cards::Card,
) -> CardUid {
    let added_by_player = !state.player.play.is_empty();
    let raw = u32::try_from(state.cards.len() + 1).expect("cards arena fits in u32");
    let uid = CardUid::new(raw).expect("non-zero uid");
    let mut card = card;
    card.uid = uid;
    card.set_combat_var(crate::cards::VarKey::GeneratedInCombat, 1);
    // A copy of a card Dampen downgraded is a new card: Dampen's removal
    // does not upgrade it.
    card
        .combat_vars
        .zero(crate::cards::VarKey::DampenDowngradedMarker);
    // v0.111.0 values for a card minted on a v0.107.1-only path (GH #793).
    card.normalize_for_version(state.game_version);
    state.cards.push(card);
    // Bead `sts2-rs-09x5n` (F2 `HiddenInfoMode::BeliefDraw`): under a
    // deferred-draw-order pile there is no physical position for a random
    // index to land in — fold the new uid into the canonical (uid-sorted)
    // unknown segment instead, consuming no RNG.
    if state.player.deferred_draw_order {
        crate::cards::insert_into_unknown_sorted(&mut state.player, uid);
    } else {
        let len = state.player.draw.len();
        let idx = state.run_rng.shuffle.next_int(0, len as i32) as usize;
        state.player.draw.insert(idx, uid);
    }
    // A card the player creates counts as generated this combat whichever
    // pile it lands in (read by Supermassive).
    if added_by_player {
        state.player.generated_cards_this_combat =
            state.player.generated_cards_this_combat.saturating_add(1);
    }
    fire_card_generation_listeners(state, uid, PileKind::Draw, added_by_player);
    uid
}

pub fn fire_card_generation_listeners(
    state: &mut CombatState,
    uid: CardUid,
    pile: PileKind,
    added_by_player: bool,
) {
    if crate::event_log::armed(state) {
        if let Some(card) = state.cards.get(uid.0.get() as usize - 1) {
            let (card_id, upgraded) = (card.card_id, card.upgraded);
            crate::event_log::record(
                state,
                crate::event_log::EventLogEntry::CardGenerated {
                    card: card_id,
                    upgraded,
                    pile: match pile {
                        PileKind::Draw => "draw",
                        PileKind::Discard => "discard",
                        PileKind::Hand => "hand",
                        PileKind::Exhaust => "exhaust",
                    },
                    by_player: added_by_player,
                },
            );
        }
    }
    fire_after_card_entered_combat(state, uid, pile, added_by_player);
    fire_card_generated_for_combat_powers(state, uid, added_by_player);
}

pub(crate) fn fire_card_generated_for_combat_powers(
    state: &mut CombatState,
    uid: CardUid,
    added_by_player: bool,
) {
    fire_withering_presence_on_card_generation(state, uid);
    fire_smokestack_on_status_generation(state, uid, added_by_player);
    fire_arsenal_strength_on_card_generation(state, uid, added_by_player);
    fire_pillar_of_creation_block_on_card_generation(state, uid, added_by_player);
    fire_trash_to_treasure_orbs_on_status_generation(state, uid, added_by_player);
    fire_rocketpunch_free_on_status_generation(state, uid, added_by_player);
}

pub(crate) fn fire_arsenal_strength_on_card_generation(
    state: &mut CombatState,
    _uid: CardUid,
    added_by_player: bool,
) {
    if !added_by_player {
        return;
    }
    let amount = state.player_power_amount(crate::PowerKind::Arsenal);
    if amount <= 0 {
        return;
    }
    crate::event_log::flash_player_power(state, crate::PowerKind::Arsenal);
    // Grant the player `amount` Strength. Route through the canonical creature
    // surface when the mirror is set (so it stacks with relic/combat-start
    // grants), else the legacy player-power list — mirroring the content-side
    // `apply_power_to_player` helper (which core cannot call: it lives in
    // sts2-content).
    if let Some(uid) = state.player.creature_uid {
        apply_power_to_creature(state, uid, crate::PowerKind::Strength, amount);
    } else {
        crate::apply_player_power_legacy(state, crate::PowerKind::Strength, amount);
    }
}

pub(crate) fn fire_pillar_of_creation_block_on_card_generation(
    state: &mut CombatState,
    _uid: CardUid,
    added_by_player: bool,
) {
    if !added_by_player {
        return;
    }
    let amount = state.player_power_amount(crate::PowerKind::PillarOfCreation);
    let block = crate::powers::regent::pillar_of_creation_block_per_generation(amount);
    if block <= 0 {
        return;
    }
    crate::event_log::flash_player_power(state, crate::PowerKind::PillarOfCreation);
    let _ = gain_block_player_unpowered(state, block);
}

fn fire_withering_presence_on_card_generation(state: &mut CombatState, uid: CardUid) {
    let Some(card) = state.cards.get_mut(uid.0.get() as usize - 1) else {
        return;
    };
    if card.card_id != CardId::Wither {
        return;
    }
    // Nightmare copies retain the level saved at selection and gain the
    // current intensity when generated, just like a fresh Wither.
    let intensity = state
        .creatures
        .iter()
        .find(|c| {
            c.powers.iter().any(|uid| {
                state
                    .powers
                    .get_by_id(uid.0)
                    .is_some_and(|p| p.kind == PowerKind::WitheringPresence)
            })
        })
        .and_then(|c| c.ai.as_ref())
        .map_or(0, crate::monster_ai::MonsterAi::counter);
    if intensity > 0 {
        let level = card.combat_var(VarKey::WitherFakeUpgradeLevel);
        card.set_combat_var(VarKey::WitherFakeUpgradeLevel, level + intensity);
    }
}

pub(crate) fn fire_smokestack_on_status_generation(
    state: &mut CombatState,
    uid: CardUid,
    added_by_player: bool,
) {
    let Some(card) = state.cards.get(uid.0.get() as usize - 1) else {
        return;
    };
    if card.card_type != crate::cards::CardType::Status {
        return;
    }
    if !added_by_player {
        return;
    }
    let amount = state.player_power_amount(crate::PowerKind::Smokestack);
    if amount <= 0 {
        return;
    }
    crate::event_log::flash_player_power(state, crate::PowerKind::Smokestack);
    let targets: smallvec::SmallVec<[CreatureUid; 4]> = state
        .enemy_uids
        .iter()
        .copied()
        .filter(|e| {
            state
                .creatures
                .iter()
                .any(|c| c.id == e.0 && c.current_hp > 0)
        })
        .collect();
    for target in targets {
        let _ = crate::damage::apply_damage(
            state,
            crate::hooks::CreatureRef::Player,
            target,
            amount,
            crate::hooks::ValueProps::UNPOWERED,
            None,
        );
    }
}

pub(crate) fn fire_trash_to_treasure_orbs_on_status_generation(
    state: &mut CombatState,
    uid: CardUid,
    added_by_player: bool,
) {
    if !added_by_player {
        return;
    }
    let Some(card) = state.cards.get(uid.0.get() as usize - 1) else {
        return;
    };
    if card.card_type != crate::cards::CardType::Status {
        return;
    }
    let amount = state.player_power_amount(crate::PowerKind::TrashToTreasure);
    if amount <= 0 {
        return;
    }
    crate::event_log::flash_player_power(state, crate::PowerKind::TrashToTreasure);
    for _ in 0..amount {
        let orb = crate::orbs::random_combat_orb(state);
        crate::orbs::channel_orb(state, orb);
    }
}

pub(crate) fn fire_rocketpunch_free_on_status_generation(
    state: &mut CombatState,
    uid: CardUid,
    added_by_player: bool,
) {
    if !added_by_player {
        return;
    }
    let Some(card) = state.cards.get(uid.0.get() as usize - 1) else {
        return;
    };
    if card.card_type != crate::cards::CardType::Status {
        return;
    }
    // Scan every player pile for RocketPunch instances and make each free
    // until played. Collect uids first to avoid borrowing `state` mutably
    // while iterating its pile vecs.
    let mut rockets: smallvec::SmallVec<[CardUid; 4]> = smallvec::SmallVec::new();
    let pile_uids = state
        .player
        .draw
        .iter()
        .chain(state.player.hand.iter())
        .chain(state.player.discard.iter())
        .chain(state.player.exhaust.iter())
        .copied();
    for cu in pile_uids {
        if let Some(c) = state.cards.get(cu.0.get() as usize - 1) {
            if c.card_id == crate::cards::CardId::RocketPunch {
                rockets.push(cu);
            }
        }
    }
    let v0111 = state.game_version >= crate::GameVersion::V0_111_0;
    for cu in rockets {
        if let Some(c) = state.cards.get_mut(cu.0.get() as usize - 1) {
            if v0111 {
                let n = c.combat_var(crate::cards::VarKey::CostReductionUntilPlayed);
                c.set_combat_var(crate::cards::VarKey::CostReductionUntilPlayed, n + 1);
            } else {
                c.set_combat_var(crate::cards::VarKey::FreeUntilPlayed, 1);
            }
        }
    }
}

#[must_use]
fn wound_card_pod() -> crate::cards::Card {
    crate::cards::Card {
        card_id: crate::cards::CardId::Wound,
        cost: -1,
        card_type: crate::cards::CardType::Status,
        target_type: crate::cards::TargetType::None,
        ..crate::cards::Card::pod_defaults()
    }
}

/// Spawn one [`CardId::Wound`] into `pile`, allocating a fresh arena slot
/// and firing the `after_card_entered_combat` buses (same path as the
/// content-side `cards::status::spawn_wound`). Provided in core so engine
/// powers that add Wounds in the live damage path (`PainfulStabsPower`)
/// don't need the content crate. Bead `sts2-rs-rb25f`.
pub fn spawn_wound_into_pile(state: &mut CombatState, pile: PileKind) -> CardUid {
    spawn_card_into_pile_with_origin(state, wound_card_pod(), pile, false)
}

/// Build a fresh [`CardId::Wither`] POD (v0.107.1 Aeonglass status card:
/// cost `-1`, `CardType::Status`, `TargetType::None`, UNPLAYABLE). Duplicated
/// in core (cf. [`wound_card_pod`]) so the engine-side `WitheringPresence`
/// power reaction — which lives in `crate::hooks` and cannot reach
/// `sts2-content` — can add a Wither to the player's hand. Keep in sync with
/// `crates/sts2-content/src/cards/status_specs_generated.rs::wither()`. Bead
/// `sts2-rs-v0107-content-port-wb8lk.2`.
#[must_use]
fn wither_card_pod() -> crate::cards::Card {
    crate::cards::Card {
        card_id: crate::cards::CardId::Wither,
        cost: -1,
        card_type: crate::cards::CardType::Status,
        target_type: crate::cards::TargetType::None,
        ..crate::cards::Card::pod_defaults()
    }
}

/// Spawn one [`CardId::Wither`] into `pile`, firing the
/// `after_card_entered_combat` buses (same path as the content-side
/// `cards::status::spawn_wither`). Withering Presence applies on generation.
/// Bead `sts2-rs-v0107-content-port-wb8lk.2`.
pub fn spawn_wither_into_pile(state: &mut CombatState, pile: PileKind) -> CardUid {
    spawn_card_into_pile_with_origin(state, wither_card_pod(), pile, false)
}

fn fire_after_card_entered_combat(
    state: &mut CombatState,
    uid: CardUid,
    pile: PileKind,
    added_by_player: bool,
) {
    if matches!(pile, PileKind::Exhaust) {
        return;
    }
    let _ = crate::relic_effects::dispatch_after_card_entered_combat(state, uid, added_by_player);
    let _ = crate::monster_power_effects::dispatch_after_card_entered_combat_on_monster_powers(
        state, uid,
    );
    if state.player_power_amount(crate::PowerKind::PhantomBlades) > 0 {
        let idx = uid.0.get() as usize - 1;
        if state
            .cards
            .get(idx)
            .is_some_and(|c| c.tags.contains(crate::cards::CardTag::Shiv))
        {
            if let Some(card) = state.cards.get_mut(idx) {
                apply_retain_keyword(card);
            }
        }
    }
    stamp_entered_combat_cost_backfill(state, uid);
}

pub fn stamp_entered_combat_cost_backfill(state: &mut CombatState, uid: CardUid) {
    let idx = uid.0.get() as usize - 1;
    let Some(card) = state.cards.get(idx) else {
        return;
    };
    let (var, reduction) = match card.card_id {
        crate::cards::CardId::BansheesCry => (
            crate::cards::VarKey::BansheesCryCostReduction,
            state.combat_log.ethereal_cards_played_this_combat.saturating_mul(2),
        ),
        crate::cards::CardId::Stomp => (
            crate::cards::VarKey::StompCostReductionThisTurn,
            state.player.cards_played_this_turn[crate::cards::CardType::Attack.index()],
        ),
        crate::cards::CardId::Pinpoint => (
            crate::cards::VarKey::PinpointCostReductionThisTurn,
            state.player.cards_played_this_turn[crate::cards::CardType::Skill.index()],
        ),
        _ => return,
    };
    let card = &mut state.cards[idx];
    // A copy of a card that already received a discount (Juggling's
    // clone of a discounted Stomp) carries that discount: only top it up.
    let shave = i32::try_from(reduction)
        .unwrap_or(i32::MAX)
        .saturating_sub(card.combat_var(var).max(0))
        .max(0)
        .min(i32::from(card.cost.max(0)));
    if shave > 0 {
        if card.card_id == crate::cards::CardId::BansheesCry {
            card.discount_free_this_turn();
        }
        card.cost -= shave as i8;
        let banked = card.combat_var(var);
        card.set_combat_var(var, banked.saturating_add(shave));
    }
}

pub fn spawn_card_into_draw_pile_random_position(
    state: &mut CombatState,
    card: crate::cards::Card,
) -> CardUid {
    let raw = u32::try_from(state.cards.len() + 1).expect("cards arena fits in u32");
    let uid = CardUid::new(raw).expect("non-zero uid");
    let mut card = card;
    card.uid = uid;
    card.set_combat_var(crate::cards::VarKey::GeneratedInCombat, 1);
    // A copy of a card Dampen downgraded is a new card: Dampen's removal
    // does not upgrade it.
    card
        .combat_vars
        .zero(crate::cards::VarKey::DampenDowngradedMarker);
    if crate::combat_loop::combat_is_ending(state) {
        state.cards.push(card);
        return uid;
    }
    // v0.111.0 values for a card minted on a v0.107.1-only path (GH #793).
    card.normalize_for_version(state.game_version);
    state.cards.push(card);
    // Bead `sts2-rs-09x5n` (F2 `HiddenInfoMode::BeliefDraw`): see the
    // matching gate in `spawn_card_into_draw_pile_random` above.
    if state.player.deferred_draw_order {
        crate::cards::insert_into_unknown_sorted(&mut state.player, uid);
    } else {
        let len = state.player.draw.len();
        let idx = state.run_rng.shuffle.next_int(0, len as i32) as usize;
        state.player.draw.insert(idx, uid);
    }
    // This path generates cards for the player, including relic effects
    // such as Tea of Discourtesy that run with an empty Play pile.
    state.player.generated_cards_this_combat =
        state.player.generated_cards_this_combat.saturating_add(1);
    fire_after_card_entered_combat(state, uid, PileKind::Draw, true);
    fire_card_generated_for_combat_powers(state, uid, true);
    uid
}

pub fn spawn_card_into_draw_pile_bottom(
    state: &mut CombatState,
    card: crate::cards::Card,
) -> CardUid {
    let raw = u32::try_from(state.cards.len() + 1).expect("cards arena fits in u32");
    let uid = CardUid::new(raw).expect("non-zero uid");
    let mut card = card;
    card.uid = uid;
    card.set_combat_var(crate::cards::VarKey::GeneratedInCombat, 1);
    // A copy of a card Dampen downgraded is a new card: Dampen's removal
    // does not upgrade it.
    card
        .combat_vars
        .zero(crate::cards::VarKey::DampenDowngradedMarker);
    // v0.111.0 values for a card minted on a v0.107.1-only path (GH #793).
    card.normalize_for_version(state.game_version);
    state.cards.push(card);
    state.player.draw.push(uid);
    fire_after_card_entered_combat(state, uid, PileKind::Draw, true);
    uid
}

/// Allocate a fresh [`CardUid`] for `card` and append it to the player's
/// hand. If the hand is already at [`crate::cards::HAND_LIMIT`] (Python's
/// `MAX_HAND_SIZE = 10`), the new card is routed to the discard pile
/// instead — matching Python's `move_card_to_creature_hand` overflow.
///
/// This is the "materialize a freshly-generated card into hand" primitive
/// — colorless modifiers, sovereign-blade scans, `CollisionCourse` Debris,
/// `Hotfix`, `Largesse`, etc. Distinct from [`spawn_card_into_pile`] with
/// `PileKind::Hand` (which unconditionally pushes into hand and would
/// violate the cap); callers that need overflow-into-discard semantics
/// should prefer this helper.
///
/// Mirrors `sts2-rl-agent@01c094d:sts2_env/core/combat.py::
/// CombatState.move_card_to_creature_hand` (lines 1682–1691):
/// ```text
///     if len(zones["hand"]) < MAX_HAND_SIZE:
///         zones["hand"].append(card)
///     else:
///         zones["discard"].append(card)
/// ```
/// Bead `sts2-rs-7up3`.
pub fn spawn_card_into_hand(state: &mut CombatState, card: crate::cards::Card) -> CardUid {
    let added_by_player = !state.player.play.is_empty();
    spawn_card_into_hand_with_origin(state, card, added_by_player)
}

/// Dual Wield is still in play while its hand selection resolves.
pub fn copy_for_dual_wield(state: &mut CombatState, uid: CardUid) {
    if let Some(template) = state.cards.get(uid.0.get() as usize - 1).copied() {
        let copies = if resolving_card_upgraded(state) { 2 } else { 1 };
        for _ in 0..copies {
            let _ = spawn_card_into_hand(state, template);
        }
    }
}

pub fn spawn_card_into_hand_with_origin(
    state: &mut CombatState,
    card: crate::cards::Card,
    added_by_player: bool,
) -> CardUid {
    let raw = u32::try_from(state.cards.len() + 1).expect("cards arena fits in u32");
    let uid = CardUid::new(raw).expect("non-zero uid");
    let mut card = card;
    card.uid = uid;
    card.set_combat_var(crate::cards::VarKey::GeneratedInCombat, 1);
    // Bolas and Thrumming Hatchet only return if this copy was played.
    card.combat_vars.zero(crate::cards::VarKey::ReturnIfPlayedRound);
    // Music Box can copy Stardust while it is resolving. Only replays of
    // the original play share its captured star count.
    card.combat_vars.zero(crate::cards::VarKey::AutoPlayStarX);
    // A copy of a card Dampen downgraded is a new card: Dampen's removal
    // does not upgrade it.
    card
        .combat_vars
        .zero(crate::cards::VarKey::DampenDowngradedMarker);
    // v0.111.0 values for a card minted on a v0.107.1-only path (GH #793).
    card.normalize_for_version(state.game_version);
    state.cards.push(card);
    // Bead `sts2-rs-8h2q`: log the generation *before* the hand-cap
    // check, matching Python's `_add_generated_cards_to_hand` at
    // `sts2-rl-agent@01c094d:sts2_env/core/combat.py:2260` (the
    // `_generated_cards_combat.append(target)` runs unconditionally —
    // overflow-to-discard still counts). Read by Supermassive via
    // `CombatState::count_player_generated_cards_this_combat`.
    state.player.generated_cards_this_combat =
        state.player.generated_cards_this_combat.saturating_add(1);
    if state.player.hand.len() < crate::cards::HAND_LIMIT {
        state.player.hand.push(uid);
    } else {
        state.player.discard.push(uid);
    }
    let _ = crate::relic_effects::dispatch_after_card_entered_combat(state, uid, true);
    let _ = crate::monster_power_effects::dispatch_after_card_entered_combat_on_monster_powers(
        state, uid,
    );
    // Card-level `AfterCardEnteredCombat` back-fill (bead `sts2-rs-1hlal`): a
    // generated card materialized straight into hand receives any discounts
    // earned before it entered combat. Mirrors the bundle
    // in `fire_after_card_entered_combat`, which the inline dispatch above
    // otherwise duplicates minus this call.
    stamp_entered_combat_cost_backfill(state, uid);
    fire_card_generated_for_combat_powers(state, uid, added_by_player);
    uid
}

// ---------------------------------------------------------------------------
// Cross-pile scan + move-to-hand (bead sts2-rs-9dj5)
// ---------------------------------------------------------------------------
//
// Companion to [`search_pile`] / [`spawn_card_into_hand`]. The Python pin
// at `sts2-rl-agent@01c094d:sts2_env/cards/regent.py::summon_forth`
// (L558-L568) iterates `(combat.draw_pile, combat.discard_pile,
// combat.exhaust_pile)`, snapshots the matches per pile, then calls
// `combat.move_card_to_creature_hand(owner, blade)` on each match —
// which **removes the card from its source pile** before re-inserting it
// into hand (or routing to discard on overflow).
//
// We mirror those two steps for every pile in `piles` order:
//   1. Snapshot the matching `CardUid`s in canonical pile order.
//   2. For each match: remove the uid from its source pile, then push
//      onto `hand` (or `discard` if hand is at `HAND_LIMIT`).
//
// The `owner` parameter is reserved for future multi-owner support —
// the current Rust port models a single-player perspective so every
// card on the player's piles is owned by the player. Mirroring the
// Python signature now means the caller doesn't churn when ownership
// lands later.

/// Scan `piles` for cards matching `predicate` and move every match into
/// the player's hand, removing each from its source pile. Returns the
/// total number of cards moved.
///
/// Each per-pile snapshot is taken **before** mutation, so the helper
/// is robust to in-place removals (the iteration index is recomputed
/// against the live pile on each removal). Cards that overflow the
/// hand cap ([`crate::cards::HAND_LIMIT`]) are routed to `discard`
/// instead — same overflow semantics as
/// [`spawn_card_into_hand`] and Python's
/// `move_card_to_creature_hand` (`sts2_env/core/combat.py:1682-1691`).
///
/// `owner` is currently advisory — the Rust port models the player's
/// piles directly. The parameter is kept for parity with the Python
/// signature so callers don't churn when multi-owner ownership lands.
///
/// Bead `sts2-rs-9dj5`. Unblocks `SummonForth` (Regent rare) which
/// pulls every `SovereignBlade` across draw / discard / exhaust into
/// hand on play.
// Port-pin: sts2-rl-agent@01c094d:sts2_env/cards/regent.py:L558
pub fn scan_piles_and_move_to_hand<F>(
    state: &mut CombatState,
    _owner: CreatureUid,
    piles: &[PileKind],
    mut predicate: F,
) -> usize
where
    F: FnMut(&crate::cards::Card) -> bool,
{
    let mut moved = 0_usize;
    for &pile in piles {
        // Snapshot matches per pile (Python iterates a `list(pile)`
        // copy then calls `move_card_to_creature_hand` per match;
        // the snapshot is what makes the removal-during-iteration safe).
        let mut matches: smallvec::SmallVec<[CardUid; 8]> = smallvec::SmallVec::new();
        for &uid in pile_uids(state, pile) {
            let idx = uid.0.get() as usize - 1;
            if let Some(card) = state.cards.get(idx) {
                if predicate(card) {
                    matches.push(uid);
                }
            }
        }
        for uid in matches {
            // Remove from source pile (skip if a prior iteration on
            // some weird re-entrant predicate already evicted it).
            let removed = remove_uid_from_pile(state, pile, uid);
            if !removed {
                continue;
            }
            // Re-insert into hand with overflow-to-discard cap.
            if state.player.hand.len() < crate::cards::HAND_LIMIT {
                state.player.hand.push(uid);
            } else {
                state.player.discard.push(uid);
            }
            moved += 1;
        }
    }
    moved
}

fn remove_uid_from_pile(state: &mut CombatState, pile: PileKind, uid: CardUid) -> bool {
    match pile {
        PileKind::Draw => {
            if let Some(pos) = state.player.draw.iter().position(|&u| u == uid) {
                state.player.draw.remove(pos);
                return true;
            }
        }
        PileKind::Discard => {
            if let Some(pos) = state.player.discard.iter().position(|&u| u == uid) {
                state.player.discard.remove(pos);
                return true;
            }
        }
        PileKind::Exhaust => {
            if let Some(pos) = state.player.exhaust.iter().position(|&u| u == uid) {
                state.player.exhaust.remove(pos);
                return true;
            }
        }
        PileKind::Hand => {
            if let Some(pos) = state.player.hand.iter().position(|&u| u == uid) {
                state.player.hand.remove(pos);
                return true;
            }
        }
    }
    false
}


/// Locate the player pile that currently contains `uid`, scanning in
/// the canonical order Hand → Draw → Discard → Exhaust. Returns `None`
/// if the card is mid-resolve (in `Play`) or otherwise absent. Mirrors
/// the read-side of Python `_remove_card_from_piles` at
/// `sts2-rl-agent@01c094d:sts2_env/core/combat.py:1755-1760`.
///
/// Bead `sts2-rs-6ynt.2`. Used by every helper below that needs to
/// look up a card's home pile before mutating.
#[must_use]
pub fn find_card_pile(state: &CombatState, uid: CardUid) -> Option<PileKind> {
    if state.player.hand.contains(&uid) {
        return Some(PileKind::Hand);
    }
    if state.player.draw.contains(&uid) {
        return Some(PileKind::Draw);
    }
    if state.player.discard.contains(&uid) {
        return Some(PileKind::Discard);
    }
    if state.player.exhaust.contains(&uid) {
        return Some(PileKind::Exhaust);
    }
    None
}

/// Remove `uid` from whichever player pile contains it (Hand / Draw /
/// Discard / Exhaust). Returns the source `PileKind` on success, or
/// `None` if the card was not found in any non-`Play` pile. The arena
/// entry in `state.cards` is left intact (uids remain stable for any
/// listener still holding a reference).
///
/// Mirrors Python `_remove_card_from_piles` at `combat.py:1755-1760`.
/// Bead `sts2-rs-6ynt.2`.
pub fn remove_card_from_any_pile(state: &mut CombatState, uid: CardUid) -> Option<PileKind> {
    let src = find_card_pile(state, uid)?;
    if remove_uid_from_pile(state, src, uid) {
        Some(src)
    } else {
        None
    }
}

/// Move `uid` from whichever pile currently holds it to `dest`. Returns
/// the source pile on success, or `None` if `uid` was not found in any
/// player pile.
///
/// Destination semantics:
///   * `Hand` — appended; if hand is at [`crate::cards::HAND_LIMIT`],
///     routed to discard instead (matches Python's
///     `move_card_to_creature_hand` overflow at `combat.py:1682-1691`).
///   * `Draw` — `insert(0, uid)` (top of pile, next-drawn) when
///     `random_position == false`; uniform-random index in
///     `[0, draw.len()]` (inclusive — `insert` accepts `==len`) when
///     `random_position == true`, sampled from `state.rng`. Mirrors
///     `insert_card_into_creature_draw_pile(card, random_position=…)`
///     at `combat.py:1737-1753`.
///   * `Discard` / `Exhaust` — `push` (back). Note: `Exhaust` here is
///     a *bookkeeping* move — it does NOT fire `after_card_exhausted`.
///     Use [`exhaust_card_uid`] for the listener-firing path.
///
/// Bead `sts2-rs-6ynt.2`.
pub fn move_card_to_pile(
    state: &mut CombatState,
    uid: CardUid,
    dest: PileKind,
    random_position: bool,
) -> Option<PileKind> {
    let src = remove_card_from_any_pile(state, uid)?;
    match dest {
        PileKind::Hand => {
            if state.player.hand.len() < crate::cards::HAND_LIMIT {
                state.player.hand.push(uid);
            } else {
                state.player.discard.push(uid);
            }
        }
        PileKind::Draw => {
            if random_position && !state.player.draw.is_empty() {
                // Bead `sts2-rs-09x5n` (F2 `HiddenInfoMode::BeliefDraw`):
                // under a deferred-draw-order pile a raw physical-index
                // insert would break the pins + sorted-unknown-middle layout
                // `cards::pop_next_card`'s index arithmetic assumes — fold
                // the card into the canonical (uid-sorted) unknown segment
                // instead, consuming no RNG (a random position inside an
                // order-unobserved region is unobservable). Note this branch
                // reads `combat_card_selection` (a Python-pin shape), NOT
                // the gh#181 `Shuffle`-stream family — the non-deferred
                // behavior below stays byte-identical.
                if state.player.deferred_draw_order {
                    crate::cards::insert_into_unknown_sorted(&mut state.player, uid);
                } else {
                    let len = state.player.draw.len();
                    // Inclusive [0, len] — len+1 possible slots (true append).
                    let idx = state.run_rng.combat_card_selection.next_int(0, len as i32) as usize;
                    state.player.draw.insert(idx, uid);
                }
            } else {
                state.player.draw.insert(0, uid);
            }
        }
        PileKind::Discard => state.player.discard.push(uid),
        PileKind::Exhaust => state.player.exhaust.push(uid),
    }
    Some(src)
}

/// Surgical exhaust of a specific card. Removes `uid` from whichever
/// pile currently holds it (Hand / Draw / Discard — Exhaust is a no-op
/// since the card is already there), pushes onto the exhaust pile, and
/// dual-fires `after_card_exhausted` on both the hooks bus (powers) and
/// the relic-effects bus (relics) in canonical order.
///
/// Returns `true` iff the card was found and exhausted. A card already
/// in the exhaust pile is treated as a no-op (returns `false`) — the
/// listeners have already fired for the original exhaust.
///
/// Mirrors Python `exhaust_card` at
/// `sts2-rl-agent@01c094d:sts2_env/core/combat.py:1717-1726`. Bead
/// `sts2-rs-6ynt.2`. Required by Stoke (Ironclad rare — exhausts every
/// hand card) and any future event/relic that needs to surgically
/// exhaust a non-top-of-draw card.
pub fn exhaust_card_uid(state: &mut CombatState, uid: CardUid) -> bool {
    let Some(src) = find_card_pile(state, uid) else {
        return false;
    };
    if matches!(src, PileKind::Exhaust) {
        return false;
    }
    if !remove_uid_from_pile(state, src, uid) {
        return false;
    }
    state.player.exhaust.push(uid);

    // Resolve typed dispatch contexts from the arena row.
    let idx = uid.0.get() as usize - 1;
    let card = &state.cards[idx];
    let card_id = card.card_id;
    let card_tags = card.tags;
    let card_type = card.card_type;

    // Hooks bus (powers) BEFORE relic-effects bus (relics) — locks the
    // ordering established in `CombatState::exhaust_from_draw_pile` and
    // `combat_loop`'s play-time exhaust path.
    let hook_ctx = crate::hooks::CardCtx {
        card_id: Some(card_id),
        card_uid: Some(uid),
        card_tags,
        card_type: Some(card_type),
    };
    // Surgical card-effect-driven exhaust (Stoke, etc.) — not the
    // end-of-turn ethereal sweep, so `caused_by_ethereal = false`. Bead
    // `sts2-rs-umouk`.
    crate::hooks::dispatch_after_card_exhausted(state, &hook_ctx, false);

    let relic_ctx = crate::relic_effects::CardEventCtx {
        card_id,
        card_uid: Some(uid),
        target: None,
        card_tags,
        energy_spent: 0,
    };
    let _ = crate::relic_effects::dispatch_after_card_exhausted(state, &relic_ctx);
    true
}

/// Replace the arena entry referenced by `old_uid` with the supplied
/// `new_card` POD, reusing the *pile slot* (`old_uid`'s position in
/// whichever pile contains it). The new card is allocated in
/// `state.cards`, its `uid` field is overwritten with the assigned
/// 1-based slot, and the source pile entry at the original index is
/// rewritten to that new uid. Returns the new `CardUid`, or `None` if
/// `old_uid` is not found in any pile (e.g. mid-resolve).
///
/// Mirrors Python `transform_card` at
/// `sts2-rl-agent@01c094d:sts2_env/core/combat.py:1801-1820` — Python
/// rewrites the list slot in place; the Rust port keeps the pile slot
/// and allocates a fresh arena row so the original `Card` POD remains
/// reachable for any in-flight listener that captured the old uid.
/// Bead `sts2-rs-6ynt.2`. Required by PrimalForce (transform every
/// hand Attack into GiantRock), CollisionCourse / Apparition variants,
/// and event-card transformations.
pub fn transform_card_in_place(
    state: &mut CombatState,
    old_uid: CardUid,
    mut new_card: crate::cards::Card,
) -> Option<CardUid> {
    let pile = find_card_pile(state, old_uid)?;
    // Allocate a fresh arena row.
    let raw = u32::try_from(state.cards.len() + 1).expect("cards arena fits in u32");
    let new_uid = CardUid::new(raw).expect("non-zero uid");
    new_card.uid = new_uid;
    new_card.set_combat_var(crate::cards::VarKey::GeneratedInCombat, 1);
    // A copy of a card Dampen downgraded is a new card: Dampen's removal
    // does not upgrade it.
    new_card
        .combat_vars
        .zero(crate::cards::VarKey::DampenDowngradedMarker);
    // v0.111.0 values for a card minted on a v0.107.1-only path (GH #793).
    new_card.normalize_for_version(state.game_version);
    state.cards.push(new_card);
    state.player.generated_cards_this_combat =
        state.player.generated_cards_this_combat.saturating_add(1);
    // Rewrite the pile slot at the original position so iteration
    // order is preserved (Python `target_pile[target_index] = new_card`
    // semantics). The per-pile match is necessary because each
    // `state.player.<pile>` is a `SmallVec` with a different inline
    // capacity, so `&mut`s to different piles have different types.
    match pile {
        PileKind::Hand => {
            let pos = state
                .player
                .hand
                .iter()
                .position(|&u| u == old_uid)
                .expect("uid present per find_card_pile above");
            state.player.hand[pos] = new_uid;
        }
        PileKind::Draw => {
            let pos = state
                .player
                .draw
                .iter()
                .position(|&u| u == old_uid)
                .expect("uid present per find_card_pile above");
            state.player.draw[pos] = new_uid;
        }
        PileKind::Discard => {
            let pos = state
                .player
                .discard
                .iter()
                .position(|&u| u == old_uid)
                .expect("uid present per find_card_pile above");
            state.player.discard[pos] = new_uid;
        }
        PileKind::Exhaust => {
            let pos = state
                .player
                .exhaust
                .iter()
                .position(|&u| u == old_uid)
                .expect("uid present per find_card_pile above");
            state.player.exhaust[pos] = new_uid;
        }
    }
    fire_after_card_entered_combat(state, new_uid, pile, true);
    fire_card_generated_for_combat_powers(state, new_uid, true);
    Some(new_uid)
}

/// Idempotent upgrade of the card at `uid` — calls
/// [`crate::cards::Card::upgrade`] on the arena row. Returns `true`
/// iff the upgrade flag flipped (i.e. the card was previously
/// un-upgraded). Returns `false` for unknown uids.
///
/// This is the surface-level "flag flip" upgrade — full spec-rewrite
/// upgrades (cost / base_damage / base_block / tags from the upgraded
/// `CardSpec`) require an `sts2-content` round-trip and should pair
/// this with [`transform_card_in_place`]. See the `Card::upgrade`
/// doc-comment for the rationale (port-pin
/// `sts2-rl-agent@01c094d:sts2_env/run/run_state.py:259-261`).
///
/// Bead `sts2-rs-6ynt.2`.
pub fn upgrade_card_uid(state: &mut CombatState, uid: CardUid) -> bool {
    let idx = uid.0.get() as usize - 1;
    let version = state.game_version;
    state
        .cards
        .get_mut(idx)
        .is_some_and(|c| c.is_upgradable() && c.upgrade_for(version))
}

/// Clear the `upgraded` flag on the card at `uid`. Returns `true` iff
/// the flag was previously set. The Python pin has no first-class
/// `downgrade_card` — Phase-7 events that "downgrade an upgraded card
/// in your deck" replicate this by re-fetching the un-upgraded spec
/// and calling `transform_card`; this surface lets future Rust ports
/// pick whichever path matches the consumer's parity shape.
///
/// Bead `sts2-rs-6ynt.2`.
pub fn downgrade_card_uid(state: &mut CombatState, uid: CardUid) -> bool {
    let idx = uid.0.get() as usize - 1;
    let Some(card) = state.cards.get_mut(idx) else {
        return false;
    };
    if !card.upgraded {
        return false;
    }
    card.upgraded = false;
    true
}


pub type PlayCardFn = fn(&mut CombatState, target: Option<CreatureUid>) -> EffectResult;

static REGISTRY: OnceLock<RwLock<BTreeMap<CardId, PlayCardFn>>> = OnceLock::new();

/// Dense frozen copy of [`REGISTRY`], read by [`lookup`] once
/// [`freeze_card_tables`] has published it.
static PLAY_TABLE: FrozenCardTable<PlayCardFn> = FrozenCardTable::new();

fn registry() -> &'static RwLock<BTreeMap<CardId, PlayCardFn>> {
    REGISTRY.get_or_init(|| RwLock::new(BTreeMap::new()))
}

/// Register a single handler. Overwrites any previous entry for `card_id`.
pub fn register(card_id: CardId, handler: PlayCardFn) {
    let mut guard = registry().write().expect("dispatch registry poisoned");
    guard.insert(card_id, handler);
    PLAY_TABLE.invalidate();
}

/// Register many handlers in one go. Downstream beads use this per-pool.
pub fn register_many(entries: &[(CardId, PlayCardFn)]) {
    let mut guard = registry().write().expect("dispatch registry poisoned");
    for &(id, f) in entries {
        guard.insert(id, f);
    }
    PLAY_TABLE.invalidate();
}

/// Look up the registered handler for `card_id`, or `None` if absent.
///
/// Runs on every card play. After [`freeze_card_tables`] it is one indexed
/// load from the dense frozen table; before the freeze, or after a
/// registration the freeze has not re-checked, it reads the locked registry.
#[must_use]
pub fn lookup(card_id: CardId) -> Option<PlayCardFn> {
    if let Some(table) = PLAY_TABLE.get() {
        return FrozenCardTable::entry(table, card_id);
    }
    registry()
        .read()
        .expect("dispatch registry poisoned")
        .get(&card_id)
        .copied()
}

/// Dispatch the on-play effect for `card_id`. Returns
/// `EffectResult::NotImplemented` when no handler is registered.
pub fn dispatch(
    state: &mut CombatState,
    card_id: CardId,
    target: Option<CreatureUid>,
) -> EffectResult {
    match lookup(card_id) {
        Some(f) => f(state, target),
        None => EffectResult::NotImplemented,
    }
}

pub fn dispatch_for_card(
    state: &mut CombatState,
    card_uid: CardUid,
    card_id: CardId,
    target: Option<CreatureUid>,
) -> EffectResult {
    let prev = state.resolving_card.replace(card_uid);
    let out = dispatch(state, card_id, target);
    state.resolving_card = prev;
    out
}

pub fn dispatch_for_auto_played_card(
    state: &mut CombatState,
    card_uid: CardUid,
    card_id: CardId,
    target: Option<CreatureUid>,
) -> EffectResult {
    let prev = std::mem::replace(&mut state.combat_log.resolving_auto_play, true);
    let out = dispatch_for_card(state, card_uid, card_id, target);
    state.combat_log.resolving_auto_play = prev;
    out
}

#[must_use]
pub fn resolving_card_uid(state: &CombatState) -> Option<CardUid> {
    state
        .resolving_card
        .or_else(|| state.player.play.last().copied())
}

/// The [`crate::cards::Card`] instance currently being played — the arena
/// entry [`resolving_card_uid`] names. `None` when no card is resolving (or
/// when the uid is not in the arena, which cannot happen in a well-formed
/// state).
#[must_use]
pub fn resolving_card_inst(state: &CombatState) -> Option<&crate::cards::Card> {
    let uid = resolving_card_uid(state)?;
    state.cards.get(uid.0.get() as usize - 1)
}

#[must_use]
pub fn resolving_card_x_value(state: &CombatState) -> i32 {
    let captured = resolving_card_inst(state).map_or(0, |c| c.energy_spent);
    crate::relic_effects::dispatch_modify_x_value(state, captured)
}

#[must_use]
pub fn resolving_card_base_damage(state: &CombatState) -> i32 {
    resolving_card_inst(state).map_or(0, |c| c.base_damage)
}

#[must_use]
pub fn resolving_card_base_block(state: &CombatState) -> i32 {
    resolving_card_inst(state).map_or(0, |c| c.base_block)
}

#[must_use]
pub fn resolving_card_upgraded(state: &CombatState) -> bool {
    resolving_card_inst(state).is_some_and(|c| c.upgraded)
}

/// Number of currently-registered handlers (mostly useful for tests).
#[must_use]
pub fn registered_count() -> usize {
    registry().read().expect("dispatch registry poisoned").len()
}

// ---------------------------------------------------------------------------
// Frozen dense card tables (M06)
// ---------------------------------------------------------------------------
//
// The `CardId`-keyed fn-pointer registries (on-play handlers above, late
// effects below) are filled at content install and then only read, once per
// card play. Reading them through the `RwLock<BTreeMap>` cost two atomic RMWs
// plus a B-tree walk per lookup, and the late-effect sweep walked every pile
// on every play even in a deck that holds no late-effect card. The content
// installer therefore publishes a dense `CardId`-indexed copy of each map as
// its last step ([`freeze_card_tables`]), the same freeze-after-install
// ordering the relic channels use (M02,
// `docs/perf/2026-10-13-engine-speed-exact-design.md`).
//
// Any registration clears the copy's `valid` flag, so readers fall back to the
// locked map until the next freeze re-checks it. A re-install that registers
// the same handlers again (production installs twice) is re-validated by the
// installer's own closing freeze; a different handler keeps the copy invalid
// for as long as the map differs from it. The copy can therefore never answer
// differently from the map.

/// A `CardId`-indexed copy of one fn-pointer registry. See the section note.
struct FrozenCardTable<F: Copy + 'static> {
    table: OnceLock<Box<[Option<F>]>>,
    /// `true` iff `table` matches the registry. Cleared by every
    /// registration; set by [`Self::freeze`] after it compares.
    valid: std::sync::atomic::AtomicBool,
}

impl<F: Copy + 'static> FrozenCardTable<F> {
    const fn new() -> Self {
        Self {
            table: OnceLock::new(),
            valid: std::sync::atomic::AtomicBool::new(false),
        }
    }

    /// The frozen table while it is valid; `None` sends the caller to the
    /// locked registry.
    #[inline]
    fn get(&self) -> Option<&[Option<F>]> {
        if self.valid.load(std::sync::atomic::Ordering::Acquire) {
            self.table.get().map(|t| &**t)
        } else {
            None
        }
    }

    /// `card_id`'s entry in a table returned by [`Self::get`]. Ids past the
    /// end have no registered handler (the table spans the largest key).
    #[inline]
    fn entry(table: &[Option<F>], card_id: CardId) -> Option<F> {
        table.get(card_id as usize).copied().flatten()
    }

    /// Called by every registration, under the registry's write lock.
    fn invalidate(&self) {
        self.valid
            .store(false, std::sync::atomic::Ordering::Release);
    }

    /// Publish `map` as the frozen table, or, when a table is already
    /// published, mark it valid only if `map` still matches it entry for
    /// entry (`addr` gives a handler's address). Call under the registry's
    /// read lock so no registration interleaves.
    fn freeze(&self, map: &BTreeMap<CardId, F>, addr: fn(F) -> usize) {
        let len = map.keys().next_back().map_or(0, |&id| id as usize + 1);
        let mut dense = vec![None; len].into_boxed_slice();
        for (&id, &f) in map {
            dense[id as usize] = Some(f);
        }
        let matches = match self.table.set(dense) {
            Ok(()) => true,
            Err(dense) => self.table.get().is_some_and(|frozen| {
                frozen.len() == dense.len()
                    && frozen.iter().zip(dense.iter()).all(|(a, b)| match (a, b) {
                        (None, None) => true,
                        (Some(a), Some(b)) => addr(*a) == addr(*b),
                        _ => false,
                    })
            }),
        };
        self.valid
            .store(matches, std::sync::atomic::Ordering::Release);
    }
}

// ---------------------------------------------------------------------------
// Card-keyword metadata registry — bead `sts2-rs-6ynt.3.4`
// ---------------------------------------------------------------------------
//
// Mirrors the `EXHAUST` bit of `sts2-content::cards::types::CardKeywords` for
// engine-side lookups inside `combat_loop::play_card`. The handler dispatch
// registry lives one section above — this is a sibling boolean-set so the
// engine can decide whether to route a played card to Discard or Exhaust
// without depending on `sts2-content` (which would create a workspace cycle).
//
// Population: `sts2-content::cards::dispatch::install_default_registry`
// iterates every per-character spec slice (`spec_index::*_SPECS`) and calls
// `register_card_exhausts(id)` for any spec whose `keywords` contains
// `EXHAUST`. Cards never marked are left out of the set; lookups default to
// `false`.
//
// Source-of-truth for the EXHAUST flag: per-card `CardSpec.keywords` in
// `crates/sts2-content/src/cards/*_specs_generated.rs` (scraped from
// `sts2-rl-agent@01c094d:sts2_env/cards/*.py`).

/// Lock-free, install-once membership set keyed by [`CardId`]'s
/// discriminant.
///
/// The per-keyword card registries (EXHAUST / ETHEREAL / UNPLAYABLE /
/// INNATE / RETAIN / SLY) are populated once at content-install and then
/// queried per-card on hot end-of-turn / draw / playability loops. The
/// previous `OnceLock<RwLock<BTreeSet<CardId>>>` paid a global `RwLock`
/// read **plus** a B-tree walk on every query — together the largest
/// remaining dispatch-overhead bucket after the relic-channel and
/// late-effect locks went lock-free (2026-06-13 profile). This replaces
/// both with a single relaxed atomic load + bit test. Bits are only ever
/// set (the sets are insert-only and never cleared), so `Relaxed` is
/// sound: a query never needs to observe ordering relative to other
/// state, only the eventually-published install writes (which complete
/// before any simulation reads).
struct CardIdSet {
    words: [std::sync::atomic::AtomicU64; CARD_ID_SET_WORDS],
}

/// 1024 bits — comfortable headroom over the 579 `CardId` variants at this
/// pin. [`CardIdSet::insert`] debug-asserts the discriminant fits.
const CARD_ID_SET_WORDS: usize = 16;

impl CardIdSet {
    const fn new() -> Self {
        // The `const` operand is the idiomatic way to build a `static`
        // array of atomics; the interior-mutability lint is a false
        // positive here (each array slot is a distinct, independent cell).
        #[allow(clippy::declare_interior_mutable_const)]
        const ZERO: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        Self {
            words: [ZERO; CARD_ID_SET_WORDS],
        }
    }

    #[inline]
    fn insert(&self, card_id: CardId) {
        let i = card_id as usize;
        debug_assert!(
            i < CARD_ID_SET_WORDS * 64,
            "CardId discriminant {i} exceeds CardIdSet capacity; bump CARD_ID_SET_WORDS"
        );
        if let Some(word) = self.words.get(i / 64) {
            word.fetch_or(1u64 << (i % 64), std::sync::atomic::Ordering::Relaxed);
        }
    }

    #[inline]
    fn contains(&self, card_id: CardId) -> bool {
        let i = card_id as usize;
        match self.words.get(i / 64) {
            Some(word) => (word.load(std::sync::atomic::Ordering::Relaxed) >> (i % 64)) & 1 != 0,
            None => false,
        }
    }
}

static EXHAUST_SET: CardIdSet = CardIdSet::new();

/// Mark `card_id` as having the `EXHAUST` keyword. Idempotent.
pub fn register_card_exhausts(card_id: CardId) {
    EXHAUST_SET.insert(card_id);
}

/// Mark every entry in `ids` as having the `EXHAUST` keyword.
pub fn register_many_exhausts(ids: &[CardId]) {
    for &id in ids {
        EXHAUST_SET.insert(id);
    }
}

/// `true` iff `card_id` was registered as EXHAUST. `false` for unregistered
/// cards (the default — most cards go to Discard on play).
#[must_use]
pub fn card_exhausts(card_id: CardId) -> bool {
    EXHAUST_SET.contains(card_id)
}

// ---------------------------------------------------------------------------
// ETHEREAL keyword registry — bead `sts2-rs-6ynt.3.3`
// ---------------------------------------------------------------------------
//
// Sibling to [`EXHAUST_REGISTRY`] above. Mirrors the `ETHEREAL` bit of
// `sts2-content::cards::types::CardKeywords` for engine-side lookups inside
// `combat_loop::end_player_turn_phase_two` (the ETHEREAL expel step). At
// `sts2-rl-agent@01c094d` the canonical ETHEREAL cards are Dazed,
// AscendersBane, Clumsy, Void (plus a handful of monster status cards
// like SweepingGaze).
//
// Population: `sts2-content::cards::dispatch::install_default_registry`
// iterates every per-character spec slice (`spec_index::*_SPECS`) and calls
// `register_card_ethereal(id)` for any spec whose `keywords` contains
// `ETHEREAL`. Cards never marked are left out of the set; lookups default
// to `false`.
//
// Source-of-truth for the ETHEREAL flag: per-card `CardSpec.keywords` in
// `crates/sts2-content/src/cards/*_specs_generated.rs` (scraped from
// `sts2-rl-agent@01c094d:sts2_env/cards/*.py`).

static ETHEREAL_SET: CardIdSet = CardIdSet::new();

/// Mark `card_id` as having the `ETHEREAL` keyword. Idempotent.
pub fn register_card_ethereal(card_id: CardId) {
    ETHEREAL_SET.insert(card_id);
}

/// Mark every entry in `ids` as having the `ETHEREAL` keyword.
pub fn register_many_ethereal(ids: &[CardId]) {
    for &id in ids {
        ETHEREAL_SET.insert(id);
    }
}

/// `true` iff `card_id` was registered as ETHEREAL. `false` for unregistered
/// cards (the default — most cards stay in hand or flush to discard at
/// end-of-turn).
#[must_use]
pub fn card_ethereal(card_id: CardId) -> bool {
    ETHEREAL_SET.contains(card_id)
}

// ---------------------------------------------------------------------------
// UNPLAYABLE keyword registry — bead `sts2-rs-6ynt.8-unplayable`
// ---------------------------------------------------------------------------
//
// Sibling to [`EXHAUST_REGISTRY`] / [`ETHEREAL_REGISTRY`]. Mirrors the
// `UNPLAYABLE` bit of `sts2-content::cards::types::CardKeywords`
// (`CardSpec::is_unplayable`) for engine-side lookups when card bodies
// need to filter pile contents by playability (e.g. Catastrophe's
// `is_unplayable` filter at `sts2_env/cards/colorless.py:73-81`).
// Population follows the same pattern: walk every per-character spec
// slice and `register_card_unplayable(id)` for cards whose keywords
// contain `UNPLAYABLE`.

static UNPLAYABLE_SET: CardIdSet = CardIdSet::new();

/// Mark `card_id` as having the `UNPLAYABLE` keyword. Idempotent.
pub fn register_card_unplayable(card_id: CardId) {
    UNPLAYABLE_SET.insert(card_id);
}

/// `true` iff `card_id` was registered as UNPLAYABLE (Wound, Dazed,
/// Burn, Void, AscendersBane, every curse, etc.). `false` for
/// unregistered cards.
#[must_use]
pub fn card_unplayable(card_id: CardId) -> bool {
    UNPLAYABLE_SET.contains(card_id)
}


static INNATE_SET: CardIdSet = CardIdSet::new();

/// Mark `card_id` as having the `INNATE` keyword. Idempotent.
pub fn register_card_innate(card_id: CardId) {
    INNATE_SET.insert(card_id);
}

/// `true` iff `card_id` was registered as INNATE (MindBlast,
/// DramaticEntrance, Brutality, …). `false` for unregistered cards.
#[must_use]
pub fn card_innate(card_id: CardId) -> bool {
    INNATE_SET.contains(card_id)
}


static RETAIN_SET: CardIdSet = CardIdSet::new();

/// Mark `card_id` as having the `RETAIN` keyword. Idempotent.
pub fn register_card_retain(card_id: CardId) {
    RETAIN_SET.insert(card_id);
}

/// `true` iff `card_id` was registered as RETAIN (Restlessness, and any
/// card whose base keyword set keeps it in hand at end of turn). `false`
/// for unregistered cards (the default — most cards flush to discard).
#[must_use]
pub fn card_retain(card_id: CardId) -> bool {
    RETAIN_SET.contains(card_id)
}

static SLY_SET: CardIdSet = CardIdSet::new();

/// Mark `card_id` as having the `SLY` keyword. Idempotent.
pub fn register_card_sly(card_id: CardId) {
    SLY_SET.insert(card_id);
}

/// `true` iff `card_id` was registered as SLY. `false` for unregistered cards
/// (the default).
#[must_use]
pub fn card_sly(card_id: CardId) -> bool {
    SLY_SET.contains(card_id)
}

#[must_use]
pub fn card_sly_in(card_id: CardId, version: crate::GameVersion) -> bool {
    card_sly(card_id) && !(version >= crate::GameVersion::V0_111_0 && card_id == CardId::Haze)
}

#[must_use]
pub fn card_is_sly(state: &CombatState, uid: CardUid) -> bool {
    state
        .cards
        .get(uid.0.get() as usize - 1)
        .is_some_and(|c| card_sly_in(c.card_id, state.game_version))
        || state.player.sly_this_turn.contains(&uid)
        || state.player.sly_this_combat.contains(&uid)
}

// ---------------------------------------------------------------------------
// Instance-aware keyword resolution — bead `sts2-rs-59atd`
// ---------------------------------------------------------------------------
//
// The `card_{exhausts,ethereal,unplayable}` registries above are keyed by
// `CardId`, which is *shared* between a card's upgraded and un-upgraded
// forms. That makes them un-upgrade-aware: a card whose keyword set changes
// on upgrade (BurningPact drops EXHAUST, Aggression/Afterimage/Entropy gain
// INNATE, some cards gain RETAIN — see `sts2-content`'s
// `card_upgrades_generated::upgrade_delta`) cannot be distinguished from its
// base form by `CardId` alone.
//
// `Card::keyword_override` (set at upgrade time from `CardUpgradeDelta.
// keywords`) carries the *absolute* upgraded keyword set for exactly those
// cards. The `*_inst` helpers below consult that per-instance override when
// present and fall back to the `CardId` registry otherwise — so every
// non-overridden card (the overwhelming majority) is byte-for-byte
// unchanged, and only the upgraded keyword-delta cards diverge.
//
// Behaviour-driving call sites (the ETHEREAL expel in
// `combat_loop::end_player_turn_phase_two`, the EXHAUST-on-play branch in
// `combat_loop::resolve_post_play`, the UNPLAYABLE skip in the playable-card
// enumerator in `lib.rs`) consult the `*_inst` variants. Code paths that
// only have a bare `CardId` (e.g. spec-pool scans) keep using the registry
// functions directly.

/// `true` iff `card` exhausts on play, honoring an upgrade-aware
/// [`Card::keyword_override`] when set and otherwise deferring to the
/// `CardId`-keyed EXHAUST registry. Bead `sts2-rs-59atd`.
#[must_use]
pub fn card_exhausts_inst(card: &Card) -> bool {
    match card.keyword_override {
        Some(k) => k.contains(KeywordOverride::EXHAUST),
        None => card_exhausts(card.card_id),
    }
}

/// `true` iff `card` is ETHEREAL, honoring an upgrade-aware
/// [`Card::keyword_override`] when set and otherwise deferring to the
/// `CardId`-keyed ETHEREAL registry. Bead `sts2-rs-59atd`.
#[must_use]
pub fn card_ethereal_inst(card: &Card) -> bool {
    match card.keyword_override {
        Some(k) => k.contains(KeywordOverride::ETHEREAL),
        None => card_ethereal(card.card_id),
    }
}

/// `true` iff `card` is UNPLAYABLE, honoring an upgrade-aware
/// [`Card::keyword_override`] when set and otherwise deferring to the
/// `CardId`-keyed UNPLAYABLE registry. Bead `sts2-rs-59atd`.
#[must_use]
pub fn card_unplayable_inst(card: &Card) -> bool {
    match card.keyword_override {
        Some(k) => k.contains(KeywordOverride::UNPLAYABLE),
        None => card_unplayable(card.card_id),
    }
}

/// `true` iff `card` is INNATE, honoring an upgrade-aware
/// [`Card::keyword_override`] when set (Aggression/Afterimage/Entropy gain
/// INNATE on upgrade) and otherwise deferring to the `CardId`-keyed INNATE
/// registry. Bead `sts2-rs-2un`.
#[must_use]
pub fn card_innate_inst(card: &Card) -> bool {
    match card.keyword_override {
        Some(k) => k.contains(KeywordOverride::INNATE),
        None => card_innate(card.card_id),
    }
}

/// `true` iff `card` is RETAIN, honoring an upgrade-aware
/// [`Card::keyword_override`] when set (several cards gain RETAIN on
/// upgrade — see `card_upgrades_generated::upgrade_delta`) and otherwise
/// deferring to the `CardId`-keyed RETAIN registry. Drives the
/// keep-in-hand partition of the end-of-turn flush in
/// `combat_loop::end_player_turn_phase_two`. Bead `sts2-rs-o8ixl`.
#[must_use]
pub fn card_retain_inst(card: &Card) -> bool {
    match card.keyword_override {
        Some(k) => k.contains(KeywordOverride::RETAIN),
        None => card_retain(card.card_id),
    }
}

/// Build the engine-tracked [`KeywordOverride`] for `card_id` from the static
/// keyword registries (UNPLAYABLE / ETHEREAL / RETAIN / EXHAUST / INNATE). The
/// core-side counterpart of content's `keyword_override_from(spec.keywords)`,
/// keyed by `CardId` so core can compose a per-instance override without a
/// content dependency. ETERNAL is omitted: removability does not come through
/// this override at all, it comes through the registered
/// [`crate::CardRemovableFn`], which reads content's own effective-keyword
/// set (enchantments included) rather than a per-`CardId` registry.
#[must_use]
pub fn registry_keyword_override(card_id: CardId) -> KeywordOverride {
    let mut kw = KeywordOverride::NONE;
    if card_unplayable(card_id) {
        kw = kw.with(KeywordOverride::UNPLAYABLE);
    }
    if card_ethereal(card_id) {
        kw = kw.with(KeywordOverride::ETHEREAL);
    }
    if card_retain(card_id) {
        kw = kw.with(KeywordOverride::RETAIN);
    }
    if card_exhausts(card_id) {
        kw = kw.with(KeywordOverride::EXHAUST);
    }
    if card_innate(card_id) {
        kw = kw.with(KeywordOverride::INNATE);
    }
    kw
}

/// Layer persistent enchantment keywords onto the card’s current upgrade level.
pub fn apply_enchant_keywords(card: &mut Card) {
    use crate::cards::{EnchantmentId as E, KeywordOverride as K};
    if card.enchantments.is_empty() {
        return;
    }
    let mut kw = card
        .keyword_override
        .unwrap_or_else(|| registry_keyword_override(card.card_id));
    if card.has_enchantment(E::Steady) {
        kw = kw.with(K::RETAIN);
    }
    if card.has_enchantment(E::RoyallyApproved) {
        kw = kw.with(K::INNATE).with(K::RETAIN);
    }
    if card.has_enchantment(E::Goopy) {
        kw = kw.with(K::EXHAUST);
    }
    if card.has_enchantment(E::SoulsPower) {
        kw = K(kw.0 & !K::EXHAUST.0);
    }
    card.keyword_override = Some(kw);
}

pub fn apply_ethereal_keyword(card: &mut Card) {
    let base = card
        .keyword_override
        .unwrap_or_else(|| registry_keyword_override(card.card_id));
    card.keyword_override = Some(base.with(KeywordOverride::ETHEREAL));
}

pub fn apply_retain_keyword(card: &mut Card) {
    let base = card
        .keyword_override
        .unwrap_or_else(|| registry_keyword_override(card.card_id));
    card.keyword_override = Some(base.with(KeywordOverride::RETAIN));
}

#[must_use]
pub fn card_is_any_ally(id: crate::cards::CardId) -> bool {
    use crate::cards::CardId;
    matches!(
        id,
        CardId::BelieveInYou
            | CardId::CoordinateCard
            | CardId::DemonicShield
            | CardId::Ignition
            | CardId::InterceptCard
            | CardId::Largesse
            | CardId::Lift
            | CardId::Mimic
            | CardId::Blaze
            | CardId::ConcoctCard
            | CardId::Constellation
            | CardId::FadeCard
            | CardId::ImitationLearningCard
            | CardId::SoulboundCard
            | CardId::Tutor
    )
}

// ---------------------------------------------------------------------------
// Late-effect bus (bead `sts2-rs-j9x8`)
// ---------------------------------------------------------------------------
//
// Mirrors Python's `register_late_effect(card_id)` registry +
// `_fire_after_card_played_late(played_card)` dispatch site at
// `sts2-rl-agent@01c094d:sts2_env/cards/registry.py:30-62` +
// `sts2_env/core/combat.py:2266-2275`.
//
// The bus fires AFTER the on-play effect dispatch and after both
// `after_card_played` buses (relic-effects + hooks). It walks every
// card in every pile (Hand / Draw / Discard / Exhaust / Play) and
// invokes the registered late-effect for that card's `CardId`. The
// signature receives the *watched* card uid (the card being asked
// "did you want to react to this play?") plus the *played* card's
// [`hooks::CardCtx`].
//
// **State-machine over closures rationale**: the engine state is
// serializable / hashable and used as MCTS-rollout primary state.
// Storing a closure per watched card would push non-`PartialEq` /
// non-`Hash` boxed `Fn` objects into `CombatState`. Instead, we key
// the late-effect by `CardId` (a static fact) and store any
// per-instance scratch on the watched `Card`'s existing
// `combat_vars` slot — same pattern as Rampage / ClawBuff.
//
// **Per-pile iteration**: matches Python's `for state in
// combat_player_states: for pile in state.all_piles`. The Rust port
// has a single player, so we iterate `state.player`'s five piles.
// Cards already in `Play` (the just-played card) ARE visited — this
// is intentional and matches Python (the `watched in combat.hand`
// guard in MakeItSo's late-effect gates the actual move).
//
// **Snapshot semantics**: late-effects can mutate piles (e.g.
// MakeItSo moves the watched card from Exhaust to Hand). We snapshot
// the per-pile uid lists into a single SmallVec before invoking any
// listener so a mid-iteration move does not double-fire or skip a
// neighbouring card. Per-instance dedupe (Python's `seen_ids`) is
// enforced by the snapshot — a single uid appears once.

/// Function-pointer signature for a card's late-effect handler.
///
/// * `state` — mutable engine state (the listener may move cards
///   between piles, deal damage, etc).
/// * `watched_uid` — uid of the card whose late-effect is firing.
/// * `played_ctx` — context of the card whose play *triggered* the
///   late-effect sweep; mirrors the `played_card` argument in
///   Python's `register_late_effect` signature. Carries `card_id`,
///   `card_uid`, `card_type`, `card_tags`.
/// * `energy_spent` — the play's energy value, as seen by after-play relics.
///   This can differ from the X captured on the card for its own effect.
pub type LateEffectFn = fn(
    state: &mut CombatState,
    watched_uid: CardUid,
    played_ctx: &hooks::CardCtx,
    energy_spent: i32,
);

static LATE_REGISTRY: OnceLock<RwLock<BTreeMap<CardId, LateEffectFn>>> = OnceLock::new();

/// Lock-free "the late-effect registry has ≥1 handler" flag. Set on every
/// registration (monotonic — handlers are only ever inserted, never
/// removed), so [`late_effects_empty`] can answer without taking the
/// global `RwLock`. `fire_late_effects` runs on every card play in the
/// MCTS rollout, and its empty-bus early-out was ~4% of fight wall purely
/// in `RwLock::read` futex traffic (2026-06-13 dispatch profile).
static LATE_EFFECTS_NONEMPTY: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Dense frozen copy of [`LATE_REGISTRY`], read by [`fire_late_effects`] once
/// [`freeze_card_tables`] has published it.
static LATE_TABLE: FrozenCardTable<LateEffectFn> = FrozenCardTable::new();

fn late_registry() -> &'static RwLock<BTreeMap<CardId, LateEffectFn>> {
    LATE_REGISTRY.get_or_init(|| RwLock::new(BTreeMap::new()))
}

/// Register a single late-effect handler. Overwrites any previous
/// entry for `card_id`.
pub fn register_late_effect(card_id: CardId, handler: LateEffectFn) {
    let mut guard = late_registry()
        .write()
        .expect("late-effect registry poisoned");
    guard.insert(card_id, handler);
    LATE_TABLE.invalidate();
    drop(guard);
    LATE_EFFECTS_NONEMPTY.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// Register many late-effect handlers in one go.
pub fn register_many_late_effects(entries: &[(CardId, LateEffectFn)]) {
    let mut guard = late_registry()
        .write()
        .expect("late-effect registry poisoned");
    for &(id, f) in entries {
        guard.insert(id, f);
    }
    LATE_TABLE.invalidate();
    drop(guard);
    if !entries.is_empty() {
        LATE_EFFECTS_NONEMPTY.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

/// Look up the registered late-effect for `card_id`, or `None`.
#[must_use]
pub fn lookup_late_effect(card_id: CardId) -> Option<LateEffectFn> {
    late_registry()
        .read()
        .expect("late-effect registry poisoned")
        .get(&card_id)
        .copied()
}

/// `true` iff no late-effect handlers are registered. Fast empty-bus
/// early-out for [`fire_late_effects`] — a lock-free atomic load (the
/// registry is insert-only, so the flag never goes stale in the
/// non-empty direction).
#[must_use]
pub fn late_effects_empty() -> bool {
    !LATE_EFFECTS_NONEMPTY.load(std::sync::atomic::Ordering::Relaxed)
}

/// Walk every card in every player pile (Hand / Draw / Discard /
/// Exhaust / Play) and fire the registered late-effect for that
/// card's `CardId`, passing `played_ctx` as the triggering-play
/// context. No-op when the registry is empty.
///
/// Per-pile snapshots are taken before any listener runs, so a
/// late-effect that moves the watched card across piles does NOT
/// cause the same uid to fire twice (the snapshot was taken pre-move,
/// and we already deduplicate on uid).
pub fn fire_late_effects(state: &mut CombatState, played_ctx: &hooks::CardCtx, energy_spent: i32) {
    if late_effects_empty() {
        return;
    }
    if let Some(table) = LATE_TABLE.get() {
        fire_late_effects_frozen(state, played_ctx, energy_spent, table);
        return;
    }

    // Snapshot the registered late-effect CardIds ONCE (the registry is
    // a handful of entries) so the per-card filter below is a cheap local
    // membership test, not a locked registry lookup per card.
    let registered: smallvec::SmallVec<[crate::cards::CardId; 8]> = late_registry()
        .read()
        .expect("late-effect registry poisoned")
        .keys()
        .copied()
        .collect();

    let mut visit: smallvec::SmallVec<[CardUid; 32]> = smallvec::SmallVec::new();
    let mut seen: smallvec::SmallVec<[CardUid; 32]> = smallvec::SmallVec::new();
    for pile in [
        crate::cards::PileKind::Hand,
        crate::cards::PileKind::Draw,
        crate::cards::PileKind::Discard,
        crate::cards::PileKind::Exhaust,
        crate::cards::PileKind::Play,
    ] {
        for uid in crate::cards::pile_iter(&state.player, pile) {
            let idx = uid.0.get() as usize - 1;
            let Some(card) = state.cards.get(idx) else {
                continue;
            };
            if !registered.contains(&card.card_id) {
                continue;
            }
            if !seen.contains(&uid) {
                seen.push(uid);
                visit.push(uid);
            }
        }
    }

    // Resolve every watched card's handler under a SINGLE registry read
    // lock. The prior code called `lookup_late_effect` per card, re-taking
    // the global `RwLock` for every card in every pile — that per-card
    // relock was ~2.6% of fight wall in the MCTS rollout profile
    // (2026-06-13 flamegraph). The registry is install-time-immutable, so
    // one snapshot covers the whole sweep. Collect (uid, handler) pairs and
    // release the guard BEFORE running any handler: handlers take
    // `&mut CombatState` and a re-entrant `register_late_effect` while we
    // held the read lock would deadlock.
    let mut to_fire: smallvec::SmallVec<[(CardUid, LateEffectFn); 8]> = smallvec::SmallVec::new();
    {
        let guard = late_registry()
            .read()
            .expect("late-effect registry poisoned");
        for watched_uid in visit {
            let idx = watched_uid.0.get() as usize - 1;
            let Some(card) = state.cards.get(idx) else {
                continue;
            };
            if let Some(&handler) = guard.get(&card.card_id) {
                to_fire.push((watched_uid, handler));
            }
        }
    }
    for (watched_uid, handler) in to_fire {
        handler(state, watched_uid, played_ctx, energy_spent);
    }
}

/// [`fire_late_effects`] over the frozen late-effect table: the same sweep
/// (pile order, uid dedup, handlers collected before any runs), with no lock
/// and one indexed load per card.
///
/// It first checks the combat's card arena. Every pile uid indexes that
/// arena, so if no arena card has a late effect the sweep would collect
/// nothing; that check costs one pass over the arena and skips the pile walk
/// on every play in a deck without MakeItSo / RightHandHand.
fn fire_late_effects_frozen(
    state: &mut CombatState,
    played_ctx: &hooks::CardCtx,
    energy_spent: i32,
    table: &[Option<LateEffectFn>],
) {
    if !state
        .cards
        .iter()
        .any(|card| FrozenCardTable::entry(table, card.card_id).is_some())
    {
        return;
    }
    let mut to_fire: smallvec::SmallVec<[(CardUid, LateEffectFn); 8]> = smallvec::SmallVec::new();
    for pile in [
        crate::cards::PileKind::Hand,
        crate::cards::PileKind::Draw,
        crate::cards::PileKind::Discard,
        crate::cards::PileKind::Exhaust,
        crate::cards::PileKind::Play,
    ] {
        for uid in crate::cards::pile_iter(&state.player, pile) {
            let idx = uid.0.get() as usize - 1;
            let Some(card) = state.cards.get(idx) else {
                continue;
            };
            let Some(handler) = FrozenCardTable::entry(table, card.card_id) else {
                continue;
            };
            if !to_fire.iter().any(|&(seen, _)| seen == uid) {
                to_fire.push((uid, handler));
            }
        }
    }
    for (watched_uid, handler) in to_fire {
        handler(state, watched_uid, played_ctx, energy_spent);
    }
}

/// Publish the dense frozen copies of the on-play and late-effect
/// registries, or re-validate them against the registries after a
/// re-install. `sts2-content`'s card installer calls this as its last step;
/// until then (and after any later registration) both tables read the
/// locked registries. See the "Frozen dense card tables" section note.
pub fn freeze_card_tables() {
    {
        let guard = registry().read().expect("dispatch registry poisoned");
        PLAY_TABLE.freeze(&guard, |f| f as usize);
    }
    let guard = late_registry()
        .read()
        .expect("late-effect registry poisoned");
    LATE_TABLE.freeze(&guard, |f| f as usize);
}

/// `true` iff [`lookup`] and [`fire_late_effects`] are both reading their
/// frozen tables (test probe for the install ordering).
#[must_use]
pub fn card_tables_frozen() -> bool {
    PLAY_TABLE.get().is_some() && LATE_TABLE.get().is_some()
}

/// Number of currently-registered late-effect handlers.
#[must_use]
pub fn late_effects_registered_count() -> usize {
    late_registry()
        .read()
        .expect("late-effect registry poisoned")
        .len()
}

// ---------------------------------------------------------------------------
// Character-pool card sampler — bead `sts2-rs-ut1v` Part A
// ---------------------------------------------------------------------------
//
// Function-pointer registry that lets `sts2-core` hooks spawn random
// character-pool cards into hand from inside an `Effect` resolver
// (e.g. `CreativeAi.after_side_turn_start`) without taking a workspace
// dependency on `sts2-content` (the actual sampler lives in
// `sts2-content::cards::colorless::create_character_cards_into_arena`).
//
// `sts2-content::cards::dispatch::install_default_registry` installs the
// content-side trampoline once at boot. Unregistered → returns an empty
// `SmallVec`, so the engine no-ops gracefully in core-only test builds.

/// Sampler signature for "draw `count` random cards from the
/// `character`'s pool filtered to `card_type`, push them into
/// `state.cards`, return the new uids." Implementation lives in
/// `sts2-content::cards::colorless`.
pub type CharacterCardSamplerFn = fn(
    state: &mut CombatState,
    character: crate::potions::CharacterId,
    count: usize,
    card_type: Option<crate::cards::CardType>,
) -> smallvec::SmallVec<[CardUid; 4]>;

static CHARACTER_CARD_SAMPLER: OnceLock<CharacterCardSamplerFn> = OnceLock::new();

/// Register the content-side sampler trampoline. Idempotent — second
/// and subsequent calls are silent no-ops (matches `OnceLock`
/// semantics; the trampoline is content-static and never changes
/// across a process).
pub fn register_character_card_sampler(f: CharacterCardSamplerFn) {
    let _ = CHARACTER_CARD_SAMPLER.set(f);
}

/// Sample `count` cards from `character`'s pool (filtered to
/// `card_type` when `Some`), push them into the arena, and return
/// their uids. Returns an empty `SmallVec` when no sampler has been
/// registered (core-only test build).
#[must_use]
pub fn sample_character_cards(
    state: &mut CombatState,
    character: crate::potions::CharacterId,
    count: usize,
    card_type: Option<crate::cards::CardType>,
) -> smallvec::SmallVec<[CardUid; 4]> {
    match CHARACTER_CARD_SAMPLER.get() {
        Some(f) => f(state, character, count, card_type),
        None => smallvec::SmallVec::new(),
    }
}

/// `true` iff a content-side sampler has been installed.
#[must_use]
pub fn character_card_sampler_installed() -> bool {
    CHARACTER_CARD_SAMPLER.get().is_some()
}

pub type CharacterCardReplacementSamplerFn = fn(
    state: &mut CombatState,
    character: crate::potions::CharacterId,
    count: usize,
    card_type: Option<crate::cards::CardType>,
) -> smallvec::SmallVec<[CardUid; 4]>;

static CHARACTER_CARD_REPLACEMENT_SAMPLER: OnceLock<CharacterCardReplacementSamplerFn> =
    OnceLock::new();

/// Register the content-side with-replacement sampler trampoline.
/// Idempotent — matches [`register_character_card_sampler`] semantics.
pub fn register_character_card_replacement_sampler(f: CharacterCardReplacementSamplerFn) {
    let _ = CHARACTER_CARD_REPLACEMENT_SAMPLER.set(f);
}

#[must_use]
pub fn sample_character_cards_with_replacement(
    state: &mut CombatState,
    character: crate::potions::CharacterId,
    count: usize,
    card_type: Option<crate::cards::CardType>,
) -> smallvec::SmallVec<[CardUid; 4]> {
    match CHARACTER_CARD_REPLACEMENT_SAMPLER.get() {
        Some(f) => f(state, character, count, card_type),
        None => smallvec::SmallVec::new(),
    }
}

pub type TransformToRandomFn = fn(state: &mut CombatState, card_uid: CardUid) -> Option<CardUid>;

static TRANSFORM_TO_RANDOM: OnceLock<TransformToRandomFn> = OnceLock::new();

/// Register the content-side transform-to-random trampoline. Idempotent.
pub fn register_transform_to_random(f: TransformToRandomFn) {
    let _ = TRANSFORM_TO_RANDOM.set(f);
}

/// Transform the card at `card_uid` to a random card from its
/// transform-options pool, in place (RNG off `CombatCardSelection`).
/// Returns the new uid, or `None` when no trampoline is installed
/// (core-only test build) / the card is missing / the pool is empty.
pub fn transform_card_to_random(state: &mut CombatState, card_uid: CardUid) -> Option<CardUid> {
    match TRANSFORM_TO_RANDOM.get() {
        Some(f) => f(state, card_uid),
        None => None,
    }
}

pub type ForgeFn =
    fn(state: &mut CombatState, forger: CreatureUid, amount: i32, source: Option<CardUid>) -> usize;

static FORGE: OnceLock<ForgeFn> = OnceLock::new();

/// Register the content-side forge trampoline. Idempotent.
pub fn register_forge(f: ForgeFn) {
    let _ = FORGE.set(f);
}

/// Forge `amount` for `forger` (the Regent forge mechanic), routing
/// through the content-side trampoline. No-op returning 0 when no
/// trampoline is installed (core-only test build) — matching the
/// other content-delegating primitives. `source` is the originating
/// card uid (`None` for power-triggered forges).
pub fn forge(
    state: &mut CombatState,
    forger: CreatureUid,
    amount: i32,
    source: Option<CardUid>,
) -> usize {
    match FORGE.get() {
        Some(f) => f(state, forger, amount, source),
        None => 0,
    }
}

pub type PlayerGoldReadFn = fn() -> i32;
pub type PlayerGoldSpendFn = fn(amount: i32) -> bool;

static PLAYER_GOLD_READ: OnceLock<PlayerGoldReadFn> = OnceLock::new();
static PLAYER_GOLD_SPEND: OnceLock<PlayerGoldSpendFn> = OnceLock::new();

/// Register the gold-read accessor. Idempotent.
pub fn register_player_gold_read(f: PlayerGoldReadFn) {
    let _ = PLAYER_GOLD_READ.set(f);
}

/// Register the gold-spend accessor. Idempotent.
pub fn register_player_gold_spend(f: PlayerGoldSpendFn) {
    let _ = PLAYER_GOLD_SPEND.set(f);
}

/// Read the player's current gold via the registered accessor; returns
/// `0` when no accessor is installed (core-only test build).
#[must_use]
pub fn read_player_gold() -> i32 {
    PLAYER_GOLD_READ.get().map_or(0, |f| f())
}

/// Attempt to spend `amount` gold via the registered accessor. Returns
/// `true` on success, `false` when the spend fails (insufficient gold
/// or no accessor installed). The accessor is expected to mutate the
/// run-state's gold atomically and return `false` if the balance
/// would go negative — listeners can use the return value as the
/// "gate-and-apply" handshake.
pub fn try_spend_player_gold(amount: i32) -> bool {
    PLAYER_GOLD_SPEND.get().is_some_and(|f| f(amount))
}

pub type PlayerGoldGainFn = fn(amount: i32);

static PLAYER_GOLD_GAIN: OnceLock<PlayerGoldGainFn> = OnceLock::new();

/// Register the gold-gain accessor. Idempotent.
pub fn register_player_gold_gain(f: PlayerGoldGainFn) {
    let _ = PLAYER_GOLD_GAIN.set(f);
}

pub fn gain_player_gold(amount: i32) {
    if amount <= 0 {
        return;
    }
    if let Some(f) = PLAYER_GOLD_GAIN.get() {
        f(amount);
    }
}

/// Generate a single random Attack from the player's character pool,
/// flip its per-instance `VarKey::FreeThisTurn = 1` slot so it plays
/// at cost 0 this turn, and spawn it into hand. Mirrors Python
/// `combat.generate_free_attack_in_hand(owner)` referenced from
/// `sts2-rl-agent@01c094d:sts2_env/relics/shop_event.py::Crossbow`.
///
/// No-op when:
/// - The player has no `character` set (`state.player.character` is
///   `None`).
/// - No content-side `CharacterCardSamplerFn` is installed (core-only
///   test build).
/// - The character pool yields no Attack card (empty
///   `SmallVec` returned by `sample_character_cards`).
///
/// Bead `sts2-rs-zh82z`.
pub fn generate_free_attack_in_hand(state: &mut CombatState) {
    let Some(character) = state.player.character else {
        return;
    };
    let sampled = sample_character_cards(state, character, 1, Some(crate::cards::CardType::Attack));
    let Some(&new_uid) = sampled.first() else {
        return;
    };
    set_card_var(state, new_uid, crate::cards::VarKey::FreeThisTurn, 1);
    route_generated_into_hand(state, &sampled);
}

/// Content-side sampler signature for character-pool ethereal-only
/// card generation. Mirrors Python `combat.generate_ethereal_cards`
/// at `sts2-rl-agent@01c094d:sts2_env/core/combat.py:2163` —
/// `create_distinct_character_cards(character_id, …, require_keyword="ethereal")`.
/// The implementation lives in `sts2-content` because the per-character
/// `*_SPECS` slices are content-static; this trampoline lets sts2-core
/// hooks (BigHat — bead `sts2-rs-fa2o`) sample ethereal cards without
/// taking a workspace dep on sts2-content. Bead `sts2-rs-fa2o`.
pub type CharacterEtherealCardSamplerFn = fn(
    state: &mut CombatState,
    character: crate::potions::CharacterId,
    count: usize,
) -> smallvec::SmallVec<[CardUid; 4]>;

static CHARACTER_ETHEREAL_CARD_SAMPLER: OnceLock<CharacterEtherealCardSamplerFn> = OnceLock::new();

/// Register the content-side ethereal-card sampler. Idempotent —
/// matches `CharacterCardSamplerFn` semantics.
pub fn register_character_ethereal_card_sampler(f: CharacterEtherealCardSamplerFn) {
    let _ = CHARACTER_ETHEREAL_CARD_SAMPLER.set(f);
}

/// Sample up to `count` distinct ethereal cards from `character`'s
/// pool, push them into the arena, and return their uids. Returns
/// an empty `SmallVec` when no sampler has been registered (core-only
/// test build) or when the character's pool contains no ethereal
/// cards. Bead `sts2-rs-fa2o`.
#[must_use]
pub fn sample_character_ethereal_cards(
    state: &mut CombatState,
    character: crate::potions::CharacterId,
    count: usize,
) -> smallvec::SmallVec<[CardUid; 4]> {
    match CHARACTER_ETHEREAL_CARD_SAMPLER.get() {
        Some(f) => f(state, character, count),
        None => smallvec::SmallVec::new(),
    }
}

pub type CharacterCommonCardSamplerFn = fn(
    state: &mut CombatState,
    character: crate::potions::CharacterId,
    count: usize,
) -> smallvec::SmallVec<[CardUid; 4]>;

static CHARACTER_COMMON_CARD_SAMPLER: OnceLock<CharacterCommonCardSamplerFn> = OnceLock::new();

/// Register the content-side Common-rarity sampler. Idempotent — matches
/// [`register_character_card_sampler`] semantics.
pub fn register_character_common_card_sampler(f: CharacterCommonCardSamplerFn) {
    let _ = CHARACTER_COMMON_CARD_SAMPLER.set(f);
}

#[must_use]
pub fn sample_character_common_cards(
    state: &mut CombatState,
    character: crate::potions::CharacterId,
    count: usize,
) -> smallvec::SmallVec<[CardUid; 4]> {
    match CHARACTER_COMMON_CARD_SAMPLER.get() {
        Some(f) => f(state, character, count),
        None => smallvec::SmallVec::new(),
    }
}

/// Content-side sampler signature for character-independent colorless
/// card generation. Mirrors Python `combat.generate_colorless_cards`
/// at `sts2-rl-agent@01c094d:sts2_env/core/combat.py:2182` — samples
/// WITH replacement from the colorless registry
/// (`[create_card(rng.choice(colorless_ids)) for _ in range(count)]`).
/// Independent of [`CharacterEtherealCardSamplerFn`] because the
/// colorless pool is not character-keyed. The implementation lives in
/// sts2-content; this trampoline lets sts2-core hooks (OrangeDough —
/// bead `sts2-rs-7xih`, VexingPuzzlebox — bead `sts2-rs-t7vn`) sample
/// colorless cards without taking a workspace dep on sts2-content.
/// Bead `sts2-rs-7xih`.
pub type ColorlessCardSamplerFn =
    fn(state: &mut CombatState, count: usize) -> smallvec::SmallVec<[CardUid; 4]>;

static COLORLESS_CARD_SAMPLER: OnceLock<ColorlessCardSamplerFn> = OnceLock::new();

/// Register the content-side colorless-card sampler. Idempotent.
pub fn register_colorless_card_sampler(f: ColorlessCardSamplerFn) {
    let _ = COLORLESS_CARD_SAMPLER.set(f);
}

/// Sample `count` colorless cards WITH replacement (Python parity),
/// push them into the arena, and return their uids. Returns an empty
/// `SmallVec` when no sampler has been registered (core-only test
/// build) or when the colorless pool is empty. Bead `sts2-rs-7xih`.
#[must_use]
pub fn sample_colorless_cards(
    state: &mut CombatState,
    count: usize,
) -> smallvec::SmallVec<[CardUid; 4]> {
    match COLORLESS_CARD_SAMPLER.get() {
        Some(f) => f(state, count),
        None => smallvec::SmallVec::new(),
    }
}

static DISTINCT_COLORLESS_CARD_SAMPLER: OnceLock<ColorlessCardSamplerFn> = OnceLock::new();

pub fn register_distinct_colorless_card_sampler(f: ColorlessCardSamplerFn) {
    let _ = DISTINCT_COLORLESS_CARD_SAMPLER.set(f);
}

#[must_use]
pub fn sample_distinct_colorless_cards(
    state: &mut CombatState,
    count: usize,
) -> smallvec::SmallVec<[CardUid; 4]> {
    match DISTINCT_COLORLESS_CARD_SAMPLER.get() {
        Some(f) => f(state, count),
        None => smallvec::SmallVec::new(),
    }
}

pub fn route_generated_into_hand(state: &mut CombatState, uids: &[CardUid]) {
    for &uid in uids {
        state.player.generated_cards_this_combat =
            state.player.generated_cards_this_combat.saturating_add(1);
        let pile = if state.player.hand.len() < crate::cards::HAND_LIMIT {
            state.player.hand.push(uid);
            PileKind::Hand
        } else {
            state.player.discard.push(uid);
            PileKind::Discard
        };
        fire_after_card_entered_combat(state, uid, pile, true);
        fire_card_generated_for_combat_powers(state, uid, true);
    }
}

// ---------------------------------------------------------------------------
// Default handlers (Strike / Defend / Bash / AscendersBane noop)
// ---------------------------------------------------------------------------
//
// The three shipped Ironclad starter cards live here so that sts2-core's
// own integration tests (`crates/sts2-core/tests/play_card.rs`) can install
// the registry without taking a dev-dependency on `sts2-content` (which
// would create a workspace cycle).
//
// `sts2-content::cards::dispatch::install_default_registry` calls this
// function; downstream beads (P6-3 .. P6-7) register their per-character
// pools from `sts2-content::cards::<character>.rs` via `register_many`.
//
// Source: `sts2-rl-agent@01c094d:sts2_env/cards/ironclad_basic.py`.

use std::sync::Once;

static INSTALL_ONCE: Once = Once::new();

/// Install the core/starter dispatch entries (Strike / Defend / Bash /
/// `AscendersBane`). Idempotent — safe to call from multiple boot paths.
/// Downstream character beads must register their pools separately.
pub fn install_default_registry() {
    INSTALL_ONCE.call_once(|| {
        register_many(&[
            (CardId::StrikeIronclad, play_strike_ironclad as PlayCardFn),
            (CardId::DefendIronclad, play_defend_ironclad as PlayCardFn),
            (CardId::Bash, play_bash as PlayCardFn),
            (CardId::AscendersBane, play_noop as PlayCardFn),
        ]);
    });
}

/// Idempotent alias for [`install_default_registry`]. Convenient for tests.
pub fn ensure_installed() {
    install_default_registry();
}

/// Strike (Ironclad). Deal `card.base_damage` to a single enemy.
/// Ports `make_strike_ironclad` in
/// `sts2-rl-agent@01c094d:sts2_env/cards/ironclad_basic.py:48-57`.
fn play_strike_ironclad(state: &mut CombatState, target: Option<CreatureUid>) -> EffectResult {
    let t = target.expect("Strike: Enemy-targeted, engine validated");
    let base = current_card_damage(state);
    let _ = deal_damage_player_to_enemy(state, t, base);
    EffectResult::Resolved
}

/// Defend (Ironclad). Gain `card.base_block` block on the player.
/// Ports `make_defend_ironclad` in `ironclad_basic.py:60-69`.
fn play_defend_ironclad(state: &mut CombatState, _target: Option<CreatureUid>) -> EffectResult {
    let base = current_card_block(state);
    gain_block_player(state, base);
    EffectResult::Resolved
}

fn play_bash(state: &mut CombatState, target: Option<CreatureUid>) -> EffectResult {
    let t = target.expect("Bash: Enemy-targeted, engine validated");
    let base = current_card_damage(state);
    let _ = deal_damage_player_to_enemy(state, t, base);
    let amt = if current_card_upgraded(state) { 3 } else { 2 };
    apply_power_to_enemy(state, t, PowerKind::Vulnerable, amt);
    EffectResult::Resolved
}

fn current_card_upgraded(state: &CombatState) -> bool {
    resolving_card_upgraded(state)
}

/// Noop handler — used for unplayable curses like `AscendersBane` that the
/// engine still routes through dispatch for uniformity.
fn play_noop(_state: &mut CombatState, _target: Option<CreatureUid>) -> EffectResult {
    EffectResult::Resolved
}

fn current_card_damage(state: &CombatState) -> i32 {
    resolving_card_base_damage(state)
}

fn current_card_block(state: &CombatState) -> i32 {
    resolving_card_base_block(state)
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Creature, CreatureUid, IntentHistory, MonsterId, MonsterKind};

    use smallvec::SmallVec;

    fn fresh_state_with_one_enemy() -> (CombatState, CreatureUid) {
        let mut state = CombatState {
            rng: crate::dotnet_rng::Rng::new(0_i32),
            ..Default::default()
        };
        let id = NonZeroU32::new(1).expect("non-zero");
        state.creatures.push(Creature {
            id,
            current_hp: 30,
            max_hp: 30,
            block: 0,
            powers: SmallVec::new(),
            species: Some(MonsterKind::Nibbit),
            intent: None,
            intent_history: IntentHistory::default(),
            monster_id: MonsterId("Nibbit"),
            ai: None,
        });
        let uid = CreatureUid(id);
        state.enemy_uids.push(uid);
        (state, uid)
    }

    #[test]
    fn spawn_card_into_draw_pile_random_consumes_one_shuffle_read() {
        let (mut state, _uid) = fresh_state_with_one_enemy();
        // Seed a 3-card draw pile so the random index has > 1 slot.
        for i in 1..=3u32 {
            state
                .player
                .draw
                .push(CardUid::new(i + 100).expect("non-zero"));
        }
        let before = state.run_rng.shuffle.counter();
        let len_before = state.player.draw.len();
        let uid = spawn_card_into_draw_pile_random(&mut state, wound_card_pod());
        assert_eq!(
            state.run_rng.shuffle.counter(),
            before + 1,
            "exactly one shuffle read per random-position draw insert"
        );
        assert_eq!(state.player.draw.len(), len_before + 1, "card entered draw");
        let idx = state
            .player
            .draw
            .iter()
            .position(|&u| u == uid)
            .expect("inserted card present in draw pile");
        assert!(idx <= len_before, "inserted within inclusive [0, len]");
    }

    #[test]
    fn spawn_card_into_draw_pile_random_reads_shuffle_even_when_empty() {
        let (mut state, _uid) = fresh_state_with_one_enemy();
        assert!(state.player.draw.is_empty());
        let before = state.run_rng.shuffle.counter();
        let uid = spawn_card_into_draw_pile_random(&mut state, wound_card_pod());
        assert_eq!(
            state.run_rng.shuffle.counter(),
            before + 1,
            "empty-draw random insert still draws one shuffle read (C# NextInt(1) Counter++)"
        );
        assert_eq!(state.player.draw.as_slice(), &[uid]);
    }

    #[test]
    fn apply_power_to_enemy_zero_amount_is_noop() {
        let (mut state, uid) = fresh_state_with_one_enemy();
        apply_power_to_enemy(&mut state, uid, PowerKind::Vulnerable, 0);
        assert!(state.powers.is_empty());
        assert!(state.creatures[0].powers.is_empty());
    }

    #[test]
    fn apply_power_to_enemy_creates_then_stacks() {
        let (mut state, uid) = fresh_state_with_one_enemy();
        apply_power_to_enemy(&mut state, uid, PowerKind::Vulnerable, 2);
        assert_eq!(state.powers.len(), 1);
        assert_eq!(state.powers[0].amount, 2);
        // Second application stacks into the existing instance.
        apply_power_to_enemy(&mut state, uid, PowerKind::Vulnerable, 3);
        assert_eq!(state.powers.len(), 1, "stacking, not duplicating");
        assert_eq!(state.powers[0].amount, 5);
    }

    #[test]
    fn apply_instanced_tag_team_does_not_merge() {
        let (mut state, uid) = fresh_state_with_one_enemy();
        apply_power_to_enemy(&mut state, uid, PowerKind::TagTeam, 1);
        assert_eq!(state.powers.len(), 1);
        assert_eq!(state.powers[0].amount, 1);

        // Second application of an instanced power creates a FRESH instance
        // instead of stacking into the first.
        apply_power_to_enemy(&mut state, uid, PowerKind::TagTeam, 1);
        assert_eq!(
            state.powers.len(),
            2,
            "instanced TagTeam: two separate instances, not a merged stack"
        );
        assert!(
            state
                .powers
                .iter()
                .all(|p| p.kind == PowerKind::TagTeam && p.amount == 1),
            "each TagTeam instance carries amount 1"
        );
        assert_eq!(
            state.creatures[0].powers.len(),
            2,
            "the creature links both TagTeam instances"
        );
    }

    #[test]
    fn apply_instanced_knockdown_does_not_merge() {
        let (mut state, uid) = fresh_state_with_one_enemy();
        apply_power_to_enemy(&mut state, uid, PowerKind::Knockdown, 2);
        assert_eq!(state.powers.len(), 1);
        assert_eq!(state.powers[0].amount, 2);

        // Second application of an instanced power creates a FRESH instance
        // instead of stacking the amount-2 into one amount-4 stack.
        apply_power_to_enemy(&mut state, uid, PowerKind::Knockdown, 2);
        assert_eq!(
            state.powers.len(),
            2,
            "instanced Knockdown: two separate instances, not a merged stack"
        );
        assert!(
            state
                .powers
                .iter()
                .all(|p| p.kind == PowerKind::Knockdown && p.amount == 2),
            "each Knockdown instance carries amount 2"
        );
        assert_eq!(
            state.creatures[0].powers.len(),
            2,
            "the creature links both Knockdown instances"
        );
    }

    /// Bead `sts2-rs-orbit-inst` / `sts2-rs-monologue-inst`: `OrbitPower` and
    /// `MonologuePower` are `InstanceType => Instanced` in v0.107.1, so two
    /// applications must leave TWO separate amount-1 instances, not one
    /// amount-2 stack (Regent sweep PLAYER_STATE|ORBIT + PLAYER_STATE|MONOLOGUE:
    /// `player.powers.len` cs=2 rs=1). The instancing decision lives in
    /// `apply_power_to_creature` and is creature-agnostic, so it is pinned here
    /// on an enemy creature like the TagTeam/Knockdown tests above.
    #[test]
    fn apply_instanced_orbit_and_monologue_do_not_merge() {
        assert!(power_kind_is_instanced(PowerKind::Orbit));
        assert!(power_kind_is_instanced(PowerKind::Monologue));
        for kind in [PowerKind::Orbit, PowerKind::Monologue] {
            let (mut state, uid) = fresh_state_with_one_enemy();
            apply_power_to_enemy(&mut state, uid, kind, 1);
            apply_power_to_enemy(&mut state, uid, kind, 1);
            assert_eq!(
                state.powers.len(),
                2,
                "instanced {kind:?}: two separate instances, not a merged stack"
            );
            assert!(
                state.powers.iter().all(|p| p.kind == kind && p.amount == 1),
                "each {kind:?} instance carries amount 1"
            );
            assert_eq!(
                state.creatures[0].powers.len(),
                2,
                "the creature links both {kind:?} instances"
            );
        }
    }

    #[test]
    fn apply_instanced_nightmare_does_not_merge() {
        assert!(power_kind_is_instanced(PowerKind::Nightmare));
        let (mut state, uid) = fresh_state_with_one_enemy();
        apply_power_to_enemy(&mut state, uid, PowerKind::Nightmare, 3);
        apply_power_to_enemy(&mut state, uid, PowerKind::Nightmare, 3);
        assert_eq!(
            state.powers.len(),
            2,
            "instanced Nightmare: two separate instances, not a merged amount-6 stack"
        );
        assert!(
            state
                .powers
                .iter()
                .all(|p| p.kind == PowerKind::Nightmare && p.amount == 3),
            "each Nightmare instance keeps its own clone-count 3"
        );
    }

    #[test]
    fn apply_power_to_dead_enemy_is_noop() {
        let (mut state, uid) = fresh_state_with_one_enemy();
        state.creatures[0].current_hp = 0;
        apply_power_to_enemy(&mut state, uid, PowerKind::Vulnerable, 2);
        assert!(state.powers.is_empty());
    }

    #[test]
    fn apply_power_allow_dead_targets_a_corpse() {
        let (mut state, uid) = fresh_state_with_one_enemy();
        state.creatures[0].current_hp = 0;
        apply_power_to_creature_allow_dead(&mut state, uid, PowerKind::MonarchsGazeStrengthDown, 2);
        assert_eq!(state.powers.len(), 1, "corpse receives the power");
        assert_eq!(state.powers[0].kind, PowerKind::MonarchsGazeStrengthDown);
        assert_eq!(state.creatures[0].powers.len(), 1, "linked on the corpse");
    }

    #[test]
    fn apply_power_allow_dead_still_blocked_when_combat_over() {
        let (mut state, uid) = fresh_state_with_one_enemy();
        state.creatures[0].current_hp = 0;
        state.is_over = true;
        apply_power_to_creature_allow_dead(&mut state, uid, PowerKind::MonarchsGazeStrengthDown, 2);
        assert!(
            state.powers.is_empty(),
            "combat-over blocks even allow_dead"
        );
    }

    /// Bead `sts2-rs-jyd15`: the `amount <= 0` entry clamp must reject a
    /// NEGATIVE amount the same way it rejects zero — neither create a
    /// power on an empty creature nor subtract from an existing stack.
    /// `apply_power_to_*` is a one-directional "gain" surface; removal /
    /// decrement flows through the duration-tick (`Effect::TickPowerOrSkip`)
    /// and `Effect::DecrementPowerAmount` paths, not through a negative gain.
    #[test]
    fn apply_power_negative_amount_is_noop_on_empty_and_existing() {
        let (mut state, uid) = fresh_state_with_one_enemy();
        // Negative on an empty creature: no power created.
        apply_power_to_enemy(&mut state, uid, PowerKind::Vulnerable, -5);
        assert!(
            state.powers.is_empty(),
            "negative gain must not create a power"
        );
        assert!(state.creatures[0].powers.is_empty());

        // Negative on an existing stack: amount unchanged (not subtracted).
        apply_power_to_enemy(&mut state, uid, PowerKind::Vulnerable, 4);
        assert_eq!(state.powers[0].amount, 4);
        apply_power_to_enemy(&mut state, uid, PowerKind::Vulnerable, -3);
        assert_eq!(
            state.powers[0].amount, 4,
            "negative gain is a noop — it does NOT decrement the existing stack"
        );
        assert_eq!(state.powers.len(), 1, "no duplicate instance created");
    }

    #[test]
    fn artifact_negates_debuff_and_consumes_one_stack() {
        let (mut state, uid) = fresh_state_with_one_enemy();
        // Artifact is a buff, applied normally.
        apply_power_to_enemy(&mut state, uid, PowerKind::Artifact, 2);
        assert_eq!(state.powers.len(), 1);
        assert_eq!(state.powers[0].kind, PowerKind::Artifact);
        assert_eq!(state.powers[0].amount, 2);

        // First debuff negated: Artifact 2 -> 1, no Vulnerable instance.
        apply_power_to_enemy(&mut state, uid, PowerKind::Vulnerable, 3);
        assert_eq!(
            state.powers.len(),
            1,
            "Vulnerable negated — only Artifact remains"
        );
        assert_eq!(state.powers[0].kind, PowerKind::Artifact);
        assert_eq!(state.powers[0].amount, 1, "one Artifact stack consumed");

        // Second debuff consumes the last stack: Artifact removed.
        apply_power_to_enemy(&mut state, uid, PowerKind::Weak, 2);
        assert!(
            state.powers.is_empty(),
            "Artifact fully consumed and Weak negated"
        );
        assert!(state.creatures[0].powers.is_empty());

        // With no Artifact left the next debuff lands normally.
        apply_power_to_enemy(&mut state, uid, PowerKind::Vulnerable, 2);
        assert_eq!(state.powers.len(), 1);
        assert_eq!(state.powers[0].kind, PowerKind::Vulnerable);
        assert_eq!(state.powers[0].amount, 2);
    }

    #[test]
    fn artifact_negated_doom_does_not_arm_deaths_door() {
        let (mut state, uid) = fresh_state_with_one_enemy();

        // Doom onto an Artifact-bearing enemy: negated, flag stays false.
        apply_power_to_enemy(&mut state, uid, PowerKind::Artifact, 1);
        apply_power_to_enemy(&mut state, uid, PowerKind::Doom, 10);
        assert!(
            !state.combat_log.doom_applied_by_player_this_turn,
            "Artifact-negated Doom records no entry → DeathsDoor not armed"
        );
        assert!(
            !state.powers.iter().any(|p| p.kind == PowerKind::Doom),
            "Doom was negated (no instance), Artifact consumed"
        );

        // Now the Artifact is spent; a real Doom lands and arms the flag.
        apply_power_to_enemy(&mut state, uid, PowerKind::Doom, 10);
        assert!(
            state.combat_log.doom_applied_by_player_this_turn,
            "a landed Doom arms DeathsDoor's 3x block"
        );
    }

    /// Bead `sts2-rs-zdjjx`: Artifact only guards against debuffs — a buff
    /// (Strength) applied to an Artifact-bearing creature must NOT consume a
    /// stack and must land normally.
    #[test]
    fn artifact_does_not_block_buffs() {
        let (mut state, uid) = fresh_state_with_one_enemy();
        apply_power_to_enemy(&mut state, uid, PowerKind::Artifact, 1);
        apply_power_to_enemy(&mut state, uid, PowerKind::Strength, 2);
        let artifact = state
            .powers
            .iter()
            .find(|p| p.kind == PowerKind::Artifact)
            .expect("Artifact intact");
        assert_eq!(artifact.amount, 1, "a buff must not consume Artifact");
        let strength = state
            .powers
            .iter()
            .find(|p| p.kind == PowerKind::Strength)
            .expect("Strength applied");
        assert_eq!(strength.amount, 2);
    }

    #[test]
    fn q6bix_fasten_adds_block_on_defend_tagged_card() {
        use crate::cards::CardTag;
        let mut state = CombatState {
            rng: crate::dotnet_rng::Rng::new(0_i32),
            ..Default::default()
        };
        state.player.current_hp = 80;
        state.player.max_hp = 80;
        let player_uid = state.init_player_creature();
        apply_power_to_creature(&mut state, player_uid, PowerKind::Fasten, 5);
        // Originating Defend-tagged card sits on top of the play pile.
        let defend = spawn_card_into_pile(
            &mut state,
            placeholder_card(crate::cards::CardId::DefendIronclad),
            PileKind::Hand,
        );
        state.player.hand.retain(|u| *u != defend);
        state.player.play.push(defend);
        let idx = defend.0.get() as usize - 1;
        state.cards[idx].tags = state.cards[idx].tags.with(CardTag::Defend);
        gain_block_player(&mut state, 5);
        assert_eq!(
            state.player.block, 10,
            "Fasten(5) folds +5 onto a Defend card's 5 block"
        );
    }

    /// q6bix F-N counter-case: Fasten only fires for Defend-tagged sources.
    /// Block gained while a non-Defend card is the originating play is
    /// unmodified.
    #[test]
    fn q6bix_fasten_skips_non_defend_card() {
        let mut state = CombatState {
            rng: crate::dotnet_rng::Rng::new(0_i32),
            ..Default::default()
        };
        state.player.current_hp = 80;
        state.player.max_hp = 80;
        let player_uid = state.init_player_creature();
        apply_power_to_creature(&mut state, player_uid, PowerKind::Fasten, 5);
        // A Strike (no Defend tag) is the originating play.
        let strike = spawn_card_into_pile(
            &mut state,
            placeholder_card(crate::cards::CardId::StrikeIronclad),
            PileKind::Hand,
        );
        state.player.hand.retain(|u| *u != strike);
        state.player.play.push(strike);
        gain_block_player(&mut state, 5);
        assert_eq!(
            state.player.block, 5,
            "Fasten must not fold block for a non-Defend originating card"
        );
    }

    #[test]
    fn apply_power_stacking_saturates_at_i32_max() {
        let (mut state, uid) = fresh_state_with_one_enemy();
        apply_power_to_enemy(&mut state, uid, PowerKind::Strength, i32::MAX);
        assert_eq!(state.powers[0].amount, i32::MAX);
        // Another large stack must saturate, not overflow.
        apply_power_to_enemy(&mut state, uid, PowerKind::Strength, 100);
        assert_eq!(
            state.powers[0].amount,
            i32::MAX,
            "saturating_add clamps at i32::MAX rather than overflowing"
        );
        assert_eq!(state.powers.len(), 1);
    }

    /// Bead `sts2-rs-vt7n`: the creature-keyed primitive installs powers
    /// on the player-slot just as it does for enemy slots. This unblocks
    /// the `SwordOfJade` / `EmberTea` / `FakeSneckoEye` listener bodies
    /// in bead `sts2-rs-46ms` which need to push `Strength` / `Confused`
    /// onto the player's `Creature` mirror.
    #[test]
    fn apply_power_to_creature_targets_player_slot() {
        let mut state = CombatState {
            rng: crate::dotnet_rng::Rng::new(0_i32),
            ..Default::default()
        };
        state.player.current_hp = 50;
        state.player.max_hp = 50;
        let player_uid = state.init_player_creature();

        // First apply: creates the Strength instance on the player's
        // Creature mirror.
        apply_power_to_creature(&mut state, player_uid, PowerKind::Strength, 2);
        assert_eq!(state.powers.len(), 1, "Strength instance pushed");
        assert_eq!(state.powers[0].kind, PowerKind::Strength);
        assert_eq!(state.powers[0].amount, 2);

        // Read back through the standard accessor path: locate the
        // player's Creature by uid and inspect its `powers` SmallVec.
        let player_creature = state
            .creatures
            .iter()
            .find(|c| c.id == player_uid.0)
            .expect("player creature present after init_player_creature");
        assert_eq!(player_creature.powers.len(), 1);
        let attached_power_id = player_creature.powers[0].0;
        let power = state
            .powers
            .iter()
            .find(|p| p.id == attached_power_id)
            .expect("PowerUid resolves to a Power record");
        assert_eq!(power.kind, PowerKind::Strength);
        assert_eq!(power.amount, 2);

        // Second apply: stacks additively rather than duplicating.
        apply_power_to_creature(&mut state, player_uid, PowerKind::Strength, 3);
        assert_eq!(state.powers.len(), 1, "stacking, not duplicating");
        assert_eq!(state.powers[0].amount, 5);
    }

    #[test]
    fn f_d_positive_stack_removes_power_at_zero() {
        let (mut state, uid) = fresh_state_with_one_enemy();
        apply_power_to_enemy(&mut state, uid, PowerKind::Strength, 3);
        state.powers[0].amount = -10;
        // Revert: +10 Strength lands the stack at exactly 0.
        apply_power_to_creature(&mut state, uid, PowerKind::Strength, 10);
        assert!(
            state.powers.is_empty(),
            "Strength(0) must be removed, not linger"
        );
        assert!(
            state.creatures[0].powers.is_empty(),
            "creature's power-uid list must drop the removed instance"
        );
    }

    /// q6bix F-D (applier variant): same remove-at-0 invariant for the
    /// applier-carrying positive-stack entry point.
    #[test]
    fn f_d_positive_stack_with_applier_removes_power_at_zero() {
        let (mut state, uid) = fresh_state_with_one_enemy();
        apply_power_to_enemy(&mut state, uid, PowerKind::Strength, 3);
        state.powers[0].amount = -7;
        apply_power_to_creature_with_applier(&mut state, uid, PowerKind::Strength, 7, None);
        assert!(
            state.powers.is_empty(),
            "Strength(0) must be removed via the applier path too"
        );
        assert!(state.creatures[0].powers.is_empty());
    }

    /// q6bix F-D guard: a positive stack that nets to a NON-zero result
    /// (e.g. -10 + 3 = -7) must NOT be removed — Strength can legitimately
    /// stay negative.
    #[test]
    fn f_d_positive_stack_keeps_nonzero_negative_result() {
        let (mut state, uid) = fresh_state_with_one_enemy();
        apply_power_to_enemy(&mut state, uid, PowerKind::Strength, 3);
        state.powers[0].amount = -10;
        apply_power_to_creature(&mut state, uid, PowerKind::Strength, 3);
        assert_eq!(state.powers.len(), 1, "non-zero result persists");
        assert_eq!(state.powers[0].amount, -7);
    }

    // -----------------------------------------------------------------
    // sts2-rs-5om: pile-search + card-spawn primitives
    // -----------------------------------------------------------------

    fn placeholder_card(card_id: crate::cards::CardId) -> crate::cards::Card {
        crate::cards::Card {
            uid: CardUid::new(u32::MAX).expect("placeholder, reassigned by spawn"),
            card_id,
            cost: 0,
            card_type: crate::cards::CardType::Status,
            target_type: crate::cards::TargetType::None,
            upgraded: false,
            base_damage: 0,
            base_block: 0,
            combat_vars: crate::cards::CombatVars::new(),
            enchantments: crate::cards::CardEnchantments::new(),
            tags: crate::cards::CardTags::NONE,
            energy_spent: 0,
            base_replay_count: 0,
            keyword_override: None,
            affliction: None,
        }
    }

    #[test]
    fn smokestack_damages_enemies_when_player_generates_status() {
        let (mut state, enemy) = fresh_state_with_one_enemy();
        let pid = NonZeroU32::new(1).expect("nz");
        state.powers.push(crate::Power {
            id: pid,
            kind: PowerKind::Smokestack,
            amount: 5,
            counter: 0,
            applier: None,
            skip_next_tick: false,
        });
        state.player.powers.push(crate::PowerUid(pid));
        // Player is mid-card-play (a card sits in the Play pile).
        state.player.play.push(CardUid::new(999).expect("nz"));

        let _ = spawn_card_into_pile(
            &mut state,
            placeholder_card(crate::cards::CardId::Void),
            PileKind::Discard,
        );

        let hp = state
            .creatures
            .iter()
            .find(|c| c.id == enemy.0)
            .map(|c| c.current_hp)
            .expect("enemy");
        assert_eq!(hp, 25, "Smokestack(5) deals 5 to the enemy on status gen");
    }

    #[test]
    fn arsenal_grants_strength_on_player_card_generation() {
        let (mut state, _enemy) = fresh_state_with_one_enemy();
        let pid = NonZeroU32::new(1).expect("nz");
        state.powers.push(crate::Power {
            id: pid,
            kind: PowerKind::Arsenal,
            amount: 1,
            counter: 0,
            applier: None,
            skip_next_tick: false,
        });
        state.player.powers.push(crate::PowerUid(pid));
        // Player is mid-card-play (a card sits in the Play pile).
        state.player.play.push(CardUid::new(999).expect("nz"));

        // Generate a card into hand (ManifestAuthority path).
        let _ = spawn_card_into_hand(&mut state, placeholder_card(crate::cards::CardId::Void));
        assert_eq!(
            state.player_power_amount(PowerKind::Strength),
            1,
            "Arsenal(1) grants 1 Strength on the first generated card"
        );

        // A second generated card (into a pile) grants another Strength.
        let _ = spawn_card_into_pile(
            &mut state,
            placeholder_card(crate::cards::CardId::Void),
            PileKind::Discard,
        );
        assert_eq!(
            state.player_power_amount(PowerKind::Strength),
            2,
            "each player-generated card grants Arsenal Strength"
        );
    }

    /// Arsenal does NOT fire when the play pile is empty (enemy-turn or
    /// non-player generation has `addedByPlayer == false`).
    #[test]
    fn arsenal_inert_when_not_mid_card_play() {
        let (mut state, _enemy) = fresh_state_with_one_enemy();
        let pid = NonZeroU32::new(1).expect("nz");
        state.powers.push(crate::Power {
            id: pid,
            kind: PowerKind::Arsenal,
            amount: 1,
            counter: 0,
            applier: None,
            skip_next_tick: false,
        });
        state.player.powers.push(crate::PowerUid(pid));
        // Play pile empty → not a player-generated card.
        let _ = spawn_card_into_hand(&mut state, placeholder_card(crate::cards::CardId::Void));
        assert_eq!(
            state.player_power_amount(PowerKind::Strength),
            0,
            "no Arsenal Strength outside a player card play"
        );
    }

    /// Smokestack does NOT fire when the play pile is empty (enemy-turn
    /// monster-added statuses like Wound/Slimed have `addedByPlayer == false`).
    #[test]
    fn smokestack_inert_when_not_mid_card_play() {
        let (mut state, enemy) = fresh_state_with_one_enemy();
        let pid = NonZeroU32::new(1).expect("nz");
        state.powers.push(crate::Power {
            id: pid,
            kind: PowerKind::Smokestack,
            amount: 5,
            counter: 0,
            applier: None,
            skip_next_tick: false,
        });
        state.player.powers.push(crate::PowerUid(pid));
        // Play pile empty → not a player-generated status.
        let _ = spawn_card_into_pile(
            &mut state,
            placeholder_card(crate::cards::CardId::Wound),
            PileKind::Discard,
        );
        let hp = state
            .creatures
            .iter()
            .find(|c| c.id == enemy.0)
            .map(|c| c.current_hp)
            .expect("enemy");
        assert_eq!(hp, 30, "no Smokestack damage outside a player card play");
    }

    /// Give the player `kind`(`amount`) — the status-generation reaction tests
    /// all need a player-side power record and the surrounding tests hand-roll
    /// the same six lines.
    fn grant_player_power(state: &mut CombatState, kind: PowerKind, amount: i32) {
        let raw = u32::try_from(state.powers.len() + 1).expect("power arena fits in u32");
        let pid = NonZeroU32::new(raw).expect("nz");
        state.powers.push(crate::Power {
            id: pid,
            kind,
            amount,
            counter: 0,
            applier: None,
            skip_next_tick: false,
        });
        state.player.powers.push(crate::PowerUid(pid));
    }

    #[test]
    fn trash_to_treasure_channels_one_orb_per_stack_on_status_generation() {
        let (mut state, _enemy) = fresh_state_with_one_enemy();
        state.player.orbs = crate::orbs::OrbSlots::with_capacity(3);
        grant_player_power(&mut state, PowerKind::TrashToTreasure, 2);
        // Player is mid-card-play (a card sits in the Play pile).
        state.player.play.push(CardUid::new(999).expect("nz"));

        let _ = spawn_card_into_pile(
            &mut state,
            placeholder_card(crate::cards::CardId::Void),
            PileKind::Discard,
        );

        assert_eq!(
            state.player.orbs.filled_len(),
            2,
            "TrashToTreasure(2) channels 2 orbs on a player-generated Status"
        );
    }

    #[test]
    fn trash_to_treasure_consumes_one_combat_orbs_read_per_stack() {
        let (mut state, _enemy) = fresh_state_with_one_enemy();
        state.player.orbs = crate::orbs::OrbSlots::with_capacity(3);
        grant_player_power(&mut state, PowerKind::TrashToTreasure, 3);
        state.player.play.push(CardUid::new(999).expect("nz"));

        let before = state.run_rng.combat_orbs.counter();
        let _ = spawn_card_into_pile(
            &mut state,
            placeholder_card(crate::cards::CardId::Void),
            PileKind::Discard,
        );
        assert_eq!(
            state.run_rng.combat_orbs.counter() - before,
            3,
            "one combat_orbs roll per TrashToTreasure stack"
        );
    }

    #[test]
    fn trash_to_treasure_inert_for_non_status_card() {
        let (mut state, _enemy) = fresh_state_with_one_enemy();
        state.player.orbs = crate::orbs::OrbSlots::with_capacity(3);
        grant_player_power(&mut state, PowerKind::TrashToTreasure, 2);
        state.player.play.push(CardUid::new(999).expect("nz"));

        let _ = spawn_card_into_pile(&mut state, rocket_punch_card(), PileKind::Discard);
        assert_eq!(
            state.player.orbs.filled_len(),
            0,
            "no orbs for a generated non-Status card"
        );
        assert_eq!(
            state.run_rng.combat_orbs.counter(),
            0,
            "and no combat_orbs read"
        );
    }

    #[test]
    fn trash_to_treasure_inert_when_not_mid_card_play() {
        let (mut state, _enemy) = fresh_state_with_one_enemy();
        state.player.orbs = crate::orbs::OrbSlots::with_capacity(3);
        grant_player_power(&mut state, PowerKind::TrashToTreasure, 2);
        // Play pile empty → not a player-generated status.
        let _ = spawn_card_into_pile(
            &mut state,
            placeholder_card(crate::cards::CardId::Wound),
            PileKind::Discard,
        );
        assert_eq!(
            state.player.orbs.filled_len(),
            0,
            "no orbs outside a player card play"
        );
    }

    /// The channel goes through [`crate::orbs::channel_orb`], so a belt that is
    /// already full evokes its front orb instead of growing past capacity.
    #[test]
    fn trash_to_treasure_overflows_a_full_belt_instead_of_growing_it() {
        let (mut state, _enemy) = fresh_state_with_one_enemy();
        state.player.orbs = crate::orbs::OrbSlots::with_capacity(1);
        grant_player_power(&mut state, PowerKind::TrashToTreasure, 3);
        state.player.play.push(CardUid::new(999).expect("nz"));

        let _ = spawn_card_into_pile(
            &mut state,
            placeholder_card(crate::cards::CardId::Void),
            PileKind::Discard,
        );
        assert_eq!(
            state.player.orbs.filled_len(),
            1,
            "a 1-slot belt holds one orb; the other two overflow-evoke"
        );
    }

    #[test]
    fn trash_to_treasure_can_channel_every_orb_kind() {
        use crate::orbs::OrbKind;
        let mut seen = std::collections::HashSet::new();
        for seed in 0..200_i32 {
            let (mut state, _enemy) = fresh_state_with_one_enemy();
            state.player.orbs = crate::orbs::OrbSlots::with_capacity(3);
            state.run_rng.combat_orbs = crate::dotnet_rng::Rng::with_name(seed, "combat_orbs");
            grant_player_power(&mut state, PowerKind::TrashToTreasure, 1);
            state.player.play.push(CardUid::new(999).expect("nz"));
            let _ = spawn_card_into_pile(
                &mut state,
                placeholder_card(crate::cards::CardId::Void),
                PileKind::Discard,
            );
            for orb in &state.player.orbs.slots {
                if !orb.is_empty() {
                    seen.insert(OrbKind::of(orb));
                }
            }
        }
        assert_eq!(
            seen.len(),
            5,
            "all five valid orbs must be reachable; saw {seen:?}"
        );
    }

    #[test]
    fn smokestack_fires_for_a_status_generated_into_hand() {
        let (mut state, enemy) = fresh_state_with_one_enemy();
        grant_player_power(&mut state, PowerKind::Smokestack, 5);
        state.player.play.push(CardUid::new(999).expect("nz"));

        let _ = spawn_card_into_hand(&mut state, placeholder_card(crate::cards::CardId::Void));

        let hp = state
            .creatures
            .iter()
            .find(|c| c.id == enemy.0)
            .map(|c| c.current_hp)
            .expect("enemy");
        assert_eq!(hp, 25, "Smokestack(5) fires on a hand-generated status");
    }

    /// A 2-cost RocketPunch (Attack) placeholder for the status-generation
    /// reaction tests — overrides the default 0-cost/Status placeholder.
    fn rocket_punch_card() -> crate::cards::Card {
        crate::cards::Card {
            cost: 2,
            card_type: crate::cards::CardType::Attack,
            target_type: crate::cards::TargetType::Enemy,
            ..placeholder_card(crate::cards::CardId::RocketPunch)
        }
    }

    #[test]
    fn rocketpunch_freed_when_player_generates_status() {
        let (mut state, _enemy) = fresh_state_with_one_enemy();
        let rp = spawn_card_into_pile(&mut state, rocket_punch_card(), PileKind::Hand);
        assert_eq!(
            crate::hooks::effective_card_cost(&state, rp),
            2,
            "RocketPunch starts at base cost 2"
        );
        // Player is mid-card-play → generated card is `addedByPlayer`.
        state.player.play.push(CardUid::new(999).expect("nz"));
        let _ = spawn_card_into_pile(
            &mut state,
            placeholder_card(crate::cards::CardId::Dazed),
            PileKind::Discard,
        );
        assert_eq!(
            crate::hooks::effective_card_cost(&state, rp),
            0,
            "player-generated Status makes RocketPunch free until played"
        );
    }

    /// The TeaOfDiscourtesy path: a Status spawned via the random-position
    /// draw-pile primitive fires the reaction with `addedByPlayer: true`
    /// EVEN at combat start (empty Play pile) — the exact Defect seed-111 case.
    #[test]
    fn rocketpunch_freed_by_combat_start_random_position_status() {
        let (mut state, _enemy) = fresh_state_with_one_enemy();
        // Live combat: the random-position spawn only runs (and fires its
        // reactions) while combat is in progress; a `Default` player has 0 HP,
        // which `combat_is_ending` treats as a pending loss.
        state.player.current_hp = 80;
        state.player.max_hp = 80;
        let rp = spawn_card_into_pile(&mut state, rocket_punch_card(), PileKind::Hand);
        // Empty Play pile (combat start). Tea seeds Dazed into the draw pile.
        assert!(state.player.play.is_empty());
        let _ = spawn_card_into_draw_pile_random_position(
            &mut state,
            placeholder_card(crate::cards::CardId::Dazed),
        );
        assert_eq!(
            crate::hooks::effective_card_cost(&state, rp),
            0,
            "TeaOfDiscourtesy's combat-start Dazed frees RocketPunch (seed 111)"
        );
    }

    /// The reaction is gated on BOTH the card being a Status and the
    /// generation being `addedByPlayer`: a non-Status player generation and a
    /// non-player (empty Play pile) Status generation both leave RocketPunch at
    /// its base cost.
    #[test]
    fn rocketpunch_not_freed_by_nonstatus_or_monster_generation() {
        let (mut state, _enemy) = fresh_state_with_one_enemy();
        let rp = spawn_card_into_pile(&mut state, rocket_punch_card(), PileKind::Hand);

        // (a) Player generates a NON-Status card → no trigger.
        state.player.play.push(CardUid::new(999).expect("nz"));
        let mut attack = placeholder_card(crate::cards::CardId::BeamCell);
        attack.card_type = crate::cards::CardType::Attack;
        let _ = spawn_card_into_pile(&mut state, attack, PileKind::Discard);
        assert_eq!(
            crate::hooks::effective_card_cost(&state, rp),
            2,
            "a generated non-Status does not free RocketPunch"
        );

        // (b) Monster-added Status (empty Play pile → addedByPlayer false) → no trigger.
        state.player.play.clear();
        let _ = spawn_card_into_pile(
            &mut state,
            placeholder_card(crate::cards::CardId::Wound),
            PileKind::Discard,
        );
        assert_eq!(
            crate::hooks::effective_card_cost(&state, rp),
            2,
            "a monster-generated Status does not free RocketPunch"
        );
    }

    #[test]
    fn spawn_card_into_each_pile_assigns_uid_and_enqueues() {
        let mut state = CombatState {
            rng: crate::dotnet_rng::Rng::new(0_i32),
            ..Default::default()
        };
        let u_draw = spawn_card_into_pile(
            &mut state,
            placeholder_card(crate::cards::CardId::Shiv),
            PileKind::Draw,
        );
        let u_discard = spawn_card_into_pile(
            &mut state,
            placeholder_card(crate::cards::CardId::Slimed),
            PileKind::Discard,
        );
        let u_exhaust = spawn_card_into_pile(
            &mut state,
            placeholder_card(crate::cards::CardId::Burn),
            PileKind::Exhaust,
        );
        let u_hand = spawn_card_into_pile(
            &mut state,
            placeholder_card(crate::cards::CardId::Hotfix),
            PileKind::Hand,
        );
        // Sequential uids 1..=4
        assert_eq!(u_draw.0.get(), 1);
        assert_eq!(u_discard.0.get(), 2);
        assert_eq!(u_exhaust.0.get(), 3);
        assert_eq!(u_hand.0.get(), 4);
        // Pile membership.
        assert_eq!(state.player.draw.as_slice(), &[u_draw]);
        assert_eq!(state.player.discard.as_slice(), &[u_discard]);
        assert_eq!(state.player.exhaust.as_slice(), &[u_exhaust]);
        assert_eq!(state.player.hand.as_slice(), &[u_hand]);
        // Spawning a second Draw card lands at index 0 (top), pushing the
        // first to index 1 — mirrors Python `insert(0, …)`.
        let u_draw2 = spawn_card_into_pile(
            &mut state,
            placeholder_card(crate::cards::CardId::Shiv),
            PileKind::Draw,
        );
        assert_eq!(state.player.draw.as_slice(), &[u_draw2, u_draw]);
    }

    #[test]
    fn search_pile_filters_by_predicate_and_preserves_order() {
        let mut state = CombatState {
            rng: crate::dotnet_rng::Rng::new(0_i32),
            ..Default::default()
        };
        let u1 = spawn_card_into_pile(
            &mut state,
            placeholder_card(crate::cards::CardId::Slimed),
            PileKind::Discard,
        );
        let u2 = spawn_card_into_pile(
            &mut state,
            placeholder_card(crate::cards::CardId::Burn),
            PileKind::Discard,
        );
        let _u3 = spawn_card_into_pile(
            &mut state,
            placeholder_card(crate::cards::CardId::Slimed),
            PileKind::Discard,
        );
        let burns = search_pile(&state, PileKind::Discard, |c| {
            c.card_id == crate::cards::CardId::Burn
        });
        assert_eq!(burns.as_slice(), &[u2]);
        let first = pick_first_in_pile(&state, PileKind::Discard, |c| {
            c.card_id == crate::cards::CardId::Slimed
        });
        assert_eq!(first, Some(u1));
        // Empty pile / no match.
        let none = pick_first_in_pile(&state, PileKind::Exhaust, |_| true);
        assert!(none.is_none());
    }

    /// Bead `sts2-rs-7up3`: under the hand cap, `spawn_card_into_hand`
    /// appends to `state.player.hand` and leaves `discard` untouched.
    #[test]
    fn spawn_card_into_hand_appends_when_hand_under_cap() {
        let mut state = CombatState {
            rng: crate::dotnet_rng::Rng::new(0_i32),
            ..Default::default()
        };
        // Pre-seed two cards in hand to verify append-order, not overwrite.
        let u0 = spawn_card_into_pile(
            &mut state,
            placeholder_card(crate::cards::CardId::Shiv),
            PileKind::Hand,
        );
        let u1 = spawn_card_into_pile(
            &mut state,
            placeholder_card(crate::cards::CardId::Burn),
            PileKind::Hand,
        );
        let u_new =
            spawn_card_into_hand(&mut state, placeholder_card(crate::cards::CardId::Hotfix));
        assert_eq!(state.player.hand.as_slice(), &[u0, u1, u_new]);
        assert!(state.player.discard.is_empty());
        // Arena uid is the next 1-based slot.
        assert_eq!(u_new.0.get(), 3);
    }

    /// Bead `sts2-rs-7up3`: with hand already at `HAND_LIMIT`, the
    /// freshly-generated card is routed to discard instead — mirrors
    /// Python `move_card_to_creature_hand` overflow.
    #[test]
    fn spawn_card_into_hand_routes_to_discard_when_at_cap() {
        let mut state = CombatState {
            rng: crate::dotnet_rng::Rng::new(0_i32),
            ..Default::default()
        };
        // Fill hand to HAND_LIMIT (10).
        let mut hand_uids: Vec<CardUid> = Vec::with_capacity(crate::cards::HAND_LIMIT);
        for _ in 0..crate::cards::HAND_LIMIT {
            hand_uids.push(spawn_card_into_pile(
                &mut state,
                placeholder_card(crate::cards::CardId::Shiv),
                PileKind::Hand,
            ));
        }
        assert_eq!(state.player.hand.len(), crate::cards::HAND_LIMIT);
        let u_overflow =
            spawn_card_into_hand(&mut state, placeholder_card(crate::cards::CardId::Burn));
        // Hand unchanged; overflow lives in discard.
        assert_eq!(state.player.hand.as_slice(), hand_uids.as_slice());
        assert_eq!(state.player.discard.as_slice(), &[u_overflow]);
    }

    /// Bead `sts2-rs-8h2q`: every `spawn_card_into_hand` call increments
    /// `player.generated_cards_this_combat` — unconditionally, before
    /// the hand-cap check, so a card routed to discard via overflow
    /// still counts. Mirrors Python's `_add_generated_cards_to_hand`
    /// at `sts2-rl-agent@01c094d:sts2_env/core/combat.py:2260`.
    #[test]
    fn spawn_card_into_hand_increments_generated_counter() {
        let mut state = CombatState {
            rng: crate::dotnet_rng::Rng::new(0_i32),
            ..Default::default()
        };
        assert_eq!(state.count_player_generated_cards_this_combat(), 0);
        let _ = spawn_card_into_hand(&mut state, placeholder_card(crate::cards::CardId::Hotfix));
        let _ = spawn_card_into_hand(&mut state, placeholder_card(crate::cards::CardId::Burn));
        assert_eq!(state.count_player_generated_cards_this_combat(), 2);
        // Fill hand to cap so the next spawn overflows to discard, then
        // confirm it still bumps the counter.
        while state.player.hand.len() < crate::cards::HAND_LIMIT {
            let _ = spawn_card_into_hand(&mut state, placeholder_card(crate::cards::CardId::Shiv));
        }
        let before_overflow = state.count_player_generated_cards_this_combat();
        let _ = spawn_card_into_hand(&mut state, placeholder_card(crate::cards::CardId::Burn));
        assert_eq!(
            state.count_player_generated_cards_this_combat(),
            before_overflow + 1,
        );
    }

    /// Bead `sts2-rs-v7mp`: `deal_damage_to_all_alive_enemies` hits
    /// every alive enemy through `damage::apply_damage` and skips dead
    /// rows. Locks the per-enemy iteration shape relied on by
    /// `LostWisp` / `MrStruggles` listeners.
    #[test]
    fn deal_damage_to_all_alive_enemies_hits_each_alive_and_skips_dead() {
        let mut state = CombatState {
            rng: crate::dotnet_rng::Rng::new(0_i32),
            ..Default::default()
        };
        // Player Creature is required by the damage pipeline (dealer
        // ref resolves through state.player.creature_uid).
        state.player.current_hp = 80;
        state.player.max_hp = 80;
        let _player_uid = state.init_player_creature();
        // Two alive enemies + one dead enemy.
        for (slot, hp) in [(1_u32, 30_i32), (2_u32, 20_i32), (3_u32, 0_i32)] {
            let id = NonZeroU32::new(slot + 10).expect("non-zero");
            state.creatures.push(Creature {
                id,
                current_hp: hp,
                max_hp: 30,
                block: 0,
                powers: SmallVec::new(),
                species: Some(MonsterKind::Nibbit),
                intent: None,
                intent_history: IntentHistory::default(),
                monster_id: MonsterId("Nibbit"),
                ai: None,
            });
            state.enemy_uids.push(CreatureUid(id));
        }
        let total = deal_damage_to_all_alive_enemies(&mut state, 5, ValueProps::UNPOWERED, None);
        // 5 dmg landed on each of the two alive enemies (HP 30, 20 ->
        // both >0 after; total HP-loss = 10).
        assert_eq!(total, 10);
        assert_eq!(state.creatures[1].current_hp, 25);
        assert_eq!(state.creatures[2].current_hp, 15);
        // Dead enemy unchanged.
        assert_eq!(state.creatures[3].current_hp, 0);
    }

    #[test]
    fn osty_area_attack_hits_rocket_before_crab_rage_grants_block() {
        let mut state = CombatState::default();
        state.player.current_hp = 80;
        state.player.max_hp = 80;
        state.init_player_creature();
        state.summon_osty(5).unwrap();
        let crusher = state.spawn_enemy(MonsterKind::Crusher);
        let rocket = state.spawn_enemy(MonsterKind::Rocket);
        state.creatures.iter_mut().find(|c| c.id == crusher.0).unwrap().current_hp = 1;
        let hp = state.creatures.iter().find(|c| c.id == rocket.0).unwrap().current_hp;

        deal_damage_from_osty_to_all_alive_enemies(&mut state, 11);

        let survivor = state.creatures.iter().find(|c| c.id == rocket.0).unwrap();
        assert_eq!(survivor.current_hp, hp - 11);
        assert_eq!(survivor.block, 99);
    }

    /// Osty-as-dealer attack path (`FromOsty`): a summoned Osty deals
    /// card damage to an enemy; `kill_osty` zeroes the pet but retains the
    /// corpse (DieForYou) + `pet_uid` so a later summon revives it.
    #[test]
    fn osty_dealer_attacks_then_kill_retains_corpse_for_revive() {
        let mut state = CombatState {
            rng: crate::dotnet_rng::Rng::new(0_i32),
            ..Default::default()
        };
        state.player.current_hp = 80;
        state.player.max_hp = 80;
        let _player_uid = state.init_player_creature();
        let enemy_id = NonZeroU32::new(11).expect("non-zero");
        state.creatures.push(Creature {
            id: enemy_id,
            current_hp: 30,
            max_hp: 30,
            block: 0,
            powers: SmallVec::new(),
            species: Some(MonsterKind::Nibbit),
            intent: None,
            intent_history: IntentHistory::default(),
            monster_id: MonsterId("Nibbit"),
            ai: None,
        });
        state.enemy_uids.push(CreatureUid(enemy_id));

        // No Osty yet → dealer ref is None, attack is a no-op.
        assert!(osty_dealer_ref(&state).is_none());
        assert_eq!(
            deal_damage_from_osty_to_enemy(&mut state, CreatureUid(enemy_id), 6),
            0
        );
        assert_eq!(state.creatures[1].current_hp, 30);

        // Summon Osty (10 HP) → dealer ref resolves to the pet, NOT an
        // enemy in `enemy_uids`.
        let osty_uid = state.summon_osty(10).expect("osty summoned");
        assert_eq!(osty_dealer_ref(&state), Some(CreatureRef::Enemy(osty_uid)));
        assert!(!state.enemy_uids.contains(&osty_uid));

        // Osty pokes the enemy for 6 (powered MOVE, no modifiers).
        assert_eq!(
            deal_damage_from_osty_to_enemy(&mut state, CreatureUid(enemy_id), 6),
            6
        );
        assert_eq!(state.creatures[1].current_hp, 24);

        // Kill the Osty (Bone Shards' sacrifice): HP 0, corpse retained,
        // pet_uid intact, DieForYou survives the teardown.
        state.kill_osty();
        let osty = state
            .creatures
            .iter()
            .find(|c| c.id == osty_uid.0)
            .expect("corpse retained");
        assert_eq!(osty.current_hp, 0, "Osty killed");
        assert_eq!(state.player.pet_uid, Some(osty_uid), "pet_uid retained");
        assert!(
            osty.powers.iter().any(|u| state
                .powers
                .iter()
                .any(|p| p.id == u.0 && p.kind == PowerKind::DieForYou)),
            "DieForYou survives RemoveAllPowersAfterDeath"
        );
        // Dead Osty → dealer ref None, attack no-ops.
        assert!(osty_dealer_ref(&state).is_none());
        assert_eq!(
            deal_damage_from_osty_to_enemy(&mut state, CreatureUid(enemy_id), 6),
            0
        );

        // Re-summon revives the SAME pet in place (reuses pet_uid).
        let revived = state.summon_osty(8).expect("osty revived");
        assert_eq!(revived, osty_uid, "revive reuses the pet slot");
        let osty = state.creatures.iter().find(|c| c.id == osty_uid.0).unwrap();
        assert_eq!(osty.current_hp, 8, "revived to summon amount");
        assert_eq!(osty_dealer_ref(&state), Some(CreatureRef::Enemy(osty_uid)));
    }

    #[test]
    fn calcify_boosts_osty_attack_not_player_attack() {
        let mut state = CombatState {
            rng: crate::dotnet_rng::Rng::new(0_i32),
            ..Default::default()
        };
        state.player.current_hp = 80;
        state.player.max_hp = 80;
        let player_uid = state.init_player_creature();
        let enemy_id = NonZeroU32::new(11).expect("non-zero");
        state.creatures.push(Creature {
            id: enemy_id,
            current_hp: 60,
            max_hp: 60,
            block: 0,
            powers: SmallVec::new(),
            species: Some(MonsterKind::Nibbit),
            intent: None,
            intent_history: IntentHistory::default(),
            monster_id: MonsterId("Nibbit"),
            ai: None,
        });
        state.enemy_uids.push(CreatureUid(enemy_id));
        state.summon_osty(10).expect("osty");
        apply_power_to_creature(&mut state, player_uid, PowerKind::Calcify, 4);

        // Player attack (dealer = player) → Calcify does NOT fire: 6 dmg.
        assert_eq!(
            deal_damage_player_to_enemy(&mut state, CreatureUid(enemy_id), 6),
            6
        );
        assert_eq!(state.creatures[1].current_hp, 54);

        // Osty attack (dealer = pet) → Calcify adds +4: 6 + 4 = 10 dmg.
        assert_eq!(
            deal_damage_from_osty_to_enemy(&mut state, CreatureUid(enemy_id), 6),
            10
        );
        assert_eq!(state.creatures[1].current_hp, 44);
    }

    /// Bead `sts2-rs-c46l`: `pick_random_alive_enemy` samples uniformly
    /// over alive enemies, never returns a dead-enemy uid, and returns
    /// `None` when no enemy is alive.
    #[test]
    fn pick_random_alive_enemy_filters_dead_and_samples_alive() {
        let mut state = CombatState {
            rng: crate::dotnet_rng::Rng::new(42_i32),
            ..Default::default()
        };
        // Slots: alive / dead / alive.
        let mut alive_uids: SmallVec<[CreatureUid; 4]> = SmallVec::new();
        for (slot, hp) in [(1_u32, 30_i32), (2_u32, 0_i32), (3_u32, 25_i32)] {
            let id = NonZeroU32::new(slot).expect("non-zero");
            state.creatures.push(Creature {
                id,
                current_hp: hp,
                max_hp: 30,
                block: 0,
                powers: SmallVec::new(),
                species: Some(MonsterKind::Nibbit),
                intent: None,
                intent_history: IntentHistory::default(),
                monster_id: MonsterId("Nibbit"),
                ai: None,
            });
            let uid = CreatureUid(id);
            state.enemy_uids.push(uid);
            if hp > 0 {
                alive_uids.push(uid);
            }
        }

        let mut seen_first = false;
        let mut seen_third = false;
        for _ in 0..100 {
            let picked = pick_random_alive_enemy(&mut state).expect("alive enemy available");
            assert!(
                alive_uids.contains(&picked),
                "picked uid must be in alive set"
            );
            if picked == alive_uids[0] {
                seen_first = true;
            }
            if picked == alive_uids[1] {
                seen_third = true;
            }
        }
        assert!(
            seen_first && seen_third,
            "uniform sampling over 100 draws should touch both alive uids"
        );

        // Kill every enemy → returns None, no panic.
        for c in &mut state.creatures {
            c.current_hp = 0;
        }
        assert!(pick_random_alive_enemy(&mut state).is_none());
    }

    // -----------------------------------------------------------------
    // sts2-rs-9dj5: scan_piles_and_move_to_hand
    // -----------------------------------------------------------------

    /// Three copies of `SovereignBlade` spread across draw / discard /
    /// exhaust all land in hand; source piles are empty of matches.
    #[test]
    fn scan_piles_and_move_to_hand_pulls_from_all_three_piles() {
        let mut state = CombatState {
            rng: crate::dotnet_rng::Rng::new(0_i32),
            ..Default::default()
        };
        let player_uid = state.init_player_creature();
        let in_draw = spawn_card_into_pile(
            &mut state,
            placeholder_card(crate::cards::CardId::SovereignBlade),
            PileKind::Draw,
        );
        let in_discard = spawn_card_into_pile(
            &mut state,
            placeholder_card(crate::cards::CardId::SovereignBlade),
            PileKind::Discard,
        );
        let in_exhaust = spawn_card_into_pile(
            &mut state,
            placeholder_card(crate::cards::CardId::SovereignBlade),
            PileKind::Exhaust,
        );
        // Non-matching decoys remain in place.
        let decoy_draw = spawn_card_into_pile(
            &mut state,
            placeholder_card(crate::cards::CardId::Shiv),
            PileKind::Draw,
        );
        let decoy_discard = spawn_card_into_pile(
            &mut state,
            placeholder_card(crate::cards::CardId::Slimed),
            PileKind::Discard,
        );

        let moved = scan_piles_and_move_to_hand(
            &mut state,
            player_uid,
            &[PileKind::Draw, PileKind::Discard, PileKind::Exhaust],
            |c| c.card_id == crate::cards::CardId::SovereignBlade,
        );
        assert_eq!(moved, 3);
        // All three matches now in hand in pile-iteration order
        // (draw -> discard -> exhaust).
        assert_eq!(
            state.player.hand.as_slice(),
            &[in_draw, in_discard, in_exhaust]
        );
        // Decoys untouched.
        assert_eq!(state.player.draw.as_slice(), &[decoy_draw]);
        assert_eq!(state.player.discard.as_slice(), &[decoy_discard]);
        assert!(state.player.exhaust.is_empty());
    }

    /// Empty match-set: zero moves, hand untouched.
    #[test]
    fn scan_piles_and_move_to_hand_no_match_returns_zero() {
        let mut state = CombatState {
            rng: crate::dotnet_rng::Rng::new(0_i32),
            ..Default::default()
        };
        let player_uid = state.init_player_creature();
        let u_d = spawn_card_into_pile(
            &mut state,
            placeholder_card(crate::cards::CardId::Shiv),
            PileKind::Discard,
        );
        let hand_before: smallvec::SmallVec<[CardUid; 16]> = state.player.hand.clone();

        let moved = scan_piles_and_move_to_hand(
            &mut state,
            player_uid,
            &[PileKind::Draw, PileKind::Discard, PileKind::Exhaust],
            |c| c.card_id == crate::cards::CardId::SovereignBlade,
        );
        assert_eq!(moved, 0);
        assert_eq!(state.player.hand, hand_before);
        assert_eq!(state.player.discard.as_slice(), &[u_d]);
    }

    /// Predicate-matching card in the hand pile is excluded from the
    /// scan (only draw/discard/exhaust are passed) — it stays in hand
    /// at its original position and is not "moved".
    #[test]
    fn scan_piles_and_move_to_hand_skips_hand_pile_when_excluded() {
        let mut state = CombatState {
            rng: crate::dotnet_rng::Rng::new(0_i32),
            ..Default::default()
        };
        let player_uid = state.init_player_creature();
        let in_hand = spawn_card_into_pile(
            &mut state,
            placeholder_card(crate::cards::CardId::SovereignBlade),
            PileKind::Hand,
        );
        let moved = scan_piles_and_move_to_hand(
            &mut state,
            player_uid,
            &[PileKind::Draw, PileKind::Discard, PileKind::Exhaust],
            |c| c.card_id == crate::cards::CardId::SovereignBlade,
        );
        assert_eq!(moved, 0);
        assert_eq!(state.player.hand.as_slice(), &[in_hand]);
    }

    // -----------------------------------------------------------------
    // sts2-rs-6ynt.2: hand-mutation + cross-pile move primitives
    // -----------------------------------------------------------------

    #[test]
    fn find_card_pile_locates_in_each_pile_and_misses_unknown() {
        let mut state = CombatState {
            rng: crate::dotnet_rng::Rng::new(0_i32),
            ..Default::default()
        };
        let h = spawn_card_into_pile(
            &mut state,
            placeholder_card(crate::cards::CardId::Shiv),
            PileKind::Hand,
        );
        let d = spawn_card_into_pile(
            &mut state,
            placeholder_card(crate::cards::CardId::Shiv),
            PileKind::Draw,
        );
        let dis = spawn_card_into_pile(
            &mut state,
            placeholder_card(crate::cards::CardId::Slimed),
            PileKind::Discard,
        );
        let ex = spawn_card_into_pile(
            &mut state,
            placeholder_card(crate::cards::CardId::Burn),
            PileKind::Exhaust,
        );
        assert_eq!(find_card_pile(&state, h), Some(PileKind::Hand));
        assert_eq!(find_card_pile(&state, d), Some(PileKind::Draw));
        assert_eq!(find_card_pile(&state, dis), Some(PileKind::Discard));
        assert_eq!(find_card_pile(&state, ex), Some(PileKind::Exhaust));
        // Unknown uid (one past the arena) → None.
        let bogus = CardUid::new(99).expect("non-zero");
        assert!(find_card_pile(&state, bogus).is_none());
    }

    #[test]
    fn move_card_to_pile_relocates_and_reports_source() {
        let mut state = CombatState {
            rng: crate::dotnet_rng::Rng::new(0_i32),
            ..Default::default()
        };
        let u = spawn_card_into_pile(
            &mut state,
            placeholder_card(crate::cards::CardId::Shiv),
            PileKind::Discard,
        );
        // Discard → top of Draw (default, random_position=false).
        let src = move_card_to_pile(&mut state, u, PileKind::Draw, false);
        assert_eq!(src, Some(PileKind::Discard));
        assert!(state.player.discard.is_empty());
        assert_eq!(state.player.draw.as_slice(), &[u]);
        // Draw → Hand.
        let src = move_card_to_pile(&mut state, u, PileKind::Hand, false);
        assert_eq!(src, Some(PileKind::Draw));
        assert!(state.player.draw.is_empty());
        assert_eq!(state.player.hand.as_slice(), &[u]);
        // Missing uid is a None return, no panic.
        let bogus = CardUid::new(99).expect("non-zero");
        assert!(move_card_to_pile(&mut state, bogus, PileKind::Discard, false).is_none());
    }

    #[test]
    fn move_card_to_hand_overflows_to_discard_at_cap() {
        let mut state = CombatState {
            rng: crate::dotnet_rng::Rng::new(0_i32),
            ..Default::default()
        };
        // Fill hand to HAND_LIMIT.
        for _ in 0..crate::cards::HAND_LIMIT {
            spawn_card_into_pile(
                &mut state,
                placeholder_card(crate::cards::CardId::Shiv),
                PileKind::Hand,
            );
        }
        // Spawn one more in discard, then move to hand → overflow.
        let u = spawn_card_into_pile(
            &mut state,
            placeholder_card(crate::cards::CardId::Burn),
            PileKind::Discard,
        );
        let src = move_card_to_pile(&mut state, u, PileKind::Hand, false);
        assert_eq!(src, Some(PileKind::Discard));
        assert_eq!(state.player.hand.len(), crate::cards::HAND_LIMIT);
        assert_eq!(state.player.discard.as_slice(), &[u]);
    }

    #[test]
    fn spawn_card_into_draw_random_position_consumes_shuffle_stream() {
        let (mut state, _enemy) = fresh_state_with_one_enemy();
        state.player.current_hp = 80;
        state.player.max_hp = 80;
        let _ = state.init_player_creature();
        // Pre-seed draw with 4 anchors so insert indices have room to vary.
        for _ in 0..4 {
            spawn_card_into_pile(
                &mut state,
                placeholder_card(crate::cards::CardId::Shiv),
                PileKind::Draw,
            );
        }
        let before = state.run_rng.shuffle.counter();
        let mut spawned = Vec::new();
        for _ in 0..3 {
            spawned.push(spawn_card_into_draw_pile_random_position(
                &mut state,
                placeholder_card(crate::cards::CardId::Burn),
            ));
        }
        // One Shuffle read per spawned card — the parity-critical property.
        assert_eq!(
            state.run_rng.shuffle.counter() - before,
            3,
            "3 cards => 3 Shuffle-stream draws"
        );
        assert_eq!(state.player.draw.len(), 7, "4 anchors + 3 spawned");
        for u in &spawned {
            assert!(
                state.player.draw.contains(u),
                "spawned card present in draw"
            );
        }
    }

    #[test]
    fn move_card_to_draw_random_position_uses_rng() {
        let mut state = CombatState {
            rng: crate::dotnet_rng::Rng::new(0_i32),
            ..Default::default()
        };
        // Pre-seed draw with 5 anchor cards.
        let mut anchors = Vec::with_capacity(5);
        for _ in 0..5 {
            anchors.push(spawn_card_into_pile(
                &mut state,
                placeholder_card(crate::cards::CardId::Shiv),
                PileKind::Draw,
            ));
        }
        // Spawn the moving card into discard, then re-insert into draw
        // at a random position.
        let u = spawn_card_into_pile(
            &mut state,
            placeholder_card(crate::cards::CardId::Burn),
            PileKind::Discard,
        );
        let src = move_card_to_pile(&mut state, u, PileKind::Draw, true);
        assert_eq!(src, Some(PileKind::Discard));
        // The moved card must be present somewhere in the draw pile.
        assert_eq!(state.player.draw.len(), 6);
        assert!(state.player.draw.contains(&u));
        // Determinism check: same seed reproduces the same insert
        // index on a fresh state.
        let mut state2 = CombatState {
            rng: crate::dotnet_rng::Rng::new(0_i32),
            ..Default::default()
        };
        for _ in 0..5 {
            spawn_card_into_pile(
                &mut state2,
                placeholder_card(crate::cards::CardId::Shiv),
                PileKind::Draw,
            );
        }
        let u2 = spawn_card_into_pile(
            &mut state2,
            placeholder_card(crate::cards::CardId::Burn),
            PileKind::Discard,
        );
        let _ = move_card_to_pile(&mut state2, u2, PileKind::Draw, true);
        let pos1 = state.player.draw.iter().position(|&x| x == u).unwrap();
        let pos2 = state2.player.draw.iter().position(|&x| x == u2).unwrap();
        assert_eq!(pos1, pos2, "RNG must be deterministic across runs");
    }

    /// Bead `sts2-rs-09x5n` (F2 `HiddenInfoMode::BeliefDraw`): the
    /// Draw+random_position branch must respect the deferred-draw-order
    /// layout invariant (pins at their declared slots, unknown middle
    /// uid-sorted) instead of inserting at a raw physical index that
    /// could land INSIDE the pinned_top block or break the sorted
    /// middle — and it must consume NO RNG (a random position inside an
    /// order-unobserved region is unobservable).
    #[test]
    fn move_card_to_draw_random_position_respects_deferred_order_layout() {
        let mut state = CombatState {
            rng: crate::dotnet_rng::Rng::new(0_i32),
            ..Default::default()
        };
        // 4 anchor cards in draw, then pin first-to-top / last-to-bottom.
        let mut anchors = Vec::with_capacity(4);
        for _ in 0..4 {
            anchors.push(spawn_card_into_pile(
                &mut state,
                placeholder_card(crate::cards::CardId::Shiv),
                PileKind::Draw,
            ));
        }
        let top = anchors[0];
        let bottom = anchors[3];
        crate::cards::pin_top(&mut state.player, top);
        crate::cards::pin_bottom(&mut state.player, bottom);
        // Emulate a BeliefDraw search state: flag set + canonical layout
        // (what belief_root / a flag-gated shuffle would have produced).
        state.player.deferred_draw_order = true;
        let mut setup_rng = crate::dotnet_rng::Rng::new(1);
        crate::cards::shuffle(&mut state.player, &mut setup_rng);

        let u = spawn_card_into_pile(
            &mut state,
            placeholder_card(crate::cards::CardId::Burn),
            PileKind::Discard,
        );
        let ccs_before = state.run_rng.combat_card_selection.counter();
        let shuf_before = state.run_rng.shuffle.counter();
        let src = move_card_to_pile(&mut state, u, PileKind::Draw, true);
        assert_eq!(src, Some(PileKind::Discard));
        assert_eq!(
            state.run_rng.combat_card_selection.counter(),
            ccs_before,
            "deferred insert must NOT read combat_card_selection"
        );
        assert_eq!(
            state.run_rng.shuffle.counter(),
            shuf_before,
            "deferred insert must NOT read the shuffle stream either"
        );

        // Layout invariant intact: pins at their slots, middle sorted.
        assert_eq!(state.player.draw.first().copied(), Some(top));
        assert_eq!(state.player.draw.last().copied(), Some(bottom));
        let middle = &state.player.draw[1..state.player.draw.len() - 1];
        assert!(middle.contains(&u), "moved card landed in the middle");
        assert!(
            middle.windows(2).all(|w| w[0] < w[1]),
            "unknown middle must stay uid-sorted after the insert: {middle:?}"
        );

        // pop_next_card drains the whole pile without panicking, pins in
        // the right order (top first, bottom last).
        let mut rng = crate::dotnet_rng::Rng::new(7);
        let n = state.player.draw.len();
        let mut drawn = Vec::with_capacity(n);
        for _ in 0..n {
            let uid = crate::cards::pop_next_card(&mut state.player, &mut rng);
            crate::cards::unpin(&mut state.player, uid);
            drawn.push(uid);
        }
        assert!(state.player.draw.is_empty());
        assert_eq!(drawn.first().copied(), Some(top));
        assert_eq!(drawn.last().copied(), Some(bottom));
    }

    #[test]
    fn exhaust_card_uid_relocates_from_hand_and_dual_fires() {
        use crate::relic_effects::{
            register_after_card_exhausted, AfterCardExhaustedFn, CardEventCtx,
        };
        use crate::{Power, PowerKind, PowerUid, RelicId};
        use std::sync::atomic::{AtomicU32, Ordering};

        // Relic-bus listener witness — accumulates across the two
        // dispatches in this test.
        static RELIC_HITS: AtomicU32 = AtomicU32::new(0);
        fn h_relic(_s: &mut CombatState, _ctx: &CardEventCtx) -> EffectResult {
            RELIC_HITS.fetch_add(1, Ordering::SeqCst);
            EffectResult::Resolved
        }
        // Idempotent re-register (overwrites same RelicId slot).
        register_after_card_exhausted(RelicId::BlackBlood, h_relic as AfterCardExhaustedFn);

        let mut state = CombatState {
            rng: crate::dotnet_rng::Rng::new(0_i32),
            ..Default::default()
        };
        state.init_player_creature();
        let power_id = NonZeroU32::new(1).expect("non-zero");
        state
            .powers
            .push(Power::new(power_id, PowerKind::FeelNoPain, 4));
        state.player.powers.push(PowerUid(power_id));

        let u = spawn_card_into_pile(
            &mut state,
            placeholder_card(crate::cards::CardId::Shiv),
            PileKind::Hand,
        );
        let block_before = state.player.block;
        let relic_hits_before = RELIC_HITS.load(Ordering::SeqCst);

        let ok = exhaust_card_uid(&mut state, u);
        assert!(ok);
        assert!(state.player.hand.is_empty());
        assert_eq!(state.player.exhaust.as_slice(), &[u]);
        // Hooks bus: FeelNoPain gained 4 block.
        assert_eq!(state.player.block, block_before + 4);
        // Relic bus: listener fired once.
        assert_eq!(RELIC_HITS.load(Ordering::SeqCst), relic_hits_before + 1);

        // Already in exhaust → no-op (returns false, no double-fire).
        let dup = exhaust_card_uid(&mut state, u);
        assert!(!dup);
        assert_eq!(state.player.block, block_before + 4);
        assert_eq!(RELIC_HITS.load(Ordering::SeqCst), relic_hits_before + 1);
    }

    #[test]
    fn transform_card_in_place_reuses_pile_slot() {
        let mut state = CombatState {
            rng: crate::dotnet_rng::Rng::new(0_i32),
            ..Default::default()
        };
        // Hand: [Shiv, Burn, Slimed]. Transform Burn → Hotfix; the
        // pile slot at index 1 must point at the new card.
        let u_shiv = spawn_card_into_pile(
            &mut state,
            placeholder_card(crate::cards::CardId::Shiv),
            PileKind::Hand,
        );
        let u_burn = spawn_card_into_pile(
            &mut state,
            placeholder_card(crate::cards::CardId::Burn),
            PileKind::Hand,
        );
        let u_slimed = spawn_card_into_pile(
            &mut state,
            placeholder_card(crate::cards::CardId::Slimed),
            PileKind::Hand,
        );
        let new_uid = transform_card_in_place(
            &mut state,
            u_burn,
            placeholder_card(crate::cards::CardId::Hotfix),
        )
        .expect("found in hand");
        assert_ne!(new_uid, u_burn);
        assert_eq!(state.player.hand.as_slice(), &[u_shiv, new_uid, u_slimed]);
        // The new arena row carries the new card_id.
        let idx = new_uid.0.get() as usize - 1;
        assert_eq!(state.cards[idx].card_id, crate::cards::CardId::Hotfix);
        // Old arena row is preserved (no compaction); old uid no longer
        // appears in any pile.
        assert!(find_card_pile(&state, u_burn).is_none());
        // Unknown uid: returns None.
        let bogus = CardUid::new(999).expect("non-zero");
        assert!(transform_card_in_place(
            &mut state,
            bogus,
            placeholder_card(crate::cards::CardId::Wound)
        )
        .is_none());
    }

    #[test]
    fn upgrade_and_downgrade_card_uid_flip_flag_idempotently() {
        let mut state = CombatState {
            rng: crate::dotnet_rng::Rng::new(0_i32),
            ..Default::default()
        };
        let u = spawn_card_into_pile(
            &mut state,
            placeholder_card(crate::cards::CardId::Shiv),
            PileKind::Hand,
        );
        // Initial state: not upgraded.
        let idx = u.0.get() as usize - 1;
        assert!(!state.cards[idx].upgraded);
        // First upgrade flips → true returned.
        assert!(upgrade_card_uid(&mut state, u));
        assert!(state.cards[idx].upgraded);
        // Idempotent: second upgrade returns false.
        assert!(!upgrade_card_uid(&mut state, u));
        assert!(state.cards[idx].upgraded);
        // Downgrade flips back → true returned.
        assert!(downgrade_card_uid(&mut state, u));
        assert!(!state.cards[idx].upgraded);
        // Idempotent downgrade → false.
        assert!(!downgrade_card_uid(&mut state, u));
        // Unknown uid: both return false.
        let bogus = CardUid::new(999).expect("non-zero");
        assert!(!upgrade_card_uid(&mut state, bogus));
        assert!(!downgrade_card_uid(&mut state, bogus));
    }

    #[test]
    fn remove_card_from_any_pile_walks_canonical_order() {
        let mut state = CombatState {
            rng: crate::dotnet_rng::Rng::new(0_i32),
            ..Default::default()
        };
        let u = spawn_card_into_pile(
            &mut state,
            placeholder_card(crate::cards::CardId::Shiv),
            PileKind::Exhaust,
        );
        let src = remove_card_from_any_pile(&mut state, u);
        assert_eq!(src, Some(PileKind::Exhaust));
        assert!(state.player.exhaust.is_empty());
        // Re-removal of the same uid → None.
        assert!(remove_card_from_any_pile(&mut state, u).is_none());
    }

    // ------------------------------------------------------------------
    // Late-effect bus (bead `sts2-rs-j9x8`)
    // ------------------------------------------------------------------

    /// Empty-bus early-out: `fire_late_effects` is a no-op when no
    /// handlers are registered for the cards present.
    #[test]
    fn late_effects_empty_bus_is_noop() {
        let mut state = CombatState {
            rng: crate::dotnet_rng::Rng::new(0_i32),
            ..Default::default()
        };
        let _ = state.init_player_creature();
        // `Slimed` is a status card with no handlers — guaranteed
        // empty bus regardless of which other tests in the process
        // have registered late-effects.
        let _ = spawn_card_into_pile(
            &mut state,
            placeholder_card(crate::cards::CardId::Slimed),
            PileKind::Hand,
        );
        let snapshot_hand = state.player.hand.clone();
        let snapshot_discard = state.player.discard.clone();
        fire_late_effects(&mut state, &hooks::CardCtx::default(), 0);
        assert_eq!(state.player.hand, snapshot_hand);
        assert_eq!(state.player.discard, snapshot_discard);
    }

    /// Per-uid dedup: a card with a registered late-effect is visited
    /// exactly once per uid across the five player piles. Uses an
    /// unused-elsewhere `CardId` so the global registry doesn't
    /// collide with parallel tests.
    #[test]
    fn late_effects_dedup_each_uid_visited_once() {
        use std::sync::atomic::{AtomicU32, Ordering};

        static PROBE_COUNT: AtomicU32 = AtomicU32::new(0);
        fn probe(_s: &mut CombatState, _w: CardUid, _c: &hooks::CardCtx, _energy: i32) {
            PROBE_COUNT.fetch_add(1, Ordering::SeqCst);
        }
        // `Burn` is a status card; no production code registers a
        // late-effect for it, so this test owns the slot in the
        // global registry for its duration.
        register_late_effect(crate::cards::CardId::Burn, probe as LateEffectFn);
        PROBE_COUNT.store(0, Ordering::SeqCst);

        let mut state = CombatState {
            rng: crate::dotnet_rng::Rng::new(0_i32),
            ..Default::default()
        };
        let _ = state.init_player_creature();
        let _h = spawn_card_into_pile(
            &mut state,
            placeholder_card(crate::cards::CardId::Burn),
            PileKind::Hand,
        );
        let _d = spawn_card_into_pile(
            &mut state,
            placeholder_card(crate::cards::CardId::Burn),
            PileKind::Discard,
        );
        let _x = spawn_card_into_pile(
            &mut state,
            placeholder_card(crate::cards::CardId::Burn),
            PileKind::Exhaust,
        );

        fire_late_effects(&mut state, &hooks::CardCtx::default(), 0);
        assert_eq!(
            PROBE_COUNT.load(Ordering::SeqCst),
            3,
            "expected one fire per uid (Hand + Discard + Exhaust)"
        );

        // Restore: replace probe with a no-op so any later tests in
        // the same process don't observe spurious fires.
        fn noop(_s: &mut CombatState, _w: CardUid, _c: &hooks::CardCtx, _energy: i32) {}
        register_late_effect(crate::cards::CardId::Burn, noop as LateEffectFn);
    }

    #[test]
    fn late_effects_only_fire_handler_cards_amid_bloat() {
        use std::sync::atomic::{AtomicU32, Ordering};

        static PROBE_COUNT: AtomicU32 = AtomicU32::new(0);
        fn probe(_s: &mut CombatState, _w: CardUid, _c: &hooks::CardCtx, _energy: i32) {
            PROBE_COUNT.fetch_add(1, Ordering::SeqCst);
        }
        register_late_effect(crate::cards::CardId::Burn, probe as LateEffectFn);
        PROBE_COUNT.store(0, Ordering::SeqCst);

        let mut state = CombatState {
            rng: crate::dotnet_rng::Rng::new(0_i32),
            ..Default::default()
        };
        let _ = state.init_player_creature();

        // One handler-bearing Burn in hand …
        let _burn = spawn_card_into_pile(
            &mut state,
            placeholder_card(crate::cards::CardId::Burn),
            PileKind::Hand,
        );
        for _ in 0..5_000 {
            let _ = spawn_card_into_pile(
                &mut state,
                placeholder_card(crate::cards::CardId::Anger),
                PileKind::Discard,
            );
        }

        fire_late_effects(&mut state, &hooks::CardCtx::default(), 0);
        assert_eq!(
            PROBE_COUNT.load(Ordering::SeqCst),
            1,
            "exactly the one handler-bearing Burn fires; the 5000 Anger copies are skipped"
        );

        fn noop(_s: &mut CombatState, _w: CardUid, _c: &hooks::CardCtx, _energy: i32) {}
        register_late_effect(crate::cards::CardId::Burn, noop as LateEffectFn);
    }

    /// M06: the frozen-table sweep fires the same watched cards, in the same
    /// order and with the same uid dedup, as the locked-registry sweep it
    /// replaces. That includes a uid listed in two piles, and an arena with
    /// no late-effect card, which the frozen gate skips.
    #[test]
    #[serial_test::serial(global_registry)]
    fn frozen_late_sweep_matches_locked_sweep() {
        use std::sync::Mutex;

        static FIRED: Mutex<Vec<u32>> = Mutex::new(Vec::new());
        fn probe(_s: &mut CombatState, w: CardUid, _c: &hooks::CardCtx, _energy: i32) {
            FIRED.lock().expect("probe log").push(w.0.get());
        }
        fn sweep(state: &CombatState) -> Vec<u32> {
            FIRED.lock().expect("probe log").clear();
            fire_late_effects(&mut state.clone(), &hooks::CardCtx::default(), 0);
            FIRED.lock().expect("probe log").clone()
        }
        register_late_effect(crate::cards::CardId::Burn, probe as LateEffectFn);

        let mut state = CombatState {
            rng: crate::dotnet_rng::Rng::new(0_i32),
            ..Default::default()
        };
        let _ = state.init_player_creature();
        let mut burns = Vec::new();
        for pile in [
            crate::cards::PileKind::Play,
            crate::cards::PileKind::Exhaust,
            crate::cards::PileKind::Discard,
            crate::cards::PileKind::Draw,
            crate::cards::PileKind::Hand,
        ] {
            for card_id in [crate::cards::CardId::Anger, crate::cards::CardId::Burn] {
                let uid =
                    spawn_card_into_pile(&mut state, placeholder_card(card_id), PileKind::Hand);
                crate::cards::move_card(&mut state.player, uid, crate::cards::PileKind::Hand, pile)
                    .expect("spawned into hand");
                if card_id == crate::cards::CardId::Burn {
                    burns.push(uid);
                }
            }
        }
        // The Play-pile Burn also listed in discard: one fire, at its first
        // (discard) position.
        state.player.discard.push(burns[0]);
        let mut no_burns = state.clone();
        for card in &mut no_burns.cards {
            card.card_id = crate::cards::CardId::Anger;
        }

        assert!(!card_tables_frozen());
        let locked = sweep(&state);
        let locked_none = sweep(&no_burns);
        freeze_card_tables();
        assert!(card_tables_frozen());
        let frozen = sweep(&state);
        let frozen_none = sweep(&no_burns);

        // burns = [Play, Exhaust, Discard, Draw, Hand]; sweep order is Hand,
        // Draw, Discard (its own Burn, then the Play Burn), Exhaust.
        let expected: Vec<u32> = [4, 3, 2, 0, 1].map(|i| burns[i].0.get()).to_vec();
        assert_eq!(locked, expected);
        assert_eq!(frozen, expected);
        assert!(locked_none.is_empty());
        assert!(frozen_none.is_empty());

        fn noop(_s: &mut CombatState, _w: CardUid, _c: &hooks::CardCtx, _energy: i32) {}
        register_late_effect(crate::cards::CardId::Burn, noop as LateEffectFn);
    }

    /// M06: the frozen tables answer exactly as the registries do. Any
    /// registration suspends them; a freeze re-validates a registry that
    /// still matches (the production re-install) and keeps a changed one on
    /// the locked path.
    #[test]
    #[serial_test::serial(global_registry)]
    fn frozen_card_tables_track_the_registries() {
        fn other_strike(_s: &mut CombatState, _t: Option<CreatureUid>) -> EffectResult {
            EffectResult::NotImplemented
        }
        let addr = |f: Option<PlayCardFn>| f.map(|f| f as usize);
        let strike = crate::cards::CardId::StrikeIronclad;

        install_default_registry();
        let installed = lookup(strike);
        assert!(installed.is_some());
        freeze_card_tables();
        assert!(card_tables_frozen());
        assert_eq!(addr(lookup(strike)), addr(installed));
        assert_eq!(addr(lookup(crate::cards::CardId::Whirlwind)), None);

        // Same handler again (a re-install): suspended until the next freeze,
        // which finds the registry unchanged.
        register(strike, installed.expect("installed"));
        assert!(!card_tables_frozen());
        assert_eq!(addr(lookup(strike)), addr(installed));
        freeze_card_tables();
        assert!(card_tables_frozen());

        // A different handler: the locked registry serves it, and a freeze
        // cannot re-validate the table while the registry differs from it.
        register(strike, other_strike as PlayCardFn);
        freeze_card_tables();
        assert!(!card_tables_frozen());
        assert_eq!(addr(lookup(strike)), addr(Some(other_strike as PlayCardFn)));

        register(strike, installed.expect("installed"));
    }

    #[test]
    fn apply_power_sets_skip_next_tick_for_vuln_weak_frail_on_fresh_apply() {
        for kind in [PowerKind::Vulnerable, PowerKind::Weak, PowerKind::Frail] {
            let mut state = CombatState {
                rng: crate::dotnet_rng::Rng::new(0_i32),
                ..Default::default()
            };
            state.player.current_hp = 50;
            state.player.max_hp = 50;
            let target = state.init_player_creature();
            apply_power_to_creature(&mut state, target, kind, 1);
            let power = state
                .powers
                .iter()
                .find(|p| p.kind == kind)
                .expect("power pushed");
            assert!(
                power.skip_next_tick,
                "{kind:?}: fresh apply on the PLAYER must set skip_next_tick"
            );
            assert_eq!(power.amount, 1);
        }
    }

    #[test]
    fn monster_vwf_apply_does_not_arm_skip_next_tick() {
        for kind in [PowerKind::Vulnerable, PowerKind::Weak, PowerKind::Frail] {
            let mut state = CombatState::default();
            let target = state.spawn_enemy(MonsterKind::Nibbit);
            apply_power_to_creature(&mut state, target, kind, 2);
            let power = state
                .powers
                .iter()
                .find(|p| p.kind == kind)
                .expect("power pushed");
            assert!(
                !power.skip_next_tick,
                "{kind:?}: fresh apply on a MONSTER must NOT set skip_next_tick"
            );
            assert_eq!(power.amount, 2);
        }
    }

    #[test]
    fn ritual_arms_skip_next_tick_for_enemy_not_player() {
        // enemy: armed
        let mut es = CombatState::default();
        let enemy = es.spawn_enemy(MonsterKind::Nibbit);
        apply_power_to_creature(&mut es, enemy, PowerKind::Ritual, 9);
        let ep = es
            .powers
            .iter()
            .find(|p| p.kind == PowerKind::Ritual)
            .expect("enemy Ritual pushed");
        assert!(
            ep.skip_next_tick,
            "enemy-applied Ritual must arm skip_next_tick (WasJustAppliedByEnemy)"
        );

        // player: not armed
        let mut ps = CombatState::default();
        ps.player.current_hp = 50;
        ps.player.max_hp = 50;
        let player = ps.init_player_creature();
        apply_power_to_creature(&mut ps, player, PowerKind::Ritual, 1);
        let pp = ps
            .powers
            .iter()
            .find(|p| p.kind == PowerKind::Ritual)
            .expect("player Ritual pushed");
        assert!(
            !pp.skip_next_tick,
            "player-applied Ritual must NOT arm skip_next_tick"
        );
    }

    /// Bead `sts2-rs-j0ek`: re-applying an existing V/W/F stack must
    /// NOT touch the skip flag (stacking semantics match Python's
    /// "the flag belongs to the original push and is consumed on
    /// the next tick regardless of re-applications").
    #[test]
    fn apply_power_stacking_does_not_reset_skip_next_tick() {
        use std::num::NonZeroU32;

        let mut state = CombatState {
            rng: crate::dotnet_rng::Rng::new(0_i32),
            ..Default::default()
        };
        let uid = NonZeroU32::new(1).expect("nz");
        state.creatures.push(Creature {
            id: uid,
            current_hp: 50,
            max_hp: 50,
            block: 0,
            powers: SmallVec::new(),
            species: Some(MonsterKind::Nibbit),
            monster_id: crate::MonsterId("Nibbit"),
            intent: None,
            intent_history: IntentHistory::default(),
            ai: None,
        });
        let target = CreatureUid(uid);
        apply_power_to_creature(&mut state, target, PowerKind::Weak, 2);
        // Manually clear the skip flag — simulates "the original tick
        // already fired and consumed the flag, then someone stacks on
        // a new turn."
        for p in &mut state.powers {
            if p.kind == PowerKind::Weak {
                p.skip_next_tick = false;
            }
        }
        apply_power_to_creature(&mut state, target, PowerKind::Weak, 3);
        let weak = state
            .powers
            .iter()
            .find(|p| p.kind == PowerKind::Weak)
            .expect("Weak stacked");
        assert_eq!(weak.amount, 5, "stacking sums amounts");
        assert!(
            !weak.skip_next_tick,
            "stacking must not re-set the consumed skip flag"
        );
    }

    /// Bead `sts2-rs-j0ek`: applying a non-V/W/F power must NOT set
    /// the skip flag. The flag is gated to the three duration debuffs
    /// where Python uses the short-circuit; other powers tick
    /// normally on the same turn-end where they were applied.
    #[test]
    fn apply_power_does_not_set_skip_next_tick_for_other_kinds() {
        use std::num::NonZeroU32;

        let mut state = CombatState {
            rng: crate::dotnet_rng::Rng::new(0_i32),
            ..Default::default()
        };
        let uid = NonZeroU32::new(1).expect("nz");
        state.creatures.push(Creature {
            id: uid,
            current_hp: 50,
            max_hp: 50,
            block: 0,
            powers: SmallVec::new(),
            species: Some(MonsterKind::Nibbit),
            monster_id: crate::MonsterId("Nibbit"),
            intent: None,
            intent_history: IntentHistory::default(),
            ai: None,
        });
        let target = CreatureUid(uid);
        apply_power_to_creature(&mut state, target, PowerKind::Strength, 3);
        let strength = state
            .powers
            .iter()
            .find(|p| p.kind == PowerKind::Strength)
            .expect("Strength pushed");
        assert!(
            !strength.skip_next_tick,
            "Strength is not a tickable-duration power; flag must stay false"
        );
    }

    // -----------------------------------------------------------------
    // Bead `sts2-rs-kand1`: apply_power_to_creature stack semantics.
    // Pins the 4 contract points: amount sums, counter preserved,
    // applier latest-wins (via the _with_applier surface), and
    // skip_next_tick set on FRESH application only.
    // -----------------------------------------------------------------

    /// Stacking a second instance of the same `kind` sums the amount
    /// via saturating_add. Mirrors Python `PowerInstance.add_stacks`.
    #[test]
    fn kand1_apply_power_stacks_amount_saturating() {
        let mut state = CombatState::default();
        state.player.current_hp = 80;
        state.player.max_hp = 80;
        let player_uid = state.init_player_creature();
        apply_power_to_creature(&mut state, player_uid, PowerKind::Strength, 2);
        apply_power_to_creature(&mut state, player_uid, PowerKind::Strength, 3);
        let strength = state
            .powers
            .iter()
            .find(|p| p.kind == PowerKind::Strength)
            .expect("Strength pushed");
        assert_eq!(strength.amount, 5, "stacked amount = 2 + 3");
        // Only one instance — the second call stacked into the first.
        assert_eq!(
            state
                .powers
                .iter()
                .filter(|p| p.kind == PowerKind::Strength)
                .count(),
            1,
        );
    }

    /// Per-instance `counter` is preserved across re-application
    /// (bead `sts2-rs-6ynt.6.11` policy: per-instance scratch is a
    /// running total — adding stacks doesn't reset it).
    #[test]
    fn kand1_apply_power_preserves_counter_on_stack() {
        let mut state = CombatState::default();
        state.player.current_hp = 80;
        state.player.max_hp = 80;
        let player_uid = state.init_player_creature();
        apply_power_to_creature(&mut state, player_uid, PowerKind::Strength, 1);
        // Simulate a listener that bumped the counter.
        state
            .powers
            .iter_mut()
            .find(|p| p.kind == PowerKind::Strength)
            .expect("present")
            .counter = 7;
        apply_power_to_creature(&mut state, player_uid, PowerKind::Strength, 4);
        let p = state
            .powers
            .iter()
            .find(|p| p.kind == PowerKind::Strength)
            .expect("present");
        assert_eq!(p.amount, 5, "amount stacked normally");
        assert_eq!(p.counter, 7, "per-instance counter preserved across stack");
    }

    /// `apply_power_to_creature_with_applier` overwrites the
    /// `applier` field on re-application (latest-wins). The base
    /// surface (no applier) leaves the field unchanged.
    #[test]
    fn kand1_apply_power_with_applier_rebinds_latest_wins() {
        let mut state = CombatState::default();
        state.player.current_hp = 80;
        state.player.max_hp = 80;
        let player_uid = state.init_player_creature();
        let applier_a = state.spawn_enemy(MonsterKind::Nibbit);
        let applier_b = state.spawn_enemy(MonsterKind::Nibbit);

        apply_power_to_creature_with_applier(
            &mut state,
            player_uid,
            PowerKind::Strength,
            1,
            Some(applier_a),
        );
        let p = state
            .powers
            .iter()
            .find(|p| p.kind == PowerKind::Strength)
            .expect("present");
        assert_eq!(p.applier, Some(applier_a), "first apply binds applier_a");

        apply_power_to_creature_with_applier(
            &mut state,
            player_uid,
            PowerKind::Strength,
            1,
            Some(applier_b),
        );
        let p = state
            .powers
            .iter()
            .find(|p| p.kind == PowerKind::Strength)
            .expect("present");
        assert_eq!(
            p.applier,
            Some(applier_b),
            "stack rebinds to applier_b (latest-wins)"
        );
    }

    /// Bead `sts2-rs-x3ql3`: short-circuit paths in
    /// `apply_power_to_creature`. Each early-return must leave
    /// `state.powers` unchanged.
    #[test]
    fn x3ql3_apply_power_short_circuits_on_non_positive_amount() {
        let mut state = CombatState::default();
        state.player.current_hp = 80;
        state.player.max_hp = 80;
        let player_uid = state.init_player_creature();
        let powers_before = state.powers.len();

        // amount <= 0 returns early before the creature lookup.
        apply_power_to_creature(&mut state, player_uid, PowerKind::Strength, 0);
        apply_power_to_creature(&mut state, player_uid, PowerKind::Strength, -3);
        assert_eq!(
            state.powers.len(),
            powers_before,
            "amount <= 0 must not add a power",
        );
    }

    /// `apply_power_to_creature` silently no-ops when `target_uid`
    /// is not present in the arena. No panic.
    #[test]
    fn x3ql3_apply_power_short_circuits_on_missing_target() {
        let mut state = CombatState::default();
        state.player.current_hp = 80;
        state.player.max_hp = 80;
        let _ = state.init_player_creature();
        let powers_before = state.powers.len();

        let phantom = CreatureUid(NonZeroU32::new(9999).expect("non-zero"));
        apply_power_to_creature(&mut state, phantom, PowerKind::Strength, 5);
        assert_eq!(
            state.powers.len(),
            powers_before,
            "missing target uid must not add a power",
        );
    }

    /// Bead `sts2-rs-1tulq`: companion short-circuit coverage for
    /// `apply_power_to_creature_with_applier`. Same three guards
    /// (amount<=0, missing target, dead target) as the base
    /// surface — pin them all so a regression that drifts one
    /// branch but not the other surfaces immediately.
    #[test]
    fn t1ulq_apply_power_with_applier_short_circuits_on_non_positive_amount() {
        let mut state = CombatState::default();
        state.player.current_hp = 80;
        state.player.max_hp = 80;
        let player_uid = state.init_player_creature();
        let applier = state.spawn_enemy(MonsterKind::Nibbit);
        let powers_before = state.powers.len();
        apply_power_to_creature_with_applier(
            &mut state,
            player_uid,
            PowerKind::Strength,
            0,
            Some(applier),
        );
        apply_power_to_creature_with_applier(
            &mut state,
            player_uid,
            PowerKind::Strength,
            -5,
            Some(applier),
        );
        assert_eq!(state.powers.len(), powers_before);
    }

    #[test]
    fn t1ulq_apply_power_with_applier_short_circuits_on_missing_target() {
        let mut state = CombatState::default();
        state.player.current_hp = 80;
        state.player.max_hp = 80;
        let _ = state.init_player_creature();
        let applier = state.spawn_enemy(MonsterKind::Nibbit);
        let powers_before = state.powers.len();
        let phantom = CreatureUid(NonZeroU32::new(9999).expect("non-zero"));
        apply_power_to_creature_with_applier(
            &mut state,
            phantom,
            PowerKind::Strength,
            3,
            Some(applier),
        );
        assert_eq!(state.powers.len(), powers_before);
    }

    #[test]
    fn t1ulq_apply_power_with_applier_short_circuits_on_dead_target() {
        let mut state = CombatState::default();
        let enemy_uid = state.spawn_enemy(MonsterKind::Nibbit);
        let applier_uid = state.spawn_enemy(MonsterKind::Nibbit);
        for c in &mut state.creatures {
            if c.id == enemy_uid.0 {
                c.current_hp = 0;
                break;
            }
        }
        let powers_before = state.powers.len();
        apply_power_to_creature_with_applier(
            &mut state,
            enemy_uid,
            PowerKind::Strength,
            5,
            Some(applier_uid),
        );
        assert_eq!(state.powers.len(), powers_before);
    }

    /// Fresh application via `_with_applier` persists the applier
    /// on the newly-created Power record (kand1 covered the stack
    /// path; this pins the fresh-spawn path).
    #[test]
    fn t1ulq_apply_power_with_applier_persists_applier_on_fresh_spawn() {
        let mut state = CombatState::default();
        state.player.current_hp = 80;
        state.player.max_hp = 80;
        let player_uid = state.init_player_creature();
        let applier = state.spawn_enemy(MonsterKind::Nibbit);
        apply_power_to_creature_with_applier(
            &mut state,
            player_uid,
            PowerKind::Strength,
            2,
            Some(applier),
        );
        let p = state
            .powers
            .iter()
            .find(|p| p.kind == PowerKind::Strength)
            .expect("Strength pushed");
        assert_eq!(p.applier, Some(applier), "fresh apply persists applier");
        assert_eq!(p.amount, 2);
    }

    /// A dead creature (`current_hp == 0`) is treated the same as a
    /// missing target. Mirrors Python `apply_power` filter that
    /// skips dead creatures.
    #[test]
    fn x3ql3_apply_power_short_circuits_on_dead_target() {
        let mut state = CombatState::default();
        let enemy_uid = state.spawn_enemy(MonsterKind::Nibbit);
        // Kill the spawned enemy.
        for c in &mut state.creatures {
            if c.id == enemy_uid.0 {
                c.current_hp = 0;
                break;
            }
        }
        let powers_before = state.powers.len();
        apply_power_to_creature(&mut state, enemy_uid, PowerKind::Strength, 5);
        assert_eq!(
            state.powers.len(),
            powers_before,
            "dead target (current_hp=0) must not receive new powers",
        );
    }

    #[test]
    fn pillar_of_creation_grants_block_on_player_card_generation() {
        use std::num::NonZeroU32;
        let mut state = CombatState::default();
        let pid = NonZeroU32::new(1).expect("nz");
        state.powers.push(crate::Power {
            id: pid,
            kind: PowerKind::PillarOfCreation,
            amount: 3,
            counter: 0,
            applier: None,
            skip_next_tick: false,
        });
        state.player.powers.push(crate::PowerUid(pid));

        // added_by_player = true (a player-generated card) → block granted.
        fire_pillar_of_creation_block_on_card_generation(
            &mut state,
            crate::CardUid::new(1).expect("nz"),
            true,
        );
        assert_eq!(
            state.player.block, 3,
            "3 block granted per player-generated card"
        );

        // added_by_player = false (a monster-added card on the enemy turn) → no block.
        fire_pillar_of_creation_block_on_card_generation(
            &mut state,
            crate::CardUid::new(1).expect("nz"),
            false,
        );
        assert_eq!(
            state.player.block, 3,
            "no block when not added by the player (monster-generated card)"
        );
    }

    /// `route_generated_into_hand` (the player generates-cards-into-hand path:
    /// SpectrumShift / CallOfTheVoid turn-start powers, BigHat/VexingPuzzlebox
    /// relics, potions) must fire the `AfterCardGeneratedForCombat` listeners
    /// with `addedByPlayer = true` — even at TURN START, where the Play pile is
    /// empty. The prior port fired none of them, so a turn-start SpectrumShift
    /// granted no PillarOfCreation block (parity fuzz Regent seeds 422/494).
    /// Bead `sts2-rs-gen-added-by-player`.
    #[test]
    fn route_generated_into_hand_fires_pillar_at_turn_start() {
        use std::num::NonZeroU32;
        let mut state = CombatState::default();
        let pid = NonZeroU32::new(1).expect("nz");
        state.powers.push(crate::Power {
            id: pid,
            kind: PowerKind::PillarOfCreation,
            amount: 4,
            counter: 0,
            applier: None,
            skip_next_tick: false,
        });
        state.player.powers.push(crate::PowerUid(pid));
        // Empty Play pile = turn-start generation (the old heuristic would have
        // blocked it).
        assert!(state.player.play.is_empty());
        // A generated card already materialized in the arena (as the SpectrumShift
        // sampler would leave it), routed into hand.
        let card_uid = CardUid::new(1).expect("nz");
        state.cards.push(crate::cards::Card {
            uid: card_uid,
            card_id: crate::cards::CardId::Shiv,
            cost: 0,
            card_type: crate::cards::CardType::Skill,
            target_type: crate::cards::TargetType::Enemy,
            upgraded: false,
            base_damage: 0,
            base_block: 0,
            combat_vars: crate::cards::CombatVars::new(),
            enchantments: crate::cards::CardEnchantments::new(),
            tags: crate::cards::CardTags::NONE,
            energy_spent: 0,
            base_replay_count: 0,
            keyword_override: None,
            affliction: None,
        });

        route_generated_into_hand(&mut state, &[card_uid]);

        assert_eq!(
            state.player.block, 4,
            "turn-start (empty Play pile) generation must still grant PillarOfCreation block"
        );
    }

    #[test]
    fn spawn_with_origin_true_fires_arsenal_on_empty_play_pile() {
        use std::num::NonZeroU32;
        let mut state = CombatState::default();
        let pid = NonZeroU32::new(1).expect("nz");
        state.powers.push(crate::Power {
            id: pid,
            kind: PowerKind::Arsenal,
            amount: 1,
            counter: 0,
            applier: None,
            skip_next_tick: false,
        });
        state.player.powers.push(crate::PowerUid(pid));
        // Empty Play pile = a potion use / turn-start forge (the heuristic in
        // plain `spawn_card_into_hand` would read `added_by_player = false`).
        assert!(state.player.play.is_empty());

        let make_card = || crate::cards::Card {
            uid: CardUid::new(1).expect("nz"),
            card_id: crate::cards::CardId::Shiv,
            cost: 0,
            card_type: crate::cards::CardType::Skill,
            target_type: crate::cards::TargetType::Enemy,
            upgraded: false,
            base_damage: 0,
            base_block: 0,
            combat_vars: crate::cards::CombatVars::new(),
            enchantments: crate::cards::CardEnchantments::new(),
            tags: crate::cards::CardTags::NONE,
            energy_spent: 0,
            base_replay_count: 0,
            keyword_override: None,
            affliction: None,
        };

        // Plain heuristic path on an empty Play pile → added_by_player=false → no grant.
        spawn_card_into_hand(&mut state, make_card());
        assert_eq!(
            state.player_power_amount(PowerKind::Strength),
            0,
            "heuristic path on empty Play pile must NOT fire Arsenal",
        );

        // Explicit-origin path with true → Arsenal fires regardless of Play pile.
        spawn_card_into_hand_with_origin(&mut state, make_card(), true);
        assert_eq!(
            state.player_power_amount(PowerKind::Strength),
            1,
            "explicit added_by_player=true must fire Arsenal(1) Strength on empty Play pile",
        );
    }

    #[test]
    fn child_of_the_stars_grants_block_on_stars_spent() {
        use std::num::NonZeroU32;
        let mut state = CombatState::default();
        state.player.stars = 3;
        let pid = NonZeroU32::new(1).expect("nz");
        state.powers.push(crate::Power {
            id: pid,
            kind: PowerKind::ChildOfTheStars,
            amount: 2,
            counter: 0,
            applier: None,
            skip_next_tick: false,
        });
        state.player.powers.push(crate::PowerUid(pid));

        let spent = state.spend_stars(2);
        assert_eq!(spent, 2, "spent 2 of 3 stars");
        assert_eq!(
            state.player.block, 4,
            "ChildOfTheStars(2) * 2 stars spent = 4 block"
        );

        // Spending 0 stars grants no block.
        let s0 = state.spend_stars(0);
        assert_eq!(s0, 0);
        assert_eq!(state.player.block, 4, "no spend -> no extra block");
    }

    /// `skip_next_tick` is set on FRESH application of
    /// Vulnerable/Weak/Frail only. Stacking a second instance does
    /// not re-arm the flag (the flag is a one-shot "defer first
    /// decrement"; a re-application after the flag was already
    /// consumed must not reset it).
    #[test]
    fn kand1_apply_power_skip_next_tick_armed_on_fresh_only() {
        let mut state = CombatState::default();
        state.player.current_hp = 50;
        state.player.max_hp = 50;
        let player_uid = state.init_player_creature();
        apply_power_to_creature(&mut state, player_uid, PowerKind::Vulnerable, 2);
        let p = state
            .powers
            .iter()
            .find(|p| p.kind == PowerKind::Vulnerable)
            .expect("Vulnerable pushed");
        assert!(p.skip_next_tick, "fresh Vulnerable arms skip_next_tick");

        // Simulate a tick consuming the flag.
        state
            .powers
            .iter_mut()
            .find(|p| p.kind == PowerKind::Vulnerable)
            .expect("present")
            .skip_next_tick = false;

        // Re-apply: stack into the existing power. Flag must NOT
        // re-arm — stacking doesn't reset the one-shot defer.
        apply_power_to_creature(&mut state, player_uid, PowerKind::Vulnerable, 1);
        let p = state
            .powers
            .iter()
            .find(|p| p.kind == PowerKind::Vulnerable)
            .expect("present");
        assert_eq!(p.amount, 3, "amount stacked to 3");
        assert!(
            !p.skip_next_tick,
            "stacked re-application must not re-arm skip_next_tick",
        );
    }

    #[test]
    fn random_position_spawn_skips_shuffle_read_when_combat_ending() {
        let (mut state, enemy) = fresh_state_with_one_enemy();
        state.player.current_hp = 80;
        state.player.max_hp = 80;
        let _ = state.init_player_creature();

        // Killing blow already landed: the lone primary enemy is at 0 HP, so
        // `combat_is_ending` is true even though `is_over` has not flipped yet.
        state
            .creatures
            .iter_mut()
            .find(|c| c.id == enemy.0)
            .expect("enemy present")
            .current_hp = 0;
        assert!(
            crate::combat_loop::combat_is_ending(&state),
            "lethal hit: combat is ending",
        );

        let rng_before = state.run_rng.shuffle.clone();
        let arena_before = state.cards.len();
        let draw_before = state.player.draw.len();

        let uid = spawn_card_into_draw_pile_random_position(
            &mut state,
            placeholder_card(crate::cards::CardId::Soul),
        );

        // The run-level shuffle stream must NOT advance (no Random read).
        assert_eq!(
            state.run_rng.shuffle, rng_before,
            "combat ending: must not consume an Rng.Shuffle read",
        );
        assert_eq!(
            state.cards.len(),
            arena_before + 1,
            "uid is allocated in the arena even though the spawn is dropped",
        );
        assert!(
            state.cards.iter().any(|c| c.uid == uid),
            "returned uid resolves to the pushed card",
        );
        // ...but it never enters the draw pile.
        assert_eq!(
            state.player.draw.len(),
            draw_before,
            "combat ending: generated soul does not enter the draw pile",
        );
        assert!(
            !state.player.draw.contains(&uid),
            "generated soul not in draw pile",
        );
    }

    /// Sanity counterpart: while combat is IN PROGRESS (enemy still alive), the
    /// random-position spawn DOES consume a shuffle read and inserts the card --
    /// so the gate above is the only behavioral change.
    #[test]
    fn random_position_spawn_reads_shuffle_when_combat_in_progress() {
        let (mut state, _enemy) = fresh_state_with_one_enemy();
        state.player.current_hp = 80;
        state.player.max_hp = 80;
        let _ = state.init_player_creature();
        assert!(
            !crate::combat_loop::combat_is_ending(&state),
            "enemy alive + player alive: combat in progress",
        );

        let rng_before = state.run_rng.shuffle.clone();
        let uid = spawn_card_into_draw_pile_random_position(
            &mut state,
            placeholder_card(crate::cards::CardId::Soul),
        );

        assert_ne!(
            state.run_rng.shuffle, rng_before,
            "in progress: the Random position consumes one Rng.Shuffle read",
        );
        assert!(
            state.player.draw.contains(&uid),
            "in progress: generated soul enters the draw pile",
        );
    }
}

#[cfg(test)]
mod should_owner_death_trigger_fatal_tests {
    use super::*;
    use crate::MonsterKind;

    fn fresh() -> CombatState {
        let mut state = CombatState {
            rng: crate::dotnet_rng::Rng::new(0_i32),
            ..Default::default()
        };
        state.player.current_hp = 70;
        state.player.max_hp = 70;
        let _ = state.init_player_creature();
        state
    }

    fn kill(state: &mut CombatState, uid: CreatureUid) {
        if let Some(c) = state.creatures.iter_mut().find(|c| c.id == uid.0) {
            c.current_hp = 0;
        }
    }

    #[test]
    fn plain_monster_triggers_fatal() {
        let mut state = fresh();
        let nibbit = state.spawn_enemy(MonsterKind::Nibbit);
        assert!(should_owner_death_trigger_fatal(&state, nibbit));
    }

    #[test]
    fn minion_never_triggers_fatal() {
        let mut state = fresh();
        let e = state.spawn_enemy(MonsterKind::Nibbit);
        apply_power_to_creature(&mut state, e, PowerKind::Minion, 1);
        assert!(!should_owner_death_trigger_fatal(&state, e));
    }

    #[test]
    fn reattach_is_fatal_only_once_every_other_segment_is_dead() {
        let mut state = fresh();
        let front = state.spawn_enemy(MonsterKind::DecimillipedeSegmentFront);
        let middle = state.spawn_enemy(MonsterKind::DecimillipedeSegmentMiddle);
        let back = state.spawn_enemy(MonsterKind::DecimillipedeSegmentBack);
        for uid in [front, middle, back] {
            assert!(
                state
                    .creatures
                    .iter()
                    .find(|c| c.id == uid.0)
                    .expect("spawned")
                    .powers
                    .iter()
                    .any(|pu| state
                        .powers
                        .get_by_id(pu.0)
                        .is_some_and(|p| p.kind == PowerKind::Reattach)),
                "segment spawns with Reattach"
            );
        }

        // All three alive: killing any one is not fatal.
        for uid in [front, middle, back] {
            assert!(
                !should_owner_death_trigger_fatal(&state, uid),
                "two siblings still standing → the segment reattaches"
            );
        }

        // One sibling down; the other two still block each other.
        kill(&mut state, back);
        assert!(!should_owner_death_trigger_fatal(&state, front));
        assert!(!should_owner_death_trigger_fatal(&state, middle));
        // …and the corpse itself keeps its Reattach, so it too is still
        // non-fatal while a live sibling remains
        // (`ShouldPowerBeRemovedAfterOwnerDeath` → `false`).
        assert!(!should_owner_death_trigger_fatal(&state, back));

        // Last standing segment: every OTHER Reattach carrier is dead.
        kill(&mut state, middle);
        assert!(
            should_owner_death_trigger_fatal(&state, front),
            "killing the LAST segment is a genuine fatal"
        );
    }

    /// The scan keys on the Reattach power, not on the species: a
    /// non-Decimillipede enemy standing beside the segments does not keep
    /// the last segment's death non-fatal.
    #[test]
    fn non_segment_bystander_does_not_block_the_final_fatal() {
        let mut state = fresh();
        let front = state.spawn_enemy(MonsterKind::DecimillipedeSegmentFront);
        let back = state.spawn_enemy(MonsterKind::DecimillipedeSegmentBack);
        let bystander = state.spawn_enemy(MonsterKind::Nibbit);
        kill(&mut state, back);
        assert!(
            state
                .creatures
                .iter()
                .any(|c| c.id == bystander.0 && c.current_hp > 0),
            "bystander is alive"
        );
        assert!(
            should_owner_death_trigger_fatal(&state, front),
            "a live non-Reattach enemy is not an 'other segment'"
        );
    }
}
