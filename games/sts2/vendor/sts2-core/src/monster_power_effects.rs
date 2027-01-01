use std::collections::BTreeMap;
use std::sync::{OnceLock, RwLock};

use crate::card_effects::EffectResult;
use crate::{CardUid, CombatState, CreatureUid, PowerKind};

// ---------------------------------------------------------------------------
// Channel: AfterApplied
// ---------------------------------------------------------------------------

pub type AfterAppliedPowerFn =
    fn(&mut CombatState, owner: CreatureUid, applier: Option<CreatureUid>) -> EffectResult;

static REGISTRY_AFTER_APPLIED_POWER: OnceLock<RwLock<BTreeMap<PowerKind, AfterAppliedPowerFn>>> =
    OnceLock::new();

fn registry_after_applied_power() -> &'static RwLock<BTreeMap<PowerKind, AfterAppliedPowerFn>> {
    REGISTRY_AFTER_APPLIED_POWER.get_or_init(|| RwLock::new(BTreeMap::new()))
}

/// Register a handler on the `after_applied_power` channel for `kind`.
pub fn register_after_applied_for_power(kind: PowerKind, handler: AfterAppliedPowerFn) {
    registry_after_applied_power()
        .write()
        .expect("monster-power hook registry poisoned")
        .insert(kind, handler);
}

/// Look up the registered `after_applied_power` handler for `kind`.
#[must_use]
pub fn lookup_after_applied_for_power(kind: PowerKind) -> Option<AfterAppliedPowerFn> {
    registry_after_applied_power()
        .read()
        .expect("monster-power hook registry poisoned")
        .get(&kind)
        .copied()
}

/// `true` if no listeners are registered on the `after_applied_power`
/// channel. Hot-path early-out, mirrors the relic-side `is_empty_*`
/// probes.
#[inline]
#[must_use]
pub fn is_empty_after_applied_power() -> bool {
    match REGISTRY_AFTER_APPLIED_POWER.get() {
        None => true,
        Some(lock) => lock
            .read()
            .expect("monster-power hook registry poisoned")
            .is_empty(),
    }
}

/// Fire `after_applied_power(state, owner, applier)` to the listener
/// registered for `kind`, if any. Call site: immediately after
/// `apply_power_to_creature` (or the swap-phase install) installs the
/// power on `owner` — must be invoked AFTER the `Power` entry has been
/// pushed into `state.powers` and `owner.powers`, so the listener can
/// observe the freshly-installed power if it needs to read its `amount`.
pub fn dispatch_after_applied_for_power(
    state: &mut CombatState,
    owner: CreatureUid,
    kind: PowerKind,
    applier: Option<CreatureUid>,
) -> EffectResult {
    if is_empty_after_applied_power() {
        return EffectResult::NotImplemented;
    }
    let Some(handler) = lookup_after_applied_for_power(kind) else {
        return EffectResult::NotImplemented;
    };
    handler(state, owner, applier)
}

// ---------------------------------------------------------------------------
// Channel: AfterCardEnteredCombat
// ---------------------------------------------------------------------------

/// Handler signature for `after_card_entered_combat_power`. Called for
/// each `(owner, kind)` pair on every alive creature whose `powers`
/// includes `kind`, after a new card is added to the player's combat
/// pool. Symmetric with [`crate::relic_effects::dispatch_after_card_entered_combat`].
pub type AfterCardEnteredCombatPowerFn =
    fn(&mut CombatState, owner: CreatureUid, card_uid: CardUid) -> EffectResult;

static REGISTRY_AFTER_CARD_ENTERED_COMBAT_POWER: OnceLock<
    RwLock<BTreeMap<PowerKind, AfterCardEnteredCombatPowerFn>>,
> = OnceLock::new();

fn registry_after_card_entered_combat_power(
) -> &'static RwLock<BTreeMap<PowerKind, AfterCardEnteredCombatPowerFn>> {
    REGISTRY_AFTER_CARD_ENTERED_COMBAT_POWER.get_or_init(|| RwLock::new(BTreeMap::new()))
}

/// Register a handler on the `after_card_entered_combat_power` channel.
pub fn register_after_card_entered_combat_for_power(
    kind: PowerKind,
    handler: AfterCardEnteredCombatPowerFn,
) {
    registry_after_card_entered_combat_power()
        .write()
        .expect("monster-power hook registry poisoned")
        .insert(kind, handler);
}

/// Look up the registered handler for `kind`.
#[must_use]
pub fn lookup_after_card_entered_combat_for_power(
    kind: PowerKind,
) -> Option<AfterCardEnteredCombatPowerFn> {
    registry_after_card_entered_combat_power()
        .read()
        .expect("monster-power hook registry poisoned")
        .get(&kind)
        .copied()
}

/// `true` if no listeners are registered on the channel.
#[inline]
#[must_use]
pub fn is_empty_after_card_entered_combat_power() -> bool {
    match REGISTRY_AFTER_CARD_ENTERED_COMBAT_POWER.get() {
        None => true,
        Some(lock) => lock
            .read()
            .expect("monster-power hook registry poisoned")
            .is_empty(),
    }
}

/// Walk every creature's `powers` vector and fire the registered
/// `after_card_entered_combat_power` handler for each installed
/// `PowerKind`. Call site: the same point as the existing relic-side
/// `dispatch_after_card_entered_combat` (added when bead `ig66w` wires
/// HungerPower).
///
/// Iteration order: creatures in `state.creatures` index order, then
/// powers in `Creature.powers` index order — deterministic and
/// matches the existing iteration discipline of dispatchers like
/// [`crate::lib::CombatState::get_random_enemy`]. Within a single
/// creature only one listener per `PowerKind` fires (multi-stack
/// powers are collapsed by the BTreeMap key — same convention as
/// the relic-side lane, which fires once per `RelicId` regardless of
/// stack count).
pub fn dispatch_after_card_entered_combat_on_monster_powers(
    state: &mut CombatState,
    card_uid: CardUid,
) -> EffectResult {
    let smoggy = smoggy_after_card_entered_combat(state, card_uid);
    if is_empty_after_card_entered_combat_power() {
        return smoggy;
    }
    // Snapshot the (owner, kind) pairs first so the per-handler call
    // can take `&mut CombatState` without holding an immutable borrow.
    // Mirrors the snapshot-then-iterate pattern in the relic-side
    // `dispatch_after_card_entered_combat`. Two passes: first collect
    // `(owner, puid)` pairs from `state.creatures`, then resolve each
    // `puid` against `state.powers` — avoids the double-borrow that
    // would otherwise happen when the inner closure captures `state`.
    let owner_puids: Vec<(CreatureUid, crate::PowerUid)> = state
        .creatures
        .iter()
        .filter(|c| c.current_hp > 0)
        .flat_map(|c| {
            let owner = CreatureUid(c.id);
            c.powers.iter().copied().map(move |puid| (owner, puid))
        })
        .collect();
    let pairs: Vec<(CreatureUid, PowerKind)> = owner_puids
        .into_iter()
        .filter_map(|(owner, puid)| {
            state
                .powers
                .iter()
                .find(|p| p.id == puid.0)
                .map(|p| (owner, p.kind))
        })
        .collect();
    let mut any_resolved = smoggy == EffectResult::Resolved;
    for (owner, kind) in pairs {
        if let Some(handler) = lookup_after_card_entered_combat_for_power(kind) {
            if handler(state, owner, card_uid) == EffectResult::Resolved {
                any_resolved = true;
            }
        }
    }
    if any_resolved {
        EffectResult::Resolved
    } else {
        EffectResult::NotImplemented
    }
}

// ---------------------------------------------------------------------------
// Channel: AfterRemoved
// ---------------------------------------------------------------------------

pub type AfterRemovedPowerFn = fn(&mut CombatState, old_owner: CreatureUid) -> EffectResult;

static REGISTRY_AFTER_REMOVED_POWER: OnceLock<RwLock<BTreeMap<PowerKind, AfterRemovedPowerFn>>> =
    OnceLock::new();

fn registry_after_removed_power() -> &'static RwLock<BTreeMap<PowerKind, AfterRemovedPowerFn>> {
    REGISTRY_AFTER_REMOVED_POWER.get_or_init(|| RwLock::new(BTreeMap::new()))
}

/// Register a handler on the `after_removed_power` channel.
pub fn register_after_removed_for_power(kind: PowerKind, handler: AfterRemovedPowerFn) {
    registry_after_removed_power()
        .write()
        .expect("monster-power hook registry poisoned")
        .insert(kind, handler);
}

/// Look up the registered handler for `kind`.
#[must_use]
pub fn lookup_after_removed_for_power(kind: PowerKind) -> Option<AfterRemovedPowerFn> {
    registry_after_removed_power()
        .read()
        .expect("monster-power hook registry poisoned")
        .get(&kind)
        .copied()
}

/// `true` if no listeners are registered on the channel.
#[inline]
#[must_use]
pub fn is_empty_after_removed_power() -> bool {
    match REGISTRY_AFTER_REMOVED_POWER.get() {
        None => true,
        Some(lock) => lock
            .read()
            .expect("monster-power hook registry poisoned")
            .is_empty(),
    }
}

/// Fire `after_removed_power(state, old_owner)` to the listener
/// registered for `kind`, if any. Call site: immediately BEFORE the
/// `state.powers.retain` (or equivalent removal) prunes the power, so
/// the listener can still observe `state.powers` entries for the
/// instance being removed if it needs to read residual state. Bead
/// `ig66w` (HungerPower) and bead `6ww9w` (GraspPower) wire this in
/// `doormaker_swap_phase_power`.
pub fn dispatch_after_removed_for_power(
    state: &mut CombatState,
    old_owner: CreatureUid,
    kind: PowerKind,
) -> EffectResult {
    if is_empty_after_removed_power() {
        return EffectResult::NotImplemented;
    }
    let Some(handler) = lookup_after_removed_for_power(kind) else {
        return EffectResult::NotImplemented;
    };
    handler(state, old_owner)
}

// ---------------------------------------------------------------------------
// Channel: AfterDamageReceived
// ---------------------------------------------------------------------------

pub type AfterDamageReceivedPowerFn = fn(
    &mut CombatState,
    owner: CreatureUid,
    dealer: crate::hooks::CreatureRef,
    props: crate::hooks::ValueProps,
    unblocked_damage: i32,
) -> EffectResult;

static REGISTRY_AFTER_DAMAGE_RECEIVED_POWER: OnceLock<
    RwLock<BTreeMap<PowerKind, AfterDamageReceivedPowerFn>>,
> = OnceLock::new();

fn registry_after_damage_received_power(
) -> &'static RwLock<BTreeMap<PowerKind, AfterDamageReceivedPowerFn>> {
    REGISTRY_AFTER_DAMAGE_RECEIVED_POWER.get_or_init(|| RwLock::new(BTreeMap::new()))
}

/// Register a handler on the `after_damage_received_power` channel.
///
/// `kind` must be in the after-damage-received hook's trigger set
/// (`hooks::AFTER_DAMAGE_RECEIVED_TRIGGERS`): the dispatcher skips this
/// channel when no trigger kind is live, so an unlisted key's handler would
/// never run. Debug builds assert it here, where the keys become known.
pub fn register_after_damage_received_for_power(
    kind: PowerKind,
    handler: AfterDamageReceivedPowerFn,
) {
    debug_assert!(
        crate::hooks::PowerHook::AfterDamageReceivedEnemyTarget
            .triggers()
            .contains(kind),
        "PowerKind::{kind:?} has an after_damage_received handler but is not in \
         hooks::AFTER_DAMAGE_RECEIVED_TRIGGERS, so the dispatcher would skip it"
    );
    registry_after_damage_received_power()
        .write()
        .expect("monster-power hook registry poisoned")
        .insert(kind, handler);
}

/// Look up the registered handler for `kind`.
#[must_use]
pub fn lookup_after_damage_received_for_power(
    kind: PowerKind,
) -> Option<AfterDamageReceivedPowerFn> {
    registry_after_damage_received_power()
        .read()
        .expect("monster-power hook registry poisoned")
        .get(&kind)
        .copied()
}

/// `true` if no listeners are registered on the channel.
#[inline]
#[must_use]
pub fn is_empty_after_damage_received_power() -> bool {
    match REGISTRY_AFTER_DAMAGE_RECEIVED_POWER.get() {
        None => true,
        Some(lock) => lock
            .read()
            .expect("monster-power hook registry poisoned")
            .is_empty(),
    }
}

pub fn dispatch_after_damage_received_on_monster_powers(
    state: &mut CombatState,
    target: CreatureUid,
    dealer: crate::hooks::CreatureRef,
    props: crate::hooks::ValueProps,
    unblocked_damage: i32,
) -> EffectResult {
    if is_empty_after_damage_received_power() {
        return EffectResult::NotImplemented;
    }
    // Snapshot the target's power kinds first so the per-handler call can
    // take `&mut CombatState` without holding an immutable borrow.
    let kinds: Vec<PowerKind> = {
        let Some(c) = state.creatures.iter().find(|c| c.id == target.0) else {
            return EffectResult::NotImplemented;
        };
        // A later hit of a multi-hit attack can land on a monster the earlier
        // hit already killed; its powers no longer react (a dead Entomancer's
        // Personal Hive adds no Dazed).
        if c.current_hp <= 0 {
            return EffectResult::NotImplemented;
        }
        c.powers
            .iter()
            .filter_map(|pu| state.powers.get_by_id(pu.0).map(|p| p.kind))
            .collect()
    };
    let mut any_resolved = false;
    for kind in kinds {
        if let Some(handler) = lookup_after_damage_received_for_power(kind) {
            if handler(state, target, dealer, props, unblocked_damage) == EffectResult::Resolved {
                any_resolved = true;
            }
        }
    }
    if any_resolved {
        EffectResult::Resolved
    } else {
        EffectResult::NotImplemented
    }
}

/// Every card UID across the player's draw / hand / discard / exhaust piles,
/// in that order. Shared helper for the per-card power-hook bodies below.
pub(crate) fn all_player_card_uids(state: &CombatState) -> smallvec::SmallVec<[CardUid; 32]> {
    let mut out: smallvec::SmallVec<[CardUid; 32]> = smallvec::SmallVec::new();
    out.extend(state.player.draw.iter().copied());
    out.extend(state.player.hand.iter().copied());
    out.extend(state.player.discard.iter().copied());
    out.extend(state.player.exhaust.iter().copied());
    out.extend(state.player.play.iter().copied());
    out
}


fn dampen_after_applied(
    state: &mut CombatState,
    owner: CreatureUid,
    _applier: Option<CreatureUid>,
) -> EffectResult {
    crate::event_log::flash_power(state, owner, PowerKind::Dampen);
    // Iterate all player cards across all piles and downgrade any that are
    // currently upgraded. Mark them with DampenDowngradedMarker so we can
    // re-upgrade them when the power is removed.
    let uids = all_player_card_uids(state);
    for uid in uids {
        if let Some(card) = state.cards.iter_mut().find(|c| c.uid == uid) {
            if card.upgraded {
                card.downgrade_for(state.game_version);
                // Raising the printed cost can expose Ethereal discounts below zero.
                card.restore_banshees_cry_discount(&state.combat_log);
                // Downgrading resets the keyword override to the base card's.
                crate::card_effects::apply_enchant_keywords(card);
                // Mark this card as downgraded by Dampen so we can re-upgrade
                // it when Dampen is removed.
                card.set_combat_var(crate::cards::VarKey::DampenDowngradedMarker, 1);
                // The downgrade also strips an Ethereal the card was given
                // for this combat (Ghost Seed's on a Strike+ or Defend+), and
                // the upgrade that comes back with Dampen's end does not
                // restore it.
                card.set_combat_var(crate::cards::VarKey::EtherealThisCombat, 0);
            }
        }
    }
    EffectResult::Resolved
}

fn dampen_after_removed(state: &mut CombatState, _old_owner: CreatureUid) -> EffectResult {
    // On the final kill, the resolving card still sees the downgraded cards.
    // Restoring them here would shrink Drain Power's random upgrade pool.
    if crate::combat_loop::combat_is_ending(state) {
        return EffectResult::Resolved;
    }
    let uids = all_player_card_uids(state);
    for uid in uids {
        if let Some(card) = state.cards.iter_mut().find(|c| c.uid == uid) {
            if card.combat_var(crate::cards::VarKey::DampenDowngradedMarker) != 0 {
                card.upgrade_for(state.game_version);
                crate::card_effects::apply_enchant_keywords(card);
                // Clear the marker.
                card.set_combat_var(crate::cards::VarKey::DampenDowngradedMarker, 0);
            }
        }
    }
    EffectResult::Resolved
}

/// Idempotent installer for the DampenPower hook bodies.
pub fn install_dampen_power_handlers() {
    register_after_applied_for_power(PowerKind::Dampen, dampen_after_applied);
    register_after_removed_for_power(PowerKind::Dampen, dampen_after_removed);
}


/// The first VitalSpark amount installed on `owner` (Counter stack), or 0.
fn vital_spark_amount(state: &CombatState, owner: CreatureUid) -> i32 {
    state
        .creatures
        .iter()
        .find(|c| c.id == owner.0)
        .and_then(|c| {
            c.powers.iter().find_map(|pu| {
                state
                    .powers
                    .iter()
                    .find(|p| p.id == pu.0 && p.kind == PowerKind::VitalSpark)
                    .map(|p| p.amount)
            })
        })
        .unwrap_or(0)
}

fn vital_spark_afflict_card(
    state: &mut CombatState,
    amount: i32,
    card_uid: CardUid,
    only_if_unafflicted: bool,
) {
    use crate::card_afflictions::{CardAffliction, CardAfflictionKind};
    let idx = (card_uid.0.get() as usize).saturating_sub(1);
    let Some(card) = state.cards.get_mut(idx) else {
        return;
    };
    if only_if_unafflicted && card.affliction.is_some() {
        return;
    }
    let _ = card.set_affliction(CardAffliction::new(CardAfflictionKind::Tainted, amount));
}

pub fn vital_spark_before_combat_start(state: &mut CombatState) {
    // Each alive creature's VitalSpark amount (typically one — Infested Prism).
    let amounts: smallvec::SmallVec<[i32; 2]> = state
        .creatures
        .iter()
        .filter(|c| c.current_hp > 0)
        .flat_map(|c| c.powers.iter().copied())
        .filter_map(|pu| {
            state
                .powers
                .iter()
                .find(|p| p.id == pu.0 && p.kind == PowerKind::VitalSpark)
                .map(|p| p.amount)
        })
        .collect();
    if amounts.is_empty() {
        return;
    }
    let uids = all_player_card_uids(state);
    for amount in amounts {
        for uid in uids.iter().copied() {
            vital_spark_afflict_card(state, amount, uid, /*only_if_unafflicted=*/ false);
        }
    }
}

fn vital_spark_after_card_entered_combat(
    state: &mut CombatState,
    owner: CreatureUid,
    card_uid: CardUid,
) -> EffectResult {
    let amount = vital_spark_amount(state, owner);
    if amount <= 0 {
        return EffectResult::NotImplemented;
    }
    vital_spark_afflict_card(state, amount, card_uid, /*only_if_unafflicted=*/ true);
    EffectResult::Resolved
}

fn vital_spark_after_removed(state: &mut CombatState, _old_owner: CreatureUid) -> EffectResult {
    use crate::card_afflictions::CardAfflictionKind;
    let uids = all_player_card_uids(state);
    for uid in uids {
        let idx = (uid.0.get() as usize).saturating_sub(1);
        let Some(card) = state.cards.get_mut(idx) else {
            continue;
        };
        if matches!(
            card.affliction,
            Some(crate::card_afflictions::CardAffliction {
                kind: CardAfflictionKind::Tainted,
                ..
            })
        ) {
            let _ = card.clear_affliction();
        }
    }
    EffectResult::Resolved
}

/// Idempotent installer for the VitalSparkPower registry hook bodies
/// (AfterCardEnteredCombat + AfterRemoved). The BeforeCombatStart +
/// AfterCardPlayed legs are dedicated core functions (see
/// [`vital_spark_before_combat_start`] and `hooks::vital_spark_after_card_played`).
pub fn install_vital_spark_power_handlers() {
    register_after_card_entered_combat_for_power(
        PowerKind::VitalSpark,
        vital_spark_after_card_entered_combat,
    );
    register_after_removed_for_power(PowerKind::VitalSpark, vital_spark_after_removed);
}


fn smoggy_active(state: &CombatState) -> bool {
    state.player_power_amount(PowerKind::Smoggy) > 0
}

fn smog_afflict_if_unafflicted_skill(state: &mut CombatState, card_uid: CardUid) -> bool {
    use crate::card_afflictions::{CardAffliction, CardAfflictionKind};
    let idx = (card_uid.0.get() as usize).saturating_sub(1);
    let Some(card) = state.cards.get_mut(idx) else {
        return false;
    };
    if card.affliction.is_some() || card.card_type != crate::cards::CardType::Skill {
        return false;
    }
    card.set_affliction(CardAffliction::new(CardAfflictionKind::Smog, 1))
}

fn player_skill_play_started_this_turn(state: &CombatState) -> bool {
    if state.player.cards_played_this_turn[crate::cards::CardType::Skill.index()] > 0 {
        return true;
    }
    state.player.play.iter().any(|uid| {
        let idx = (uid.0.get() as usize).saturating_sub(1);
        state
            .cards
            .get(idx)
            .is_some_and(|c| c.card_type == crate::cards::CardType::Skill)
    })
}

pub fn smoggy_after_card_played(
    state: &mut CombatState,
    played_card_type: Option<crate::cards::CardType>,
) {
    if played_card_type != Some(crate::cards::CardType::Skill) {
        return;
    }
    if !smoggy_active(state) {
        return;
    }
    crate::event_log::flash_player_power(state, PowerKind::Smoggy);
    let uids = all_player_card_uids(state);
    for uid in uids {
        smog_afflict_if_unafflicted_skill(state, uid);
    }
}

pub fn smoggy_after_card_entered_combat(
    state: &mut CombatState,
    card_uid: CardUid,
) -> EffectResult {
    if !smoggy_active(state) || !player_skill_play_started_this_turn(state) {
        return EffectResult::NotImplemented;
    }
    if smog_afflict_if_unafflicted_skill(state, card_uid) {
        EffectResult::Resolved
    } else {
        EffectResult::NotImplemented
    }
}

pub fn smoggy_after_side_turn_end(state: &mut CombatState) {
    use crate::card_afflictions::{CardAffliction, CardAfflictionKind};
    if !smoggy_active(state) {
        return;
    }
    let uids = all_player_card_uids(state);
    for uid in uids {
        let idx = (uid.0.get() as usize).saturating_sub(1);
        let Some(card) = state.cards.get_mut(idx) else {
            continue;
        };
        if matches!(
            card.affliction,
            Some(CardAffliction {
                kind: CardAfflictionKind::Smog,
                ..
            })
        ) {
            let _ = card.clear_affliction();
        }
    }
}

// ---------------------------------------------------------------------------
// Test-support: clear all registries (for nextest's process-global state)
// ---------------------------------------------------------------------------

#[cfg(test)]
pub(crate) fn clear_all_for_test() {
    if let Some(lock) = REGISTRY_AFTER_APPLIED_POWER.get() {
        lock.write().unwrap().clear();
    }
    if let Some(lock) = REGISTRY_AFTER_CARD_ENTERED_COMBAT_POWER.get() {
        lock.write().unwrap().clear();
    }
    if let Some(lock) = REGISTRY_AFTER_REMOVED_POWER.get() {
        lock.write().unwrap().clear();
    }
    if let Some(lock) = REGISTRY_AFTER_DAMAGE_RECEIVED_POWER.get() {
        lock.write().unwrap().clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dummy_applied(
        _state: &mut CombatState,
        _owner: CreatureUid,
        _applier: Option<CreatureUid>,
    ) -> EffectResult {
        EffectResult::Resolved
    }
    fn dummy_card_entered(
        _state: &mut CombatState,
        _owner: CreatureUid,
        _card_uid: CardUid,
    ) -> EffectResult {
        EffectResult::Resolved
    }
    fn dummy_removed(_state: &mut CombatState, _old_owner: CreatureUid) -> EffectResult {
        EffectResult::Resolved
    }

    #[test]
    fn registries_start_empty() {
        clear_all_for_test();
        assert!(is_empty_after_applied_power());
        assert!(is_empty_after_card_entered_combat_power());
        assert!(is_empty_after_removed_power());
    }

    #[test]
    fn register_then_lookup_round_trips() {
        clear_all_for_test();
        register_after_applied_for_power(PowerKind::Tainted, dummy_applied);
        register_after_card_entered_combat_for_power(PowerKind::Tainted, dummy_card_entered);
        register_after_removed_for_power(PowerKind::Tainted, dummy_removed);

        assert!(!is_empty_after_applied_power());
        assert!(!is_empty_after_card_entered_combat_power());
        assert!(!is_empty_after_removed_power());

        assert!(lookup_after_applied_for_power(PowerKind::Tainted).is_some());
        assert!(lookup_after_card_entered_combat_for_power(PowerKind::Tainted).is_some());
        assert!(lookup_after_removed_for_power(PowerKind::Tainted).is_some());

        // Unregistered kind returns None.
        assert!(lookup_after_applied_for_power(PowerKind::WitheringPresence).is_none());

        clear_all_for_test();
    }

    #[test]
    fn register_overwrites_per_kind() {
        clear_all_for_test();
        fn other(_: &mut CombatState, _: CreatureUid, _: Option<CreatureUid>) -> EffectResult {
            EffectResult::NotImplemented
        }
        register_after_applied_for_power(PowerKind::Tainted, dummy_applied);
        register_after_applied_for_power(PowerKind::Tainted, other);
        let handler = lookup_after_applied_for_power(PowerKind::Tainted).unwrap();
        // Can't compare fn pointers in stable Rust reliably; verify via
        // behavior (the second registration's body returns NotImplemented).
        let mut state = CombatState::default();
        let result = handler(&mut state, CreatureUid::new(1).unwrap(), None);
        assert_eq!(result, EffectResult::NotImplemented);
        clear_all_for_test();
    }


    use crate::card_afflictions::{CardAffliction, CardAfflictionKind};
    use crate::cards::{Card, CardType};
    use crate::CardUid;

    /// Push a card at `uid` (the arena is indexed by `uid - 1`) into the draw
    /// pile and return its uid.
    fn push_card(state: &mut CombatState, uid: u32, card_type: CardType) -> CardUid {
        let uid = CardUid::new(uid).unwrap();
        state.cards.push(Card {
            uid,
            card_type,
            ..Card::pod_defaults()
        });
        state.player.draw.push(uid);
        uid
    }

    fn give_player_smoggy(state: &mut CombatState) {
        let id = std::num::NonZeroU32::new(
            state
                .powers
                .iter()
                .map(|p| p.id.get())
                .max()
                .map_or(1, |m| m + 1),
        )
        .unwrap();
        state.powers.push(crate::Power {
            id,
            kind: PowerKind::Smoggy,
            amount: 1,
            counter: 0,
            applier: None,
            skip_next_tick: false,
        });
        state.player.powers.push(crate::PowerUid(id));
    }

    fn is_smog(state: &CombatState, uid: CardUid) -> bool {
        matches!(
            state.cards[uid.0.get() as usize - 1].affliction,
            Some(CardAffliction {
                kind: CardAfflictionKind::Smog,
                ..
            })
        )
    }

    #[test]
    fn smoggy_skill_play_afflicts_skills_but_not_attacks() {
        let mut state = CombatState::default();
        give_player_smoggy(&mut state);
        let skill_a = push_card(&mut state, 1, CardType::Skill);
        let skill_b = push_card(&mut state, 2, CardType::Skill);
        let attack = push_card(&mut state, 3, CardType::Attack);
        let power = push_card(&mut state, 4, CardType::Power);

        // Drive the real bus, not the helper, so the `dispatch_after_card_played`
        // wiring is covered too.
        crate::hooks::dispatch_after_card_played(
            &mut state,
            &crate::hooks::CardCtx {
                card_uid: Some(skill_a),
                card_type: Some(CardType::Skill),
                ..crate::hooks::CardCtx::default()
            },
        );

        assert!(is_smog(&state, skill_a), "the played Skill is smogged too");
        assert!(is_smog(&state, skill_b), "every other Skill is smogged");
        assert!(
            state.cards[attack.0.get() as usize - 1]
                .affliction
                .is_none(),
            "Attacks are not Skills — no Smog"
        );
        assert!(
            state.cards[power.0.get() as usize - 1].affliction.is_none(),
            "Powers are not Skills — no Smog"
        );
    }

    #[test]
    fn smoggy_attack_play_afflicts_nothing() {
        let mut state = CombatState::default();
        give_player_smoggy(&mut state);
        let skill = push_card(&mut state, 1, CardType::Skill);
        let attack = push_card(&mut state, 2, CardType::Attack);

        crate::hooks::dispatch_after_card_played(
            &mut state,
            &crate::hooks::CardCtx {
                card_uid: Some(attack),
                card_type: Some(CardType::Attack),
                ..crate::hooks::CardCtx::default()
            },
        );

        assert!(
            state.cards[skill.0.get() as usize - 1].affliction.is_none(),
            "an Attack play must not trigger the Smog spread"
        );
    }

    #[test]
    fn smoggy_spread_covers_every_pile() {
        let mut state = CombatState::default();
        give_player_smoggy(&mut state);
        // push_card seeds the draw pile; relocate one card into each other pile.
        let draw = push_card(&mut state, 1, CardType::Skill);
        let hand = push_card(&mut state, 2, CardType::Skill);
        let discard = push_card(&mut state, 3, CardType::Skill);
        let exhaust = push_card(&mut state, 4, CardType::Skill);
        let play = push_card(&mut state, 5, CardType::Skill);
        state.player.draw.retain(|u| *u == draw);
        state.player.hand.push(hand);
        state.player.discard.push(discard);
        state.player.exhaust.push(exhaust);
        state.player.play.push(play);

        smoggy_after_card_played(&mut state, Some(CardType::Skill));

        for uid in [draw, hand, discard, exhaust, play] {
            assert!(is_smog(&state, uid), "card {uid:?} must be smogged");
        }
    }

    #[test]
    fn smoggy_skips_already_afflicted_cards() {
        let mut state = CombatState::default();
        give_player_smoggy(&mut state);
        let bound = push_card(&mut state, 1, CardType::Skill);
        state.cards[0].affliction = Some(CardAffliction::new(CardAfflictionKind::Bound, 2));
        let plain = push_card(&mut state, 2, CardType::Skill);

        smoggy_after_card_played(&mut state, Some(CardType::Skill));

        assert!(
            matches!(
                state.cards[bound.0.get() as usize - 1].affliction,
                Some(CardAffliction {
                    kind: CardAfflictionKind::Bound,
                    stacks: 2,
                    ..
                })
            ),
            "an already-afflicted card keeps its original affliction"
        );
        assert!(is_smog(&state, plain));
    }

    #[test]
    fn smoggy_should_play_blocks_smogged_card_only_while_power_is_held() {
        let mut state = CombatState::default();
        let uid = push_card(&mut state, 1, CardType::Skill);
        state.cards[0].affliction = Some(CardAffliction::new(CardAfflictionKind::Smog, 1));
        let smogged = state.cards[uid.0.get() as usize - 1];

        assert!(
            !crate::combat_loop::player_should_play_blocked(&state, &smogged),
            "no SmoggyPower ⇒ a Smog-marked card is still playable"
        );

        give_player_smoggy(&mut state);
        assert!(
            crate::combat_loop::player_should_play_blocked(&state, &smogged),
            "SmoggyPower + Smog affliction ⇒ BlockedByHook"
        );

        // An unafflicted card in the same state stays playable.
        let clean = push_card(&mut state, 2, CardType::Skill);
        let clean_card = state.cards[clean.0.get() as usize - 1];
        assert!(
            !crate::combat_loop::player_should_play_blocked(&state, &clean_card),
            "SmoggyPower alone must not block an unafflicted card"
        );
    }

    #[test]
    fn smoggy_after_card_entered_combat_gated_on_a_skill_play_this_turn() {
        clear_all_for_test();
        let mut state = CombatState::default();
        give_player_smoggy(&mut state);
        let early = push_card(&mut state, 1, CardType::Skill);

        // No Skill played yet this turn → the fresh card stays clean.
        let _ = dispatch_after_card_entered_combat_on_monster_powers(&mut state, early);
        assert!(
            state.cards[early.0.get() as usize - 1].affliction.is_none(),
            "no Skill play started this turn ⇒ no Smog on entry"
        );

        // A finished Skill play this turn arms the hook.
        state.player.cards_played_this_turn[CardType::Skill.index()] = 1;
        let late = push_card(&mut state, 2, CardType::Skill);
        let late_attack = push_card(&mut state, 3, CardType::Attack);
        let _ = dispatch_after_card_entered_combat_on_monster_powers(&mut state, late);
        let _ = dispatch_after_card_entered_combat_on_monster_powers(&mut state, late_attack);

        assert!(
            is_smog(&state, late),
            "a Skill entering after this turn's Skill play is smogged"
        );
        assert!(
            state.cards[late_attack.0.get() as usize - 1]
                .affliction
                .is_none(),
            "a non-Skill entering combat is never smogged"
        );
    }

    /// The `CardPlaysStarted` predicate counts STARTED plays, so a Skill whose
    /// own `OnPlay` generates a card (the generator is still in the Play pile)
    /// already arms the entered-combat hook.
    #[test]
    fn smoggy_after_card_entered_combat_sees_an_in_flight_skill_play() {
        clear_all_for_test();
        let mut state = CombatState::default();
        give_player_smoggy(&mut state);
        // In-flight Skill: moved Hand→Play by `play_card` before its dispatch,
        // with the per-turn finished-play buckets still at zero.
        let in_flight = push_card(&mut state, 1, CardType::Skill);
        state.player.draw.retain(|u| *u != in_flight);
        state.player.play.push(in_flight);

        let generated = push_card(&mut state, 2, CardType::Skill);
        let _ = dispatch_after_card_entered_combat_on_monster_powers(&mut state, generated);

        assert!(
            is_smog(&state, generated),
            "an in-flight Skill play counts as started (C# CardPlaysStarted)"
        );
    }

    #[test]
    fn smoggy_side_turn_end_clears_only_smog() {
        let mut state = CombatState::default();
        give_player_smoggy(&mut state);
        let smogged = push_card(&mut state, 1, CardType::Skill);
        let bound = push_card(&mut state, 2, CardType::Skill);
        state.cards[1].affliction = Some(CardAffliction::new(CardAfflictionKind::Bound, 2));

        smoggy_after_card_played(&mut state, Some(CardType::Skill));
        assert!(is_smog(&state, smogged));

        smoggy_after_side_turn_end(&mut state);

        assert!(
            state.cards[smogged.0.get() as usize - 1]
                .affliction
                .is_none(),
            "side-turn end clears the Smog affliction"
        );
        assert!(
            matches!(
                state.cards[bound.0.get() as usize - 1].affliction,
                Some(CardAffliction {
                    kind: CardAfflictionKind::Bound,
                    ..
                })
            ),
            "a non-Smog affliction survives the Smoggy clear"
        );
        // …and the card is playable again next turn.
        let card = state.cards[smogged.0.get() as usize - 1];
        assert!(!crate::combat_loop::player_should_play_blocked(
            &state, &card
        ));
    }

    /// Without SmoggyPower none of the three reactive legs do anything.
    #[test]
    fn smoggy_legs_are_inert_without_the_power() {
        clear_all_for_test();
        let mut state = CombatState::default();
        let skill = push_card(&mut state, 1, CardType::Skill);
        state.player.cards_played_this_turn[CardType::Skill.index()] = 1;

        smoggy_after_card_played(&mut state, Some(CardType::Skill));
        let _ = dispatch_after_card_entered_combat_on_monster_powers(&mut state, skill);

        assert!(
            state.cards[skill.0.get() as usize - 1].affliction.is_none(),
            "no SmoggyPower ⇒ no Smog anywhere"
        );
    }
}
