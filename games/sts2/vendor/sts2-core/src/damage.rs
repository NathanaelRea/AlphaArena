//! Direct `apply_damage` primitive.
//!
//! Mirrors `sts2-rl-agent@01c094d:sts2_env/core/damage.py::apply_damage` end
//! to end. Pipeline order, locked by the Python source-of-truth:
//!
//!   1. `modify_damage` (additive → multiplicative → cap → single floor)
//!      — plumbed by bead sts2-rs-58w; this fn calls it.
//!   2. `before_damage_received` event hook (Thorns, `FlameBarrier`).
//!   3. Block absorption — `min(damage, block)` is consumed by `target.block`,
//!      the residual is the unblocked damage.
//!   4. `modify_hp_lost` chain (additive → multiplicative → cap → single
//!      floor) — plumbed by bead sts2-rs-nj8 (this bead). Phase-2 has zero
//!      active listeners so the chain is identity for VTHIN-2; Phase-7
//!      Buffer / `HardenedShell` / `TungstenRod` arms slot in without
//!      breaking byte-equality.
//!   5. HP loss on the target.
//!   6. `after_damage_given` + `after_damage_received` event hooks.
//!
//! Bead sts2-rs-5if (VTHIN-2) shipped this primitive with the
//! `modify_damage` pipeline + block + HP write but NO HP-loss chain; bead
//! sts2-rs-nj8 inserts step 4. With no Phase-2 listener exercising
//! `modify_hp_lost`, VTHIN-2's byte-equality with Python is preserved.
//!
//! Bead sts2-rs-v7d (P2-2c) wired the `dealer: CreatureRef`, `target: CreatureRef`,
//! and `props: ValueProps` triple through `DamageCtx` + `HpLostCtx` so the
//! per-listener Strength / Vulnerable / Weak / Frail / Dexterity / Intangible
//! arms can fire owner-target + `is_powered` guards. Multi-creature scenarios
//! (Strength on enemy A only buffs enemy A's attacks, etc.) now route
//! correctly.

use crate::cards::CardId;
use crate::hooks::{self, CreatureRef, DamageCtx, HpLostCtx, ValueProps};
use crate::relic_effects::channels::{relic_channel_live, PlannedChannel};
use crate::{CombatState, CreatureUid};

// Hot-path presence gates (perf). `PowerStore::present_kinds()` is a
// documented superset of every live power's kind, so a presence-check miss
// provably means no live power of that kind exists and the guarded walk can
// be skipped bit-identically (see the `PowerKindSet` docs in lib.rs).
// Single-kind gates use `PowerKindSet::contains` (one word test); only the
// genuinely multi-kind gate below needs a mask + `intersects`.
const ADAPTABLE_OR_REATTACH_MASK: crate::PowerKindSet =
    crate::PowerKindSet::from_kinds(&[crate::PowerKind::Adaptable, crate::PowerKind::Reattach]);

pub(crate) fn remove_constrict_from_dead_applier(state: &mut CombatState, dead: CreatureUid) {
    let ids: smallvec::SmallVec<[std::num::NonZeroU32; 2]> = state
        .powers
        .iter()
        .filter(|p| p.kind == crate::PowerKind::Constrict && p.applier == Some(dead))
        .map(|p| p.id)
        .collect();
    for pid in ids {
        state.drop_power(pid);
    }
}

pub(crate) fn remove_hex_from_dead_applier(state: &mut CombatState, dead: CreatureUid) {
    let ids: smallvec::SmallVec<[std::num::NonZeroU32; 2]> = state
        .powers
        .iter()
        .filter(|p| p.kind == crate::PowerKind::Hex && p.applier == Some(dead))
        .map(|p| p.id)
        .collect();
    for pid in ids {
        state.drop_power(pid);
    }
}

pub(crate) fn remove_dampen_from_dead_applier(state: &mut CombatState, dead: CreatureUid) {
    let ids: smallvec::SmallVec<[std::num::NonZeroU32; 2]> = state
        .powers
        .iter()
        .filter(|p| p.kind == crate::PowerKind::Dampen && p.applier == Some(dead))
        .map(|p| p.id)
        .collect();
    if ids.is_empty() {
        return;
    }
    if let Some(player_uid) = state.player.creature_uid {
        let _ = crate::monster_power_effects::dispatch_after_removed_for_power(
            state,
            player_uid,
            crate::PowerKind::Dampen,
        );
    }
    for pid in ids {
        state.drop_power(pid);
    }
}

pub(crate) fn remove_shrink_from_dead_applier(state: &mut CombatState, dead: CreatureUid) {
    let ids: smallvec::SmallVec<[std::num::NonZeroU32; 2]> = state
        .powers
        .iter()
        .filter(|p| p.kind == crate::PowerKind::Shrink && p.applier == Some(dead))
        .map(|p| p.id)
        .collect();
    for pid in ids {
        state.drop_power(pid);
    }
}

pub(crate) fn remove_debuffs_from_dead_illusion(state: &mut CombatState, dead: CreatureUid) {
    // Perf gate: no live Illusion power ⇒ `has_illusion` is provably false.
    if !state
        .powers
        .present_kinds()
        .contains(crate::PowerKind::Illusion)
    {
        return;
    }
    let Some(creature) = state.creatures.iter().find(|c| c.id == dead.0) else {
        return;
    };
    let has_illusion = creature.powers.iter().any(|puid| {
        state
            .powers
            .get_by_id(puid.0)
            .is_some_and(|p| p.kind == crate::PowerKind::Illusion)
    });
    if !has_illusion {
        return;
    }
    // Collect this creature's Debuff-typed power ids, then unlink them from all
    // three power surfaces (central rows + every creature mirror), mirroring
    // `remove_shrink_from_dead_applier`'s multi-surface unlink.
    let creature_power_uids: smallvec::SmallVec<[std::num::NonZeroU32; 8]> =
        creature.powers.iter().map(|u| u.0).collect();
    let debuff_ids: smallvec::SmallVec<[std::num::NonZeroU32; 4]> = state
        .powers
        .iter()
        .filter(|p| {
            creature_power_uids.contains(&p.id)
                && crate::afflictions::classify(p.kind).is_debuff()
                && !crate::afflictions::is_temporary_power_debuff(p.kind)
        })
        .map(|p| p.id)
        .collect();
    for pid in debuff_ids {
        state.powers.retain(|p| p.id != pid);
        state.player.powers.retain(|u| u.0 != pid);
        for c in &mut state.creatures {
            c.powers.retain(|u| u.0 != pid);
        }
    }
}

fn arm_reattach_dead_state(state: &mut CombatState, dead: CreatureUid) {
    use crate::PowerKind;
    // Perf gate: no live Reattach power ⇒ `carries_reattach` is provably
    // false for every creature and this fn was a pure no-op walk.
    if !state
        .powers
        .present_kinds()
        .contains(crate::PowerKind::Reattach)
    {
        return;
    }
    let carries_reattach = |state: &CombatState, c: &crate::Creature| {
        c.powers.iter().any(|puid| {
            state
                .powers
                .get_by_id(puid.0)
                .is_some_and(|p| p.kind == PowerKind::Reattach)
        })
    };
    let Some(idx) = state.creatures.iter().position(|c| c.id == dead.0) else {
        return;
    };
    if !carries_reattach(state, &state.creatures[idx]) {
        return;
    }
    let another_segment_alive = state.enemy_uids.iter().any(|uid| {
        *uid != dead
            && state
                .creatures
                .iter()
                .any(|c| c.id == uid.0 && c.current_hp > 0 && carries_reattach(state, c))
    });
    if !another_segment_alive {
        return;
    }
    let creature = &mut state.creatures[idx];
    let Some(ai) = creature.ai.as_mut() else {
        return;
    };
    if ai.force_current_state_by_name("DEAD") {
        creature.intent = None;
    }
}

fn arm_illusion_revive_telegraph(state: &mut CombatState, dead: CreatureUid) {
    // Perf gate: no live Illusion power ⇒ the carrier check is provably false.
    if !state
        .powers
        .present_kinds()
        .contains(crate::PowerKind::Illusion)
    {
        return;
    }
    let Some(idx) = state.creatures.iter().position(|c| c.id == dead.0) else {
        return;
    };
    let carries_illusion = state.creatures[idx].powers.iter().any(|puid| {
        state
            .powers
            .get_by_id(puid.0)
            .is_some_and(|p| p.kind == crate::PowerKind::Illusion)
    });
    if !carries_illusion {
        return;
    }
    state.creatures[idx].intent = Some(crate::Intent::Heal);
}

fn arm_adaptable_respawn_telegraph(state: &mut CombatState, dead: CreatureUid) {
    // Perf gate: no live Adaptable power ⇒ the carrier check is provably false.
    if !state
        .powers
        .present_kinds()
        .contains(crate::PowerKind::Adaptable)
    {
        return;
    }
    let Some(idx) = state.creatures.iter().position(|c| c.id == dead.0) else {
        return;
    };
    let carries_adaptable = state.creatures[idx].powers.iter().any(|puid| {
        state
            .powers
            .get_by_id(puid.0)
            .is_some_and(|p| p.kind == crate::PowerKind::Adaptable)
    });
    if !carries_adaptable {
        return;
    }
    state.creatures[idx].intent = Some(crate::Intent::Heal);
}

pub(crate) fn strip_powers_on_adaptable_death(state: &mut CombatState, dead: CreatureUid) {
    use crate::PowerKind;
    // Perf gate: no live Adaptable/Reattach power ⇒ `has_revive_power` is
    // provably false.
    if !state
        .powers
        .present_kinds()
        .intersects(&ADAPTABLE_OR_REATTACH_MASK)
    {
        return;
    }
    let Some(creature) = state.creatures.iter().find(|c| c.id == dead.0) else {
        return;
    };
    let has_revive_power = creature.powers.iter().any(|puid| {
        state
            .powers
            .get_by_id(puid.0)
            .is_some_and(|p| matches!(p.kind, PowerKind::Adaptable | PowerKind::Reattach))
    });
    if !has_revive_power {
        return;
    }
    let survives = |kind: PowerKind| {
        matches!(
            kind,
            PowerKind::Adaptable
                | PowerKind::PainfulStabs
                | PowerKind::Nemesis
                | PowerKind::Reattach
        )
    };
    let creature_power_uids: smallvec::SmallVec<[std::num::NonZeroU32; 8]> =
        creature.powers.iter().map(|u| u.0).collect();
    let strip_ids: smallvec::SmallVec<[std::num::NonZeroU32; 8]> = state
        .powers
        .iter()
        .filter(|p| creature_power_uids.contains(&p.id) && !survives(p.kind))
        .map(|p| p.id)
        .collect();
    for pid in strip_ids {
        state.powers.retain(|p| p.id != pid);
        state.player.powers.retain(|u| u.0 != pid);
        for c in &mut state.creatures {
            c.powers.retain(|u| u.0 != pid);
        }
    }
}

pub fn apply_damage(
    state: &mut CombatState,
    dealer: CreatureRef,
    target: CreatureUid,
    raw_damage: i32,
    props: ValueProps,
    card: Option<CardId>,
) -> i32 {
    apply_damage_full(state, dealer, target, raw_damage, props, card).hp_loss
}

/// Resolve the originating card **instance** uid for a `ModifyDamageCtx`,
/// consistent with the `card: Option<CardId>` already threaded by the
/// caller. The card currently mid-resolution is on top of `state.player.play`
/// (`combat_loop::play_card` moves `Hand → Play` before dispatch); we return
/// that uid only when its `card_id` equals the passed `card`, so the uid and
/// id always agree. Returns `None` for non-card damage (`card == None`) or
/// when the proximate source isn't the top-of-`Play` card (e.g. a relic
/// listener that passes an explicit `card_id`). Bead `sts2-rs-nwz1n`.
#[inline]
fn originating_card_uid(state: &CombatState, card: Option<CardId>) -> Option<crate::CardUid> {
    let card_id = card?;
    let uid = crate::card_effects::resolving_card_uid(state)?;
    let idx = uid.0.get() as usize - 1;
    if state.cards.get(idx).is_some_and(|c| c.card_id == card_id) {
        Some(uid)
    } else {
        None
    }
}

#[derive(Debug, Clone, Copy)]
pub struct DamageOutcome {
    pub hp_loss: i32,
    pub blocked: i32,
    pub overkill: i32,
    pub total_damage: i32,
    pub was_target_killed: bool,
}

#[must_use]
pub fn compute_modified_damage(
    state: &CombatState,
    dealer: CreatureRef,
    target: CreatureUid,
    raw_damage: i32,
    props: ValueProps,
    card: Option<CardId>,
) -> i32 {
    let ctx = DamageCtx {
        dealer,
        target: CreatureRef::Enemy(target),
        props,
    };

    // Full damage pipeline (additive → mul → cap → single floor → max(0, _)).
    // `modify_damage` floors once at the end via `DamageMul::apply` (rational
    // `div_euclid`), matching Python's `math.floor` exactly.
    //
    // Bead `sts2-rs-6jk` (j87-a): fold the relic_effects-family additive
    // contribution INTO `raw_damage` before the hooks-family pipeline runs so
    // multiplicative + cap + floor apply to the combined sum. Mirrors Python
    // `hooks.py:79-82` where all `modify_damage_additive` owners sum to a
    // single delta consumed by the multi-stage pipeline. Hooks-family relic
    // listeners (legacy `iter_relic_listeners` arms) still run inside
    // `hooks::modify_damage`; the two registries compose left-to-right.
    // J01b: a dead channel (no owned handler) folds to the additive identity
    // `0` without building the context.
    let relic_additive = if relic_channel_live(state, PlannedChannel::ModifyDamageAdditive) {
        let relic_additive_md_ctx = crate::relic_effects::ModifyDamageCtx {
            dealer: dealer.to_creature_uid(state),
            target,
            base_damage: raw_damage,
            props,
            card,
            // Bead sts2-rs-nwz1n: the played instance uid — the top-of-`Play`
            // card when its id matches `card`. Lets MiniatureCannon read the
            // SPECIFIC instance's upgrade flag instead of the first same-id copy.
            card_uid: originating_card_uid(state, card),
        };
        crate::relic_effects::dispatch_modify_damage_additive(state, &relic_additive_md_ctx)
    } else {
        0
    };
    // The relic bonus is added after the played card's enchantment multiplier:
    // an Instinct Strike with Strike Dummy deals 6 x 2 + 3.
    hooks::modify_damage_with_additive(state, raw_damage, relic_additive, &ctx)
}

pub fn compute_modified_damage_flashing(
    state: &mut CombatState,
    dealer: CreatureRef,
    target: CreatureUid,
    raw_damage: i32,
    props: ValueProps,
    card: Option<CardId>,
) -> i32 {
    let final_damage = compute_modified_damage(state, dealer, target, raw_damage, props, card);
    if crate::event_log::armed(state) {
        // Recomputing the relic-additive fold rather than threading it out of
        // `compute_modified_damage`: it is a pure function of the same
        // arguments, and this whole branch is cold (armed only).
        let relic_additive_md_ctx = crate::relic_effects::ModifyDamageCtx {
            dealer: dealer.to_creature_uid(state),
            target,
            base_damage: raw_damage,
            props,
            card,
            card_uid: originating_card_uid(state, card),
        };
        let base = raw_damage.saturating_add(
            crate::relic_effects::dispatch_modify_damage_additive(state, &relic_additive_md_ctx),
        );
        flash_damage_amount_modifiers(state, dealer, CreatureRef::Enemy(target), base, props);
    }
    final_damage
}

pub fn flash_damage_amount_modifiers(
    state: &mut CombatState,
    dealer: CreatureRef,
    target: CreatureRef,
    base_after_relic_additive: i32,
    props: ValueProps,
) {
    if !crate::event_log::armed(state) {
        return;
    }
    let ctx = hooks::DamageCtx {
        dealer,
        target,
        props,
    };
    for (owner, kind) in hooks::damage_amount_flashes(state, base_after_relic_additive, &ctx) {
        match owner {
            CreatureRef::Player => crate::event_log::flash_player_power(state, kind),
            CreatureRef::Enemy(uid) => crate::event_log::flash_power(state, uid, kind),
            // An ally's powers can reach the fold, but no ally-owned Intangible
            // / HardToKill / Slow exists at v0.107.1 and `flash_power` is
            // keyed on a creature uid an ally slot does not carry. Dropping it
            // is the same choice `LogCreature` makes elsewhere.
            CreatureRef::Ally(_) | CreatureRef::Nobody => {}
        }
    }
}

pub fn apply_damage_with_final(
    state: &mut CombatState,
    dealer: CreatureRef,
    target: CreatureUid,
    final_damage: i32,
    props: ValueProps,
) -> DamageOutcome {
    apply_damage_with_final_impl(state, dealer, target, final_damage, props, false)
}

pub fn apply_damage_direct_kill(
    state: &mut CombatState,
    dealer: CreatureRef,
    target: CreatureUid,
    final_damage: i32,
    props: ValueProps,
) -> DamageOutcome {
    apply_damage_with_final_impl(state, dealer, target, final_damage, props, true)
}

/// Human-readable dealer label for [`crate::damage_trace`]. Enemies resolve
/// to their species so a trace row reads `enemy:Rocket` rather than a uid the
/// reader would have to cross-reference against the roster.
pub(crate) fn describe_dealer_for_trace(state: &CombatState, dealer: CreatureRef) -> String {
    describe_dealer(state, dealer)
}

fn describe_dealer(state: &CombatState, dealer: CreatureRef) -> String {
    match dealer {
        CreatureRef::Player => "player".to_string(),
        CreatureRef::Ally(i) => format!("ally:{i}"),
        CreatureRef::Enemy(uid) => match state.creatures.iter().find(|c| c.id == uid.0) {
            Some(c) => format!("enemy:{}", c.monster_id.0),
            None => format!("enemy:#{}", uid.0.get()),
        },
        CreatureRef::Nobody => "nobody".to_string(),
    }
}

fn apply_damage_with_final_impl(
    state: &mut CombatState,
    dealer: CreatureRef,
    target: CreatureUid,
    final_damage: i32,
    props: ValueProps,
    bypass_hp_loss_cap: bool,
) -> DamageOutcome {
    // A hit aimed at a creature that is already dead does nothing: the later
    // hits of a multi-hit attack whose earlier hit killed the target do not
    // set off its Thorns or any other on-damage reaction.
    if state.creatures[creature_index_for(state, target)].current_hp <= 0 {
        return DamageOutcome {
            hp_loss: 0,
            blocked: 0,
            overkill: 0,
            total_damage: 0,
            was_target_killed: false,
        };
    }
    let target_ref = CreatureRef::Enemy(target);
    let ctx = DamageCtx {
        dealer,
        target: target_ref,
        props,
    };
    let hp_lost_ctx = HpLostCtx {
        dealer,
        target: target_ref,
        props,
    };

    // Step 2: before-damage-received event hook. Bead sts2-rs-3to (P2-2b)
    // promoted the dispatcher to `(state: &mut CombatState, ...)`: listeners
    // produce deferred-effect queue entries (Thorns: reflective
    // `Effect::DealHpLoss` to dealer) which the dispatcher drains internally
    // after the read-only walk via `apply_effects(state, &effects)`.
    hooks::dispatch_before_damage_received(state, &ctx);

    // Step 3-5: block absorption → modify_hp_lost pipeline → HP write. The
    // mutable creature borrow has to come AFTER the read-only
    // `dispatch_before_damage_received` call (which takes `&CombatState`),
    // and we have to compute `unblocked` before re-borrowing `state` for the
    // `modify_hp_lost` dispatcher walk. Layout:
    //
    //   - Inner block 1 (mut borrow): block absorption, compute unblocked.
    //   - `modify_hp_lost(state, ...)` (read-only borrow): apply HP-loss chain.
    //   - Inner block 2 (mut borrow): write HP loss to creature.
    //
    // **Phase-2 unblockable note**: bead 3to threads `ValueProps::UNBLOCKABLE`
    // through the canonical fixtures (Poison's UNBLOCKABLE | UNPOWERED tick).
    // Python's `damage.py:135-137` reads `unblockable = bool(props & UNBLOCKABLE)`
    // and skips block absorption entirely. The Rust path now mirrors that —
    // an UNBLOCKABLE hit treats `creature.block` as zero for absorption
    // purposes (block stays untouched).
    // Resolve the target's arena index ONCE for the whole call. The creatures
    // vec is append-only in production (corpses are retained; spawns push),
    // so the index stays valid across the intervening hook dispatches —
    // re-resolving it per step was three identical linear scans per hit.
    let creature_idx = creature_index_for(state, target);

    // Direct hits on Osty (e.g. Thorns on an Unleash attack) spend the
    // player's block. Only Osty takes the remaining damage, even on overkill.
    let hits_osty = state.player.pet_uid == Some(target);
    let (unblocked, target_fully_blocked_arm) = {
        let block = if hits_osty {
            &mut state.player.block
        } else {
            &mut state.creatures[creature_idx].block
        };
        let unblockable = props.contains(hooks::ValueProps::UNBLOCKABLE);
        let absorbed = if unblockable {
            0
        } else {
            final_damage.min(*block).max(0)
        };
        let fully_blocked_arm = !unblockable && *block > 0;
        *block -= absorbed;
        ((final_damage - absorbed).max(0), fully_blocked_arm)
    };
    if hits_osty {
        state.sync_creature_block_from_player();
    }

    // Step 4: modify_hp_lost pipeline. Mirrors Python's guarded call at
    // damage.py:140-141 (`if combat is not None and remaining > 0`); the
    // `remaining > 0` short-circuit is preserved here so a zero-damage hit
    // doesn't touch the dispatcher walk (matches Python byte-for-byte).
    let modified_hp_loss = if unblocked > 0 {
        if bypass_hp_loss_cap {
            unblocked
        } else {
            let after_hooks = hooks::modify_hp_lost(state, unblocked, &hp_lost_ctx);
            // Bead `sts2-rs-6jk` (j87-a): apply the relic_effects-family
            // `modify_hp_lost` fold AFTER the hooks-family pipeline so relic-side
            // listeners see the post-cap/post-clamp amount and transform it
            // left-to-right. `relic_effects::dispatch_modify_hp_lost` is a fold
            // returning the new amount; the BTreeMap walk order is deterministic
            // by `RelicId`. J01b: a dead channel leaves the amount unchanged.
            if relic_channel_live(state, PlannedChannel::ModifyHpLost) {
                let ml_ctx = crate::relic_effects::ModifyHpLostCtx {
                    target,
                    dealer: dealer.to_creature_uid(state),
                    props,
                };
                crate::relic_effects::dispatch_modify_hp_lost(state, &ml_ctx, after_hooks)
            } else {
                after_hooks
            }
        }
    } else {
        0
    };

    if unblocked > 0 && !bypass_hp_loss_cap {
        decrement_buffer_on_target(state, hp_lost_ctx.target);
        flash_intangible_on_target(state, hp_lost_ctx.target);
        flash_hardened_shell_on_target(state, hp_lost_ctx.target);
    }

    // Step 5: write HP loss.
    let (hp_loss, blocked, just_died, pre_hp, post_hp) = {
        let creature = &mut state.creatures[creature_idx];
        let pre_hp = creature.current_hp;
        let hp_loss = modified_hp_loss.min(creature.current_hp.max(0));
        creature.current_hp -= modified_hp_loss;
        if creature.current_hp < 0 {
            creature.current_hp = 0;
        }
        let just_died = pre_hp > 0 && creature.current_hp <= 0;
        // `final_damage` was reduced by the absorbed amount above; the
        // absorbed value is `final_damage - unblocked` (computed in the
        // inner block earlier — `let unblocked = …`). Re-derive it
        // here from the locals already in scope:
        (
            hp_loss,
            final_damage - unblocked,
            just_died,
            pre_hp,
            creature.current_hp,
        )
    };
    // Forensics only — see `damage_trace`. Placed immediately after the HP
    // write so the row reflects THIS hit, before any death teardown or
    // AfterDeath sibling reaction adds its own (separately traced) damage.
    if crate::damage_trace::armed() {
        let (target_id, dealer_label) = {
            let c = &state.creatures[creature_idx];
            let id = if state.player.creature_uid == Some(target) {
                "player".to_string()
            } else {
                c.monster_id.0.to_string()
            };
            (id, describe_dealer(state, dealer))
        };
        crate::damage_trace::record(
            dealer_label,
            target.0.get(),
            target_id,
            final_damage,
            blocked,
            hp_loss,
            pre_hp,
            post_hp,
            i32::from(state.round),
        );
    }
    if crate::event_log::armed(state) {
        let receiver = crate::event_log::LogCreature::of_uid(state, target);
        let dealer_who = crate::event_log::LogCreature::of_dealer(state, dealer);
        crate::event_log::record(
            state,
            crate::event_log::EventLogEntry::DamageReceived {
                dealer: Some(dealer_who),
                receiver,
                unblocked: modified_hp_loss,
                blocked,
                hp_before: pre_hp,
                hp_after: post_hp,
            },
        );
    }
    if hp_loss > 0 {
        hooks::dispatch_after_current_hp_changed(state, target, -hp_loss);
    }
    if just_died
        && state.player.creature_uid != Some(target)
        && !state.combat_log.newly_dead_this_turn.contains(&target)
    {
        state.combat_log.newly_dead_this_turn.push(target);
        crate::combat_loop::dispatch_after_death_listeners(state);
    }
    if just_died {
        state.reclaim_swipe_on_death(target);
        state.recover_heist_on_death(target);
    }
    let dead_side = if state.player.creature_uid == Some(target) {
        crate::Side::Player
    } else if state.enemy_uids.contains(&target) {
        crate::Side::Enemy
    } else {
        crate::Side::Player
    };
    // The death power whose `AfterDeath` handler fired below; its kill tail
    // (`enemy_death_effects::finish_kill`) runs after the AfterDamageGiven
    // hooks further down.
    let mut death_power_fired: Option<crate::PowerKind> = None;
    let death_ctx = hooks::AfterDeathCtx {
        dead: target,
        dead_side,
    };
    let mut relic_death_pending = just_died;
    if just_died {
        remove_constrict_from_dead_applier(state, target);
        remove_shrink_from_dead_applier(state, target);
        remove_hex_from_dead_applier(state, target);
        remove_dampen_from_dead_applier(state, target);
        arm_illusion_revive_telegraph(state, target);
        arm_adaptable_respawn_telegraph(state, target);
        arm_reattach_dead_state(state, target);
        let mut defer_possess = false;
        if dead_side == crate::Side::Enemy {
            // Gremlin Horn's draw and any auto-play resolve before Crab Rage,
            // revival, Stock, or the return of stolen Strength.
            let returns_strength = state.creatures[creature_idx].powers.iter().any(|uid| {
                state.powers.get_by_id(uid.0).is_some_and(|p| {
                    p.kind == crate::PowerKind::PossessStrength && p.amount > 0
                })
            });
            if hooks::power_kind_live(state, crate::PowerKind::CrabRage)
                || returns_strength
                || state.creatures[creature_idx].powers.iter().any(|uid| {
                    state.powers.get_by_id(uid.0).is_some_and(|p| {
                        matches!(p.kind, crate::PowerKind::SteamEruption | crate::PowerKind::Stock)
                            && p.amount > 0
                    })
                })
            {
                let draw_already_pending = state.pending_draw_resume.is_some();
                let _ = crate::relic_effects::dispatch_after_death(state, &death_ctx);
                relic_death_pending = false;
                // Stratagem can interrupt the Horn draw. Keep the corpse
                // untargetable through the pick and the resumed draw.
                if !draw_already_pending && state.pending_draw_resume.is_some() {
                    state.combat_log.after_death_resume = Some(target);
                }
                // An area hit queues the draw until all targets have been hit.
                defer_possess = returns_strength && state.combat_log.aoe_deferred_horn_draws > 0;
            }
        }
        // Bead `sts2-rs-ybtmu`: cross-creature power `AfterDeath` witness
        // dispatch (CrabRagePower / SurroundedPower). Fired from the same
        // death-record chokepoint so it triggers on every kill path.
        if state.combat_log.aoe_hit_in_progress {
            // An all-enemies hit lands on every target before the survivors
            // react to a death (a Crab Rage arm takes the hit first, then
            // gains its block).
            state.combat_log.aoe_deferred_deaths.push((target, dead_side, defer_possess));
        } else {
            hooks::dispatch_after_death(state, &death_ctx);
        }
        if dead_side == crate::Side::Enemy
            && !defer_possess
            && state.combat_log.after_death_resume != Some(target)
        {
            death_power_fired = crate::enemy_death_effects::fire_for_owner(state, target);
        }
    }

    // Bead `sts2-rs-c7ak`: record per-target hit into the in-flight
    // [`ActiveAttack`] frame (if any). `HandDrill` reads
    // `results.last().blocked > 0 && target.block == 0` to detect a
    // block-break on `after_damage_given`.
    state.record_attack_hit(target, blocked, hp_loss);

    let was_block_broken = if hits_osty {
        blocked > 0 && state.player.block <= 0
    } else {
        blocked > 0 && state.creatures[creature_idx].block <= 0
    };
    if was_block_broken {
        let breaker = dealer.to_creature_uid(state);
        let broken = if hits_osty {
            state.player.creature_uid.unwrap_or(target)
        } else {
            target
        };
        hooks::dispatch_after_block_broken(state, &hooks::AfterBlockBrokenCtx { broken, breaker });
    }

    // Bead `sts2-rs-jm6e` (ozy.4-rider): tally a player-as-dealer
    // powered hit for `BeatIntoShape`'s `forge_per_hit` rider
    // (`sts2-rl-agent@01c094d:sts2_env/cards/regent.py:599-607`).
    // Mirrors Python's `record_damage_event` at
    // `sts2_env/core/damage.py:161` (called unconditionally — block
    // is irrelevant) plus the `props.is_powered()` filter applied at
    // read time in `combat.py:1519-1531`. Player-uid view: only
    // increment when the player is the dealer; the only Phase-6
    // consumer (BeatIntoShape) reads the player-totals scalar via
    // [`crate::CombatState::count_player_powered_hits_this_turn`].
    if matches!(dealer, CreatureRef::Player) && props.is_powered() {
        state.player.powered_hits_this_turn = state.player.powered_hits_this_turn.saturating_add(1);
        if let Some(entry) = state
            .player
            .powered_hits_by_target_this_turn
            .iter_mut()
            .find(|(uid, _)| *uid == target)
        {
            entry.1 = entry.1.saturating_add(1);
        } else {
            state
                .player
                .powered_hits_by_target_this_turn
                .push((target, 1));
        }
        if state.player.vigor_latch_card.is_none()
            && state.player_power_amount(crate::PowerKind::Vigor) > 0
        {
            state.player.vigor_latch_card = crate::card_effects::resolving_card_uid(state);
        }
    }

    if let (CreatureRef::Enemy(dealer_uid), Some(pet_uid)) = (dealer, state.player.pet_uid) {
        if dealer_uid == pet_uid && props.is_powered() {
            let tally = &mut state.combat_log.osty_powered_hits_by_target_this_turn;
            if let Some(entry) = tally.iter_mut().find(|(uid, _)| *uid == target) {
                entry.1 = entry.1.saturating_add(1);
            } else {
                tally.push((target, 1));
            }
        }
    }

    let was_fully_blocked = target_fully_blocked_arm && modified_hp_loss == 0;
    let target_still_dead = state
        .creatures
        .iter()
        .find(|c| c.id == target.0)
        .is_some_and(|c| c.current_hp <= 0);
    // Resolve the dealer's powers first. Plow clears the Strength loss
    // from Monarch's Gaze on the stunning hit, even mid-attack.
    hooks::dispatch_after_damage_given_enemy_target(
        state,
        &ctx,
        modified_hp_loss,
        blocked.saturating_add(hp_loss),
        was_fully_blocked,
        just_died,
    );
    // Resolve lethal-hit effects before cleaning up powers for revival.
    // Reattach and Adaptable also clear the killing hit's Monarch's Gaze.
    if just_died {
        strip_powers_on_adaptable_death(state, target);
        remove_debuffs_from_dead_illusion(state, target);
    }
    if !(just_died && target_still_dead) {
        hooks::dispatch_after_damage_received_enemy_target(state, &ctx, hp_loss);
    }

    // Bead `sts2-rs-6jk` (j87-a): parallel relic_effects channel. The
    // `DamageGivenCtx` payload uses non-optional `CreatureUid` for both
    // slots, so we skip the dispatch entirely if either ref can't resolve
    // (e.g. an ally dealer at this pin — no ally→uid bridge yet). J01b: and
    // when the channel is dead (no owned handler).
    if relic_channel_live(state, PlannedChannel::AfterDamageGiven) {
        if let (Some(dealer_uid), Some(target_uid)) = (
            dealer.to_creature_uid(state),
            target_ref.to_creature_uid(state),
        ) {
            let dg_ctx = crate::relic_effects::DamageGivenCtx {
                dealer: dealer_uid,
                target: target_uid,
                damage: final_damage,
                props,
                was_block_broken,
            };
            let _ = crate::relic_effects::dispatch_after_damage_given(state, &dg_ctx);
        }
    }

    hooks::tally_hardened_shell_damage(state, target_ref, hp_loss);

    if relic_death_pending {
        let _ = crate::relic_effects::dispatch_after_death(state, &death_ctx);
    }
    if just_died && !state.combat_log.aoe_hit_in_progress {
        hooks::dispatch_card_after_death(state);
    }

    if let Some(kind) = death_power_fired {
        crate::enemy_death_effects::finish_kill(state, target, kind);
    }

    let overkill = if just_died {
        (modified_hp_loss - hp_loss).max(0)
    } else {
        0
    };
    DamageOutcome {
        hp_loss,
        blocked,
        overkill,
        total_damage: blocked.saturating_add(hp_loss),
        was_target_killed: just_died,
    }
}

/// Single-hit entry point: [`compute_modified_damage`] then
/// [`apply_damage_with_final`]. Behaviourally identical to the pre-`8gzvn`
/// monolithic `apply_damage_full`; the split exists only so multi-target
/// callers can stage all `ModifyDamage` calls ahead of the first kill.
/// Like [`apply_damage`] but returns a [`DamageOutcome`] exposing the
/// unclamped post-block damage (incl. overkill) alongside the clamped HP-loss.
pub fn apply_damage_full(
    state: &mut CombatState,
    dealer: CreatureRef,
    target: CreatureUid,
    raw_damage: i32,
    props: ValueProps,
    card: Option<CardId>,
) -> DamageOutcome {
    let final_damage =
        compute_modified_damage_flashing(state, dealer, target, raw_damage, props, card);
    apply_damage_with_final(state, dealer, target, final_damage, props)
}

#[must_use]
pub fn compute_modified_damage_frac(
    state: &CombatState,
    dealer: CreatureRef,
    target: CreatureUid,
    base_num: i64,
    base_den: i64,
    props: ValueProps,
    card: Option<CardId>,
) -> i32 {
    let ctx = DamageCtx {
        dealer,
        target: CreatureRef::Enemy(target),
        props,
    };
    // Relic-additive (MiniatureCannon &c.) reads the integer base; fold it into
    // the rational numerator over the same denominator before the pipeline.
    let int_base = i32::try_from(base_num.div_euclid(base_den)).unwrap_or(i32::MAX);
    let relic_additive = if relic_channel_live(state, PlannedChannel::ModifyDamageAdditive) {
        let relic_additive_md_ctx = crate::relic_effects::ModifyDamageCtx {
            dealer: dealer.to_creature_uid(state),
            target,
            base_damage: int_base,
            props,
            card,
            card_uid: originating_card_uid(state, card),
        };
        crate::relic_effects::dispatch_modify_damage_additive(state, &relic_additive_md_ctx)
    } else {
        0
    };
    hooks::modify_damage_frac_with_additive(state, base_num, base_den, relic_additive, &ctx)
}

/// Fractional-base twin of [`apply_damage_full`]: composes
/// [`compute_modified_damage_frac`] (rational base → single floor) with
/// [`apply_damage_with_final`] (block / HP / hooks on the resulting integer).
/// Bead `sts2-rs-thrash-decimal`.
pub fn apply_damage_full_frac(
    state: &mut CombatState,
    dealer: CreatureRef,
    target: CreatureUid,
    base_num: i64,
    base_den: i64,
    props: ValueProps,
    card: Option<CardId>,
) -> DamageOutcome {
    let final_damage =
        compute_modified_damage_frac(state, dealer, target, base_num, base_den, props, card);
    apply_damage_with_final(state, dealer, target, final_damage, props)
}

pub(crate) fn decrement_buffer_on_target(state: &mut CombatState, target: CreatureRef) {
    // Perf gate: this runs on every hit that reaches the modify-hp stage;
    // with no live Buffer power the candidate collect below is provably
    // empty, so skip the arena walk entirely.
    if !state
        .powers
        .present_kinds()
        .contains(crate::PowerKind::Buffer)
    {
        return;
    }
    // Collect candidate Buffer power ids first to avoid borrowing
    // `state.powers` across the `owner_of_listener` resolution.
    let candidates: smallvec::SmallVec<[std::num::NonZeroU32; 4]> = state
        .powers
        .iter()
        .filter(|p| p.kind == crate::PowerKind::Buffer && p.amount > 0)
        .map(|p| p.id)
        .collect();
    let Some(pid) = candidates.into_iter().find(|&pid| {
        hooks::owner_of_listener(state, hooks::ListenerRef::Power(crate::PowerUid(pid)))
            == Some(target)
    }) else {
        return;
    };
    let mut remove = false;
    if let Some(p) = state.powers.get_mut_by_id(pid) {
        p.amount -= 1;
        remove = p.amount == 0;
    }
    if remove {
        state.powers.retain(|p| p.id != pid);
        state.player.powers.retain(|u| u.0 != pid);
        for c in &mut state.creatures {
            c.powers.retain(|u| u.0 != pid);
        }
    }
}

pub(crate) fn flash_intangible_on_target(state: &mut CombatState, target: CreatureRef) {
    flash_hp_lost_cap_power_on_target(state, target, crate::PowerKind::Intangible);
}

pub(crate) fn flash_hardened_shell_on_target(state: &mut CombatState, target: CreatureRef) {
    flash_hp_lost_cap_power_on_target(state, target, crate::PowerKind::HardenedShell);
}

fn flash_hp_lost_cap_power_on_target(
    state: &mut CombatState,
    target: CreatureRef,
    kind: crate::PowerKind,
) {
    if !crate::event_log::armed(state) {
        return;
    }
    if !state.powers.present_kinds().contains(kind) {
        return;
    }
    // Collect candidates first — same reasoning as `decrement_buffer_on_target`.
    let candidates: smallvec::SmallVec<[std::num::NonZeroU32; 4]> = state
        .powers
        .iter()
        .filter(|p| p.kind == kind)
        .map(|p| p.id)
        .collect();
    let owns = candidates.into_iter().any(|pid| {
        hooks::owner_of_listener(state, hooks::ListenerRef::Power(crate::PowerUid(pid)))
            == Some(target)
    });
    if !owns {
        return;
    }
    match target {
        CreatureRef::Player => {
            crate::event_log::flash_player_power(state, kind);
        }
        CreatureRef::Enemy(uid) => {
            crate::event_log::flash_power(state, uid, kind);
        }
        CreatureRef::Ally(_) | CreatureRef::Nobody => {}
    }
}

/// Resolve a [`CreatureUid`] to its index in `state.creatures`. The arena is
/// 1-based (`uid.get() == 1` → index 0) so `Option<CreatureUid>` is
/// niche-packed and `id == 0` is a hard error. Phase 4 (bead sts2-rs-pg5)
/// will replace this with the real `CreatureStore::index_of` once the arena
/// supports stable handles independent of vec position.
///
/// **VTHIN-2 simplification:** at this pin the cultist is at index 0 so
/// the `id` and the index agree. Once enemies can be added/removed mid-
/// combat (P4-3), the arena will need a separate id→index map.
fn creature_index_for(state: &CombatState, target: CreatureUid) -> usize {
    crate::creature_pos(&state.creatures, target.0)
        .unwrap_or_else(|| panic!("apply_damage: creature uid {} not found", target.get()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Creature, IntentHistory, MonsterKind, Power, PowerKind, PowerUid};
    use smallvec::SmallVec;
    use std::num::NonZeroU32;

    fn cultist_uid() -> CreatureUid {
        CreatureUid::new(1).expect("non-zero")
    }

    fn vulnerable_scenario() -> CombatState {
        let mut state = CombatState::default();
        state.player.current_hp = 50;
        state.player.max_hp = 50;
        state.player.energy = 0;
        state.player.max_energy = 3;

        let power_uid = PowerUid::new(1).expect("non-zero");
        state.powers.push(Power {
            id: power_uid.0,
            kind: PowerKind::Vulnerable,
            amount: 2,
            counter: 0,
            applier: None,
            skip_next_tick: false,
        });

        let mut cultist_powers: SmallVec<[PowerUid; 8]> = SmallVec::new();
        cultist_powers.push(power_uid);
        state.creatures.push(Creature {
            id: NonZeroU32::new(1).expect("non-zero"),
            current_hp: 48,
            max_hp: 48,
            block: 0,
            powers: cultist_powers,
            species: Some(MonsterKind::Nibbit),
            // VTHIN-2 fixture intentionally has `ai is None` on the
            // cultist — see CASS b-motyob3q-wtg5g0 finding (3). Setting
            // intent=None here keeps the parity exporter from emitting
            // intent / intent_damage / intent_hits fields, preserving
            // the byte-equality assertion in the parity harness.
            intent: None,
            intent_history: IntentHistory::default(),
            monster_id: crate::MonsterId("Nibbit"),
            ai: None,
        });
        state.enemy_uids.push(cultist_uid());
        state
    }

    /// 6 raw damage → Vulnerable (×1.5) → 9 final damage → Cultist 48 - 9 = 39.
    /// This is the canonical VTHIN-2 numeric assertion: the rounding-audit
    /// invariant locked in by 58w (`floor(6 * 3/2) = 9`) survives end-to-end
    /// through the dispatcher walk over the cultist's powers segment of
    /// `iter_power_listeners`.
    #[test]
    fn vulnerable_amplifies_six_to_nine() {
        let mut state = vulnerable_scenario();
        let hp_loss = apply_damage(
            &mut state,
            CreatureRef::Player,
            cultist_uid(),
            6,
            ValueProps::MOVE,
            None,
        );
        assert_eq!(hp_loss, 9);
        assert_eq!(state.creatures[0].current_hp, 39);
        assert_eq!(state.creatures[0].block, 0);
    }

    /// Bead `sts2-rs-8gzvn`: the `compute_modified_damage` +
    /// `apply_damage_with_final` split must be behaviour-preserving — the
    /// two-call form an AoE caller uses has to land the SAME final damage as
    /// the monolithic `apply_damage_full`. Locks the VTHIN-2 numeric path
    /// (6 raw → Vulnerable ×1.5 → 9) through the split so a future refactor of
    /// either half can't silently drift the AoE pre-compute off the single-hit
    /// pipeline.
    #[test]
    fn compute_then_apply_matches_apply_damage_full() {
        // `compute_modified_damage` is read-only: it returns 9 without
        // touching the cultist's HP.
        let state_ro = vulnerable_scenario();
        let final_damage = compute_modified_damage(
            &state_ro,
            CreatureRef::Player,
            cultist_uid(),
            6,
            ValueProps::MOVE,
            None,
        );
        assert_eq!(final_damage, 9);
        assert_eq!(
            state_ro.creatures[0].current_hp, 48,
            "compute must not mutate"
        );

        // Applying the pre-computed 9 lands exactly the monolithic result.
        let mut split = vulnerable_scenario();
        let out = apply_damage_with_final(
            &mut split,
            CreatureRef::Player,
            cultist_uid(),
            final_damage,
            ValueProps::MOVE,
        );
        assert_eq!(out.hp_loss, 9);
        assert_eq!(split.creatures[0].current_hp, 39);
    }

    #[test]
    fn compute_modified_damage_frac_pins_fractional_base() {
        let state = vulnerable_scenario();

        // (1) `base_den == 1` is the integer twin, exactly.
        let int_twin = compute_modified_damage(
            &state,
            CreatureRef::Player,
            cultist_uid(),
            6,
            ValueProps::MOVE,
            None,
        );
        let frac_den1 = compute_modified_damage_frac(
            &state,
            CreatureRef::Player,
            cultist_uid(),
            6,
            1,
            ValueProps::MOVE,
            None,
        );
        assert_eq!(frac_den1, int_twin, "den=1 must match the integer twin");
        assert_eq!(frac_den1, 9);

        // (2) genuinely fractional base 13/2 = 6.5; Vulnerable ×1.5 folded in
        // rational space then floored ONCE → floor(9.75) = 9.
        let frac = compute_modified_damage_frac(
            &state,
            CreatureRef::Player,
            cultist_uid(),
            13,
            2,
            ValueProps::MOVE,
            None,
        );
        assert_eq!(frac, 9, "floor(6.5 * 3/2) = floor(9.75) = 9");

        // `compute_*` is read-only: no HP mutation.
        assert_eq!(state.creatures[0].current_hp, 48, "compute must not mutate");
    }

    /// Block absorbs damage before HP loss; residual hits HP.
    #[test]
    fn block_absorbs_then_hp_loses() {
        let mut state = vulnerable_scenario();
        state.creatures[0].block = 5;
        // 6 raw → 9 after Vulnerable → 5 absorbed by block → 4 hp loss.
        let hp_loss = apply_damage(
            &mut state,
            CreatureRef::Player,
            cultist_uid(),
            6,
            ValueProps::MOVE,
            None,
        );
        assert_eq!(hp_loss, 4);
        assert_eq!(state.creatures[0].block, 0);
        assert_eq!(state.creatures[0].current_hp, 44);
    }

    /// HP cannot go below zero.
    #[test]
    fn hp_clamps_at_zero() {
        let mut state = vulnerable_scenario();
        state.creatures[0].current_hp = 5;
        // 6 raw → 9 after Vulnerable → 5 hp loss (clamped, even though
        // unblocked damage was 9). `current_hp` ends at 0.
        let hp_loss = apply_damage(
            &mut state,
            CreatureRef::Player,
            cultist_uid(),
            6,
            ValueProps::MOVE,
            None,
        );
        assert_eq!(hp_loss, 5);
        assert_eq!(state.creatures[0].current_hp, 0);
    }

    #[test]
    fn overkill_is_zero_when_hitting_a_corpse() {
        let mut state = CombatState::default();
        state.creatures.push(Creature {
            id: NonZeroU32::new(1).expect("non-zero"),
            current_hp: 0, // already dead
            max_hp: 48,
            block: 0,
            powers: SmallVec::new(),
            species: Some(MonsterKind::Nibbit),
            intent: None,
            intent_history: IntentHistory::default(),
            monster_id: crate::MonsterId("Nibbit"),
            ai: None,
        });
        state.enemy_uids.push(cultist_uid());
        let out = apply_damage_full(
            &mut state,
            CreatureRef::Player,
            cultist_uid(),
            10,
            ValueProps::MOVE,
            None,
        );
        assert_eq!(
            out.overkill, 0,
            "no overkill on a 0-HP corpse (flag CurrentHp>0)"
        );
        assert_eq!(out.total_damage, 0, "no HP to lose → TotalDamage 0");
    }

    #[test]
    fn overkill_reported_on_living_lethal_hit() {
        let mut state = CombatState::default();
        state.creatures.push(Creature {
            id: NonZeroU32::new(1).expect("non-zero"),
            current_hp: 4,
            max_hp: 48,
            block: 0,
            powers: SmallVec::new(),
            species: Some(MonsterKind::Nibbit),
            intent: None,
            intent_history: IntentHistory::default(),
            monster_id: crate::MonsterId("Nibbit"),
            ai: None,
        });
        state.enemy_uids.push(cultist_uid());
        let out = apply_damage_full(
            &mut state,
            CreatureRef::Player,
            cultist_uid(),
            10,
            ValueProps::MOVE,
            None,
        );
        assert_eq!(out.total_damage, 4, "4 HP lost");
        assert_eq!(out.overkill, 6, "10 dealt − 4 HP = 6 overkill");
    }

    /// Bead `sts2-rs-8rn0c`: `ValueProps::UNBLOCKABLE` skips block
    /// absorption entirely (damage.rs:141-148) — block stays untouched
    /// and full damage routes to HP. Mirrors Python damage.py:135-137.
    #[test]
    fn unblockable_bypasses_block_entirely() {
        let mut state = CombatState::default();
        state.creatures.push(Creature {
            id: NonZeroU32::new(1).expect("non-zero"),
            current_hp: 48,
            max_hp: 48,
            block: 8,
            powers: SmallVec::new(),
            species: Some(MonsterKind::Nibbit),
            intent: None,
            intent_history: IntentHistory::default(),
            monster_id: crate::MonsterId("Nibbit"),
            ai: None,
        });
        state.enemy_uids.push(cultist_uid());

        let hp_loss = apply_damage(
            &mut state,
            CreatureRef::Player,
            cultist_uid(),
            10,
            ValueProps::MOVE.union(ValueProps::UNBLOCKABLE),
            None,
        );
        assert_eq!(hp_loss, 10, "full damage routes to HP under UNBLOCKABLE");
        assert_eq!(
            state.creatures[0].block, 8,
            "block untouched under UNBLOCKABLE"
        );
        assert_eq!(state.creatures[0].current_hp, 38);
    }

    /// Control for `unblockable_bypasses_block_entirely`: the same hit
    /// without the UNBLOCKABLE flag must absorb block first.
    #[test]
    fn non_unblockable_absorbs_block_first() {
        let mut state = CombatState::default();
        state.creatures.push(Creature {
            id: NonZeroU32::new(1).expect("non-zero"),
            current_hp: 48,
            max_hp: 48,
            block: 8,
            powers: SmallVec::new(),
            species: Some(MonsterKind::Nibbit),
            intent: None,
            intent_history: IntentHistory::default(),
            monster_id: crate::MonsterId("Nibbit"),
            ai: None,
        });
        state.enemy_uids.push(cultist_uid());

        let hp_loss = apply_damage(
            &mut state,
            CreatureRef::Player,
            cultist_uid(),
            10,
            ValueProps::MOVE,
            None,
        );
        assert_eq!(hp_loss, 2, "8 absorbed by block, 2 to HP");
        assert_eq!(state.creatures[0].block, 0);
        assert_eq!(state.creatures[0].current_hp, 46);
    }

    /// Bead `sts2-rs-gdyrs`: with no in-flight `ActiveAttack` frame,
    /// `apply_damage`'s `record_attack_hit` call (damage.rs:193) is a
    /// no-op — `state.active_attack` stays `None`.
    #[test]
    fn record_attack_hit_is_noop_without_active_frame() {
        let mut state = CombatState::default();
        state.creatures.push(Creature {
            id: NonZeroU32::new(1).expect("non-zero"),
            current_hp: 48,
            max_hp: 48,
            block: 0,
            powers: SmallVec::new(),
            species: Some(MonsterKind::Nibbit),
            intent: None,
            intent_history: IntentHistory::default(),
            monster_id: crate::MonsterId("Nibbit"),
            ai: None,
        });
        state.enemy_uids.push(cultist_uid());
        assert!(state.active_attack().is_none());

        let _ = apply_damage(
            &mut state,
            CreatureRef::Player,
            cultist_uid(),
            6,
            ValueProps::MOVE,
            None,
        );
        assert!(
            state.active_attack().is_none(),
            "no frame opened by apply_damage; recording is a no-op"
        );
    }

    /// Bead `sts2-rs-gdyrs`: when an `ActiveAttack` frame is in flight,
    /// `apply_damage` appends one `AttackResult` per hit with the
    /// correct `blocked` + `hp_loss` so `HandDrill`'s block-break
    /// listener can read `results.last()`. Cover both block-absorption
    /// and the post-hit block-break detection gate
    /// (`blocked > 0 && target.block == 0`).
    #[test]
    fn record_attack_hit_appends_blocked_and_hp_loss_to_frame() {
        let mut state = CombatState::default();
        state.creatures.push(Creature {
            id: NonZeroU32::new(1).expect("non-zero"),
            current_hp: 48,
            max_hp: 48,
            block: 8,
            powers: SmallVec::new(),
            species: Some(MonsterKind::Nibbit),
            intent: None,
            intent_history: IntentHistory::default(),
            monster_id: crate::MonsterId("Nibbit"),
            ai: None,
        });
        state.enemy_uids.push(cultist_uid());
        state.begin_attack(None, Some(cultist_uid()));

        let hp_loss = apply_damage(
            &mut state,
            CreatureRef::Player,
            cultist_uid(),
            10,
            ValueProps::MOVE,
            None,
        );
        assert_eq!(hp_loss, 2);

        let frame = state
            .active_attack()
            .expect("frame still in flight after one hit");
        assert_eq!(frame.results.len(), 1);
        let r = frame.results[0];
        assert_eq!(r.target, cultist_uid());
        assert_eq!(r.blocked, 8, "8 absorbed by block before HP");
        assert_eq!(r.hp_loss, 2);
        // HandDrill block-break gate: blocked > 0 AND post-hit block == 0.
        assert!(r.blocked > 0);
        assert_eq!(state.creatures[0].block, 0);
    }

    /// With no Vulnerable, raw damage passes through unchanged.
    #[test]
    fn no_vulnerable_no_amplification() {
        let mut state = CombatState::default();
        state.creatures.push(Creature {
            id: NonZeroU32::new(1).expect("non-zero"),
            current_hp: 48,
            max_hp: 48,
            block: 0,
            powers: SmallVec::new(),
            species: Some(MonsterKind::Nibbit),
            intent: None,
            intent_history: IntentHistory::default(),
            monster_id: crate::MonsterId("Nibbit"),
            ai: None,
        });
        state.enemy_uids.push(cultist_uid());

        let hp_loss = apply_damage(
            &mut state,
            CreatureRef::Player,
            cultist_uid(),
            6,
            ValueProps::MOVE,
            None,
        );
        assert_eq!(hp_loss, 6);
        assert_eq!(state.creatures[0].current_hp, 42);
    }

    /// **VTHIN-2 byte-equality preserved (P2-4 sts2-rs-nj8):** the
    /// canonical Cultist + Vulnerable + 6 damage scenario must produce
    /// identical numbers (cultist HP 48 → 39, `hp_loss=9`) AFTER inserting
    /// the `modify_hp_lost` step into `apply_damage`. Phase-2 has no
    /// active `modify_hp_lost` listeners, so the chain is identity and the
    /// observable end state is unchanged from VTHIN-2.
    ///
    /// This is the load-bearing parity assertion for nj8 — the
    /// `parity_harness::vthin2_vulnerable_damage_matches_python` test
    /// covers the same path but at the JSON-serialization level; this
    /// unit test isolates the `apply_damage` primitive itself.
    #[test]
    fn vthin2_byte_equality_preserved_after_modify_hp_lost_insertion() {
        let mut state = vulnerable_scenario();
        let hp_loss = apply_damage(
            &mut state,
            CreatureRef::Player,
            cultist_uid(),
            6,
            ValueProps::MOVE,
            None,
        );
        // Identical to VTHIN-2 invariants:
        assert_eq!(hp_loss, 9, "VTHIN-2 expected 9 hp loss");
        assert_eq!(
            state.creatures[0].current_hp, 39,
            "VTHIN-2 expected cultist HP 48 - 9 = 39"
        );
        assert_eq!(state.creatures[0].block, 0);
    }

    /// **Zero damage short-circuits the `modify_hp_lost` pipeline:**
    /// mirrors Python's `if combat is not None and remaining > 0` guard at
    /// `damage.py:140-141`. With a fully-blocked hit (block ≥ damage), the
    /// HP-loss chain is bypassed entirely (matching Python). Once Phase-7
    /// listeners exist, this short-circuit prevents listeners from firing
    /// on a no-op hit.
    #[test]
    fn modify_hp_lost_short_circuits_on_zero_unblocked() {
        let mut state = vulnerable_scenario();
        state.creatures[0].block = 100; // way more than 9 amplified damage
        let hp_loss = apply_damage(
            &mut state,
            CreatureRef::Player,
            cultist_uid(),
            6,
            ValueProps::MOVE,
            None,
        );
        assert_eq!(hp_loss, 0);
        assert_eq!(state.creatures[0].current_hp, 48);
        // Block consumed the 9 amplified damage; 91 block remaining.
        assert_eq!(state.creatures[0].block, 91);
    }

    /// **No-listener pipeline is identity:** without any active
    /// `modify_hp_lost` listeners, the chain returns its input unchanged
    /// (additive=0, mul=ONE, cap=MAX). We exercise this through
    /// `apply_damage` with raw damage that bypasses block — the unblocked
    /// amount equals the HP loss.
    #[test]
    fn modify_hp_lost_no_listener_passthrough() {
        let mut state = vulnerable_scenario();
        // Strip Vulnerable so the damage pipeline is identity too.
        state.creatures[0].powers.clear();
        let hp_loss = apply_damage(
            &mut state,
            CreatureRef::Player,
            cultist_uid(),
            7,
            ValueProps::MOVE,
            None,
        );
        assert_eq!(hp_loss, 7);
        assert_eq!(state.creatures[0].current_hp, 41);
    }

    // -----------------------------------------------------------------
    // P2-2c sts2-rs-v7d: DamageCtx context expansion via apply_damage.
    // -----------------------------------------------------------------

    /// **`apply_damage` round-trips `props` through `DamageCtx`**: with an
    /// unpowered (`ValueProps::NONE`) hit, Vulnerable's `is_powered` guard
    /// fails → no 3/2 multiplier → 6 raw damage stays at 6 (cultist
    /// 48 - 6 = 42), instead of the powered 9. Locks that the props
    /// argument actually flows through the listener arm.
    #[test]
    fn apply_damage_signature_round_trips_props_through_ctx() {
        let mut state = vulnerable_scenario();
        // Unpowered hit → Vulnerable does NOT fire → 6 raw stays 6.
        let hp_loss = apply_damage(
            &mut state,
            CreatureRef::Player,
            cultist_uid(),
            6,
            ValueProps::NONE,
            None,
        );
        assert_eq!(
            hp_loss, 6,
            "non-MOVE props should bypass Vulnerable: 6 raw stays 6"
        );
        assert_eq!(state.creatures[0].current_hp, 42);
    }

    /// **Wrong dealer bypasses Strength**: Strength on the player +
    /// `apply_damage` with an enemy as the dealer → Strength does NOT
    /// fire (would have added +amount). The dealer field actually flows
    /// through.
    #[test]
    fn apply_damage_routes_dealer_through_to_strength_guard() {
        let mut state = CombatState::default();
        let str_uid = PowerUid::new(1).expect("non-zero");
        state.powers.push(Power {
            id: str_uid.0,
            kind: PowerKind::Strength,
            amount: 3,
            counter: 0,
            applier: None,
            skip_next_tick: false,
        });
        state.player.powers.push(str_uid);
        // Cultist with no powers.
        state.creatures.push(Creature {
            id: NonZeroU32::new(1).expect("non-zero"),
            current_hp: 48,
            max_hp: 48,
            block: 0,
            powers: SmallVec::new(),
            species: Some(MonsterKind::Nibbit),
            intent: None,
            intent_history: IntentHistory::default(),
            monster_id: crate::MonsterId("Nibbit"),
            ai: None,
        });
        state.enemy_uids.push(cultist_uid());

        // Enemy attacks (dealer != player) → Strength does NOT add +3.
        let hp_loss = apply_damage(
            &mut state,
            CreatureRef::Enemy(CreatureUid::new(2).unwrap()),
            cultist_uid(),
            6,
            ValueProps::MOVE,
            None,
        );
        assert_eq!(
            hp_loss, 6,
            "Strength on player should NOT buff enemy attacks (dealer guard)"
        );
        assert_eq!(state.creatures[0].current_hp, 42);
    }

    // -----------------------------------------------------------------
    // P2-2b sts2-rs-3to: deferred-effect queue end-to-end behaviors.
    //
    // These tests exercise the full `apply_damage` → `dispatch_*` →
    // `apply_effects` chain to confirm Thorns / FlameBarrier / Poison /
    // Artifact produce the right state mutations after the listener walk
    // completes. Each test mirrors a Python fixture path documented in the
    // per-power Python source citations in `hooks.rs` listener arms.
    // -----------------------------------------------------------------

    #[test]
    fn thorns_deals_reflective_hp_loss_to_attacker() {
        use crate::PowerUid;
        let mut state = CombatState::default();
        state.player.current_hp = 50;
        state.player.max_hp = 50;
        let thorns_uid = PowerUid::new(1).expect("non-zero");
        state.powers.push(Power {
            id: thorns_uid.0,
            kind: PowerKind::Thorns,
            amount: 3,
            counter: 0,
            applier: None,
            skip_next_tick: false,
        });
        let mut cultist_powers: SmallVec<[PowerUid; 8]> = SmallVec::new();
        cultist_powers.push(thorns_uid);
        state.creatures.push(Creature {
            id: NonZeroU32::new(1).expect("non-zero"),
            current_hp: 48,
            max_hp: 48,
            block: 0,
            powers: cultist_powers,
            species: Some(MonsterKind::Nibbit),
            intent: None,
            intent_history: IntentHistory::default(),
            monster_id: crate::MonsterId("Nibbit"),
            ai: None,
        });
        state.enemy_uids.push(cultist_uid());

        // Powered attack from player: 5 damage on cultist; Thorns reflects 3
        // back to player.
        let hp_loss = apply_damage(
            &mut state,
            CreatureRef::Player,
            cultist_uid(),
            5,
            ValueProps::MOVE,
            None,
        );
        assert_eq!(hp_loss, 5, "cultist takes 5 (no Vulnerable)");
        assert_eq!(state.creatures[0].current_hp, 48 - 5);
        assert_eq!(
            state.player.current_hp,
            50 - 3,
            "player takes 3 HP-loss from Thorns reflection"
        );
    }

    #[test]
    fn thorns_on_osty_spends_player_block_and_reflects_only_hp_lost() {
        for (block, remaining_block, osty_hp) in [(8, 3, 2), (5, 0, 2), (4, 0, 1), (0, 0, 0)] {
            let mut state = CombatState::default();
            state.player.current_hp = 50;
            state.player.max_hp = 50;
            state.player.block = block;
            let player = state.init_player_creature();
            let osty = state.summon_osty(2).expect("Osty");
            let enemy = state.spawn_enemy(MonsterKind::Nibbit);
            crate::card_effects::apply_power_to_creature(&mut state, enemy, PowerKind::Thorns, 5);

            crate::card_effects::apply_power_to_creature(
                &mut state,
                player,
                PowerKind::NecroMastery,
                1,
            );
            let before = state.creatures[creature_index_for(&state, enemy)].current_hp;

            crate::card_effects::deal_damage_from_osty_to_enemy(&mut state, enemy, 8);

            assert_eq!(
                state.creatures[creature_index_for(&state, enemy)].current_hp,
                before - 8 - (2 - osty_hp)
            );
            assert_eq!(state.player.block, remaining_block);
            assert_eq!(
                state.creatures[creature_index_for(&state, player)].block,
                remaining_block
            );
            assert_eq!(
                state.creatures[creature_index_for(&state, osty)].current_hp,
                osty_hp
            );
            assert_eq!(state.player.current_hp, 50);
        }
    }

    /// **Thorns recursion termination**: even when the attacker also has
    /// Thorns, the reflective-damage chain terminates at depth 1 because
    /// the reflected hit carries `UNPOWERED` — Thorns' listener guards on
    /// `props.is_powered()` short-circuits before emitting another reflection.
    /// Mirrors Python's recursion semantics in `damage.py:106` +
    /// `damage_reactions.py:58`.
    #[test]
    fn thorns_does_not_recursively_trigger_attacker_thorns() {
        use crate::PowerUid;
        let mut state = CombatState::default();
        state.player.current_hp = 50;
        state.player.max_hp = 50;
        let player_thorns_uid = PowerUid::new(2).expect("non-zero");
        state.powers.push(Power {
            id: player_thorns_uid.0,
            kind: PowerKind::Thorns,
            amount: 7,
            counter: 0,
            applier: None,
            skip_next_tick: false,
        });
        state.player.powers.push(player_thorns_uid);

        let cultist_thorns_uid = PowerUid::new(1).expect("non-zero");
        state.powers.push(Power {
            id: cultist_thorns_uid.0,
            kind: PowerKind::Thorns,
            amount: 3,
            counter: 0,
            applier: None,
            skip_next_tick: false,
        });
        let mut cultist_powers: SmallVec<[PowerUid; 8]> = SmallVec::new();
        cultist_powers.push(cultist_thorns_uid);
        state.creatures.push(Creature {
            id: NonZeroU32::new(1).expect("non-zero"),
            current_hp: 48,
            max_hp: 48,
            block: 0,
            powers: cultist_powers,
            species: Some(MonsterKind::Nibbit),
            intent: None,
            intent_history: IntentHistory::default(),
            monster_id: crate::MonsterId("Nibbit"),
            ai: None,
        });
        state.enemy_uids.push(cultist_uid());

        apply_damage(
            &mut state,
            CreatureRef::Player,
            cultist_uid(),
            5,
            ValueProps::MOVE,
            None,
        );
        assert_eq!(state.creatures[0].current_hp, 48 - 5, "cultist took 5");
        assert_eq!(
            state.player.current_hp,
            50 - 3,
            "player took 3 from cultist's Thorns; player's Thorns(7) did NOT re-reflect"
        );
    }

    #[test]
    fn flame_barrier_reflects_damage_when_attacked() {
        use crate::PowerUid;
        let mut state = CombatState::default();
        state.player.current_hp = 50;
        state.player.max_hp = 50;
        let fb_uid = PowerUid::new(1).expect("non-zero");
        state.powers.push(Power {
            id: fb_uid.0,
            kind: PowerKind::FlameBarrier,
            amount: 5,
            counter: 0,
            applier: None,
            skip_next_tick: false,
        });
        let mut cultist_powers: SmallVec<[PowerUid; 8]> = SmallVec::new();
        cultist_powers.push(fb_uid);
        state.creatures.push(Creature {
            id: NonZeroU32::new(1).expect("non-zero"),
            current_hp: 48,
            max_hp: 48,
            block: 0,
            powers: cultist_powers,
            species: Some(MonsterKind::Nibbit),
            intent: None,
            intent_history: IntentHistory::default(),
            monster_id: crate::MonsterId("Nibbit"),
            ai: None,
        });
        state.enemy_uids.push(cultist_uid());

        let hp_loss = apply_damage(
            &mut state,
            CreatureRef::Player,
            cultist_uid(),
            4,
            ValueProps::MOVE,
            None,
        );
        assert_eq!(hp_loss, 4, "cultist takes 4 (no Vulnerable)");
        assert_eq!(state.creatures[0].current_hp, 48 - 4);
        assert_eq!(
            state.player.current_hp,
            50 - 5,
            "player takes 5 HP-loss from FlameBarrier reflection"
        );
    }

    #[test]
    fn poison_ticks_player_at_turn_start_and_decrements_amount() {
        use crate::hooks::{self, TurnSideCtx};
        use crate::{PowerUid, Side};
        let mut state = CombatState::default();
        state.player.current_hp = 50;
        state.player.max_hp = 50;
        let poison_uid = PowerUid::new(1).expect("non-zero");
        state.powers.push(Power {
            id: poison_uid.0,
            kind: PowerKind::Poison,
            amount: 4,
            counter: 0,
            applier: None,
            skip_next_tick: false,
        });
        state.player.powers.push(poison_uid);

        hooks::dispatch_after_side_turn_start(&mut state, &TurnSideCtx { side: Side::Player });

        assert_eq!(
            state.player.current_hp,
            50 - 4,
            "player should take 4 HP-loss from Poison tick (UNBLOCKABLE | UNPOWERED)"
        );
        // Amount tick-down: 4 -> 3.
        let amount = state
            .powers
            .iter()
            .find(|p| p.id == poison_uid.0)
            .unwrap()
            .amount;
        assert_eq!(amount, 3, "Poison amount should decrement from 4 to 3");
    }

    /// **Poison on enemy ticks on enemy turn start, NOT player turn start.**
    /// Mirrors Python's `if side != owner.side: return` guard.
    #[test]
    fn poison_on_enemy_does_not_tick_on_player_turn_start() {
        use crate::hooks::{self, TurnSideCtx};
        use crate::{PowerUid, Side};
        let mut state = CombatState::default();
        let poison_uid = PowerUid::new(1).expect("non-zero");
        state.powers.push(Power {
            id: poison_uid.0,
            kind: PowerKind::Poison,
            amount: 4,
            counter: 0,
            applier: None,
            skip_next_tick: false,
        });
        let mut cultist_powers: SmallVec<[PowerUid; 8]> = SmallVec::new();
        cultist_powers.push(poison_uid);
        state.creatures.push(Creature {
            id: NonZeroU32::new(1).expect("non-zero"),
            current_hp: 48,
            max_hp: 48,
            block: 0,
            powers: cultist_powers,
            species: Some(MonsterKind::Nibbit),
            intent: None,
            intent_history: IntentHistory::default(),
            monster_id: crate::MonsterId("Nibbit"),
            ai: None,
        });
        state.enemy_uids.push(cultist_uid());

        // Player turn start: Poison on enemy should NOT fire.
        hooks::dispatch_after_side_turn_start(&mut state, &TurnSideCtx { side: Side::Player });
        assert_eq!(
            state.creatures[0].current_hp, 48,
            "cultist HP unchanged on player turn start"
        );
        let amount = state
            .powers
            .iter()
            .find(|p| p.id == poison_uid.0)
            .unwrap()
            .amount;
        assert_eq!(
            amount, 4,
            "Poison amount unchanged on wrong-side turn start"
        );

        // Enemy turn start: NOW Poison fires.
        hooks::dispatch_after_side_turn_start(&mut state, &TurnSideCtx { side: Side::Enemy });
        assert_eq!(
            state.creatures[0].current_hp,
            48 - 4,
            "cultist took 4 Poison"
        );
        let amount = state
            .powers
            .iter()
            .find(|p| p.id == poison_uid.0)
            .unwrap()
            .amount;
        assert_eq!(amount, 3, "Poison amount decremented after firing");
    }

    /// **Effect queue order: Thorns reflects before `FlameBarrier`.** With
    /// multiple reflective-damage listeners on the same target, the player
    /// takes the sum of both reflections. Order: `before_damage_received`
    /// fires Thorns, `after_damage_received` fires `FlameBarrier` — both
    /// reflections land deterministically.
    #[test]
    fn effect_queue_order_thorns_before_flame_barrier() {
        use crate::PowerUid;
        let mut state = CombatState::default();
        state.player.current_hp = 50;
        state.player.max_hp = 50;
        let thorns_uid = PowerUid::new(1).expect("non-zero");
        let fb_uid = PowerUid::new(2).expect("non-zero");
        state.powers.push(Power {
            id: thorns_uid.0,
            kind: PowerKind::Thorns,
            amount: 2,
            counter: 0,
            applier: None,
            skip_next_tick: false,
        });
        state.powers.push(Power {
            id: fb_uid.0,
            kind: PowerKind::FlameBarrier,
            amount: 3,
            counter: 0,
            applier: None,
            skip_next_tick: false,
        });
        let mut cultist_powers: SmallVec<[PowerUid; 8]> = SmallVec::new();
        cultist_powers.push(thorns_uid);
        cultist_powers.push(fb_uid);
        state.creatures.push(Creature {
            id: NonZeroU32::new(1).expect("non-zero"),
            current_hp: 48,
            max_hp: 48,
            block: 0,
            powers: cultist_powers,
            species: Some(MonsterKind::Nibbit),
            intent: None,
            intent_history: IntentHistory::default(),
            monster_id: crate::MonsterId("Nibbit"),
            ai: None,
        });
        state.enemy_uids.push(cultist_uid());

        apply_damage(
            &mut state,
            CreatureRef::Player,
            cultist_uid(),
            5,
            ValueProps::MOVE,
            None,
        );
        // Thorns reflects 2 BEFORE the HP write; FlameBarrier reflects 3
        // AFTER. Total reflective damage on player: 2 + 3 = 5.
        assert_eq!(
            state.player.current_hp,
            50 - 2 - 3,
            "player should take 2 (Thorns) + 3 (FlameBarrier) reflective"
        );
        // Cultist still takes the original 5 damage.
        assert_eq!(state.creatures[0].current_hp, 48 - 5);
    }

    /// **VTHIN-2 byte-equality preserved**: the canonical Cultist +
    /// Vulnerable + 6 damage scenario produces identical numbers
    /// (cultist HP 48 → 39, `hp_loss=9`) AFTER the deferred-effect-queue
    /// refactor. Phase-2's canonical fixture has no reflective-damage
    /// listeners, so the effect queue is always empty and the numeric
    /// path is unchanged from VTHIN-2 / nj8.
    #[test]
    fn vthin2_byte_equality_preserved_after_3to_refactor() {
        let mut state = vulnerable_scenario();
        let hp_loss = apply_damage(
            &mut state,
            CreatureRef::Player,
            cultist_uid(),
            6,
            ValueProps::MOVE,
            None,
        );
        assert_eq!(hp_loss, 9, "VTHIN-2 expected 9 hp loss");
        assert_eq!(
            state.creatures[0].current_hp, 39,
            "VTHIN-2 expected cultist HP 48 - 9 = 39"
        );
        assert_eq!(state.creatures[0].block, 0);
    }

    fn slippery_scenario(stacks: i32) -> (CombatState, CreatureUid) {
        let mut state = CombatState::default();
        state.player.current_hp = 80;
        state.player.max_hp = 80;
        state.player.energy = 0;
        state.player.max_energy = 3;

        let power_uid = PowerUid::new(1).expect("non-zero");
        state.powers.push(Power {
            id: power_uid.0,
            kind: PowerKind::Slippery,
            amount: stacks,
            counter: 0,
            applier: None,
            skip_next_tick: false,
        });

        let mut vantom_powers: SmallVec<[PowerUid; 8]> = SmallVec::new();
        vantom_powers.push(power_uid);
        state.creatures.push(Creature {
            id: NonZeroU32::new(1).expect("non-zero"),
            current_hp: 173,
            max_hp: 173,
            block: 0,
            powers: vantom_powers,
            species: Some(MonsterKind::Vantom),
            intent: None,
            intent_history: IntentHistory::default(),
            monster_id: crate::MonsterId("Vantom"),
            ai: None,
        });
        let uid = CreatureUid::new(1).expect("non-zero");
        state.enemy_uids.push(uid);
        (state, uid)
    }

    /// **`SurroundedPower` back-attack multiplier** (`sts2-rs-ybtmu`): the
    /// surrounded player takes 1.5× damage from the arm on its *back* (the
    /// side opposite its facing), 1× from the arm it faces. Flipping the
    /// facing swaps which arm gets the bonus.
    #[test]
    fn surrounded_amplifies_back_attack_by_one_and_a_half() {
        use crate::PowerUid;
        let mut state = CombatState::default();
        state.player.current_hp = 200;
        state.player.max_hp = 200;
        let player_uid = state.init_player_creature();

        // Player carries Surrounded facing Right (counter == 0).
        let surrounded = PowerUid::new(1).expect("nz");
        state.powers.push(Power {
            id: surrounded.0,
            kind: PowerKind::Surrounded,
            amount: 1,
            counter: 0, // SURROUNDED_FACING_RIGHT
            applier: None,
            skip_next_tick: false,
        });
        state.player.powers.push(surrounded);
        if let Some(c) = state.creatures.iter_mut().find(|c| c.id == player_uid.0) {
            c.powers.push(surrounded);
            c.block = 0;
        }

        // Crusher (BackAttackLeft) and Rocket (BackAttackRight).
        let bal = PowerUid::new(2).expect("nz");
        let bar = PowerUid::new(3).expect("nz");
        state.powers.push(Power {
            id: bal.0,
            kind: PowerKind::BackAttackLeft,
            amount: 1,
            counter: 0,
            applier: None,
            skip_next_tick: false,
        });
        state.powers.push(Power {
            id: bar.0,
            kind: PowerKind::BackAttackRight,
            amount: 1,
            counter: 0,
            applier: None,
            skip_next_tick: false,
        });
        let mut crusher_p: SmallVec<[PowerUid; 8]> = SmallVec::new();
        crusher_p.push(bal);
        state.creatures.push(Creature {
            id: NonZeroU32::new(10).expect("nz"),
            current_hp: 200,
            max_hp: 200,
            block: 0,
            powers: crusher_p,
            species: Some(MonsterKind::Crusher),
            intent: None,
            intent_history: IntentHistory::default(),
            monster_id: crate::MonsterId("Crusher"),
            ai: None,
        });
        state.enemy_uids.push(CreatureUid::new(10).expect("nz"));
        let mut rocket_p: SmallVec<[PowerUid; 8]> = SmallVec::new();
        rocket_p.push(bar);
        state.creatures.push(Creature {
            id: NonZeroU32::new(11).expect("nz"),
            current_hp: 200,
            max_hp: 200,
            block: 0,
            powers: rocket_p,
            species: Some(MonsterKind::Rocket),
            intent: None,
            intent_history: IntentHistory::default(),
            monster_id: crate::MonsterId("Rocket"),
            ai: None,
        });
        state.enemy_uids.push(CreatureUid::new(11).expect("nz"));

        let crusher = CreatureRef::Enemy(CreatureUid::new(10).expect("nz"));
        let rocket = CreatureRef::Enemy(CreatureUid::new(11).expect("nz"));
        let hit_player = |state: &mut CombatState, dealer: CreatureRef| -> i32 {
            state.player.current_hp = 200;
            state.player.block = 0;
            if let Some(c) = state.creatures.iter_mut().find(|c| c.id == player_uid.0) {
                c.current_hp = 200;
                c.block = 0;
            }
            let before = state.player.current_hp;
            let _ = crate::combat_loop::apply_damage_to_player(
                state,
                dealer,
                10,
                ValueProps::MOVE,
                None,
            );
            before - state.player.current_hp
        };

        // Facing Right: the LEFT arm (Crusher) is at the player's back → 1.5×.
        assert_eq!(
            hit_player(&mut state, crusher),
            15,
            "facing Right: Crusher back-attacks for 1.5×"
        );
        // The faced arm (Rocket) deals normal damage.
        assert_eq!(
            hit_player(&mut state, rocket),
            10,
            "facing Right: faced Rocket deals 1×"
        );

        // Flip facing to Left: now Rocket is at the player's back.
        if let Some(p) = state.powers.get_mut_by_id(surrounded.0) {
            p.counter = 1; // SURROUNDED_FACING_LEFT
        }
        assert_eq!(
            hit_player(&mut state, rocket),
            15,
            "facing Left: Rocket back-attacks for 1.5×"
        );
        assert_eq!(
            hit_player(&mut state, crusher),
            10,
            "facing Left: faced Crusher deals 1×"
        );
    }

    #[test]
    fn slippery_caps_single_hit_at_one_damage() {
        let (mut state, vantom_uid) = slippery_scenario(9);
        let hp_loss = apply_damage(
            &mut state,
            CreatureRef::Player,
            vantom_uid,
            11, // Breakthrough+Inflame at floor 17
            ValueProps::MOVE,
            None,
        );
        assert_eq!(hp_loss, 1, "Slippery caps damage at 1");
        assert_eq!(state.creatures[0].current_hp, 172, "173 - 1 = 172");
        assert_eq!(
            state.powers[0].amount, 8,
            "1 stack consumed by the landed hit (9 → 8)"
        );
    }

    #[test]
    fn reaper_form_doom_reads_slippery_capped_total_not_precap_damage() {
        let (mut state, vantom_uid) = slippery_scenario(9);
        let reaper_uid = PowerUid::new(2).expect("non-zero");
        state.powers.push(Power {
            id: reaper_uid.0,
            kind: PowerKind::ReaperForm,
            amount: 1,
            counter: 0,
            applier: None,
            skip_next_tick: false,
        });
        state.player.powers.push(reaper_uid);

        let hp_loss = apply_damage(
            &mut state,
            CreatureRef::Player,
            vantom_uid,
            5, // pre-cap powered damage
            ValueProps::MOVE,
            None,
        );
        assert_eq!(hp_loss, 1, "Slippery caps the realized HP loss at 1");

        // The Vantom must carry exactly one Doom stack of amount 1 (= capped
        // TotalDamage 0 blocked + 1 hp_loss), not the pre-cap 5.
        let doom_amount: i32 = state.creatures[0]
            .powers
            .iter()
            .filter_map(|u| {
                state
                    .powers
                    .iter()
                    .find(|p| p.id == u.0 && p.kind == PowerKind::Doom)
            })
            .map(|p| p.amount)
            .sum();
        assert_eq!(
            doom_amount, 1,
            "ReaperForm Doom = capped TotalDamage (1), not pre-cap final_damage (5)"
        );
    }

    #[test]
    fn slippery_consumes_one_stack_per_hit_across_multiple_attacks() {
        let (mut state, vantom_uid) = slippery_scenario(3);
        for _ in 0..3 {
            let hp_loss = apply_damage(
                &mut state,
                CreatureRef::Player,
                vantom_uid,
                100,
                ValueProps::MOVE,
                None,
            );
            assert_eq!(hp_loss, 1, "each hit capped at 1 while Slippery > 0");
        }
        assert!(
            !state.powers.iter().any(|p| p.kind == PowerKind::Slippery),
            "all 3 stacks consumed → Slippery removed at 0"
        );
        // 4th hit lands at full damage now
        let hp_loss = apply_damage(
            &mut state,
            CreatureRef::Player,
            vantom_uid,
            10,
            ValueProps::MOVE,
            None,
        );
        assert_eq!(
            hp_loss, 10,
            "Slippery at 0 no longer caps — full damage lands"
        );
    }

    #[test]
    fn slippery_v0107_caps_hp_loss_after_block_not_pre_block_damage() {
        let (mut state, vantom_uid) = slippery_scenario(9);
        state.creatures[0].block = 5;
        let hp_loss = apply_damage(
            &mut state,
            CreatureRef::Player,
            vantom_uid,
            11,
            ValueProps::MOVE,
            None,
        );
        assert_eq!(hp_loss, 1, "6 unblocked → HP loss capped at 1");
        assert_eq!(
            state.creatures[0].block, 0,
            "full 11 hits Block first (5 → 0), NOT capped to 1 pre-block"
        );
        assert_eq!(state.creatures[0].current_hp, 172, "173 - 1 = 172");
        assert_eq!(
            state.powers[0].amount, 8,
            "stack consumed: UnblockedDamage(6) >= 1"
        );
    }

    /// **v0.107.1 Slippery + fully-blocked hit.** When Block fully absorbs the
    /// hit (`UnblockedDamage == 0`) the stack is NOT consumed — v0.107.1
    /// changed the consume guard from `TotalDamage != 0` to `UnblockedDamage
    /// >= 1`. (v0.103.2 capped damage to 1, so a blocked hit still showed
    /// `TotalDamage == 1` and consumed a stack.)
    #[test]
    fn slippery_v0107_fully_blocked_hit_does_not_consume_stack() {
        let (mut state, vantom_uid) = slippery_scenario(9);
        state.creatures[0].block = 20;
        let hp_loss = apply_damage(
            &mut state,
            CreatureRef::Player,
            vantom_uid,
            11,
            ValueProps::MOVE,
            None,
        );
        assert_eq!(hp_loss, 0, "fully blocked → 0 HP loss");
        assert_eq!(
            state.creatures[0].block, 9,
            "20 - 11 = 9 (full hit on Block)"
        );
        assert_eq!(state.creatures[0].current_hp, 173, "no HP lost");
        assert_eq!(
            state.powers[0].amount, 9,
            "no stack consumed when UnblockedDamage == 0"
        );
    }

    #[test]
    fn multi_hit_attack_amplifies_and_reflects_per_hit() {
        use crate::PowerUid;
        let mut state = CombatState::default();
        state.player.current_hp = 50;
        state.player.max_hp = 50;

        let vuln_uid = PowerUid::new(1).expect("non-zero");
        state.powers.push(Power {
            id: vuln_uid.0,
            kind: PowerKind::Vulnerable,
            amount: 2,
            counter: 0,
            applier: None,
            skip_next_tick: false,
        });
        let thorns_uid = PowerUid::new(2).expect("non-zero");
        state.powers.push(Power {
            id: thorns_uid.0,
            kind: PowerKind::Thorns,
            amount: 3,
            counter: 0,
            applier: None,
            skip_next_tick: false,
        });

        let mut cultist_powers: SmallVec<[PowerUid; 8]> = SmallVec::new();
        cultist_powers.push(vuln_uid);
        cultist_powers.push(thorns_uid);
        state.creatures.push(Creature {
            id: NonZeroU32::new(1).expect("non-zero"),
            current_hp: 48,
            max_hp: 48,
            block: 0,
            powers: cultist_powers,
            species: Some(MonsterKind::Nibbit),
            intent: None,
            intent_history: IntentHistory::default(),
            monster_id: crate::MonsterId("Nibbit"),
            ai: None,
        });
        state.enemy_uids.push(cultist_uid());

        // 3-hit attack, 6 raw per hit.
        for hit in 1..=3 {
            let hp_loss = apply_damage(
                &mut state,
                CreatureRef::Player,
                cultist_uid(),
                6,
                ValueProps::MOVE,
                None,
            );
            assert_eq!(
                hp_loss, 9,
                "hit {hit}: 6 raw × 1.5 Vulnerable = 9 every hit"
            );
            assert_eq!(
                state.player.current_hp,
                50 - 3 * hit,
                "hit {hit}: Thorns(3) reflects once per hit"
            );
        }
        assert_eq!(
            state.creatures[0].current_hp,
            48 - 27,
            "3 hits × 9 = 27 total to the Vulnerable target"
        );
        // Neither power decayed across the multi-hit loop.
        let amount_of = |k: PowerKind| state.powers.iter().find(|p| p.kind == k).map(|p| p.amount);
        assert_eq!(
            amount_of(PowerKind::Vulnerable),
            Some(2),
            "Vulnerable is a turn-duration — it does not decay per hit"
        );
        assert_eq!(
            amount_of(PowerKind::Thorns),
            Some(3),
            "Thorns is a persistent counter — it does not decay per hit"
        );
    }

    #[test]
    fn slippery_caps_post_vulnerable_then_full_amplified_hit_lands() {
        use crate::PowerUid;
        let mut state = CombatState::default();
        state.player.current_hp = 80;
        state.player.max_hp = 80;

        let slip_uid = PowerUid::new(1).expect("non-zero");
        state.powers.push(Power {
            id: slip_uid.0,
            kind: PowerKind::Slippery,
            amount: 2,
            counter: 0,
            applier: None,
            skip_next_tick: false,
        });
        let vuln_uid = PowerUid::new(2).expect("non-zero");
        state.powers.push(Power {
            id: vuln_uid.0,
            kind: PowerKind::Vulnerable,
            amount: 2,
            counter: 0,
            applier: None,
            skip_next_tick: false,
        });

        let mut vantom_powers: SmallVec<[PowerUid; 8]> = SmallVec::new();
        vantom_powers.push(slip_uid);
        vantom_powers.push(vuln_uid);
        state.creatures.push(Creature {
            id: NonZeroU32::new(1).expect("non-zero"),
            current_hp: 173,
            max_hp: 173,
            block: 0,
            powers: vantom_powers,
            species: Some(MonsterKind::Vantom),
            intent: None,
            intent_history: IntentHistory::default(),
            monster_id: crate::MonsterId("Vantom"),
            ai: None,
        });
        state.enemy_uids.push(cultist_uid());

        let slippery_amount = |s: &CombatState| {
            s.powers
                .iter()
                .find(|p| p.kind == PowerKind::Slippery)
                .map(|p| p.amount)
        };

        // Hits 1 & 2: 6 raw → 9 (Vulnerable) → clamped to 1 by Slippery; one
        // stack consumed each landed hit.
        for hit in 1..=2 {
            let hp_loss = apply_damage(
                &mut state,
                CreatureRef::Player,
                cultist_uid(),
                6,
                ValueProps::MOVE,
                None,
            );
            assert_eq!(
                hp_loss, 1,
                "hit {hit}: Slippery clamps the amplified 9 down to 1"
            );
            let expected = (2 - hit != 0).then_some(2 - hit);
            assert_eq!(
                slippery_amount(&state),
                expected,
                "hit {hit}: one Slippery stack consumed per landed hit"
            );
        }
        assert_eq!(
            slippery_amount(&state),
            None,
            "both Slippery stacks consumed → Slippery removed at 0"
        );

        // Hit 3: Slippery exhausted → no cap → Vulnerable still amplifies 6→9.
        let hp_loss = apply_damage(
            &mut state,
            CreatureRef::Player,
            cultist_uid(),
            6,
            ValueProps::MOVE,
            None,
        );
        assert_eq!(
            hp_loss, 9,
            "Slippery at 0 no longer caps; Vulnerable(2) still amplifies 6→9"
        );
        assert_eq!(
            state.creatures[0].current_hp,
            173 - 1 - 1 - 9,
            "1 + 1 + 9 = 11 total across the 3-hit attack"
        );
        assert_eq!(
            state
                .powers
                .iter()
                .find(|p| p.kind == PowerKind::Vulnerable)
                .map(|p| p.amount),
            Some(2),
            "Vulnerable persists across all hits — only Slippery decays per hit"
        );
    }

    #[test]
    fn tracking_doubles_powered_attack_into_weak_target() {
        use crate::PowerUid;

        fn scenario(target_has_weak: bool) -> (CombatState, CreatureUid) {
            let mut state = CombatState::default();
            state.player.current_hp = 50;
            state.player.max_hp = 50;

            let tracking_uid = PowerUid::new(1).expect("non-zero");
            state.powers.push(Power {
                id: tracking_uid.0,
                kind: PowerKind::Tracking,
                amount: 2,
                counter: 0,
                applier: None,
                skip_next_tick: false,
            });
            state.player.powers.push(tracking_uid);

            let mut enemy_powers: SmallVec<[PowerUid; 8]> = SmallVec::new();
            if target_has_weak {
                let weak_uid = PowerUid::new(2).expect("non-zero");
                state.powers.push(Power {
                    id: weak_uid.0,
                    kind: PowerKind::Weak,
                    amount: 1,
                    counter: 0,
                    applier: None,
                    skip_next_tick: false,
                });
                enemy_powers.push(weak_uid);
            }
            state.creatures.push(Creature {
                id: NonZeroU32::new(1).expect("non-zero"),
                current_hp: 48,
                max_hp: 48,
                block: 0,
                powers: enemy_powers,
                species: Some(MonsterKind::Nibbit),
                intent: None,
                intent_history: IntentHistory::default(),
                monster_id: crate::MonsterId("Nibbit"),
                ai: None,
            });
            state.enemy_uids.push(cultist_uid());
            (state, cultist_uid())
        }

        let (mut state, uid) = scenario(true);
        let hp_loss = apply_damage(
            &mut state,
            CreatureRef::Player,
            uid,
            6,
            ValueProps::MOVE,
            None,
        );
        assert_eq!(
            hp_loss, 12,
            "Tracking(2) doubles a powered attack into a Weak target"
        );

        // Same attack, target NOT Weak → Tracking is identity.
        let (mut state, uid) = scenario(false);
        let hp_loss = apply_damage(
            &mut state,
            CreatureRef::Player,
            uid,
            6,
            ValueProps::MOVE,
            None,
        );
        assert_eq!(
            hp_loss, 6,
            "Tracking does not fire when the target lacks Weak"
        );

        // Unpowered hit into a Weak target → Tracking is identity.
        let (mut state, uid) = scenario(true);
        let hp_loss = apply_damage(
            &mut state,
            CreatureRef::Player,
            uid,
            6,
            ValueProps::UNPOWERED,
            None,
        );
        assert_eq!(hp_loss, 6, "Tracking does not fire on an unpowered hit");
    }

    #[test]
    fn slippery_does_not_cap_damage_on_non_owner() {
        let (mut state, _vantom_uid) = slippery_scenario(9);
        // Apply damage to the PLAYER, not Vantom. Slippery on Vantom
        // should not affect player damage.
        let player_uid = CreatureUid::new(2).expect("non-zero");
        state.creatures.push(Creature {
            id: NonZeroU32::new(2).expect("non-zero"),
            current_hp: 80,
            max_hp: 80,
            block: 0,
            powers: SmallVec::new(),
            species: Some(MonsterKind::Vantom),
            intent: None,
            intent_history: IntentHistory::default(),
            monster_id: crate::MonsterId("Vantom"),
            ai: None,
        });
        let hp_loss = apply_damage(
            &mut state,
            CreatureRef::Player,
            player_uid,
            10,
            ValueProps::MOVE,
            None,
        );
        assert_eq!(
            hp_loss, 10,
            "Slippery on Vantom does not affect other target"
        );
        assert_eq!(state.powers[0].amount, 9, "no stacks consumed");
    }

    /// Bead `sts2-rs-ar9ll` (dvqa1.1): a positive→zero HP transition on
    /// an enemy gets recorded into `combat_log.newly_dead_this_turn`,
    /// and the same uid is not double-recorded if `apply_damage` is
    /// invoked again on the already-dead creature.
    #[test]
    fn newly_dead_this_turn_records_enemy_zero_transition() {
        let mut state = vulnerable_scenario();
        // 48 HP → 6 raw damage ×1.5 (Vulnerable) → 9 hp_loss → 39 HP. Not dead.
        let _ = apply_damage(
            &mut state,
            CreatureRef::Player,
            cultist_uid(),
            6,
            ValueProps::UNPOWERED,
            None,
        );
        assert!(
            state.combat_log.newly_dead_this_turn.is_empty(),
            "non-lethal hit does not record a death"
        );

        // Lethal: 200 raw damage definitively kills (post-Vulnerable
        // pipeline scaling, the absolute floor is well above 39 remaining HP).
        let _ = apply_damage(
            &mut state,
            CreatureRef::Player,
            cultist_uid(),
            200,
            ValueProps::UNPOWERED,
            None,
        );
        let dead_uid_after_lethal = state.creatures[0].current_hp;
        assert!(
            dead_uid_after_lethal <= 0,
            "sanity: 200 raw damage reduced HP to <= 0 (got {dead_uid_after_lethal})"
        );
        assert_eq!(
            state.combat_log.newly_dead_this_turn.as_slice(),
            &[cultist_uid()],
            "lethal hit records the dead creature's uid"
        );

        // Posthumous hit must not double-record. pre_hp is already 0,
        // so the positive→zero transition does not fire again.
        let _ = apply_damage(
            &mut state,
            CreatureRef::Player,
            cultist_uid(),
            5,
            ValueProps::UNPOWERED,
            None,
        );
        assert_eq!(
            state.combat_log.newly_dead_this_turn.as_slice(),
            &[cultist_uid()],
            "posthumous hit does not re-record"
        );

        // reset_per_turn drains the buffer (defense-in-depth — the
        // dispatch loop normally drains eagerly).
        state.combat_log.reset_per_turn();
        assert!(state.combat_log.newly_dead_this_turn.is_empty());
    }

    #[test]
    fn constrict_removed_when_applier_dies() {
        let mut state = CombatState::default();
        state.player.current_hp = 50;
        state.player.max_hp = 50;

        let monster_uid = cultist_uid();
        let cpow = PowerUid::new(1).expect("non-zero");
        state.powers.push(Power {
            id: cpow.0,
            kind: PowerKind::Constrict,
            amount: 3,
            counter: 0,
            applier: Some(monster_uid),
            skip_next_tick: false,
        });
        state.player.powers.push(cpow);

        // A low-HP monster that applied the Constrict.
        state.creatures.push(Creature {
            id: NonZeroU32::new(1).expect("non-zero"),
            current_hp: 5,
            max_hp: 5,
            block: 0,
            powers: SmallVec::new(),
            species: Some(MonsterKind::Nibbit),
            intent: None,
            intent_history: IntentHistory::default(),
            monster_id: crate::MonsterId("Nibbit"),
            ai: None,
        });
        state.enemy_uids.push(monster_uid);

        // Player kills the monster.
        let _ = apply_damage(
            &mut state,
            CreatureRef::Player,
            monster_uid,
            99,
            ValueProps::MOVE,
            None,
        );

        assert!(state.creatures[0].current_hp <= 0, "monster is dead");
        assert!(
            !state.powers.iter().any(|p| p.kind == PowerKind::Constrict),
            "Constrict removed from the central power store when its applier dies"
        );
        assert!(
            state.player.powers.is_empty(),
            "Constrict unlinked from player.powers when its applier dies"
        );
    }

    #[test]
    fn hard_to_kill_caps_incoming_damage_at_amount() {
        use crate::{IntentHistory, PowerUid};

        let mut state = CombatState::default();
        state.player.current_hp = 80;
        state.player.max_hp = 80;

        let htk_uid = PowerUid::new(1).expect("non-zero");
        state.powers.push(Power {
            id: htk_uid.0,
            kind: PowerKind::HardToKill,
            amount: 9,
            counter: 0,
            applier: None,
            skip_next_tick: false,
        });

        let mut enemy_powers: SmallVec<[PowerUid; 8]> = SmallVec::new();
        enemy_powers.push(htk_uid);
        state.creatures.push(Creature {
            id: NonZeroU32::new(1).expect("non-zero"),
            current_hp: 50,
            max_hp: 50,
            block: 0,
            powers: enemy_powers,
            species: Some(MonsterKind::Exoskeleton),
            intent: None,
            intent_history: IntentHistory::default(),
            monster_id: crate::MonsterId("Exoskeleton"),
            ai: None,
        });
        let enemy_uid = CreatureUid::new(1).expect("non-zero");
        state.enemy_uids.push(enemy_uid);

        let hp_loss = apply_damage(
            &mut state,
            CreatureRef::Player,
            enemy_uid,
            15,
            ValueProps::MOVE,
            None,
        );
        assert_eq!(hp_loss, 9, "HardToKill(9) caps 15-raw hit at 9");
        assert_eq!(
            state.creatures[0].current_hp, 41,
            "enemy HP after capped hit"
        );

        // A hit already at or below the cap lands uncapped.
        let hp_loss2 = apply_damage(
            &mut state,
            CreatureRef::Player,
            enemy_uid,
            7,
            ValueProps::MOVE,
            None,
        );
        assert_eq!(hp_loss2, 7, "hit ≤ cap lands at full strength");
        assert_eq!(state.creatures[0].current_hp, 34, "41 − 7 = 34");
    }

    #[test]
    fn hard_to_kill_does_not_cap_damage_on_non_owner() {
        use crate::{IntentHistory, PowerUid};

        let mut state = CombatState::default();
        state.player.current_hp = 80;
        state.player.max_hp = 80;

        let htk_uid = PowerUid::new(1).expect("non-zero");
        state.powers.push(Power {
            id: htk_uid.0,
            kind: PowerKind::HardToKill,
            amount: 9,
            counter: 0,
            applier: None,
            skip_next_tick: false,
        });
        let mut e1_powers: SmallVec<[PowerUid; 8]> = SmallVec::new();
        e1_powers.push(htk_uid);
        state.creatures.push(Creature {
            id: NonZeroU32::new(1).expect("non-zero"),
            current_hp: 50,
            max_hp: 50,
            block: 0,
            powers: e1_powers,
            species: Some(MonsterKind::Exoskeleton),
            intent: None,
            intent_history: IntentHistory::default(),
            monster_id: crate::MonsterId("Exoskeleton"),
            ai: None,
        });
        state
            .enemy_uids
            .push(CreatureUid::new(1).expect("non-zero"));

        // Enemy 2 has no powers.
        state.creatures.push(Creature {
            id: NonZeroU32::new(2).expect("non-zero"),
            current_hp: 50,
            max_hp: 50,
            block: 0,
            powers: SmallVec::new(),
            species: Some(MonsterKind::Nibbit),
            intent: None,
            intent_history: IntentHistory::default(),
            monster_id: crate::MonsterId("Nibbit"),
            ai: None,
        });
        let e2_uid = CreatureUid::new(2).expect("non-zero");
        state.enemy_uids.push(e2_uid);

        // 15-raw hit to enemy 2 (no HardToKill) — must land at full 15.
        let hp_loss = apply_damage(
            &mut state,
            CreatureRef::Player,
            e2_uid,
            15,
            ValueProps::MOVE,
            None,
        );
        assert_eq!(
            hp_loss, 15,
            "HardToKill on enemy 1 must not cap damage to enemy 2"
        );
    }

    // ---------------------------------------------------------------------
    // cargo-mutants gap closure (2026-06-20): the death-record helpers
    // (`remove_*_from_dead_applier`, `remove_debuffs_from_dead_illusion`,
    // `strip_powers_on_adaptable_death`), `originating_card_uid`, and
    // `decrement_buffer_on_target` ran in integration paths but had NO
    // unit assertion pinning their filter/unlink logic — a scoped sweep
    // of `damage.rs` left 90+ of their `&&`/`==`/`!=`/retain mutants alive.
    // The tests below pin each helper's contract directly.
    // ---------------------------------------------------------------------

    fn cuid(n: u32) -> CreatureUid {
        CreatureUid::new(n).expect("non-zero creature uid")
    }

    fn puid(n: u32) -> PowerUid {
        PowerUid::new(n).expect("non-zero power uid")
    }

    fn mk_power(id: u32, kind: PowerKind, applier: Option<CreatureUid>) -> Power {
        Power {
            id: NonZeroU32::new(id).expect("non-zero power id"),
            kind,
            amount: 1,
            counter: 0,
            applier,
            skip_next_tick: false,
        }
    }

    fn bystander(id: u32, powers: SmallVec<[PowerUid; 8]>) -> Creature {
        Creature {
            id: NonZeroU32::new(id).expect("non-zero creature id"),
            current_hp: 10,
            max_hp: 10,
            block: 0,
            powers,
            species: Some(MonsterKind::Nibbit),
            intent: None,
            intent_history: IntentHistory::default(),
            monster_id: crate::MonsterId("Nibbit"),
            ai: None,
        }
    }

    fn power_ids(state: &CombatState) -> Vec<u32> {
        state.powers.iter().map(|p| p.id.get()).collect()
    }

    /// Shared contract for the four `remove_<debuff>_from_dead_applier`
    /// helpers: a `kind` power applied by `dead` is unlinked from all three
    /// power surfaces (central rows, player mirror, creature mirrors), while
    /// (a) the SAME kind applied by a live/other creature or with no applier
    /// and (b) a DIFFERENT kind applied by `dead` are both left untouched.
    /// Discriminates every `&&`→`||`, `==`/`!=`, and retain mutant in the
    /// filter + unlink loop.
    fn assert_dead_applier_unlink(kind: PowerKind, remover: fn(&mut CombatState, CreatureUid)) {
        let dead = cuid(1);
        let other = cuid(2);
        let mut state = CombatState::default();
        // P1: kind by dead → REMOVED. P2: kind by other → kept. P3: kind, no
        // applier → kept. P4: other kind by dead → kept.
        state.powers.push(mk_power(1, kind, Some(dead)));
        state.powers.push(mk_power(2, kind, Some(other)));
        state.powers.push(mk_power(3, kind, None));
        state
            .powers
            .push(mk_power(4, PowerKind::Strength, Some(dead)));
        state.player.powers = smallvec::smallvec![puid(1), puid(4)];
        state
            .creatures
            .push(bystander(2, smallvec::smallvec![puid(1), puid(4)]));

        remover(&mut state, dead);

        assert_eq!(
            power_ids(&state),
            vec![2, 3, 4],
            "{kind:?}: only the dead-applier instance is removed from central rows"
        );
        assert_eq!(
            state.player.powers.as_slice(),
            &[puid(4)],
            "{kind:?}: player mirror keeps the unrelated power, drops the removed pid"
        );
        assert_eq!(
            state.creatures[0].powers.as_slice(),
            &[puid(4)],
            "{kind:?}: creature mirror keeps the unrelated power, drops the removed pid"
        );
    }

    #[test]
    fn constrict_removed_only_from_dead_applier() {
        assert_dead_applier_unlink(PowerKind::Constrict, remove_constrict_from_dead_applier);
    }

    #[test]
    fn hex_removed_only_from_dead_applier() {
        assert_dead_applier_unlink(PowerKind::Hex, remove_hex_from_dead_applier);
    }

    #[test]
    fn dampen_removed_only_from_dead_applier() {
        assert_dead_applier_unlink(PowerKind::Dampen, remove_dampen_from_dead_applier);
    }

    #[test]
    fn shrink_removed_only_from_dead_applier() {
        assert_dead_applier_unlink(PowerKind::Shrink, remove_shrink_from_dead_applier);
    }

    /// A dying Illusion strips its OWN Debuff powers (Vulnerable) from every
    /// surface while keeping its buffs (Strength) and the structural Illusion
    /// power, and never touches a sibling creature's debuff.
    #[test]
    fn dead_illusion_strips_only_its_own_debuffs() {
        let dead = cuid(1);
        let mut state = CombatState::default();
        // creatures[0] = the dying illusion (id 1); a sibling (id 2) holds a
        // Vulnerable that must survive (it is not the dead creature's power).
        state
            .creatures
            .push(bystander(1, smallvec::smallvec![puid(1), puid(2), puid(3)]));
        state
            .creatures
            .push(bystander(2, smallvec::smallvec![puid(4)]));
        state.powers.push(mk_power(1, PowerKind::Illusion, None)); // structural → kept
        state.powers.push(mk_power(2, PowerKind::Vulnerable, None)); // debuff → stripped
        state.powers.push(mk_power(3, PowerKind::Strength, None)); // buff → kept
        state.powers.push(mk_power(4, PowerKind::Vulnerable, None)); // sibling's → kept
        state.player.powers = smallvec::smallvec![puid(2), puid(3)];

        remove_debuffs_from_dead_illusion(&mut state, dead);

        assert_eq!(
            power_ids(&state),
            vec![1, 3, 4],
            "only the dying illusion's own debuff (pid 2) is stripped"
        );
        assert_eq!(
            state.player.powers.as_slice(),
            &[puid(3)],
            "player mirror drops the stripped debuff, keeps the buff"
        );
        assert_eq!(
            state.creatures[0].powers.as_slice(),
            &[puid(1), puid(3)],
            "illusion keeps its Illusion + Strength, loses Vulnerable"
        );
        assert_eq!(
            state.creatures[1].powers.as_slice(),
            &[puid(4)],
            "sibling's Vulnerable is untouched"
        );
    }

    #[test]
    fn lethal_osty_hit_triggers_sic_em_before_illusion_cleanses_it() {
        let mut state = CombatState::default();
        let target = cuid(1);
        state
            .creatures
            .push(bystander(1, smallvec::smallvec![puid(1), puid(2)]));
        state.enemy_uids.push(target);
        state.powers.push(mk_power(1, PowerKind::Illusion, None));
        state.powers.push(mk_power(2, PowerKind::SicEmPower, None));
        let pet = state.summon_osty(5).unwrap();

        crate::card_effects::deal_damage_from_osty_to_enemy(&mut state, target, 10);

        assert_eq!(state.creatures[0].current_hp, 0);
        assert_eq!(state.creatures[0].powers.as_slice(), &[puid(1)]);
        let osty = state.creatures.iter().find(|c| c.id == pet.0).unwrap();
        assert_eq!((osty.current_hp, osty.max_hp), (6, 6));
    }

    #[test]
    fn dead_illusion_telegraphs_its_revive() {
        let dead = cuid(1);
        let mut state = CombatState::default();
        state
            .creatures
            .push(bystander(1, smallvec::smallvec![puid(1)]));
        state.powers.push(mk_power(1, PowerKind::Illusion, None));
        state.creatures[0].current_hp = 0;
        state.creatures[0].intent = Some(crate::Intent::Attack { damage: 16 });

        arm_illusion_revive_telegraph(&mut state, dead);

        assert_eq!(
            state.creatures[0].intent,
            Some(crate::Intent::Heal),
            "REVIVE_MOVE telegraphs a HealIntent, replacing the pre-death attack"
        );
    }

    #[test]
    fn dead_test_subject_telegraphs_its_respawn() {
        let dead = cuid(1);
        let mut state = CombatState::default();
        state
            .creatures
            .push(bystander(1, smallvec::smallvec![puid(1)]));
        state.powers.push(mk_power(1, PowerKind::Adaptable, None));
        state.creatures[0].current_hp = 0;
        state.creatures[0].intent = Some(crate::Intent::Attack { damage: 30 });

        arm_adaptable_respawn_telegraph(&mut state, dead);

        assert_eq!(
            state.creatures[0].intent,
            Some(crate::Intent::Heal),
            "RESPAWN_MOVE leads with a HealIntent, replacing the pre-death attack"
        );
    }

    /// The telegraph is gated on the DEAD creature owning `Illusion`, not on
    /// any Illusion being live — the same scoping as
    /// `remove_debuffs_from_dead_illusion`. Without this a normal monster dying
    /// alongside a FOGMOG illusion would sprout a phantom `Heal`.
    #[test]
    fn dead_non_illusion_keeps_its_telegraph_even_beside_an_illusion() {
        let dead = cuid(2);
        let mut state = CombatState::default();
        // creatures[0] is the illusion (alive); creatures[1] is the plain
        // monster that actually died.
        state
            .creatures
            .push(bystander(1, smallvec::smallvec![puid(1)]));
        state
            .creatures
            .push(bystander(2, smallvec::smallvec![puid(2)]));
        state.powers.push(mk_power(1, PowerKind::Illusion, None));
        state.powers.push(mk_power(2, PowerKind::Strength, None));
        state.creatures[1].current_hp = 0;
        state.creatures[1].intent = Some(crate::Intent::Attack { damage: 16 });

        arm_illusion_revive_telegraph(&mut state, dead);

        assert_eq!(
            state.creatures[1].intent,
            Some(crate::Intent::Attack { damage: 16 }),
            "a non-Illusion corpse keeps whatever it was telegraphing"
        );
    }

    #[test]
    fn dead_illusion_keeps_temporary_power_debuffs() {
        let dead = cuid(1);
        let mut state = CombatState::default();
        state
            .creatures
            .push(bystander(1, smallvec::smallvec![puid(1), puid(2), puid(3)]));
        state.powers.push(mk_power(1, PowerKind::Illusion, None)); // structural → kept
        state.powers.push(mk_power(2, PowerKind::Vulnerable, None)); // plain debuff → stripped
        state.powers.push(mk_power(3, PowerKind::ManglePower, None)); // temporary debuff → kept

        remove_debuffs_from_dead_illusion(&mut state, dead);

        assert_eq!(
            power_ids(&state),
            vec![1, 3],
            "Mangle (ITemporaryPower) survives; only the plain Vulnerable is stripped"
        );
        assert_eq!(
            state.creatures[0].powers.as_slice(),
            &[puid(1), puid(3)],
            "illusion keeps Illusion + Mangle"
        );
    }

    /// A dying NON-illusion creature keeps its debuffs even when a sibling
    /// elsewhere carries an Illusion power — the strip is gated on the DEAD
    /// creature owning the Illusion, not on any Illusion existing.
    #[test]
    fn dead_non_illusion_keeps_its_debuffs() {
        let dead = cuid(1);
        let mut state = CombatState::default();
        state
            .creatures
            .push(bystander(1, smallvec::smallvec![puid(2)])); // dead, no illusion
        state
            .creatures
            .push(bystander(2, smallvec::smallvec![puid(1)])); // sibling has illusion
        state.powers.push(mk_power(1, PowerKind::Illusion, None));
        state.powers.push(mk_power(2, PowerKind::Vulnerable, None));

        remove_debuffs_from_dead_illusion(&mut state, dead);

        assert_eq!(
            power_ids(&state),
            vec![1, 2],
            "no strip: the dead creature carries no Illusion of its own"
        );
    }

    /// A dying Adaptable carrier (TestSubject) keeps only its survivor powers
    /// (Adaptable, PainfulStabs, Nemesis, Reattach) and is stripped of
    /// everything else (Enrage, player debuffs) from every surface; a sibling
    /// non-carrier is untouched.
    #[test]
    fn adaptable_death_strips_non_survivor_powers() {
        let dead = cuid(1);
        let mut state = CombatState::default();
        state.creatures.push(bystander(
            1,
            smallvec::smallvec![puid(1), puid(2), puid(3), puid(4)],
        ));
        state
            .creatures
            .push(bystander(2, smallvec::smallvec![puid(5)]));
        state.powers.push(mk_power(1, PowerKind::Adaptable, None)); // survivor
        state.powers.push(mk_power(2, PowerKind::Enrage, None)); // stripped
        state
            .powers
            .push(mk_power(3, PowerKind::PainfulStabs, None)); // survivor
        state.powers.push(mk_power(4, PowerKind::Vulnerable, None)); // stripped
        state.powers.push(mk_power(5, PowerKind::Enrage, None)); // sibling's → kept
        state.player.powers = smallvec::smallvec![puid(2), puid(3)];

        strip_powers_on_adaptable_death(&mut state, dead);

        assert_eq!(
            power_ids(&state),
            vec![1, 3, 5],
            "non-survivor powers (Enrage pid2, Vulnerable pid4) stripped; survivors + sibling kept"
        );
        assert_eq!(
            state.player.powers.as_slice(),
            &[puid(3)],
            "player mirror keeps PainfulStabs survivor, drops stripped Enrage"
        );
        assert_eq!(
            state.creatures[0].powers.as_slice(),
            &[puid(1), puid(3)],
            "corpse keeps only Adaptable + PainfulStabs survivors"
        );
        assert_eq!(
            state.creatures[1].powers.as_slice(),
            &[puid(5)],
            "sibling non-carrier is untouched"
        );
    }

    /// A creature WITHOUT a revive power (Adaptable/Reattach) is never
    /// stripped, even though it owns non-survivor powers.
    ///
    /// NB: the `has_revive_power` `p.id == puid.0` mutant (`==`→`!=`) at
    /// `strip_powers_on_adaptable_death` is a genuine EQUIVALENT mutant — the
    /// `any`-over-all-powers walk always finds the Adaptable row via a sibling
    /// power's index, so no reachable state distinguishes it. cargo-mutants
    /// reports it as a survivor; that is expected, not a coverage gap.
    #[test]
    fn non_revive_death_strips_nothing() {
        let dead = cuid(1);
        let mut state = CombatState::default();
        state
            .creatures
            .push(bystander(1, smallvec::smallvec![puid(1), puid(2)]));
        state.powers.push(mk_power(1, PowerKind::Enrage, None));
        state.powers.push(mk_power(2, PowerKind::Vulnerable, None));

        strip_powers_on_adaptable_death(&mut state, dead);

        assert_eq!(
            power_ids(&state),
            vec![1, 2],
            "no revive power → no strip, all powers retained"
        );
    }

    /// `originating_card_uid` returns the top-of-`Play` uid only when its
    /// `card_id` matches the passed card, and `None` otherwise. Pins the
    /// `card?` guard, the `uid - 1` index math, and the id-equality check.
    #[test]
    fn originating_card_uid_matches_top_of_play() {
        use crate::cards::{CardId, CardTags, CardType, TargetType};
        let mk_card = |raw: u32, card_id: CardId| crate::Card {
            uid: crate::CardUid::new(raw).expect("non-zero"),
            card_id,
            cost: 1,
            card_type: CardType::Attack,
            target_type: TargetType::Enemy,
            upgraded: false,
            base_damage: 6,
            base_block: 0,
            combat_vars: crate::cards::CombatVars::new(),
            enchantments: crate::cards::CardEnchantments::new(),
            tags: CardTags::NONE,
            energy_spent: 0,
            base_replay_count: 0,
            keyword_override: None,
            affliction: None,
        };
        let mut state = CombatState::default();
        state.cards.push(mk_card(1, CardId::StrikeIronclad));
        state.cards.push(mk_card(2, CardId::DefendIronclad));
        // Top-of-play is uid 2 (DefendIronclad).
        state.player.play = smallvec::smallvec![crate::CardUid::new(2).unwrap()];

        // Non-card damage → None (the `card?` guard).
        assert_eq!(originating_card_uid(&state, None), None);
        // Matching id → the top-of-play uid (idx = 2 - 1 = 1 → cards[1]).
        assert_eq!(
            originating_card_uid(&state, Some(CardId::DefendIronclad)),
            Some(crate::CardUid::new(2).unwrap()),
            "matching card id resolves to the top-of-play instance"
        );
        // id mismatch (top-of-play is Defend, asked for Strike) → None.
        assert_eq!(
            originating_card_uid(&state, Some(CardId::StrikeIronclad)),
            None,
            "id mismatch against the top-of-play card resolves to None"
        );
    }

    /// `decrement_buffer_on_target` drops one stack of the target's Buffer
    /// and, when it reaches zero, unlinks it from every surface — leaving
    /// unrelated powers in place.
    #[test]
    fn decrement_buffer_removes_at_zero() {
        let mut state = CombatState::default();
        // Buffer owned by the player (resolved via `owner_of_listener` →
        // present in `state.player.powers`), amount 1 so the decrement
        // removes it.
        state.powers.push(mk_power(1, PowerKind::Buffer, None));
        state.powers.push(mk_power(2, PowerKind::Strength, None));
        state.player.powers = smallvec::smallvec![puid(1), puid(2)];
        state
            .creatures
            .push(bystander(1, smallvec::smallvec![puid(1), puid(2)]));

        decrement_buffer_on_target(&mut state, CreatureRef::Player);

        assert_eq!(
            power_ids(&state),
            vec![2],
            "Buffer at amount 1 is removed on decrement; Strength kept"
        );
        assert_eq!(
            state.player.powers.as_slice(),
            &[puid(2)],
            "player mirror drops the spent Buffer, keeps Strength"
        );
        assert_eq!(
            state.creatures[0].powers.as_slice(),
            &[puid(2)],
            "creature mirror drops the spent Buffer, keeps Strength"
        );
    }

    /// A Buffer at amount 0 is NOT a decrement candidate (the `amount > 0`
    /// filter) — the function is a no-op and leaves the dead stack alone.
    #[test]
    fn decrement_buffer_ignores_zero_amount() {
        let mut state = CombatState::default();
        let mut zero_buffer = mk_power(1, PowerKind::Buffer, None);
        zero_buffer.amount = 0;
        state.powers.push(zero_buffer);
        state.player.powers = smallvec::smallvec![puid(1)];

        decrement_buffer_on_target(&mut state, CreatureRef::Player);

        assert_eq!(
            state
                .powers
                .get_by_id(NonZeroU32::new(1).unwrap())
                .map(|p| p.amount),
            Some(0),
            "an amount-0 Buffer is not a candidate; left untouched (not decremented to -1)"
        );
    }

    // ----- apply_damage_with_final branch gates (cargo-mutants) -----

    /// Build a single living enemy at `hp`/`block` (id 1) registered in
    /// `enemy_uids`, returning the populated state.
    fn enemy_target_state(hp: i32, block: i32, powers: SmallVec<[PowerUid; 8]>) -> CombatState {
        let mut state = CombatState::default();
        let mut c = bystander(1, powers);
        c.current_hp = hp;
        c.max_hp = hp;
        c.block = block;
        state.creatures.push(c);
        state.enemy_uids.push(cuid(1));
        state
    }

    /// A FULLY-blocked hit (unblocked == 0) must NOT consume a Buffer stack —
    /// Buffer only spends on an HP-loss event that reaches the modify stage,
    /// not on pure block absorption (the `unblocked > 0` gate at the
    /// decrement call site).
    #[test]
    fn buffer_not_decremented_on_fully_blocked_hit() {
        let mut state = enemy_target_state(50, 20, smallvec::smallvec![puid(10)]);
        let mut buffer = mk_power(10, PowerKind::Buffer, None);
        buffer.amount = 2;
        state.powers.push(buffer);

        let out = apply_damage_with_final(
            &mut state,
            CreatureRef::Player,
            cuid(1),
            5,
            ValueProps::MOVE,
        );

        assert_eq!(out.hp_loss, 0, "fully blocked → no HP loss");
        assert_eq!(out.blocked, 5, "5 absorbed into block");
        assert_eq!(
            state
                .powers
                .get_by_id(NonZeroU32::new(10).unwrap())
                .map(|p| p.amount),
            Some(2),
            "Buffer stack NOT consumed by a fully-blocked hit"
        );
    }

    /// An UNBLOCKED hit DOES consume a Buffer stack — the decrement fires
    /// whenever `unblocked > 0`, even though Buffer's modify-hp-lost arm zeros
    /// the realized HP loss. Complements the fully-blocked control above: that
    /// test pins the `> 0`→`>= 0`/`== 0` mutants, this one pins `> 0`→`< 0`
    /// (which would never decrement).
    #[test]
    fn buffer_decremented_on_unblocked_hit() {
        let mut state = enemy_target_state(50, 0, smallvec::smallvec![puid(10)]);
        let mut buffer = mk_power(10, PowerKind::Buffer, None);
        buffer.amount = 2;
        state.powers.push(buffer);

        let _ = apply_damage_with_final(
            &mut state,
            CreatureRef::Player,
            cuid(1),
            6,
            ValueProps::MOVE,
        );

        assert_eq!(
            state
                .powers
                .get_by_id(NonZeroU32::new(10).unwrap())
                .map(|p| p.amount),
            Some(1),
            "an unblocked hit consumes exactly one Buffer stack"
        );
    }

    /// A powered player hit latches the active card for Vigor when a live
    /// Vigor exists and nothing is latched yet (the `is_none() && amount > 0`
    /// gate, true branch).
    #[test]
    fn vigor_latches_active_card_on_powered_player_hit() {
        let mut state = enemy_target_state(50, 0, SmallVec::new());
        let mut vigor = mk_power(10, PowerKind::Vigor, None);
        vigor.amount = 3;
        state.powers.push(vigor);
        state.player.powers = smallvec::smallvec![puid(10)];
        state.player.play = smallvec::smallvec![crate::CardUid::new(5).unwrap()];

        let _ = apply_damage_with_final(
            &mut state,
            CreatureRef::Player,
            cuid(1),
            6,
            ValueProps::MOVE,
        );

        assert_eq!(
            state.player.vigor_latch_card,
            Some(crate::CardUid::new(5).unwrap()),
            "first powered hit with live Vigor latches the active card"
        );
    }

    /// Control for the Vigor latch: with NO active Vigor the latch stays
    /// `None` even on a powered player hit (the `amount > 0` half of the gate,
    /// false branch). Kills the `&&`→`||` and `> 0`→`>= 0` mutants that would
    /// latch regardless of Vigor.
    #[test]
    fn no_vigor_latch_without_active_vigor() {
        let mut state = enemy_target_state(50, 0, SmallVec::new());
        state.player.play = smallvec::smallvec![crate::CardUid::new(5).unwrap()];

        let _ = apply_damage_with_final(
            &mut state,
            CreatureRef::Player,
            cuid(1),
            6,
            ValueProps::MOVE,
        );

        assert_eq!(
            state.player.vigor_latch_card, None,
            "no live Vigor → no latch"
        );
    }

    #[test]
    fn osty_multi_hit_attack_counts_each_powered_hit_but_only_one_attack() {
        let mut state = enemy_target_state(50, 0, SmallVec::new());
        state.summon_osty(10).unwrap();

        crate::card_effects::resolve_osty_attack(&mut state, &[cuid(1)], 6, 2);

        assert_eq!(state.combat_log.osty_attacks_this_turn, 1);
        assert_eq!(
            state
                .combat_log
                .osty_powered_hits_by_target_this_turn
                .as_slice(),
            &[(cuid(1), 2)]
        );
    }

    // ----- arm_reattach_dead_state (Decimillipede revive arm) -----

    fn dead_state_noop(_: &mut CombatState, _: CreatureUid) {}

    /// A two-state AI (`atk` initial, plus a `DEAD` move-state) so
    /// `force_current_state_by_name("DEAD")` can resolve.
    fn reattach_ai() -> crate::monster_ai::MonsterAi {
        use crate::monster_ai::{MonsterAi, MonsterState, MoveState};
        let mut states = std::collections::BTreeMap::new();
        states.insert(
            "atk",
            MonsterState::Move(MoveState {
                id: "atk",
                effect: dead_state_noop,
                intents: smallvec::smallvec![crate::Intent::Attack { damage: 1 }],
                follow_up: Some("atk"),
                must_perform_once: false,
            }),
        );
        states.insert(
            "DEAD",
            MonsterState::Move(MoveState {
                id: "DEAD",
                effect: dead_state_noop,
                intents: smallvec::smallvec![crate::Intent::Unknown],
                follow_up: Some("DEAD"),
                must_perform_once: false,
            }),
        );
        MonsterAi::new(states, "atk")
    }

    fn segment(
        id: u32,
        hp: i32,
        power_uid: PowerUid,
        ai: Option<crate::monster_ai::MonsterAi>,
    ) -> Creature {
        Creature {
            id: NonZeroU32::new(id).expect("non-zero creature id"),
            current_hp: hp,
            max_hp: 10,
            block: 0,
            powers: smallvec::smallvec![power_uid],
            species: Some(MonsterKind::Nibbit),
            intent: Some(crate::Intent::Attack { damage: 1 }),
            intent_history: IntentHistory::default(),
            monster_id: crate::MonsterId("Nibbit"),
            ai,
        }
    }

    #[test]
    fn reattach_arms_dead_state_when_a_live_segment_remains() {
        let mut state = CombatState::default();
        state
            .creatures
            .push(segment(1, 0, puid(1), Some(reattach_ai()))); // dead segment
        state.creatures.push(segment(2, 10, puid(2), None)); // live sibling
        state.powers.push(mk_power(1, PowerKind::Reattach, None));
        state.powers.push(mk_power(2, PowerKind::Reattach, None));
        state.enemy_uids.push(cuid(1));
        state.enemy_uids.push(cuid(2));

        arm_reattach_dead_state(&mut state, cuid(1));

        assert_eq!(
            state.creatures[0].intent, None,
            "DEAD_MOVE telegraphs nothing, so arming clears the intent"
        );
        assert_eq!(
            state.creatures[0].ai.as_ref().unwrap().current_state_id(),
            "DEAD",
            "dead segment's AI is forced onto the DEAD state"
        );
    }

    /// No arming when the only other living enemy is NOT a Reattach segment —
    /// the death is fatal and the corpse keeps its telegraphed move.
    ///
    /// NB: the `carries_reattach` `p.id == puid.0` mutant (`==`→`!=`) is an
    /// EQUIVALENT mutant: with two Reattach rows in the global table each
    /// creature's check is satisfied by the OTHER row under `!=`, so no
    /// reachable state distinguishes it.
    #[test]
    fn reattach_does_not_arm_without_a_sibling_segment() {
        let mut state = CombatState::default();
        state
            .creatures
            .push(segment(1, 0, puid(1), Some(reattach_ai())));
        state.creatures.push(segment(2, 10, puid(3), None)); // live, but no Reattach
        state.powers.push(mk_power(1, PowerKind::Reattach, None));
        state.powers.push(mk_power(3, PowerKind::Strength, None));
        state.enemy_uids.push(cuid(1));
        state.enemy_uids.push(cuid(2));

        arm_reattach_dead_state(&mut state, cuid(1));

        assert_eq!(
            state.creatures[0].intent,
            Some(crate::Intent::Attack { damage: 1 }),
            "no sibling segment → intent untouched"
        );
        assert_eq!(
            state.creatures[0].ai.as_ref().unwrap().current_state_id(),
            "atk",
            "no sibling segment → AI not forced to DEAD"
        );
    }

    /// No arming when the other Reattach segment is itself already dead
    /// (`current_hp > 0` must hold for the sibling to count as alive).
    #[test]
    fn reattach_does_not_arm_when_sibling_segment_is_dead() {
        let mut state = CombatState::default();
        state
            .creatures
            .push(segment(1, 0, puid(1), Some(reattach_ai())));
        state.creatures.push(segment(2, 0, puid(2), None)); // Reattach but dead
        state.powers.push(mk_power(1, PowerKind::Reattach, None));
        state.powers.push(mk_power(2, PowerKind::Reattach, None));
        state.enemy_uids.push(cuid(1));
        state.enemy_uids.push(cuid(2));

        arm_reattach_dead_state(&mut state, cuid(1));

        assert_eq!(
            state.creatures[0].intent,
            Some(crate::Intent::Attack { damage: 1 }),
            "all other segments dead → no arming"
        );
        assert_eq!(
            state.creatures[0].ai.as_ref().unwrap().current_state_id(),
            "atk",
            "all other segments dead → AI not forced to DEAD"
        );
    }

    // ---------------------------------------------------------------------
    // Integration gates: apply_damage_with_final branches that are only
    // observable through a reacting power/relic (cargo-mutants left these
    // alive because no test in the crate exercised the downstream feature).
    // ---------------------------------------------------------------------

    /// Killing an enemy that carries a registered on-death-spawn power
    /// (StockPower / Axebot) fires `enemy_death_effects::fire_for_owner` —
    /// gated on `dead_side == Side::Enemy` at damage.rs:650. The mutant
    /// (`==`→`!=`) would skip the respawn when an enemy dies.
    #[test]
    fn enemy_death_with_stock_fires_on_death_spawn() {
        // Register a marker handler for this (per-nextest-process) run.
        crate::enemy_death_effects::register(PowerKind::Stock, stock_death_spawn_marker);

        let mut state = enemy_target_state(5, 0, smallvec::smallvec![puid(30)]);
        let mut stock = mk_power(30, PowerKind::Stock, None);
        stock.amount = 2;
        state.powers.push(stock);

        let before = state.enemy_uids.len();
        let _ = apply_damage_with_final(
            &mut state,
            CreatureRef::Player,
            cuid(1),
            99,
            ValueProps::MOVE,
        );

        assert!(
            state
                .creatures
                .iter()
                .any(|c| c.id == cuid(1).0 && c.current_hp <= 0),
            "the Stock-carrying enemy died"
        );
        assert_eq!(
            state.enemy_uids.len(),
            before + 1,
            "an enemy death with Stock fires the on-death spawn"
        );
        assert!(
            state.enemy_uids.contains(&cuid(99)),
            "the spawned replacement was registered"
        );
    }

    fn stock_death_spawn_marker(state: &mut CombatState, _owner: CreatureUid) {
        state.creatures.push(bystander(99, SmallVec::new()));
        state.enemy_uids.push(cuid(99));
    }

    /// Breaking an enemy's block fires `AfterBlockBroken` (Burrowed → forced
    /// DIZZY_MOVE + power removal). Pins `was_block_broken = blocked > 0 &&
    /// target_block_now <= 0` (damage.rs:678/683): a block-break stuns, while
    /// a hit on a 0-block enemy does NOT (the `blocked > 0` guard).
    fn burrowed_ai() -> crate::monster_ai::MonsterAi {
        use crate::monster_ai::{MonsterAi, MonsterState, MoveState};
        let mut states = std::collections::BTreeMap::new();
        states.insert(
            "atk",
            MonsterState::Move(MoveState {
                id: "atk",
                effect: dead_state_noop,
                intents: smallvec::smallvec![crate::Intent::Attack { damage: 1 }],
                follow_up: Some("atk"),
                must_perform_once: false,
            }),
        );
        states.insert(
            "DIZZY_MOVE",
            MonsterState::Move(MoveState {
                id: "DIZZY_MOVE",
                effect: dead_state_noop,
                intents: smallvec::smallvec![crate::Intent::Unknown],
                follow_up: Some("DIZZY_MOVE"),
                must_perform_once: false,
            }),
        );
        MonsterAi::new(states, "atk")
    }

    fn burrowed_enemy_state(block: i32) -> CombatState {
        let mut state = CombatState::default();
        let mut c = bystander(1, smallvec::smallvec![puid(30)]);
        c.current_hp = 50;
        c.max_hp = 50;
        c.block = block;
        c.ai = Some(burrowed_ai());
        state.creatures.push(c);
        state.enemy_uids.push(cuid(1));
        state.powers.push(mk_power(30, PowerKind::Burrowed, None));
        state
    }

    fn has_burrowed(state: &CombatState) -> bool {
        state.creatures[0].powers.iter().any(|u| {
            state
                .powers
                .iter()
                .any(|p| p.id == u.0 && p.kind == PowerKind::Burrowed)
        })
    }

    #[test]
    fn block_break_stuns_burrowed_owner() {
        // block 8, deal 10 → block fully broken (→0), 2 HP through.
        let mut state = burrowed_enemy_state(8);
        let _ = apply_damage_with_final(
            &mut state,
            CreatureRef::Player,
            cuid(1),
            10,
            ValueProps::MOVE,
        );

        assert_eq!(
            state.creatures[0].ai.as_ref().unwrap().current_state_id(),
            "DIZZY_MOVE",
            "block-break unburrows the owner into the stun move"
        );
        assert!(!has_burrowed(&state), "Burrowed is removed on block-break");
    }

    #[test]
    fn no_block_break_when_enemy_has_no_block() {
        // block 0, deal 10 → no block to break (blocked == 0).
        let mut state = burrowed_enemy_state(0);
        let _ = apply_damage_with_final(
            &mut state,
            CreatureRef::Player,
            cuid(1),
            10,
            ValueProps::MOVE,
        );

        assert_eq!(
            state.creatures[0].ai.as_ref().unwrap().current_state_id(),
            "atk",
            "a hit on a 0-block enemy is not a block-break → no stun"
        );
        assert!(
            has_burrowed(&state),
            "Burrowed persists without a block-break"
        );
    }
}
