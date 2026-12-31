//! Phase 3 turn-state-machine entry points. Mirrors
//! `sts2-rl-agent@01c094d:sts2_env/core/combat.py` lifecycle functions.
//!
//! P3-1 (this file initial; bead sts2-rs-ypr): `start_combat` —
//! resets combat scalars, fires `before_combat_start` once, rolls the
//! initial intent for each enemy, advances phase `Setup` -> `PlayerTurnStart`.
//!
//! P3-2 (bead sts2-rs-9l9): `start_player_turn` — clears per-turn
//! event lists, fires `before_side_turn_start(PLAYER)`, clears block
//! (round > 1) + fires `after_block_cleared`, resets / accumulates
//! energy via `should_reset_energy` + `modify_max_energy`, draws the
//! base hand (mediated by `modify_hand_draw` + opening-innate sort
//! on round 1), fires `after_energy_reset`, fires
//! `after_side_turn_start(PLAYER)`, then advances
//! `PlayerTurnStart` -> `PlayerPlayPhase`.
//!
//! Subsequent P3-3..P3-8 beads extend this module with the end-turn
//! pipeline, enemy turn execution, and `check_combat_end`.

use crate::cards::{self, PileKind, TargetType, VarKey};
use crate::hooks::{
    self, CardCtx, CombatLifecycleCtx, CreatureRef, DamageCtx, HandDrawCtx, HpLostCtx,
    MaxEnergyCtx, TurnSideCtx, ValueProps,
};
use crate::monsters::Intent;
use crate::relic_effects::channels::{
    dispatch_if_live, fold_if_live, relic_channel_live, relic_guarded_channel_live, GuardedChannel,
    PlannedChannel,
};
use crate::{CombatPhase, CombatState, CreatureUid, DotNetRng, Side, StepResult};

/// Append a play to the combat-scoped UI play-log when recording is enabled.
/// No-op (and no allocation) when the flag is off, so headless / parity /
/// MCTS-rollout paths are unaffected. See [`crate::PlayLogEntry`].
pub(crate) fn record_play_into(
    te: &mut crate::TurnEvents,
    card_id: crate::cards::CardId,
    upgraded: bool,
    energy_spent: i32,
    auto_played: bool,
    target: Option<u8>,
) {
    if !te.record_card_play_log {
        return;
    }
    te.card_play_log.push(crate::PlayLogEntry {
        card_id,
        upgraded,
        energy_spent,
        auto_played,
        target,
    });
}

fn player_power_uids_of_kind(
    state: &CombatState,
    kind: crate::powers::PowerKind,
) -> smallvec::SmallVec<[crate::PowerUid; 2]> {
    if !crate::hooks::power_kind_live(state, kind) {
        return smallvec::SmallVec::new();
    }
    state
        .player_power_uids()
        .into_iter()
        .filter(|uid| state.powers.iter().any(|p| p.id == uid.0 && p.kind == kind))
        .collect()
}

fn void_form_uids(state: &CombatState) -> smallvec::SmallVec<[crate::PowerUid; 2]> {
    player_power_uids_of_kind(state, crate::powers::PowerKind::VoidForm)
}

/// Sloth counts each play, including replays, before its effect can start
/// another card. Resuming a suspended play does not start a new one.
fn count_card_play_start(state: &mut CombatState) {
    state.player.card_plays_started_this_turn =
        state.player.card_plays_started_this_turn.saturating_add(1);
}

/// Charge one first-in-series card play against every live player EchoForm
/// instance, so the tally rides `Power::counter` and therefore survives a
/// wire round trip.
///
/// `PlayerCombatState::cards_first_in_series_this_turn` does NOT cross
/// `state_to_dict` / `state_from_dict` — both PyO3 constructors default it to
/// 0. A mirror rebuilt from a wire read 0 for the rest of the turn, so
/// EchoForm's `num >= Amount` gate never closed and it echoed EVERY card
/// played after a reconcile: seed 1003's Cold Snap and Strike each landed
/// twice for 6 against TheObscura on the DLL arm (GH #368.1, found with
/// `damage_trace`). Same defect shape as MakeItSo (`skills_played_this_turn`,
/// bead `sts2-rs-j9x8`) and VoidForm (GH #363) — this is the third instance.
///
/// The world producer does not emit a `counter` for EchoForm, so
/// `combat_mirror::_undisclosed_power_counters` lists it and the transplant
/// carries the mirror's accumulation forward. That is what makes the counter
/// durable where the plain field was not.
fn bump_echo_form_series_tally(state: &mut CombatState) {
    for uid in player_power_uids_of_kind(state, crate::powers::PowerKind::EchoForm) {
        if let Some(p) = state.powers.get_mut_by_id(uid.0) {
            p.counter = p.counter.saturating_add(1);
        }
    }
}

/// Zero every live player EchoForm instance's per-turn tally, alongside the
/// plain-field reset at side-turn start.
fn reset_echo_form_series_tally(state: &mut CombatState) {
    for uid in player_power_uids_of_kind(state, crate::powers::PowerKind::EchoForm) {
        if let Some(p) = state.powers.get_mut_by_id(uid.0) {
            p.counter = 0;
        }
    }
}

#[must_use]
pub fn echo_form_first_in_series_this_turn(state: &CombatState) -> u32 {
    let carried = player_power_uids_of_kind(state, crate::powers::PowerKind::EchoForm)
        .into_iter()
        .filter_map(|uid| state.powers.get_by_id(uid.0).map(|p| p.counter))
        .max()
        .unwrap_or(0);
    state
        .player
        .cards_first_in_series_this_turn
        .max(u32::try_from(carried.max(0)).unwrap_or(0))
}

/// Charge one card-play series against every live player VoidForm instance.
/// Called once per hand play, after the final replay resolves its choices.
fn bump_void_form_play_tally(state: &mut CombatState) {
    for uid in void_form_uids(state) {
        if let Some(p) = state.powers.get_mut_by_id(uid.0) {
            // `void_form_uids` already filtered to the player's own instances,
            // so the ownership predicate is satisfied by construction.
            p.counter = crate::powers::regent::void_form_increment_on_play(p.counter, true);
        }
    }
}

fn reset_void_form_play_tally(state: &mut CombatState) {
    for uid in void_form_uids(state) {
        if let Some(p) = state.powers.get_mut_by_id(uid.0) {
            p.counter = crate::powers::regent::void_form_reset_on_turn_start(p.counter, true);
        }
    }
}

#[must_use]
pub fn void_form_cards_played_this_turn(state: &CombatState) -> i32 {
    void_form_uids(state)
        .into_iter()
        .filter_map(|uid| state.powers.get_by_id(uid.0).map(|p| p.counter))
        .max()
        .unwrap_or(0)
}

/// Vanilla starter draw count. Mirrors Python's `BASE_DRAW = 5` at
/// `sts2-rl-agent@01c094d:sts2_env/core/constants.py:5`.
pub const BASE_DRAW: i32 = 5;

pub const BASE_MAX_ENERGY: i32 = 3;

// Hot-path presence gates (perf): `state.powers.present_kinds()` is a
// documented SUPERSET of every live power's kind, so a `contains` miss
// provably means "no live power of that kind" and the guarded walk can be
// skipped bit-identically (the walk is a pure read that would find nothing).
// Single-kind gates use `PowerKindSet::contains` — a one-word test — rather
// than an `intersects` against a one-kind mask; see the `PowerKindSet` docs
// in lib.rs.

/// Initialize combat scalars + fire `before_combat_start` + roll initial
/// enemy intents + advance phase from `Setup` to `PlayerTurnStart`.
///
/// Mirrors Python's `start_combat` at
/// `sts2-rl-agent@01c094d:sts2_env/core/combat.py:632-662`.
///
/// **Pipeline order** (locked by the Python source-of-truth):
///   1. Combat-end short-circuit. If `state.is_over` is already set,
///      return the matching [`StepResult`] immediately — no scalar
///      reset, no hook fire, no intent roll. P3-8 (sts2-rs-qct) lands
///      the full `check_combat_end` helper that this short-circuit
///      consumes; for now, `is_over` is the only condition.
///   2. Reset combat scalars to start-of-combat defaults
///      (`round=1`, `side=Player`, `energy=0`, `stars=0`,
///      `player.stars=0`).
///   3. Clear per-combat / per-turn event state. Python clears six
///      separate event lists at combat.py:644-650
///      (`_pending_retain_count`, `_damage_events_this_turn`,
///      `_damage_events_combat`, `_draw_events_this_turn`,
///      `_stars_gained_this_turn`, `_generated_cards_combat`,
///      `_played_cards_this_turn`, `_played_cards_combat`,
///      `extra_card_rewards`). At this pin those structures are
///      collapsed into a single placeholder POD `combat_log:
///      TurnEvents`; resetting via `Default::default()` is the
///      structural equivalent. Phase 6 splits these out into per-list
///      fields and this fn updates accordingly.
///   4. Fire `before_combat_start` on every listener (powers-then-relics,
///      iter order matching Python's `combat.all_creatures` walk).
///   5. For each enemy: roll the initial intent via
///      `MonsterKind::roll_intent(rng, creature.intent_history)`.
///      Mirrors Python's `for enemy in self.alive_enemies: ai = ...;
///      ai.roll_move(self.rng)` at combat.py:660. For a freshly-
///      constructed `Creature`, `intent_history` is the
///      `IntentHistory::default()` produced by `Creature`'s field
///      defaulting (no prior moves) — equivalent to a freshly-
///      constructed `MonsterAI`. Bead sts2-rs-o7r (P3-stretch) reads
///      the persisted slot rather than a local `default()` so any
///      pre-seeded history is honored.
///   6. Advance phase `Setup` -> `PlayerTurnStart` and return
///      [`StepResult::Advanced`]. The caller drives
///      [`start_player_turn`] next — the engine is caller-stepped,
///      not tail-called.
///
/// **Out of scope for P3-1:**
///   * Player turn-start hooks (P3-2 territory).
///   * Card draw / shuffle (lifted from existing `cards` primitives by P3-2).
///   * Lagavulin sleeping exemption / `Sleep` intent (Phase 5 monster DSL).
///   * Per-combat-state reset like `combat.combat_player_states[*].creature.combat_state = self`
///     (combat.py:652-654) — at this Rust pin we don't track
///     creature-back-references; the relationship is stored in the
///     `enemy_uids` `SmallVec` only.
pub fn start_combat(state: &mut CombatState) -> StepResult {
    // Step 1: combat-end short-circuit. If a previous step already
    // resolved combat (e.g. all enemies dead before start_combat is
    // called — defensive only; the canonical caller invokes us with
    // is_over=false), return the matching StepResult immediately.
    if state.is_over {
        return if state.player_won {
            StepResult::CombatWon
        } else {
            StepResult::CombatLost
        };
    }

    // Step 2: reset combat scalars to start-of-combat defaults.
    // Python's CombatState.__init__ sets round_number=1; the
    // VTHIN-1 fixture overrides round=0 because that fixture skips
    // start_combat entirely. The start_combat path itself sets
    // round=1 unconditionally.
    state.round = 1;
    state.side = Side::Player;
    state.player.energy = 0;
    state.player.stars = 0;
    // bead sts2-rs-ob7h: reset per-combat energy-wasted counter so
    // [`evaluate_in_progress`]'s lightspeed energy-penalty term reads
    // a clean baseline for each new combat.
    state.energy_wasted = 0;
    // bead sts2-rs-o05r: sister reset for the cards-drawn counter.
    state.cards_drawn = 0;

    // Bead `sts2-rs-wlbg`: initial draw-pile shuffle. Mirrors Python's
    // `self.rng.shuffle(state.draw)` inside `_reset_player_combat_state`
    // at `sts2-rl-agent@01c094d:sts2_env/core/combat.py:615`. Without
    // this call every fixture-replay served its deck in TOML-list order
    // (same opening hand across all seeds). `crate::cards::shuffle`
    // respects `pinned_top`/`pinned_bottom` — irrelevant at this point
    // (those collections start empty) but keeps the canonical entry
    // point. Determinism is preserved: identical seeds yield identical
    // draw orderings.
    crate::cards::shuffle(&mut state.player, &mut state.run_rng.shuffle);

    if state.player.creature_uid.is_none() {
        let _ = state.init_player_creature();
    }

    // Step 3: clear per-combat / per-turn event state. At this pin
    // `combat_log: TurnEvents` is a placeholder POD; resetting to
    // default is a structural no-op. Phase 6 splits the eight Python
    // event lists into separate fields and this assignment becomes
    // multi-line.
    state.combat_log = crate::TurnEvents::default();
    // The reset above also clears the event log's opt-in flag, so re-assert it
    // for the ONE caller that cannot re-arm per combat: `STS2_COMBAT_LOG=1`.
    // Without this the env switch would print the first combat of a process
    // and nothing after it. In-process callers (workbench / PyO3) re-arm each
    // combat themselves, exactly as they already do for `card_play_log`.
    if crate::event_log::forced_by_env() {
        state.combat_log.event_log.set_recording(true);
    }
    // Bead `sts2-rs-8h2q`: clear the per-combat generated-cards tally.
    // Mirrors Python's `_generated_cards_combat = []` at
    // `sts2-rl-agent@01c094d:sts2_env/core/combat.py:647`. Consumed by
    // `Supermassive` (`cards/regent.py:578`) via
    // `CombatState::count_player_generated_cards_this_combat`.
    state.player.generated_cards_this_combat = 0;
    state.player.sly_this_combat.clear();

    if state.player.character == Some(crate::potions::CharacterId::Defect) {
        state.player.orbs = crate::orbs::OrbSlots::with_default_capacity();
    }

    // Step 4: fire before_combat_start on every listener (powers,
    // then relics — matching Python's `combat.all_creatures` walk
    // ordered primary_player → allies → enemies for powers, plus
    // primary_player relics). Phase 2 has no active
    // before_combat_start listeners; the dispatcher walks all
    // listeners but every per-listener fn is a no-op default.
    hooks::dispatch_before_combat_start(state, &CombatLifecycleCtx::default());
    // VitalSpark (Infested Prism) `BeforeCombatStart`: taint every player Skill
    // card (bead `…wb8lk.4`). Dedicated pass because the generic
    // `before_combat_start` channel is read-only (`&CombatState`) and VitalSpark
    // must MUTATE cards. Fired here, after the read-only dispatch, so the deck is
    // shuffled-and-present (Step 2 above) and any other before-combat listeners
    // have run.
    crate::monster_power_effects::vital_spark_before_combat_start(state);
    // Bead `sts2-rs-j87`: parallel relic-effects bus drain. The
    // `hooks::*` registry above carries the legacy power+relic
    // walk; the `relic_effects::*` channel carries the per-relic
    // listener bodies registered by `sts2-content`'s P7 pool beads.
    // Both must fire so future retrofits (bead `sts2-rs-01o`) light up.
    let _ = crate::relic_effects::dispatch_before_combat_start(state);
    // Co-op: every teammate's own combat start, seated — their deck shuffle,
    // fresh log and orb slots, then their relics' `BeforeCombatStart`.
    crate::coop::each_teammate(state, |state| {
        state.player.energy = 0;
        state.player.stars = 0;
        crate::cards::shuffle(&mut state.player, &mut state.run_rng.shuffle);
        state.combat_log = crate::TurnEvents::default();
        state.player.generated_cards_this_combat = 0;
        state.player.sly_this_combat.clear();
        if state.player.character == Some(crate::potions::CharacterId::Defect) {
            state.player.orbs = crate::orbs::OrbSlots::with_default_capacity();
        }
        let _ = crate::relic_effects::dispatch_before_combat_start(state);
    });

    // Step 5: roll initial intent for each enemy. We collect the
    // enemy UIDs into a fixed SmallVec first to release the immutable
    // borrow on `state.enemy_uids` before mutating `state.creatures`
    // and `state.rng` inside the loop. Iteration order matches
    // `enemy_uids` (which Python's `_iter_power_listeners` and
    // `combat.all_creatures` also respect).
    let enemy_uids: smallvec::SmallVec<[crate::CreatureUid; 8]> =
        state.enemy_uids.iter().copied().collect();
    for uid in enemy_uids {
        // Look up creature by UID. enemy_uids is canonically a
        // strict subset of state.creatures' ids; if the lookup
        // fails it indicates a caller-side construction bug.
        let creature_idx = state
            .creatures
            .iter()
            .position(|c| c.id == uid.0)
            .expect("enemy_uid must resolve to a Creature in state.creatures");
        // Bead sts2-rs-8ao (BR-VI): when a `MonsterAi` is attached
        // (DSL-driven enemies like Nibbit), the per-turn intent is
        // determined by `ai.current_move().intents.first()` — the
        // hand-rolled `kind.roll_intent` arm is a placeholder that
        // would yield the wrong value for any monster whose intent
        // varies across moves. Prefer the AI's first-move intent
        // whenever it exists; otherwise fall through to the legacy
        // `MonsterKind` rolls (Cultist / JawWorm / AcidSlimeS /
        // GreenLouse / Sentry — none of which carry an `ai` today).
        let intent = if state.creatures[creature_idx].ai.is_some() {
            let owner_uid = CreatureUid(state.creatures[creature_idx].id);
            let mut ai = state.creatures[creature_idx]
                .ai
                .take()
                .expect("just checked is_some");
            ai.set_owner(owner_uid);
            let mut local_rng =
                core::mem::replace(&mut state.run_rng.monster_ai, DotNetRng::placeholder());
            ai.resolve_initial_move_with_combat(&mut local_rng, state);
            state.run_rng.monster_ai = local_rng;
            let intent = ai.current_move().intents.first().copied();
            state.creatures[creature_idx].ai = Some(ai);
            intent
        } else {
            let kind = state.creatures[creature_idx]
                .species
                .expect("enemy creature must carry a species (bead sts2-rs-a19m)");
            // Bead sts2-rs-o7r (P3-stretch): read the persisted
            // `intent_history` slot rather than constructing a fresh
            // default. For the canonical `start_combat` entry this
            // is observably the same (the slot is
            // `IntentHistory::default()` because no prior turn ran),
            // but it preserves any pre-seeded history a recorder /
            // fixture might inject.
            let history = state.creatures[creature_idx].intent_history;
            Some(kind.roll_intent(&mut state.run_rng.monster_ai, history))
        };
        state.creatures[creature_idx].intent = intent;

        state.creatures[creature_idx].block = 0;
    }

    // Step 6: advance phase to PlayerTurnStart. The engine is
    // caller-stepped — [`start_player_turn`] runs on the next
    // call, driven by the StepResult::Advanced returned below.
    state.phase = CombatPhase::PlayerTurnStart;

    StepResult::Advanced
}

/// Step 2 of [`start_player_turn`] for the seated player: clear their
/// per-turn event log, play tallies and latches.
fn reset_seat_for_turn(state: &mut CombatState) {
    // Step 2: clear per-turn event lists. Bead `sts2-rs-xsvp9`:
    // use `reset_per_turn` so the combat-wide
    // `unblocked_damage_received_this_combat` counter (consumed by
    // TearAsunder's `CalculatedHits`) survives the turn boundary.
    state.combat_log.reset_per_turn();
    // Bead `sts2-rs-zlx.3`: reset the per-turn Shiv counter for
    // PhantomBlades. Mirrors the Python `_shiv_played_this_turn = False`
    // reset in `PhantomBladesPower.before_side_turn_start`
    // (`card_play_effects.py:411-413`).
    state.player.shivs_played_this_turn = 0;
    // Bead `sts2-rs-r6l9`: reset the per-turn cards-played bucket
    // counter (Attack / Skill / Power / Curse / Status). Mirrors
    // Python's `_played_cards_this_turn = []` at the top of
    // `_start_player_turn` (`sts2-rl-agent@01c094d:sts2_env/core/
    // combat.py:678`). Read by
    // `CombatState::count_player_cards_played_this_turn` (the analogue
    // of Python's `count_cards_played_this_turn(owner, card_type=...)`).
    state.player.cards_played_this_turn = [0; 5];
    state.player.card_plays_started_this_turn = 0;
    reset_void_form_play_tally(state);
    state.combat_log.prev_round_last_attack_skill_played =
        state.combat_log.last_attack_skill_played.take();
    // Bead `sts2-rs-x646`: reset the per-turn stars-gained tally.
    // Mirrors Python's `_stars_gained_this_turn = []` at the top of
    // `_start_player_turn` (`sts2-rl-agent@01c094d:sts2_env/core/
    // combat.py:677`). Read by
    // `CombatState::count_player_stars_gained_this_turn` (the Rust
    // analogue of `combat.count_stars_gained_this_turn(owner)` —
    // `combat.py:1550-1551`); consumed by `Radiate`
    // (hits = stars gained this turn — `cards/regent.py:L500-504`).
    state.player.stars_gained_this_turn = 0;
    // Bead `sts2-rs-jm6e` (ozy.4-rider): reset the per-turn
    // player-as-dealer powered-hits counter consumed by
    // BeatIntoShape (`sts2-rl-agent@01c094d:sts2_env/cards/
    // regent.py:599-607`). Mirrors Python's
    // `_damage_events_this_turn = []` clear at
    // `sts2-rl-agent@01c094d:sts2_env/core/combat.py:678`.
    state.player.powered_hits_this_turn = 0;
    // Reset the per-target powered-hits tally alongside the combat-wide
    // scalar (BeatIntoShape's strictly-per-target forge multiplier,
    // issue #177).
    state.player.powered_hits_by_target_this_turn.clear();
    // Keep the Vigor-consume snapshot (`ph5mx`) in step with the counter it
    // gates on — a stale previous-turn stamp must never survive into the new
    // turn's first play (sweep seed 5816).
    state.player.powered_hits_at_card_play_start = 0;
    state.player.attack_command_suppressed_this_play = false;
    // Bead `sts2-rs-j9x8`: reset the per-turn Skill counter for
    // MakeItSo's late-effect rider. Mirrors Python's implicit
    // `count_cards_played_this_turn` semantics — the counter rolls
    // over at side-turn start.
    state.player.skills_played_this_turn = 0;
    // Bead `sts2-rs-3guy`: clear the VoidForm-style end-turn-after-play
    // rider at the top of each player turn. The flag is set by handlers
    // that call the Rust analogue of Python's
    // `combat.request_end_turn_after_current_play()` (VoidForm at
    // `sts2-rl-agent@01c094d:sts2_env/cards/regent.py:846`); if a turn
    // started with the flag still high (e.g. a save/load round-trip
    // captured mid-play before the bottom-of-`play_card` consumer), this
    // reset prevents it from prematurely ending the fresh turn.
    state.player.request_end_turn_after_play = false;
    state.player.cards_first_in_series_this_turn = 0;
    // ...and the wire-durable twin of the same tally (GH #368.1). Both are
    // reset here so `echo_form_first_in_series_this_turn`'s max cannot be held
    // up by a stale half.
    reset_echo_form_series_tally(state);
    // Release any stale Vigor command-latch at turn start (bead
    // `sts2-rs-vigor-cmd`): the latch normally clears on Vigor consume, but a
    // turn that ends with un-consumed Vigor (no attack played) must not carry a
    // stale latch into the next turn's first attack.
    state.player.vigor_latch_card = None;
}

pub fn start_player_turn(state: &mut CombatState) -> StepResult {
    // Step 1: combat-end short-circuit.
    if state.is_over {
        return if state.player_won {
            StepResult::CombatWon
        } else {
            StepResult::CombatLost
        };
    }

    debug_assert_eq!(state.phase, CombatPhase::PlayerTurnStart);

    state.side = Side::Player;

    reset_seat_for_turn(state);
    if state.coop.full {
        for ally in 0..state.allies.len() {
            if state.coop.stash.get(ally).is_some() {
                crate::coop::swap_seat(state, ally);
                reset_seat_for_turn(state);
                crate::coop::swap_seat(state, ally);
            }
        }
    }
    state.restore_stomp_costs_for_turn_start();
    state.restore_pinpoint_costs_for_turn_start();
    state.restore_snecko_costs_for_turn_start();
    state.restore_wire_transient_costs_for_turn_start();

    // Step 3: fire before_side_turn_start(PLAYER). The TurnSideCtx is
    // a placeholder POD at this pin — Phase 6 grows it to carry the
    // CombatSide enum (the Rust `Side` value). For now, the dispatcher
    // walks listeners with the default ctx; no Phase-2 listener arm
    // discriminates on side so the no-op default is correct.
    hooks::dispatch_before_side_turn_start(state, &hooks::TurnSideCtx::default());
    // Bead `sts2-rs-j87`: parallel relic-effects bus drain.
    relic_side_dispatch(state, PlannedChannel::BeforeSideTurnStart, |state| {
        let _ = crate::relic_effects::dispatch_before_side_turn_start(state, Side::Player);
    });


    // Step 4: pending-choice deferral. Mirrors Python's
    // `_start_player_turn` lines 681-684 at
    // `sts2-rl-agent@01c094d:sts2_env/core/combat.py` — if a
    // `before_side_turn_start` listener opened a `pending_choice`,
    // we stash a "resume turn-setup" marker and return; the rest of
    // turn-setup (block clear, energy, draw, after-energy hooks)
    // runs in `continue_player_turn_setup` once the choice resolves
    // via `apply(Action::ResolveChoice)` (bead sts2-rs-l2nz).
    if state.pending_choice.is_some() {
        state.pending_turn_setup_resume = true;
        return StepResult::PendingChoice;
    }

    continue_player_turn_setup(state)
}

/// Second half of `_start_player_turn` — runs after any
/// `pending_choice` opened by a `before_side_turn_start` listener
/// has been resolved. Mirrors Python's `_continue_player_turn_setup`
/// at `sts2-rl-agent@01c094d:sts2_env/core/combat.py:686-721`.
///
/// Steps 5-11 of the original `start_player_turn` pipeline: clear
/// block (round > 1) + `after_block_cleared`, energy reset, hand
/// draw, `after_energy_reset`, `after_side_turn_start`, combat-end
/// re-check, advance phase.
///
/// Bead `sts2-rs-l2nz`: extracted so the resume path triggered from
/// `apply(Action::ResolveChoice)` runs the same body.
pub(crate) fn continue_player_turn_setup(state: &mut CombatState) -> StepResult {
    if state.turn_number() > 1 {
        let ctx = hooks::BlockClearedCtx {
            cleared: Some(hooks::CreatureRef::Player),
        };
        // Bead `sts2-rs-d7w6` (1h8q ch.3 wire-up): consult both buses
        // for the `should_clear_block` predicate. Any-false on either
        // bus suppresses the clear (SturdyClamp's relic-bus listener
        // returns false on player-owned). Empty-bus early-out keeps
        // the no-listener fast path lock-free.
        let power_preventer = hooks::block_clear_preventer(state, &ctx);
        let live = relic_guarded_channel_live(state, GuardedChannel::ShouldClearBlock);
        let relic_permit = fold_if_live(state, live, true, |state| {
            crate::relic_effects::dispatch_should_clear_block(state, &ctx)
        });
        if let Some(preventer) = power_preventer {
            hooks::dispatch_after_preventing_block_clear(state, preventer, &ctx);
        } else if relic_permit {
            state.player.block = 0;
            // Every player-block mutation must back-sync the mirror
            // Creature row (see `sync_creature_block_from_player`);
            // without this the turn-start clear left last turn's block
            // on the mirror, and `teardown_player_creature` would
            // flush the stale value back into the player.
            state.sync_creature_block_from_player();
        } else {
            // SturdyClamp is the preventer: cap the retained block to 10 HERE,
            // before CombatManager's later unconditional `AfterBlockCleared`
            // fires HornCleat's turn-2 grant (world 10+14=24 vs the old
            // mirror's grant-then-cap ≡10).
            let _ = crate::relic_effects::sturdy_clamp::after_preventing_block_clear_sturdy_clamp(
                state, &ctx,
            );
        }
        hooks::dispatch_after_block_cleared(state, &ctx);
        // Bead `sts2-rs-1h8q` ch.2: relic-bus mirror. Empty-bus early-out
        // in the dispatcher keeps the no-listener fast path lock-free.
        // SturdyClamp's listener caps block to MAX_RETAINED_BLOCK here.
        if relic_channel_live(state, PlannedChannel::AfterBlockCleared) {
            let _ = crate::relic_effects::dispatch_after_block_cleared(state, &ctx);
        }
    }

    let base_max_i32 = BASE_MAX_ENERGY;
    let max_delta = hooks::dispatch_modify_max_energy(state, &MaxEnergyCtx::default());
    let max_energy_i32 = base_max_i32.saturating_add(max_delta);
    let max_energy_i8 = i8::try_from(max_energy_i32.clamp(0, i32::from(i8::MAX)))
        .expect("max_energy fits in i8 after clamp");
    if hooks::dispatch_should_reset_energy(state, &CombatLifecycleCtx::default()) {
        state.player.energy = max_energy_i32.max(0);
    } else {
        state.player.energy = state.player.energy.saturating_add(max_energy_i32.max(0));
    }
    state.player.max_energy = max_energy_i8;

    hooks::dispatch_after_energy_reset(state, &CombatLifecycleCtx::default());
    // Bead `sts2-rs-j87`: parallel relic-effects bus drain.
    let live = relic_guarded_channel_live(state, GuardedChannel::AfterEnergyReset);
    let _ = dispatch_if_live(
        state,
        live,
        crate::EffectResult::NotImplemented,
        crate::relic_effects::dispatch_after_energy_reset,
    );
    if combat_is_ending(state) {
        let r = check_combat_end(state);
        if !matches!(r, StepResult::Advanced) {
            return r;
        }
    }

    // Step 7: hand draw. modify_hand_draw is an additive chain over
    // BASE_DRAW (Python: `modify_hand_draw(BASE_DRAW, self)` returns
    // base + sum(listener deltas)). Round-1 innate handling sorts
    // innate cards to the front of the draw pile and may grow
    // draw_count up to the innate count.
    let hooks_draw_delta = hooks::dispatch_modify_hand_draw(state, &HandDrawCtx::default());
    if crate::event_log::armed(state) && state.player_power_amount(crate::PowerKind::MindRot) > 0 {
        crate::event_log::flash_player_power(state, crate::PowerKind::MindRot);
    }
    if crate::event_log::armed(state)
        && state.game_version < crate::GameVersion::V0_111_0
        && state.player_power_amount(crate::PowerKind::PaleBlueDot) > 0
    {
        crate::event_log::flash_player_power(state, crate::PowerKind::PaleBlueDot);
    }
    // Bead `sts2-rs-j87`: parallel relic-effects bus fold. The
    // `relic_effects::dispatch_modify_hand_draw` walker transforms
    // the base draw through every registered listener (left-to-right
    // fold over the BTreeMap iteration order); we feed it the
    // hooks-folded base so both registries compose. Until any relic
    // registers on this channel, `dispatch_modify_hand_draw` returns
    // the input unchanged, so the combined delta equals the
    // hooks-only delta (current behaviour).
    let hooks_folded_draw = BASE_DRAW.saturating_add(hooks_draw_delta);
    let live = relic_guarded_channel_live(state, GuardedChannel::ModifyHandDraw);
    let relic_folded_draw = fold_if_live(state, live, hooks_folded_draw, |state| {
        crate::relic_effects::dispatch_modify_hand_draw(state, hooks_folded_draw)
    });
    let draw_count = relic_folded_draw;
    hooks::dispatch_before_hand_draw_powers(state);
    if state.pending_choice.is_some() {
        state.pending_hand_draw_resume = Some(draw_count);
        return StepResult::PendingChoice;
    }
    resume_after_foregone_select(state, draw_count)
}

pub(crate) fn resume_after_foregone_select(state: &mut CombatState, draw_count: i32) -> StepResult {
    // Relic-side `before_hand_draw` channel. Mirrors Python's
    // `before_hand_draw` invocation site in `_start_player_turn` —
    // fires AFTER `modify_hand_draw` folding and BEFORE the actual
    // draw. Toolbox opens a `request_card_choice` here.
    let live = relic_guarded_channel_live(state, GuardedChannel::BeforeHandDraw);
    let _ = dispatch_if_live(
        state,
        live,
        crate::EffectResult::NotImplemented,
        crate::relic_effects::dispatch_before_hand_draw,
    );
    if state.pending_choice.is_some() {
        state.pending_relic_hand_draw_resume = Some(draw_count);
        return StepResult::PendingChoice;
    }
    resume_after_relic_hand_draw_select(state, draw_count)
}

/// The Bolas / ThrummingHatchet copies that return to hand at this turn
/// start: those in a non-hand pile whose `ReturnIfPlayedRound` stamp is
/// `prev_round` (see [`resume_after_relic_hand_draw_select`]).
fn bolas_hatchet_returning(
    state: &CombatState,
    prev_round: i32,
) -> smallvec::SmallVec<[crate::CardUid; 4]> {
    state
        .player
        .draw
        .iter()
        .chain(state.player.discard.iter())
        .chain(state.player.exhaust.iter())
        .chain(state.player.play.iter())
        .copied()
        .filter(|uid| {
            let idx = uid.0.get() as usize - 1;
            state.cards.get(idx).is_some_and(|card| {
                matches!(
                    card.card_id,
                    cards::CardId::Bolas | cards::CardId::ThrummingHatchet
                ) && card.combat_var(VarKey::ReturnIfPlayedRound) == prev_round
            })
        })
        .collect()
}

/// The post-relic-`before_hand_draw` tail of [`resume_after_foregone_select`]
/// (Bolas/ThrummingHatchet returns, Howl/Bombardment auto-play,
/// DrumOfBattle-late exhaust, the natural hand draw, then
/// `finish_player_turn_setup`). Split out for GH #369 so a relic select opened
/// in the relic channel — Toolbox today — suspends the natural draw the same
/// way `ForegoneConclusionPower`'s does one stage earlier.
///
/// Re-entry MUST start AFTER `dispatch_before_hand_draw` so the relic channel
/// does not re-fire. Toolbox's own per-combat latch (its `Relic.counter`)
/// would absorb a second call, but Bolas/ThrummingHatchet returns and the
/// natural draw would not.
pub(crate) fn resume_after_relic_hand_draw_select(
    state: &mut CombatState,
    mut draw_count: i32,
) -> StepResult {
    let prev_round = if state.game_version >= crate::GameVersion::V0_111_0 {
        i32::from(state.turn_number()).saturating_sub(1)
    } else {
        i32::from(state.round).saturating_sub(1)
    };
    // Fast absence gate (perf 2026-07-04, Melancholy pattern): the pile scan
    // below only matches cards whose `card_id` is Bolas / ThrummingHatchet.
    // The card arena is append-only for the whole combat and no in-combat
    // path mutates `card_id` in place, so "neither id anywhere in the arena"
    // proves the four-pile filter walk collects nothing — skipping it is
    // bit-identical (no RNG, no hooks fire from an empty collect). The
    // arena answers it from its presence bits (J02).
    if prev_round >= 1 {
        if state.cards.holds_id(cards::CardId::Bolas)
            || state.cards.holds_id(cards::CardId::ThrummingHatchet)
        {
            for uid in bolas_hatchet_returning(state, prev_round) {
                state.move_card_to_hand(uid);
            }
        } else {
            // Debug shadow: the skipped collect really is empty.
            debug_assert!(
                bolas_hatchet_returning(state, prev_round).is_empty(),
                "J02 presence gate skipped the Bolas / ThrummingHatchet return, \
                 but a copy would return"
            );
        }
    }
    if state.turn_number() == 1 {
        let bottom_uids: smallvec::SmallVec<[crate::CardUid; 4]> = state
            .player
            .draw
            .iter()
            .copied()
            .filter(|uid| {
                state
                    .cards
                    .get(uid.0.get() as usize - 1)
                    .is_some_and(|c| c.has_enchantment(crate::cards::EnchantmentId::Imbued))
            })
            .collect();
        for uid in &bottom_uids {
            if let Some(pos) = state.player.draw.iter().position(|u| u == uid) {
                state.player.draw.remove(pos);
                state.player.draw.push(*uid);
            }
        }
        let innate_uids: smallvec::SmallVec<[crate::CardUid; 8]> = state
            .player
            .draw
            .iter()
            .copied()
            .filter(|uid| {
                let idx = uid.0.get() as usize - 1;
                !bottom_uids.contains(uid)
                    && state
                        .cards
                        .get(idx)
                        .is_some_and(crate::card_effects::card_innate_inst)
            })
            .collect();
        for uid in &innate_uids {
            if let Some(pos) = state.player.draw.iter().position(|u| u == uid) {
                state.player.draw.remove(pos);
                state.player.draw.insert(0, *uid);
                cards::pin_top(&mut state.player, *uid);
            }
        }
        let innate_count = i32::try_from(innate_uids.len()).unwrap_or(i32::MAX);
        draw_count = draw_count
            .max(0)
            .max(innate_count)
            .min(crate::cards::HAND_LIMIT as i32);
    }
    // Bead `sts2-rs-jlc` (n3w-b): route through
    // `CombatState::draw_into_hand` so the `after_shuffle` relic-bus
    // channel fires once per auto-reshuffle the draw triggers.
    let _moved = state.draw_into_hand(draw_count);
    if let Some(pdr) = state.pending_draw_resume.as_mut() {
        pdr.resume_turn_setup = true;
        return StepResult::PendingChoice;
    }

    finish_player_turn_setup(state)
}

/// Steps 8-11 of `start_player_turn` — the post-draw tail of
/// [`continue_player_turn_setup`]: `after_energy_reset`,
/// `after_side_turn_start`, the turn-start auto-play powers
/// (Mayhem / RollingBoulder / Entropy), combat-end re-check, phase
/// advance. Extracted (bead `sts2-rs-63mew`) so a turn-start hand draw
/// suspended by an `after_shuffle` choice (Stratagem) can resume into
/// EXACTLY the remaining setup, without re-running the block clear /
/// energy reset / draw of the step-4 resume path.
pub(crate) fn finish_player_turn_setup(state: &mut CombatState) -> StepResult {
    // sls2：Step 8（after_energy_reset）移到重置能量之后、抽牌之前，见上面 Step 6 之后。
    // NOTE: `StarNextTurnPower` / `GenesisPower` `AfterEnergyReset` star grants
    // are already wired via the `after_energy_reset` hooks bus
    // (`hooks::after_energy_reset` → `Effect::GainStars` → `gain_stars`); that
    // path now fires `BlackHolePower` because `CombatState::gain_stars` calls
    // `apply_black_hole_on_stars_event`. No grant is duplicated here.


    // The turn-start hand draw can itself end the combat (Hellraiser
    // auto-plays every drawn Strike). The game ends the combat right there:
    // turn-start powers such as Inferno's self-damage no longer fire.
    if state.is_over || !state.enemy_uids.is_empty() {
        match check_combat_end(state) {
            StepResult::Advanced => {}
            end => return end,
        }
    }

    let pre_autoplay_power_uids: smallvec::SmallVec<[crate::PowerUid; 8]> =
        state.player_power_uids();

    // Bead `sts2-rs-6ynt.11`: enchantment `after_player_turn_start`
    // channel. Python's `apply_enchantment_after_player_turn_start`
    // fires here (combat.py round-1 Imbued auto-play site). The
    // dispatcher early-outs when the draw pile carries no
    // enchantments; the per-card stub is a no-op at this surface bead.
    // (The Imbued auto-play itself runs after the turn-start relics — see
    // `run_turn_start_relic_tail` — the game heals Blood Vial's 2 HP before
    // an Imbued Offering takes its 6.)

    run_after_player_turn_start_cluster(state, pre_autoplay_power_uids, 0, None, false, None)
}

fn auto_play_collect_suspending(
    state: &mut CombatState,
    mut ap: crate::PendingAutoplay,
) -> Option<crate::PendingAutoplay> {
    if collect_auto_play_cards(state, &mut ap).is_some() {
        return Some(ap);
    }
    play_collected_cards(state, ap);
    state
        .pending_autoplay_resume
        .as_ref()
        .map(|_| crate::PendingAutoplay::default())
}

/// Return the interrupted shuffle if Stratagem needs a player decision.
fn collect_auto_play_cards<'a>(
    state: &'a mut CombatState,
    ap: &mut crate::PendingAutoplay,
) -> Option<&'a mut crate::PendingShuffle> {
    while ap.remaining > 0 {
        if state.player.draw.is_empty() {
            let shuffled = state.reshuffle_into_draw_with_after_shuffle();
            if shuffled && state.pending_choice.is_some() {
                // The player may take the new top card before collection continues.
                if auto_play_choice_should_surface(state)
                    && state.sls2_pending_relic_after_shuffle.is_some()
                {
                    return state.sls2_pending_relic_after_shuffle.as_mut();
                }
                resolve_inline_auto_play_choices(state);
            }
        }
        if state.player.draw.is_empty() {
            break;
        }
        // GH #785: the physical top, via `pop_top_card` — under BeliefDraw a
        // chance event over the unknown middle (not its lowest-uid card),
        // and the popped card's pin is cleared.
        let top_uid = cards::pop_top_card(&mut state.player, &mut state.run_rng.shuffle);
        // Collect the whole batch before playing the first card.
        // Unstarted siblings are not attacks in progress for Pen Nib.
        state.cards[top_uid.0.get() as usize - 1]
            .set_combat_var(crate::cards::VarKey::PendingBatchAutoPlay, 1);
        state.player.play.push(top_uid);
        ap.collected.push(top_uid);
        ap.remaining -= 1;
    }
    None
}

fn play_collected_cards(state: &mut CombatState, ap: crate::PendingAutoplay) {
    for (n, uid) in ap.collected.iter().copied().enumerate() {
        resolve_auto_played_card(state, uid, ap.force_exhaust);
        if let Some(resume) = state.pending_autoplay_resume.as_mut() {
            let rest: smallvec::SmallVec<[crate::CardUid; 8]> =
                ap.collected[n + 1..].iter().copied().collect();
            // A nested play can pause first. Attach the remaining siblings
            // to the frame of the card that started that nested play.
            if let Some(parent) = resume.parent_chain.last_mut() {
                parent.remaining = rest;
                parent.force_exhaust = ap.force_exhaust;
            } else {
                resume.remaining = rest;
                resume.force_exhaust = ap.force_exhaust;
            }
            return;
        }
    }
}

fn relic_side_dispatch(
    state: &mut CombatState,
    channel: PlannedChannel,
    mut dispatch: impl FnMut(&mut CombatState),
) {
    if relic_channel_live(state, channel) {
        dispatch(state);
    }
    crate::coop::each_teammate(state, |state| {
        if relic_channel_live(state, channel) {
            dispatch(state);
        }
    });
}

fn fire_after_side_turn_start(state: &mut CombatState) {
    hooks::dispatch_player_side_turn_start(state, |state| {
        relic_side_dispatch(state, PlannedChannel::AfterSideTurnStart, |state| {
            let _ = crate::relic_effects::dispatch_after_side_turn_start(state, Side::Player);
        });
    });
}

fn run_after_player_turn_start_cluster(
    state: &mut CombatState,
    snapshot: smallvec::SmallVec<[crate::PowerUid; 8]>,
    start_idx: usize,
    resume_autoplay: Option<crate::PendingAutoplay>,
    side_turn_start_fired: bool,
    mayhem_resume: Option<crate::PendingAutoplay>,
) -> StepResult {
    let ctx = hooks::TurnSideCtx::default();
    if let Some(ap) = mayhem_resume {
        if !state.is_over {
            if let Some(susp) = auto_play_collect_suspending(state, ap) {
                state.pending_cluster_resume = Some(crate::PendingClusterResume {
                    snapshot,
                    idx: 0,
                    autoplay: susp,
                    side_turn_start_fired: true,
                    mayhem_phase: true,
                    relic_start: None,
                });
                return StepResult::PendingChoice;
            }
        }
        return finish_turn_start_tail(state);
    }
    let mut resume_autoplay = resume_autoplay;
    let mut i = start_idx;
    while i < snapshot.len() {
        if state.is_over {
            break;
        }
        let uid = snapshot[i];
        // Resuming a suspended Mayhem at this index: finish its collect+play
        // (it may suspend AGAIN on a second reshuffle) before moving on.
        if let Some(ap) = resume_autoplay.take() {
            if let Some(susp) = auto_play_collect_suspending(state, ap) {
                state.pending_cluster_resume = Some(crate::PendingClusterResume {
                    snapshot,
                    idx: i,
                    autoplay: susp,
                    side_turn_start_fired,
                    mayhem_phase: false,
                    relic_start: None,
                });
                return StepResult::PendingChoice;
            }
            i += 1;
            continue;
        }
        let Some(kind) = state.powers.get_by_id(uid.0).map(|p| p.kind) else {
            i += 1;
            continue;
        };
        let mut hand_choice = None;
        match kind {
            crate::PowerKind::Mayhem => {}
            crate::PowerKind::Hibernate => {
                hooks::apply_effect(
                    state,
                    hooks::Effect::DecrementPowerAmount {
                        listener: hooks::ListenerRef::Power(uid),
                        delta: -1,
                    },
                );
            }
            crate::PowerKind::RollingBoulder => {
                let amount = state.powers.get_by_id(uid.0).map_or(0, |p| p.amount);
                crate::event_log::flash_player_power(state, crate::PowerKind::RollingBoulder);
                if amount > 0 {
                    let _ = crate::card_effects::deal_damage_to_all_alive_enemies(
                        state,
                        amount,
                        ValueProps::UNPOWERED,
                        None,
                    );
                    if let Some(pow) = state.powers.get_mut_by_id(uid.0) {
                        pow.amount = pow.amount.saturating_add(5);
                    }
                }
            }
            crate::PowerKind::Entropy => {
                let amount = state.powers.get_by_id(uid.0).map_or(0, |p| p.amount);
                if amount > 0 && !state.player.hand.is_empty() && state.pending_choice.is_none() {
                    let take = amount as usize;
                    if state.player.hand.len() <= take {
                        let all: smallvec::SmallVec<[crate::CardUid; 8]> =
                            state.player.hand.iter().copied().collect();
                        for t in all {
                            let _ = crate::card_effects::transform_card_to_random(state, t);
                        }
                    } else {
                        let options: Vec<crate::ChoiceOption> = state
                            .player
                            .hand
                            .iter()
                            .map(|&cuid| {
                                let card = state.cards.get(cuid.0.get() as usize - 1);
                                crate::ChoiceOption {
                                    card_id: card
                                        .map_or(crate::cards::CardId::StrikeIronclad, |c| {
                                            c.card_id
                                        }),
                                    upgraded: card.is_some_and(|c| c.upgraded),
                                    card_uid: Some(cuid),
                                    source_pile: Some(crate::cards::PileKind::Hand),
                                }
                            })
                            .collect();
                        let sel = u8::try_from(take).unwrap_or(u8::MAX);
                        hand_choice = Some((crate::ChoiceKind::TransformFromHand, options, sel));
                    }
                }
            }
            crate::PowerKind::Tyranny => {
                let amount = state.powers.get_by_id(uid.0).map_or(0, |p| p.amount);
                if amount > 0 && !state.player.hand.is_empty() && state.pending_choice.is_none() {
                    let take = amount as usize;
                    if state.player.hand.len() <= take {
                        // Auto-take fast path: exhaust the entire hand in hand
                        // order (no screen). Snapshot uids first — `exhaust_card_uid`
                        // mutates `player.hand`.
                        let all: smallvec::SmallVec<[crate::CardUid; 8]> =
                            state.player.hand.iter().copied().collect();
                        for cuid in all {
                            let _ = crate::card_effects::exhaust_card_uid(state, cuid);
                        }
                    } else {
                        let options: Vec<crate::ChoiceOption> = state
                            .player
                            .hand
                            .iter()
                            .map(|&cuid| {
                                let card = state.cards.get(cuid.0.get() as usize - 1);
                                crate::ChoiceOption {
                                    card_id: card
                                        .map_or(crate::cards::CardId::StrikeIronclad, |c| {
                                            c.card_id
                                        }),
                                    upgraded: card.is_some_and(|c| c.upgraded),
                                    card_uid: Some(cuid),
                                    source_pile: Some(crate::cards::PileKind::Hand),
                                }
                            })
                            .collect();
                        let sel = u8::try_from(take).unwrap_or(u8::MAX);
                        hand_choice = Some((crate::ChoiceKind::ExhaustFromHand, options, sel));
                    }
                }
            }
            crate::PowerKind::ToolsOfTheTrade => {
                let amount = state.powers.get_by_id(uid.0).map_or(0, |p| p.amount);
                if amount > 0 && state.pending_choice.is_none() {
                    let discard_count = (amount as usize).min(state.player.hand.len());
                    if discard_count > 0 {
                        let hand: smallvec::SmallVec<[crate::CardUid; 16]> =
                            state.player.hand.iter().copied().collect();
                        if hand.len() <= discard_count {
                            let to_discard: smallvec::SmallVec<[crate::CardUid; 16]> =
                                hand.iter().take(discard_count).copied().collect();
                            let _ = crate::card_effects::discard_hand_cards_with_hooks(
                                state,
                                &to_discard,
                            );
                        } else {
                            let options: Vec<crate::ChoiceOption> = hand
                                .iter()
                                .map(|&cuid| {
                                    let idx = cuid.0.get() as usize - 1;
                                    crate::ChoiceOption {
                                        card_id: state.cards[idx].card_id,
                                        upgraded: state.cards[idx].upgraded,
                                        card_uid: Some(cuid),
                                        source_pile: Some(crate::cards::PileKind::Hand),
                                    }
                                })
                                .collect();
                            let n = u8::try_from(discard_count).unwrap_or(u8::MAX);
                            hand_choice = Some((crate::ChoiceKind::DiscardFromHand, options, n));
                        }
                    }
                }
            }
            k if hooks::is_folded_after_player_turn_start_kind(k) => {
                if let Some(effects) =
                    hooks::collect_folded_after_player_turn_start_one(state, uid, &ctx)
                {
                    hooks::apply_effects(state, &effects);
                }
            }
            _ => {}
        }
        if let Some((choice, options, count)) = hand_choice {
            state.request_card_choice(choice, options, count, count, false);
            // Lethal damage from an earlier power suppresses the prompt, but
            // later automatic powers still fire before combat resolves.
            if state.pending_choice.is_some() {
                // Resume after this power via a no-op autoplay at its index.
                state.pending_cluster_resume = Some(crate::PendingClusterResume {
                    snapshot,
                    idx: i,
                    autoplay: crate::PendingAutoplay::default(),
                    side_turn_start_fired,
                    mayhem_phase: false,
                    relic_start: None,
                });
                return StepResult::PendingChoice;
            }
        }
        i += 1;
    }

    run_turn_start_relic_tail(state, snapshot, 0, side_turn_start_fired)
}

pub(crate) fn run_turn_start_relic_tail(
    state: &mut CombatState,
    snapshot: smallvec::SmallVec<[crate::PowerUid; 8]>,
    relic_start: u8,
    side_turn_start_fired: bool,
) -> StepResult {
    if combat_is_ending(state) && state.coop.seat_run.is_none() {
        return check_combat_end(state);
    }
    if !state.is_over && relic_channel_live(state, PlannedChannel::AfterPlayerTurnStart) {
        if let Some(next) =
            crate::relic_effects::dispatch_after_player_turn_start_from(state, relic_start)
        {
            state.pending_cluster_resume = Some(crate::PendingClusterResume {
                snapshot,
                idx: 0,
                autoplay: crate::PendingAutoplay::default(),
                side_turn_start_fired,
                mayhem_phase: false,
                relic_start: Some(next),
            });
            return StepResult::PendingChoice;
        }
    }

    // A fight the earlier turn-start relics already decided (Festive Popper
    // killing the last enemy) ends there: Blood Vial does not heal.
    if !combat_is_ending(state) {
        crate::relic_effects::dispatch_after_player_turn_start_late(state);
    }

    if !state.is_over {
        let plasma_count = state
            .player
            .orbs
            .slots
            .iter()
            .filter(|o| matches!(o, crate::orbs::Orb::Plasma))
            .count();
        if plasma_count > 0 {
            let add = i32::try_from(plasma_count).unwrap_or(i32::MAX);
            state.player.energy = state.player.energy.saturating_add(add);
        }
    }

    if state.coop.seat_run.is_some() {
        return StepResult::Advanced;
    }
    // A turn-start relic can kill the last enemy. Resolve combat before
    // Mayhem can reshuffle the discard pile for an automatic play.
    if combat_is_ending(state) {
        return check_combat_end(state);
    }
    if !side_turn_start_fired {
        crate::coop::run_seat_stage(state, crate::coop::SeatRun::Setup);
        if !state.is_over {
            fire_after_side_turn_start(state);
        }
        if !state.is_over {
            crate::enchantment_hooks::dispatch_after_player_turn_start(state);
            // An Imbued card can ask the player to choose. Finish that play
            // before entering AutoPrePlay (including Whispering Earring).
            if state.pending_choice.is_some() {
                state.pending_cluster_resume = Some(crate::PendingClusterResume {
                    snapshot,
                    side_turn_start_fired: true,
                    ..Default::default()
                });
                return StepResult::PendingChoice;
            }
        }
    }

    run_auto_pre_play(state, snapshot)
}

/// A teammate's `RunAutoPrePlayPhase` ([`crate::coop::SeatRun::AutoPrePlay`]):
/// [`run_auto_pre_play`] over their powers as they stand.
pub(crate) fn run_auto_pre_play_for_seat(state: &mut CombatState) -> StepResult {
    let snapshot = state.player_power_uids();
    run_auto_pre_play(state, snapshot)
}

/// The seated player's `RunAutoPrePlayPhase`: v0.111.0's empty-hand check, the
/// Bombardment and Mayhem auto-plays, then [`finish_turn_start_tail`].
/// `snapshot` holds the player's powers from the top of the turn (Mayhem fires
/// only if it was there).
fn run_auto_pre_play(
    state: &mut CombatState,
    snapshot: smallvec::SmallVec<[crate::PowerUid; 8]>,
) -> StepResult {
    if state.game_version >= crate::GameVersion::V0_111_0 && !state.is_over {
        check_for_empty_hand(state);
    }
    if !state.is_over {
        let auto_exhaust: smallvec::SmallVec<[crate::CardUid; 2]> = state
            .player
            .exhaust
            .iter()
            .copied()
            .filter(|uid| {
                let idx = uid.0.get() as usize - 1;
                state
                    .cards
                    .get(idx)
                    .is_some_and(|c| matches!(c.card_id, cards::CardId::Bombardment))
            })
            .collect();
        for uid in auto_exhaust {
            if state.is_over {
                break;
            }
            if auto_play_specific_card_from_exhaust_at_target(state, uid, None, false) {
                // A lethal Bombardment ends combat before Mayhem can shuffle.
                match check_combat_end(state) {
                    StepResult::Advanced => {}
                    end => return end,
                }
            }
        }
    }

    if !state.is_over {
        let mayhem_uid = snapshot.iter().copied().find(|u| {
            state
                .powers
                .get_by_id(u.0)
                .is_some_and(|p| p.kind == crate::PowerKind::Mayhem)
        });
        if let Some(mayhem_uid) = mayhem_uid {
            let amount = state.powers.get_by_id(mayhem_uid.0).map_or(0, |p| p.amount);
            // Turn-start relics can kill the last enemy before is_over is set.
            // Collecting Mayhem's cards would already consume shuffle RNG.
            if amount > 0 && !combat_is_ending(state) {
                let ap = crate::PendingAutoplay {
                    remaining: amount,
                    collected: smallvec::SmallVec::new(),
                    force_exhaust: false,
                };
                if let Some(susp) = auto_play_collect_suspending(state, ap) {
                    state.pending_cluster_resume = Some(crate::PendingClusterResume {
                        snapshot,
                        idx: 0,
                        autoplay: susp,
                        side_turn_start_fired: true,
                        mayhem_phase: true,
                        relic_start: None,
                    });
                    return StepResult::PendingChoice;
                }
            }
        }
    }

    finish_turn_start_tail(state)
}

/// Turn-start tail (steps 10-11) shared by the normal cluster path and the
/// Mayhem `mayhem_phase` resume: combat-end re-check, phase advance to
/// `PlayerPlayPhase`, the `before_play_phase_start` relic dispatch, and a final
/// combat-end re-check. Bead `sts2-rs-181`.
fn finish_turn_start_tail(state: &mut CombatState) -> StepResult {
    whispering_earring_auto_play(state);

    // Co-op: a teammate's `RunAutoPrePlayPhase` ends here; ours is followed by
    // every teammate's before the play phase opens.
    if state.coop.seat_run.is_some() {
        return StepResult::Advanced;
    }
    crate::coop::run_seat_stage(state, crate::coop::SeatRun::AutoPrePlay);

    if state.is_over || !state.enemy_uids.is_empty() {
        match check_combat_end(state) {
            StepResult::Advanced => {}
            end => return end,
        }
    }

    // Step 11: advance phase.
    state.phase = CombatPhase::PlayerPlayPhase;

    let live = relic_guarded_channel_live(state, GuardedChannel::BeforePlayPhaseStart);
    let _ = dispatch_if_live(
        state,
        live,
        crate::EffectResult::NotImplemented,
        crate::relic_effects::dispatch_before_play_phase_start,
    );

    if state.is_over || !state.enemy_uids.is_empty() {
        match check_combat_end(state) {
            StepResult::Advanced => {}
            end => return end,
        }
    }

    // Mayhem and Whispering Earring can both play Void Form before manual play.
    if std::mem::take(&mut state.player.request_end_turn_after_play) {
        if state.phase == CombatPhase::PlayerPlayPhase && !state.is_over {
            return end_turn_dispatch(state);
        }
    }

    StepResult::Advanced
}

pub const WHISPERING_EARRING_MAX_CARDS: u8 = 13;

fn whispering_earring_auto_play(state: &mut CombatState) {
    if state.is_over || state.turn_number() > 1 {
        return;
    }
    let copies = state
        .relics
        .iter()
        .filter(|r| !r.is_melted && r.kind == crate::RelicKind::WhisperingEarring)
        .count();
    if copies == 0 {
        return;
    }
    let start_turn = state.turn_number();
    let prev_vakuu = std::mem::replace(&mut state.vakuu_selector, true);
    for _ in 0..copies {
        for _ in 0..WHISPERING_EARRING_MAX_CARDS {
            if combat_is_ending(state)
                || state.player.request_end_turn_after_play
                || state.turn_number() != start_turn
            {
                break;
            }
            // A selection the previous play left open would have been answered
            // by the Vakuu selector inside that play; never start the next play
            // over a pending one.
            if state.pending_choice.is_some() {
                break;
            }
            let Some(uid) = whispering_earring_first_playable(state) else {
                break;
            };
            let target = whispering_earring_target(state, uid);
            let idx = uid.0.get() as usize - 1;
            let cost = crate::hooks::effective_card_cost(state, uid);
            let _ = spend_card_energy(state, idx, cost);
            // The Earring pays stars and triggers Child of the Stars, but its
            // auto-plays don't trigger Black Hole for the payment.
            spend_card_stars(state, idx);
            if combat_is_ending(state) {
                continue;
            }
            if cards::move_card(&mut state.player, uid, PileKind::Hand, PileKind::Play).is_err() {
                break;
            }
            let plays_started = state.player.card_plays_started_this_turn;
            resolve_auto_played_card_with(
                state, uid, target, /*force_exhaust=*/ false, /*skip_x_capture=*/ true, None,
            );
            // Anything a hook opened after the card's `OnPlay` (an
            // `AfterCardPlayed` select, a reshuffle's Stratagem grid) is a
            // selection under the same pushed selector.
            if state.pending_choice.is_some() {
                resolve_inline_auto_play_choices(state);
            }
            // An attack without a living target leaves the hand without
            // starting a play, so it cannot trigger Unceasing Top.
            if state.player.card_plays_started_this_turn != plays_started
                && state.pending_choice.is_none()
                && !state.is_over
            {
                check_for_empty_hand(state);
            }
        }
    }
    state.vakuu_selector = prev_vakuu;
}

fn whispering_earring_first_playable(state: &CombatState) -> Option<crate::CardUid> {
    let mut acts: smallvec::SmallVec<[crate::Action; 16]> = smallvec::SmallVec::new();
    // With every enemy down but the fight not over (a corpse about to
    // revive), the Earring still pays for affordable enemy-target cards
    // and sends them to their result pile without playing them.
    crate::push_card_play_actions_with(state, &mut acts, true);
    let first = acts
        .iter()
        .filter_map(|a| match a {
            crate::Action::PlayCard { hand_index, .. } => Some(*hand_index),
            _ => None,
        })
        .min()?;
    state.player.hand.get(usize::from(first)).copied()
}

fn whispering_earring_target(state: &mut CombatState, uid: crate::CardUid) -> Option<CreatureUid> {
    let card = &state.cards[uid.0.get() as usize - 1];
    if crate::card_effects::card_is_any_ally(card.card_id) {
        let n = state.allies.iter().filter(|a| a.current_hp > 0).count();
        if n > 0 {
            #[allow(clippy::cast_possible_truncation, clippy::cast_possible_wrap)]
            let _ = state.run_rng.combat_targets.next_int_exclusive(0, n as i32);
        }
        return None;
    }
    match cards::effective_target_type(state, card) {
        TargetType::Enemy => state.enemy_uids.iter().copied().find(|e| {
            crate::creature_by_id(&state.creatures, e.0).is_some_and(|c| c.current_hp > 0)
        }),
        TargetType::Self_ | TargetType::None | TargetType::AllEnemies | TargetType::Random => None,
    }
}

pub(crate) fn resume_player_turn_start_cluster(
    state: &mut CombatState,
    r: crate::PendingClusterResume,
) -> StepResult {
    if let Some(relic_start) = r.relic_start {
        return run_turn_start_relic_tail(state, r.snapshot, relic_start, r.side_turn_start_fired);
    }
    if r.mayhem_phase {
        // Mayhem's AutoPrePlay auto-play suspended (Stratagem grid-select);
        // `after_side_turn_start` already fired before it, so resume the Mayhem
        // auto-play + tail directly (bead `sts2-rs-181`).
        run_after_player_turn_start_cluster(
            state,
            r.snapshot,
            r.idx,
            None,
            r.side_turn_start_fired,
            Some(r.autoplay),
        )
    } else if r.side_turn_start_fired {
        // The Imbued plays have finished. Keep the original power snapshot
        // and skip the turn-start powers and relics that already ran.
        run_auto_pre_play(state, r.snapshot)
    } else {
        run_after_player_turn_start_cluster(
            state,
            r.snapshot,
            r.idx,
            Some(r.autoplay),
            r.side_turn_start_fired,
            None,
        )
    }
}

pub(crate) fn run_stampede_auto_post_play(state: &mut CombatState) -> bool {
    let stampede = state
        .player
        .powers
        .iter()
        .find_map(|puid| {
            state
                .powers
                .get_by_id(puid.0)
                .filter(|p| p.kind == crate::PowerKind::Stampede)
                .map(|p| p.amount)
        })
        .or_else(|| {
            state.player.creature_uid.and_then(|cu| {
                crate::creature_by_id(&state.creatures, cu.0).and_then(|c| {
                    c.powers.iter().find_map(|pu| {
                        state
                            .powers
                            .get_by_id(pu.0)
                            .filter(|p| p.kind == crate::PowerKind::Stampede)
                            .map(|p| p.amount)
                    })
                })
            })
        });
    match stampede {
        Some(count) if count > 0 && !state.is_over => {
            // Each attack checks for an empty hand when it plays. A later
            // attack blocked by Sloth can empty the hand without playing.
            crate::hooks::apply_effects(
                state,
                &[crate::hooks::Effect::AutoPlayRandomAttacksFromHand { count }],
            );
            true
        }
        _ => false,
    }
}

pub fn end_player_turn_phase_one(state: &mut CombatState) -> StepResult {
    // Co-op: the teammates' remaining plays land between ours and the side's
    // end of turn (`crate::coop`). Here rather than in `apply(EndTurn)` so
    // every way a turn ends (the search's phase-by-phase end turn, a card or
    // potion that ends it) reaches it. Runs once; a no-op solo.
    crate::coop::play_teammates(state);

    // Step 1: combat-end short-circuit.
    if state.is_over {
        return if state.player_won {
            StepResult::CombatWon
        } else {
            StepResult::CombatLost
        };
    }

    debug_assert_eq!(state.phase, CombatPhase::PlayerPlayPhase);

    run_auto_post_play(state)
}

/// The seated player's `AfterAutoPostPlayPhaseEntered` share of
/// [`end_player_turn_phase_one`] — Stampede, then
/// [`end_player_turn_phase_one_after_auto_post_play_stampede`]. Also a
/// teammate's [`crate::coop::SeatRun::AutoPostPlay`].
pub(crate) fn run_auto_post_play(state: &mut CombatState) -> StepResult {
    if run_stampede_auto_post_play(state) {
        // A lethal Stampede attack ends combat inside AutoPostPlay.
        match check_combat_end(state) {
            StepResult::Advanced => {}
            end => {
                // Combat is over; nothing is owed. Don't leak the marker a
                // suspended batch may have set (`auto_play_choice_should_surface`
                // already refuses to surface once `is_over` is set, but the flip
                // can happen here rather than mid-damage).
                state.pending_end_turn_resume = None;
                return end;
            }
        }
    }

    if state.pending_end_turn_resume.is_some() {
        return StepResult::PendingChoice;
    }

    end_player_turn_phase_one_after_auto_post_play_stampede(state)
}

fn end_player_turn_phase_one_after_auto_post_play_stampede(state: &mut CombatState) -> StepResult {
    if let Some(sampled) = auto_play_i_am_invincible_from_draw_top(state) {
        cards::drop_sampled_top_pin(&mut state.player, sampled);
    }
    match check_combat_end(state) {
        StepResult::Advanced => {}
        end => return end,
    }

    {
        let howl_exhaust: smallvec::SmallVec<[crate::CardUid; 2]> = state
            .player
            .exhaust
            .iter()
            .copied()
            .filter(|uid| {
                let idx = uid.0.get() as usize - 1;
                state
                    .cards
                    .get(idx)
                    .is_some_and(|c| matches!(c.card_id, cards::CardId::HowlFromBeyond))
            })
            .collect();
        for uid in howl_exhaust {
            if state.is_over {
                break;
            }
            let plays_started = state.player.card_plays_started_this_turn;
            auto_play_specific_card_from_exhaust_at_target(state, uid, None, false);
            // Howl can play with an already empty hand after Stampede.
            // A blocked Howl moves piles without triggering Unceasing Top.
            if state.player.card_plays_started_this_turn != plays_started
                && state.pending_choice.is_none()
                && !combat_is_ending(state)
            {
                check_for_empty_hand(state);
            }
        }
        // A lethal Howl ends combat during AutoPostPlay, before BeforeTurnEnd.
        match check_combat_end(state) {
            StepResult::Advanced => {}
            end => return end,
        }
    }

    // bead sts2-rs-ob7h: accumulate unspent energy before the end-turn
    // dispatch chain runs. Captured BEFORE `before_turn_end` so the
    // counter reflects the player's actual unspent budget — listeners
    // that mutate `player.energy` during the chain (e.g. zero-it-out
    // power hooks) don't retroactively reduce the wasted total.
    // Ours only: the run statistic counts the player the state was built for.
    if state.coop.seat_run.is_none() {
        state.energy_wasted = state
            .energy_wasted
            .saturating_add(i32::from(state.player.energy.max(0)));
    }

    state.combat_log.block_zero_at_turn_end = state.player.block == 0;

    // Co-op: a teammate's `AfterAutoPostPlayPhaseEntered` ends here; ours is
    // followed by every teammate's before the side's `BeforeTurnEnd`.
    if state.coop.seat_run.is_some() {
        return StepResult::Advanced;
    }
    crate::coop::run_seat_stage(state, crate::coop::SeatRun::AutoPostPlay);
    if state.is_over {
        return check_combat_end(state);
    }

    // Step 2: fire before_turn_end(PLAYER). Side is explicit here (not
    // the default) because `TurnSideCtx::default()` = Player matches
    // already, but we lock the intent: this is the player-side end of
    // turn, and Phase 7 enemy-side analogues will pass `Side::Enemy`.
    hooks::dispatch_before_turn_end(state, &TurnSideCtx { side: Side::Player });
    // Bead `sts2-rs-j87`: parallel relic-effects bus drain.
    relic_side_dispatch(state, PlannedChannel::BeforeTurnEnd, |state| {
        let _ = crate::relic_effects::dispatch_before_turn_end(state, Side::Player);
    });

    match check_combat_end(state) {
        StepResult::Advanced => {}
        end => return end,
    }

    if state.pending_choice.is_some() {
        state.pending_end_turn_resume = Some(crate::EndTurnResume::AfterBeforeTurnEnd);
        return StepResult::PendingChoice;
    }

    finish_end_player_turn_phase_one(state)
}

fn finish_end_player_turn_phase_one(state: &mut CombatState) -> StepResult {
    let player_has_chains = state
        .powers
        .present_kinds()
        .contains(crate::powers::PowerKind::ChainsOfBinding)
        && state.player_power_amount(crate::powers::PowerKind::ChainsOfBinding) > 0;
    if player_has_chains {
        let own = crate::coop::has_seats(state)
            .then(|| crate::monster_power_effects::all_player_card_uids(state));
        for (i, card) in state.cards.iter_mut().enumerate() {
            if own
                .as_ref()
                .is_some_and(|own| !own.iter().any(|u| u.0.get() as usize == i + 1))
            {
                continue;
            }
            if matches!(
                card.affliction,
                Some(crate::card_afflictions::CardAffliction {
                    kind: crate::card_afflictions::CardAfflictionKind::Bound,
                    ..
                })
            ) {
                let _ = card.clear_affliction();
            }
        }
    }

    // Each Regret counts the hand after turn-end powers and relics. A later
    // Gremlin Horn draw from a Lightning kill cannot change that count, and
    // a Regret drawn by the kill has no count of its own this turn.
    let hand_size = i32::try_from(state.player.hand.len()).unwrap_or(i32::MAX);
    for uid in &state.player.hand {
        if let Some(card) = state.cards.get_mut(uid.0.get() as usize - 1) {
            if card.card_id == cards::CardId::Regret {
                card.set_combat_var(VarKey::RegretHandSize, hand_size);
            }
        }
    }

    crate::orbs::passive_tick(state);

    match check_combat_end(state) {
        StepResult::Advanced => {}
        end => return end,
    }


    // Step 4: advance phase.
    state.phase = CombatPhase::PlayerEndTurnPhaseOne;

    StepResult::Advanced
}

/// A teammate's [`crate::coop::SeatRun::TurnEnd`]: their `DoTurnEnd` (Chains,
/// the orb passives) and the phase-two flush, up to `AfterTurnEnd`.
pub(crate) fn run_turn_end_for_seat(state: &mut CombatState) -> StepResult {
    let phase_one = finish_end_player_turn_phase_one(state);
    if !matches!(phase_one, StepResult::Advanced) {
        return phase_one;
    }
    end_player_turn_phase_two(state)
}

/// Resume the `end_turn_dispatch` chain suspended by
/// [`end_player_turn_phase_one`] when a `before_turn_end` listener auto-play
/// surfaced a card-select (parity bug `combat_select_ironclad`, Ironclad seed
/// 3859). Called from `apply(Action::ResolveChoice)` AFTER the surfaced select
/// resolves and the parked auto-play tail (`pending_autoplay_resume`) has
/// finished — i.e. the auto-played card has moved to its result pile. Runs the
/// remaining phase-one tail (Chains clear, orb passive, phase advance) then the
/// rest of the chain (phase two flush, the enemy turn, and the next player
/// turn-start), exactly the steps `end_turn_dispatch` would have run inline had
/// the select not suspended it. Each sub-step guards its own combat-end
/// short-circuit + phase advance, mirroring [`resume_wlp_retain_flush`].
pub(crate) fn resume_end_turn_after_before_turn_end(state: &mut CombatState) -> StepResult {
    // Finish phase one (the post-`before_turn_end` tail skipped at the suspend).
    let tail = finish_end_player_turn_phase_one(state);
    if !matches!(tail, StepResult::Advanced) {
        return tail;
    }
    run_rest_of_end_turn_chain(state)
}

pub(crate) fn resume_end_turn_after_auto_post_play(
    state: &mut CombatState,
    stampede_remaining: u32,
) -> StepResult {
    // Stampede deferred its empty-hand check while the attack awaited a
    // choice. Unceasing Top can draw the next attack before the batch resumes.
    if !state.is_over {
        check_for_empty_hand(state);
    }
    if stampede_remaining > 0 {
        crate::hooks::auto_play_random_attacks_from_hand(state, stampede_remaining);
        // Same post-batch combat-end check the inline path runs.
        match check_combat_end(state) {
            StepResult::Advanced => {}
            end => {
                state.pending_end_turn_resume = None;
                return end;
            }
        }
        // Another iteration surfaced: block again, exactly as above.
        if state.pending_end_turn_resume.is_some() {
            return StepResult::PendingChoice;
        }
    }
    let phase_one = end_player_turn_phase_one_after_auto_post_play_stampede(state);
    // A teammate's stage stops at its end (`crate::coop::SeatRun`).
    if !matches!(phase_one, StepResult::Advanced) || state.coop.seat_run.is_some() {
        return phase_one;
    }
    run_rest_of_end_turn_chain(state)
}

/// The `end_turn_dispatch` steps that follow phase one. Shared by both
/// end-turn resume entry points so a suspended chain lands in exactly the
/// state an uninterrupted one does.
fn run_rest_of_end_turn_chain(state: &mut CombatState) -> StepResult {
    type PhaseFn = fn(&mut CombatState) -> StepResult;
    const REST: &[PhaseFn] = &[
        end_player_turn_phase_two,
        enemy_turn_start,
        enemy_turn_exec,
        enemy_turn_end,
        start_player_turn,
    ];
    for step in REST {
        let result = step(state);
        if !matches!(result, StepResult::Advanced) {
            return result;
        }
    }
    StepResult::Advanced
}

fn dispatch_ethereal_exhaust(state: &mut CombatState, uid: crate::CardUid) {
    // Bead `sts2-rs-zlx.1`: construct the typed `CardCtx` payload up
    // front so the hooks bus and the relic-effects bus see the same
    // exhausted card identity. Both buses are drained from here.
    let exhaust_idx = uid.0.get() as usize - 1;
    let exhausted_card = &state.cards[exhaust_idx];
    let card_id = exhausted_card.card_id;
    let card_tags = exhausted_card.tags;
    let card_type = exhausted_card.card_type;
    let hook_ctx = CardCtx {
        card_id: Some(card_id),
        card_uid: Some(uid),
        card_tags,
        card_type: Some(card_type),
    };
    // Bead `sts2-rs-umouk`: this is the end-of-turn ethereal sweep, so
    // `caused_by_ethereal = true` — DarkEmbrace defers its draw to
    // AfterTurnEnd instead of drawing per-card here.
    hooks::dispatch_after_card_exhausted(state, &hook_ctx, true);
    // Bead `sts2-rs-j87`: parallel relic-effects bus drain.
    // Bead `sts2-rs-6ynt.3.3` activated the predicate above so this
    // path now fires for real ETHEREAL hand cards (Dazed, Void,
    // AscendersBane, Clumsy).
    let exhaust_ctx = crate::relic_effects::CardEventCtx {
        card_id,
        card_uid: Some(uid),
        target: None,
        card_tags,
        energy_spent: 0,
    };
    // Relic-side `caused_by_ethereal` marker (JossPaper defers its
    // exhaust credit to AfterTurnEnd; see the field's doc-comment).
    state.combat_log.exhaust_sweep_ethereal = true;
    let _ = crate::relic_effects::dispatch_after_card_exhausted(state, &exhaust_ctx);
    state.combat_log.exhaust_sweep_ethereal = false;
}

pub(crate) const fn has_turn_end_in_hand_effect(id: cards::CardId) -> bool {
    matches!(
        id,
        cards::CardId::Beckon
            | cards::CardId::Burn
            | cards::CardId::BadLuck
            | cards::CardId::Debt
            | cards::CardId::Decay
            | cards::CardId::Doubt
            | cards::CardId::Regret
            | cards::CardId::Shame
            | cards::CardId::Toxic
            | cards::CardId::Infection
            | cards::CardId::Wither
    )
}

/// Run the player end-turn phase 2: resolve end-of-turn hand
/// (ethereal expel + retain + flush) + per-pile `end_of_turn_cleanup`
/// + fire `after_turn_end(PLAYER)` + final combat-end check.
///
/// Mirrors Python's `_resolve_end_of_turn_hand` at
/// `combat.py:982-1047` + `_cleanup_cards_end_of_turn` at
/// `combat.py:2332-2336` + `fire_after_turn_end(PLAYER)` at
/// `combat.py:963` + the `_check_combat_end` short-circuit at
/// `combat.py:964-966`.
///
/// **Pipeline order** (locked by the Python source-of-truth, line
/// citations in parentheses):
///   1. Combat-end short-circuit (defensive — `phase_one` already
///      checked, but a re-entrant caller could land here with
///      `is_over=true`).
///   2. Ethereal expel (combat.py:992-999). Iterate hand, identify
///      every ethereal card, move it to exhaust, fire
///      `after_card_exhausted`. The predicate is sourced from the
///      engine-side ETHEREAL keyword registry
///      (`card_effects::card_ethereal`), populated by sts2-content's
///      `install_default_registry` from each `CardSpec.keywords` slice
///      (bead `sts2-rs-6ynt.3.3`). At pin `01c094d` the canonical
///      ETHEREAL cards are Dazed, Void, AscendersBane, Clumsy.
///   3. Turn-end-in-hand effects (combat.py:1001-1014). Cards like
///      BURN / BECKON execute `_execute_turn_end_in_hand_effect`
///      mid-pipeline. **Deferred to Phase 6** (sts2-rs-2un); no Phase-3
///      card has `_has_turn_end_in_hand_effect == true`, so the loop
///      body is unreachable. Stub block preserves the call-site for
///      Phase 6.
///   4. Compute retained cards (combat.py:1016-1034). Walks
///      `should_retain_this_turn` per card, then adds up to
///      `_pending_retain_count[player]` extra cards. **At this Rust
///      pin** `cards::Card` lacks the per-card `should_retain_this_turn`
///      flag and `PlayerCombatState` lacks `_pending_retain_count`;
///      the retain set is empty. Phase 6 grows both. The structural
///      call site is preserved.
///   5. Compute flush (combat.py:1036-1045). [`hooks::dispatch_should_flush`]
///      defaults true (relic-only chain — first false short-circuits).
///      When true, every non-retained non-ethereal hand card moves to
///      discard and fires `after_card_discarded`; the hand becomes the
///      retain set. When false, hand = retained ++ remaining.
///   6. End-of-turn cleanup (combat.py:2332-2336). Iterates every pile
///      and calls `card.end_of_turn_cleanup` on each card. **At this
///      Rust pin** `cards::Card` does not expose a callable
///      `end_of_turn_cleanup`; per-card per-turn flag resets
///      (`current_cost`, `Rage` extra-damage tracker, ...) live in
///      Phase 6. The structural call site is preserved as a
///      documented no-op.
///   7. Fire `after_turn_end(PLAYER, combat)` (combat.py:963).
///   8. Combat-end re-check (combat.py:964-966).
///   9. Advance phase `PlayerEndTurnPhaseOne` -> `PlayerEndTurnPhaseTwo`,
///      then -> `EnemyTurnStart` (the Python `end_player_turn` body
///      tail-calls `_execute_enemy_turn` — Rust splits this into a
///      separate phase so the play loop can observe the boundary).
///
/// **Out of scope for P3-3 (deferred):**
///   * `apply_enchantment_before_flush` (combat.py:1024) — Phase 7.
///   * `should_take_extra_turn` short-circuit (combat.py:968-973) —
///     Phase 7. No power in the current 11-power set returns true
///     for `dispatch_should_take_extra_turn`.
///   * `_execute_enemy_turn` tail call (combat.py:975) — P3-7
///     (sts2-rs-e3k).
pub fn end_player_turn_phase_two(state: &mut CombatState) -> StepResult {
    // Step 1: combat-end short-circuit.
    if state.is_over {
        return if state.player_won {
            StepResult::CombatWon
        } else {
            StepResult::CombatLost
        };
    }

    debug_assert_eq!(state.phase, CombatPhase::PlayerEndTurnPhaseOne);

    let player_has_hex = state.powers.present_kinds().contains(crate::PowerKind::Hex)
        && state.player.powers.iter().any(|puid| {
            state
                .powers
                .get_by_id(puid.0)
                .is_some_and(|p| p.kind == crate::PowerKind::Hex && p.amount > 0)
        });

    // Collect-then-mutate avoids the borrow conflict between iterating
    // `state.player.hand` and mutating `state.player` via `move_card`.
    let ethereal: smallvec::SmallVec<[crate::CardUid; 8]> = state
        .player
        .hand
        .iter()
        .copied()
        .filter(|uid| {
            let idx = uid.0.get() as usize - 1;
            state.cards.get(idx).is_some_and(|c| {
                if has_turn_end_in_hand_effect(c.card_id) {
                    return false;
                }
                // Bead `sts2-rs-ad53n`: per-instance `EtherealThisCombat`
                // slot (set by MusicBox-style clone spawners) takes
                // priority over the static CardId-keyed registry so a
                // single Strike clone can be Ethereal without flipping
                // the global registry for every Strike.
                //
                // Bead `sts2-rs-59atd`: `card_ethereal_inst` also honors an
                // upgrade-aware `keyword_override` on the instance before
                // falling back to the CardId registry.
                crate::card_effects::card_ethereal_inst(c)
                    || c.combat_var(crate::cards::VarKey::EtherealThisCombat) != 0
                    || player_has_hex
            })
        })
        .collect();
    for uid in ethereal {
        // Move from hand -> exhaust. The unwrap is safe because we
        // collected the uid from the hand pile in this same scope
        // and no intervening mutation has occurred.
        crate::cards::move_card(
            &mut state.player,
            uid,
            crate::cards::PileKind::Hand,
            crate::cards::PileKind::Exhaust,
        )
        .expect("uid was just observed in hand pile");
        dispatch_ethereal_exhaust(state, uid);
    }

    let turn_end_cards: smallvec::SmallVec<[crate::CardUid; 8]> = state
        .player
        .hand
        .iter()
        .copied()
        .filter(|uid| {
            // `state.cards` is a 1-based arena (uid `1` -> index `0`). Some
            // legacy unit-test fixtures push hand UIDs without a parallel
            // `state.cards` entry; `.get()` keeps those callers panic-free.
            let idx = uid.0.get() as usize - 1;
            state
                .cards
                .get(idx)
                .is_some_and(|card| has_turn_end_in_hand_effect(card.card_id))
        })
        .collect();
    let mut turn_end_cards = turn_end_cards.into_iter();
    while let Some(uid) = turn_end_cards.next() {
        // Defensive: card may have been removed from hand by a
        // listener that fired during a previous iteration's effect
        // (e.g., BECKON's after_damage_received -> some hypothetical
        // discard reaction). Mirrors Python's `if card not in self.hand`
        // guard at `combat.py:1002-1003`.
        if !state.player.hand.contains(&uid) {
            continue;
        }
        cards::move_card(
            &mut state.player,
            uid,
            cards::PileKind::Hand,
            cards::PileKind::Play,
        )
        .expect("uid was just observed in hand pile");

        // The pre-loop filter already restricted to UIDs that resolve in
        // `state.cards`; the index lookup is safe.
        let card_id = state.cards[uid.0.get() as usize - 1].card_id;
        let lost = execute_turn_end_in_hand_effect(state, uid, card_id);

        flush_rupture_deferred_strength(state);

        if state.is_over {
            if state.player_won {
                return StepResult::CombatWon;
            }
            // Debt still charges the run after lethal hand damage. Only
            // settle pending copies from this turn's original hand snapshot.
            for pending in turn_end_cards {
                let id = state.cards[pending.0.get() as usize - 1].card_id;
                if id == cards::CardId::Debt && state.player.hand.contains(&pending) {
                    execute_turn_end_in_hand_effect(state, pending, id);
                }
            }
            return StepResult::CombatLost;
        }
        let _ = lost;

        let ethereal_now = state.player.play.contains(&uid)
            && card_is_ethereal_at_play(state, &state.cards[uid.0.get() as usize - 1]);
        if ethereal_now {
            cards::move_card(
                &mut state.player,
                uid,
                cards::PileKind::Play,
                cards::PileKind::Exhaust,
            )
            .expect("uid was just placed in play pile");
            dispatch_ethereal_exhaust(state, uid);
        } else if state.player.play.contains(&uid) {
            cards::move_card(
                &mut state.player,
                uid,
                cards::PileKind::Play,
                cards::PileKind::Discard,
            )
            .expect("uid was just placed in play pile");
        }
    }

    if let Some(player_uid) = state.player.creature_uid {
        let mut budget: u32 = state.player.pending_retain_count;
        // Bead `sts2-rs-4zxc0`: post-au4l2 (commit 62d8c3ff)
        // `apply_power_to_player` routes through
        // `state.creatures[player_uid].powers`; `init_player_creature`
        // also clones the legacy `state.player.powers` into
        // `creature.powers`, so the creature's list is the canonical
        // union once the d03 mirror is up. Scan creature.powers only
        // when the mirror is set — chaining both surfaces would
        // double-count any pre-init power present in both lists.
        let scan_uids: smallvec::SmallVec<[crate::PowerUid; 8]> =
            crate::creature_by_id(&state.creatures, player_uid.0)
                .map(|c| c.powers.clone())
                .unwrap_or_default();
        for power_uid in scan_uids {
            if let Some(power) = state.powers.get_by_id(power_uid.0) {
                let is_retain = matches!(power.kind, crate::PowerKind::WellLaidPlans)
                    && state.game_version < crate::GameVersion::V0_111_0;
                if is_retain && power.amount > 0 {
                    budget = budget.saturating_add(u32::try_from(power.amount).unwrap_or(0));
                }
            }
        }
        state.player.pending_retain_count = budget;
    }
    let wlp_amount = state.player.pending_retain_count;
    if wlp_amount > 0 {
        let mut options: Vec<crate::ChoiceOption> = Vec::new();
        let hand_snapshot: smallvec::SmallVec<[crate::CardUid; 16]> =
            state.player.hand.iter().copied().collect();
        for uid in hand_snapshot {
            if state.player.retain_this_turn.contains(&uid) {
                continue;
            }
            let idx = uid.0.get() as usize - 1;
            if let Some(card) = state.cards.get(idx).filter(|c| c.uid == uid) {
                if crate::card_effects::card_retain_inst(card) {
                    continue;
                }
                options.push(crate::ChoiceOption {
                    card_id: card.card_id,
                    upgraded: card.upgraded,
                    card_uid: Some(uid),
                    source_pile: Some(crate::cards::PileKind::Hand),
                });
            }
        }
        if !options.is_empty() {
            #[allow(clippy::cast_possible_truncation)]
            let max_sel = wlp_amount.min(u32::from(u8::MAX)) as u8;
            state.player.pending_retain_count = 0;
            state.pending_wlp_retain_resume = true;
            state.request_card_choice(
                crate::ChoiceKind::RetainAtTurnEnd,
                options,
                /*min_select=*/ 0,
                max_sel,
                /*can_skip=*/ true,
            );
            // `request_card_choice` only opens the choice (it does NOT
            // auto-resolve a `min_select == 0` select), so a `pending_choice`
            // is now set — suspend.
            debug_assert!(state.pending_choice.is_some());
            return StepResult::PendingChoice;
        }
    }

    // No WLP select (no power, or no eligible card): run the flush tail
    // directly.
    end_player_turn_phase_two_flush_tail(state)
}

/// Flush-onward tail of [`end_player_turn_phase_two`], factored out so the
/// suspended Well-Laid Plans retain select (bead `sts2-rs-wlp-retain-select`)
/// can RESUME here after the player's pick lands. Rebuilds the per-turn retain
/// set from the explicit `retain_this_turn` flag (which now also carries any
/// WLP-chosen cards) plus the keyword-`Retain` instances, fires the
/// enchantment `before_flush` channel, performs the hand flush, the per-turn
/// card-var cleanup, the `after_turn_end` hooks/orb riders, the extra-turn
/// short-circuit, and finally advances the phase. Returns the same
/// [`StepResult`] the inlined tail used to.
fn end_player_turn_phase_two_flush_tail(state: &mut CombatState) -> StepResult {
    // Combat may have ended between the suspend point and the resume (e.g.
    // a listener that fired during a chained choice). Short-circuit.
    if state.is_over {
        return if state.player_won {
            StepResult::CombatWon
        } else {
            StepResult::CombatLost
        };
    }

    // Rebuild the retain set. (b) Explicitly-flagged cards still in hand —
    // this set now also holds any cards the player picked in the WLP retain
    // select (stamped by `resolve_retain_at_turn_end`).
    let mut retained: smallvec::SmallVec<[crate::CardUid; 16]> = smallvec::SmallVec::new();
    for uid in &state.player.retain_this_turn {
        if state.player.hand.contains(uid) && !retained.contains(uid) {
            retained.push(*uid);
        }
    }
    {
        let hand_snapshot: smallvec::SmallVec<[crate::CardUid; 16]> =
            state.player.hand.iter().copied().collect();
        for uid in hand_snapshot {
            if retained.contains(&uid) {
                continue;
            }
            let idx = uid.0.get() as usize - 1;
            if let Some(card) = state.cards.get(idx).filter(|c| c.uid == uid) {
                if crate::card_effects::card_retain_inst(card) {
                    retained.push(uid);
                }
            }
        }
    }

    // Bead `sts2-rs-6ynt.11`: enchantment `before_flush` channel.
    // Mirrors Python's `apply_enchantment_before_flush(self, owner)`
    // call at `combat.py:1024`, fired immediately before the flush
    // decision and per-card discard walk so SlumberingEssence cards
    // can tick down their cost while still in hand. Empty-bus
    // early-out is internal to the dispatcher.
    crate::enchantment_hooks::dispatch_before_flush(state);

    // Step 5: compute flush. `dispatch_should_flush` is relic-only
    // and defaults true; the first `false` from any relic listener
    // short-circuits to keep-hand semantics. At this pin no relic
    // overrides; the predicate is true.
    let mut flush_hand = hooks::dispatch_should_flush(state, &CombatLifecycleCtx::default());
    if state.player_power_amount(crate::PowerKind::RetainHand) > 0 {
        flush_hand = false;
    }
    if state.game_version >= crate::GameVersion::V0_111_0
        && state.player_power_amount(crate::PowerKind::WellLaidPlans) > 0
    {
        flush_hand = false;
    }
    if flush_hand {
        let to_discard: smallvec::SmallVec<[crate::CardUid; 16]> = state
            .player
            .hand
            .iter()
            .copied()
            .filter(|uid| !retained.contains(uid))
            .collect();
        for uid in to_discard {
            crate::cards::move_card(
                &mut state.player,
                uid,
                crate::cards::PileKind::Hand,
                crate::cards::PileKind::Discard,
            )
            .expect("uid was just observed in hand pile");
        }
        // After flush: hand is exactly the retain set. Until Phase 6
        // grows the retain flags `retained` is empty, so hand becomes
        // empty — matching Python's `self.hand = list(retained)`.
    } else {
        // No-flush path (e.g. Runic Pyramid relic in Phase 7): hand
        // reorders to `retained ++ remaining`. With `retained` empty
        // at this pin the hand stays as-is.
    }

    // Bead `sts2-rs-sah`: clear the per-turn retain state after the
    // flush has consumed it. Mirrors Python's
    // `combat.py:1047` (`self._pending_retain_count[player_id] = 0`)
    // and the per-card `single_turn_retain = False` reset in
    // `CardInstance.end_of_turn_cleanup` (`base.py:166`). The two are
    // collapsed into one block here because the side-table model
    // keeps both pieces of state on `PlayerCombatState`.
    state.player.retain_this_turn.clear();
    state.player.pending_retain_count = 0;
    state.player.sly_this_turn.clear();

    // Bookmark sees the retained hand with this turn's discounts still
    // active, before cleanup and before turn-end powers can draw cards.
    crate::relic_effects::bookmark::discount_retained_card(state);

    // Step 6: end_of_turn_cleanup. Python iterates every pile (hand /
    // draw / discard / exhaust / play) and calls `card.end_of_turn_cleanup`
    // on each card — typically resetting `current_cost` to `cost`,
    // clearing per-turn `Rage` extra damage, etc. Bead `sts2-rs-c68o`
    // wires the first concrete clearing: every card with
    // `VarKey::FreeThisTurn != 0` (set by InfernalBlade's random Attack
    // spawn) has the flag reset here. Remaining per-turn vars (Rage
    // extra damage etc.) follow when their cards land.
    clear_per_turn_card_vars(state);
    // Costs changed "this turn" end with the player's turn: a retained
    // Stomp, or a retained card cheapened by Enlightenment or rolled by
    // Snecko Oil, already shows its base cost during the enemy turn.
    state.restore_stomp_costs_for_turn_start();
    state.restore_pinpoint_costs_for_turn_start();
    state.restore_snecko_costs_for_turn_start();
    state.restore_wire_transient_costs_for_turn_start();

    if state.is_over || !state.enemy_uids.is_empty() {
        // Joss Paper counts the Ethereal batch only if we reach AfterTurnEnd.
        // Keep it out of the victory hook if an exhaust effect ended combat.
        let ethereal_count = std::mem::take(&mut state.combat_log.joss_paper_ethereal_count);
        match check_combat_end(state) {
            StepResult::Advanced => state.combat_log.joss_paper_ethereal_count = ethereal_count,
            end => return end,
        }
    }

    crate::coop::run_seat_stage(state, crate::coop::SeatRun::TurnEnd);
    if state.is_over {
        return check_combat_end(state);
    }
    state.combat_log.block_before_late_turn_end = state.player.block;
    if state.coop.seat_run.is_some() {
        return StepResult::Advanced;
    }
    // In v0.111 the ordered power walk handles Consuming Shadow itself.
    let shadow_first = state.game_version < crate::GameVersion::V0_111_0
        && consuming_shadow_precedes_temp_focus(state);
    if shadow_first {
        consuming_shadow_evoke(state);
        state.combat_log.block_before_late_turn_end = state.player.block;
    }
    hooks::dispatch_after_turn_end(state, &TurnSideCtx { side: Side::Player });
    after_turn_end_seated_inner(state, !shadow_first);
    crate::coop::each_teammate(state, after_turn_end_seated);
    finish_player_turn_end(state)
}

fn finish_player_turn_end(state: &mut CombatState) -> StepResult {
    if state.is_over || !state.enemy_uids.is_empty() {
        match check_combat_end(state) {
            StepResult::Advanced => {}
            end => return end,
        }
    }

    // Joss Paper can reshuffle after the hand flush and open a Stratagem
    // choice. Finish that draw before either side starts its next turn.
    if state.pending_choice.is_some() {
        state.pending_end_turn_resume = Some(crate::EndTurnResume::AfterPlayerTurnEnd);
        return StepResult::PendingChoice;
    }

    advance_after_player_turn_end(state);
    StepResult::Advanced
}

pub(crate) fn resume_after_player_turn_end(state: &mut CombatState) -> StepResult {
    if let Some(from) = state.combat_log.after_turn_end_resume.take() {
        crate::relic_effects::after_turn_end_in_obtain_order(state, from);
    }
    // Recheck combat end in case a deferred relic dealt lethal damage.
    match finish_player_turn_end(state) {
        StepResult::Advanced => end_turn_dispatch_from(state, 2),
        other => other,
    }
}

fn advance_after_player_turn_end(state: &mut CombatState) {
    // Bead `sts2-rs-vfzgs`: extra-turn short-circuit. If any listener
    // (currently `PaelsEye`) returns true, fire `after_taking_extra_turn`
    // (which lets the relic latch its `used_this_combat` flag) and
    // re-enter the player-turn-start phase. We deliberately do NOT
    // bump `state.round` here — Python's `combat.take_extra_turn`
    // (`core/combat.py`) re-runs the player turn within the same
    // round-number; the relic's `_used_this_combat` latch + the
    // `_any_cards_played` clear at side-turn-start are sufficient to
    // prevent infinite loops (cards played on the extra turn flip the
    // bit). The exhaust-hand body lives in the relic's `before_turn_end`
    // listener (PaelsEye); this short-circuit only handles re-entry.
    if hooks::dispatch_should_take_extra_turn(state, &CombatLifecycleCtx::default()) {
        // Latch the once-per-combat flag on any relic that opted in.
        // At this pin only PaelsEye (`shop_event.py`) consumes this
        // channel; its `_used_this_combat` flag is encoded as bit 0 of
        // `Relic.counter`. The matching `should_take_extra_turn`
        // predicate (hooks.rs) checks the same bit.
        for relic in &mut state.relics {
            if relic.is_melted {
                continue;
            }
            if relic.kind == crate::RelicKind::PaelsEye {
                relic.counter |= 0b01;
            }
        }
        hooks::dispatch_after_taking_extra_turn(state, &CombatLifecycleCtx::default());
        hooks::ambergris_after_taking_extra_turn_v0111(state);
        state.combat_log.extra_turns_taken_this_combat = state
            .combat_log
            .extra_turns_taken_this_combat
            .saturating_add(1);
        state.phase = CombatPhase::PlayerTurnStart;
        return;
    }

    // Step 9: advance phase to EnemyTurnStart. P3-4 (sts2-rs-x6i)
    // implements the enemy turn-start handler that consumes this
    // phase; P3-7 (sts2-rs-e3k) wires the play-loop call site that
    // dispatches `Action::EndTurn` through phase_one -> phase_two ->
    // enemy turn.
    state.phase = CombatPhase::EnemyTurnStart;
}

/// The seated player's share of the side's `AfterTurnEnd` that is not on the
/// power bus: relics, Smoggy's Smog clear and pre-v0.111 Consuming Shadow.
/// Run for us, then for each teammate seated.
fn after_turn_end_seated(state: &mut CombatState) {
    after_turn_end_seated_inner(state, true);
}

/// sls2：玩家能力列表里 Consuming Shadow 是否排在所有临时集中能力（Focused Strike / Hotfix）之前（且两者都有）。
fn consuming_shadow_precedes_temp_focus(state: &CombatState) -> bool {
    for uid in state.player_power_uids() {
        match state.powers.get_by_id(uid.0).map(|p| p.kind) {
            Some(crate::PowerKind::ConsumingShadow) => return true,
            Some(crate::PowerKind::FocusedStrike | crate::PowerKind::Hotfix
                | crate::PowerKind::HyperbeamFocusDown | crate::PowerKind::Synchronize) => return false,
            _ => {}
        }
    }
    false
}

fn after_turn_end_seated_inner(state: &mut CombatState, with_consuming_shadow: bool) {
    crate::monster_power_effects::smoggy_after_side_turn_end(state);

    if with_consuming_shadow && state.game_version < crate::GameVersion::V0_111_0 {
        let before = state.player.block;
        consuming_shadow_evoke(state);
        state.combat_log.block_before_late_turn_end += state.player.block - before;
    }

    // Parrying Shield checks after the block from evoking a Frost orb.
    // Bead `sts2-rs-j87`: parallel relic-effects bus drain.
    let live = relic_guarded_channel_live(state, GuardedChannel::AfterTurnEnd);
    let _ = dispatch_if_live(state, live, crate::EffectResult::NotImplemented, |state| {
        crate::relic_effects::dispatch_after_turn_end(state, Side::Player)
    });
}

pub(crate) fn consuming_shadow_evoke(state: &mut CombatState) {
    if !state.is_over {
        let stacks = state.player_power_amount(crate::PowerKind::ConsumingShadow);
        if stacks > 0 && state.player.orbs.slots.iter().any(|o| !o.is_empty()) {
            for _ in 0..stacks {
                if state.is_over || !state.player.orbs.slots.iter().any(|o| !o.is_empty()) {
                    break;
                }
                crate::orbs::evoke_last(state);
            }
        }
    }
}

/// Resume the suspended end-of-turn flush after a Well-Laid Plans retain
/// select resolves (bead `sts2-rs-wlp-retain-select`). Runs the flush tail
/// (which the suspend in [`end_player_turn_phase_two`] parked) and then the
/// REMAINDER of the [`end_turn_dispatch`] chain — enemy turn-start / exec /
/// end and the next player turn-start — so a `Action::EndTurn` that paused for
/// the retain pick settles back to the resting `PlayerPlayPhase` exactly like a
/// non-suspended end turn. Mirrors `end_turn_dispatch`'s tail-call order and
/// its first-non-`Advanced` short-circuit (a mid-chain combat-end or a fresh
/// turn-start `PendingChoice` propagates up). Called from
/// `resolve_choice_action` once the `RetainAtTurnEnd` choice clears.
pub(crate) fn resume_wlp_retain_flush(state: &mut CombatState) -> StepResult {
    // Finish phase two (flush, cleanup, after_turn_end, extra-turn check,
    // phase advance). May return a non-Advanced result (combat ended, or an
    // extra-turn re-entry left the phase at PlayerTurnStart).
    let tail = end_player_turn_phase_two_flush_tail(state);
    // A teammate's stage stops at its end (`crate::coop::SeatRun`).
    if !matches!(tail, StepResult::Advanced) || state.coop.seat_run.is_some() {
        return tail;
    }
    // Continue the rest of the chain. `end_player_turn_phase_two` already ran;
    // `end_player_turn_phase_one` ran before the suspend. Each step guards its
    // own combat-end short-circuit and phase advance.
    type PhaseFn = fn(&mut CombatState) -> StepResult;
    const REST: &[PhaseFn] = &[
        enemy_turn_start,
        enemy_turn_exec,
        enemy_turn_end,
        start_player_turn,
    ];
    for step in REST {
        let result = step(state);
        if !matches!(result, StepResult::Advanced) {
            return result;
        }
    }
    StepResult::Advanced
}

/// Execute one card's `_execute_turn_end_in_hand_effect` body. Mirrors
/// `sts2-rl-agent@01c094d:sts2_env/core/combat.py:2352-2443`.
///
/// Returns the HP loss applied (0 for non-damaging effects). The caller
/// uses the result for diagnostics; combat-end is observed via
/// `state.is_over` after this returns (set by `apply_damage_to_player`
/// when the player drops to 0 HP).
///
/// **Owner**: at this Rust pin the only owner is the primary player.
/// Python's `getattr(card, "owner", None) or self.primary_player`
/// degrades to `primary_player` because cards do not carry an `owner`
/// attribute in the simulator's data model — every curse in this list
/// resolves to the player. The Rust port follows suit; ally / co-op
/// curses (if they ever land) will need a per-card owner field threaded
/// through `cards::Card`.
///
/// Bead `sts2-rs-6ynt.3.1`.
fn execute_turn_end_in_hand_effect(
    state: &mut CombatState,
    card_uid: crate::CardUid,
    card_id: cards::CardId,
) -> i32 {
    use crate::card_effects::apply_power_to_creature;
    match card_id {
        // 6 unblockable HP loss (Python `combat.py:2369-2378`).
        cards::CardId::Beckon => {
            let _ = apply_damage_to_player(
                state,
                CreatureRef::Player,
                6,
                ValueProps::UNBLOCKABLE
                    .union(ValueProps::UNPOWERED)
                    .union(ValueProps::MOVE),
                Some(card_id),
            );
            6
        }
        // 2 self-damage (no UNBLOCKABLE — Python uses
        // `deal_damage(props=UNPOWERED|MOVE)` at `combat.py:2381-2389`,
        // so the player's own block can absorb).
        cards::CardId::Burn => {
            let _ = apply_damage_to_player(
                state,
                CreatureRef::Player,
                2,
                ValueProps::UNPOWERED.union(ValueProps::MOVE),
                Some(card_id),
            );
            2
        }
        cards::CardId::Toxic => {
            let _ = apply_damage_to_player(
                state,
                CreatureRef::Player,
                5,
                ValueProps::UNPOWERED.union(ValueProps::MOVE),
                Some(card_id),
            );
            5
        }
        cards::CardId::Infection => {
            let _ = apply_damage_to_player(
                state,
                CreatureRef::Player,
                3,
                ValueProps::UNPOWERED.union(ValueProps::MOVE),
                Some(card_id),
            );
            3
        }
        // 13 unblockable HP loss (Python `combat.py:2391-2400`).
        cards::CardId::BadLuck => {
            let _ = apply_damage_to_player(
                state,
                CreatureRef::Player,
                13,
                ValueProps::UNBLOCKABLE
                    .union(ValueProps::UNPOWERED)
                    .union(ValueProps::MOVE),
                Some(card_id),
            );
            13
        }
        cards::CardId::Debt => {
            let lost = 10.min(state.gold.max(0));
            state.gold -= lost;
            0
        }
        // 2 self-damage, identical shape to BURN (Python
        // `combat.py:2407-2415`).
        cards::CardId::Decay => {
            let _ = apply_damage_to_player(
                state,
                CreatureRef::Player,
                2,
                ValueProps::UNPOWERED.union(ValueProps::MOVE),
                Some(card_id),
            );
            2
        }
        // Apply WEAK 1 to owner (Python `combat.py:2417-2423`).
        // **Divergence**: Python sets `skip_next_tick = True` when the
        // owner did not previously have WEAK; the Rust `Power` POD has
        // no `skip_next_tick` field at this pin (see hooks.rs:2302).
        // Net: the freshly-applied WEAK ticks at the very next enemy
        // turn-end (one extra tick than Python). Recorded in
        // `tests/parity/known_divergences.md`.
        cards::CardId::Doubt => {
            if let Some(player_uid) = state.player.creature_uid {
                apply_power_to_creature(state, player_uid, crate::PowerKind::Weak, 1);
            }
            0
        }
        cards::CardId::Regret => {
            let hand_size = state.cards[card_uid.0.get() as usize - 1]
                .combat_var(VarKey::RegretHandSize);
            if hand_size == 0 {
                return 0;
            }
            let _ = apply_damage_to_player(
                state,
                CreatureRef::Player,
                hand_size,
                ValueProps::UNBLOCKABLE
                    .union(ValueProps::UNPOWERED)
                    .union(ValueProps::MOVE),
                Some(card_id),
            );
            hand_size
        }
        // Apply FRAIL 1 to owner (Python `combat.py:2437-2442`). Same
        // skip_next_tick divergence as DOUBT.
        cards::CardId::Shame => {
            if let Some(player_uid) = state.player.creature_uid {
                apply_power_to_creature(state, player_uid, crate::PowerKind::Frail, 1);
            }
            0
        }
        cards::CardId::Wither => {
            let level = state
                .cards
                .get(card_uid.0.get() as usize - 1)
                .map_or(0, |c| c.combat_var(cards::VarKey::WitherFakeUpgradeLevel));
            let dmg = 3 + 3 * level.max(0);
            let _ = apply_damage_to_player(
                state,
                CreatureRef::Player,
                dmg,
                ValueProps::UNPOWERED.union(ValueProps::MOVE),
                Some(card_id),
            );
            dmg
        }
        // Predicate filter at the call site already restricts to the
        // turn-end-in-hand set; defensive `_ => 0` keeps the helper total.
        _ => 0,
    }
}

pub fn enemy_turn_start(state: &mut CombatState) -> StepResult {
    // Step 1: combat-end short-circuit.
    if state.is_over {
        return if state.player_won {
            StepResult::CombatWon
        } else {
            StepResult::CombatLost
        };
    }

    // An extra player turn skips the enemy side (see
    // [`extra_player_turn_pending`]).
    if extra_player_turn_pending(state) {
        return StepResult::Advanced;
    }

    debug_assert_eq!(state.phase, CombatPhase::EnemyTurnStart);

    // Step 2: set side to Enemy.
    state.side = Side::Enemy;
    // Iteration can trigger on the first Status drawn on either side's turn.
    state.combat_log.status_cards_drawn_this_turn = 0;
    // Enemy-turn auto-plays have their own first attack/skill for effects
    // such as Nostalgia and Lethality. Reset before any draw can trigger one.
    state.player.cards_played_this_turn = [0; 5];
    for ally in &mut state.allies {
        ally.cards_played_this_turn = [0; 5];
    }

    // Step 3: fire before_side_turn_start(ENEMY). Side is explicit here
    // because `TurnSideCtx::default()` is `Side::Player`; we must pass
    // `Side::Enemy` to keep listener guards (e.g. Poison's
    // `owner.side == ctx.side` check) firing for enemy-side powers.
    hooks::dispatch_before_side_turn_start(state, &TurnSideCtx { side: Side::Enemy });
    // Bead `sts2-rs-j87`: parallel relic-effects bus drain.
    relic_side_dispatch(state, PlannedChannel::BeforeSideTurnStart, |state| {
        let _ = crate::relic_effects::dispatch_before_side_turn_start(state, Side::Enemy);
    });

    // Step 4: per alive enemy, clear block + fire after_block_cleared.
    // Python's `self.alive_enemies` filter is `current_hp > 0`. We
    // collect the alive-enemy indices first to avoid borrow conflicts
    // when calling the dispatcher (which holds `&CombatState`) mid-walk.
    // Index-based to match the iteration order of `enemy_uids`
    // (canonical insertion order, also used by `iter_power_listeners`).
    let alive_enemy_indices: smallvec::SmallVec<[usize; 8]> = state
        .enemy_uids
        .iter()
        .filter_map(|uid| {
            crate::creature_pos(&state.creatures, uid.0)
                .filter(|&i| state.creatures[i].current_hp > 0)
        })
        .collect();
    for idx in alive_enemy_indices {
        let ctx = hooks::BlockClearedCtx {
            cleared: Some(hooks::CreatureRef::Enemy(crate::CreatureUid(
                state.creatures[idx].id,
            ))),
        };
        match hooks::block_clear_preventer(state, &ctx) {
            Some(preventer) => hooks::dispatch_after_preventing_block_clear(state, preventer, &ctx),
            None => state.creatures[idx].block = 0,
        }
        hooks::dispatch_after_block_cleared(state, &ctx);
        // Bead `sts2-rs-1h8q` ch.2: relic-bus mirror.
        if relic_channel_live(state, PlannedChannel::AfterBlockCleared) {
            let _ = crate::relic_effects::dispatch_after_block_cleared(state, &ctx);
        }
    }

    // Step 5: fire after_side_turn_start(ENEMY). (The synthetic
    // `on_turn_start_own_side` walk is gone — see the matching comment in
    // [`start_player_turn`].)
    hooks::dispatch_after_side_turn_start(state, &TurnSideCtx { side: Side::Enemy });
    // Bead `sts2-rs-j87`: parallel relic-effects bus drain.
    relic_side_dispatch(state, PlannedChannel::AfterSideTurnStart, |state| {
        let _ = crate::relic_effects::dispatch_after_side_turn_start(state, Side::Enemy);
    });

    // Step 6: Poison can kill the last primary without setting is_over.
    // Resolve victory before surviving minions can perform their intents.
    if state.is_over || !state.enemy_uids.is_empty() {
        match check_combat_end(state) {
            StepResult::Advanced => {}
            end => return end,
        }
    }

    // Step 7: advance phase to EnemyTurnExec. P3-5 (sts2-rs-hrz)
    // implements the per-enemy intent-perform loop that consumes
    // this phase.
    state.phase = CombatPhase::EnemyTurnExec;

    StepResult::Advanced
}

pub(crate) fn is_acting_reattach_corpse(state: &CombatState, c: &crate::Creature) -> bool {
    c.current_hp <= 0
        && c.ai
            .as_ref()
            .is_some_and(|ai| matches!(ai.current_state_id(), "DEAD" | "REATTACH"))
        && state
            .powers
            .present_kinds()
            .contains(crate::PowerKind::Reattach)
        && c.powers.iter().any(|puid| {
            state
                .powers
                .get_by_id(puid.0)
                .is_some_and(|p| p.kind == crate::PowerKind::Reattach)
        })
}

pub fn enemy_turn_exec(state: &mut CombatState) -> StepResult {
    // Step 1: combat-end short-circuit.
    if state.is_over {
        return if state.player_won {
            StepResult::CombatWon
        } else {
            StepResult::CombatLost
        };
    }

    // An extra player turn skips the enemy side (see
    // [`extra_player_turn_pending`]).
    if extra_player_turn_pending(state) {
        return StepResult::Advanced;
    }

    debug_assert_eq!(state.phase, CombatPhase::EnemyTurnExec);

    // Step 2: snapshot alive-enemy (uid, intent) pairs. We collect into a
    // SmallVec to release the immutable borrow on `state.creatures` and
    // `state.enemy_uids` before the mutable per-enemy perform loop.
    // Iteration order matches `enemy_uids` (canonical insertion order,
    // also used by `iter_power_listeners`).
    let acting_enemies: smallvec::SmallVec<[(CreatureUid, Option<Intent>); 8]> = state
        .enemy_uids
        .iter()
        .filter_map(|uid| {
            crate::creature_by_id(&state.creatures, uid.0)
                .filter(|c| c.current_hp > 0 || is_acting_reattach_corpse(state, c))
                .and_then(|c| match c.intent {
                    Some(i) => Some((*uid, Some(i))),
                    None if is_acting_reattach_corpse(state, c) => Some((*uid, None)),
                    None => None,
                })
        })
        .collect();

    if state
        .powers
        .present_kinds()
        .contains(crate::PowerKind::Illusion)
    {
        let reviving_indices: smallvec::SmallVec<[usize; 4]> = state
            .enemy_uids
            .iter()
            .filter_map(|uid| {
                state.creatures.iter().position(|c| {
                    c.id == uid.0
                        && c.current_hp <= 0
                        && c.powers.iter().any(|puid| {
                            state
                                .powers
                                .get_by_id(puid.0)
                                .is_some_and(|p| p.kind == crate::PowerKind::Illusion)
                        })
                })
            })
            .collect();
        for idx in reviving_indices {
            state.creatures[idx].current_hp = state.creatures[idx].max_hp;
        }
    }

    let adaptable_corpse_uids: smallvec::SmallVec<[CreatureUid; 4]> = if state
        .powers
        .present_kinds()
        .contains(crate::PowerKind::Adaptable)
    {
        state
            .enemy_uids
            .iter()
            .filter(|uid| {
                state.creatures.iter().any(|c| {
                    c.id == uid.0
                        && c.current_hp <= 0
                        && c.powers.iter().any(|puid| {
                            state
                                .powers
                                .get_by_id(puid.0)
                                .is_some_and(|p| p.kind == crate::PowerKind::Adaptable)
                        })
                })
            })
            .copied()
            .collect()
    } else {
        smallvec::SmallVec::new()
    };
    for uid in adaptable_corpse_uids {
        if let Some(handler) = crate::enemy_death_effects::lookup(crate::PowerKind::Adaptable) {
            handler(state, uid);
        }
    }

    // Step 3+: the perform walk (with per-monster `on_move_performed`) and the phase
    // advance live in [`run_enemy_perform_walk`] so a mid-turn blocking player
    // choice can suspend the walk between hits or monsters.
    run_enemy_perform_walk(state, acting_enemies, 0, None)
}

fn run_enemy_perform_walk(
    state: &mut CombatState,
    acting_enemies: smallvec::SmallVec<[(CreatureUid, Option<Intent>); 8]>,
    start_index: usize,
    mut resume: Option<crate::PendingMultiAttack>,
) -> StepResult {
    // Step 3: per alive enemy, perform their current intent; check
    // combat-end after each perform. The `perform_intent` helper
    // returns `CombatLost` if the player dropped to 0 HP mid-perform;
    // the outer loop short-circuits in that case (matching Python's
    // `if self.is_over: return` at combat.py:1081-1082).
    //
    // Bead sts2-rs-o7r (P3-stretch): after a successful perform, record
    // the executed intent into `creature.intent_history` BEFORE the
    // step-4 next-intent roll. This is the analogue of Python's
    // `ai.on_move_performed()` (state_machine.py:67-71) which advances
    // the per-monster move state machine. Without this record, the
    // step-4 roll sees a `last_kind=None` history every turn and
    // multi-state monsters collapse to their turn-0 intent forever.
    let mut slot = start_index;
    while slot < acting_enemies.len() {
        let mut multi_attack = resume.take();
        let (enemy_uid, _) = acting_enemies[slot];
        slot += 1;
        // An earlier move can kill a later attacker via Necro Mastery.
        // Recheck eligibility before executing any part of its move.
        let Some(idx) = crate::creature_pos(&state.creatures, enemy_uid.0) else {
            continue;
        };
        let c = &state.creatures[idx];
        if c.current_hp <= 0 && !is_acting_reattach_corpse(state, c) {
            continue;
        }
        let intent = c.intent;
        let performed_state = c.ai.as_ref().map(crate::monster_ai::MonsterAi::current_state_id);
        if multi_attack.is_none() {
            if let Some(ai) = state.creatures[idx].ai.as_mut() {
                ai.begin_move();
            }
        }
        let result = perform_intent_with_resume(state, enemy_uid, intent, &mut multi_attack);
        if multi_attack.is_some() {
            // The move is still in progress. Record it only after its last hit.
            state.pending_enemy_exec_resume = Some(crate::PendingEnemyExecResume {
                acting: acting_enemies,
                next_index: slot - 1,
                multi_attack,
            });
            return StepResult::PendingChoice;
        }
        if let (Some(performed), Some(idx)) = (
            performed_state,
            crate::creature_pos(&state.creatures, enemy_uid.0),
        ) {
            let acted = {
                let c = &state.creatures[idx];
                c.current_hp > 0 || is_acting_reattach_corpse(state, c)
            };
            if acted {
                if let Some(ai) = state.creatures[idx].ai.as_mut() {
                    ai.on_move_performed_state(performed);
                }
            }
        }
        if matches!(result, StepResult::CombatWon | StepResult::CombatLost) {
            // Even on combat-end, the just-performed intent's history
            // bookkeeping is moot — combat won't roll another intent.
            return result;
        }
        // Defensive: a future before/after_damage_received listener
        // (e.g. Phase-7 reflective Thorns from the player back at the
        // enemy) could flip is_over via a non-player-death path. The
        // explicit re-check matches `combat.py:1080-1082`.
        if state.is_over {
            return if state.player_won {
                StepResult::CombatWon
            } else {
                StepResult::CombatLost
            };
        }
        // Record on the enemy that just acted (if it survived — a
        // mid-perform Thorns/poison death is a Phase-7 corner case but
        // we guard defensively). Looking up by uid mirrors how step 4
        // re-resolves; the enemy's perform_intent call already used
        // `&mut state` so we re-find here without a borrow conflict.
        if let Some(idx) = crate::creature_pos(&state.creatures, enemy_uid.0)
            .filter(|&i| state.creatures[i].current_hp > 0)
        {
            if let Some(i) = intent {
                state.creatures[idx].intent_history.record(i);
            }
        }

        // Bead sts2-rs-79tv9 (dvqa1.2): cross-creature AfterDeath
        // dispatch. See [`dispatch_after_death_listeners`] doc-comment
        // for the per-`(dead, witness)` iteration semantics.
        dispatch_after_death_listeners(state);

        // Thorns can kill the last primary without setting is_over.
        // Resolve victory before any remaining minion takes its turn.
        if slot < acting_enemies.len() && combat_is_ending(state) {
            match check_combat_end(state) {
                StepResult::Advanced => {}
                end => return end,
            }
        }

        // A reaction to the move (e.g. a Stratagem pick on damage) can
        // block the turn just like a choice requested by the monster.
        if state.pending_choice.is_some() {
            state.pending_enemy_exec_resume = Some(crate::PendingEnemyExecResume {
                acting: acting_enemies,
                next_index: slot,
                multi_attack: None,
            });
            return StepResult::PendingChoice;
        }
    }



    // Step 5: advance phase. P3-6 (sts2-rs-p1n) consumes EnemyTurnEnd.
    state.phase = CombatPhase::EnemyTurnEnd;

    StepResult::Advanced
}

/// Resume the enemy turn once the blocking choice and its draw have resolved.
///
/// Finishes the parked perform walk (the monsters that had not yet acted, then
/// the `on_move_performed` walk + the `EnemyTurnExec -> EnemyTurnEnd` advance),
/// then runs the rest of what `end_turn_dispatch` still owes: `enemy_turn_end`
/// (turn-end hooks, next-intent roll, round increment) and `start_player_turn`.
/// Same shape as [`resume_end_turn_after_before_turn_end`] — each sub-step
/// guards its own combat-end short-circuit and phase advance.
///
/// A no-op returning `Advanced` if nothing is parked (defensive: the caller
/// already checks).
pub(crate) fn resume_enemy_turn_exec(state: &mut CombatState) -> StepResult {
    let Some(parked) = state.pending_enemy_exec_resume.take() else {
        return StepResult::Advanced;
    };
    let walk = run_enemy_perform_walk(state, parked.acting, parked.next_index, parked.multi_attack);
    if !matches!(walk, StepResult::Advanced) {
        // Either combat ended mid-walk, or a LATER monster raised its own
        // blocking choice (a second KnowledgeDemon in one roster) and re-parked.
        return walk;
    }
    type PhaseFn = fn(&mut CombatState) -> StepResult;
    const REST: &[PhaseFn] = &[enemy_turn_end, start_player_turn];
    for step in REST {
        let result = step(state);
        if !matches!(result, StepResult::Advanced) {
            return result;
        }
    }
    StepResult::Advanced
}

fn open_monster_curse_select(state: &mut CombatState) {
    let Some(counter) = state.pending_curse_choice else {
        return;
    };
    if state.pending_choice.is_some() {
        return;
    }
    let alt = match counter {
        0 => crate::cards::CardId::MindRot,
        1 => crate::cards::CardId::SlothStatus,
        _ => crate::cards::CardId::WasteAway,
    };
    let mk = |card_id| crate::ChoiceOption {
        card_id,
        upgraded: false,
        card_uid: None,
        source_pile: None,
    };
    state.pending_choice = Some(crate::PendingChoice {
        kind: crate::ChoiceKind::MonsterCurseSelect,
        options: vec![mk(crate::cards::CardId::Disintegration), mk(alt)],
        min_select: 1,
        max_select: 1,
        can_skip: false,
        post_effect: None,
        // Single-pick: no sequential accumulation. Bead `sts2-rs-sopgf`.
        picked: smallvec::SmallVec::new(),
    });
}

/// Per-intent dispatcher: route `intent` to the appropriate execution
/// path. Returns `StepResult::CombatLost` if the player dropped to 0 HP
/// mid-perform; otherwise `StepResult::Advanced`.
///
/// Phase-3 scope: only `Attack` and `MultiAttack` execute real effects
/// (via [`apply_damage_to_player`]). All other variants are stubbed
/// no-ops with TODO citations to the Phase-5 `effect_fn` DSL — the
/// structural call site is preserved so Phase 5 only needs to swap the
/// stub bodies for real implementations.
/// Cross-creature AfterDeath dispatch — bead `sts2-rs-79tv9` (dvqa1.2).
///
/// Drains `state.combat_log.newly_dead_this_turn` and, for every
/// `dead` uid recorded there, walks every other alive creature and
/// fires its [`crate::monster_ai::MonsterAi::after_death`] listener
/// (if registered) once per `(dead, witness)` pair. The
/// `newly_dead_this_turn` carrier is cleared eagerly so a subsequent
/// `perform_intent` does not re-fire on the same death; the
/// `TurnEvents::reset_per_turn` clear remains as defense-in-depth.
///
/// Iteration: the witnesses are snapshotted before the first listener
/// fires, so each `(dead, witness)` pair is observed exactly once
/// even if a listener mutates the surviving-creatures set.
///
/// Use sites: called from the per-enemy `perform_intent` loop above
/// (`combat_loop.rs:1683-ish`). The player's death does not flow
/// through this carrier (player is excluded at the
/// `apply_damage_full` Step-5 recording site, bead `sts2-rs-ar9ll`).
pub(crate) fn dispatch_after_death_listeners(state: &mut CombatState) {
    if state.combat_log.newly_dead_this_turn.is_empty() {
        return;
    }
    let dead_list: smallvec::SmallVec<[CreatureUid; 4]> = state
        .combat_log
        .newly_dead_this_turn
        .iter()
        .copied()
        .collect();
    state.combat_log.newly_dead_this_turn.clear();
    for dead in dead_list {
        let listeners: smallvec::SmallVec<
            [(CreatureUid, fn(&mut CombatState, CreatureUid, CreatureUid)); 4],
        > = state
            .creatures
            .iter()
            .filter_map(|c| {
                if c.current_hp <= 0 || c.id == dead.0 {
                    return None;
                }
                let ai = c.ai.as_ref()?;
                let f = ai.after_death?;
                Some((CreatureUid(c.id), f))
            })
            .collect();
        for (owner, f) in listeners {
            f(state, dead, owner);
        }
    }
}

#[cfg(test)]
fn perform_intent(
    state: &mut CombatState,
    enemy_uid: CreatureUid,
    intent: Option<Intent>,
) -> StepResult {
    perform_intent_with_resume(state, enemy_uid, intent, &mut None)
}

fn perform_intent_with_resume(
    state: &mut CombatState,
    enemy_uid: CreatureUid,
    intent: Option<Intent>,
    multi_attack: &mut Option<crate::PendingMultiAttack>,
) -> StepResult {
    let resume = multi_attack.take();
    let dealer = CreatureRef::Enemy(enemy_uid);
    // Forensics frame (`damage_trace`): names the acting monster and its
    // telegraphed intent, so a trace row separates "the enemy hit me" from
    // "a reactive power on the enemy hit me during its move".
    let _trace = if crate::damage_trace::armed() {
        let who = state
            .creatures
            .iter()
            .find(|c| c.id == enemy_uid.0)
            .map_or_else(|| "?".to_string(), |c| c.monster_id.0.to_string());
        let kind = intent.map_or_else(|| "None".to_string(), |i| format!("{:?}", i.kind()));
        Some(crate::damage_trace::push_source(format!(
            "intent:{who}:{kind}"
        )))
    } else {
        None
    };
    if resume.is_none() && crate::event_log::armed(state) {
        let who = crate::event_log::LogCreature::of_uid(state, enemy_uid);
        let move_id = state
            .creatures
            .iter()
            .find(|c| c.id == enemy_uid.0)
            .and_then(|c| {
                c.ai.as_ref()
                    .map(crate::monster_ai::MonsterAi::current_state_id)
            })
            .unwrap_or("?");
        crate::event_log::record(
            state,
            crate::event_log::EventLogEntry::MonsterMove {
                monster: who,
                move_id,
            },
        );
    }
    let props = ValueProps::MOVE;

    // Bead `sts2-rs-k27e`: per-move effect_fn extracted up-front and
    // fired regardless of intent variant. Python's `MoveState.effect`
    // body runs once per performed move whether it's an attack
    // (FrogKnight BEETLE_CHARGE flips `_state["beetle_charged"]`
    // alongside damage delivery) or a pure side-effect (Entomancer
    // PHEROMONE_SPIT). The pnv5 wiring originally fired effect_fn only
    // for non-attack intents — that path is preserved below for the
    // intents it shipped against, but Attack / MultiAttack now also
    // dispatch effect_fn after damage so the FrogKnight CounterAware
    // gate can flip its counter.
    let (attack_effect_fn, attack_move_id) = if matches!(
        intent,
        Some(Intent::Attack { .. } | Intent::MultiAttack { .. } | Intent::DeathBlow { .. })
    ) {
        crate::creature_by_id(&state.creatures, enemy_uid.0)
            .filter(|c| c.current_hp > 0)
            .and_then(|c| {
                c.ai.as_ref()
                    .map(|ai| (Some(ai.current_move().effect), Some(ai.current_state_id())))
            })
            .unwrap_or((None, None))
    } else {
        (None, None)
    };

    // Living Fog's new Gas Bomb is already present when Bloat damage is reflected.
    let effect_before_damage = matches!(intent, Some(Intent::Attack { .. }))
        && matches!(attack_move_id, Some("THIEVERY_MOVE" | "BLOAT"));
    if effect_before_damage {
        if let Some(effect) = attack_effect_fn {
            effect(state, enemy_uid);
        }
    }
    let attack_effect_fn = if effect_before_damage {
        None
    } else {
        attack_effect_fn
    };

    match intent {
        Some(Intent::Attack { damage }) => {
            let suck = attacker_suck_amount(state, enemy_uid);
            let hp_before = (suck > 0).then(|| suck_witness(state));
            let result = apply_damage_to_player(state, dealer, damage, props, None);
            if let Some(end) = result {
                return end;
            }
            hit_allies(state, dealer, damage, props);
            consume_attacker_vigor(state, enemy_uid);
            let sucked_hits =
                i32::from(hp_before.is_some_and(|before| suck_hit_landed(state, before)));
            apply_suck_strength(state, enemy_uid, suck, sucked_hits);
            if let Some(effect) = attack_effect_fn {
                effect(state, enemy_uid);
            }
        }
        Some(Intent::DeathBlow { damage }) => {
            let suck = attacker_suck_amount(state, enemy_uid);
            let hp_before = (suck > 0).then(|| suck_witness(state));
            let result = apply_damage_to_player(state, dealer, damage, props, None);
            if let Some(end) = result {
                return end;
            }
            hit_allies(state, dealer, damage, props);
            consume_attacker_vigor(state, enemy_uid);
            let sucked_hits =
                i32::from(hp_before.is_some_and(|before| suck_hit_landed(state, before)));
            apply_suck_strength(state, enemy_uid, suck, sucked_hits);
            if let Some(effect) = attack_effect_fn {
                effect(state, enemy_uid);
            }
            // Self-destruct fires its own death hooks even if retaliation
            // already killed the attacker during the hit.
            if let Some(c) = crate::creature_by_id_mut(&mut state.creatures, enemy_uid.0) {
                c.current_hp = 0;
                let ctx = hooks::AfterDeathCtx {
                    dead: enemy_uid,
                    dead_side: crate::Side::Enemy,
                };
                hooks::dispatch_after_death(state, &ctx);
                let _ = crate::relic_effects::dispatch_after_death(state, &ctx);
                hooks::dispatch_card_after_death(state);
            }
        }
        Some(Intent::Escape) => {
            let effect_fn = state
                .creatures
                .iter()
                .find(|c| c.id == enemy_uid.0 && c.current_hp > 0)
                .and_then(|c| c.ai.as_ref().map(|ai| ai.current_move().effect));
            if let Some(effect) = effect_fn {
                effect(state, enemy_uid);
            }
            if let Some(c) = state
                .creatures
                .iter_mut()
                .find(|c| c.id == enemy_uid.0 && c.current_hp > 0)
            {
                c.current_hp = 0;
                if let Some(k) = c.species {
                    state.sls2_escaped_species.push(k);
                }
                state.escaped_creatures += 1;
            }
        }
        Some(Intent::MultiAttack { damage, hits }) => {
            // Mirrors Python's `multi_attack_intent` at
            // `sts2_env/monsters/intents.py`: one `deal_damage` call per
            // hit, each running the full `modify_damage` / block /
            // `modify_hp_lost` / `after_damage` cycle. The `hits` count
            // is a `u8` (intent.rs); we cast to a loop counter directly.
            //
            // Bead sts2-rs-v7isp: between hits, re-check that the dealer
            // is still alive. Reflective Thorns / FlameBarrier on the
            // player can kill the dealer mid-chain (2nd hit reflects
            // lethal damage back); without this guard the remaining
            // hits would land from a 0-HP dealer and the post-loop
            // `effect_fn` would fire on a dead enemy. Python guards
            // each hit on `dealer.is_alive` for the same reason.
            let suck = attacker_suck_amount(state, enemy_uid);
            let mut sucked_hits = resume.map_or(0, |r| r.sucked_hits);
            let hits = resume.map_or(hits, |r| r.remaining_hits);
            for remaining_hits in (1..=hits).rev() {
                let dealer_alive = state
                    .creatures
                    .iter()
                    .any(|c| c.id == enemy_uid.0 && c.current_hp > 0);
                if !dealer_alive {
                    break;
                }
                // Centennial Puzzle can reshuffle into a Stratagem choice.
                // Finish that draw before applying any more damage.
                if state.pending_choice.is_some() {
                    *multi_attack = Some(crate::PendingMultiAttack {
                        remaining_hits,
                        sucked_hits,
                    });
                    return StepResult::PendingChoice;
                }
                let hp_before = (suck > 0).then(|| suck_witness(state));
                let result = apply_damage_to_player(state, dealer, damage, props, None);
                if let Some(end) = result {
                    return end;
                }
                hit_allies(state, dealer, damage, props);
                if hp_before.is_some_and(|before| suck_hit_landed(state, before)) {
                    sucked_hits += 1;
                }
            }
            consume_attacker_vigor(state, enemy_uid);
            apply_suck_strength(state, enemy_uid, suck, sucked_hits);
            // The rest of the move still resolves when the dealer died
            // mid-chain (Thorns): only its remaining hits are dropped, so a
            // Gremlin Merc killed by its first hit still applies Weak.
            if let Some(effect) = attack_effect_fn {
                effect(state, enemy_uid);
            }
        }
        // ── Non-attack intents. ─────────────────────────────────────────
        // Defend: enemy gains `block` (applied below via `GainBlockCreature`
        //   for the primary intent — bead `sts2-rs-qk2du`).
        Some(
            Intent::Defend { .. }
            // Buff: apply self-buff (Strength, Ritual, Curl Up, etc).
            | Intent::Buff { .. }
            // Debuff: apply weak/strength-down debuff to the player.
            | Intent::Debuff { .. }
            // DebuffStrong: apply Vulnerable + Weak (e.g. SlimeBoss spawn).
            | Intent::DebuffStrong
            // Sleep: skip turn (Lagavulin pre-wake).
            | Intent::Sleep
            // Stun: skip turn (stunned via Knife / Sword Boomerang).
            | Intent::Stun
            // StatusCard: add a status card to player's discard (e.g. Slime
            //   spit, Burn from a future Heart-style enemy).
            | Intent::StatusCard
            // Unknown: telegraphed when stunned and the next move is not
            //   yet chosen. Should never actually fire as the active
            //   intent; defensive no-op.
            | Intent::Unknown
            // Summon: telegraphed when the monster spawns new enemies
            //   into the fight (Vantom's CONSUME). Effect body lives in
            //   the per-monster AI closure (Python `combat.add_enemy(...)`);
            //   the intent itself is metadata-only at this dispatch layer.
            //   Bead `sts2-rs-47p5` / dispatcher `sts2-rs-vn0m`.
            | Intent::Summon
            // Heal: telegraphed when the monster restores HP to itself
            //   or an ally (SoulNexus SOUL_DRAIN slot, DecimillipedeSegment
            //   REATTACH). Effect body lives in the per-move `effect_fn`
            //   same as Summon. Bead `sts2-rs-va5r`.
            | Intent::Heal,
        )
        | None => {
            if let Some(Intent::Defend { block }) = intent {
                if block > 0 {
                    hooks::apply_effects(
                        state,
                        &[hooks::Effect::GainBlockCreature {
                            target: dealer,
                            amount: block,
                        }],
                    );
                }
            }
            // Bead `sts2-rs-pnv5`: dispatch the per-move `effect_fn` for
            // non-attack intents. Python's `MoveState.effect` body applies
            // self-buffs / debuffs / summons via `creature.apply_power(...)`;
            // the Rust analogue routes through `MonsterAi::current_move().effect`
            // with the acting creature's uid threaded so the effect can
            // target itself (e.g. Entomancer PHEROMONE_SPIT applying
            // PERSONAL_HIVE or STRENGTH to self). A 0-HP Reattach corpse
            // still resolves its move body — its REATTACH heal is exactly
            // the effect that brings it back (bead `sts2-rs-8lwnq`).
            let effect_fn = crate::creature_by_id(&state.creatures, enemy_uid.0)
                .filter(|c| c.current_hp > 0 || is_acting_reattach_corpse(state, c))
                .and_then(|c| c.ai.as_ref().map(|ai| ai.current_move().effect));
            if let Some(effect) = effect_fn {
                effect(state, enemy_uid);
            }
        }
    }

    open_monster_curse_select(state);

    StepResult::Advanced
}

fn consume_attacker_vigor(state: &mut CombatState, attacker: CreatureUid) {
    use crate::PowerKind;
    // Perf gate: no live Vigor power anywhere ⇒ nothing to consume. Skips the
    // creature find + power-uid walk on every enemy attack (bit-identical —
    // the find_map below could never match).
    if !state
        .powers
        .present_kinds()
        .contains(crate::PowerKind::Vigor)
    {
        return;
    }
    // Shared borrows only — no need to clone the attacker's power-uid list.
    let vigor_pid = state
        .creatures
        .iter()
        .find(|c| c.id == attacker.0)
        .and_then(|c| {
            c.powers.iter().copied().find_map(|uid| {
                state
                    .powers
                    .get_by_id(uid.0)
                    .filter(|p| p.kind == PowerKind::Vigor && p.amount > 0)
                    .map(|_| uid.0)
            })
        });
    let Some(pid) = vigor_pid else {
        return;
    };
    state.powers.retain(|p| p.id != pid);
    state.player.powers.retain(|u| u.0 != pid);
    for c in &mut state.creatures {
        c.powers.retain(|u| u.0 != pid);
    }
}

fn attacker_suck_amount(state: &CombatState, attacker: CreatureUid) -> i32 {
    use crate::PowerKind;
    if !state.powers.present_kinds().contains(PowerKind::Suck) {
        return 0;
    }
    state
        .creatures
        .iter()
        .find(|c| c.id == attacker.0)
        .map_or(0, |c| {
            c.powers
                .iter()
                .filter_map(|uid| state.powers.get_by_id(uid.0))
                .filter(|p| p.kind == PowerKind::Suck)
                .map(|p| p.amount)
                .sum()
        })
}

fn player_side_hp(state: &CombatState) -> i32 {
    let mut hp = state.player.current_hp;
    if let Some(pet) = state.player.pet_uid {
        if let Some(c) = state.creatures.iter().find(|c| c.id == pet.0) {
            hp += c.current_hp;
        }
    }
    hp
}

/// Before-hit snapshot for [`suck_hit_landed`]: the player-side HP sum and
/// the player's realised-HP-loss hit counter.
fn suck_witness(state: &CombatState) -> (i32, u32) {
    (
        player_side_hp(state),
        state.combat_log.unblocked_damage_received_this_combat,
    )
}

fn suck_hit_landed(state: &CombatState, before: (i32, u32)) -> bool {
    let (hp_before, hits_before) = before;
    player_side_hp(state) < hp_before
        || state.combat_log.unblocked_damage_received_this_combat > hits_before
}

fn apply_suck_strength(
    state: &mut CombatState,
    attacker: CreatureUid,
    suck_amount: i32,
    unblocked_hits: i32,
) {
    if suck_amount > 0 && unblocked_hits > 0 {
        crate::event_log::flash_power(state, attacker, crate::PowerKind::Suck);
        crate::card_effects::apply_power_to_creature(
            state,
            attacker,
            crate::PowerKind::Strength,
            suck_amount * unblocked_hits,
        );
    }
}

pub(crate) fn clear_player_powers_on_death(state: &mut CombatState) {
    // Union of both player power surfaces (legacy list + mirror creature);
    // they normally coincide, but unioning is robust to either apply path.
    let mut ids: smallvec::SmallVec<[std::num::NonZeroU32; 8]> =
        state.player.powers.iter().map(|u| u.0).collect();
    if let Some(uid) = state.player.creature_uid {
        if let Some(c) = state.creatures.iter().find(|c| c.id == uid.0) {
            for u in &c.powers {
                if !ids.contains(&u.0) {
                    ids.push(u.0);
                }
            }
        }
    }
    if !ids.is_empty() {
        state.powers.retain(|p| !ids.contains(&p.id));
        state.player.powers.clear();
        if let Some(uid) = state.player.creature_uid {
            if let Some(c) = state.creatures.iter_mut().find(|c| c.id == uid.0) {
                c.powers.clear();
            }
        }
    }
    state.kill_osty();
}

pub(crate) fn try_fairy_in_a_bottle_prevent_death(state: &mut CombatState) -> bool {
    let Some(slot) = state
        .player
        .potions
        .iter()
        .position(|p| *p == crate::potions::PotionKind::FairyInABottle)
    else {
        return false;
    };
    let Some(uid) = state.player.creature_uid else {
        return false;
    };
    let Some(idx) = state.creatures.iter().position(|c| c.id == uid.0) else {
        return false;
    };
    let _ = state.player.remove_potion_at(slot);
    let max_hp = state.creatures[idx].max_hp;
    // `max(MaxHp * 0.3, 1)` from a <=0 base == `floor(0.3 * MaxHp)`, clamped.
    let revive = (max_hp.saturating_mul(30) / 100).max(1).min(max_hp);
    state.creatures[idx].current_hp = revive;
    state.player.current_hp = revive;
    if crate::relic_effects::helpers::player_owns_relic(state, crate::RelicKind::RedSkull) {
        crate::relic_effects::helpers::red_skull_check_hp(state);
    }
    let _ = crate::relic_effects::dispatch_after_potion_used(
        state,
        crate::potions::PotionKind::FairyInABottle,
        None,
    );
    true
}

fn osty_redirect_target(state: &CombatState, props: ValueProps) -> Option<CreatureUid> {
    if !props.is_powered() {
        return None;
    }
    let pet_uid = state.player.pet_uid?;
    let osty = state.creatures.iter().find(|c| c.id == pet_uid.0)?;
    if osty.current_hp <= 0 {
        return None;
    }
    let has_die_for_you = osty.powers.iter().any(|u| {
        state
            .powers
            .get_by_id(u.0)
            .is_some_and(|p| p.kind == crate::PowerKind::DieForYou)
    });
    has_die_for_you.then_some(pet_uid)
}

#[must_use]
fn player_damage_base_after_relic_additive(
    state: &CombatState,
    dealer: CreatureRef,
    raw_damage: i32,
    props: ValueProps,
    card: Option<crate::cards::CardId>,
) -> i32 {
    let Some(target_uid) = CreatureRef::Player.to_creature_uid(state) else {
        return raw_damage;
    };
    // J01b: a dead channel adds the additive identity `0`.
    if !relic_channel_live(state, PlannedChannel::ModifyDamageAdditive) {
        return raw_damage;
    }
    let md_ctx = crate::relic_effects::ModifyDamageCtx {
        dealer: dealer.to_creature_uid(state),
        target: target_uid,
        base_damage: raw_damage,
        props,
        card,
        card_uid: card.and_then(|cid| {
            crate::card_effects::resolving_card_uid(state).filter(|u| {
                state
                    .cards
                    .get(u.0.get() as usize - 1)
                    .is_some_and(|c| c.card_id == cid)
            })
        }),
    };
    raw_damage.saturating_add(crate::relic_effects::dispatch_modify_damage_additive(
        state, &md_ctx,
    ))
}

#[must_use]
pub fn preview_damage_to_player(
    state: &CombatState,
    dealer: CreatureRef,
    raw_damage: i32,
    props: ValueProps,
    card: Option<crate::cards::CardId>,
) -> i32 {
    let target_ref = CreatureRef::Player;
    let ctx = DamageCtx {
        dealer,
        target: target_ref,
        props,
    };
    let previewed = hooks::modify_damage(
        state,
        player_damage_base_after_relic_additive(state, dealer, raw_damage, props, card),
        &ctx,
    );
    previewed.max(0)
}

/// The modifiers behind a [`preview_damage_to_player`] number, for DISPLAY.
///
/// Same `(state, dealer, props, card)` the preview itself takes, so a caller
/// that already has the number can ask "and which listeners produced it?"
/// without rebuilding the context. `base_damage` is deliberately absent: the
/// rows are base-independent (the pipeline's additive/multiplicative/cap
/// channels do not read it), and pairing them with a base is the consumer's
/// job.
///
/// See [`hooks::damage_modifier_breakdown`] for why the rows are read off the
/// engine's own per-listener entry points rather than re-derived.
#[must_use]
pub fn preview_damage_to_player_modifiers(
    state: &CombatState,
    dealer: CreatureRef,
    props: ValueProps,
) -> smallvec::SmallVec<[hooks::DamageModifier; 4]> {
    hooks::damage_modifier_breakdown(
        state,
        &DamageCtx {
            dealer,
            target: CreatureRef::Player,
            props,
        },
    )
}

#[must_use]
pub fn effective_intent_damage(state: &CombatState, enemy: CreatureUid) -> Option<(i32, u8)> {
    effective_intent_of(state, crate::creature_by_id(&state.creatures, enemy.0)?)
}

/// [`effective_intent_damage`] of a creature already looked up.
#[must_use]
pub fn effective_intent_of(state: &CombatState, creature: &crate::Creature) -> Option<(i32, u8)> {
    let intent = creature.intent?;
    let (Intent::Attack { damage }
    | Intent::MultiAttack { damage, .. }
    | Intent::DeathBlow { damage }) = intent
    else {
        return None;
    };
    let per_hit = preview_damage_to_player(
        state,
        CreatureRef::Enemy(CreatureUid(creature.id)),
        damage,
        ValueProps::MOVE,
        None,
    );
    Some((per_hit, intent.hits()))
}

fn hit_allies(state: &mut CombatState, dealer: CreatureRef, raw_damage: i32, props: ValueProps) {
    if state.allies.is_empty()
        || !crate::coop::teammates_threatened(state)
        || state.player_power_amount(crate::powers::PowerKind::Intercept) > 0
    {
        return;
    }
    for i in 0..state.allies.len() {
        if state.allies[i].current_hp <= 0 {
            continue;
        }
        let ctx = DamageCtx {
            dealer,
            target: CreatureRef::Ally(u8::try_from(i).unwrap_or(u8::MAX)),
            props,
        };
        let damage = hooks::modify_damage(state, raw_damage, &ctx).max(0);
        let ally = &mut state.allies[i];
        let absorbed = if props.contains(ValueProps::UNBLOCKABLE) {
            0
        } else {
            damage.min(ally.block)
        };
        ally.block -= absorbed;
        ally.current_hp = (ally.current_hp - (damage - absorbed)).max(0);
    }
}

pub fn apply_damage_to_player(
    state: &mut CombatState,
    dealer: CreatureRef,
    raw_damage: i32,
    props: ValueProps,
    card: Option<crate::cards::CardId>,
) -> Option<StepResult> {
    let target_ref = CreatureRef::Player;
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

    let final_damage = preview_damage_to_player(state, dealer, raw_damage, props, card);

    crate::damage::flash_damage_amount_modifiers(
        state,
        dealer,
        target_ref,
        player_damage_base_after_relic_additive(state, dealer, raw_damage, props, card),
        props,
    );

    // Step 2: before_damage_received event hook. Bead 3to (P2-2b)
    // promoted the dispatcher to `(state: &mut CombatState, ...)` so
    // listeners can produce deferred-effect queue entries (Thorns:
    // reflective `Effect::DealHpLoss` to dealer) which the dispatcher
    // drains internally via `apply_effects`.
    hooks::dispatch_before_damage_received(state, &ctx);

    let unblockable = props.contains(ValueProps::UNBLOCKABLE);
    let absorbed = if unblockable {
        0
    } else {
        final_damage.min(state.player.block).max(0)
    };
    state.player.block -= absorbed;
    let unblocked = (final_damage - absorbed).max(0);


    let mut modified_hp_loss = if unblocked > 0 {
        let hp_loss = hooks::modify_hp_lost_pre_osty(state, unblocked, &hp_lost_ctx);
        crate::damage::flash_intangible_on_target(state, hooks::CreatureRef::Player);
        crate::damage::flash_hardened_shell_on_target(state, hooks::CreatureRef::Player);
        hp_loss
    } else {
        0
    };

    let mut osty_absorbed_hp_loss = 0i32;
    let mut osty_reflect_uid: Option<CreatureUid> = None;
    let mut osty_just_died = false;
    if modified_hp_loss > 0 {
        if let Some(osty_uid) = osty_redirect_target(state, props) {
            if let Some(idx) = state.creatures.iter().position(|c| c.id == osty_uid.0) {
                let osty_hp = state.creatures[idx].current_hp;
                let osty_loss = modified_hp_loss.min(osty_hp);
                state.creatures[idx].current_hp -= osty_loss;
                if state.creatures[idx].current_hp < 0 {
                    state.creatures[idx].current_hp = 0;
                }
                // `osty_redirect_target` only returns a LIVING Osty (`current_hp
                // > 0`), so a post-loss HP of 0 is an alive→dead transition. This
                // inline fast-path bypasses the power-side after-death witness
                // dispatch, so the Melancholy rider is fired separately below.
                osty_just_died = state.creatures[idx].current_hp == 0;
                // Overkill beyond the Osty's HP is what the player actually
                // loses; the Step 5 write + Step 6 after-damage hooks below then
                // operate on the player's true residual.
                modified_hp_loss -= osty_loss;
                osty_absorbed_hp_loss = osty_loss;
                if osty_loss > 0 {
                    osty_reflect_uid = Some(osty_uid);
                }
            }
        }
    }

    if modified_hp_loss > 0 && relic_channel_live(state, PlannedChannel::ModifyHpLost) {
        if let Some(target_uid) = target_ref.to_creature_uid(state) {
            let ml_ctx = crate::relic_effects::ModifyHpLostCtx {
                target: target_uid,
                dealer: dealer.to_creature_uid(state),
                props,
            };
            modified_hp_loss =
                crate::relic_effects::dispatch_modify_hp_lost(state, &ml_ctx, modified_hp_loss);
        }
    }

    if modified_hp_loss > 0 && state.player_power_amount(crate::PowerKind::Buffer) > 0 {
        modified_hp_loss = 0;
        crate::damage::decrement_buffer_on_target(state, hooks::CreatureRef::Player);
    }

    // Step 5: write HP loss to the player.
    let hp_before_loss = state.player.current_hp;
    state.player.current_hp -= modified_hp_loss;
    if state.player.current_hp < 0 {
        state.player.current_hp = 0;
    }
    let actual_hp_lost = hp_before_loss - state.player.current_hp;
    // Forensics only — see `damage_trace`. The enemy-side twin lives at the
    // `damage::apply_damage_with_final_impl` chokepoint; the player has its
    // own pipeline, so it needs its own row or a player-HP desync traces
    // empty.
    if crate::damage_trace::armed() {
        crate::damage_trace::record(
            crate::damage::describe_dealer_for_trace(state, dealer),
            state.player.creature_uid.map_or(0, |u| u.0.get()),
            "player".to_string(),
            final_damage,
            absorbed,
            actual_hp_lost,
            hp_before_loss,
            state.player.current_hp,
            i32::from(state.round),
        );
    }
    if crate::event_log::armed(state) {
        let dealer_who = crate::event_log::LogCreature::of_dealer(state, dealer);
        let receiver = crate::event_log::LogCreature::Player(state.player.character);
        let hp_after = state.player.current_hp;
        crate::event_log::record(
            state,
            crate::event_log::EventLogEntry::DamageReceived {
                dealer: Some(dealer_who),
                receiver,
                unblocked: modified_hp_loss,
                blocked: absorbed,
                hp_before: hp_before_loss,
                hp_after,
            },
        );
    }
    if actual_hp_lost > 0 {
        state.combat_log.hp_lost_this_combat = state.combat_log.hp_lost_this_combat
            .saturating_add(actual_hp_lost as u32);
        state.combat_log.hp_lost_this_turn = state.combat_log.hp_lost_this_turn.saturating_add(1);
        state.combat_log.unblocked_damage_received_this_combat = state
            .combat_log
            .unblocked_damage_received_this_combat
            .saturating_add(1);
    }
    // Bead `sts2-rs-73up8` (d03 Phase-2 prereq): back-sync the legacy
    // player block (decremented at line 1880) and the current HP
    // (just clamped) into the mirror Creature row. Per-field micro-
    // syncs so test fixtures that pre-populate Creature rows with
    // independent values aren't stomped. Skipped silently when the
    // player has no creature_uid (pre-d03 fixtures).
    state.sync_creature_block_from_player();
    state.sync_creature_current_hp_from_player();

    // Resolve Osty's share before the player's overflow. Necro Mastery
    // can end combat before Centennial Puzzle would reshuffle the discard.
    if let Some(osty_uid) = osty_reflect_uid {
        if state.player.current_hp > 0 {
            hooks::dispatch_after_current_hp_changed(state, osty_uid, -osty_absorbed_hp_loss);
        }
    }
    if actual_hp_lost > 0 {
        if let Some(player) = state.player.creature_uid {
            hooks::dispatch_after_current_hp_changed(state, player, -actual_hp_lost);
        }
    }

    if osty_just_died {
        state.reduce_melancholy_cost_on_death();
    }

    // Step 6: resolve the dealer's powers before the target's reactions,
    // as in the enemy-target path. Thorns can kill the dealer before
    // Paper Cuts triggers, but Flame Barrier hits after it has resolved.
    let was_fully_blocked = !unblockable
        && (absorbed > 0 || state.player.block > 0)
        && modified_hp_loss == 0
        && osty_absorbed_hp_loss == 0;
    hooks::dispatch_after_damage_given(
        state,
        &ctx,
        modified_hp_loss,
        final_damage,
        was_fully_blocked,
    );
    hooks::dispatch_after_damage_received(state, &ctx, modified_hp_loss);
    // Emotion Chip counts unblocked hits even when Osty, Buffer or Tungsten
    // Rod prevented all player HP loss. Other listeners still see zero.
    if modified_hp_loss == 0 && !was_fully_blocked && unblocked > 0 {
        crate::relic_effects::emotion_chip::arm(state);
    }
    if state.player.current_hp > 0 && state.player_power_amount(crate::PowerKind::Reflect) > 0 {
        let reflect_amt = crate::powers::regent::reflect_damage_to_dealer(
            absorbed,
            !matches!(dealer, CreatureRef::Player),
            props.is_powered(),
        );
        if reflect_amt > 0 {
            hooks::apply_effect(
                state,
                hooks::Effect::DealHpLoss {
                    dealer: CreatureRef::Player,
                    target: dealer,
                    amount: reflect_amt,
                    props: ValueProps::UNPOWERED,
                },
            );
        }
    }

    // Bead `sts2-rs-6jk` (j87-a): parallel relic_effects channel. The
    // `DamageGivenCtx` payload requires non-optional `CreatureUid` for both
    // slots; we skip when either dealer or player target can't resolve, and
    // (J01b) when the channel is dead (no owned handler).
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
                was_block_broken: false,
            };
            let _ = crate::relic_effects::dispatch_after_damage_given(state, &dg_ctx);
        }
    }

    // Combat-end check: player at 0 HP → CombatLost. Mirrors Python's
    // `_check_combat_end` at `combat.py:1080-1082` (called after each
    // intent perform). We set both `is_over` and `player_won` here so
    // the outer loop's defensive `state.is_over` re-check catches the
    // same condition uniformly with reflective-Thorns-against-the-
    // player's flip path.
    //
    // Bead `sts2-rs-p62n0`: before flipping, walk the
    // `should_die_late` channel — listeners (LizardTail, …) can heal
    // the player mid-call and vote prevent. If at least one votes
    // prevent AND the heal pushed `current_hp` back above 0, we skip
    // the death flip entirely. Mirrors Python's
    // `core/combat.py:3122-3123` ordering.
    if state.player.current_hp <= 0 {
        let mut prevented = try_fairy_in_a_bottle_prevent_death(state);
        if !prevented || state.player.current_hp <= 0 {
            prevented = crate::relic_effects::dispatch_should_die_late(state) || prevented;
        }
        if !prevented || state.player.current_hp <= 0 {
            state.is_over = true;
            state.player_won = false;
            clear_player_powers_on_death(state);
            return Some(StepResult::CombatLost);
        }
    }

    None
}

pub(crate) fn roll_next_enemy_intents(state: &mut CombatState) {
    let alive_indices: smallvec::SmallVec<[usize; 8]> = state
        .enemy_uids
        .iter()
        .filter_map(|uid| {
            crate::creature_pos(&state.creatures, uid.0).filter(|&i| {
                let c = &state.creatures[i];
                c.current_hp > 0 || is_acting_reattach_corpse(state, c)
            })
        })
        .collect();
    for idx in alive_indices {
        let next_intent = if state.creatures[idx].ai.is_some() {
            let owner_uid = CreatureUid(state.creatures[idx].id);
            let mut ai = state.creatures[idx]
                .ai
                .take()
                .expect("just checked is_some");
            // Bead sts2-rs-msi1: thread the owning creature uid into
            // the AI so `ConditionFn::OwnerAware` predicates (e.g.
            // CeremonialBeast PLOW_CHECK) can read per-creature
            // Power amounts during the upcoming branch resolution.
            ai.set_owner(owner_uid);
            // Split borrow: temporarily move MonsterAi RNG out of the
            // run RNG bundle so we can pass `&mut DotNetRng` alongside
            // `&CombatState`. `mem::replace` with a sentinel keeps the
            // `RunRng` shape valid for the brief window; the real RNG
            // is restored before the borrow ends.
            let mut local_rng =
                core::mem::replace(&mut state.run_rng.monster_ai, DotNetRng::placeholder());
            if !ai.initial_resolved() && !ai.performed_first_move() {
                ai.resolve_initial_move_with_combat(&mut local_rng, state);
            } else {
                ai.roll_move_with_combat(&mut local_rng, state);
            }
            state.run_rng.monster_ai = local_rng;
            let mut intent = ai.current_move().intents.first().copied();
            if ai.current_move().id == "MULTI_CLAW" {
                if let Some(Intent::MultiAttack { damage, hits }) = intent {
                    let extra = state.creatures[idx]
                        .powers
                        .iter()
                        .filter_map(|pu| state.powers.iter().find(|p| p.id == pu.0))
                        .find(|p| p.kind == crate::PowerKind::PainfulStabs)
                        .map_or(0, |p| p.counter);
                    if extra > 0 {
                        intent = Some(Intent::MultiAttack {
                            damage,
                            hits: hits.saturating_add(extra.clamp(0, i32::from(u8::MAX)) as u8),
                        });
                    }
                }
            }
            state.creatures[idx].ai = Some(ai);
            intent
        } else {
            let kind = state.creatures[idx]
                .species
                .expect("enemy creature must carry a species (bead sts2-rs-a19m)");
            let history = state.creatures[idx].intent_history;
            Some(kind.roll_intent(&mut state.run_rng.monster_ai, history))
        };
        state.creatures[idx].intent = next_intent;
    }
}

fn tick_battleworn_dummy_time_limit(state: &mut CombatState) {
    const TIMER_MASK: crate::PowerKindSet =
        crate::PowerKindSet::from_kinds(&[crate::PowerKind::BattlewornDummyTimeLimit]);
    if !state.powers.present_kinds().intersects(&TIMER_MASK) {
        return;
    }
    // Collect each live enemy's timer power id first (immutable borrow),
    // then apply the decrement / expiry pass (mutable) — avoids aliasing
    // the creature arena and the power store at once.
    let timers: smallvec::SmallVec<[(std::num::NonZeroU32, std::num::NonZeroU32); 2]> = state
        .creatures
        .iter()
        .filter(|c| c.current_hp > 0 && c.species.is_some())
        .filter_map(|c| {
            c.powers
                .iter()
                .find(|puid| {
                    state
                        .powers
                        .get_by_id(puid.0)
                        .is_some_and(|p| p.kind == crate::PowerKind::BattlewornDummyTimeLimit)
                })
                .map(|puid| (c.id, puid.0))
        })
        .collect();
    for (creature_id, power_id) in timers {
        let Some(power) = state.powers.get_mut_by_id(power_id) else {
            continue;
        };
        if power.amount > 1 {
            power.amount -= 1;
            continue;
        }
        // Out of time: the dummy flees, no reward.
        state.event_combat_timed_out = true;
        if let Some(c) = state
            .creatures
            .iter_mut()
            .find(|c| c.id == creature_id && c.current_hp > 0)
        {
            c.current_hp = 0;
        }
    }
}

pub fn enemy_turn_end(state: &mut CombatState) -> StepResult {
    // Step 1: combat-end short-circuit.
    if state.is_over {
        return if state.player_won {
            StepResult::CombatWon
        } else {
            StepResult::CombatLost
        };
    }

    // An extra player turn skips the enemy side (see
    // [`extra_player_turn_pending`]).
    if extra_player_turn_pending(state) {
        return StepResult::Advanced;
    }

    debug_assert_eq!(state.phase, CombatPhase::EnemyTurnEnd);

    // Step 2: fire before_turn_end(ENEMY).
    hooks::dispatch_before_turn_end(state, &TurnSideCtx { side: Side::Enemy });

    // Step 3: combat-end re-check after the before_turn_end(ENEMY) walk. Use
    // the FULL `check_combat_end` (not a bare `is_over` read) for the same
    // reason as Step 6 below — a listener kill only zeroes HP and nothing on
    // that path flips `is_over`. Mirrors the player-side
    // `end_player_turn_phase_one` after its before_turn_end(PLAYER) walk.
    // Guarded on a non-empty roster like the turn-start cluster's Step-10
    // check so zero-enemy unit fixtures keep their phase-advance behavior.
    if state.is_over || !state.enemy_uids.is_empty() {
        match check_combat_end(state) {
            StepResult::Advanced => {}
            end => return end,
        }
    }

    // Step 4: end_of_turn_cleanup. Python iterates every pile (hand /
    // draw / discard / exhaust / play) on every player_state and calls
    // `card.end_of_turn_cleanup` on each card — typically resetting
    // `current_cost` / clearing per-turn `Rage` extra damage / etc.
    // Bead `sts2-rs-c68o` clears `VarKey::FreeThisTurn` here too so
    // that the InfernalBlade rider drops if the player skips playing
    // the spawned card and the enemy turn ends with it still in hand.
    clear_per_turn_card_vars(state);

    hooks::dispatch_after_turn_end(state, &TurnSideCtx { side: Side::Enemy });

    tick_battleworn_dummy_time_limit(state);

    if state.is_over || !state.enemy_uids.is_empty() {
        match check_combat_end(state) {
            StepResult::Advanced => {}
            end => return end,
        }
    }

    // Bead `sts2-rs-c8why` follow-up: NOW (after after_turn_end resolved any
    // end-of-turn self-damage deaths, and the combat-end re-check above) roll
    // each surviving enemy's next-turn intent. This is the relocated Step-4
    // roll from the enemy perform phase.
    roll_next_enemy_intents(state);

    // Step 7: increment round counter. Saturating add prevents wrap on
    // pathological 65k-round combats; Python's round_number is a
    // Python int (unbounded) so the saturation is purely defensive at
    // this pin.
    state.round = state.round.saturating_add(1);

    // Step 8: advance phase to PlayerTurnStart for the next round.
    state.phase = CombatPhase::PlayerTurnStart;

    StepResult::Advanced
}

#[must_use]
pub fn combat_is_ending(state: &CombatState) -> bool {
    if state.is_over {
        return true;
    }
    if state.player.current_hp <= 0 {
        return true;
    }
    let mut any_primary_present = false;
    let mut alive_primary = 0usize;
    let mut pending_revive = false;
    // Skip per-creature scans when no relevant powers are present.
    let present = state.powers.present_kinds();
    let minion_possible = present.contains(crate::PowerKind::Minion);
    let revive_possible = present.contains(crate::PowerKind::Adaptable)
        || present.contains(crate::PowerKind::SteamEruption)
        || present.contains(crate::PowerKind::Stock);
    for uid in &state.enemy_uids {
        let Some(c) = crate::creature_by_id(&state.creatures, uid.0) else {
            continue;
        };
        let is_minion = minion_possible
            && c.powers.iter().any(|puid| {
                state
                    .powers
                    .get_by_id(puid.0)
                    .is_some_and(|p| p.kind == crate::PowerKind::Minion)
            });
        if is_minion {
            continue;
        }
        any_primary_present = true;
        if c.current_hp > 0 {
            alive_primary += 1;
        } else if revive_possible
            && c.powers.iter().any(|puid| {
                state.powers.get_by_id(puid.0).is_some_and(|p| {
                    p.kind == crate::PowerKind::Adaptable
                        || (matches!(p.kind, crate::PowerKind::SteamEruption | crate::PowerKind::Stock)
                            && p.amount > 0)
                })
            })
        {
            pending_revive = true;
        }
    }
    any_primary_present && alive_primary == 0 && !pending_revive
}

#[must_use]
pub fn multi_play_stops_v0111(state: &CombatState) -> bool {
    state.game_version >= crate::GameVersion::V0_111_0
        && combat_is_ending(state)
        && !(state.player.current_hp > 0
            && !state.is_over
            && crate::enemy_death_effects::has_pending(state))
}

/// [`apply`]: crate::apply
pub fn check_combat_end(state: &mut CombatState) -> StepResult {
    // Idempotency: a second invocation on an already-resolved combat
    // returns the recorded outcome without re-firing the hooks.
    // Critical for Phase-7 listener bodies that increment counters
    // (e.g., a future "wins-this-floor" tracker).
    if state.is_over {
        return if state.player_won {
            StepResult::CombatWon
        } else {
            StepResult::CombatLost
        };
    }

    // Player-death branch first (mirrors `combat.py:2455`'s elif chain
    // — Python's `_get_first_dead_primary_player` short-circuits before
    // the alive-enemy check). At this pin the primary player is
    // `state.player`; allies are not yet wired into the death check.
    //
    // Bead `sts2-rs-p62n0`: walk `should_die_late` before the flip;
    // LizardTail-class listeners can heal the player and vote prevent.
    if state.player.current_hp <= 0 {
        let mut prevented = try_fairy_in_a_bottle_prevent_death(state);
        if !prevented || state.player.current_hp <= 0 {
            prevented = crate::relic_effects::dispatch_should_die_late(state) || prevented;
        }
        if !prevented || state.player.current_hp <= 0 {
            state.is_over = true;
            state.player_won = false;
            clear_player_powers_on_death(state);
            // Fire after_combat_end ONLY on player death — no victory hook.
            hooks::dispatch_after_combat_end(state, &CombatLifecycleCtx::default());
            // Bead `sts2-rs-j87`: parallel relic-effects bus drain.
            let _ = crate::relic_effects::dispatch_after_combat_end(state);
            return StepResult::CombatLost;
        }
    }

    let minion_possible = state
        .powers
        .present_kinds()
        .contains(crate::PowerKind::Minion);
    let is_minion = |state: &CombatState, c: &crate::Creature| -> bool {
        c.powers.iter().any(|puid| {
            state
                .powers
                .get_by_id(puid.0)
                .is_some_and(|p| p.kind == crate::PowerKind::Minion)
        })
    };
    let minion_only_survivors =
        |state: &CombatState| -> Option<smallvec::SmallVec<[CreatureUid; 4]>> {
            let mut any_primary_present = false;
            let mut alive_primary = 0usize;
            let mut alive_minions: smallvec::SmallVec<[CreatureUid; 4]> = smallvec::SmallVec::new();
            for uid in &state.enemy_uids {
                let Some(c) = crate::creature_by_id(&state.creatures, uid.0) else {
                    continue;
                };
                if is_minion(state, c) {
                    if c.current_hp > 0 {
                        alive_minions.push(*uid);
                    }
                } else {
                    any_primary_present = true;
                    if c.current_hp > 0 {
                        alive_primary += 1;
                    }
                }
            }
            if any_primary_present && alive_primary == 0 && !alive_minions.is_empty() {
                Some(alive_minions)
            } else {
                None
            }
        };
    if minion_possible && minion_only_survivors(state).is_some() {
        let _ = crate::enemy_death_effects::fire_pending(state);
        // Re-check: only collapse if a spawn did not re-introduce a primary.
        if let Some(minions) = minion_only_survivors(state) {
            for uid in minions {
                if let Some(c) = state.creatures.iter_mut().find(|c| c.id == uid.0) {
                    c.current_hp = 0;
                }
            }
        }
    }

    // All-enemies-dead branch. Python's `self.alive_enemies` filter is
    // `current_hp > 0`; we walk `enemy_uids` and check whether any matched
    // `Creature::current_hp` is positive (short-circuiting `any` — only the
    // zero/non-zero distinction is consumed). An empty `enemy_uids`
    // (degenerate / fixture state) trivially satisfies "none alive".
    // Creature ids are unique, so the dense lookup answers what the old
    // `creatures.iter().any(id == uid && alive)` scan did (J07).
    let any_enemy_alive = state.enemy_uids.iter().any(|uid| {
        crate::creature_by_id(&state.creatures, uid.0).is_some_and(|c| c.current_hp > 0)
    });
    if !any_enemy_alive {
        let adaptable_corpse_pending = state
            .powers
            .present_kinds()
            .contains(crate::PowerKind::Adaptable)
            && state.enemy_uids.iter().any(|uid| {
                state.creatures.iter().any(|c| {
                    c.id == uid.0
                        && c.current_hp <= 0
                        && c.powers.iter().any(|puid| {
                            state
                                .powers
                                .get_by_id(puid.0)
                                .is_some_and(|p| p.kind == crate::PowerKind::Adaptable)
                        })
                })
            });
        if adaptable_corpse_pending {
            return StepResult::Advanced;
        }
        if crate::enemy_death_effects::fire_pending(state) {
            let any_alive_after = state.enemy_uids.iter().any(|uid| {
                crate::creature_by_id(&state.creatures, uid.0).is_some_and(|c| c.current_hp > 0)
            });
            if any_alive_after {
                return StepResult::Advanced;
            }
        }
        state.is_over = true;
        state.player_won = true;
        // Order matters: Python fires `after_combat_victory` BEFORE
        // `after_combat_end` (combat.py:2456-2457). The two dispatchers
        // walk the same powers-then-relics listener set; victory-only
        // listeners (e.g., BurningBlood's HEAL=6) fire here, then the
        // generic combat-end listeners fire below.
        melt_toy_box_relic_due_this_combat(state);
        hooks::dispatch_after_combat_victory(state, &CombatLifecycleCtx::default());
        hooks::dispatch_after_combat_end(state, &CombatLifecycleCtx::default());
        // Bead `sts2-rs-j87`: parallel relic-effects bus drain. Order
        // matches the legacy hooks call: victory THEN end.
        let _ = crate::relic_effects::dispatch_after_combat_victory(state);
        let _ = crate::relic_effects::dispatch_after_combat_end(state);
        return StepResult::CombatWon;
    }

    // Combat ongoing.
    StepResult::Advanced
}

pub fn end_turn_dispatch(state: &mut CombatState) -> StepResult {
    end_turn_dispatch_from(state, 0)
}

/// Number of phases in the [`end_turn_dispatch`] chain.
pub const END_TURN_PHASE_COUNT: usize = END_TURN_CHAIN.len();

// Each fn handles its own combat-end short-circuit + phase advance, so
// `end_turn_dispatch` just chains them in Python's tail-call order and
// propagates the first non-Advanced return up.
const END_TURN_CHAIN: [fn(&mut CombatState) -> StepResult; 6] = [
    end_player_turn_phase_one,
    end_player_turn_phase_two,
    enemy_turn_start,
    enemy_turn_exec,
    enemy_turn_end,
    // start_player_turn closes the loop — the next Action::PlayCard
    // expects state.phase == PlayerPlayPhase.
    start_player_turn,
];

/// Run phase `phase` (`0..END_TURN_PHASE_COUNT`) of the
/// [`end_turn_dispatch`] chain alone. Running phases `0..k` one at a time,
/// stopping at the first non-`Advanced` return, and then
/// [`end_turn_dispatch_from`]`(state, k)` is exactly `end_turn_dispatch`.
///
/// MCTS uses the split to cache the RNG-free prefix of an `EndTurn`
/// re-application across chance-node widens (perf item M12).
pub fn end_turn_phase(state: &mut CombatState, phase: usize) -> StepResult {
    END_TURN_CHAIN[phase](state)
}

/// The [`end_turn_dispatch`] chain from phase `first` on (`first ==
/// END_TURN_PHASE_COUNT` runs nothing), with the same first-non-`Advanced`
/// short-circuit. `first == 0` is `end_turn_dispatch`.
pub fn end_turn_dispatch_from(state: &mut CombatState, first: usize) -> StepResult {
    for step in &END_TURN_CHAIN[first..] {
        let result = step(state);
        if !matches!(result, StepResult::Advanced) {
            return result;
        }
    }
    StepResult::Advanced
}

fn extra_player_turn_pending(state: &CombatState) -> bool {
    state.phase == CombatPhase::PlayerTurnStart
}

/// Is a diagnostic armed that records OUTSIDE `state` while a combat step
/// runs: the thread-local [`crate::damage_trace`], the `STS2_TRACE_RNG` /
/// `STS2_TRACE_PILES` stderr traces, or `state`'s event log (whose rows ride
/// the state but whose `STS2_COMBAT_LOG` echo goes to stderr)?
///
/// A caller that replays a cached slice of a step instead of re-running it
/// (MCTS's `EndTurn` prefix cache, perf item M12) produces the same state but
/// fires these recorders once instead of once per replay, so it must take
/// the plain path while this is `true`.
#[must_use]
pub fn side_channel_recorders_armed(state: &CombatState) -> bool {
    crate::damage_trace::armed()
        || crate::event_log::armed(state)
        || cards::pile_trace_enabled()
        || crate::dotnet_rng::rng_trace_enabled()
}

// ---------------------------------------------------------------------------
// P6 card-play (bead sts2-rs-y97 — vertical-slice expansion)
// ---------------------------------------------------------------------------
//
// Minimal `play_card` dispatcher covering Ironclad starter cards: Strike
// (deal 6) and Defend (gain 5 block). Bash is wired in the sibling bead
// `sts2-rs-06w` (requires apply_power machinery for Vulnerable).
//
// Out-of-scope vs Python's `combat.play_card` (combat.py:786):
//   * `pending_choice` short-circuit (Phase 7+ choice-yielding cards).
//   * `_pending_play` state machine + replay counts (Echo Form etc.).
//   * Enchantment hooks (`modify_card_play_count`, `apply_enchantment_on_card_played`).
//   * `before_card_played` / `after_card_played` hooks (P6+ — listener bodies
//     are stubs at this pin per `crates/sts2-core/src/hooks.rs::dispatch_after_play_card`).
//   * Card targeting modes beyond Enemy / Self_ / None (AllEnemies and
//     Random are now wired — `sts2-rs-xuk` / `sts2-rs-yva`).
//
// Energy / target / hand-index validation is illegal-input-tolerant: an
// invalid PlayCard is a no-op `StepResult::Advanced`, matching Python's
// `play_card` early-return-False behavior at combat.py:802-810 (we don't
// surface the bool; the bridge JSON shows no change).
//
// Card-effect dispatch is an inline `match card.card_id`. When the second
// content card (Bash) lands, this stays inline; once the third+ card needs
// per-card vars or pending-choice plumbing, this should be lifted to a
// `play_card_effect` registry analogous to Python's
// `sts2_env/cards/registry.py::register_effect`.

pub fn consume_free_card_power(
    state: &mut CombatState,
    card_type: crate::cards::CardType,
) -> Option<crate::PowerKind> {
    use crate::cards::CardType;
    use crate::PowerKind;

    let want = match card_type {
        CardType::Attack => PowerKind::FreeAttack,
        CardType::Skill => PowerKind::FreeSkill,
        CardType::Power => PowerKind::FreePower,
        CardType::Curse | CardType::Status | CardType::Quest => return None,
    };
    // J07: this runs on every card play and almost never finds a Free*
    // power. `present_kinds` is a superset of every live kind, so with no
    // `want` in the arena the walk below matches nothing and changes nothing.
    if !state.powers.present_kinds().contains(want) {
        debug_assert!(
            !state
                .player_power_uids()
                .iter()
                .any(|u| state.powers.get_by_id(u.0).is_some_and(|p| p.kind == want)),
            "consume_free_card_power gated out a live {want:?}"
        );
        return None;
    }

    // Walk the player's power UIDs; find the first matching kind
    // with amount > 0, decrement, and drop the stack if it hits 0.
    //
    // q6bix F-Q: card-applied Free* powers (Unrelenting → FreeAttack,
    // etc.) land on the player's mirror creature, NOT legacy
    // `state.player.powers`. Walk the mirror+legacy UNION (same source
    // as `iter_power_listeners`) so the consume isn't mirror-blind.
    let power_uids = state.player_power_uids();
    for uid in power_uids {
        let pid = uid.0;
        // Find the power's current amount + kind without holding the
        // borrow long.
        let (kind, new_amount) = {
            let Some(power) = state.powers.get_by_id(pid) else {
                continue;
            };
            (power.kind, power.amount - 1)
        };
        if kind != want {
            continue;
        }
        if new_amount <= 0 {
            // Drop the stack: remove from arena AND from BOTH the mirror
            // creature's and the legacy player's power-uid lists.
            // Mirrors Python's `owner.powers.pop(self.power_id, None)`.
            state.powers.retain(|p| p.id != pid);
            state.player.powers.retain(|u| u.0 != pid);
            if let Some(player_uid) = state.player.creature_uid {
                if let Some(c) = state.creatures.iter_mut().find(|c| c.id == player_uid.0) {
                    c.powers.retain(|u| u.0 != pid);
                }
            }
        } else if let Some(power) = state.powers.get_mut_by_id(pid) {
            power.amount = new_amount;
        }
        return Some(kind);
    }
    None
}

pub fn flush_rupture_deferred_strength(state: &mut CombatState) {
    // Perf gate: this runs once per card play + once per replay. With no
    // live Rupture power the drain below provably finds nothing, returns 0
    // and mutates nothing — skip its power-uid union walk entirely.
    if !state
        .powers
        .present_kinds()
        .contains(crate::PowerKind::Rupture)
    {
        return;
    }
    let owed = state.drain_rupture_deferred_strength();
    if owed > 0 {
        if let Some(player_uid) = state.player.creature_uid {
            crate::card_effects::apply_power_to_creature(
                state,
                player_uid,
                crate::PowerKind::Strength,
                owed,
            );
        }
    }
}

/// Resolve play-time exhausts in the same order as other exhausts. Powers
/// run first so Feel No Pain can trigger Juggernaut before Forgotten Soul
/// rolls its target. Ethereal exhausts defer draws and use a separate path.
pub fn fire_after_card_exhausted(
    state: &mut CombatState,
    card_id: cards::CardId,
    card_uid: crate::CardUid,
    target: Option<CreatureUid>,
    card_tags: cards::CardTags,
    card_type: cards::CardType,
) {
    let hook_exhaust_ctx = CardCtx {
        card_id: Some(card_id),
        card_uid: Some(card_uid),
        card_tags,
        card_type: Some(card_type),
    };
    hooks::dispatch_after_card_exhausted(state, &hook_exhaust_ctx, false);
    let exhaust_ctx = crate::relic_effects::CardEventCtx {
        card_id,
        card_uid: Some(card_uid),
        target,
        card_tags,
        energy_spent: 0,
    };
    let _ = crate::relic_effects::dispatch_after_card_exhausted(state, &exhaust_ctx);
}

pub(crate) fn history_course_replays(
    version: crate::GameVersion,
    card_type: crate::cards::CardType,
) -> bool {
    match version {
        crate::GameVersion::V0_107_1 => matches!(
            card_type,
            crate::cards::CardType::Attack | crate::cards::CardType::Skill
        ),
        crate::GameVersion::V0_111_0 => card_type == crate::cards::CardType::Attack,
    }
}

fn stamp_last_attack_skill_played(
    state: &mut CombatState,
    card: &crate::cards::Card,
    card_uid: crate::CardUid,
) {
    if history_course_replays(state.game_version, card.card_type)
        && card.combat_var(VarKey::IsDupe) == 0
    {
        state.combat_log.last_attack_skill_played =
            Some((card.card_id, card.upgraded, Some(card_uid)));
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CardPlayFinish {
    card: crate::cards::Card,
    stars_spent: i32,
    card_idx: usize,
    card_uid: crate::CardUid,
    target_uid: Option<CreatureUid>,
    resolved_cost: i32,
    weighted_drain: i8,
    extra_plays: i32,
    card_is_ethereal: bool,
    corruption_active_pre_dispatch: bool,
    /// EchoForm inputs captured at play-start, before the card's OnPlay
    /// (bead `sts2-rs-8ett`): the LIVE EchoForm amount and the count of
    /// first-in-series plays made this turn BEFORE this card. The card is
    /// echoed once iff `first_in_series_before < echo_form_amount_at_play_start`.
    echo_form_amount_at_play_start: i32,
    first_in_series_before: u32,
    rebound_amount_at_play_start: i32,
    nostalgia_prior_attacks_skills: u32,
    /// The Rebound stack this play uses was already spent (the play paused
    /// for a choice; see `spend_rebound_before_choice`).
    rebound_spent_before_choice: bool,
    feral_returns_to_hand: bool,
    resume_stage: u8,
    replays_done: i32,
}

/// The game settles where a played card will go, and spends the Rebound stack
/// that sends it to the top of the draw pile, before the card's effect runs:
/// the stack is already gone while the card waits for a choice (Headbutt,
/// Burning Pact, Armaments) and while it plays other cards (Beat Down).
fn commit_draw_top_redirect(
    state: &mut CombatState,
    card: &crate::cards::Card,
    feral_returns_to_hand: bool,
    corruption_active_pre_dispatch: bool,
    nostalgia_prior_attacks_skills: u32,
    rebound_amount_at_play_start: i32,
) -> Option<DrawTopRedirect> {
    let is_dupe = card.combat_var(VarKey::IsDupe) != 0;
    let leaves_play_elsewhere = crate::card_effects::card_exhausts_inst(card)
        || (card.card_type == cards::CardType::Skill && corruption_active_pre_dispatch)
        || card.card_type == cards::CardType::Power
        || is_dupe
        || matches!(card.card_id, cards::CardId::ShiningStrike | cards::CardId::ParticleWall);
    if leaves_play_elsewhere {
        return None;
    }
    let is_attack_or_skill = matches!(
        card.card_type,
        cards::CardType::Attack | cards::CardType::Skill
    );
    let redirect = resolve_draw_top_redirect(
        state,
        is_attack_or_skill,
        i64::from(nostalgia_prior_attacks_skills) + 1,
        rebound_amount_at_play_start,
        feral_returns_to_hand,
    );
    if redirect == Some(DrawTopRedirect::Rebound) {
        consume_rebound_stack(state);
    }
    redirect
}

/// A replay that pauses for a choice spends the stack the same way, if the
/// first run of the effect has not already done so.
fn spend_rebound_before_choice(state: &mut CombatState, mut fin: CardPlayFinish) -> CardPlayFinish {
    if !fin.rebound_spent_before_choice {
        fin.rebound_spent_before_choice = commit_draw_top_redirect(
            state,
            &fin.card,
            fin.feral_returns_to_hand,
            fin.corruption_active_pre_dispatch,
            fin.nostalgia_prior_attacks_skills,
            fin.rebound_amount_at_play_start,
        ) == Some(DrawTopRedirect::Rebound);
    }
    fin
}

pub fn play_card(state: &mut CombatState, hand_index: u8, target: Option<u8>) -> StepResult {
    // ── Pre-condition guards (illegal play → Advanced no-op) ─────────────
    if state.phase != CombatPhase::PlayerPlayPhase {
        return StepResult::Advanced;
    }
    if state.pending_choice.is_some() {
        return StepResult::Advanced;
    }
    let hi = hand_index as usize;
    if hi >= state.player.hand.len() {
        return StepResult::Advanced;
    }
    let card_uid = state.player.hand[hi];
    let card_idx = card_uid.0.get() as usize - 1;
    let card = state.cards[card_idx];

    // Forensics frame (`damage_trace`) covering the whole play, replays and
    // AfterCardPlayed included — anything the card sets in motion is
    // attributed to it unless an inner dispatcher (an orb evoke, an enemy
    // reaction) pushes its own frame. Disarmed by default; see the module.
    let _trace = if crate::damage_trace::armed() {
        Some(crate::damage_trace::push_source(format!(
            "card:{:?}",
            card.card_id
        )))
    } else {
        None
    };

    if player_should_play_blocked(state, &card) {
        return StepResult::Advanced;
    }

    // Bead `sts2-rs-zlx.5`: cost check goes through the
    // `modify_card_cost` channel so Corruption / Free* / etc. can
    // override the card's base cost before energy is spent. The
    // helper returns the resolved cost saturating-clamped to 0; an
    // empty-bus combat short-circuits to `card.cost.max(0)` so the
    // hot path stays branch-light.
    let effective_cost = hooks::effective_card_cost(state, card_uid);
    if i32::from(state.player.energy) < effective_cost {
        return StepResult::Advanced;
    }

    let effective_target_type = cards::effective_target_type(state, &card);
    let target_uid: Option<CreatureUid> = match effective_target_type {
        TargetType::Enemy => {
            let Some(ti) = target else {
                return StepResult::InvalidTarget;
            };
            let ti_usize = ti as usize;
            if ti_usize >= state.enemy_uids.len() {
                return StepResult::InvalidTarget;
            }
            let uid = state.enemy_uids[ti_usize];
            // Reject targeting a dead enemy. Python's `_resolve_target`
            // returns None for dead/missing creatures and `play_card`
            // returns False (combat.py:812-813).
            let alive =
                crate::creature_by_id(&state.creatures, uid.0).is_some_and(|c| c.current_hp > 0);
            if !alive {
                return StepResult::InvalidTarget;
            }
            Some(uid)
        }
        TargetType::Self_ | TargetType::None => None,
        TargetType::Random => {
            // Bead `sts2-rs-xuk` (G3 plumbing): `Random` cards dispatch
            // with `target_uid = None`. The handler internally calls
            // `state.get_random_enemy()` per-hit (mirroring Python's
            // `combat.rng.choice(combat.alive_enemies)` inside the
            // factory body — see e.g. `sts2_env/cards/ironclad.py:540`
            // `sword_boomerang`, `silent.py:229` `ricochet`,
            // `silent.py:297` `bouncing_flask`, `defect.py:677`
            // `flak_cannon`). Cards whose Python factory takes a
            // `target` parameter despite a `RANDOM_ENEMY` declaration
            // (BubbleBubble is the only one in the audit) also use
            // `None` here; their bodies handle the missing target by
            // routing through `get_random_enemy`.
            //
            // Empty-board guard: if no enemies are alive the handler
            // sees `get_random_enemy() == None` and short-circuits.
            // Energy + hand → discard still run, matching Python's
            // `play_card` behaviour for a played-but-no-target card.
            None
        }
        TargetType::AllEnemies => {
            // Bead `sts2-rs-yva` (G3 plumbing): `AllEnemies` cards
            // dispatch with `target_uid = None`. The handler iterates
            // `state.enemy_uids` internally (typically via the
            // `deal_damage_player_to_all` / `apply_power_to_all_enemies`
            // helpers in sts2-content) so damage and debuff fan-out
            // across every alive enemy in `state.enemy_uids` insertion
            // order — mirroring Python's `for enemy in combat.alive_enemies`
            // loops at e.g. `sts2_env/cards/ironclad.py` (Thunderclap,
            // Stomp, Conflagration, PactsEnd, HowlFromBeyond, Breakthrough),
            // `sts2_env/cards/silent.py` (DaggerSpray, FlickFlack, Haze,
            // PiercingWail, CorrosiveWave, GrandFinale), and
            // `sts2_env/cards/defect.py` (SweepingBeam, Uproar, Hyperbeam,
            // Shatter).
            //
            // Empty-board guard: an empty `state.enemy_uids` makes the
            // handler's iteration a no-op. Energy + hand → discard still
            // run, matching Python's `play_card` behaviour for a
            // played-but-no-target AoE.
            None
        }
    };

    // ── Commit play: spend energy, move Hand → Play ──────────────────────
    // The energy itself is paid by `spend_card_energy` below (after the
    // EchoForm capture, which reads no energy).

    let echo_form_amount_at_play_start =
        state.player_power_amount(crate::PowerKind::EchoForm).max(0);
    // Read through the max (GH #368.1) — the plain field alone reads 0 on any
    // state rebuilt from a wire, which made EchoForm echo every card.
    let first_in_series_before = echo_form_first_in_series_this_turn(state);
    let rebound_amount_at_play_start = state.player_power_amount(crate::PowerKind::Rebound).max(0);
    // 层数同样取开始时的值（这张牌自己打出或自动打出的 Nostalgia 不影响它的去向）；不满足时记成不会触发
    let nostalgia_prior_attacks_skills = {
        let prior = state.player.cards_played_this_turn[cards::CardType::Attack.index()]
            .saturating_add(state.player.cards_played_this_turn[cards::CardType::Skill.index()]);
        let amount = state.player_power_amount(crate::PowerKind::Nostalgia).max(0);
        if i64::from(prior) < i64::from(amount) { 0 } else { u32::MAX - 1 }
    };
    state.player.cards_first_in_series_this_turn = state
        .player
        .cards_first_in_series_this_turn
        .saturating_add(1);
    bump_echo_form_series_tally(state);

    let energy_spent_for_hook = spend_card_energy(state, card_idx, effective_cost);

    {
        let pl = &state.cards[card_idx];
        // The play logs carry the X value for an X-cost card and 0 for any
        // other, as they did before GH #741 started stamping non-X cards'
        // `energy_spent` (the workbench goldens pin this shape).
        let pl_energy = crate::cards::observational_energy_spent(pl);
        let (pl_id, pl_up) = (pl.card_id, pl.upgraded);
        record_play_into(
            &mut state.combat_log,
            pl_id,
            pl_up,
            pl_energy,
            false,
            target,
        );
        crate::event_log::record(
            state,
            crate::event_log::EventLogEntry::CardPlayStarted {
                card: pl_id,
                upgraded: pl_up,
                energy_spent: pl_energy,
                auto_played: false,
                target,
            },
        );
    }

    let stars_spent = spend_card_stars(state, card_idx);
    if stars_spent > 0 && state.is_over {
        return if state.player_won {
            StepResult::CombatWon
        } else {
            StepResult::CombatLost
        };
    }

    cards::move_card(&mut state.player, card_uid, PileKind::Hand, PileKind::Play)
        .expect("hand_index validated above");

    record_bound_play(state, card_idx);

    let weighted_drain: i8 = if let Some(crate::card_afflictions::CardAffliction {
        kind: crate::card_afflictions::CardAfflictionKind::Weighted,
        stacks,
        ..
    }) = card.affliction
    {
        i8::try_from(stacks.clamp(0, i32::from(i8::MAX))).expect("clamp keeps value in i8 range")
    } else {
        0
    };



    // Bead `sts2-rs-ff3hr`: relic-side `before_card_played` dispatch.
    // Fires after the energy spend + Hand→Play move so listeners
    // observe the play state (energy already deducted by the
    // modifier-resolved cost, which includes SpikedGauntlets' +1 on Power
    // cards — GH #742). The hooks-bus `before_card_played` channel is read-only
    // (`noop_hook!`), so the relic-side `&mut state` channel is the
    // canonical site for state-mutating pre-play hooks.
    let before_played_ctx = crate::relic_effects::CardEventCtx {
        card_id: card.card_id,
        card_uid: Some(card_uid),
        target: target_uid,
        card_tags: card.tags,
        energy_spent: energy_spent_for_hook,
    };
    if relic_channel_live(state, PlannedChannel::BeforeCardPlayed) {
        let _ = crate::relic_effects::dispatch_before_card_played(state, &before_played_ctx);
    }

    let resolved_cost = if card.is_x_cost() {
        state.cards[card_idx].energy_spent
    } else {
        effective_cost
    };
    let card_is_ethereal = card_is_ethereal_at_play(state, &card);
    hooks::dispatch_before_card_played_powers(state, resolved_cost, card_is_ethereal);
    hooks::juggling_before_card_played_v0111(state, card_uid, card.card_type);

    if let Some(t) = target_uid {
        hooks::update_surrounded_facing(state, t);
    }

    // Bead `sts2-rs-zlx.5`: Free* powers are "next N", not "this
    // turn" — decrement the consumed power's stack after a successful
    // free play (mirrors Python's `before_card_played` arm in
    // `card_play_effects.py:545/580/615`). The full hook channel
    // wiring of `before_card_played` is deferred; for now we inline
    // the decrement here for the three Free* PowerKinds.
    let _ = consume_free_card_power(state, card.card_type);

    if card.card_type == crate::cards::CardType::Attack {
        state.discount_stomp_on_attack_played();
    }


    let count_ctx = hooks::CardPlayCountCtx {
        owner: hooks::CreatureRef::Player,
        card_id: Some(card.card_id),
        card_uid: Some(card_uid),
        card_type: Some(card.card_type),
        card_tags: card.tags,
        target: target_uid,
    };
    let base_replay =
        card.base_replay_count + crate::enchantment_hooks::enchant_play_count_bonus(&card);
    let power_extra = hooks::dispatch_modify_card_play_count(state, &count_ctx);
    let live = relic_guarded_channel_live(state, GuardedChannel::RelicModifyCardPlayCount);
    let relic_extra = dispatch_if_live(state, live, 0, |state| {
        crate::relic_effects::dispatch_relic_modify_card_play_count(state, &count_ctx)
    });
    let extra_plays = power_extra + base_replay + relic_extra;
    let after_count_ctx = hooks::CardCtx {
        card_id: Some(card.card_id),
        card_uid: Some(card_uid),
        card_tags: card.tags,
        card_type: Some(card.card_type),
    };
    hooks::dispatch_after_modifying_card_play_count(state, &after_count_ctx);


    let corruption_active_pre_dispatch =
        state.player_power_amount(crate::PowerKind::Corruption) > 0;

    state.player.powered_hits_at_card_play_start = state.player.powered_hits_this_turn;
    state.combat_log.osty_attacks_at_card_play_start = state.combat_log.osty_attacks_this_turn;
    state.player.attack_command_suppressed_this_play = false;

    count_card_play_start(state);

    // ── Card effect dispatch ─────────────────────────────────────────────
    // Bead sts2-rs-ov4 (P6-1): replaced the per-CardId `match` arm with a
    // function-pointer registry lookup. Concrete handlers are installed by
    // `sts2-content::cards::dispatch::install_default_registry` at engine
    // boot (the Python bridge calls this; tests in this crate that exercise
    // `play_card` must `ensure_installed()` before dispatching).
    //
    // Unregistered CardIds return `EffectResult::NotImplemented`, which the
    // engine treats identically to `Resolved` for state-machine purposes —
    // the energy/hand/discard plumbing still runs, matching Python's
    // behaviour for cards whose factories yield empty `EffectsList`s.
    // The Rebound stack that will send this card to the top of the draw pile
    // is spent before the effect runs: cards the effect plays (Beat Down)
    // find it gone, and a Rebound among them leaves its own stack behind.
    let feral_returns_to_hand = reserve_feral_return(state, &card, resolved_cost, false);
    let rebound_spent_before_effect = commit_draw_top_redirect(
        state,
        &card,
        feral_returns_to_hand,
        corruption_active_pre_dispatch,
        nostalgia_prior_attacks_skills,
        rebound_amount_at_play_start,
    ) == Some(DrawTopRedirect::Rebound);
    let _result = crate::card_effects::dispatch_for_card(state, card_uid, card.card_id, target_uid);


    let fin = CardPlayFinish {
        card,
        stars_spent,
        card_idx,
        card_uid,
        target_uid,
        resolved_cost,
        weighted_drain,
        extra_plays,
        card_is_ethereal,
        corruption_active_pre_dispatch,
        echo_form_amount_at_play_start,
        first_in_series_before,
        rebound_amount_at_play_start,
        nostalgia_prior_attacks_skills,
        rebound_spent_before_choice: rebound_spent_before_effect,
        feral_returns_to_hand,
        resume_stage: 0,
        replays_done: 0,
    };

    if state.pending_choice.is_some() {
        if state.is_over {
            resolve_inline_auto_play_choices(state);
        } else {
            let fin = spend_rebound_before_choice(state, fin);
            state.pending_play = Some(crate::PendingPlay { finish: fin });
            return StepResult::PendingChoice;
        }
    }

    finish_card_play(state, fin)
}

/// Toy Box melts its next wax relic when the third combat since the last melt
/// is won, and its turn comes before the wax relics' (they were obtained
/// after it): a relic melting in this combat does not get its own
/// end-of-combat effect (Meat on the Bone does not heal). The run bridge
/// advances the Toy Box count and records the melt after the combat; this
/// marks the same relic early so the victory hooks skip it.
fn melt_toy_box_relic_due_this_combat(state: &mut CombatState) {
    const TOY_BOX_COMBATS: i32 = 3;
    let due = state.relics.iter().any(|r| {
        !r.is_melted
            && r.kind == crate::RelicKind::ToyBox
            && (r.counter.saturating_add(1)) % TOY_BOX_COMBATS == 0
    });
    if !due {
        return;
    }
    if let Some(index) = state.relics.iter().position(|r| r.is_wax && !r.is_melted) {
        state.relics.set_melted(index, true);
    }
}

/// Whether a card counts as Ethereal for the "Ethereal cards played" tally
/// (Pull From Below, Banshee's Cry): its own keyword, a this-combat grant
/// (Ghost Seed), or Hex on the player when the play finishes.
pub fn card_is_ethereal_at_play(state: &CombatState, card: &crate::cards::Card) -> bool {
    crate::card_effects::card_ethereal_inst(card)
        || card.combat_var(crate::cards::VarKey::EtherealThisCombat) != 0
        || state.player_power_amount(crate::PowerKind::Hex) > 0
}

// Cards created by the effect itself or by Calamity see this play.
// Later copies from relics such as Music Box only see subsequent plays.
fn record_ethereal_play(state: &mut CombatState, cards_before_relics: usize) {
    state.combat_log.ethereal_cards_played_this_combat = state
        .combat_log
        .ethereal_cards_played_this_combat
        .saturating_add(1);
    state.discount_existing_banshees_cries(cards_before_relics);
}

/// Reserve the return before the card can play another attack. Uproar
/// gets first claim even though the attack it plays finishes first.
fn reserve_feral_return(
    state: &mut CombatState,
    card: &cards::Card,
    cost: i32,
    auto_played: bool,
) -> bool {
    if card.card_type != cards::CardType::Attack || cost != 0 {
        return false;
    }
    let skips_dupe = (!auto_played || state.game_version >= crate::GameVersion::V0_111_0)
        && card.combat_var(VarKey::IsDupe) != 0;
    let stacks = state.player_power_amount(crate::PowerKind::Feral);
    let count = &mut state.combat_log.zero_cost_attacks_played_this_turn;
    let returns = !skips_dupe && (*count as i32) < stacks;
    // Feral includes attacks played before the power was acquired.
    if returns || stacks == 0 {
        *count = count.saturating_add(1);
    }
    returns
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum DrawTopRedirect {
    Nostalgia,
    Rebound,
}

fn resolve_draw_top_redirect(
    state: &CombatState,
    is_attack_or_skill: bool,
    started_attacks_skills: i64,
    rebound_stacks: i32,
    feral_applies: bool,
) -> Option<DrawTopRedirect> {
    // Read the stack off the mirror+legacy union, as every call site did.
    let nostalgia = state.player_power_amount(crate::PowerKind::Nostalgia);
    let nostalgia_applies =
        is_attack_or_skill && nostalgia > 0 && started_attacks_skills <= i64::from(nostalgia);
    if rebound_stacks <= 0 {
        return nostalgia_applies.then_some(DrawTopRedirect::Nostalgia);
    }
    if !nostalgia_applies && !feral_applies {
        return Some(DrawTopRedirect::Rebound);
    }
    // Rebound only redirects a card still headed for discard. Feral always
    // returns the attack to hand, but can't undo an earlier Rebound spend.
    for uid in state.player_power_uids() {
        match state.powers.get_by_id(uid.0).map(|p| p.kind) {
            Some(crate::PowerKind::Feral) if feral_applies => return None,
            Some(crate::PowerKind::Nostalgia) if nostalgia_applies => {
                return Some(DrawTopRedirect::Nostalgia);
            }
            Some(crate::PowerKind::Rebound) => return Some(DrawTopRedirect::Rebound),
            _ => {}
        }
    }
    // Neither instance is reachable through the uid walk (a test fixture that
    // pushed an amount without a power row). Keep the pre-GH-#650 answer.
    nostalgia_applies.then_some(DrawTopRedirect::Nostalgia)
}

fn fire_draw_top_redirect(state: &mut CombatState, which: DrawTopRedirect) {
    match which {
        DrawTopRedirect::Nostalgia => {
            crate::event_log::flash_player_power(state, crate::PowerKind::Nostalgia);
        }
        DrawTopRedirect::Rebound => consume_rebound_stack(state),
    }
}

fn consume_rebound_stack(state: &mut CombatState) {
    crate::event_log::flash_player_power(state, crate::PowerKind::Rebound);
    let Some(uid) = state.player_power_uids().into_iter().find(|u| {
        state
            .powers
            .get_by_id(u.0)
            .is_some_and(|p| p.kind == crate::PowerKind::Rebound)
    }) else {
        return;
    };
    hooks::apply_effects(
        state,
        &[hooks::Effect::DecrementPowerAmount {
            listener: hooks::ListenerRef::Power(uid),
            delta: -1,
        }],
    );
}

fn spend_card_stars(state: &mut CombatState, card_idx: usize) -> i32 {
    if state.cards[card_idx].card_id == cards::CardId::Stardust {
        // Pay X before The Sealed Throne grants stars. Store X + 1 so even
        // a zero payment stays fixed through the card body and replays.
        let spent = state.spend_stars_for_card(i32::from(state.player.stars));
        state.cards[card_idx].set_combat_var(VarKey::AutoPlayStarX, spent + 1);
        spent
    } else {
        let cost = crate::effective_star_cost_in_combat(state, &state.cards[card_idx]);
        state.spend_stars_for_card(cost)
    }
}

pub(crate) fn spend_card_energy(
    state: &mut CombatState,
    card_idx: usize,
    effective_cost: i32,
) -> i32 {
    // Bead `sts2-rs-zlx.5`: spend the modifier-resolved cost (not the
    // raw `card.cost`) so a Corrupted Skill / Free* card actually
    // deducts zero. `effective_cost` is i32 ≥ 0; clamp to i8 before
    // subtraction because `state.player.energy` is i8.
    let cost = effective_cost.max(0);
    state.player.energy = state.player.energy.saturating_sub(cost);
    let energy_spent_for_hook: i32 = if state.cards[card_idx].is_x_cost() {
        let raw_x = i32::from(state.player.energy).max(0);
        state.cards[card_idx].energy_spent = raw_x;
        state.player.energy = 0;
        raw_x
    } else {
        let paid = cost;
        state.cards[card_idx].energy_spent = paid;
        paid
    };

    crate::hooks::dispatch_after_energy_spent(state, energy_spent_for_hook);
    state.combat_log.energy_spent_this_turn = state
        .combat_log
        .energy_spent_this_turn
        .saturating_add(energy_spent_for_hook);
    if energy_spent_for_hook > 0 {
        crate::event_log::record(
            state,
            crate::event_log::EventLogEntry::EnergySpent {
                amount: energy_spent_for_hook,
            },
        );
    }
    energy_spent_for_hook
}

pub(crate) fn check_for_empty_hand(state: &mut CombatState) {
    if state.player.hand.is_empty() {
        let _ = crate::relic_effects::dispatch_after_hand_emptied(
            state,
            &hooks::CombatLifecycleCtx::default(),
        );
    }
}

// Danse Macabre sees the current cost on each play. The previous play
// can change it (e.g. Borrowed Time), but X retains the original spend.
fn replay_power_cost(state: &CombatState, uid: crate::CardUid, original: i32) -> i32 {
    let card = &state.cards[uid.0.get() as usize - 1];
    if card.is_x_cost() {
        original
    } else {
        hooks::effective_card_cost_inst(state, card, uid)
    }
}

/// Pre-play hooks shared by replays from hand and auto-play.
fn before_card_replay(
    state: &mut CombatState,
    played_ctx: crate::relic_effects::CardEventCtx,
    card_type: cards::CardType,
    resolved_cost: i32,
) {
    // Feral counts each earlier free attack play, including replays. Once
    // active, it spends a return only on the original card's redirect.
    if card_type == cards::CardType::Attack
        && resolved_cost == 0
        && state.player_power_amount(crate::PowerKind::Feral) == 0
    {
        let count = &mut state.combat_log.zero_cost_attacks_played_this_turn;
        *count = count.saturating_add(1);
    }
    if relic_channel_live(state, PlannedChannel::BeforeCardPlayed) {
        let ctx = crate::relic_effects::CardEventCtx {
            energy_spent: resolved_cost.max(0),
            ..played_ctx
        };
        let _ = crate::relic_effects::dispatch_before_card_played(state, &ctx);
    }
    // A nested play can turn the player away from the replay's target.
    if let Some(target) = played_ctx.target {
        hooks::update_surrounded_facing(state, target);
    }
}

pub(crate) fn finish_card_play(state: &mut CombatState, fin: CardPlayFinish) -> StepResult {
    let fin_copy = fin.clone();
    let CardPlayFinish {
        card,
        stars_spent,
        card_idx,
        card_uid,
        target_uid,
        resolved_cost,
        weighted_drain,
        extra_plays,
        card_is_ethereal,
        corruption_active_pre_dispatch,
        echo_form_amount_at_play_start,
        first_in_series_before,
        rebound_amount_at_play_start,
        nostalgia_prior_attacks_skills,
        rebound_spent_before_choice,
        feral_returns_to_hand,
        resume_stage,
        replays_done,
    } = fin;
    // sls2：AfterCardPlayed 的上下文是纯数据，提到前面（续行时也要用）
    let played_ctx = crate::relic_effects::CardEventCtx {
        card_id: card.card_id,
        card_uid: Some(card_uid),
        target: target_uid,
        card_tags: card.tags,
        energy_spent: resolved_cost,
    };
    let hook_played_ctx = hooks::CardCtx {
        card_id: Some(card.card_id),
        card_uid: Some(card_uid),
        card_tags: card.tags,
        card_type: Some(card.card_type),
    };
    let echo_this_card =
        i64::from(first_in_series_before) < i64::from(echo_form_amount_at_play_start);
    let after_play = |state: &mut CombatState, last_play: bool| {
        // Replays share one Void Form charge. Spend it before Mummified Hand
        // checks costs on the final play, keeping earlier replay choices free.
        if last_play {
            bump_void_form_play_tally(state);
        }
        if relic_channel_live(state, PlannedChannel::AfterCardPlayed) {
            let _ = crate::relic_effects::dispatch_after_card_played(state, &played_ctx);
        }
        // One star payment per card. Black Hole lands after the final attack
        // (including Skittish block), before Curl Up reacts to that play.
        if last_play {
            state.apply_black_hole_on_stars_event(stars_spent);
        }
        let cards_before_relics = hooks::dispatch_after_card_played(state, &hook_played_ctx);
        // Goopy grows after each resolved play, including replays, before
        // the next play calculates its block.
        crate::enchantment_hooks::dispatch_after_card_played(state, card_uid);
        cards_before_relics
    };
    // Swift can pause its draw for Stratagem. Finish the draw before
    // after-play listeners run, without firing the enchantment twice.
    const AFTER_ENCHANTMENT: u8 = 3;
    // An after-play draw (e.g. Iron Club) can pause for Stratagem. The pick
    // and the draw take hand slots before late effects such as Make It So.
    // Resume after the play tallies, without repeating the relic hooks.
    const BEFORE_LATE_EFFECTS: u8 = 4;
    const BEFORE_ECHO_LATE_EFFECTS: u8 = 5;
    let pause_for_draw = |state: &mut CombatState, stage, done| {
        if state.pending_draw_resume.is_none() || state.pending_choice.is_none() || state.is_over {
            return false;
        }
        let finish = CardPlayFinish {
            resume_stage: stage,
            replays_done: done,
            ..fin_copy
        };
        state.pending_play = Some(crate::PendingPlay { finish });
        true
    };
    if resume_stage == 0 {
        crate::enchantment_hooks::dispatch_on_card_played(state, card_uid);
        if state.pending_choice.is_some() {
            if state.is_over {
                resolve_inline_auto_play_choices(state);
            } else {
                let finish = CardPlayFinish { resume_stage: AFTER_ENCHANTMENT, ..fin_copy };
                state.pending_play = Some(crate::PendingPlay { finish });
                return StepResult::PendingChoice;
            }
        }
    }

    // Replays have already finished the initial play.
    if resume_stage == 0 || resume_stage == AFTER_ENCHANTMENT {

    if weighted_drain != 0 {
        state.player.energy = state.player.energy.saturating_sub(i32::from(weighted_drain)).max(0);
    }

    state.combat_log.player_card_plays_this_combat = state
        .combat_log
        .player_card_plays_this_combat
        .saturating_add(1);
    state.combat_log.card_plays_finished_this_turn = state
        .combat_log
        .card_plays_finished_this_turn
        .saturating_add(1);
    crate::event_log::record(
        state,
        crate::event_log::EventLogEntry::CardPlayFinished {
            card: card.card_id,
            upgraded: card.upgraded,
        },
    );

    stamp_last_attack_skill_played(state, &card, card_uid);

    let cards_before_relics = after_play(state, extra_plays <= 0 && !echo_this_card);

    // Bead `sts2-rs-22ttw`: apply RupturePower's deferred Strength now that
    // the card has fully resolved. See [`flush_rupture_deferred_strength`].
    flush_rupture_deferred_strength(state);

    // Bead `sts2-rs-r6l9`: tally this play in the per-turn
    // cards-played bucket (Python: `_played_cards_this_turn.append(card)`
    // at `sts2-rl-agent@01c094d:sts2_env/core/combat.py:931`, after the
    // `fire_after_card_played` call). Read by
    // `CombatState::count_player_cards_played_this_turn`. EchoForm
    // replays bump the same bucket once per replay (mirrors the Python
    // pin where each `remaining_plays` iteration appends — see the loop
    // at `combat.py:872-935`).
    {
        let idx = card.card_type.index();
        state.player.cards_played_this_turn[idx] =
            state.player.cards_played_this_turn[idx].saturating_add(1);
    }

    if card_is_ethereal_at_play(state, &card) {
        record_ethereal_play(state, cards_before_relics);
    }

    if card.card_type == crate::cards::CardType::Skill {
        state.discount_pinpoint_on_skill_played();
    }

    if pause_for_draw(state, BEFORE_LATE_EFFECTS, 0) {
        return StepResult::PendingChoice;
    }
    }
    if matches!(
        resume_stage,
        0 | AFTER_ENCHANTMENT | BEFORE_LATE_EFFECTS | BEFORE_ECHO_LATE_EFFECTS
    ) {
        crate::card_effects::fire_late_effects(state, &hook_played_ctx);
    }

    // ── OneTwoPunch replay loop (bead `sts2-rs-76t5`) ────────────────────
    // Replay the card `extra_plays` additional times (mirrors the
    // `for _ in range(play_count - 1)` arm of Python's
    // `_resume_pending_play`). Each replay re-runs the card effect and
    // re-fires both `after_card_played` buses (so Rage / Afterimage /
    // event-reward relics tick once per replay), matching the EchoForm
    // replay shape below. The card stays on the Play pile across
    // replays; the move-to-Discard step at the end of the function
    // runs once.
    //
    // Combat-end short-circuit: if a replay killed the last enemy,
    // stop replaying to avoid `apply_damage` on an empty board.
    let first_replay = replays_done;
    let replay_count = if matches!(resume_stage, 2 | BEFORE_ECHO_LATE_EFFECTS) {
        0
    } else {
        extra_plays.max(0)
    };
    for replay_i in first_replay..replay_count {
        // sls2：从这次重放的选牌续行：它的 OnPlay 已做完，直接接 AfterCardPlayed 起的收尾
        let resumed_here = resume_stage == 1 && replay_i == first_replay;
        if !resumed_here {
        if multi_play_stops_v0111(state) {
            break;
        }
        before_card_replay(state, played_ctx, card.card_type, resolved_cost);
        crate::hooks::dispatch_before_card_played_powers(
            state,
            replay_power_cost(state, card_uid, resolved_cost),
            card_is_ethereal,
        );
        crate::hooks::juggling_before_card_played_v0111(state, card_uid, card.card_type);
        let _ = consume_free_card_power(state, card.card_type);
        // Stomp's shave is a `BeforeCardPlayed` hook — pre-body, once per
        // replay iteration (see the initial-play site above).
        if card.card_type == crate::cards::CardType::Attack {
            state.discount_stomp_on_attack_played();
        }
        count_card_play_start(state);
        let _ = crate::card_effects::dispatch_for_card(state, card_uid, card.card_id, target_uid);
        if weighted_drain != 0 {
            state.player.energy = state.player.energy.saturating_sub(i32::from(weighted_drain)).max(0);
        }
        if state.pending_choice.is_some() {
            if state.is_over {
                resolve_inline_auto_play_choices(state);
            } else {
                // sls2：把这次重放的选牌交给玩家，选完从这里续行（见 `resume_stage`）
                let paused = CardPlayFinish { resume_stage: 1, replays_done: replay_i, ..fin_copy };
                let paused = spend_rebound_before_choice(state, paused);
                state.pending_play = Some(crate::PendingPlay { finish: paused });
                return StepResult::PendingChoice;
            }
        }
        } // sls2：!resumed_here
        // The card's enchantment acts on every play of the card, replays included
        // (an Adroit card played twice gains its Block twice).
        crate::enchantment_hooks::dispatch_on_card_played(state, card_uid);
        let cards_before_relics = after_play(state, replay_i + 1 == replay_count && !echo_this_card);
        state.combat_log.player_card_plays_this_combat = state
            .combat_log
            .player_card_plays_this_combat
            .saturating_add(1);
        state.combat_log.card_plays_finished_this_turn = state
            .combat_log
            .card_plays_finished_this_turn
            .saturating_add(1);
        crate::hooks::pale_blue_dot_after_card_played_v0111(state);
        stamp_last_attack_skill_played(state, &card, card_uid);
        flush_rupture_deferred_strength(state);
        {
            let idx = card.card_type.index();
            state.player.cards_played_this_turn[idx] =
                state.player.cards_played_this_turn[idx].saturating_add(1);
        }
        if card_is_ethereal_at_play(state, &card) {
            record_ethereal_play(state, cards_before_relics);
        }
        if card.card_type == crate::cards::CardType::Skill {
            state.discount_pinpoint_on_skill_played();
        }
        // Per-replay `AfterCardPlayedLate` (see the initial-play site).
        if pause_for_draw(state, BEFORE_LATE_EFFECTS, replay_i + 1) {
            return StepResult::PendingChoice;
        }
        crate::card_effects::fire_late_effects(state, &hook_played_ctx);
        if state.is_over {
            break;
        }
    }

    // sls2：resume_stage == 2 表示 Echo 重放的 OnPlay 已做完、选牌已交给玩家，续行只做收尾
    if echo_this_card && resume_stage != BEFORE_ECHO_LATE_EFFECTS {
        let echo_resumed = resume_stage == 2;
        if !echo_resumed {
            crate::event_log::flash_player_power(state, crate::PowerKind::EchoForm);
        }
        if echo_resumed || !multi_play_stops_v0111(state) {
            if !echo_resumed {
            before_card_replay(state, played_ctx, card.card_type, resolved_cost);
            crate::hooks::dispatch_before_card_played_powers(
                state,
                replay_power_cost(state, card_uid, resolved_cost),
                card_is_ethereal,
            );
            crate::hooks::juggling_before_card_played_v0111(state, card_uid, card.card_type);
            let _ = consume_free_card_power(state, card.card_type);
            // Bead `sts2-rs-stomp`: Stomp's shave is a `BeforeCardPlayed`
            // hook — pre-body, once per Echo replay (see the initial-play
            // site above).
            if card.card_type == crate::cards::CardType::Attack {
                state.discount_stomp_on_attack_played();
            }
            count_card_play_start(state);
            // Re-run the card effect.
            let _ =
                crate::card_effects::dispatch_for_card(state, card_uid, card.card_id, target_uid);
            if weighted_drain != 0 {
                state.player.energy = state.player.energy.saturating_sub(i32::from(weighted_drain)).max(0);
            }
            // Bead `sts2-rs-replay-choice`: resolve this Echo replay's choice
            // inline before `after_card_played`, same as the `extra_plays`
            // loop above (a choice-card under EchoForm would otherwise lose
            // every replay's selection to slot-overwrite).
            if state.pending_choice.is_some() {
                if state.is_over {
                    resolve_inline_auto_play_choices(state);
                } else {
                    // sls2：Echo 重放的选牌同样交给玩家
                    let paused = CardPlayFinish { resume_stage: 2, replays_done: 0, ..fin_copy };
                    let paused = spend_rebound_before_choice(state, paused);
                    state.pending_play = Some(crate::PendingPlay { finish: paused });
                    return StepResult::PendingChoice;
                }
            }
            } // sls2：!echo_resumed
            // The card's enchantment acts on every play of the card, replays included
            // (an Adroit card played twice gains its Block twice).
            crate::enchantment_hooks::dispatch_on_card_played(state, card_uid);
            let cards_before_relics = after_play(state, true);
            flush_rupture_deferred_strength(state);
            // Bead `sts2-rs-r6l9`: count each Echo replay in the
            // per-turn play buckets (matches Python's per-iteration
            // append in `combat.py:872-935`).
            {
                let idx = card.card_type.index();
                state.player.cards_played_this_turn[idx] =
                    state.player.cards_played_this_turn[idx].saturating_add(1);
            }
            state.combat_log.player_card_plays_this_combat = state
                .combat_log
                .player_card_plays_this_combat
                .saturating_add(1);
            state.combat_log.card_plays_finished_this_turn = state
                .combat_log
                .card_plays_finished_this_turn
                .saturating_add(1);
            // v0.111.0: the finished-play count is current only now (see the
            // `extra_plays` loop above). No-op before v0.111.0.
            crate::hooks::pale_blue_dot_after_card_played_v0111(state);
            stamp_last_attack_skill_played(state, &card, card_uid);
            // Combat-long ETHEREAL tally also counts each Echo replay (mirrors
            // the per-turn tally above).
            if card_is_ethereal_at_play(state, &card) {
                record_ethereal_play(state, cards_before_relics);
            }
            if card.card_type == crate::cards::CardType::Skill {
                state.discount_pinpoint_on_skill_played();
            }
            // Per-replay `AfterCardPlayedLate` (see the initial-play site).
            if pause_for_draw(state, BEFORE_ECHO_LATE_EFFECTS, 0) {
                return StepResult::PendingChoice;
            }
            crate::card_effects::fire_late_effects(state, &hook_played_ctx);
            // (EchoForm now grants a single extra play, so there is no replay
            // loop to break out of on a combat-ending replay — the cleanup
            // below already no-ops on an empty board.)
        }
    }

    // Enlightenment caps the cost for the whole play, including replays.
    // Danse Macabre checks the current cost before each one.
    state.restore_temporary_cost_cap(card_uid);

    if card.card_id == cards::CardId::Stardust {
        state.cards[card_idx].set_combat_var(VarKey::AutoPlayStarX, 0);
    }

    let corruption_exhausts_skill =
        card.card_type == cards::CardType::Skill && corruption_active_pre_dispatch;
    let played_card_is_dupe = card.combat_var(VarKey::IsDupe) != 0;
    if feral_returns_to_hand && state.pending_choice.is_none() {
        crate::event_log::flash_player_power(state, crate::PowerKind::Feral);
        if let Some(pos) = state.player.play.iter().position(|&u| u == card_uid) {
            state.player.play.remove(pos);
            if state.player.hand.len() < crate::cards::HAND_LIMIT {
                state.player.hand.insert(0, card_uid);
            } else {
                state.player.discard.insert(0, card_uid);
            }
        }
    } else if ((crate::card_effects::card_exhausts_inst(&card) && !played_card_is_dupe)
        || corruption_exhausts_skill)
        && state.pending_choice.is_none()
    {
        let _ = cards::move_card(
            &mut state.player,
            card_uid,
            PileKind::Play,
            PileKind::Exhaust,
        );
        fire_after_card_exhausted(
            state,
            card.card_id,
            card_uid,
            target_uid,
            card.tags,
            card.card_type,
        );
    } else if card.card_type == cards::CardType::Power || played_card_is_dupe {
        if let Some(pos) = state.player.play.iter().position(|&u| u == card_uid) {
            state.player.play.remove(pos);
        }
    } else if state.pending_choice.is_none() {
        let is_attack_or_skill = matches!(
            card.card_type,
            cards::CardType::Attack | cards::CardType::Skill
        );
        let is_shining_strike = card.card_id == cards::CardId::ShiningStrike;
        let is_particle_wall = card.card_id == cards::CardId::ParticleWall;
        if is_shining_strike {
            if let Some(pos) = state.player.play.iter().position(|&u| u == card_uid) {
                state.player.play.remove(pos);
                state.player.draw.insert(0, card_uid);
                cards::pin_top(&mut state.player, card_uid);
            }
        } else if is_particle_wall {
            // `move_card_to_hand` removes from the Play pile and pushes to Hand
            // (overflow -> Discard at HAND_LIMIT), the accepted position from
            // bead `sts2-rs-653b`.
            state.move_card_to_hand(card_uid);
        } else if let Some(which) = if rebound_spent_before_choice {
            Some(DrawTopRedirect::Rebound)
        } else {
            resolve_draw_top_redirect(
                state,
                is_attack_or_skill,
                // sls2：用出牌开始时的快照（含本牌一次），不用结算时的计数（见 `nostalgia_prior_attacks_skills`）
                i64::from(nostalgia_prior_attacks_skills) + 1,
                rebound_amount_at_play_start,
                false,
            )
        } {
            if !rebound_spent_before_choice {
                fire_draw_top_redirect(state, which);
            }
            if let Some(pos) = state.player.play.iter().position(|&u| u == card_uid) {
                state.player.play.remove(pos);
                state.player.draw.insert(0, card_uid);
                cards::pin_top(&mut state.player, card_uid);
            }
        } else {
            let _ = cards::move_card(
                &mut state.player,
                card_uid,
                PileKind::Play,
                PileKind::Discard,
            );
        }
    }

    // On-play discounts expire in every destination, including a Feral return.
    if state.pending_choice.is_none() {
        let c = &mut state.cards[card_idx];
        c.set_combat_var(VarKey::FreeThisTurn, 0);
        c.set_combat_var(VarKey::FreeUntilPlayed, 0);
        c.expire_snecko_roll(&state.combat_log);
        c.combat_vars.zero(VarKey::CostReductionUntilPlayed);
    }

    // ── Per-turn played-card counters ────────────────────────────────────
    // Bead `sts2-rs-j9x8`: track Skills played this turn so MakeItSo's
    // late-effect can gate "every N skills played → return to hand".
    // Mirrors Python's `_played_cards_this_turn.append(card)` at
    // `sts2-rl-agent@01c094d:sts2_env/core/combat.py:886` — the
    // append happens AFTER `fire_after_card_played` and BEFORE
    // `_fire_after_card_played_late`, so the late-effect sweep sees
    // the just-played card in the count.
    if card.card_type == cards::CardType::Skill {
        state.player.skills_played_this_turn =
            state.player.skills_played_this_turn.saturating_add(1);
    }

    // Bead `sts2-rs-3k85q`: removed a duplicate `move_card(Play→Discard)`
    // that lived here as a stale fallback from the pre-exhaust-registry
    // refactor — the if/else above already routes the played card to its
    // correct destination (Exhaust / Power-removed / Discard). The second
    // move was a no-op for normal cards (card already gone from Play, so
    // `move_card` returned `Err` swallowed by `let _`) but masked the
    // intent of the cleanup block.

    // (The `AfterCardPlayedLate` sweep — `fire_late_effects`, bead
    // `sts2-rs-j9x8` — now runs per play inside the play loop above, before
    // routing; GH #806.)

    if state.pending_choice.is_none() && !state.is_over {
        check_for_empty_hand(state);
    }

    // ── VoidForm-style end-turn-after-current-play rider ─────────────────
    // Bead `sts2-rs-3guy`: if the resolved card handler called the Rust
    // analogue of Python's `combat.request_end_turn_after_current_play()`
    // (raised `PlayerCombatState.request_end_turn_after_play`), advance
    // to `PlayerEndTurnPhaseOne` now so the player's remaining turn is
    // skipped. Mirrors the consumer at
    // `sts2-rl-agent@01c094d:sts2_env/core/combat.py:909-911` which runs
    // AFTER the discard/exhaust move + `_fire_after_card_played_late`
    // and BEFORE the implicit return-to-play-loop step — same slot in
    // the Rust pipeline (after `fire_late_effects` above, before the
    // combat-end check below). VoidForm (regent.py:842-846) is the
    // current sole producer at pin 01c094d.
    //
    // Guarded by `phase == PlayerPlayPhase` so a card body that already
    // moved phases (e.g. via a `pending_choice`) does not get
    // double-bumped, and short-circuited when combat ended on the
    // played card so we don't stomp a `CombatWon`/`Lost` end state.
    if state.player.request_end_turn_after_play {
        state.player.request_end_turn_after_play = false;
        if state.phase == CombatPhase::PlayerPlayPhase && !state.is_over {
            return end_turn_dispatch(state);
        }
    }

    // ── Combat-end check ─────────────────────────────────────────────────
    // Strike may have killed the last enemy → CombatWon.
    check_combat_end(state)
}

pub fn flush_played_cards_after_choice(state: &mut CombatState) {
    let remaining: smallvec::SmallVec<[crate::CardUid; 4]> =
        state.player.play.iter().copied().collect();
    for uid in remaining {
        let idx = uid.0.get() as usize - 1;
        let Some(card) = state.cards.get(idx).copied() else {
            let _ = cards::move_card(&mut state.player, uid, PileKind::Play, PileKind::Discard);
            continue;
        };
        {
            let c = &mut state.cards[idx];
            c.set_combat_var(crate::cards::VarKey::FreeThisTurn, 0);
            // sls2：与即时路径的 late clear 一致（这几项不再在出牌开始时清，见 finish_card_play）
            c.set_combat_var(crate::cards::VarKey::FreeUntilPlayed, 0);
            c.expire_snecko_roll(&state.combat_log);
            c.combat_vars.zero(crate::cards::VarKey::CostReductionUntilPlayed);
        }
        let corruption_exhausts_skill = card.card_type == cards::CardType::Skill
            && state.player_power_amount(crate::PowerKind::Corruption) > 0;
        let flushed_is_dupe = card.combat_var(VarKey::IsDupe) != 0;
        if flushed_is_dupe && !corruption_exhausts_skill {
            if let Some(pos) = state.player.play.iter().position(|&u| u == uid) {
                state.player.play.remove(pos);
            }
            continue;
        }
        if crate::card_effects::card_exhausts_inst(&card) || corruption_exhausts_skill {
            let _ = cards::move_card(&mut state.player, uid, PileKind::Play, PileKind::Exhaust);
            fire_after_card_exhausted(state, card.card_id, uid, None, card.tags, card.card_type);
            continue;
        }
        // An after-play draw can pause for a choice. As in finish_card_play,
        // the card's own return takes priority over Rebound and Nostalgia.
        match card.card_id {
            cards::CardId::ShiningStrike => {
                state.insert_card_into_draw_pile(uid, false);
                continue;
            }
            cards::CardId::ParticleWall => {
                state.move_card_to_hand(uid);
                continue;
            }
            _ => {}
        }
        let is_attack_or_skill = matches!(
            card.card_type,
            cards::CardType::Attack | cards::CardType::Skill
        );
        let attacks_skills_this_turn = state.player.cards_played_this_turn
            [cards::CardType::Attack.index()]
        .saturating_add(state.player.cards_played_this_turn[cards::CardType::Skill.index()]);
        if let Some(which) = resolve_draw_top_redirect(
            state,
            is_attack_or_skill,
            i64::from(attacks_skills_this_turn),
            state.player_power_amount(crate::PowerKind::Rebound),
            false,
        ) {
            fire_draw_top_redirect(state, which);
            if let Some(pos) = state.player.play.iter().position(|&u| u == uid) {
                state.player.play.remove(pos);
                state.player.draw.insert(0, uid);
                // Pin so a subsequent PIMC re-shuffle doesn't scramble the
                // known top card. Bead `sts2-rs-09x5n`.
                cards::pin_top(&mut state.player, uid);
            }
        } else {
            let _ = cards::move_card(&mut state.player, uid, PileKind::Play, PileKind::Discard);
        }
    }
}

/// Auto-play the top card of the draw pile, force-exhausting it after the
/// effect resolves. Mirrors Python's `auto_play_card(card, force_exhaust=True)`
/// at `sts2-rl-agent@01c094d:sts2_env/core/combat.py:2067-2089` (which routes
/// into `_execute_card_play(..., spend_energy=False, force_exhaust=True)` at
/// `combat.py:829-867`).
///
/// Pipeline (matches the `spend_energy=False, force_exhaust=True` shape of
/// `_execute_card_play` + `_resume_pending_play`, modulo the deferred
/// `before_card_played` / `EchoForm` replay paths — see divergence notes):
///
///   1. Reshuffle discard into draw if draw is empty.
///   2. If draw is still empty, return `false` (no auto-play happened).
///   3. Pop the top card and push it onto the Play pile (no energy spent,
///      no cost check, no `before_card_played` channel — Python's auto-play
///      does fire `before_card_played` per replay but we elide it here at
///      this pin to avoid Havoc / Free* power double-counting; tracked under
///      the parity follow-up for `sts2-rs-tlyk` if a future bead surfaces a
///      listener that needs it).
///   4. Resolve target (Enemy → first hittable enemy; Self/None/AllEnemies →
///      `None`), mirroring Python's `_resolve_target(card, None)` at
///      `combat.py:1288-1311` for an auto-played card with no explicit target.
///   5. Dispatch the on-play effect.
///   6. Fire both `after_card_played` buses (`relic_effects` + hooks), so
///      Rage / Afterimage / `PhantomBlades` / event-reward relics tick for
///      the auto-played card.
///   7. Move Play → Exhaust and fire both `after_card_exhausted` buses
///      (mirrors Python's `force_exhaust` branch at `combat.py:902-904`).
///
/// **Returns** `true` iff a card was auto-played and exhausted.
///
/// **`EchoForm` divergence (`sts2-rs-tlyk`):** Python's `_execute_card_play`
/// uses `modify_card_play_count` to obtain the replay count, which lets
/// `EchoForm` replay an auto-played card. We do not replay here. Listed under
/// `tests/parity/known_divergences.md` for follow-up if the gap proves
/// observable.
pub fn auto_play_card_from_draw_top(state: &mut CombatState, force_exhaust: bool) -> bool {
    auto_play_draw_batch(
        state,
        crate::PendingAutoplay {
            remaining: 1,
            force_exhaust,
            ..Default::default()
        },
    )
}

fn auto_play_i_am_invincible_from_draw_top(state: &mut CombatState) -> Option<crate::CardUid> {
    let listeners: smallvec::SmallVec<[crate::CardUid; 4]> = state
        .player
        .hand
        .iter()
        .chain(state.player.draw.iter())
        .chain(state.player.discard.iter())
        .chain(state.player.exhaust.iter())
        .chain(state.player.play.iter())
        .copied()
        .filter(|uid| {
            let idx = uid.0.get() as usize - 1;
            state
                .cards
                .get(idx)
                .is_some_and(|c| c.card_id == cards::CardId::IAmInvincible)
        })
        .collect();
    // GH #785: the copies in the draw pile's unknown middle (none with the
    // flag clear).
    let middle_copies: smallvec::SmallVec<[crate::CardUid; 4]> = if state.player.deferred_draw_order
    {
        let middle = cards::unknown_middle_uids(&state.player);
        listeners
            .iter()
            .copied()
            .filter(|u| middle.contains(u))
            .collect()
    } else {
        smallvec::SmallVec::new()
    };
    let mut middle_walked = false;
    let mut sampled_pin: Option<crate::CardUid> = None;
    for uid in listeners {
        if state.is_over {
            break;
        }
        if middle_copies.contains(&uid) {
            // The unknown-middle copies are asked as one top-down walk at the
            // first of them (they are contiguous in the snapshot's draw
            // segment); see the doc above.
            if !middle_walked {
                middle_walked = true;
                let mut asked: smallvec::SmallVec<[crate::CardUid; 4]> = smallvec::SmallVec::new();
                while !state.is_over {
                    let Some(top) = peek_i_am_invincible_top(
                        state,
                        |u| middle_copies.contains(&u) && !asked.contains(&u),
                        &mut sampled_pin,
                    ) else {
                        break;
                    };
                    asked.push(top);
                    auto_play_peeked_i_am_invincible(state, top);
                }
            }
            continue;
        }
        if peek_i_am_invincible_top(state, |u| u == uid, &mut sampled_pin).is_none() {
            continue;
        }
        auto_play_peeked_i_am_invincible(state, uid);
    }
    // Still the pinned top? (A later copy's play would have popped it.)
    sampled_pin
        .filter(|&u| state.player.draw.first() == Some(&u) && state.player.pinned_top.contains(&u))
}

/// One I Am Invincible "am I on top?" check: [`cards::peek_top_card_if`] on
/// the shuffle stream. When the peek had to SAMPLE the top (it read RNG) and
/// the sampled card is not a match, that card is now the pinned top and is
/// recorded in `sampled_pin` for [`auto_play_i_am_invincible_from_draw_top`]
/// to hand back. GH #785 / #894.
fn peek_i_am_invincible_top(
    state: &mut CombatState,
    pred: impl Fn(crate::CardUid) -> bool,
    sampled_pin: &mut Option<crate::CardUid>,
) -> Option<crate::CardUid> {
    let before = state.run_rng.shuffle.counter();
    let hit = cards::peek_top_card_if(&mut state.player, &mut state.run_rng.shuffle, pred);
    if hit.is_none() && state.run_rng.shuffle.counter() != before {
        *sampled_pin = state.player.draw.first().copied();
    }
    hit
}

fn auto_play_peeked_i_am_invincible(state: &mut CombatState, uid: crate::CardUid) {
    let top = cards::pop_top_card(&mut state.player, &mut state.run_rng.shuffle);
    debug_assert_eq!(top, uid, "the peeked copy is the popped top");
    state.player.play.push(top);
    resolve_auto_played_card(state, top, false);
    if !state.is_over {
        check_for_empty_hand(state);
    }
}

pub fn auto_play_specific_card(
    state: &mut CombatState,
    uid: crate::CardUid,
    force_exhaust: bool,
) -> bool {
    auto_play_from_pile(state, uid, PileKind::Draw, None, force_exhaust)
}

pub fn auto_play_specific_card_from_discard(
    state: &mut CombatState,
    uid: crate::CardUid,
    force_exhaust: bool,
) -> bool {
    auto_play_specific_card_from_discard_at_target(state, uid, None, force_exhaust)
}

pub fn auto_play_specific_card_from_discard_at_target(
    state: &mut CombatState,
    uid: crate::CardUid,
    target: Option<CreatureUid>,
    force_exhaust: bool,
) -> bool {
    let from = [
        crate::cards::PileKind::Discard,
        crate::cards::PileKind::Draw,
        crate::cards::PileKind::Hand,
        crate::cards::PileKind::Exhaust,
    ]
    .into_iter()
    .find(|&p| crate::cards::pile_iter(&state.player, p).any(|u| u == uid));
    let Some(from) = from else {
        return false;
    };
    auto_play_from_pile(state, uid, from, target, force_exhaust)
}

pub fn auto_play_specific_card_from_exhaust_at_target(
    state: &mut CombatState,
    uid: crate::CardUid,
    target: Option<CreatureUid>,
    force_exhaust: bool,
) -> bool {
    auto_play_from_pile(state, uid, PileKind::Exhaust, target, force_exhaust)
}

// Direct auto-plays (Uproar, Bombardment, etc.) capture the energy value
// in the source pile. Havoc and batch plays move cards to Play first.
fn auto_play_from_pile(
    state: &mut CombatState,
    uid: crate::CardUid,
    from: PileKind,
    target: Option<CreatureUid>,
    force_exhaust: bool,
) -> bool {
    let cost = hooks::effective_card_cost(state, uid);
    if cards::move_card(&mut state.player, uid, from, PileKind::Play).is_err() {
        return false;
    }
    resolve_auto_played_card_with(state, uid, target, force_exhaust, false, Some(cost));
    true
}

pub fn auto_play_n_from_draw_top(state: &mut CombatState, count: i32, force_exhaust: bool) {
    auto_play_draw_batch(
        state,
        crate::PendingAutoplay {
            remaining: count,
            force_exhaust,
            ..Default::default()
        },
    );
}

pub(crate) fn auto_play_draw_batch(
    state: &mut CombatState,
    mut ap: crate::PendingAutoplay,
) -> bool {
    if let Some(shuffle) = collect_auto_play_cards(state, &mut ap) {
        // Already collected cards stay in Play until the entire batch is ready.
        shuffle.autoplay = Some(ap);
        return false;
    }
    let played = !ap.collected.is_empty();
    play_collected_cards(state, ap);
    played
}

// A Bound card uses the turn's allowance as soon as its play starts,
// including when another effect plays it automatically.
fn record_bound_play(state: &mut CombatState, card_idx: usize) {
    if state.cards[card_idx]
        .affliction
        .is_some_and(|a| a.kind == crate::card_afflictions::CardAfflictionKind::Bound)
    {
        state.combat_log.chains_bound_card_played_this_turn = true;
    }
}

pub fn player_should_play_blocked(state: &CombatState, card: &crate::cards::Card) -> bool {
    if hooks::relic_should_play_blocked(state) {
        return true;
    }
    if matches!(
        card.affliction,
        Some(crate::card_afflictions::CardAffliction {
            kind: crate::card_afflictions::CardAfflictionKind::Bound,
            ..
        })
    ) && state.combat_log.chains_bound_card_played_this_turn
    {
        let player_has_chains = state.player.powers.iter().any(|puid| {
            state
                .powers
                .get_by_id(puid.0)
                .is_some_and(|p| p.kind == crate::powers::PowerKind::ChainsOfBinding)
        });
        if player_has_chains {
            return true;
        }
    }
    if matches!(
        card.affliction,
        Some(crate::card_afflictions::CardAffliction {
            kind: crate::card_afflictions::CardAfflictionKind::Smog,
            ..
        })
    ) && state.player_power_amount(crate::powers::PowerKind::Smoggy) > 0
    {
        return true;
    }
    // Both Sloth (`BeforeCardPlayed` counter) and Ringing
    // (`CardPlaysStarted` scan) count STARTED plays — an in-flight parent
    // play (Cascade/Havoc gathering its auto-plays) counts.
    if let Some(sloth_amount) = state.player.powers.iter().find_map(|puid| {
        state
            .powers
            .get_by_id(puid.0)
            .filter(|p| p.kind == crate::powers::PowerKind::Sloth)
            .map(|p| p.amount)
    }) {
        if state.player.card_plays_started_this_turn >= sloth_amount.max(0) as u32 {
            return true;
        }
    }
    if state.player.card_plays_started_this_turn >= 1 {
        let player_has_ringing = state.player.powers.iter().any(|puid| {
            state
                .powers
                .get_by_id(puid.0)
                .is_some_and(|p| p.kind == crate::powers::PowerKind::Ringing)
        });
        if player_has_ringing {
            return true;
        }
    }
    false
}

fn vakuu_selection(pc: &crate::PendingChoice) -> smallvec::SmallVec<[u8; 4]> {
    if pc.options.is_empty() || pc.max_select == 0 {
        return smallvec::SmallVec::new();
    }
    if pc.max_select == 1 {
        return smallvec::smallvec![0u8];
    }
    let target = usize::from(pc.max_select).min(pc.options.len());
    if pc.picked.len() >= target {
        return smallvec::SmallVec::new();
    }
    #[allow(clippy::cast_possible_truncation)]
    let next = (0..pc.options.len() as u8)
        .find(|i| !pc.picked.contains(i))
        .unwrap_or(0u8);
    smallvec::smallvec![next]
}

fn resolve_inline_auto_play_choices(state: &mut CombatState) {
    // Bound matches the harness's `_drain_rust_choices(max_iters=16)`. A
    // Vakuu drain takes up to `max_select` sequential picks per choice (plus
    // its FINALIZE), so it gets more headroom; it is still only a guard
    // against a pathological self-reopening choice.
    let bound = if state.vakuu_selector { 64 } else { 16 };
    for _ in 0..bound {
        if state.pending_choice.is_none() {
            return;
        }
        let selection = {
            let pc = state
                .pending_choice
                .as_ref()
                .expect("checked is_some above");
            if state.vakuu_selector {
                vakuu_selection(pc)
            } else if pc.max_select > 1 {
                let target = usize::from(pc.min_select).max(1);
                if pc.picked.len() >= target {
                    // Target satisfied: FINALIZE (runs the kind-resolver over
                    // the accumulated set, clearing the choice).
                    smallvec::SmallVec::<[u8; 4]>::new()
                } else {
                    // Append the lowest-index option not yet picked.
                    #[allow(clippy::cast_possible_truncation)]
                    let next = (0..pc.options.len() as u8)
                        .find(|i| !pc.picked.contains(i))
                        .unwrap_or(0u8);
                    smallvec::smallvec![next]
                }
            } else {
                // Single-pick / empty-options: replay the harness's first
                // non-empty (else first-leading-index) selection.
                let acts = crate::legal_actions(state);
                let mut first_idx: u8 = 0;
                let mut saw_choice = false;
                let mut chosen: Option<smallvec::SmallVec<[u8; 4]>> = None;
                for a in acts {
                    if let crate::Action::ResolveChoice { selection } = a {
                        if !saw_choice {
                            first_idx = selection.first().copied().unwrap_or(0u8);
                            saw_choice = true;
                        }
                        if !selection.is_empty() {
                            chosen = Some(selection);
                            break;
                        }
                    }
                }
                if !saw_choice {
                    // `pending_choice` is set but `legal_actions` emitted no
                    // `ResolveChoice` (only possible if the state is terminal /
                    // out-of-phase). Bail rather than spin.
                    return;
                }
                chosen.unwrap_or_else(|| smallvec::smallvec![first_idx])
            }
        };
        // Resolve via the shared choice body with `flush_played = false`: the
        // collected sibling auto-play cards still sit on the Play pile and must
        // not be swept to discard by this mid-loop resolution (each is routed
        // by its own `resolve_auto_played_card` cleanup).
        let _ = crate::resolve_choice_action(state, &selection, /*flush_played=*/ false);
    }
}

fn auto_play_tally_finished(
    state: &mut CombatState,
    card_type: crate::cards::CardType,
    card_idx: usize,
    cards_before_relics: usize,
) {
    let idx = card_type.index();
    state.player.cards_played_this_turn[idx] =
        state.player.cards_played_this_turn[idx].saturating_add(1);
    if state
        .cards
        .get(card_idx)
        .is_some_and(|c| card_is_ethereal_at_play(state, c))
    {
        record_ethereal_play(state, cards_before_relics);
    }
    if card_type == crate::cards::CardType::Skill {
        state.discount_pinpoint_on_skill_played();
    }
}

pub(crate) fn resolve_auto_played_card(
    state: &mut CombatState,
    top_uid: crate::CardUid,
    force_exhaust: bool,
) {
    resolve_auto_played_card_with(state, top_uid, None, force_exhaust, false, None);
}

pub(crate) fn resolve_auto_played_card_with(
    state: &mut CombatState,
    top_uid: crate::CardUid,
    target_override: Option<CreatureUid>,
    force_exhaust: bool,
    skip_x_capture: bool,
    source_cost: Option<i32>,
) {
    crate::hooks::grant_latched_skittish(state);
    crate::cards::emit_pile_trace(
        &state.player,
        &state.cards,
        "ap",
        state.run_rng.shuffle.counter(),
        Some(top_uid),
    );
    // This card's play is STARTING now — clear the batch-pending marker so the
    // Nostalgia result-pile redirect (in `finish_auto_played_card`) stops
    // treating it as a not-yet-played pre-loaded sibling. A non-batch auto-play
    // never carries the flag, so this is a no-op for them. Bead `sts2-rs-1sew4`.
    {
        let idx = top_uid.0.get() as usize - 1;
        if let Some(c) = state.cards.get_mut(idx) {
            c.set_combat_var(crate::cards::VarKey::PendingBatchAutoPlay, 0);
        }
    }
    let auto_echo_extra = i32::from(
        i64::from(echo_form_first_in_series_this_turn(state))
            < i64::from(state.player_power_amount(crate::PowerKind::EchoForm).max(0)),
    );
    let rebound_at_auto_play_start = state.player_power_amount(crate::PowerKind::Rebound).max(0);
    let nostalgia_prior_attacks_skills = {
        let tallied = state.player.cards_played_this_turn[cards::CardType::Attack.index()]
            .saturating_add(state.player.cards_played_this_turn[cards::CardType::Skill.index()]);
        let enclosing = state
            .player
            .play
            .iter()
            .filter(|&&u| u != top_uid)
            .filter(|&&u| {
                state.cards.get(u.0.get() as usize - 1).is_some_and(|c| {
                    matches!(c.card_type, cards::CardType::Attack | cards::CardType::Skill)
                        && c.combat_var(crate::cards::VarKey::PendingBatchAutoPlay) == 0
                })
            })
            .count();
        tallied.saturating_add(enclosing as u32)
    };
    // The on-play handlers read the card being played via `play.last()`
    // (`card_effects::current_card_{block,damage,upgraded,energy_spent}` and
    // the per-card equivalents). `auto_play_n_from_draw_top` pre-collects ALL
    // cards into Play (Phase 1) before resolving them (Phase 2), so for every
    // collected card EXCEPT the last, `play.last()` points at a SIBLING — the
    // handler then reads the wrong card's base_block / base_damage / upgrade
    // and silently drops its effect (e.g. an auto-played Defend gaining 0
    // block because it read a sibling Strike's base_block=0; the Cascade
    // `player.block` coverage-sweep divergence). Restore the "card being
    // played is play.last()" invariant by rotating `top_uid` to the end of
    // Play before dispatch. Single auto-plays (Havoc) already have it last, so
    // this is a no-op there. Bead `sts2-rs-gpsvo`.
    if let Some(pos) = state.player.play.iter().position(|&u| u == top_uid) {
        if pos != state.player.play.len() - 1 {
            let u = state.player.play.remove(pos);
            state.player.play.push(u);
        }
    }
    // Read card metadata.
    let top_idx = top_uid.0.get() as usize - 1;
    let top_card = &state.cards[top_idx];
    let top_card_id = top_card.card_id;
    let top_target_type = cards::effective_target_type(state, top_card);
    let top_card_type = top_card.card_type;
    let top_card_tags = top_card.tags;
    state.player.powered_hits_at_card_play_start = state.player.powered_hits_this_turn;
    state.combat_log.osty_attacks_at_card_play_start = state.combat_log.osty_attacks_this_turn;
    state.player.attack_command_suppressed_this_play = false;

    // Normality's three-cards-per-turn limit also stops auto-played cards
    // (Cascade, Havoc, ...): once three cards have been played this turn with
    // Normality in hand, the card goes to its result pile without resolving.
    // The per-turn tally only counts finished plays, so add the plays still
    // resolving underneath this one (the Cascade/Havoc that triggered it).
    let plays_in_progress = state
        .player
        .play
        .iter()
        .filter(|&&u| u != top_uid)
        .filter(|&&u| {
            state.cards.get(u.0.get() as usize - 1).is_some_and(|c| {
                c.combat_var(crate::cards::VarKey::PendingBatchAutoPlay) == 0
            })
        })
        .count();
    let normality_blocks = state.count_player_cards_played_this_turn(None) as usize
        + plays_in_progress
        >= 3
        && state.player.hand.iter().any(|u| {
            state
                .cards
                .get(u.0.get() as usize - 1)
                .is_some_and(|c| c.card_id == cards::CardId::Normality)
        });
    let missing_enemy = matches!(top_target_type, TargetType::Enemy)
        && target_override.is_none()
        && !state.enemy_uids.iter().any(|uid| {
            crate::creature_by_id(&state.creatures, uid.0).is_some_and(|c| c.current_hp > 0)
        });
    let force_exhaust = force_exhaust || top_card.combat_var(VarKey::ForceExhaustThisTurn) != 0;
    if combat_is_ending(state)
        || normality_blocks
        || crate::card_effects::card_unplayable_inst(top_card)
        || missing_enemy
        || (crate::card_effects::card_is_any_ally(top_card_id) && !state.has_any_ally_card_target())
        || player_should_play_blocked(state, top_card)
    {
        if state.player.play.contains(&top_uid) {
            // A blocked play goes to its result pile without consuming Havoc's
            // forced exhaust. Howl from Beyond can try again at turn end.
            if force_exhaust {
                state.cards[top_idx].set_combat_var(VarKey::ForceExhaustThisTurn, 1);
            }
            let self_exhausts = crate::card_effects::card_exhausts_inst(&state.cards[top_idx]);
            let dest = if force_exhaust || self_exhausts {
                PileKind::Exhaust
            } else {
                PileKind::Discard
            };
            let _ = cards::move_card(&mut state.player, top_uid, PileKind::Play, dest);
            if matches!(dest, PileKind::Exhaust) {
                fire_after_card_exhausted(
                    state,
                    top_card_id,
                    top_uid,
                    None,
                    top_card_tags,
                    top_card_type,
                );
            }
        }
        return;
    }

    if force_exhaust {
        state.cards[top_idx].combat_vars.zero(VarKey::ForceExhaustThisTurn);
    }
    record_bound_play(state, top_idx);

    // An unplayable card discarded by Mayhem does not consume Echo Form.
    state.player.cards_first_in_series_this_turn = state
        .player
        .cards_first_in_series_this_turn
        .saturating_add(1);
    bump_echo_form_series_tally(state);
    count_card_play_start(state);

    if state.cards[top_idx].is_x_cost() {
        // `skipXCapture`: the caller's `SpendResources` already captured X.
        if !skip_x_capture {
            state.cards[top_idx].energy_spent = i32::from(state.player.energy.max(0));
        }
    } else {
        state.cards[top_idx].energy_spent =
            source_cost.unwrap_or_else(|| hooks::effective_card_cost(state, top_uid));
    }

    {
        let inst = &state.cards[top_idx];
        let energy = crate::cards::observational_energy_spent(inst);
        let (id, up) = (inst.card_id, inst.upgraded);
        record_play_into(&mut state.combat_log, id, up, energy, true, None);
        crate::event_log::record(
            state,
            crate::event_log::EventLogEntry::CardPlayStarted {
                card: id,
                upgraded: up,
                energy_spent: energy,
                auto_played: true,
                target: None,
            },
        );
    }

    let target_uid: Option<CreatureUid> = match top_target_type {
        TargetType::Enemy => target_override.or_else(|| state.get_random_enemy()),
        TargetType::Self_ | TargetType::None | TargetType::AllEnemies | TargetType::Random => None,
    };
    if let Some(t) = target_uid {
        hooks::update_surrounded_facing(state, t);
    }


    let _ = consume_free_card_power(state, top_card_type);

    let corruption_active_pre_dispatch =
        state.player_power_amount(crate::PowerKind::Corruption) > 0;

    let auto_weighted_drain: i8 = if let Some(crate::card_afflictions::CardAffliction {
        kind: crate::card_afflictions::CardAfflictionKind::Weighted,
        stacks,
        ..
    }) = state.cards[top_idx].affliction
    {
        i8::try_from(stacks.clamp(0, i32::from(i8::MAX))).expect("clamp keeps value in i8 range")
    } else {
        0
    };

    // Danse Macabre reads the current cost in Play. Helmet and Feral
    // use the energy value captured before consuming free-play charges.
    let auto_resolved_cost = if state.cards[top_idx].is_x_cost() {
        state.cards[top_idx].energy_spent
    } else {
        crate::hooks::effective_card_cost(state, top_uid)
    };
    let auto_card_is_ethereal = card_is_ethereal_at_play(state, &state.cards[top_idx]);

    let saved_play_snapshots: smallvec::SmallVec<
        [(std::num::NonZeroU32, crate::PowerKind, i32, bool); 8],
    > = state
        .powers
        .iter_mut()
        .filter(|p| {
            matches!(
                p.kind,
                crate::PowerKind::Afterimage
                    | crate::PowerKind::Rupture
                    | crate::PowerKind::SerpentForm
                    | crate::PowerKind::Oblivion
                    | crate::PowerKind::Strangle
                    | crate::PowerKind::Storm
                    | crate::PowerKind::Subroutine
                    | crate::PowerKind::Monologue
            )
        })
        .map(|p| {
            // Each play flushes only its own Rupture Strength. Keep the
            // enclosing card's pending gain until its nested plays finish.
            let counter = if p.kind == crate::PowerKind::Rupture {
                std::mem::take(&mut p.counter)
            } else {
                p.counter
            };
            (p.id, p.kind, counter, p.skip_next_tick)
        })
        .collect();

    // Relics see the same energy value before and after the play. For an
    // X-cost card Whispering Earring has already paid, so the card effect
    // keeps the captured X while relics see the remaining energy.
    let auto_energy_value = if state.cards[top_idx].is_x_cost() {
        i32::from(state.player.energy)
    } else {
        state.cards[top_idx].energy_spent.max(0)
    };
    if relic_channel_live(state, PlannedChannel::BeforeCardPlayed) {
        let before_played_ctx = crate::relic_effects::CardEventCtx {
            card_id: state.cards[top_idx].card_id,
            card_uid: Some(top_uid),
            target: target_uid,
            card_tags: state.cards[top_idx].tags,
            energy_spent: auto_energy_value,
        };
        let _ = crate::relic_effects::dispatch_before_card_played(state, &before_played_ctx);
    }

    crate::hooks::dispatch_before_card_played_powers(
        state,
        auto_resolved_cost,
        auto_card_is_ethereal,
    );
    crate::hooks::juggling_before_card_played_v0111(state, top_uid, top_card_type);
    // Stomp's shave lands before the card body, as for a hand play: it is
    // already visible while the auto-played attack waits on a selection.
    if top_card_type == cards::CardType::Attack {
        state.discount_stomp_on_attack_played();
    }

    let skip_dispatch = matches!(top_target_type, TargetType::Enemy) && target_uid.is_none();

    let auto_extra_plays: i32 = if skip_dispatch {
        0
    } else {
        let base_replay = state.cards[top_idx].base_replay_count.max(0)
            + crate::enchantment_hooks::enchant_play_count_bonus(&state.cards[top_idx]);
        let count_ctx = hooks::CardPlayCountCtx {
            owner: hooks::CreatureRef::Player,
            card_id: Some(top_card_id),
            card_uid: Some(top_uid),
            card_type: Some(top_card_type),
            card_tags: top_card_tags,
            target: target_uid,
        };
        let power_extra = hooks::dispatch_modify_card_play_count(state, &count_ctx);
        let live = relic_guarded_channel_live(state, GuardedChannel::RelicModifyCardPlayCount);
        let relic_extra = dispatch_if_live(state, live, 0, |state| {
            crate::relic_effects::dispatch_relic_modify_card_play_count(state, &count_ctx)
        });
        let after_count_ctx = hooks::CardCtx {
            card_id: Some(top_card_id),
            card_uid: Some(top_uid),
            card_tags: top_card_tags,
            card_type: Some(top_card_type),
        };
        hooks::dispatch_after_modifying_card_play_count(state, &after_count_ctx);
        if auto_echo_extra > 0 {
            crate::event_log::flash_player_power(state, crate::PowerKind::EchoForm);
        }
        (base_replay + power_extra + relic_extra + auto_echo_extra).max(0)
    };

    if top_card_id == cards::CardId::Stardust && !skip_x_capture {
        let captured = i32::from(state.player.stars).max(0);
        state.cards[top_idx].set_combat_var(crate::cards::VarKey::AutoPlayStarX, captured + 1);
    }
    // As for a hand play, spend Rebound before the effect can play another card.
    // Keep the redirect through choices and replays so disposal never spends it again.
    let card = state.cards[top_idx];
    let feral_returns_to_hand = reserve_feral_return(state, &card, card.energy_spent, true);
    let draw_top_redirect = if force_exhaust {
        None
    } else {
        commit_draw_top_redirect(
            state,
            &card,
            feral_returns_to_hand,
            corruption_active_pre_dispatch,
            nostalgia_prior_attacks_skills,
            rebound_at_auto_play_start,
        )
    };
    if !skip_dispatch {
        let _ = crate::card_effects::dispatch_for_auto_played_card(
            state,
            top_uid,
            top_card_id,
            target_uid,
        );
    }
    if auto_weighted_drain != 0 {
        state.player.energy = state
            .player
            .energy
            .saturating_sub(i32::from(auto_weighted_drain))
            .max(0);
    }

    let fin = AutoPlayFinish {
        top_uid,
        target_uid,
        force_exhaust,
        skip_dispatch,
        enchantment_resolved: false,
        corruption_active_pre_dispatch,
        auto_resolved_cost,
        auto_energy_value,
        auto_card_is_ethereal,
        extra_plays: auto_extra_plays,
        saved_play_snapshots,
        draw_top_redirect,
        feral_returns_to_hand,
    };
    finish_auto_played_card(state, fin);
}

fn suspend_auto_play(state: &mut CombatState, fin: AutoPlayFinish) {
    let force_exhaust = fin.force_exhaust;
    // Nested auto-play (seed 2752 DISTILLED_CHAOS → HAVOC → BURNING_PACT):
    // an INNER auto-play this card dispatched into already surfaced and
    // parked its own finish on `pending_autoplay_resume`. We are the OUTER
    // card unwinding up to the SAME gate while that inner select is still
    // pending. Do NOT clobber the inner finish (that dropped the inner card
    // entirely — it never left the Play pile); PUSH our tail onto the parent
    // chain (inner→outer order) so the resume consumer finishes the inner
    // card first, then us. Bead `sts2-rs` (#181), follow-up to
    // `sts2-rs-cata-suspend`.
    if let Some(resume) = state.pending_autoplay_resume.as_mut() {
        let continuation = resume.continuation.take();
        resume.parent_chain.push(AutoPlayParentFrame {
            finish: fin,
            remaining: smallvec::SmallVec::new(),
            force_exhaust,
            continuation,
        });
        return;
    }
    state.pending_autoplay_resume = Some(crate::PendingAutoplayResume {
        resume_draw_first: state.pending_draw_resume.is_some(),
        finish: fin,
        remaining: smallvec::SmallVec::new(),
        force_exhaust,
        // The auto-play loop that drove this card (Catastrophe / BeatDown)
        // fills `continuation` AFTER its `auto_play_specific_card*` call
        // observes this suspend; the pre-collected draw-top variants
        // (Cascade / Havoc / Mayhem) leave it `None`.
        continuation: None,
        parent_chain: smallvec::SmallVec::new(),
    });
}

/// Captured locals needed to run the post-dispatch *tail* of a single
/// auto-played card ([`finish_auto_played_card`]). Parity bug
/// `combat_select_ironclad`: when the auto-played card's `OnPlay` opens a
/// SURFACING card-select we suspend rather than drain — the
/// `AfterCardPlayed`/replay/disposal tail must run AFTER the surfaced pick is
/// answered, so these locals are stashed on [`crate::PendingAutoplayResume`]
/// and the resolver re-enters the tail. Driving the surfaced choice first-legal
/// (as the parity harness does) reproduces the prior inline-drain behavior
/// byte-for-byte; only the agent-visible decision is new. Mirrors
/// [`CardPlayFinish`] for top-level plays.
pub struct AutoPlayFinish {
    pub(crate) top_uid: crate::CardUid,
    pub(crate) target_uid: Option<CreatureUid>,
    pub(crate) force_exhaust: bool,
    pub(crate) skip_dispatch: bool,
    /// A choice during the enchantment resumes after it, unlike a card-body choice.
    enchantment_resolved: bool,
    pub(crate) corruption_active_pre_dispatch: bool,
    pub(crate) auto_resolved_cost: i32,
    auto_energy_value: i32,
    pub(crate) auto_card_is_ethereal: bool,
    pub(crate) extra_plays: i32,
    pub(crate) saved_play_snapshots:
        smallvec::SmallVec<[(std::num::NonZeroU32, crate::PowerKind, i32, bool); 8]>,
    /// A Rebound redirect has already spent its stack before dispatch.
    draw_top_redirect: Option<DrawTopRedirect>,
    feral_returns_to_hand: bool,
}

impl std::fmt::Debug for AutoPlayFinish {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AutoPlayFinish")
            .field("top_uid", &self.top_uid)
            .field("force_exhaust", &self.force_exhaust)
            .field("skip_dispatch", &self.skip_dispatch)
            .finish_non_exhaustive()
    }
}

impl Clone for AutoPlayFinish {
    fn clone(&self) -> Self {
        Self {
            top_uid: self.top_uid,
            target_uid: self.target_uid,
            force_exhaust: self.force_exhaust,
            skip_dispatch: self.skip_dispatch,
            enchantment_resolved: self.enchantment_resolved,
            corruption_active_pre_dispatch: self.corruption_active_pre_dispatch,
            auto_resolved_cost: self.auto_resolved_cost,
            auto_energy_value: self.auto_energy_value,
            auto_card_is_ethereal: self.auto_card_is_ethereal,
            extra_plays: self.extra_plays,
            saved_play_snapshots: self.saved_play_snapshots.clone(),
            draw_top_redirect: self.draw_top_redirect,
            feral_returns_to_hand: self.feral_returns_to_hand,
        }
    }
}

impl PartialEq for AutoPlayFinish {
    fn eq(&self, other: &Self) -> bool {
        self.top_uid == other.top_uid
            && self.target_uid == other.target_uid
            && self.force_exhaust == other.force_exhaust
            && self.skip_dispatch == other.skip_dispatch
            && self.enchantment_resolved == other.enchantment_resolved
            && self.corruption_active_pre_dispatch == other.corruption_active_pre_dispatch
            && self.auto_resolved_cost == other.auto_resolved_cost
            && self.auto_energy_value == other.auto_energy_value
            && self.auto_card_is_ethereal == other.auto_card_is_ethereal
            && self.extra_plays == other.extra_plays
            && self.saved_play_snapshots == other.saved_play_snapshots
            && self.draw_top_redirect == other.draw_top_redirect
            && self.feral_returns_to_hand == other.feral_returns_to_hand
    }
}

impl Eq for AutoPlayFinish {}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AutoPlayParentFrame {
    /// The outer auto-played card's post-dispatch tail.
    pub(crate) finish: AutoPlayFinish,
    /// The not-yet-played collected siblings of THIS outer card (the remainder
    /// of the [`auto_play_n_from_draw_top`] batch that was driving it), played
    /// in order once this frame's `finish` runs. Empty for the single-card
    /// auto-play drivers (Havoc / specific-card).
    pub remaining: smallvec::SmallVec<[crate::CardUid; 8]>,
    /// `force_exhaust` threaded through this frame's `remaining`.
    pub force_exhaust: bool,
    pub continuation: Option<crate::AutoPlayLoopCont>,
}

fn auto_play_choice_should_surface(state: &CombatState) -> bool {
    // A pushed `VakuuCardSelector` (Whispering Earring) answers every
    // selection itself, so nothing surfaces while it is active.
    if state.autoplay_inline_resolve || state.vakuu_selector || state.is_over {
        return false;
    }
    let Some(pc) = state.pending_choice.as_ref() else {
        return false;
    };
    if pc.options.is_empty() {
        return false;
    }
    if pc.options.len() == 1 && pc.min_select >= 1 {
        return false;
    }
    true
}

/// The card effect and its enchantment can each pause the same play.
/// In particular, Swift must finish drawing through a Stratagem choice
/// before after-play hooks, disposal or the next autoplay.
fn auto_play_effects_pending(state: &mut CombatState, fin: &mut AutoPlayFinish) -> bool {
    if auto_play_choice_should_surface(state) {
        return true;
    }
    resolve_inline_auto_play_choices(state);
    if !fin.skip_dispatch && !fin.enchantment_resolved {
        fin.enchantment_resolved = true;
        crate::enchantment_hooks::dispatch_on_card_played(state, fin.top_uid);
        if auto_play_choice_should_surface(state) {
            return true;
        }
        resolve_inline_auto_play_choices(state);
    }
    false
}

/// Post-dispatch tail of a single auto-played card: the combat-wide play
/// counter, `AfterCardPlayed` buses, per-turn tallies, the OneTwoPunch /
/// HiddenGem replay loop, and the Play→Discard/Exhaust disposal. Extracted
/// from [`resolve_auto_played_card`] (parity bug `combat_select_ironclad`) so
/// the same tail runs either inline (no surfacing choice) or deferred
/// (re-entered from [`crate::resolve_choice_action`] after a surfaced `OnPlay`
/// select is answered). Statement order is unchanged from the former inline
/// body, so driving a surfaced choice first-legal reproduces the prior
/// behavior byte-for-byte.
pub(crate) fn finish_auto_played_card(state: &mut CombatState, mut fin: AutoPlayFinish) {
    if auto_play_effects_pending(state, &mut fin) {
        suspend_auto_play(state, fin);
        return;
    }
    let AutoPlayFinish {
        top_uid,
        target_uid,
        force_exhaust,
        skip_dispatch,
        corruption_active_pre_dispatch,
        auto_resolved_cost,
        auto_energy_value,
        auto_card_is_ethereal,
        extra_plays,
        draw_top_redirect,
        feral_returns_to_hand,
        ..
    } = fin;
    let top_idx = top_uid.0.get() as usize - 1;
    let top_card = &state.cards[top_idx];
    let top_card_id = top_card.card_id;
    let top_card_type = top_card.card_type;
    let top_card_tags = top_card.tags;

    state.combat_log.player_card_plays_this_combat = state
        .combat_log
        .player_card_plays_this_combat
        .saturating_add(1);
    state.combat_log.card_plays_finished_this_turn = state
        .combat_log
        .card_plays_finished_this_turn
        .saturating_add(1);
    {
        let up = state.cards[top_idx].upgraded;
        crate::event_log::record(
            state,
            crate::event_log::EventLogEntry::CardPlayFinished {
                card: top_card_id,
                upgraded: up,
            },
        );
    }

    if history_course_replays(state.game_version, top_card_type)
        && state
            .cards
            .get(top_idx)
            .is_some_and(|c| c.combat_var(VarKey::IsDupe) == 0)
    {
        let upgraded = state.cards.get(top_idx).is_some_and(|c| c.upgraded);
        state.combat_log.last_attack_skill_played = Some((top_card_id, upgraded, Some(top_uid)));
    }

    // Fire after_card_played on both buses.
    // Commit the destination before after-play upgrades can remove Exhaust.
    let self_exhausts = crate::card_effects::card_exhausts_inst(&state.cards[top_idx]);
    let played_ctx = crate::relic_effects::CardEventCtx {
        card_id: top_card_id,
        card_uid: Some(top_uid),
        target: target_uid,
        card_tags: top_card_tags,
        energy_spent: auto_energy_value,
    };
    if relic_channel_live(state, PlannedChannel::AfterCardPlayed) {
        // sls2：自动打出的 AfterCardPlayed 带 `IsAutoPlay`（Brilliant Scarf 等不计数），借 resolving_auto_play 标出
        let prev = std::mem::replace(&mut state.combat_log.resolving_auto_play, true);
        let _ = crate::relic_effects::dispatch_after_card_played(state, &played_ctx);
        state.combat_log.resolving_auto_play = prev;
    }
    let hook_played_ctx = CardCtx {
        card_id: Some(top_card_id),
        card_uid: Some(top_uid),
        card_tags: top_card_tags,
        card_type: Some(top_card_type),
    };
    // As on a hand play, Music Box copies the attack before Vigorous is spent.
    let cards_before_relics = hooks::dispatch_after_card_played(state, &hook_played_ctx);
    if !skip_dispatch {
        crate::enchantment_hooks::dispatch_after_card_played(state, top_uid);
    }
    state.clear_free_play_modifiers(top_uid);

    flush_rupture_deferred_strength(state);

    auto_play_tally_finished(state, top_card_type, top_idx, cards_before_relics);
    crate::card_effects::fire_late_effects(state, &hook_played_ctx);

    if !skip_dispatch {
        for replay in 0..extra_plays {
            if state.is_over {
                break;
            }
            if multi_play_stops_v0111(state) {
                break;
            }
            before_card_replay(state, played_ctx, top_card_type, state.cards[top_idx].energy_spent);
            crate::hooks::dispatch_before_card_played_powers(
                state,
                replay_power_cost(state, top_uid, auto_resolved_cost),
                auto_card_is_ethereal,
            );
            crate::hooks::juggling_before_card_played_v0111(state, top_uid, top_card_type);
            // Each replay is a play of its own to a Free* power, as it is
            // for a card played from the hand.
            let _ = consume_free_card_power(state, top_card_type);
            if top_card_type == cards::CardType::Attack {
                state.discount_stomp_on_attack_played();
            }
            count_card_play_start(state);
            let _ = crate::card_effects::dispatch_for_auto_played_card(
                state,
                top_uid,
                top_card_id,
                target_uid,
            );
            // An Echo Form replay can ask for a different card. Suspend
            // before the replay's after-play hooks and retain the rest of
            // the batch until the player answers this choice as well.
            fin.enchantment_resolved = false;
            if auto_play_effects_pending(state, &mut fin) {
                fin.extra_plays = extra_plays - replay - 1;
                suspend_auto_play(state, fin);
                return;
            }
            state.combat_log.player_card_plays_this_combat = state
                .combat_log
                .player_card_plays_this_combat
                .saturating_add(1);
            state.combat_log.card_plays_finished_this_turn = state
                .combat_log
                .card_plays_finished_this_turn
                .saturating_add(1);
            if relic_channel_live(state, PlannedChannel::AfterCardPlayed) {
                // sls2：同上，自动打出
                let prev = std::mem::replace(&mut state.combat_log.resolving_auto_play, true);
                let _ = crate::relic_effects::dispatch_after_card_played(state, &played_ctx);
                state.combat_log.resolving_auto_play = prev;
            }
            let cards_before_relics = hooks::dispatch_after_card_played(state, &hook_played_ctx);
            crate::enchantment_hooks::dispatch_after_card_played(state, top_uid);
            flush_rupture_deferred_strength(state);
            auto_play_tally_finished(state, top_card_type, top_idx, cards_before_relics);
            crate::card_effects::fire_late_effects(state, &hook_played_ctx);
        }
    }

    state.restore_temporary_cost_cap(top_uid);

    if top_card_id == cards::CardId::Stardust {
        state.cards[top_idx].set_combat_var(VarKey::AutoPlayStarX, 0);
    }

    // (Per-turn play tally + Stomp/Pinpoint shave + ethereal count moved to
    // `auto_play_tally_finished`, called for the initial play BEFORE the replay
    // loop and once per replay INSIDE it — see bead
    // `sts2-rs-distilled-chaos-replay-scale` above. Formerly a single
    // post-loop bump here, which under-counted a replayed scaling Attack.)

    if state.player.play.contains(&top_uid) {
        let corruption_exhausts_skill =
            top_card_type == cards::CardType::Skill && corruption_active_pre_dispatch;
        if feral_returns_to_hand {
            crate::event_log::flash_player_power(state, crate::PowerKind::Feral);
            if let Some(pos) = state.player.play.iter().position(|&u| u == top_uid) {
                state.player.play.remove(pos);
                if state.player.hand.len() < crate::cards::HAND_LIMIT {
                    state.player.hand.insert(0, top_uid);
                } else {
                    state.player.discard.insert(0, top_uid);
                }
            }
        } else if top_card_type == cards::CardType::Power {
            // Powers leave combat on play (no pile) — see the Power arm in
            // `play_card` (bead `sts2-rs-3k85q`).
            if let Some(pos) = state.player.play.iter().position(|&u| u == top_uid) {
                state.player.play.remove(pos);
            }
        } else if force_exhaust || self_exhausts || corruption_exhausts_skill {
            let _ = cards::move_card(
                &mut state.player,
                top_uid,
                PileKind::Play,
                PileKind::Exhaust,
            );
            fire_after_card_exhausted(
                state,
                top_card_id,
                top_uid,
                None,
                top_card_tags,
                top_card_type,
            );
        } else if top_card_id == cards::CardId::ParticleWall {
            state.move_card_to_hand(top_uid);
        } else if top_card_id == cards::CardId::ShiningStrike && !combat_is_ending(state) {
            // A lethal strike stays out of the draw pile when Catastrophe
            // shuffles for its remaining picks.
            if let Some(pos) = state.player.play.iter().position(|&u| u == top_uid) {
                state.player.play.remove(pos);
                state.player.draw.insert(0, top_uid);
                // Definite-position insert, same class as the hand-play
                // ShiningStrike branch — pin top-of-draw. Bead `sts2-rs-09x5n`.
                cards::pin_top(&mut state.player, top_uid);
            }
        } else {
            if let Some(which) = draw_top_redirect {
                if which == DrawTopRedirect::Nostalgia {
                    fire_draw_top_redirect(state, which);
                }
                if let Some(pos) = state.player.play.iter().position(|&u| u == top_uid) {
                    state.player.play.remove(pos);
                    state.player.draw.insert(0, top_uid);
                    // Definite-position insert — pin it. Bead `sts2-rs-09x5n`.
                    cards::pin_top(&mut state.player, top_uid);
                }
            } else {
                let _ = cards::move_card(
                    &mut state.player,
                    top_uid,
                    PileKind::Play,
                    PileKind::Discard,
                );
            }
        }
    }

    for (id, kind, counter, skip) in fin.saved_play_snapshots {
        if let Some(p) = state.powers.get_mut_by_id(id) {
            match kind {
                crate::PowerKind::Monologue => p.skip_next_tick = skip,
                _ => p.counter = counter,
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

// --- per-turn card-vars cleanup helper (bead `sts2-rs-c68o`) -------------

/// End-of-turn cleanup of per-turn `combat_vars` flags on every card in
/// every pile. Bead `sts2-rs-c68o` wires the first concrete clear:
/// `VarKey::FreeThisTurn` (set by `InfernalBlade`'s random Attack
/// spawn). Mirrors Python's loop over `state.all_piles` calling
/// `card.end_of_turn_cleanup()` at
/// `sts2-rl-agent@01c094d:sts2_env/cards/base.py:160-170`. Walks the
/// full card arena (not just the player's piles) because the cleanup
/// is per-card-instance and the arena already gates by live combat;
/// staying arena-scoped avoids 5 pile-iterator allocations per turn-end.
fn clear_per_turn_card_vars(state: &mut CombatState) {
    // Expire Flatten's discount together with its cost-roll baseline.
    // A retained copy can be visible during the enemy turn.
    state.combat_log.osty_attacks_this_turn = 0;
    for card in &mut state.cards {
        // Single-scan form of `if combat_var(k) != 0 { set_combat_var(k, 0) }`
        // (perf 2026-07-04): both `combat_var` and `set_combat_var` operate on
        // the FIRST slot matching the key, so zeroing that slot directly is
        // state-identical (writing 0 over an already-0 slot included) while
        // walking the slots once instead of twice. A card whose
        // "may be nonzero" bit is clear holds 0 in every FreeThisTurn slot,
        // so the write would be a no-op and the card is skipped (J02).
        if card.card_id == cards::CardId::Flatten {
            card.combat_vars.zero(VarKey::OstyAttacksAtCostRoll);
        }
        if card.card_id == cards::CardId::Regret {
            card.combat_vars.zero(VarKey::RegretHandSize);
        }
        if card.combat_vars.maybe_nonzero(VarKey::ForceExhaustThisTurn) {
            card.combat_vars.zero(VarKey::ForceExhaustThisTurn);
        }
        if card.combat_vars.maybe_nonzero(VarKey::FreeThisTurn) {
            card.combat_vars.zero(VarKey::FreeThisTurn);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        CombatPhase, CombatState, Creature, CreatureUid, Intent, IntentHistory, MonsterKind, Side,
        StepResult,
    };

    use smallvec::SmallVec;
    use std::num::NonZeroU32;

    #[test]
    fn record_helper_respects_flag() {
        let mut te = crate::TurnEvents::default();
        record_play_into(
            &mut te,
            crate::cards::CardId::StrikeIronclad,
            false,
            1,
            false,
            None,
        );
        assert!(te.card_play_log.is_empty(), "flag off => no append");
        te.record_card_play_log = true;
        record_play_into(
            &mut te,
            crate::cards::CardId::StrikeIronclad,
            false,
            1,
            false,
            Some(2),
        );
        assert_eq!(te.card_play_log.len(), 1);
        assert_eq!(te.card_play_log[0].target, Some(2));
        assert_eq!(
            te.card_play_log[0].card_id,
            crate::cards::CardId::StrikeIronclad
        );
    }

    /// Build a `CombatState` with `n` Cultists pre-loaded into the creature
    /// arena and `enemy_uids`. Cultists start with `intent: None` so the
    /// roll-intent step is observable. RNG is seeded for determinism.
    fn state_with_cultists(n: u32) -> CombatState {
        let mut state = CombatState {
            rng: crate::dotnet_rng::Rng::new(0_i32),
            ..Default::default()
        };
        // A combat fixture must have a LIVING player: `CombatState::default`
        // leaves `current_hp == 0`, which the player-death chokepoints now read
        // as a defeat and clear the player's powers (bead `sts2-rs-2e9q2`).
        // Give the player full HP so card-play / power-mechanic tests model a
        // real, alive player.
        state.player.current_hp = 80;
        state.player.max_hp = 80;
        for i in 1..=n {
            let id = NonZeroU32::new(i).expect("non-zero");
            state.creatures.push(Creature {
                id,
                current_hp: 50,
                max_hp: 50,
                block: 0,
                powers: SmallVec::new(),
                species: Some(MonsterKind::ShrinkerBeetle),
                intent: None,
                intent_history: IntentHistory::default(),
                monster_id: crate::MonsterId("ShrinkerBeetle"),
                ai: None,
            });
            state.enemy_uids.push(CreatureUid(id));
        }
        state
    }

    // ── FairyInABottle automatic trigger (A8 audit §7a companion) ───────

    #[test]
    fn the_gambit_only_triggers_if_the_hit_leaves_the_player_alive() {
        for (hp, remaining) in [(5, 1), (6, 0)] {
            let mut state = state_with_cultists(1);
            state.player.current_hp = hp;
            let player = state.init_player_creature();
            state.player.potions.push(crate::potions::PotionKind::FairyInABottle);
            crate::card_effects::apply_power_to_creature(
                &mut state,
                player,
                crate::PowerKind::TheGambit,
                1,
            );
            let dealer = CreatureRef::Enemy(state.enemy_uids[0]);
            let _ = apply_damage_to_player(&mut state, dealer, 5, ValueProps::MOVE, None);
            assert_eq!(state.player.current_hp, 24);
            assert!(state.player.potions.is_empty());
            assert_eq!(state.player_power_amount(crate::PowerKind::TheGambit), remaining);
        }
    }

    #[test]
    fn fairy_auto_revive_fires_despite_manual_drink_gate() {
        let mut state = state_with_cultists(1);
        state.player.max_hp = 70;
        state.player.current_hp = 0;
        let uid = state.init_player_creature();
        state
            .player
            .potions
            .push(crate::potions::PotionKind::FairyInABottle);
        assert!(try_fairy_in_a_bottle_prevent_death(&mut state));
        assert_eq!(state.player.current_hp, 21, "floor(0.3 * 70) = 21");
        let c = state.creatures.iter().find(|c| c.id == uid.0).unwrap();
        assert_eq!(c.current_hp, 21, "creature mirror sees the revive");
        assert!(
            state.player.potions.is_empty(),
            "the automatic trigger (not the drink arm) consumes the Fairy"
        );
    }

    // ── Scalar reset ────────────────────────────────────────────────────

    /// `start_combat` resets `round` to 1 and `player.energy` to 0,
    /// mirroring Python `combat.py:638-642`.
    #[test]
    fn start_combat_resets_round_and_energy() {
        let mut state = state_with_cultists(1);
        state.round = 99;
        state.player.energy = 42;
        state.player.stars = 7;

        let result = start_combat(&mut state);

        assert_eq!(result, StepResult::Advanced);
        assert_eq!(state.round, 1);
        assert_eq!(state.player.energy, 0);
        assert_eq!(state.player.stars, 0);
    }

    #[test]
    fn start_combat_sets_side_to_player() {
        let mut state = state_with_cultists(0);
        state.side = Side::Enemy;

        start_combat(&mut state);

        assert_eq!(state.side, Side::Player);
    }

    // ── Phase advance ───────────────────────────────────────────────────

    /// `start_combat` advances the phase from `Setup` to `PlayerTurnStart`.
    /// P3-2 (sts2-rs-9l9) extends this to `PlayerPlayPhase` once the
    /// turn-start handler is implemented.
    #[test]
    fn start_combat_advances_phase_to_player_turn_start() {
        let mut state = state_with_cultists(0);
        assert_eq!(state.phase, CombatPhase::Setup);

        start_combat(&mut state);

        assert_eq!(state.phase, CombatPhase::PlayerTurnStart);
    }

    // ── Intent roll ─────────────────────────────────────────────────────

    #[test]
    fn start_combat_rolls_initial_intent_for_each_enemy() {
        let mut state = state_with_cultists(3);
        for c in &state.creatures {
            assert!(c.intent.is_none());
        }

        start_combat(&mut state);

        // Bead `sts2-rs-d03` Phase 1: `start_combat` now also pushes
        // a player-Creature mirror (with `intent: None`). Filter
        // creatures by `enemy_uids` so we only assert on enemies.
        let enemy_ids: smallvec::SmallVec<[u32; 8]> =
            state.enemy_uids.iter().map(|u| u.get()).collect();
        for c in state
            .creatures
            .iter()
            .filter(|c| enemy_ids.contains(&c.id.get()))
        {
            assert!(
                c.intent.is_some(),
                "enemy intent should be Some after start_combat"
            );
        }
    }

    #[test]
    fn ivory_tile_uses_play_energy_even_when_whispering_earring_already_paid_x() {
        use crate::{card_effects, Relic, RelicKind};

        crate::relic_effects::ensure_installed();
        for (earring, cost, expected_energy) in [(false, -1, 1), (true, -1, 0), (true, 3, 1)] {
            let mut state = state_with_cultists(1);
            state.player.energy = 3;
            state.relics.push(Relic::new(
                NonZeroU32::new(1).unwrap(),
                RelicKind::IvoryTile,
            ));
            let mut card = n4wd_x_cost_skill(1);
            card.cost = cost;
            let uid = card_effects::spawn_card_into_hand(&mut state, card);
            if earring {
                state.phase = CombatPhase::PlayerTurnStart;
                state.relics.push(Relic::new(
                    NonZeroU32::new(2).unwrap(),
                    RelicKind::WhisperingEarring,
                ));
                whispering_earring_auto_play(&mut state);
            } else {
                state.phase = CombatPhase::PlayerPlayPhase;
                let _ = play_card(&mut state, 0, None);
            }

            assert_eq!(state.cards[uid.0.get() as usize - 1].energy_spent, 3);
            assert_eq!(state.player.energy, expected_energy, "earring={earring}, cost={cost}");
        }
    }

    #[test]
    fn whispering_earring_triggers_unceasing_top_only_if_the_last_attack_plays() {
        use crate::{card_effects, Card, Relic, RelicKind};

        crate::relic_effects::ensure_installed();
        for hp in [0, 6] {
            let mut state = state_with_cultists(0);
            state.spawn_enemy(MonsterKind::TestSubject);
            state.creatures[0].current_hp = hp;
            state.phase = CombatPhase::PlayerTurnStart;
            state.player.energy = 1;
            for (id, kind) in [
                (1, RelicKind::WhisperingEarring),
                (2, RelicKind::UnceasingTop),
            ] {
                state
                    .relics
                    .push(Relic::new(NonZeroU32::new(id).unwrap(), kind));
            }
            let strike = Card {
                card_id: cards::CardId::StrikeIronclad,
                card_type: cards::CardType::Attack,
                target_type: TargetType::Enemy,
                cost: 1,
                base_damage: 6,
                ..Card::pod_defaults()
            };
            let first = card_effects::spawn_card_into_hand(&mut state, strike.clone());
            let next = card_effects::spawn_card_into_draw_pile_bottom(&mut state, strike);

            whispering_earring_auto_play(&mut state);

            assert_eq!(state.player.energy, 0);
            assert_eq!(state.player.discard.as_slice(), &[first]);
            assert_eq!(state.player.hand.contains(&next), hp > 0);
            assert_eq!(state.player.draw.contains(&next), hp == 0);
        }
    }

    #[test]
    fn auto_played_card_bumps_combat_wide_card_play_counter() {
        let mut state = state_with_cultists(1);
        // One Attack on the Play pile, as `auto_play_*` would have
        // collected it before resolving.
        let uid = crate::CardUid::new(1).expect("non-zero");
        state.cards.push(crate::cards::Card {
            uid,
            card_id: crate::cards::CardId::StrikeIronclad,
            cost: 1,
            card_type: crate::cards::CardType::Attack,
            target_type: crate::cards::TargetType::Enemy,
            upgraded: false,
            base_damage: 6,
            base_block: 0,
            combat_vars: crate::cards::CombatVars::new(),
            enchantments: crate::cards::CardEnchantments::new(),
            tags: crate::cards::CardTags::NONE,
            energy_spent: 0,
            base_replay_count: 0,
            keyword_override: None,
            affliction: None,
        });
        state.player.play.push(uid);
        // Seed a non-zero prior combat-wide count to prove the bump is
        // additive (not an absolute assignment).
        state.combat_log.player_card_plays_this_combat = 3;

        resolve_auto_played_card(&mut state, uid, false);

        assert_eq!(
            state.combat_log.player_card_plays_this_combat, 4,
            "auto-played card must bump the combat-wide card-play counter exactly once"
        );
    }

    #[test]
    #[serial_test::serial(global_registry)]
    fn auto_played_card_fires_danse_macabre_block() {
        use crate::{Power, PowerKind};

        crate::card_effects::ensure_installed();

        let mk = |state: &mut CombatState, cost: i8| -> crate::CardUid {
            let uid = crate::CardUid::new(1).expect("non-zero");
            state.cards.clear();
            state.cards.push(crate::cards::Card {
                uid,
                card_id: crate::cards::CardId::StrikeIronclad,
                cost,
                card_type: crate::cards::CardType::Attack,
                target_type: crate::cards::TargetType::Enemy,
                upgraded: false,
                base_damage: 6,
                base_block: 0,
                combat_vars: crate::cards::CombatVars::new(),
                enchantments: crate::cards::CardEnchantments::new(),
                tags: crate::cards::CardTags::NONE,
                energy_spent: 0,
                base_replay_count: 0,
                keyword_override: None,
                affliction: None,
            });
            state.player.play.clear();
            state.player.play.push(uid);
            uid
        };
        let install_danse = |state: &mut CombatState| {
            let pid = std::num::NonZeroU32::new(4104).unwrap();
            state.powers.retain(|p| p.id != pid);
            state.player.powers.retain(|u| u.0 != pid);
            state.powers.push(Power {
                id: pid,
                kind: PowerKind::DanseMacabre,
                amount: 4,
                counter: 0,
                applier: None,
                skip_next_tick: false,
            });
            state.player.powers.push(crate::PowerUid(pid));
        };

        // >=2-cost auto-play: DanseMacabre grants 4 block.
        let mut state = state_with_cultists(1);
        let _ = start_combat(&mut state);
        install_danse(&mut state);
        let uid = mk(&mut state, 2);
        state.player.block = 0;
        resolve_auto_played_card(&mut state, uid, false);
        assert_eq!(
            state.player.block, 4,
            "auto-played >=2-cost card must fire DanseMacabre block"
        );

        let mut state = state_with_cultists(1);
        let _ = start_combat(&mut state);
        install_danse(&mut state);
        let uid = mk(&mut state, 1);
        state.player.block = 0;
        resolve_auto_played_card(&mut state, uid, false);
        assert_eq!(
            state.player.block, 0,
            "a 1-cost auto-play is below DanseMacabre's energy threshold"
        );
    }

    #[test]
    #[serial_test::serial(global_registry)]
    fn nested_auto_play_preserves_parent_afterimage_snapshot() {
        use crate::{Power, PowerKind};

        crate::card_effects::ensure_installed();

        let mut state = state_with_cultists(1);
        let _ = start_combat(&mut state);

        let pid = std::num::NonZeroU32::new(7001).unwrap();
        state.powers.push(Power {
            id: pid,
            kind: PowerKind::Afterimage,
            amount: 1,
            // Simulate the parent card's BeforeCardPlayed arm (snapshot == 1).
            counter: 1,
            applier: None,
            skip_next_tick: false,
        });
        state.player.powers.push(crate::PowerUid(pid));

        let uid = crate::CardUid::new(1).expect("non-zero");
        state.cards.clear();
        state.cards.push(crate::cards::Card {
            uid,
            card_id: crate::cards::CardId::StrikeIronclad,
            cost: 1,
            card_type: crate::cards::CardType::Attack,
            target_type: crate::cards::TargetType::Enemy,
            upgraded: false,
            base_damage: 6,
            base_block: 0,
            combat_vars: crate::cards::CombatVars::new(),
            enchantments: crate::cards::CardEnchantments::new(),
            tags: crate::cards::CardTags::NONE,
            energy_spent: 0,
            base_replay_count: 0,
            keyword_override: None,
            affliction: None,
        });
        state.player.play.clear();
        state.player.play.push(uid);
        state.player.block = 0;

        resolve_auto_played_card(&mut state, uid, false);

        assert_eq!(
            state.player.block, 1,
            "nested auto-play grants its own Afterimage block"
        );
        assert_eq!(
            state.powers.get_by_id(pid).expect("afterimage").counter,
            1,
            "parent Afterimage snapshot must survive the nested auto-play"
        );
    }

    #[test]
    #[serial_test::serial(global_registry)]
    fn auto_played_shining_strike_returns_to_draw_top() {
        crate::card_effects::ensure_installed();

        let mut state = state_with_cultists(1);
        let _ = start_combat(&mut state);

        let uid = crate::CardUid::new(1).expect("non-zero");
        state.cards.clear();
        state.cards.push(crate::cards::Card {
            uid,
            card_id: crate::cards::CardId::ShiningStrike,
            cost: 1,
            card_type: crate::cards::CardType::Attack,
            target_type: crate::cards::TargetType::Enemy,
            upgraded: false,
            base_damage: 8,
            base_block: 0,
            combat_vars: crate::cards::CombatVars::new(),
            enchantments: crate::cards::CardEnchantments::new(),
            tags: crate::cards::CardTags::NONE,
            energy_spent: 0,
            base_replay_count: 0,
            keyword_override: None,
            affliction: None,
        });
        state.player.play.clear();
        state.player.play.push(uid);
        state.player.draw.clear();
        state.player.discard.clear();

        resolve_auto_played_card(&mut state, uid, /*force_exhaust=*/ false);

        assert_eq!(
            state.player.draw.first().copied(),
            Some(uid),
            "auto-played non-exhaust SHINING_STRIKE returns to the draw-pile top",
        );
        assert!(
            !state.player.discard.contains(&uid),
            "SHINING_STRIKE must NOT land in discard on the auto-play path",
        );
        assert!(
            !state.player.play.contains(&uid),
            "SHINING_STRIKE leaves the play pile",
        );
        assert_eq!(
            state.player.pinned_top.first().copied(),
            Some(uid),
            "auto-played SHINING_STRIKE's draw-top return must pin Top(0)"
        );
    }

    /// Bead `sts2-rs-09x5n` (reviewer gap): the HAND-PLAY ShiningStrike
    /// branch in `play_card`'s routing epilogue (`is_shining_strike`) must
    /// pin the card it returns to draw-top — driven through a full
    /// `play_card()` so the epilogue itself is exercised, not just the
    /// dispatch handler. Also proves the pin is live knowledge under
    /// BeliefDraw: the next `pop_next_card` takes the pinned card with
    /// ZERO RNG reads even though a >=2-card heterogeneous middle sits
    /// beneath it.
    #[test]
    #[serial_test::serial(global_registry)]
    fn hand_played_shining_strike_returns_to_draw_top_pins_and_pops_rng_free() {
        crate::card_effects::ensure_installed();

        let mut state = state_with_cultists(1);
        let _ = start_combat(&mut state);
        state.phase = CombatPhase::PlayerPlayPhase;
        state.player.energy = 3;
        state.player.deferred_draw_order = true;

        let mk_card = |uid_n: u32, id: crate::cards::CardId| crate::cards::Card {
            uid: crate::CardUid::new(uid_n).expect("non-zero"),
            card_id: id,
            cost: 1,
            card_type: crate::cards::CardType::Attack,
            target_type: crate::cards::TargetType::Enemy,
            upgraded: false,
            base_damage: 8,
            base_block: 0,
            combat_vars: crate::cards::CombatVars::new(),
            enchantments: crate::cards::CardEnchantments::new(),
            tags: crate::cards::CardTags::NONE,
            energy_spent: 0,
            base_replay_count: 0,
            keyword_override: None,
            affliction: None,
        };
        state.cards.clear();
        state
            .cards
            .push(mk_card(1, crate::cards::CardId::ShiningStrike));
        state
            .cards
            .push(mk_card(2, crate::cards::CardId::StrikeIronclad));
        state.cards.push(mk_card(3, crate::cards::CardId::Anger));
        let ss_uid = crate::CardUid::new(1).expect("non-zero");
        state.player.hand.clear();
        state.player.hand.push(ss_uid);
        // A 2-card heterogeneous unknown middle beneath the returned card,
        // so the RNG-free pop below is non-trivial.
        state.player.draw.clear();
        state.player.draw.push(crate::CardUid::new(2).expect("nz"));
        state.player.draw.push(crate::CardUid::new(3).expect("nz"));
        state.player.discard.clear();
        state.player.play.clear();

        let res = play_card(&mut state, 0, Some(0));
        assert_eq!(res, StepResult::Advanced, "hand play resolves");

        assert_eq!(
            state.player.draw.first().copied(),
            Some(ss_uid),
            "hand-played non-exhaust SHINING_STRIKE returns to the draw-pile top"
        );
        assert!(
            !state.player.discard.contains(&ss_uid),
            "must NOT land in discard"
        );
        assert_eq!(
            state.player.pinned_top.first().copied(),
            Some(ss_uid),
            "the hand-play ShiningStrike epilogue must pin Top(0)"
        );

        // BeliefDraw: popping the pinned card is player-KNOWN — no RNG.
        let before = state.run_rng.shuffle.counter();
        let popped = cards::pop_next_card(&mut state.player, &mut state.run_rng.shuffle);
        assert_eq!(popped, ss_uid, "the pinned card pops first");
        assert_eq!(
            state.run_rng.shuffle.counter(),
            before,
            "popping the pinned ShiningStrike must consume NO RNG (no chance node)"
        );
    }

    /// Bead `sts2-rs-1sew4` companion / `sts2-rs-09x5n`: an auto-played
    /// (non-exhaust) Attack under `NostalgiaPower` must redirect to the TOP
    /// of the draw pile, exactly like the hand-play path AND pin that
    /// position — MCTS PIMC re-shuffles must not scramble a card the player
    /// just definitely watched land on top of their draw pile.
    #[test]
    #[serial_test::serial(global_registry)]
    fn auto_played_nostalgia_redirect_returns_to_draw_top_and_pins() {
        crate::card_effects::ensure_installed();

        let mut state = state_with_cultists(1);
        let _ = start_combat(&mut state);

        let pid = NonZeroU32::new(1).expect("non-zero");
        state.powers.push(crate::Power {
            id: pid,
            kind: crate::PowerKind::Nostalgia,
            amount: 1,
            counter: 0,
            applier: None,
            skip_next_tick: false,
        });
        state.player.powers.push(crate::PowerUid(pid));

        let uid = crate::CardUid::new(1).expect("non-zero");
        state.cards.clear();
        state.cards.push(crate::cards::Card {
            uid,
            card_id: crate::cards::CardId::StrikeIronclad,
            cost: 1,
            card_type: crate::cards::CardType::Attack,
            target_type: crate::cards::TargetType::Enemy,
            upgraded: false,
            base_damage: 6,
            base_block: 0,
            combat_vars: crate::cards::CombatVars::new(),
            enchantments: crate::cards::CardEnchantments::new(),
            tags: crate::cards::CardTags::NONE,
            energy_spent: 0,
            base_replay_count: 0,
            keyword_override: None,
            affliction: None,
        });
        state.player.play.clear();
        state.player.play.push(uid);
        state.player.draw.clear();
        state.player.discard.clear();

        resolve_auto_played_card(&mut state, uid, /*force_exhaust=*/ false);

        assert_eq!(
            state.player.draw.first().copied(),
            Some(uid),
            "NostalgiaPower redirects the first-Amount auto-played Attack \
             to the draw-pile top"
        );
        assert!(
            !state.player.discard.contains(&uid),
            "must NOT land in discard when Nostalgia redirects it"
        );
        assert_eq!(
            state.player.pinned_top.first().copied(),
            Some(uid),
            "the Nostalgia auto-play redirect must pin Top(0)"
        );
    }

    /// Bead `sts2-rs-qu5wg` companion / `sts2-rs-09x5n`: the DEFERRED flush
    /// path (`flush_played_cards_after_choice`, fired once a choice-opening
    /// card's `PendingChoice` resolves) applies the same NostalgiaPower
    /// draw-top redirect as the immediate `play_card` routing block — and
    /// must pin it too.
    #[test]
    fn flush_played_cards_after_choice_nostalgia_redirect_pins_draw_top() {
        use crate::{Power, PowerKind};

        let mut state = CombatState {
            rng: crate::dotnet_rng::Rng::new(0_i32),
            ..Default::default()
        };

        let pid = std::num::NonZeroU32::new(1).unwrap();
        state.powers.push(Power {
            id: pid,
            kind: PowerKind::Nostalgia,
            amount: 1,
            counter: 0,
            applier: None,
            skip_next_tick: false,
        });
        state.player.powers.push(crate::PowerUid(pid));

        let uid = crate::CardUid::new(1).expect("non-zero");
        state.cards.push(crate::cards::Card {
            uid,
            card_id: crate::cards::CardId::StrikeIronclad,
            cost: 1,
            card_type: crate::cards::CardType::Attack,
            target_type: crate::cards::TargetType::Enemy,
            upgraded: false,
            base_damage: 6,
            base_block: 0,
            combat_vars: crate::cards::CombatVars::new(),
            enchantments: crate::cards::CardEnchantments::new(),
            tags: crate::cards::CardTags::NONE,
            energy_spent: 0,
            base_replay_count: 0,
            keyword_override: None,
            affliction: None,
        });
        // A choice-opening card (Headbutt/Armaments-shape) held the played
        // card in Play limbo; `cards_played_this_turn` is NOT yet tallied
        // for it (the immediate routing block was skipped while the choice
        // was open) — the flush path itself counts it inclusively, same as
        // the immediate path.
        state.player.play.push(uid);

        flush_played_cards_after_choice(&mut state);

        assert_eq!(
            state.player.draw.first().copied(),
            Some(uid),
            "the deferred flush applies the Nostalgia draw-top redirect"
        );
        assert!(state.player.play.is_empty(), "Play pile drained");
        assert!(!state.player.discard.contains(&uid));
        assert_eq!(
            state.player.pinned_top.first().copied(),
            Some(uid),
            "the deferred-flush Nostalgia redirect must pin Top(0)"
        );
    }

    #[test]
    #[serial_test::serial(global_registry)]
    fn auto_played_replay_rearms_afterimage_per_play() {
        use crate::{Power, PowerKind};

        crate::card_effects::ensure_installed();

        let mut state = state_with_cultists(1);
        let _ = start_combat(&mut state);

        let pid = std::num::NonZeroU32::new(7002).unwrap();
        state.powers.push(Power {
            id: pid,
            kind: PowerKind::Afterimage,
            amount: 1,
            counter: 0,
            applier: None,
            skip_next_tick: false,
        });
        state.player.powers.push(crate::PowerUid(pid));

        let uid = crate::CardUid::new(1).expect("non-zero");
        state.cards.clear();
        state.cards.push(crate::cards::Card {
            uid,
            card_id: crate::cards::CardId::StrikeIronclad,
            cost: 1,
            card_type: crate::cards::CardType::Attack,
            target_type: crate::cards::TargetType::Enemy,
            upgraded: false,
            base_damage: 6,
            base_block: 0,
            combat_vars: crate::cards::CombatVars::new(),
            enchantments: crate::cards::CardEnchantments::new(),
            tags: crate::cards::CardTags::NONE,
            energy_spent: 0,
            // HiddenGem-style replay: +2 → plays 3× total.
            base_replay_count: 2,
            keyword_override: None,
            affliction: None,
        });
        state.player.play.clear();
        state.player.play.push(uid);
        state.player.block = 0;

        resolve_auto_played_card(&mut state, uid, false);

        assert_eq!(state.player.card_plays_started_this_turn, 3);
        assert_eq!(
            state.player.block, 3,
            "Afterimage must tick once per replay (1 initial + 2 replays)"
        );
    }

    #[test]
    #[serial_test::serial(global_registry)]
    fn auto_played_attack_honors_one_two_punch() {
        use crate::{Power, PowerKind};

        crate::card_effects::ensure_installed();

        let mut state = state_with_cultists(1);
        let _ = start_combat(&mut state);

        let pid = std::num::NonZeroU32::new(7611).unwrap();
        state.powers.push(Power {
            id: pid,
            kind: PowerKind::OneTwoPunch,
            amount: 1,
            counter: 0,
            applier: None,
            skip_next_tick: false,
        });
        state.player.powers.push(crate::PowerUid(pid));

        let enemy_uid = state.enemy_uids[0];
        let enemy_idx = state
            .creatures
            .iter()
            .position(|c| c.id == enemy_uid.0)
            .expect("enemy creature");
        let hp_before = state.creatures[enemy_idx].current_hp;

        // One Attack on the Play pile, as `auto_play_*` would have collected
        // it before resolving.
        let uid = crate::CardUid::new(1).expect("non-zero");
        state.cards.push(crate::cards::Card {
            uid,
            card_id: crate::cards::CardId::StrikeIronclad,
            cost: 1,
            card_type: crate::cards::CardType::Attack,
            target_type: crate::cards::TargetType::Enemy,
            upgraded: false,
            base_damage: 6,
            base_block: 0,
            combat_vars: crate::cards::CombatVars::new(),
            enchantments: crate::cards::CardEnchantments::new(),
            tags: crate::cards::CardTags::NONE,
            energy_spent: 0,
            base_replay_count: 0,
            keyword_override: None,
            affliction: None,
        });
        state.player.play.push(uid);

        resolve_auto_played_card(&mut state, uid, false);

        let dealt = hp_before - state.creatures[enemy_idx].current_hp;
        assert_eq!(
            dealt, 12,
            "auto-played Attack under OneTwoPunch(1) should hit twice (6 + 6 = 12)"
        );
        assert!(
            !state.powers.iter().any(|p| p.id == pid),
            "OneTwoPunch(1) should be consumed (removed) by the auto-play"
        );
        assert!(
            !state.player.powers.iter().any(|u| u.0 == pid),
            "player.powers should not retain the popped OneTwoPunch uid"
        );
    }

    #[test]
    #[serial_test::serial(global_registry)]
    fn replay_one_resolves_card_twice() {
        crate::card_effects::ensure_installed();

        let mut state = state_with_cultists(1);
        state.player.current_hp = 50;
        state.player.max_hp = 50;
        let _ = start_combat(&mut state);
        state.player.energy = 3;

        let enemy_uid = state.enemy_uids[0];
        let enemy_idx_in_creatures = state
            .creatures
            .iter()
            .position(|c| c.id == enemy_uid.0)
            .expect("enemy creature");
        let hp_before = state.creatures[enemy_idx_in_creatures].current_hp;

        let uid = crate::CardUid::new((state.cards.len() + 1) as u32).expect("non-zero");
        state.cards.push(crate::cards::Card {
            uid,
            card_id: crate::cards::CardId::StrikeIronclad,
            cost: 1,
            card_type: crate::cards::CardType::Attack,
            target_type: crate::cards::TargetType::Enemy,
            upgraded: false,
            base_damage: 6,
            base_block: 0,
            combat_vars: crate::cards::CombatVars::new(),
            enchantments: crate::cards::CardEnchantments::new(),
            tags: crate::cards::CardTags::NONE,
            energy_spent: 0,
            // Replay 1 → 1 initial play + 1 replay = 2 resolutions.
            base_replay_count: 1,
            keyword_override: None,
            affliction: None,
        });
        state.player.hand.push(uid);
        state.phase = CombatPhase::PlayerPlayPhase;
        let hand_idx = (state.player.hand.len() - 1) as u8;

        let enemy_idx: u8 = 0;
        let _ = play_card(&mut state, hand_idx, Some(enemy_idx));

        assert_eq!(state.player.card_plays_started_this_turn, 2);
        let dealt = hp_before - state.creatures[enemy_idx_in_creatures].current_hp;
        assert_eq!(
            dealt, 12,
            "Replay 1 Strike should resolve twice (6 + 6 = 12)"
        );
    }

    /// Regression (bead `sts2-rs-4nhp1`): ParticleWall's return-to-hand is a
    /// result-pile override applied at the single move-out-of-Play disposal
    /// step, NOT inside `OnPlay`. Doing the move inside the handler removed the
    /// resolving card from the Play pile mid-resolve, so a replay
    /// (`base_replay_count` > 0, EchoForm, …) re-dispatched the OnPlay body
    /// after the card had left Play and `current_block`'s `play.last()` panicked
    /// with "dispatch: empty Play pile" (crashed ~2.8% of heuristic Regent runs;
    /// full-run seed 22 is the deterministic repro — the OnPlay-side panic is
    /// gated there, since the content play-handler map isn't linked into this
    /// core-crate harness). This test drives the disposal routing directly: a
    /// played ParticleWall must survive its replay ON the Play pile and be
    /// routed to Hand (not Discard) exactly once when its plays finish.
    #[test]
    #[serial_test::serial(global_registry)]
    fn particle_wall_defers_return_to_hand_to_disposal() {
        crate::card_effects::ensure_installed();

        let mut state = state_with_cultists(1);
        state.player.current_hp = 50;
        state.player.max_hp = 50;
        let _ = start_combat(&mut state);
        state.player.energy = 3;

        let uid = crate::CardUid::new((state.cards.len() + 1) as u32).expect("non-zero");
        state.cards.push(crate::cards::Card {
            uid,
            card_id: crate::cards::CardId::ParticleWall,
            cost: 0,
            card_type: crate::cards::CardType::Skill,
            target_type: crate::cards::TargetType::Self_,
            upgraded: false,
            base_damage: 0,
            base_block: 9,
            combat_vars: crate::cards::CombatVars::new(),
            enchantments: crate::cards::CardEnchantments::new(),
            tags: crate::cards::CardTags::NONE,
            energy_spent: 0,
            // Replay 1 → 1 initial play + 1 replay = 2 resolutions; pre-fix the
            // second dispatch hit an empty Play pile.
            base_replay_count: 1,
            keyword_override: None,
            affliction: None,
        });
        state.player.hand.push(uid);
        state.phase = CombatPhase::PlayerPlayPhase;
        let hand_idx = (state.player.hand.len() - 1) as u8;

        // Must not panic ("dispatch: empty Play pile") across the replay.
        let _ = play_card(&mut state, hand_idx, None);

        assert_eq!(
            state.player.hand.iter().filter(|&&u| u == uid).count(),
            1,
            "ParticleWall must be routed back to Hand exactly once by the disposal step"
        );
        assert!(
            !state.player.play.contains(&uid),
            "ParticleWall must leave the Play pile after its plays finish"
        );
        assert!(
            !state.player.discard.contains(&uid),
            "ParticleWall's Discard result must be overridden to Hand, not Discard"
        );
    }

    #[test]
    fn auto_played_unplayable_card_does_not_bump_counter() {
        let mut state = state_with_cultists(1);
        let uid = crate::CardUid::new(1).expect("non-zero");
        state.cards.push(crate::cards::Card {
            uid,
            // Dazed is an unplayable status card.
            card_id: crate::cards::CardId::Dazed,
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
            keyword_override: Some(crate::cards::KeywordOverride::UNPLAYABLE),
            affliction: None,
        });
        state.player.play.push(uid);
        state.combat_log.player_card_plays_this_combat = 3;

        resolve_auto_played_card(&mut state, uid, false);

        assert_eq!(
            state.combat_log.player_card_plays_this_combat, 3,
            "unplayable auto-surfaced card must NOT bump the combat-wide card-play counter"
        );
    }

    #[test]
    fn start_combat_clears_enemy_spawn_block() {
        let mut state = CombatState {
            rng: crate::dotnet_rng::Rng::new(0_i32),
            ..Default::default()
        };
        let uid = state.spawn_enemy(MonsterKind::CubexConstruct);
        let block_of = |s: &CombatState, uid: CreatureUid| {
            s.creatures
                .iter()
                .find(|c| c.id == uid.0)
                .expect("spawned")
                .block
        };
        // The spawn-time grant is present before combat starts.
        assert_eq!(
            block_of(&state, uid),
            13,
            "on_spawn_block grants 13 at spawn (AfterAddedToRoom)"
        );
        start_combat(&mut state);
        assert_eq!(
            block_of(&state, uid),
            0,
            "enemy spawn block must be cleared before the player's first turn"
        );
    }

    // The `start_combat_assigns_cultist_initial_buff_intent` test was
    // removed in bead `sts2-rs-v1u5` along with the STS1 Cultist stub
    // whose turn-0 = Buff (Incantation) behavior it pinned.

    // ── Combat-end short-circuit ────────────────────────────────────────

    /// If `is_over=true` and `player_won=true` on entry, `start_combat`
    /// short-circuits with `CombatWon` and does NOT mutate scalars or
    /// roll intents. This is the defensive guard for the canonical
    /// caller invoking us after combat already resolved.
    #[test]
    fn start_combat_short_circuits_when_combat_over_won() {
        let mut state = state_with_cultists(1);
        state.is_over = true;
        state.player_won = true;
        state.round = 99;
        state.player.energy = 42;

        let result = start_combat(&mut state);

        assert_eq!(result, StepResult::CombatWon);
        // Scalars unchanged; intent NOT rolled.
        assert_eq!(state.round, 99);
        assert_eq!(state.player.energy, 42);
        assert!(state.creatures[0].intent.is_none());
        assert_eq!(state.phase, CombatPhase::Setup);
    }

    /// If `is_over=true` and `player_won=false`, return `CombatLost`.
    #[test]
    fn start_combat_short_circuits_when_combat_over_lost() {
        let mut state = state_with_cultists(1);
        state.is_over = true;
        state.player_won = false;

        let result = start_combat(&mut state);

        assert_eq!(result, StepResult::CombatLost);
        assert!(state.creatures[0].intent.is_none());
        assert_eq!(state.phase, CombatPhase::Setup);
    }

    // ── Determinism ─────────────────────────────────────────────────────

    /// Same seed → same enemy intents. Cultist's intent is fixed
    /// (turn-0 = Buff), so the determinism check uses a `JawWorm`
    /// state where the first-turn roll is RNG-driven (one of three
    /// moves). Two state copies seeded identically must produce
    /// identical results.
    #[test]
    fn start_combat_is_deterministic_given_seed() {
        fn build(seed: u64) -> CombatState {
            let mut state = CombatState {
                rng: crate::dotnet_rng::Rng::new((seed) as i32),
                ..Default::default()
            };
            let id = NonZeroU32::new(1).expect("non-zero");
            state.creatures.push(Creature {
                id,
                current_hp: 44,
                max_hp: 44,
                block: 0,
                powers: SmallVec::new(),
                species: Some(MonsterKind::FuzzyWurmCrawler),
                monster_id: crate::MonsterId("FuzzyWurmCrawler"),
                intent: None,
                intent_history: IntentHistory::default(),
                ai: None,
            });
            state.enemy_uids.push(CreatureUid(id));
            state
        }

        let mut a = build(7);
        let mut b = build(7);
        let mut c = build(7);
        start_combat(&mut a);
        start_combat(&mut b);
        start_combat(&mut c);

        assert_eq!(a.creatures[0].intent, b.creatures[0].intent);
        assert_eq!(b.creatures[0].intent, c.creatures[0].intent);
    }

    /// Bead `sts2-rs-wlbg`: `start_combat` shuffles the draw pile, so
    /// different seeds produce different opening orders for a deck
    /// staged in canonical list order. Before this fix the deck was
    /// served TOML-list order regardless of seed.
    #[test]
    fn start_combat_shuffles_draw_pile() {
        use crate::CardUid;
        fn build_with_deck(seed: u64) -> CombatState {
            let mut state = CombatState {
                rng: crate::dotnet_rng::Rng::new(seed as i32),
                // Bead `sts2-rs-943w7`: shuffle is now driven by
                // `state.run_rng.shuffle`, so the seed must thread through
                // here too — otherwise both seeds reuse `RunRngSet::new(0)`
                // and produce identical shuffles, breaking this test.
                run_rng: crate::run_rng_set::RunRngSet::new(seed as i32),
                ..Default::default()
            };
            // 20-card deck of distinct CardUids in canonical order.
            // Large enough that ~all seeds produce distinct shuffles.
            for i in 1..=20u32 {
                state
                    .player
                    .draw
                    .push(CardUid(NonZeroU32::new(i).expect("non-zero")));
            }
            state
        }

        // Two different seeds → two different draw orders.
        let mut a = build_with_deck(1);
        let mut b = build_with_deck(2);
        let pre = a.player.draw.clone();
        start_combat(&mut a);
        start_combat(&mut b);
        assert_ne!(
            a.player.draw, pre,
            "seed 1 should have shuffled the deck off TOML order"
        );
        assert_ne!(
            a.player.draw, b.player.draw,
            "different seeds should yield different shuffles"
        );

        // Same seed → same draw order (determinism preserved).
        let mut c = build_with_deck(1);
        start_combat(&mut c);
        assert_eq!(a.player.draw, c.player.draw);
    }

    // The `start_combat_jaw_worm_distribution_varies_across_seeds` test
    // was removed in bead `sts2-rs-v1u5` along with the STS1 JawWorm
    // stub whose 3-way turn-0 distribution it pinned. STS2-native
    // monster AI placeholders are deterministic, so the
    // "≥2 distinct intents over 20 seeds" property no longer holds at
    // the `MonsterKind::roll_intent` layer — the canonical AI path
    // routes through `MonsterAi::current_move` instead.

    // ── No-enemy degenerate case ────────────────────────────────────────

    /// `start_combat` on a no-enemy state is a no-op for the intent
    /// loop and still resets scalars + advances phase. Defensive
    /// shape check.
    #[test]
    fn start_combat_with_no_enemies_still_advances_phase() {
        let mut state = state_with_cultists(0);
        state.round = 50;

        let result = start_combat(&mut state);

        assert_eq!(result, StepResult::Advanced);
        assert_eq!(state.round, 1);
        assert_eq!(state.phase, CombatPhase::PlayerTurnStart);
    }

    // ── mid-draw combat-end reshuffle gate (sts2-rs-draw-end-reshuffle) ──

    #[test]
    fn combat_is_ending_predicate_cases() {
        // Alive primary → not ending.
        assert!(!combat_is_ending(&state_with_cultists(1)));

        // All primaries dead → ending.
        let mut dead = state_with_cultists(2);
        dead.creatures[0].current_hp = 0;
        dead.creatures[1].current_hp = 0;
        assert!(combat_is_ending(&dead));

        // One dead, one alive → not ending (combat continues).
        let mut mixed = state_with_cultists(2);
        mixed.creatures[0].current_hp = 0;
        assert!(!combat_is_ending(&mixed));

        let mut ploss = state_with_cultists(1);
        ploss.player.current_hp = 0;
        assert!(combat_is_ending(&ploss));

        // Degenerate empty roster → NOT ending (conservative: a real combat
        // always retains the dying corpse, so the gate stays inert here rather
        // than spuriously treating a fixture as resolved).
        assert!(!combat_is_ending(&state_with_cultists(0)));
    }

    #[test]
    fn draw_suspending_skips_reshuffle_when_combat_is_ending() {
        let mut state = state_with_cultists(1);
        // Down the only enemy. `is_over` stays false (the turn-start flip is
        // deferred), exactly as during the mid-draw kill.
        state.creatures[0].current_hp = 0;
        assert!(!state.is_over);
        assert!(combat_is_ending(&state));
        // Empty draw pile + non-empty discard: a reshuffle WOULD fire if ungated.
        for i in 10u32..=15 {
            state
                .player
                .discard
                .push(CardUid::new(i).expect("non-zero"));
        }
        let shuf_before = state.run_rng.shuffle.counter();
        let moved = state.draw_suspending(5, true);
        assert_eq!(moved, 0, "no card drawn once combat is ending + draw empty");
        assert_eq!(
            state.run_rng.shuffle.counter(),
            shuf_before,
            "a combat-ending draw must NOT reshuffle (C# Shuffle IsOverOrEnding early-return)"
        );
        assert_eq!(state.player.discard.len(), 6, "discard left untouched");
    }

    /// Contrapositive: with an alive enemy the same empty-draw/non-empty-discard
    /// draw reshuffles as usual — the gate is inert during normal combat.
    #[test]
    fn draw_suspending_reshuffles_when_enemy_alive() {
        let mut state = state_with_cultists(1); // enemy alive (hp 50)
        assert!(!combat_is_ending(&state));
        for i in 10u32..=15 {
            state
                .player
                .discard
                .push(CardUid::new(i).expect("non-zero"));
        }
        let shuf_before = state.run_rng.shuffle.counter();
        let moved = state.draw_suspending(3, true);
        assert!(moved > 0, "draws after a normal reshuffle when enemy alive");
        assert!(
            state.run_rng.shuffle.counter() > shuf_before,
            "an alive-enemy draw reshuffles the discard pile as usual"
        );
    }

    // ── P3-2 (sts2-rs-9l9) start_player_turn ────────────────────────────

    use crate::CardUid;

    /// Build a `CombatState` ready to invoke `start_player_turn`.
    /// `round` is set to `round`, phase to `PlayerTurnStart`, RNG
    /// seeded for determinism. The draw pile contains `draw_n` cards
    /// with sequential UIDs (`1..=draw_n`) so draw assertions can
    /// observe the FIFO pop order Python uses (`combat.py:1124`
    /// pops index 0).
    fn state_for_turn_start(round: u16, draw_n: u32) -> CombatState {
        let mut state = CombatState {
            rng: crate::dotnet_rng::Rng::new(0_i32),
            ..Default::default()
        };
        state.phase = CombatPhase::PlayerTurnStart;
        state.round = round;
        for i in 1..=draw_n {
            state.player.draw.push(CardUid::new(i).expect("non-zero"));
        }
        state
    }

    /// Bolas / ThrummingHatchet `BeforeHandDraw`: a card played LAST round
    /// returns to hand at this turn's start; one played the same round (or
    /// never) does not. Bead `sts2-rs-219ds`.
    #[test]
    fn before_hand_draw_returns_self_returning_attack_played_last_round() {
        let mut state = state_for_turn_start(3, 0);
        let mk =
            |state: &mut CombatState, id: crate::cards::CardId, played_round: i32| -> CardUid {
                let uid = CardUid::new(u32::try_from(state.cards.len() + 1).expect("fits"))
                    .expect("non-zero");
                let mut card = crate::cards::Card {
                    uid,
                    card_id: id,
                    cost: 0,
                    card_type: crate::cards::CardType::Attack,
                    target_type: crate::cards::TargetType::Enemy,
                    upgraded: false,
                    base_damage: 3,
                    base_block: 0,
                    combat_vars: crate::cards::CombatVars::new(),
                    enchantments: crate::cards::CardEnchantments::new(),
                    tags: crate::cards::CardTags::NONE,
                    energy_spent: 0,
                    base_replay_count: 0,
                    keyword_override: None,
                    affliction: None,
                };
                if played_round != 0 {
                    card.combat_vars
                        .push((VarKey::ReturnIfPlayedRound, played_round));
                }
                state.cards.push(card);
                uid
            };
        // round == 3, so "last round" == 2.
        let returns = mk(&mut state, cards::CardId::Bolas, 2); // played last round → returns
        let stale = mk(&mut state, cards::CardId::ThrummingHatchet, 1); // played round 1 → stays
        let fresh = mk(&mut state, cards::CardId::Bolas, 0); // never played → stays
        state.player.discard.extend([returns, stale, fresh]);
        // Fill draw so the natural turn-start draw doesn't reshuffle the
        // discard pile (which would scatter `stale`/`fresh`). These dummies
        // have no backing `Card` entry, which the sweep's `.get()` tolerates.
        for i in 100u32..115 {
            state.player.draw.push(CardUid::new(i).expect("non-zero"));
        }

        start_player_turn(&mut state);

        assert!(
            state.player.hand.contains(&returns),
            "Bolas played last round returns to hand"
        );
        assert!(
            state.player.discard.contains(&stale),
            "card played two rounds ago stays in discard"
        );
        assert!(
            state.player.discard.contains(&fresh),
            "never-played card stays in discard"
        );
    }

    /// Round > 1: block on entry must be cleared to 0.
    /// Mirrors Python's `owner.clear_block(self)` at combat.py:699.
    #[test]
    fn turn_start_clears_block_after_round_one() {
        let mut state = state_for_turn_start(2, 0);
        state.player.block = 10;

        let result = start_player_turn(&mut state);

        assert_eq!(result, StepResult::Advanced);
        assert_eq!(
            state.player.block, 0,
            "round > 1 must clear block via combat.py:699 path",
        );
    }

    #[test]
    fn enemy_turn_start_burrowed_retains_block() {
        use crate::powers::PowerKind;
        use crate::{Power, PowerUid};
        let mut state = CombatState {
            rng: crate::dotnet_rng::Rng::new(0_i32),
            ..Default::default()
        };
        state.round = 2;
        state.phase = CombatPhase::EnemyTurnStart;
        let burrowed_uid = state.spawn_enemy(MonsterKind::Tunneler);
        let plain_uid = state.spawn_enemy(MonsterKind::Nibbit);

        // Give both enemies 15 block; arm Burrowed on the first only.
        let bidx = state
            .creatures
            .iter()
            .position(|c| c.id == burrowed_uid.0)
            .expect("burrowed enemy");
        let pidx = state
            .creatures
            .iter()
            .position(|c| c.id == plain_uid.0)
            .expect("plain enemy");
        state.creatures[bidx].block = 15;
        state.creatures[pidx].block = 15;
        let pid = std::num::NonZeroU32::new(9001).expect("nz");
        state.powers.push(Power {
            id: pid,
            kind: PowerKind::Burrowed,
            amount: 1,
            counter: 0,
            applier: None,
            skip_next_tick: false,
        });
        state.creatures[bidx].powers.push(PowerUid(pid));

        enemy_turn_start(&mut state);

        assert_eq!(
            state.creatures[bidx].block, 15,
            "burrowed enemy retains block (ShouldClearBlock=false for owner)"
        );
        assert_eq!(
            state.creatures[pidx].block, 0,
            "non-burrowed enemy clears block normally"
        );
    }

    /// Bead `sts2-rs-8ukqd` (parity-fuzz R2): `start_player_turn` must
    /// re-assert `state.side = Side::Player`. The enemy turn flips it to
    /// `Side::Enemy`; if it is not restored, every player-turn-start /
    /// `after_block_cleared` relic+power that proxies "creature is owner"
    /// via `state.side == Side::Player` silently no-ops from round 2 on
    /// (HornCleat, SparklingRouge, CaptainsWheel, SturdyClamp). Mirrors
    /// the enemy-side `state.side = Side::Enemy` assertion at turn start.
    #[test]
    fn turn_start_resets_side_to_player() {
        let mut state = state_for_turn_start(2, 0);
        state.side = Side::Enemy;

        start_player_turn(&mut state);

        assert_eq!(
            state.side,
            Side::Player,
            "start_player_turn must restore side to Player so owner-gated \
             turn-start / block-cleared listeners fire (sts2-rs-8ukqd R2)",
        );
    }

    /// Bead `sts2-rs-ioty0` (q6bix ROLLING_BOULDER): RollingBoulderPower's
    /// `AfterPlayerTurnStart` deals `Amount` Unpowered damage to every
    /// hittable enemy, then ramps `Amount += 5`. Two enemies each lose the
    /// boulder amount; the power then sits at amount+5 for next turn.
    #[test]
    fn turn_start_rolling_boulder_hits_all_enemies_and_ramps() {
        let mut state = CombatState {
            rng: crate::dotnet_rng::Rng::new(0_i32),
            ..Default::default()
        };
        state.phase = CombatPhase::PlayerTurnStart;
        state.round = 2;
        state.player.current_hp = 80;
        state.player.max_hp = 80;
        // Two enemies (uids 1, 2) at 30 HP each.
        for i in 1..=2u32 {
            let id = NonZeroU32::new(i).expect("non-zero");
            state.creatures.push(Creature {
                id,
                current_hp: 30,
                max_hp: 30,
                block: 0,
                powers: SmallVec::new(),
                species: Some(MonsterKind::ShrinkerBeetle),
                intent: None,
                intent_history: IntentHistory::default(),
                monster_id: crate::MonsterId("ShrinkerBeetle"),
                ai: None,
            });
            state.enemy_uids.push(CreatureUid(id));
        }
        let player_uid = state.init_player_creature();
        crate::card_effects::apply_power_to_creature(
            &mut state,
            player_uid,
            crate::PowerKind::RollingBoulder,
            5,
        );

        start_player_turn(&mut state);

        for &CreatureUid(id) in &state.enemy_uids {
            let hp = state
                .creatures
                .iter()
                .find(|c| c.id == id)
                .map(|c| c.current_hp)
                .expect("enemy present");
            assert_eq!(hp, 25, "each enemy took 5 Unpowered boulder damage");
        }
        assert_eq!(
            state.player_power_amount(crate::PowerKind::RollingBoulder),
            10,
            "RollingBoulder ramps 5 -> 10 (+DamageVar(5)) after firing",
        );
    }

    #[test]
    fn turn_start_rolling_boulder_precedes_rampart_block() {
        let mut state = CombatState {
            rng: crate::dotnet_rng::Rng::new(0_i32),
            ..Default::default()
        };
        state.phase = CombatPhase::PlayerTurnStart;
        state.round = 2;
        state.player.current_hp = 50;
        state.player.max_hp = 50;

        let rampart_pid = NonZeroU32::new(1).expect("non-zero");
        state.powers.push(crate::Power {
            id: rampart_pid,
            kind: crate::PowerKind::Rampart,
            amount: 25,
            counter: 0,
            applier: None,
            skip_next_tick: false,
        });
        let shield_id = NonZeroU32::new(10).expect("non-zero");
        state.creatures.push(Creature {
            id: shield_id,
            current_hp: 55,
            max_hp: 55,
            block: 0,
            powers: SmallVec::from_buf_and_len([crate::PowerUid(rampart_pid); 8], 1),
            species: Some(MonsterKind::LivingShield),
            intent: None,
            intent_history: IntentHistory::default(),
            monster_id: crate::MonsterId("LivingShield"),
            ai: None,
        });
        state.enemy_uids.push(CreatureUid(shield_id));

        // TurretOperator (uid 11) at 41 HP, 0 block.
        let turret_id = NonZeroU32::new(11).expect("non-zero");
        state.creatures.push(Creature {
            id: turret_id,
            current_hp: 41,
            max_hp: 41,
            block: 0,
            powers: SmallVec::new(),
            species: Some(MonsterKind::TurretOperator),
            intent: None,
            intent_history: IntentHistory::default(),
            monster_id: crate::MonsterId("TurretOperator"),
            ai: None,
        });
        state.enemy_uids.push(CreatureUid(turret_id));

        let player_uid = state.init_player_creature();
        crate::card_effects::apply_power_to_creature(
            &mut state,
            player_uid,
            crate::PowerKind::RollingBoulder,
            10,
        );

        start_player_turn(&mut state);

        let turret = state
            .creatures
            .iter()
            .find(|c| c.id == turret_id)
            .expect("turret present");
        assert_eq!(
            turret.current_hp, 31,
            "boulder (10) hits the turret at bare HP BEFORE Rampart blocks: 41 -> 31",
        );
        assert_eq!(
            turret.block, 25,
            "Rampart grants its 25 block AFTER the boulder lands",
        );
    }

    #[test]
    #[serial_test::serial(global_registry)]
    fn turn_start_mayhem_reshuffles_only_if_enemy_survives_hourglass() {
        crate::card_effects::ensure_installed();
        crate::relic_effects::install_default_registry();
        for (hp, shuffle_calls) in [(3, 0), (4, 3)] {
            let mut state = state_with_cultists(1);
            state.phase = CombatPhase::PlayerTurnStart;
            state.round = 2;
            state.creatures[0].current_hp = hp;
            let player = state.init_player_creature();
            crate::card_effects::apply_power_to_creature(&mut state, player, PowerKind::Mayhem, 1);
            state.relics.push(crate::Relic {
                id: NonZeroU32::new(1).unwrap(),
                kind: crate::RelicKind::MercuryHourglass,
                counter: 0,
                is_wax: false,
                is_melted: false,
            });

            // The normal draw empties the pile. Only Mayhem needs to reshuffle.
            for _ in 0..9 {
                push_strike_to_hand(&mut state);
            }
            state.player.draw.extend(state.player.hand.drain(..5));
            state.player.discard.extend(state.player.hand.drain(..));
            let before = state.run_rng.shuffle.counter();
            assert_eq!(start_player_turn(&mut state), StepResult::CombatWon);
            assert_eq!(
                state.run_rng.shuffle.counter() - before,
                shuffle_calls,
                "hp={hp}"
            );
        }
    }

    #[test]
    #[serial_test::serial(global_registry)]
    fn turn_start_mayhem_autoplay_consumes_prep_time_vigor() {
        crate::card_effects::ensure_installed();

        let mut state = CombatState {
            rng: crate::dotnet_rng::Rng::new(0_i32),
            ..Default::default()
        };
        state.phase = CombatPhase::PlayerTurnStart;
        state.round = 2;
        state.player.current_hp = 80;
        state.player.max_hp = 80;

        // Single enemy at 50 HP.
        let enemy_id = NonZeroU32::new(1).expect("non-zero");
        state.creatures.push(Creature {
            id: enemy_id,
            current_hp: 50,
            max_hp: 50,
            block: 0,
            powers: SmallVec::new(),
            species: Some(MonsterKind::ShrinkerBeetle),
            intent: None,
            intent_history: IntentHistory::default(),
            monster_id: crate::MonsterId("ShrinkerBeetle"),
            ai: None,
        });
        state.enemy_uids.push(CreatureUid(enemy_id));

        let player_uid = state.init_player_creature();
        crate::card_effects::apply_power_to_creature(
            &mut state,
            player_uid,
            crate::PowerKind::PrepTime,
            4,
        );
        crate::card_effects::apply_power_to_creature(
            &mut state,
            player_uid,
            crate::PowerKind::Mayhem,
            1,
        );

        for _ in 0..12u32 {
            let uid = crate::CardUid::new(u32::try_from(state.cards.len() + 1).expect("fits"))
                .expect("non-zero");
            state.cards.push(crate::cards::Card {
                uid,
                card_id: crate::cards::CardId::StrikeIronclad,
                cost: 1,
                card_type: crate::cards::CardType::Attack,
                target_type: crate::cards::TargetType::Enemy,
                upgraded: false,
                base_damage: 6,
                base_block: 0,
                combat_vars: crate::cards::CombatVars::new(),
                enchantments: crate::cards::CardEnchantments::new(),
                tags: crate::cards::CardTags::NONE,
                energy_spent: 0,
                base_replay_count: 0,
                keyword_override: None,
                affliction: None,
            });
            state.player.draw.push(uid);
        }

        let enemy_idx = state
            .creatures
            .iter()
            .position(|c| c.id == enemy_id)
            .expect("enemy present");
        let hp_before = state.creatures[enemy_idx].current_hp;

        start_player_turn(&mut state);

        let dealt = hp_before - state.creatures[enemy_idx].current_hp;
        assert_eq!(
            dealt, 10,
            "Mayhem's auto-played Strike consumes PrepTime's turn-start Vigor(4): 6 + 4 = 10",
        );
        assert_eq!(
            state.player_power_amount(crate::PowerKind::Vigor),
            0,
            "Vigor must be consumed by Mayhem's auto-played attack, not left dangling (seed 3515)",
        );
        assert_eq!(
            state.player_power_amount(crate::PowerKind::PrepTime),
            4,
            "PrepTime is a Counter Buff with no decrement — it persists across turn start",
        );
    }

    #[test]
    fn turn_start_inferno_self_damage_and_retaliation_fire_in_cluster() {
        let mut state = CombatState {
            rng: crate::dotnet_rng::Rng::new(0_i32),
            ..Default::default()
        };
        state.phase = CombatPhase::PlayerTurnStart;
        state.round = 2;
        state.player.current_hp = 50;
        state.player.max_hp = 50;

        // A single enemy at 40 HP, no block — the Inferno retaliation target.
        let enemy_id = NonZeroU32::new(11).expect("non-zero");
        state.creatures.push(Creature {
            id: enemy_id,
            current_hp: 40,
            max_hp: 40,
            block: 0,
            powers: SmallVec::new(),
            species: Some(MonsterKind::TurretOperator),
            intent: None,
            intent_history: IntentHistory::default(),
            monster_id: crate::MonsterId("TurretOperator"),
            ai: None,
        });
        state.enemy_uids.push(CreatureUid(enemy_id));

        let player_uid = state.init_player_creature();
        crate::card_effects::apply_power_to_creature(
            &mut state,
            player_uid,
            crate::PowerKind::Inferno,
            9,
        );
        let inferno_pid = state
            .player_power_uids()
            .into_iter()
            .find(|u| {
                state
                    .powers
                    .get_by_id(u.0)
                    .is_some_and(|p| p.kind == crate::PowerKind::Inferno)
            })
            .expect("Inferno applied");
        state
            .powers
            .get_mut_by_id(inferno_pid.0)
            .expect("Inferno row")
            .counter = 2;

        start_player_turn(&mut state);

        assert_eq!(
            state.player.current_hp, 48,
            "Inferno self_damage(2) is Unblockable self-damage at turn start: 50 -> 48",
        );
        let enemy = state
            .creatures
            .iter()
            .find(|c| c.id == enemy_id)
            .expect("enemy present");
        assert_eq!(
            enemy.current_hp, 31,
            "the self-damage retaliates Inferno's amount(9) to every enemy: 40 -> 31",
        );
    }

    #[test]
    fn turn_start_tyranny_draws_extra_then_opens_exhaust_choice() {
        let mut state = state_for_turn_start(2, 10);
        state.player.current_hp = 50;
        state.player.max_hp = 50;
        // The exhaust resolver indexes `state.cards`, so back each draw-pile
        // uid (1..=10) with a blank card row.
        for i in 1..=10 {
            state.cards.push(crate::cards::Card {
                uid: CardUid::new(i).expect("non-zero"),
                card_id: crate::cards::CardId::StrikeRegent,
                cost: 1,
                card_type: crate::cards::CardType::Attack,
                target_type: crate::cards::TargetType::Enemy,
                upgraded: false,
                base_damage: 6,
                base_block: 0,
                combat_vars: crate::cards::CombatVars::new(),
                enchantments: crate::cards::CardEnchantments::new(),
                tags: crate::cards::CardTags::NONE,
                energy_spent: 0,
                base_replay_count: 0,
                keyword_override: None,
                affliction: None,
            });
        }
        let player_uid = state.init_player_creature();
        crate::card_effects::apply_power_to_creature(
            &mut state,
            player_uid,
            crate::PowerKind::Tyranny,
            1,
        );

        let result = start_player_turn(&mut state);

        // ModifyHandDraw folded +1 onto BASE_DRAW=5 → 6 cards drawn.
        assert_eq!(
            state.player.hand.len(),
            6,
            "Tyranny ModifyHandDraw draws Amount(1) extra: BASE_DRAW 5 -> 6",
        );
        // AfterPlayerTurnStart opened the exhaust choice (hand 6 > Amount 1) and
        // suspended the cluster.
        assert_eq!(result, StepResult::PendingChoice);
        let pc = state.pending_choice.as_ref().expect("exhaust choice open");
        assert_eq!(pc.kind, crate::ChoiceKind::ExhaustFromHand);
        assert_eq!(pc.min_select, 1, "Tyranny exhausts EXACTLY Amount(1)");
        assert_eq!(pc.max_select, 1);
        assert_eq!(pc.options.len(), 6, "every hand card is an exhaust option");
        assert!(state.pending_cluster_resume.is_some(), "cluster suspended");

        // Resolve: pick option 0 → 1 card exhausted, cluster resumes to play.
        let exhaust_target = pc.options[0].card_uid.expect("option carries a uid");
        let res = crate::apply(
            &mut state,
            crate::Action::ResolveChoice {
                selection: smallvec::smallvec![0_u8],
            },
        );
        assert_eq!(res, StepResult::Advanced);
        assert_eq!(state.phase, CombatPhase::PlayerPlayPhase);
        assert_eq!(state.player.hand.len(), 5, "one card exhausted: 6 -> 5");
        assert_eq!(state.player.exhaust.len(), 1);
        assert_eq!(state.player.exhaust[0], exhaust_target);
        assert!(state.pending_choice.is_none());
        assert!(state.pending_cluster_resume.is_none());
    }

    #[test]
    fn turn_start_lethal_damage_skips_card_choices_but_keeps_automatic_effects() {
        use crate::card_effects::apply_power_to_creature;
        use crate::PowerKind;

        for power in [
            PowerKind::ToolsOfTheTrade,
            PowerKind::Tyranny,
            PowerKind::Entropy,
        ] {
            let mut state = state_with_cultists(1);
            state.phase = CombatPhase::PlayerTurnStart;
            state.round = 2;
            state.creatures[0].current_hp = 5;
            for i in 1..=3 {
                let strike = nh5_strike_ironclad(i);
                state.player.draw.push(strike.uid);
                state.cards.push(strike);
            }
            let player = state.init_player_creature();
            apply_power_to_creature(&mut state, player, PowerKind::RollingBoulder, 5);
            apply_power_to_creature(&mut state, player, power, 1);
            apply_power_to_creature(&mut state, player, PowerKind::Inferno, 6);
            let inferno = *state
                .player_power_uids()
                .last()
                .expect("Inferno applied last");
            state.powers.get_mut_by_id(inferno.0).unwrap().counter = 1;

            assert_eq!(
                start_player_turn(&mut state),
                StepResult::CombatWon,
                "{power:?}"
            );
            assert!(state.pending_choice.is_none());
            assert!(state.pending_cluster_resume.is_none());
            assert_eq!(state.player.current_hp, 79, "Inferno still costs 1 HP");
        }
    }

    #[test]
    fn turn_start_tools_of_the_trade_draws_extra_then_suspends_on_discard_choice() {
        let mut state = state_for_turn_start(2, 10);
        state.player.current_hp = 50;
        state.player.max_hp = 50;
        // The discard resolver indexes `state.cards`, so back each draw-pile
        // uid (1..=10) with a blank card row.
        for i in 1..=10 {
            state.cards.push(crate::cards::Card {
                uid: CardUid::new(i).expect("non-zero"),
                card_id: crate::cards::CardId::StrikeSilent,
                cost: 1,
                card_type: crate::cards::CardType::Attack,
                target_type: crate::cards::TargetType::Enemy,
                upgraded: false,
                base_damage: 6,
                base_block: 0,
                combat_vars: crate::cards::CombatVars::new(),
                enchantments: crate::cards::CardEnchantments::new(),
                tags: crate::cards::CardTags::NONE,
                energy_spent: 0,
                base_replay_count: 0,
                keyword_override: None,
                affliction: None,
            });
        }
        let player_uid = state.init_player_creature();
        crate::card_effects::apply_power_to_creature(
            &mut state,
            player_uid,
            crate::PowerKind::ToolsOfTheTrade,
            1,
        );

        let result = start_player_turn(&mut state);

        assert_eq!(
            state.player.hand.len(),
            6,
            "ToolsOfTheTrade ModifyHandDraw draws Amount(1) extra: BASE_DRAW 5 -> 6",
        );
        assert_eq!(
            result,
            StepResult::PendingChoice,
            "the awaited discard select suspends the cluster, so end_turn must \
             REPORT the park -- not `Advanced` with a choice sitting open",
        );
        let pc = state.pending_choice.as_ref().expect("discard choice open");
        assert_eq!(pc.kind, crate::ChoiceKind::DiscardFromHand);
        assert_eq!(
            pc.min_select, 1,
            "ToolsOfTheTrade discards EXACTLY Amount(1)"
        );
        assert_eq!(pc.max_select, 1);
        assert_eq!(pc.options.len(), 6, "every hand card is a discard option");
        assert!(state.pending_cluster_resume.is_some(), "cluster suspended");

        // Resolve: pick option 0 → 1 card discarded, cluster resumes to play.
        let discard_target = pc.options[0].card_uid.expect("option carries a uid");
        let res = crate::apply(
            &mut state,
            crate::Action::ResolveChoice {
                selection: smallvec::smallvec![0_u8],
            },
        );
        assert_eq!(res, StepResult::Advanced);
        assert_eq!(state.phase, CombatPhase::PlayerPlayPhase);
        assert_eq!(state.player.hand.len(), 5, "one card discarded: 6 -> 5");
        assert!(
            state.player.discard.contains(&discard_target),
            "the picked card reached the discard pile",
        );
        assert!(state.pending_choice.is_none());
        assert!(state.pending_cluster_resume.is_none());
    }

    #[test]
    #[serial_test::serial(global_registry)]
    fn turn_start_mercury_hourglass_precedes_rampart_block() {
        crate::relic_effects::install_default_registry();
        let mut state = CombatState {
            rng: crate::dotnet_rng::Rng::new(0_i32),
            ..Default::default()
        };
        state.phase = CombatPhase::PlayerTurnStart;
        state.round = 2;
        state.player.current_hp = 50;
        state.player.max_hp = 50;

        let rampart_pid = NonZeroU32::new(1).expect("non-zero");
        state.powers.push(crate::Power {
            id: rampart_pid,
            kind: crate::PowerKind::Rampart,
            amount: 25,
            counter: 0,
            applier: None,
            skip_next_tick: false,
        });
        let shield_id = NonZeroU32::new(10).expect("non-zero");
        state.creatures.push(Creature {
            id: shield_id,
            current_hp: 55,
            max_hp: 55,
            block: 0,
            powers: SmallVec::from_buf_and_len([crate::PowerUid(rampart_pid); 8], 1),
            species: Some(MonsterKind::LivingShield),
            intent: None,
            intent_history: IntentHistory::default(),
            monster_id: crate::MonsterId("LivingShield"),
            ai: None,
        });
        state.enemy_uids.push(CreatureUid(shield_id));

        // TurretOperator (uid 11) at 41 HP, 0 block.
        let turret_id = NonZeroU32::new(11).expect("non-zero");
        state.creatures.push(Creature {
            id: turret_id,
            current_hp: 41,
            max_hp: 41,
            block: 0,
            powers: SmallVec::new(),
            species: Some(MonsterKind::TurretOperator),
            intent: None,
            intent_history: IntentHistory::default(),
            monster_id: crate::MonsterId("TurretOperator"),
            ai: None,
        });
        state.enemy_uids.push(CreatureUid(turret_id));

        // Player mirror + MercuryHourglass relic.
        let _ = state.init_player_creature();
        let relic_id = NonZeroU32::new(100).expect("non-zero");
        state.relics.push(crate::Relic {
            id: relic_id,
            kind: crate::RelicKind::MercuryHourglass,
            counter: 0,
            is_wax: false,
            is_melted: false,
        });

        start_player_turn(&mut state);

        let turret = state
            .creatures
            .iter()
            .find(|c| c.id == turret_id)
            .expect("turret present");
        assert_eq!(
            turret.current_hp, 38,
            "MercuryHourglass (3) hits the turret at bare HP BEFORE Rampart blocks: 41 -> 38",
        );
        assert_eq!(
            turret.block, 25,
            "Rampart grants its 25 block AFTER the hourglass damage lands",
        );
    }

    #[test]
    #[serial_test::serial(global_registry)]
    fn turn_start_festive_popper_precedes_rampart_block() {
        crate::relic_effects::install_default_registry();
        let mut state = CombatState {
            rng: crate::dotnet_rng::Rng::new(0_i32),
            ..Default::default()
        };
        state.phase = CombatPhase::PlayerTurnStart;
        state.round = 1;
        state.player.current_hp = 50;
        state.player.max_hp = 50;

        let rampart_pid = NonZeroU32::new(1).expect("non-zero");
        state.powers.push(crate::Power {
            id: rampart_pid,
            kind: crate::PowerKind::Rampart,
            amount: 25,
            counter: 0,
            applier: None,
            skip_next_tick: false,
        });
        let shield_id = NonZeroU32::new(10).expect("non-zero");
        state.creatures.push(Creature {
            id: shield_id,
            current_hp: 55,
            max_hp: 55,
            block: 0,
            powers: SmallVec::from_buf_and_len([crate::PowerUid(rampart_pid); 8], 1),
            species: Some(MonsterKind::LivingShield),
            intent: None,
            intent_history: IntentHistory::default(),
            monster_id: crate::MonsterId("LivingShield"),
            ai: None,
        });
        state.enemy_uids.push(CreatureUid(shield_id));

        let turret_id = NonZeroU32::new(11).expect("non-zero");
        state.creatures.push(Creature {
            id: turret_id,
            current_hp: 41,
            max_hp: 41,
            block: 0,
            powers: SmallVec::new(),
            species: Some(MonsterKind::TurretOperator),
            intent: None,
            intent_history: IntentHistory::default(),
            monster_id: crate::MonsterId("TurretOperator"),
            ai: None,
        });
        state.enemy_uids.push(CreatureUid(turret_id));

        let _ = state.init_player_creature();
        state.relics.push(crate::Relic {
            id: NonZeroU32::new(100).expect("non-zero"),
            kind: crate::RelicKind::FestivePopper,
            counter: 0,
            is_wax: false,
            is_melted: false,
        });

        start_player_turn(&mut state);

        let turret = state
            .creatures
            .iter()
            .find(|c| c.id == turret_id)
            .expect("turret present");
        assert_eq!(
            turret.current_hp, 32,
            "FestivePopper (9) hits the turret at bare HP BEFORE Rampart: 41 -> 32",
        );
        assert_eq!(
            turret.block, 25,
            "Rampart grants its 25 block AFTER the popper damage lands",
        );
    }

    #[test]
    #[serial_test::serial(global_registry)]
    fn turn_start_relic_orb_overflow_precedes_rampart_block() {
        crate::relic_effects::install_default_registry();
        let mut state = state_with_cultists(2);
        state.phase = CombatPhase::PlayerTurnStart;
        state.round = 1;
        state.player.character = Some(crate::potions::CharacterId::Defect);
        state.init_player_creature();
        state.creatures[0].species = Some(MonsterKind::LivingShield);
        state.creatures[1].species = Some(MonsterKind::TurretOperator);
        let shield = state.enemy_uids[0];
        crate::card_effects::apply_power_to_enemy(&mut state, shield, crate::PowerKind::Rampart, 25);

        // The fourth orb evokes Lightning against the turret.
        state.run_rng.combat_targets = crate::dotnet_rng::Rng::new(0);
        crate::orbs::channel_orb(&mut state, crate::orbs::Orb::lightning());
        state.relics.push(crate::Relic {
            id: NonZeroU32::new(100).unwrap(),
            kind: crate::RelicKind::InfusedCore,
            counter: 0,
            is_wax: false,
            is_melted: false,
        });

        start_player_turn(&mut state);

        let turret = &state.creatures[1];
        assert_eq!(turret.current_hp, 41);
        assert_eq!(turret.block, 25);
    }

    /// Round 1: block on entry stays untouched (Python's `if
    /// self.round_number > 1` guard at combat.py:698 short-circuits
    /// the clear). Defensive — fresh combat state shouldn't carry
    /// non-zero block, but the guard is observable here.
    #[test]
    fn turn_start_does_not_clear_block_round_one() {
        let mut state = state_for_turn_start(1, 0);
        state.player.block = 10;

        start_player_turn(&mut state);

        assert_eq!(
            state.player.block, 10,
            "round 1 must leave block unchanged per combat.py:698 guard",
        );
    }

    /// `should_reset_energy` defaults to true (no relic listener
    /// returns false at this pin), so `state.player.energy` after
    /// `start_player_turn` must equal the modified max energy.
    /// With no listeners, `max_delta == 0` and the result is
    /// `BASE_MAX_ENERGY = 3`.
    #[test]
    fn turn_start_resets_energy_to_max() {
        let mut state = state_for_turn_start(1, 0);
        state.player.energy = 0;
        state.player.max_energy = 0; // canonical fresh state -> uses BASE_MAX_ENERGY

        start_player_turn(&mut state);

        let expected = i8::try_from(BASE_MAX_ENERGY).expect("BASE_MAX_ENERGY fits in i8");
        assert_eq!(
            state.player.energy, i32::from(expected),
            "should_reset_energy=true path sets energy to BASE_MAX_ENERGY",
        );
        assert_eq!(state.player.max_energy, expected);
    }

    /// A persistent `ModifyMaxEnergy` power (PyrePower) adds a CONSTANT
    /// `+Amount` to the per-turn energy reset — the effective max is
    /// recomputed fresh from `BASE_MAX_ENERGY` every turn, NOT compounded
    /// by reading the previously-stored effective `max_energy` back as the
    /// base. Regression for sts2-rs-gpsvo: in the coverage sweep Pyre's
    /// energy grew +1/turn (cs4/rs5 @t6) because the base was read from the
    /// stored effective value instead of the immutable `BASE_MAX_ENERGY`.
    /// The earlier `q6bix_pyre_power_adds_max_energy` test only exercised a
    /// single `dispatch_modify_max_energy` call, so the multi-turn compound
    /// was invisible.
    #[test]
    fn turn_start_modify_max_energy_does_not_compound_across_turns() {
        let mut state = state_for_turn_start(2, 10);
        let pid = std::num::NonZeroU32::new(1).expect("nz");
        state.powers.push(crate::Power {
            id: pid,
            kind: crate::PowerKind::Pyre,
            amount: 1,
            counter: 0,
            applier: None,
            skip_next_tick: false,
        });
        state.player.powers.push(crate::PowerUid(pid));

        start_player_turn(&mut state);
        assert_eq!(
            state.player.energy, 4,
            "turn A: BASE_MAX_ENERGY(3) + PyrePower(1) = 4",
        );

        // Re-arm the next turn-start WITHOUT replaying Pyre, and refill the
        // draw pile so the turn-start draw doesn't underflow.
        state.phase = CombatPhase::PlayerTurnStart;
        state.round += 1;
        for i in 100u32..115 {
            state.player.draw.push(CardUid::new(i).expect("non-zero"));
        }

        // Turn B: STILL 3 + 1 = 4 — the +1 must not accumulate to +2 (=5).
        start_player_turn(&mut state);
        assert_eq!(
            state.player.energy, 4,
            "turn B: recompute 3 + 1 = 4, NOT compound to 5",
        );
    }

    /// Even with non-zero starting energy, the reset path overwrites
    /// (does NOT accumulate) when `should_reset_energy=true`. Locks
    /// the Python `combat.py:703-704` branch.
    #[test]
    fn turn_start_overwrites_existing_energy_when_resetting() {
        let mut state = state_for_turn_start(1, 0);
        state.player.energy = 99;

        start_player_turn(&mut state);

        let expected = i8::try_from(BASE_MAX_ENERGY).expect("BASE_MAX_ENERGY fits in i8");
        assert_eq!(state.player.energy, i32::from(expected));
    }

    /// `BASE_DRAW = 5` cards drawn into the hand from a non-empty
    /// draw pile. Mirrors `_draw_cards_for_creature(owner, 5, ...)`
    /// at combat.py:712. With no `modify_hand_draw` listeners the
    /// chain is identity (`delta = 0 -> draw_count = BASE_DRAW`).
    #[test]
    fn turn_start_draws_base_draw_cards() {
        let mut state = state_for_turn_start(1, 10);

        start_player_turn(&mut state);

        let expected_draw = usize::try_from(BASE_DRAW).expect("BASE_DRAW fits in usize");
        assert_eq!(
            state.player.hand.len(),
            expected_draw,
            "BASE_DRAW=5 cards moved from draw pile into hand",
        );
        assert_eq!(state.player.draw.len(), 10 - expected_draw);
        // Pop order: Python pops front (combat.py:1124), so hand[0]
        // should be the first-pushed UID.
        assert_eq!(state.player.hand[0], CardUid::new(1).expect("non-zero"));
    }

    /// Phase advances `PlayerTurnStart` -> `PlayerPlayPhase`.
    /// Mirrors the Python no-explicit-phase-flag invariant via the
    /// post-condition that `_continue_player_turn_setup` returns to
    /// the play loop.
    #[test]
    fn turn_start_advances_phase_to_play() {
        let mut state = state_for_turn_start(1, 0);
        assert_eq!(state.phase, CombatPhase::PlayerTurnStart);

        let result = start_player_turn(&mut state);

        assert_eq!(result, StepResult::Advanced);
        assert_eq!(state.phase, CombatPhase::PlayerPlayPhase);
    }

    #[test]
    #[serial_test::serial(global_registry)]
    fn turn_start_collapses_minion_when_only_primary_corpse_remains() {
        let mut state = state_for_turn_start(2, 0);
        state.player.current_hp = 30;
        state.player.max_hp = 50;
        let mut mk_enemy = |hp: i32| -> CreatureUid {
            let id = NonZeroU32::new(u32::try_from(state.creatures.len() + 1).expect("fits"))
                .expect("non-zero");
            state.creatures.push(Creature {
                id,
                current_hp: hp,
                max_hp: 50,
                block: 0,
                powers: SmallVec::new(),
                species: Some(MonsterKind::ShrinkerBeetle),
                intent: None,
                intent_history: IntentHistory::default(),
                monster_id: crate::MonsterId("ShrinkerBeetle"),
                ai: None,
            });
            state.enemy_uids.push(CreatureUid(id));
            CreatureUid(id)
        };
        // Primary already dead (corpse retained in `enemy_uids`).
        let _primary = mk_enemy(0);
        // Secondary minion still alive.
        let minion_uid = mk_enemy(6);
        crate::card_effects::apply_power_to_creature(&mut state, minion_uid, PowerKind::Minion, 1);

        let result = start_player_turn(&mut state);

        assert_eq!(
            result,
            StepResult::CombatWon,
            "last primary dead + lone alive minion at turn start must resolve as victory"
        );
        assert!(state.is_over && state.player_won, "victory flags set");
        let minion_hp = state
            .creatures
            .iter()
            .find(|c| c.id == minion_uid.0)
            .map_or(99, |c| c.current_hp);
        assert!(
            minion_hp <= 0,
            "the surviving minion must be collapsed when the turn-start check resolves victory"
        );
    }

    /// `is_over=true` short-circuits to `CombatWon` / `CombatLost`
    /// without firing any hooks or mutating state. Same defensive
    /// guard as `start_combat` (combat.py's `_check_combat_end`
    /// short-circuit path) and per the bead spec's done-when.
    #[test]
    fn turn_start_short_circuits_when_combat_over_won() {
        let mut state = state_for_turn_start(2, 5);
        state.is_over = true;
        state.player_won = true;
        state.player.block = 99;
        state.player.energy = 42;

        let result = start_player_turn(&mut state);

        assert_eq!(result, StepResult::CombatWon);
        // No state mutation: block / energy / hand / phase unchanged.
        assert_eq!(state.player.block, 99);
        assert_eq!(state.player.energy, 42);
        assert_eq!(state.player.hand.len(), 0);
        assert_eq!(state.player.draw.len(), 5);
        assert_eq!(state.phase, CombatPhase::PlayerTurnStart);
    }

    #[test]
    fn turn_start_short_circuits_when_combat_over_lost() {
        let mut state = state_for_turn_start(2, 5);
        state.is_over = true;
        state.player_won = false;

        let result = start_player_turn(&mut state);

        assert_eq!(result, StepResult::CombatLost);
        assert_eq!(state.phase, CombatPhase::PlayerTurnStart);
    }

    /// `after_side_turn_start(PLAYER)` walks every listener.
    /// At this pin no `PowerKind` overrides the listener arm so the
    /// dispatcher is observably a no-op walk — but the call must not
    /// panic, must not skip the dispatch, and must complete before
    /// the phase advance. Locked structurally by the
    /// determinism check (same seed, same input -> same final state)
    /// + the phase-advance assertion above.
    ///
    /// **Phase 6+ test extension**: once a power overrides
    /// `after_side_turn_start` (e.g., Combust deals damage at
    /// turn-start), this test extends to assert the side effect
    /// is observed exactly once.
    #[test]
    fn turn_start_fires_after_side_turn_start_player() {
        let mut state = state_for_turn_start(1, 0);

        let result = start_player_turn(&mut state);

        // Structural smoke: the call returns Advanced, phase is
        // PlayerPlayPhase. The dispatcher walk doesn't panic with
        // empty listener tables (no powers, no relics at this pin).
        assert_eq!(result, StepResult::Advanced);
        assert_eq!(state.phase, CombatPhase::PlayerPlayPhase);
    }

    /// On round 1, `_prepare_opening_draw_for_owner` sorts innate
    /// cards to the front of the draw pile. At this pin no card
    /// has the `is_innate` flag (Phase 6 territory), so the sort
    /// is a no-op and this test asserts the no-op behavior:
    /// draw pile order is preserved, `draw_count` is the unmodified
    /// `BASE_DRAW`.
    ///
    /// **Phase 6+ test extension**: once `cards::Card::is_innate`
    /// lands, this test extends to push a mix of innate / non-innate
    /// cards and assert the innate cards land in hand in front-of-pile
    /// order even when there are more than `BASE_DRAW` non-innate cards.
    #[test]
    fn turn_start_innate_cards_sort_to_top_round_one() {
        let mut state = state_for_turn_start(1, 7);

        start_player_turn(&mut state);

        // No innate flag yet -> draw pile order preserved, BASE_DRAW
        // cards drawn from the front.
        let expected_draw = usize::try_from(BASE_DRAW).expect("BASE_DRAW fits in usize");
        assert_eq!(state.player.hand.len(), expected_draw);
        // Hand contains UIDs 1..=BASE_DRAW in pop order.
        for (i, uid) in state.player.hand.iter().enumerate() {
            let expected = CardUid::new(u32::try_from(i + 1).expect("idx fits")).expect("non-zero");
            assert_eq!(*uid, expected, "hand[{i}] should be UID {}", i + 1);
        }
        // Remaining draw pile preserves trailing UIDs in order.
        let remaining: Vec<u32> = state.player.draw.iter().map(|u| u.get()).collect();
        assert_eq!(remaining, vec![6, 7]);
    }

    #[test]
    fn turn_start_innate_card_sorts_to_front_round_one() {
        let mut state = state_for_turn_start(1, 0);
        // Seven cards in the draw pile; the LAST (uid 7) is Innate and sits
        // beyond BASE_DRAW reach. Without the sort it would never be drawn.
        for i in 1..=7u32 {
            let uid = CardUid::new(i).expect("non-zero");
            state.player.draw.push(uid);
            state.cards.push(crate::cards::Card {
                uid,
                card_id: crate::cards::CardId::StrikeIronclad,
                cost: 1,
                card_type: crate::cards::CardType::Attack,
                target_type: crate::cards::TargetType::Enemy,
                upgraded: false,
                base_damage: 6,
                base_block: 0,
                combat_vars: crate::cards::CombatVars::new(),
                enchantments: crate::cards::CardEnchantments::new(),
                tags: crate::cards::CardTags::NONE,
                energy_spent: 0,
                base_replay_count: 0,
                keyword_override: (i == 7).then_some(crate::cards::KeywordOverride::INNATE),
                affliction: None,
            });
        }

        start_player_turn(&mut state);

        // The Innate card (uid 7) was pulled to the top and drawn first.
        assert_eq!(
            state.player.hand.first().map(|u| u.get()),
            Some(7),
            "Innate card sorts to the front of the opening hand"
        );
        assert!(
            state.player.hand.iter().any(|u| u.get() == 7),
            "Innate card is in the opening hand"
        );
    }

    /// Bead `sts2-rs-09x5n`: the round-1 Innate move-to-top reorder must
    /// `cards::pin_top` each card it moves — the player has definite
    /// knowledge of the resulting top-of-draw stack, same class as
    /// Headbutt/ThinkingAhead. Under `deferred_draw_order` (BeliefDraw)
    /// this must make the Innate card's draw deterministic (no chance
    /// node / no RNG read) even though it sits amid a heterogeneous
    /// multi-card pile, while the REST of the opening draw (a plain
    /// >=2-card unknown middle) still consumes RNG per card. Without the
    /// pin, `pop_next_card` would treat the Innate draw as just another
    /// random pick from the unknown middle — spuriously opening a chance
    /// node for information the player already has.
    #[test]
    fn turn_start_innate_move_to_top_pins_and_skips_chance_node() {
        let mut state = state_for_turn_start(1, 0);
        state.player.deferred_draw_order = true;
        // 6 non-innate cards (uid 1..=6) + 1 Innate card buried at the
        // bottom (uid 7).
        for i in 1..=7u32 {
            let uid = CardUid::new(i).expect("non-zero");
            state.player.draw.push(uid);
            state.cards.push(crate::cards::Card {
                uid,
                card_id: crate::cards::CardId::StrikeIronclad,
                cost: 1,
                card_type: crate::cards::CardType::Attack,
                target_type: crate::cards::TargetType::Enemy,
                upgraded: false,
                base_damage: 6,
                base_block: 0,
                combat_vars: crate::cards::CombatVars::new(),
                enchantments: crate::cards::CardEnchantments::new(),
                tags: crate::cards::CardTags::NONE,
                energy_spent: 0,
                base_replay_count: 0,
                keyword_override: (i == 7).then_some(crate::cards::KeywordOverride::INNATE),
                affliction: None,
            });
        }

        let rng_before = state.run_rng.shuffle.counter();
        start_player_turn(&mut state);

        // Pop order honors the pin: the Innate card is drawn first.
        assert_eq!(
            state.player.hand.first().map(|u| u.get()),
            Some(7),
            "pinned Innate card is drawn first"
        );
        let draw_count = usize::try_from(BASE_DRAW).expect("BASE_DRAW fits in usize");
        assert_eq!(state.player.hand.len(), draw_count);
        // 1 deterministic pop (the pinned Innate card) + (BASE_DRAW - 1)
        // draws from the remaining >=2-card unknown middle, each of which
        // consumes exactly one RNG read (`pop_next_card_multi_card_segment_consumes_rng`).
        let expected_rng_reads = u32::try_from(draw_count - 1).expect("fits");
        assert_eq!(
            state.run_rng.shuffle.counter(),
            rng_before + expected_rng_reads,
            "the pinned Innate draw must consume NO RNG (no chance node); \
             the remaining draws must still consume RNG (chance node kept)"
        );
        // Pin lifecycle: drawing the pinned card clears the pin (bead
        // `sts2-rs-o6xw`'s unpin-on-draw invariant via `draw_signaling`).
        assert!(
            state.player.pinned_top.is_empty(),
            "the Innate pin is consumed once its card is drawn"
        );
    }

    // ── Stale-pin bookkeeping in physical-top consumers (sts2-rs-09x5n) ────
    //
    // `auto_play_card_from_draw_top` / `auto_play_n_from_draw_top` /
    // `auto_play_i_am_invincible_from_draw_top` / `auto_play_collect_suspending`
    // all pop the physical draw-top. They used to do it with a raw
    // `draw.remove(0)` and a hand-written `cards::unpin`; since GH #785 they
    // go through `cards::pop_top_card`, which does both. If the popped card
    // happened to be pinned (Headbutt/ThinkingAhead/Innate/Nostalgia/
    // ShiningStrike all place KNOWN cards at draw-top), the pin must not
    // survive it — otherwise `pinned_top` stays non-empty after the card has
    // already left the draw pile, and the NEXT `pop_next_card` wrongly takes
    // the "player-known" deterministic branch for what is now an ordinary
    // unknown middle segment.

    /// Build a `deferred_draw_order` state with `top_id` PINNED to
    /// physical draw-top and a 2-card heterogeneous middle behind it —
    /// the exact shape the physical-top consumers pop from.
    fn state_with_pinned_top_card(top_id: crate::cards::CardId) -> CombatState {
        let mut state = CombatState {
            rng: crate::dotnet_rng::Rng::new(0_i32),
            ..Default::default()
        };
        state.player.deferred_draw_order = true;
        let mk_card = |uid_n: u32, id: crate::cards::CardId| crate::cards::Card {
            uid: CardUid::new(uid_n).expect("non-zero"),
            card_id: id,
            cost: 1,
            card_type: crate::cards::CardType::Skill,
            target_type: crate::cards::TargetType::Self_,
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
        state.cards.push(mk_card(1, top_id));
        state
            .cards
            .push(mk_card(2, crate::cards::CardId::StrikeIronclad));
        state.cards.push(mk_card(3, crate::cards::CardId::Anger));
        for i in 1..=3u32 {
            state.player.draw.push(CardUid::new(i).expect("non-zero"));
        }
        cards::pin_top(&mut state.player, CardUid::new(1).expect("non-zero"));
        state
    }

    /// After a physical-top consumer pops the pinned card: (1) the pin must
    /// not survive it (no stale `pinned_top` entry), and (2) a subsequent
    /// `pop_next_card` over the remaining >=2-card heterogeneous middle must
    /// still consume RNG — proving no stale pin suppressed that chance node.
    fn assert_pin_cleared_and_next_draw_is_chance(state: &mut CombatState) {
        assert!(
            state.player.pinned_top.is_empty(),
            "the consumed card's pin must not survive it leaving the draw pile"
        );
        let before = state.run_rng.shuffle.counter();
        let _ = cards::pop_next_card(&mut state.player, &mut state.run_rng.shuffle);
        assert_eq!(
            state.run_rng.shuffle.counter(),
            before + 1,
            "a stale pin must not suppress the chance node for the next \
             (still-heterogeneous, still >=2-card) draw"
        );
    }

    #[test]
    fn an_auto_play_does_not_charge_void_form() {
        let mut state = state_with_pinned_top_card(crate::cards::CardId::DefendIronclad);
        let power_id = NonZeroU32::new(77).expect("non-zero");
        state.powers.push(crate::Power::new(
            power_id,
            crate::powers::PowerKind::VoidForm,
            2,
        ));
        state.player.powers.push(crate::PowerUid(power_id));
        assert_eq!(
            void_form_cards_played_this_turn(&state),
            0,
            "fresh VoidForm has spent no charges"
        );

        let played = auto_play_card_from_draw_top(&mut state, false);
        assert!(played, "the fixture auto-played a card");

        assert_eq!(
            state.count_player_cards_played_this_turn(None),
            1,
            "the auto-play lands in the History.CardPlaysFinished analogue"
        );
        assert_eq!(
            void_form_cards_played_this_turn(&state),
            0,
            "but it must NOT consume a VoidForm free card"
        );
    }

    #[test]
    fn void_form_tally_resets_at_the_owners_turn_start() {
        let mut state = state_for_turn_start(2, 0);
        let power_id = NonZeroU32::new(77).expect("non-zero");
        state.powers.push(crate::Power::new(
            power_id,
            crate::powers::PowerKind::VoidForm,
            2,
        ));
        state.player.powers.push(crate::PowerUid(power_id));
        bump_void_form_play_tally(&mut state);
        bump_void_form_play_tally(&mut state);
        assert_eq!(
            void_form_cards_played_this_turn(&state),
            2,
            "two plays charged"
        );

        start_player_turn(&mut state);

        assert_eq!(
            void_form_cards_played_this_turn(&state),
            0,
            "the owner's turn start restores every free card"
        );
    }

    #[test]
    fn auto_play_card_from_draw_top_unpins_stale_top_pin() {
        let mut state = state_with_pinned_top_card(crate::cards::CardId::DefendIronclad);
        let played = auto_play_card_from_draw_top(&mut state, false);
        assert!(played, "a card was auto-played (Havoc-style consume)");
        assert_pin_cleared_and_next_draw_is_chance(&mut state);
    }

    #[test]
    fn auto_play_n_from_draw_top_unpins_stale_top_pin() {
        let mut state = state_with_pinned_top_card(crate::cards::CardId::DefendIronclad);
        auto_play_n_from_draw_top(&mut state, 1, false);
        assert_pin_cleared_and_next_draw_is_chance(&mut state);
    }

    #[test]
    fn auto_play_i_am_invincible_from_draw_top_unpins_stale_top_pin() {
        let mut state = state_with_pinned_top_card(crate::cards::CardId::IAmInvincible);
        auto_play_i_am_invincible_from_draw_top(&mut state);
        assert!(
            !state
                .player
                .draw
                .contains(&CardUid::new(1).expect("non-zero")),
            "the IAmInvincible copy was auto-played off draw-top"
        );
        assert_pin_cleared_and_next_draw_is_chance(&mut state);
    }

    #[test]
    fn auto_play_collect_suspending_unpins_stale_top_pin() {
        let mut state = state_with_pinned_top_card(crate::cards::CardId::DefendIronclad);
        let ap = crate::PendingAutoplay {
            remaining: 1,
            collected: SmallVec::new(),
            force_exhaust: false,
        };
        let suspended = auto_play_collect_suspending(&mut state, ap);
        assert!(
            suspended.is_none(),
            "no Stratagem grid-select opened; the collect should complete"
        );
        assert_pin_cleared_and_next_draw_is_chance(&mut state);
    }

    // ── Top-of-draw consumers under BeliefDraw (GH #785) ───────────────
    //
    // Under `deferred_draw_order` the unknown middle is kept uid-sorted, so
    // its `draw[0]` is a fixed stand-in (the lowest uid). The consumers below
    // used to take that stand-in with no RNG read: no chance node, and a
    // biased card. They now resolve "the top card" as the chance event it is.

    /// Cards `ids[i]` get uid `i + 1`; the draw pile holds them in uid order
    /// (the canonical layout of an unpinned deferred pile), unpinned.
    fn state_with_draw_cards(ids: &[crate::cards::CardId], deferred: bool) -> CombatState {
        let mut state = CombatState {
            rng: crate::dotnet_rng::Rng::new(0_i32),
            ..Default::default()
        };
        state.player.deferred_draw_order = deferred;
        for (i, &id) in ids.iter().enumerate() {
            let uid = CardUid::new(u32::try_from(i + 1).expect("fits")).expect("non-zero");
            state.cards.push(crate::cards::Card {
                uid,
                card_id: id,
                cost: 1,
                card_type: crate::cards::CardType::Skill,
                target_type: crate::cards::TargetType::Self_,
                ..crate::cards::Card::pod_defaults()
            });
            state.player.draw.push(uid);
        }
        state
    }

    fn mixed_draw_ids() -> [crate::cards::CardId; 3] {
        [
            crate::cards::CardId::DefendIronclad,
            crate::cards::CardId::StrikeIronclad,
            crate::cards::CardId::Anger,
        ]
    }

    fn cuid(n: u32) -> CardUid {
        CardUid::new(n).expect("non-zero")
    }

    #[test]
    fn auto_play_waits_for_swift_draw_before_finishing() {
        use crate::card_effects::apply_power_to_creature;
        use crate::cards::{CardId, EnchantmentId};
        use crate::PowerKind;

        let mut state = state_with_draw_cards(&[CardId::DefendIronclad; 4], false);
        state.player.current_hp = 80;
        state.player.max_hp = 80;
        state.phase = CombatPhase::PlayerPlayPhase;
        let player = state.init_player_creature();
        state.spawn_enemy(crate::MonsterKind::Nibbit);
        apply_power_to_creature(&mut state, player, PowerKind::Stratagem, 1);
        state.cards[0].set_enchantment(EnchantmentId::Swift, 1);
        state.player.draw.truncate(1);
        state.player.discard.extend([cuid(2), cuid(3), cuid(4)]);

        assert!(auto_play_specific_card(&mut state, cuid(1), false));
        assert!(state.pending_choice.is_some());
        assert!(state.player.discard.is_empty());
        assert_eq!(state.combat_log.card_plays_finished_this_turn, 0);

        crate::resolve_choice_atomic_apply(&mut state, &[0]);
        assert_eq!(state.player.hand.len(), 2);
        assert_eq!(state.combat_log.card_plays_finished_this_turn, 1);
        assert_eq!(state.player.discard.as_slice(), &[cuid(1)]);
        assert!(state.pending_autoplay_resume.is_none());
    }

    #[test]
    fn swift_waits_for_stratagem_before_withering_presence() {
        use crate::card_effects::apply_power_to_creature;
        use crate::cards::{CardId, EnchantmentId};
        use crate::PowerKind;

        let mut state = state_with_draw_cards(&[CardId::DefendRegent; 4], false);
        state.player.current_hp = 80;
        state.player.max_hp = 80;
        state.player.energy = 1;
        state.phase = CombatPhase::PlayerPlayPhase;
        let player = state.init_player_creature();
        let enemy = state.spawn_enemy(crate::MonsterKind::Nibbit);
        apply_power_to_creature(&mut state, player, PowerKind::Stratagem, 1);
        apply_power_to_creature(&mut state, enemy, PowerKind::WitheringPresence, 1);
        state.cards[0].set_enchantment(EnchantmentId::Swift, 1);
        state.player.draw.clear();
        state.player.hand.push(cuid(1));
        state.player.discard.extend([cuid(2), cuid(3), cuid(4)]);

        assert_eq!(play_card(&mut state, 0, None), StepResult::PendingChoice);
        assert!(state.player.hand.is_empty());
        assert_eq!(state.combat_log.card_plays_finished_this_turn, 0);
        crate::resolve_choice_atomic_apply(&mut state, &[0]);
        assert_eq!(state.combat_log.card_plays_finished_this_turn, 1);
        assert_eq!(state.player.hand.len(), 3);
        let last = state.player.hand[2];
        assert_eq!(state.cards[last.get() as usize - 1].card_id, CardId::Wither);
        assert_eq!(state.player.discard.as_slice(), &[cuid(1)]);
    }

    /// Havoc (`auto_play_card_from_draw_top`) onto an unknown mixed middle:
    /// one shuffle-stream read (the search's chance node), and every card of
    /// the middle can be the one played — not always the lowest uid.
    #[test]
    fn havoc_auto_play_over_unknown_middle_is_a_chance_event() {
        let mut played = std::collections::BTreeSet::new();
        for seed in 0..64i32 {
            let mut state = state_with_draw_cards(&mixed_draw_ids(), true);
            state.run_rng.shuffle = crate::dotnet_rng::Rng::new(seed);
            let before = state.run_rng.shuffle.counter();
            assert!(auto_play_card_from_draw_top(&mut state, true));
            assert_eq!(
                state.run_rng.shuffle.counter(),
                before + 1,
                "seed {seed}: the top of a mixed unknown middle must consume RNG"
            );
            let gone: Vec<u32> = (1..=3)
                .filter(|&n| !state.player.draw.contains(&cuid(n)))
                .collect();
            assert_eq!(gone.len(), 1, "seed {seed}: exactly one card left draw");
            played.insert(gone[0]);
        }
        assert_eq!(
            played,
            std::collections::BTreeSet::from([1, 2, 3]),
            "every card of the unknown middle must be reachable as Havoc's card"
        );
    }

    /// A KNOWN top (Headbutt / Innate / Imbued pin) stays deterministic.
    #[test]
    fn havoc_auto_play_of_a_pinned_top_reads_no_rng() {
        let mut state = state_with_pinned_top_card(crate::cards::CardId::DefendIronclad);
        let before = state.run_rng.shuffle.counter();
        assert!(auto_play_card_from_draw_top(&mut state, true));
        assert_eq!(state.run_rng.shuffle.counter(), before);
        assert!(
            !state.player.draw.contains(&cuid(1)),
            "the pinned card was played"
        );
    }

    /// Cascade / Distilled Chaos (`auto_play_n_from_draw_top`): one chance
    /// event per collected card while the unknown middle has >=2 cards; the
    /// last card is forced.
    #[test]
    fn cascade_auto_play_reads_rng_per_uncertain_card() {
        let mut state = state_with_draw_cards(&mixed_draw_ids(), true);
        let before = state.run_rng.shuffle.counter();
        auto_play_n_from_draw_top(&mut state, 3, false);
        assert!(state.player.draw.is_empty());
        assert_eq!(
            state.run_rng.shuffle.counter(),
            before + 2,
            "3-card and 2-card middles are chance events; the 1-card one is forced"
        );
    }

    /// Mayhem's suspending collect path.
    #[test]
    fn mayhem_collect_over_unknown_middle_is_a_chance_event() {
        let mut state = state_with_draw_cards(&mixed_draw_ids(), true);
        let before = state.run_rng.shuffle.counter();
        let ap = crate::PendingAutoplay {
            remaining: 1,
            collected: SmallVec::new(),
            force_exhaust: false,
        };
        assert!(auto_play_collect_suspending(&mut state, ap).is_none());
        assert_eq!(state.run_rng.shuffle.counter(), before + 1);
        assert_eq!(state.player.draw.len(), 2);
    }

    /// The I Am Invincible peek runs at EVERY turn end. With no copy that
    /// could be on top it must not read RNG or pin anything — otherwise every
    /// deck would grow a spurious turn-end chance node.
    #[test]
    fn i_am_invincible_peek_without_a_candidate_is_inert() {
        let mut state = state_with_draw_cards(&mixed_draw_ids(), true);
        let before = state.clone();
        auto_play_i_am_invincible_from_draw_top(&mut state);
        assert_eq!(
            state, before,
            "no I Am Invincible in draw: nothing may change"
        );
    }

    /// An I Am Invincible in an unknown >=2-card middle: the peek is a chance
    /// event. Either the copy is on top and plays, or the sampled non-copy is
    /// PINNED on top (it is now known, and is what the next draw takes).
    #[test]
    fn i_am_invincible_peek_over_unknown_middle_is_a_chance_event() {
        let mut outcomes = std::collections::BTreeSet::new();
        for seed in 0..64i32 {
            let mut state = state_with_draw_cards(
                &[
                    crate::cards::CardId::IAmInvincible,
                    crate::cards::CardId::StrikeIronclad,
                    crate::cards::CardId::Anger,
                ],
                true,
            );
            state.run_rng.shuffle = crate::dotnet_rng::Rng::new(seed);
            let before = state.run_rng.shuffle.counter();
            auto_play_i_am_invincible_from_draw_top(&mut state);
            assert_eq!(
                state.run_rng.shuffle.counter(),
                before + 1,
                "seed {seed}: one peek read; the follow-up pop / re-peek read none"
            );
            let fired = !state.player.draw.contains(&cuid(1));
            if fired {
                assert!(state.player.pinned_top.is_empty(), "seed {seed}");
                assert_eq!(state.player.draw.as_slice(), &[cuid(2), cuid(3)]);
            } else {
                let top = state.player.draw[0];
                assert_ne!(top, cuid(1), "seed {seed}");
                assert_eq!(state.player.pinned_top.as_slice(), &[top], "seed {seed}");
                // The next draw takes exactly the peeked card, RNG-free.
                let at = state.run_rng.shuffle.counter();
                assert_eq!(
                    cards::pop_next_card(&mut state.player, &mut state.run_rng.shuffle),
                    top
                );
                assert_eq!(state.run_rng.shuffle.counter(), at, "seed {seed}");
            }
            outcomes.insert(fired);
        }
        assert_eq!(outcomes, std::collections::BTreeSet::from([false, true]));
    }

    /// Clairvoyant mode (every parity / fixture state) must be byte-identical
    /// to the raw `draw.remove(0)` + `unpin` pop each consumer used to
    /// hand-write: same card, same pile, no RNG read. Compared as WHOLE
    /// states against a reference built from the legacy pop.
    #[test]
    fn clairvoyant_top_of_draw_consumers_are_byte_identical_to_the_legacy_pop() {
        // A materialized (non-sorted) pile with a Headbutt-style pinned top.
        let mk = |ids: &[crate::cards::CardId]| {
            let mut s = state_with_draw_cards(ids, false);
            s.player.draw.reverse();
            let top = s.player.draw[0];
            cards::pin_top(&mut s.player, top);
            s
        };
        let legacy_pop = |s: &mut CombatState| {
            let uid = s.player.draw.remove(0);
            cards::unpin(&mut s.player, uid);
            s.player.play.push(uid);
            uid
        };

        // Havoc.
        let mut new = mk(&mixed_draw_ids());
        let mut old = new.clone();
        assert!(auto_play_card_from_draw_top(&mut new, true));
        let uid = legacy_pop(&mut old);
        resolve_auto_played_card(&mut old, uid, true);
        assert_eq!(new, old, "Havoc");

        // Cascade for 2: collect both, then play in order.
        let mut new = mk(&mixed_draw_ids());
        let mut old = new.clone();
        auto_play_n_from_draw_top(&mut new, 2, false);
        let mut collected = Vec::new();
        for _ in 0..2 {
            let uid = legacy_pop(&mut old);
            if let Some(c) = old.cards.get_mut(uid.0.get() as usize - 1) {
                c.set_combat_var(crate::cards::VarKey::PendingBatchAutoPlay, 1);
            }
            collected.push(uid);
        }
        for uid in collected {
            resolve_auto_played_card(&mut old, uid, false);
        }
        assert_eq!(new, old, "Cascade");

        // I Am Invincible on top plays; the next card is not one, so it stops.
        let mut new = mk(&[
            crate::cards::CardId::Anger,
            crate::cards::CardId::StrikeIronclad,
            crate::cards::CardId::IAmInvincible,
        ]);
        let mut old = new.clone();
        auto_play_i_am_invincible_from_draw_top(&mut new);
        let uid = legacy_pop(&mut old);
        resolve_auto_played_card(&mut old, uid, false);
        assert_eq!(new, old, "I Am Invincible on top");

        // I Am Invincible below the top: the peek reads draw[0] and stops.
        let mut new = mk(&[
            crate::cards::CardId::Anger,
            crate::cards::CardId::IAmInvincible,
            crate::cards::CardId::StrikeIronclad,
        ]);
        let old = new.clone();
        auto_play_i_am_invincible_from_draw_top(&mut new);
        assert_eq!(new, old, "I Am Invincible below the top");
    }


    /// The #894 rider body verbatim (472df7fd2,
    /// `auto_play_i_am_invincible_from_draw_top`): the reference the
    /// clairvoyant path must reproduce byte for byte.
    fn i_am_invincible_rider_894(state: &mut CombatState) {
        let listeners: SmallVec<[CardUid; 4]> = state
            .player
            .hand
            .iter()
            .chain(state.player.draw.iter())
            .chain(state.player.discard.iter())
            .chain(state.player.exhaust.iter())
            .chain(state.player.play.iter())
            .copied()
            .filter(|uid| {
                let idx = uid.0.get() as usize - 1;
                state
                    .cards
                    .get(idx)
                    .is_some_and(|c| c.card_id == cards::CardId::IAmInvincible)
            })
            .collect();
        for uid in listeners {
            if state.is_over {
                return;
            }
            if state.player.draw.first() != Some(&uid) {
                continue;
            }
            state.player.draw.remove(0);
            cards::unpin(&mut state.player, uid);
            state.player.play.push(uid);
            resolve_auto_played_card(state, uid, false);
            if !state.is_over {
                check_for_empty_hand(state);
            }
        }
    }

    /// Outside BeliefDraw (clairvoyant search, real-deck play, parity) the
    /// merged rider is #894's loop: same whole state, no RNG read, nothing
    /// handed back to drop. Covers a lone copy, stacked copies, a copy under a
    /// non-copy, copies in hand / discard / exhaust next to one on top, a
    /// Headbutt-pinned copy, and an empty draw pile.
    #[test]
    fn i_am_invincible_clairvoyant_rider_is_the_894_loop() {
        use crate::cards::CardId::{Anger, IAmInvincible, StrikeIronclad};
        // (name, draw ids in physical order = uid order, uids moved to hand,
        // uids moved to discard, uids moved to exhaust, pin uid 1 on top)
        let cases: [(
            &str,
            Vec<crate::cards::CardId>,
            &[u32],
            &[u32],
            &[u32],
            bool,
        ); 7] = [
            (
                "lone copy on top",
                vec![IAmInvincible, StrikeIronclad, Anger],
                &[],
                &[],
                &[],
                false,
            ),
            (
                "two stacked copies",
                vec![IAmInvincible, IAmInvincible, StrikeIronclad],
                &[],
                &[],
                &[],
                false,
            ),
            (
                "copy under a non-copy",
                vec![StrikeIronclad, IAmInvincible, Anger],
                &[],
                &[],
                &[],
                false,
            ),
            (
                "copy, non-copy, copy",
                vec![IAmInvincible, StrikeIronclad, IAmInvincible],
                &[],
                &[],
                &[],
                false,
            ),
            (
                "copies in hand, discard and exhaust",
                vec![
                    IAmInvincible,
                    StrikeIronclad,
                    IAmInvincible,
                    IAmInvincible,
                    IAmInvincible,
                    Anger,
                ],
                &[3],
                &[4],
                &[5],
                false,
            ),
            (
                "pinned copy over a copy",
                vec![IAmInvincible, IAmInvincible, Anger],
                &[],
                &[],
                &[],
                true,
            ),
            (
                "empty draw pile",
                vec![IAmInvincible],
                &[],
                &[1],
                &[],
                false,
            ),
        ];
        for (what, ids, hand, discard, exhaust, pin) in cases {
            let mut new = state_with_draw_cards(&ids, false);
            for (pile, uids) in [(0, hand), (1, discard), (2, exhaust)] {
                for &n in uids {
                    new.player.draw.retain(|u| *u != cuid(n));
                    match pile {
                        0 => new.player.hand.push(cuid(n)),
                        1 => new.player.discard.push(cuid(n)),
                        _ => new.player.exhaust.push(cuid(n)),
                    }
                }
            }
            if pin {
                cards::pin_top(&mut new.player, cuid(1));
            }
            let mut old = new.clone();
            let fp = new.run_rng.combat_counter_fingerprint();
            let sampled = auto_play_i_am_invincible_from_draw_top(&mut new);
            i_am_invincible_rider_894(&mut old);
            assert_eq!(sampled, None, "{what}: nothing to drop outside BeliefDraw");
            assert_eq!(new, old, "{what}: the merged rider is #894's loop");
            assert_eq!(
                new.run_rng.combat_counter_fingerprint(),
                fp,
                "{what}: no RNG read"
            );
        }
    }

    #[test]
    fn i_am_invincible_belief_draw_walks_unknown_middle_copies_top_down() {
        use crate::cards::CardId::{Anger, IAmInvincible};
        let mut orders = std::collections::BTreeSet::new();
        for seed in 0..128i32 {
            let mut state = state_with_draw_cards(&[IAmInvincible, IAmInvincible, Anger], true);
            state.run_rng.shuffle = crate::dotnet_rng::Rng::new(seed);
            let before = state.run_rng.shuffle.counter();
            let sampled = auto_play_i_am_invincible_from_draw_top(&mut state);
            let played: Vec<u32> = state
                .player
                .discard
                .iter()
                .map(|u| u.get())
                .filter(|&n| n <= 2)
                .collect();
            for n in [1u32, 2] {
                assert_eq!(
                    played.contains(&n),
                    !state.player.draw.contains(&cuid(n)),
                    "seed {seed}: copy {n} left the draw pile iff it played"
                );
            }
            // Reads: one per sampled top. With both copies played the last
            // top (a one-card middle) is known.
            let reads = state.run_rng.shuffle.counter() - before;
            let expected_reads = match played.len() {
                0 | 1 => played.len() + 1,
                _ => 2,
            };
            assert_eq!(reads as usize, expected_reads, "seed {seed}: {played:?}");
            // A miss after a sample hands back the sampled, pinned top.
            if played.len() < 2 {
                let top = state.player.draw[0];
                assert_eq!(sampled, Some(top), "seed {seed}");
                assert_eq!(state.player.pinned_top.as_slice(), &[top], "seed {seed}");
            } else {
                assert_eq!(sampled, None, "seed {seed}: the last top was known");
                assert!(state.player.pinned_top.is_empty(), "seed {seed}");
            }
            orders.insert(played);
        }
        assert!(
            orders.contains(&vec![2, 1]),
            "the higher-uid copy on top, then the lower-uid copy beneath it: {orders:?}"
        );
        for o in [vec![], vec![1], vec![2], vec![1, 2]] {
            assert!(orders.contains(&o), "{o:?} reachable: {orders:?}");
        }
    }

    /// An end-of-turn state with `ids` as a canonical (BeliefDraw) draw pile,
    /// uids 1..=n, an empty hand, a live enemy, in the play phase.
    fn belief_draw_end_turn_state(ids: &[crate::cards::CardId]) -> CombatState {
        let mut state = state_for_end_turn_phase_one(0);
        let draw_only = state_with_draw_cards(ids, true);
        state.cards = draw_only.cards;
        state.player.draw = draw_only.player.draw;
        state.player.deferred_draw_order = true;
        state
    }

    /// The honesty half of the merge. #894 runs the rider ahead of
    /// `BeforeTurnEnd`, `DoTurnEnd`, `BeforeFlush` and the enemy turn, each of
    /// which can surface a choice; a sampled miss left pinned there would show
    /// a decision node the hidden top card. Control: the bare rider does leave
    /// the sampled card pinned, and which card it is depends on the shuffle
    /// stream (the leak). Through the real call site the pin is gone: after
    /// phase one every miss is ONE state (the canonical pile, no pin), and so
    /// is every hit — whatever card was sampled on top.
    #[test]
    fn i_am_invincible_belief_draw_miss_is_dropped_before_the_turn_end_chain() {
        use crate::cards::CardId::{Anger, DefendIronclad, IAmInvincible, StrikeIronclad};
        let ids = [IAmInvincible, StrikeIronclad, Anger, DefendIronclad];
        let mut leaked = std::collections::BTreeSet::new();
        let mut by_outcome: [Option<CombatState>; 2] = [None, None];
        for seed in 0..64i32 {
            let mut bare = belief_draw_end_turn_state(&ids);
            bare.run_rng.shuffle = crate::dotnet_rng::Rng::new(seed);
            if let Some(pin) = auto_play_i_am_invincible_from_draw_top(&mut bare) {
                assert_eq!(bare.player.pinned_top.as_slice(), &[pin], "seed {seed}");
                leaked.insert(pin.get());
            }

            let mut state = belief_draw_end_turn_state(&ids);
            state.run_rng.shuffle = crate::dotnet_rng::Rng::new(seed);
            assert_eq!(end_player_turn_phase_one(&mut state), StepResult::Advanced);
            let fired = !state.player.draw.contains(&cuid(1));
            assert!(
                state.player.pinned_top.is_empty(),
                "seed {seed}: no pin survives"
            );
            let expected: Vec<CardUid> = (if fired { 2..=4 } else { 1..=4 }).map(cuid).collect();
            assert_eq!(
                state.player.draw.to_vec(),
                expected,
                "seed {seed}: canonical pile"
            );
            // Only the RNG cursor may differ between outcomes of one kind.
            state.run_rng.shuffle = crate::dotnet_rng::Rng::new(0);
            let i = usize::from(fired);
            if let Some(first) = &by_outcome[i] {
                assert_eq!(&state, first, "seed {seed}: fired={fired}");
            } else {
                by_outcome[i] = Some(state);
            }
        }
        assert!(
            leaked.len() >= 2,
            "control: the bare rider pins a hidden top that varies: {leaked:?}"
        );
        assert!(
            by_outcome.iter().all(Option::is_some),
            "both the hit and the miss were reached"
        );
    }

    /// Combat-log placeholder is reset on entry. At this pin
    /// `TurnEvents` is `{ _placeholder: () }` so the structural
    /// reset is a no-op against the default value, but the
    /// assignment locks the Python clear at combat.py:674-678
    /// against future Phase-6 list expansion.
    #[test]
    fn turn_start_clears_combat_log() {
        let mut state = state_for_turn_start(2, 0);
        // Pre-populate (placeholder POD; once Phase 6 lands the
        // real list types, this test extends to push real events).
        state.combat_log = crate::TurnEvents::default();

        start_player_turn(&mut state);

        assert_eq!(state.combat_log, crate::TurnEvents::default());
    }

    /// Bead `sts2-rs-l2nz`: a `pending_choice` live on entry to
    /// `start_player_turn` (or one opened by a
    /// `before_side_turn_start` listener) defers the rest of
    /// turn-setup. The function returns
    /// [`StepResult::PendingChoice`] and sets
    /// `pending_turn_setup_resume = true`; block / energy / draw
    /// are NOT applied. Resolution via `apply(ResolveChoice ...)`
    /// runs the deferred body.
    #[test]
    fn turn_start_defers_on_pending_choice_then_resumes() {
        use crate::{apply, Action};
        use smallvec::SmallVec;

        let mut state = state_for_turn_start(1, 0);
        let block_before = state.player.block;
        let energy_before = state.player.energy;
        let hand_before = state.player.hand.len();
        state.pending_choice = Some(crate::PendingChoice {
            kind: crate::ChoiceKind::PutBack,
            options: Vec::new(),
            min_select: 0,
            max_select: 0,
            can_skip: true,
            post_effect: None,
            picked: SmallVec::new(),
        });

        let result = start_player_turn(&mut state);
        assert_eq!(result, StepResult::PendingChoice);
        assert!(state.pending_turn_setup_resume);
        assert!(state.pending_choice.is_some());
        // Setup body (steps 5-11) deferred.
        assert_eq!(state.player.block, block_before);
        assert_eq!(state.player.energy, energy_before);
        assert_eq!(state.player.hand.len(), hand_before);

        // Resolving the choice (skip with empty selection) must run
        // the deferred body and clear the resume flag.
        let _ = apply(
            &mut state,
            Action::ResolveChoice {
                selection: SmallVec::new(),
            },
        );
        assert!(state.pending_choice.is_none());
        assert!(!state.pending_turn_setup_resume);
        assert_eq!(state.phase, crate::CombatPhase::PlayerPlayPhase);
    }

    /// Determinism: same seed + same input state -> same final state.
    /// Locks the Python's deterministic-given-seed guarantee at the
    /// turn-start boundary (no shuffle is invoked when draw pile is
    /// non-empty, so RNG isn't actually consumed at this pin; the
    /// test still asserts byte-equality across two runs).
    #[test]
    fn turn_start_is_deterministic_given_seed() {
        let mut a = state_for_turn_start(2, 6);
        a.player.block = 5;
        let mut b = a.clone();

        start_player_turn(&mut a);
        start_player_turn(&mut b);

        assert_eq!(a.player.energy, b.player.energy);
        assert_eq!(a.player.max_energy, b.player.max_energy);
        assert_eq!(a.player.block, b.player.block);
        assert_eq!(a.player.hand, b.player.hand);
        assert_eq!(a.player.draw, b.player.draw);
        assert_eq!(a.phase, b.phase);
    }

    // ── P3-3 (sts2-rs-2ch) end_player_turn_phase_one + phase_two ────────

    /// Build a `CombatState` ready to invoke `end_player_turn_phase_one`.
    /// Phase is set to `PlayerPlayPhase`, RNG seeded for determinism.
    /// `hand_n` cards are pushed into the hand pile with sequential UIDs
    /// (`1..=hand_n`) so flush-order assertions can observe Python's
    /// pile order.
    fn state_for_end_turn_phase_one(hand_n: u32) -> CombatState {
        let mut state = CombatState {
            rng: crate::dotnet_rng::Rng::new(0_i32),
            ..Default::default()
        };
        state.phase = CombatPhase::PlayerPlayPhase;
        state.round = 1;
        state.player.current_hp = 70;
        state.player.max_hp = 70;
        let enemy_id = NonZeroU32::new(900).expect("nz");
        state.creatures.push(Creature {
            id: enemy_id,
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
        state.enemy_uids.push(CreatureUid(enemy_id));
        for i in 1..=hand_n {
            state.player.hand.push(CardUid::new(i).expect("non-zero"));
        }
        state
    }

    /// Build a `CombatState` already in `PlayerEndTurnPhaseOne`, ready
    /// for `end_player_turn_phase_two`.
    fn state_for_end_turn_phase_two(hand_n: u32) -> CombatState {
        let mut state = state_for_end_turn_phase_one(hand_n);
        state.phase = CombatPhase::PlayerEndTurnPhaseOne;
        state
    }

    /// `end_player_turn_phase_one` advances `PlayerPlayPhase` ->
    /// `PlayerEndTurnPhaseOne` and returns `Advanced`. Mirrors the
    /// `before_turn_end` head of Python's `end_player_turn`
    /// (combat.py:937-948).
    ///
    /// **Phase 6+ test extension**: once a `PowerKind` overrides
    /// `before_turn_end` (e.g. a future buff that fires at end-turn),
    /// this test extends to assert the side effect is observed
    /// exactly once.
    #[test]
    fn end_turn_phase_one_advances_phase() {
        let mut state = state_for_end_turn_phase_one(0);

        let result = end_player_turn_phase_one(&mut state);

        assert_eq!(result, StepResult::Advanced);
        assert_eq!(state.phase, CombatPhase::PlayerEndTurnPhaseOne);
    }

    /// `end_player_turn_phase_one` does not mutate hand / discard
    /// piles — that's `phase_two`'s territory. Locks the partition.
    #[test]
    fn end_turn_phase_one_leaves_piles_untouched() {
        let mut state = state_for_end_turn_phase_one(5);

        end_player_turn_phase_one(&mut state);

        assert_eq!(state.player.hand.len(), 5);
        assert_eq!(state.player.discard.len(), 0);
        assert_eq!(state.player.exhaust.len(), 0);
    }

    /// `is_over=true` short-circuits `phase_one` to `CombatWon` /
    /// `CombatLost` without firing `before_turn_end` or advancing
    /// phase. Mirrors Python's `if self.is_over: return` at
    /// combat.py:941-942.
    #[test]
    fn end_turn_phase_one_short_circuits_when_combat_over_won() {
        let mut state = state_for_end_turn_phase_one(3);
        state.is_over = true;
        state.player_won = true;

        let result = end_player_turn_phase_one(&mut state);

        assert_eq!(result, StepResult::CombatWon);
        // Phase unchanged.
        assert_eq!(state.phase, CombatPhase::PlayerPlayPhase);
        // Hand untouched.
        assert_eq!(state.player.hand.len(), 3);
    }

    #[test]
    fn end_turn_phase_one_short_circuits_when_combat_over_lost() {
        let mut state = state_for_end_turn_phase_one(3);
        state.is_over = true;
        state.player_won = false;

        let result = end_player_turn_phase_one(&mut state);

        assert_eq!(result, StepResult::CombatLost);
        assert_eq!(state.phase, CombatPhase::PlayerPlayPhase);
    }

    #[test]
    fn debt_gold_loss_resolves_when_orb_passive_kills_last_enemy() {
        use crate::cards::Card;

        // Phase-one state: one enemy at 3 HP (a Lightning passive deals
        // `3 + focus` = 3 with no Focus, exactly lethal).
        let mut state = state_for_end_turn_phase_one(1);
        let enemy_uid = state.enemy_uids[0];
        {
            let enemy = state
                .creatures
                .iter_mut()
                .find(|c| c.id == enemy_uid.0)
                .expect("enemy present");
            enemy.current_hp = 3;
            enemy.max_hp = 3;
        }

        // A channeled Lightning orb (Cracked-Core analogue).
        state.player.orbs = crate::orbs::OrbSlots::with_default_capacity();
        state.player.orbs.channel(crate::orbs::Orb::Lightning);

        // DEBT in hand (uid 1, with a matching `state.cards` entry so the
        // turn-end-in-hand filter resolves the card_id).
        let debt_uid = crate::CardUid::new(1).expect("non-zero");
        state.cards.push(Card {
            uid: debt_uid,
            card_id: crate::cards::CardId::Debt,
            cost: 0,
            card_type: crate::cards::CardType::Curse,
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
        });

        // Pre-turn-end gold (cf. A9P139: 89 before the loss).
        state.gold = 89;

        // Phase one: the orb passive zaps the last enemy dead, but with the
        // Step-3.6 re-check removed it must NOT flip `is_over` here.
        let r1 = end_player_turn_phase_one(&mut state);
        assert_eq!(
            r1,
            StepResult::Advanced,
            "phase_one must advance, not end combat at the orb passive"
        );
        assert!(
            !state.is_over,
            "combat must not be marked over inside phase_one"
        );
        assert_eq!(state.phase, CombatPhase::PlayerEndTurnPhaseOne);
        // The enemy is dead (HP clamped to 0) from the Lightning zap.
        let enemy_hp = state
            .creatures
            .iter()
            .find(|c| c.id == enemy_uid.0)
            .map_or(0, |c| c.current_hp);
        assert_eq!(
            enemy_hp, 0,
            "Lightning passive should have killed the enemy"
        );

        // Phase two: DEBT resolves (gold -= min(10, gold)) BEFORE the
        // flush_tail win check, then combat ends Won.
        let r2 = end_player_turn_phase_two(&mut state);
        assert_eq!(
            r2,
            StepResult::CombatWon,
            "combat must end Won after the turn-end resolves"
        );
        assert_eq!(
            state.gold, 79,
            "DEBT must lose 10 gold even on the orb-kill turn (89 -> 79)"
        );
    }

    /// `end_player_turn_phase_two` flushes every hand card to discard
    /// when `dispatch_should_flush` returns true (the Phase-2 default
    /// — relic-only chain, no listener overrides at this pin).
    /// Mirrors combat.py:1039-1043.
    ///
    /// **Phase 6+ test extension**: once Runic Pyramid (or another
    /// Relic that overrides `should_flush`) lands, this test pairs
    /// with a `keeps_hand_when_should_flush_returns_false` test.
    #[test]
    fn end_turn_phase_two_flushes_hand_to_discard() {
        let mut state = state_for_end_turn_phase_two(4);

        let result = end_player_turn_phase_two(&mut state);

        assert_eq!(result, StepResult::Advanced);
        assert_eq!(state.player.hand.len(), 0, "hand flushed");
        assert_eq!(state.player.discard.len(), 4, "all 4 cards in discard");
        // Discard order preserves the original hand order: combat.py
        // appends in iteration order, which is the SmallVec's natural
        // forward iteration.
        let discard_uids: Vec<u32> = state.player.discard.iter().map(|u| u.get()).collect();
        assert_eq!(discard_uids, vec![1, 2, 3, 4]);
        // Exhaust pile remains empty — no ethereal cards in the
        // Phase-3 starter deck.
        assert_eq!(state.player.exhaust.len(), 0);
    }

    #[test]
    fn f_g_retain_hand_retains_whole_hand_and_decrements() {
        use std::num::NonZeroU32;

        let mut state = state_for_end_turn_phase_two(3);
        let pid = NonZeroU32::new(1).expect("nz");
        state.powers.push(crate::Power {
            id: pid,
            kind: crate::PowerKind::RetainHand,
            amount: 2,
            counter: 0,
            applier: None,
            skip_next_tick: false,
        });
        state.player.powers.push(crate::PowerUid(pid));

        let result = end_player_turn_phase_two(&mut state);

        assert_eq!(result, StepResult::Advanced);
        assert_eq!(
            state.player.hand.len(),
            3,
            "whole hand retained while RetainHand is active"
        );
        assert_eq!(state.player.discard.len(), 0, "nothing flushed");
        let amt = state
            .powers
            .iter()
            .find(|p| p.kind == crate::PowerKind::RetainHand)
            .map(|p| p.amount);
        assert_eq!(amt, Some(1), "RetainHand decremented 2 -> 1 at turn end");
    }

    #[test]
    fn consuming_shadow_and_lethal_doom_resolve_in_power_order() {
        use crate::PowerKind::{ConsumingShadow, Doom};

        // The Dark orb grows to 12 before the turn-end powers resolve.
        for (powers, enemy_hp, expected) in [
            ([ConsumingShadow, Doom], 12, StepResult::CombatWon),
            ([Doom, ConsumingShadow], 12, StepResult::CombatLost),
            ([ConsumingShadow, Doom], 13, StepResult::CombatLost),
        ] {
            let mut state = state_for_end_turn_phase_one(0);
            state.game_version = crate::GameVersion::V0_111_0;
            state.creatures[0].current_hp = enemy_hp;
            state.player.current_hp = 3;
            let player = state.init_player_creature();
            state.player.orbs = crate::orbs::OrbSlots::with_capacity(1);
            state.player.orbs.channel(crate::orbs::Orb::dark());
            for kind in powers {
                let amount = if kind == Doom { 3 } else { 1 };
                crate::card_effects::apply_power_to_creature(&mut state, player, kind, amount);
            }

            assert_eq!(
                end_turn_dispatch(&mut state),
                expected,
                "{powers:?}, {enemy_hp} HP"
            );
            assert_eq!(state.player.current_hp, if state.player_won { 3 } else { 0 });
        }
    }

    #[test]
    fn consuming_shadow_power_evokes_last_orb_at_turn_end() {
        use std::num::NonZeroU32;
        let mut state = state_for_end_turn_phase_two(2);
        state.player.character = Some(crate::potions::CharacterId::Defect);
        // One fresh Dark orb in a 3-slot belt (evoke value = stored(0) + 6).
        state.player.orbs = crate::orbs::OrbSlots::with_capacity(3);
        state.player.orbs.channel(crate::orbs::Orb::dark());
        let pid = NonZeroU32::new(7).expect("nz");
        state.powers.push(crate::Power {
            id: pid,
            kind: crate::PowerKind::ConsumingShadow,
            amount: 1,
            counter: 0,
            applier: None,
            skip_next_tick: false,
        });
        state.player.powers.push(crate::PowerUid(pid));

        let enemy = state.enemy_uids[0];
        let hp_of = |st: &CombatState, u: CreatureUid| -> i32 {
            st.creatures
                .iter()
                .find(|c| c.id == u.0)
                .map(|c| c.current_hp)
                .expect("enemy")
        };
        let hp_before = hp_of(&state, enemy);

        let result = end_player_turn_phase_two(&mut state);
        assert_eq!(result, StepResult::Advanced);

        let hp_after = hp_of(&state, enemy);
        assert_eq!(
            hp_before - hp_after,
            6,
            "ConsumingShadow(1) should evoke the Dark orb for 6 at turn end",
        );
        assert_eq!(
            state
                .player
                .orbs
                .slots
                .iter()
                .filter(|o| !o.is_empty())
                .count(),
            0,
            "the evoked orb is consumed",
        );
        // The power persists (Counter buff, no self-removal/decrement).
        assert_eq!(
            state.player_power_amount(crate::PowerKind::ConsumingShadow),
            1,
            "ConsumingShadow persists across turn end",
        );
    }

    fn state_with_player_buffer(amount: i32) -> CombatState {
        use std::num::NonZeroU32;
        let mut state = CombatState::default();
        state.player.current_hp = 50;
        state.player.max_hp = 50;
        let pid = NonZeroU32::new(1).expect("nz");
        state.powers.push(crate::Power {
            id: pid,
            kind: crate::PowerKind::Buffer,
            amount,
            counter: 0,
            applier: None,
            skip_next_tick: false,
        });
        state.player.powers.push(crate::PowerUid(pid));
        state
    }

    #[test]
    fn buffer_absorbs_hp_loss_and_is_consumed() {
        let mut state = state_with_player_buffer(1);

        let _ = apply_damage_to_player(
            &mut state,
            CreatureRef::Enemy(CreatureUid::new(2).unwrap()),
            10,
            ValueProps::MOVE,
            None,
        );

        assert_eq!(
            state.player.current_hp, 50,
            "Buffer absorbed all 10 HP loss"
        );
        assert_eq!(
            state.player_power_amount(crate::PowerKind::Buffer),
            0,
            "Buffer 1 -> 0 (consumed + removed) after one absorbed hit",
        );
    }

    #[test]
    fn reflect_power_reflects_blocked_powered_damage_to_dealer() {
        use std::num::NonZeroU32;
        let mut state = CombatState::default();
        state.player.current_hp = 50;
        state.player.max_hp = 50;
        state.player.block = 10;
        let pid = NonZeroU32::new(1).expect("nz");
        state.powers.push(crate::Power {
            id: pid,
            kind: crate::PowerKind::Reflect,
            amount: 1,
            counter: 0,
            applier: None,
            skip_next_tick: false,
        });
        state.player.powers.push(crate::PowerUid(pid));
        let eid = NonZeroU32::new(2).expect("nz");
        state.creatures.push(crate::Creature {
            id: eid,
            current_hp: 30,
            max_hp: 30,
            block: 0,
            powers: smallvec::SmallVec::new(),
            species: Some(crate::MonsterKind::Nibbit),
            intent: None,
            intent_history: crate::IntentHistory::default(),
            monster_id: crate::MonsterId("Nibbit"),
            ai: None,
        });
        state.enemy_uids.push(crate::CreatureUid(eid));

        // Powered attack of 6 fully absorbed by 10 block → blocked = 6.
        let _ = apply_damage_to_player(
            &mut state,
            CreatureRef::Enemy(CreatureUid::new(2).unwrap()),
            6,
            ValueProps::MOVE,
            None,
        );
        assert_eq!(state.player.current_hp, 50, "all 6 absorbed by block");
        assert_eq!(
            state.creatures[0].current_hp, 24,
            "Reflect deals the blocked 6 back to the dealer"
        );

        // An UNPOWERED hit does NOT reflect (gate: props.is_powered()).
        state.player.block = 10;
        let _ = apply_damage_to_player(
            &mut state,
            CreatureRef::Enemy(CreatureUid::new(2).unwrap()),
            4,
            ValueProps::UNPOWERED,
            None,
        );
        assert_eq!(
            state.creatures[0].current_hp, 24,
            "unpowered blocked hit does not reflect"
        );
    }

    #[test]
    fn buffer_two_stacks_decrements_one_per_hit() {
        let mut state = state_with_player_buffer(2);
        let dealer = CreatureRef::Enemy(CreatureUid::new(2).unwrap());

        let _ = apply_damage_to_player(&mut state, dealer, 10, ValueProps::MOVE, None);

        assert_eq!(state.player.current_hp, 50, "first hit fully absorbed");
        assert_eq!(
            state.player_power_amount(crate::PowerKind::Buffer),
            1,
            "Buffer 2 -> 1 after one absorbed hit",
        );
    }

    #[test]
    fn buffer_not_consumed_when_block_absorbs_fully() {
        let mut state = state_with_player_buffer(1);
        state.player.block = 20;

        let _ = apply_damage_to_player(
            &mut state,
            CreatureRef::Enemy(CreatureUid::new(2).unwrap()),
            10,
            ValueProps::MOVE,
            None,
        );

        assert_eq!(state.player.current_hp, 50);
        assert_eq!(state.player.block, 10, "block absorbed 10 of 20");
        assert_eq!(
            state.player_power_amount(crate::PowerKind::Buffer),
            1,
            "Buffer stack preserved when block fully absorbs the hit",
        );
    }

    #[test]
    fn retained_flatten_loses_osty_discount_before_enemy_turn() {
        let mut state = state_for_end_turn_phase_two(1);
        let uid = state.player.hand[0];
        state.cards.push(crate::cards::Card {
            uid,
            card_id: cards::CardId::Flatten,
            cost: 2,
            keyword_override: Some(cards::KeywordOverride::RETAIN),
            ..crate::cards::Card::pod_defaults()
        });
        state.combat_log.osty_attacks_this_turn = 1;
        assert_eq!(hooks::effective_card_cost(&state, uid), 0);

        assert_eq!(end_player_turn_phase_two(&mut state), StepResult::Advanced);
        assert_eq!(state.phase, CombatPhase::EnemyTurnStart);
        assert_eq!(state.player.hand.as_slice(), &[uid]);
        assert_eq!(hooks::effective_card_cost(&state, uid), 2);
    }

    #[test]
    fn end_turn_phase_two_keeps_retain_keyword_card_in_hand() {
        let mut state = CombatState {
            rng: crate::dotnet_rng::Rng::new(0_i32),
            ..Default::default()
        };
        state.phase = CombatPhase::PlayerEndTurnPhaseOne;
        state.round = 1;
        // Three cards in hand: uid 2 carries the RETAIN keyword override,
        // uids 1 and 3 are plain and should flush.
        for i in 1..=3u32 {
            let uid = CardUid::new(i).expect("non-zero");
            let keyword_override = (i == 2).then_some(crate::cards::KeywordOverride::RETAIN);
            state.cards.push(crate::cards::Card {
                uid,
                card_id: crate::cards::CardId::StrikeIronclad,
                cost: 1,
                card_type: crate::cards::CardType::Attack,
                target_type: crate::cards::TargetType::Enemy,
                upgraded: false,
                base_damage: 6,
                base_block: 0,
                combat_vars: crate::cards::CombatVars::new(),
                enchantments: crate::cards::CardEnchantments::new(),
                tags: crate::cards::CardTags::NONE,
                energy_spent: 0,
                base_replay_count: 0,
                keyword_override,
                affliction: None,
            });
            state.player.hand.push(uid);
        }

        let result = end_player_turn_phase_two(&mut state);

        assert_eq!(result, StepResult::Advanced);
        let hand_uids: Vec<u32> = state.player.hand.iter().map(|u| u.get()).collect();
        assert_eq!(hand_uids, vec![2], "only the Retain card stays in hand");
        let discard_uids: Vec<u32> = state.player.discard.iter().map(|u| u.get()).collect();
        assert_eq!(discard_uids, vec![1, 3], "the two plain cards flush");
        assert_eq!(state.player.exhaust.len(), 0, "no ethereal cards");
    }

    #[test]
    fn end_turn_phase_two_hex_expels_all_hand_cards_to_exhaust() {
        use std::num::NonZeroU32;

        let mut state = CombatState {
            rng: crate::dotnet_rng::Rng::new(0_i32),
            ..Default::default()
        };
        state.phase = CombatPhase::PlayerEndTurnPhaseOne;
        state.round = 1;
        // Two plain (non-ethereal) Strike cards in hand.
        for i in 1..=2u32 {
            let uid = CardUid::new(i).expect("non-zero");
            state.cards.push(crate::cards::Card {
                uid,
                card_id: crate::cards::CardId::StrikeIronclad,
                cost: 1,
                card_type: crate::cards::CardType::Attack,
                target_type: crate::cards::TargetType::Enemy,
                upgraded: false,
                base_damage: 6,
                base_block: 0,
                combat_vars: crate::cards::CombatVars::new(),
                enchantments: crate::cards::CardEnchantments::new(),
                tags: crate::cards::CardTags::NONE,
                energy_spent: 0,
                base_replay_count: 0,
                keyword_override: None,
                affliction: None,
            });
            state.player.hand.push(uid);
        }
        let pow_uid = NonZeroU32::new(100).expect("non-zero");
        state.powers.push(crate::Power {
            id: pow_uid,
            kind: crate::PowerKind::Hex,
            amount: 2,
            counter: 0,
            applier: None,
            skip_next_tick: false,
        });
        state.player.powers.push(crate::PowerUid(pow_uid));

        let result = end_player_turn_phase_two(&mut state);

        assert_eq!(result, StepResult::Advanced);
        assert_eq!(state.player.hand.len(), 0, "hand emptied");
        assert_eq!(
            state.player.exhaust.len(),
            2,
            "Hex makes both cards ethereal → exhaust"
        );
        assert_eq!(
            state.player.discard.len(),
            0,
            "Hexed cards must NOT flush to discard"
        );
    }

    /// `end_player_turn_phase_two` keeps the hand intact when a relic
    /// drives `dispatch_should_flush` to `false`. RunicPyramid is the
    /// canonical override (`sts2-rs-70anj.1`, Python
    /// `shop_event.py::RunicPyramid::should_flush == False`). Pairs
    /// with [`end_turn_phase_two_flushes_hand_to_discard`].
    #[test]
    fn end_turn_phase_two_keeps_hand_with_runic_pyramid() {
        use std::num::NonZeroU32;

        let mut state = state_for_end_turn_phase_two(4);
        state.relics.push(crate::Relic {
            id: NonZeroU32::new(1).expect("non-zero"),
            kind: crate::RelicKind::RunicPyramid,
            counter: 0,
            is_wax: false,
            is_melted: false,
        });

        let result = end_player_turn_phase_two(&mut state);

        assert_eq!(result, StepResult::Advanced);
        assert_eq!(state.player.hand.len(), 4, "hand retained");
        assert_eq!(state.player.discard.len(), 0, "no cards flushed");
        assert_eq!(state.player.exhaust.len(), 0);
    }

    /// `end_player_turn_phase_two` keeps the hand intact on round 1
    /// only when RingingTriangle is owned (`sts2-rs-70anj.4`, Python
    /// `shop_event.py::RingingTriangle::should_flush`).
    #[test]
    fn end_turn_phase_two_keeps_hand_on_round_one_with_ringing_triangle() {
        use std::num::NonZeroU32;

        let mut state = state_for_end_turn_phase_two(4);
        state.round = 1;
        state.relics.push(crate::Relic {
            id: NonZeroU32::new(1).expect("non-zero"),
            kind: crate::RelicKind::RingingTriangle,
            counter: 0,
            is_wax: false,
            is_melted: false,
        });

        let result = end_player_turn_phase_two(&mut state);

        assert_eq!(result, StepResult::Advanced);
        assert_eq!(state.player.hand.len(), 4, "hand retained round 1");
        assert_eq!(state.player.discard.len(), 0, "no cards flushed");
    }

    /// RingingTriangle does NOT retain past round 1 — hand flushes
    /// normally on round 2 (`sts2-rs-70anj.4`).
    #[test]
    fn end_turn_phase_two_flushes_hand_on_round_two_with_ringing_triangle() {
        use std::num::NonZeroU32;

        let mut state = state_for_end_turn_phase_two(4);
        state.round = 2;
        state.relics.push(crate::Relic {
            id: NonZeroU32::new(1).expect("non-zero"),
            kind: crate::RelicKind::RingingTriangle,
            counter: 0,
            is_wax: false,
            is_melted: false,
        });

        let result = end_player_turn_phase_two(&mut state);

        assert_eq!(result, StepResult::Advanced);
        assert_eq!(state.player.hand.len(), 0, "hand flushed round 2");
        assert_eq!(state.player.discard.len(), 4, "all cards moved to discard");
    }

    /// `end_player_turn_phase_two` advances `PlayerEndTurnPhaseOne` ->
    /// `EnemyTurnStart`. The intermediate `PlayerEndTurnPhaseTwo`
    /// state is observable inside the function but not at the
    /// boundary; Python's single `end_player_turn` is split for the
    /// Rust phase-machine's structured-replay needs, but the post-
    /// condition matches the Python tail-call to `_execute_enemy_turn`.
    #[test]
    fn end_turn_phase_two_advances_phase_to_enemy_turn_start() {
        let mut state = state_for_end_turn_phase_two(0);

        let result = end_player_turn_phase_two(&mut state);

        assert_eq!(result, StepResult::Advanced);
        assert_eq!(state.phase, CombatPhase::EnemyTurnStart);
    }

    /// `end_player_turn_phase_two` is a no-op for the empty-hand case
    /// — no flush, no exhaust, no discard. Defensive shape check that
    /// the dispatchers walk cleanly with empty piles.
    #[test]
    fn end_turn_phase_two_handles_empty_hand() {
        let mut state = state_for_end_turn_phase_two(0);

        let result = end_player_turn_phase_two(&mut state);

        assert_eq!(result, StepResult::Advanced);
        assert_eq!(state.player.hand.len(), 0);
        assert_eq!(state.player.discard.len(), 0);
        assert_eq!(state.player.exhaust.len(), 0);
        assert_eq!(state.phase, CombatPhase::EnemyTurnStart);
    }

    /// Hand UIDs without matching arena entries are NOT identified as
    /// ethereal — the registry lookup short-circuits at the missing
    /// `state.cards[idx]` slot. This test locks the legacy
    /// `state_for_end_turn_phase_two` behavior (synthetic UIDs only,
    /// no arena cards): every card flushes to discard and the exhaust
    /// pile stays empty regardless of registry state.
    #[test]
    fn end_turn_phase_two_no_ethereal_when_hand_uids_lack_arena() {
        let mut state = state_for_end_turn_phase_two(3);

        end_player_turn_phase_two(&mut state);

        assert_eq!(state.player.exhaust.len(), 0);
        assert_eq!(state.player.discard.len(), 3);
    }

    // ── 6ynt.3.3: ETHEREAL end-of-turn expel ────────────────────────────

    /// Arena-aware end-turn fixture: spawns each `(card_id, ethereal?)`
    /// entry into the player's hand (real `Card` POD in `state.cards`)
    /// and seeds the engine-side ETHEREAL registry per the `ethereal?`
    /// flag. Returns the post-state plus the UID list in hand-insertion
    /// order so callers can assert pile destinations by UID.
    fn run_end_turn_with_arena_cards(
        entries: &[(crate::cards::CardId, bool)],
    ) -> (CombatState, Vec<CardUid>) {
        let mut state = CombatState {
            rng: crate::dotnet_rng::Rng::new(0_i32),
            ..Default::default()
        };
        state.phase = CombatPhase::PlayerEndTurnPhaseOne;
        state.round = 1;
        let mut uids = Vec::with_capacity(entries.len());
        for (idx, (card_id, is_ethereal)) in entries.iter().enumerate() {
            let uid =
                CardUid::new(u32::try_from(idx + 1).expect("uid fits u32")).expect("non-zero uid");
            state.cards.push(crate::cards::Card {
                uid,
                card_id: *card_id,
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
            });
            state.player.hand.push(uid);
            if *is_ethereal {
                crate::card_effects::register_card_ethereal(*card_id);
            }
            uids.push(uid);
        }
        end_player_turn_phase_two(&mut state);
        (state, uids)
    }

    /// Macro: each canonical ETHEREAL card spawned alone in hand expels
    /// to exhaust at end-of-turn (and never lands in discard). Mirrors
    /// `sts2-rl-agent@01c094d:sts2_env/core/combat.py:992-999`.
    macro_rules! ethereal_card_test {
        ($name:ident, $variant:ident) => {
            #[test]
            fn $name() {
                let (state, uids) =
                    run_end_turn_with_arena_cards(&[(crate::cards::CardId::$variant, true)]);
                let uid = uids[0];
                assert_eq!(
                    state.player.exhaust.as_slice(),
                    &[uid],
                    concat!(
                        "ETHEREAL ",
                        stringify!($variant),
                        " must expel to exhaust at end-of-turn"
                    ),
                );
                assert!(
                    state.player.discard.is_empty(),
                    concat!(
                        "ETHEREAL ",
                        stringify!($variant),
                        " must NOT flush to discard"
                    ),
                );
                assert!(state.player.hand.is_empty());
            }
        };
    }

    ethereal_card_test!(end_turn_phase_two_dazed_expels_to_exhaust, Dazed);
    ethereal_card_test!(
        end_turn_phase_two_ascenders_bane_expels_to_exhaust,
        AscendersBane
    );
    ethereal_card_test!(end_turn_phase_two_clumsy_expels_to_exhaust, Clumsy);
    ethereal_card_test!(end_turn_phase_two_void_expels_to_exhaust, Void);

    /// Mixed hand: an ETHEREAL card (Dazed) expels to exhaust while a
    /// non-ETHEREAL card (Wound — UNPLAYABLE but NOT ETHEREAL) flushes
    /// to discard. Locks the per-card branching of the predicate.
    #[test]
    fn end_turn_phase_two_non_ethereal_card_flushes_to_discard() {
        let (state, uids) = run_end_turn_with_arena_cards(&[
            (crate::cards::CardId::Dazed, true),
            (crate::cards::CardId::Wound, false),
        ]);
        let dazed_uid = uids[0];
        let wound_uid = uids[1];
        assert_eq!(
            state.player.exhaust.as_slice(),
            &[dazed_uid],
            "Dazed (ETHEREAL) lands in exhaust",
        );
        assert_eq!(
            state.player.discard.as_slice(),
            &[wound_uid],
            "Wound (non-ETHEREAL) flushes to discard",
        );
        assert!(state.player.hand.is_empty());
    }

    /// `is_over=true` short-circuits `phase_two` without flushing the
    /// hand or advancing phase. Mirrors the defensive guard at the
    /// top of the function (Python combat.py:959-960 / 965-966
    /// re-entry guards).
    #[test]
    fn end_turn_phase_two_short_circuits_when_combat_over_won() {
        let mut state = state_for_end_turn_phase_two(3);
        state.is_over = true;
        state.player_won = true;

        let result = end_player_turn_phase_two(&mut state);

        assert_eq!(result, StepResult::CombatWon);
        // No mutation: hand intact, phase unchanged.
        assert_eq!(state.player.hand.len(), 3);
        assert_eq!(state.player.discard.len(), 0);
        assert_eq!(state.phase, CombatPhase::PlayerEndTurnPhaseOne);
    }

    #[test]
    fn end_turn_phase_two_short_circuits_when_combat_over_lost() {
        let mut state = state_for_end_turn_phase_two(3);
        state.is_over = true;
        state.player_won = false;

        let result = end_player_turn_phase_two(&mut state);

        assert_eq!(result, StepResult::CombatLost);
        assert_eq!(state.player.hand.len(), 3);
        assert_eq!(state.phase, CombatPhase::PlayerEndTurnPhaseOne);
    }

    /// Determinism: same seed + same input state -> same final state.
    /// Two state copies seeded identically must produce byte-equal
    /// post-condition (piles + phase) after both phases run.
    #[test]
    fn end_turn_pipeline_is_deterministic_given_seed() {
        let mut a = state_for_end_turn_phase_one(5);
        let mut b = a.clone();

        end_player_turn_phase_one(&mut a);
        end_player_turn_phase_two(&mut a);
        end_player_turn_phase_one(&mut b);
        end_player_turn_phase_two(&mut b);

        assert_eq!(a.player.hand, b.player.hand);
        assert_eq!(a.player.discard, b.player.discard);
        assert_eq!(a.player.exhaust, b.player.exhaust);
        assert_eq!(a.phase, b.phase);
    }

    // ── P3-4 (sts2-rs-x6i) enemy_turn_start ─────────────────────────────

    /// Build a `CombatState` with `n` Cultists pre-loaded into the creature
    /// arena and `enemy_uids`, phase set to `EnemyTurnStart`, side to
    /// `Player` (so the test can observe the side-flip to Enemy). RNG
    /// seeded for determinism.
    fn state_for_enemy_turn_start(n: u32) -> CombatState {
        let mut state = CombatState {
            rng: crate::dotnet_rng::Rng::new(0_i32),
            ..Default::default()
        };
        state.phase = CombatPhase::EnemyTurnStart;
        state.side = Side::Player;
        state.player.current_hp = 50;
        state.player.max_hp = 50;
        for i in 1..=n {
            let id = NonZeroU32::new(i).expect("non-zero");
            state.creatures.push(Creature {
                id,
                current_hp: 50,
                max_hp: 50,
                block: 0,
                powers: SmallVec::new(),
                species: Some(MonsterKind::ShrinkerBeetle),
                intent: Some(Intent::Buff {
                    kind: PowerKind::Strength,
                    amount: 0,
                }),
                intent_history: IntentHistory::default(),
                monster_id: crate::MonsterId("ShrinkerBeetle"),
                ai: None,
            });
            state.enemy_uids.push(CreatureUid(id));
        }
        state
    }

    #[test]
    fn enemy_turn_start_sets_side_to_enemy() {
        let mut state = state_for_enemy_turn_start(1);
        assert_eq!(state.side, Side::Player);

        let result = enemy_turn_start(&mut state);

        assert_eq!(result, StepResult::Advanced);
        assert_eq!(state.side, Side::Enemy);
    }

    /// Every alive enemy's block is cleared to 0 after `enemy_turn_start`.
    /// Mirrors Python's `enemy.clear_block(self)` loop at `combat.py:1066`.
    #[test]
    fn enemy_turn_start_clears_enemy_block() {
        let mut state = state_for_enemy_turn_start(2);
        state.creatures[0].block = 10;
        state.creatures[1].block = 7;

        enemy_turn_start(&mut state);

        assert_eq!(state.creatures[0].block, 0);
        assert_eq!(state.creatures[1].block, 0);
    }

    /// The `after_block_cleared` dispatcher is invoked once per ALIVE
    /// enemy. At this pin no `PowerKind` overrides the listener arm so
    /// the dispatcher is observably a no-op walk — but the call must
    /// not panic and must complete before the side-turn-start walk.
    /// Locked structurally by the phase-advance + side-flip assertions
    /// above; the dead-enemy skip is locked by the explicit
    /// `enemy_turn_start_skips_block_clear_for_dead_enemies` test.
    ///
    /// **Phase 6+ test extension**: once a `PowerKind` overrides
    /// `after_block_cleared` (e.g., Reactive Shell or a future
    /// thorns-on-clear listener), this test extends to assert the
    /// side effect is observed exactly once per alive enemy.
    #[test]
    fn enemy_turn_start_fires_after_block_cleared_per_enemy() {
        let mut state = state_for_enemy_turn_start(3);
        state.creatures[0].block = 5;
        state.creatures[1].block = 3;
        state.creatures[2].block = 0;

        let result = enemy_turn_start(&mut state);

        // Structural smoke: dispatcher walked cleanly with empty
        // listener tables; final state shows all 3 enemies' block=0.
        assert_eq!(result, StepResult::Advanced);
        for c in &state.creatures {
            assert_eq!(c.block, 0);
        }
    }

    /// `after_side_turn_start(ENEMY)` walks every listener with
    /// explicit `Side::Enemy`. At this pin no `PowerKind` overrides
    /// the listener arm so the dispatcher is observably a no-op walk
    /// — but the call must not panic and must complete before the
    /// phase advance. Locked structurally by the phase-advance
    /// assertion + the determinism test below.
    ///
    /// **Phase 6+ test extension**: once enemy-owned Poison is on a
    /// creature, this test extends to assert the Poison HP-tick is
    /// observed (via the Effect queue inside
    /// `dispatch_after_side_turn_start`).
    #[test]
    fn enemy_turn_start_fires_after_side_turn_start_enemy() {
        let mut state = state_for_enemy_turn_start(1);

        let result = enemy_turn_start(&mut state);

        assert_eq!(result, StepResult::Advanced);
        assert_eq!(state.phase, CombatPhase::EnemyTurnExec);
    }

    #[test]
    #[serial_test::serial(global_registry)]
    fn enemy_turn_start_lethal_poison_ends_combat_before_minion_attack() {
        let mut state = state_for_enemy_turn_start(2);
        state.phase = CombatPhase::PlayerPlayPhase;
        state.player.current_hp = 4;
        let minion = state.enemy_uids[0];
        let primary = state.enemy_uids[1];
        state.creatures[0].intent = Some(Intent::Attack { damage: 4 });
        state.creatures[1].current_hp = 5;
        crate::card_effects::apply_power_to_creature(&mut state, minion, PowerKind::Minion, 1);
        crate::card_effects::apply_power_to_creature(&mut state, primary, PowerKind::Poison, 5);

        assert_eq!(end_turn_dispatch(&mut state), StepResult::CombatWon);
        assert_eq!(state.player.current_hp, 4);
        assert_eq!(state.creatures[0].current_hp, 0);
    }

    /// If `is_over=true` and `player_won=true` on entry,
    /// `enemy_turn_start` short-circuits with `CombatWon` and does NOT
    /// flip side / clear block / fire hooks / advance phase. This is
    /// the defensive guard for re-entrant callers (the canonical caller
    /// guards before invoking us).
    #[test]
    fn enemy_turn_start_returns_combat_won_if_all_enemies_dead_at_entry() {
        let mut state = state_for_enemy_turn_start(2);
        // Simulate "all enemies dead → combat resolved" entry.
        state.creatures[0].current_hp = 0;
        state.creatures[1].current_hp = 0;
        state.is_over = true;
        state.player_won = true;
        state.creatures[0].block = 99;
        state.creatures[1].block = 99;

        let result = enemy_turn_start(&mut state);

        assert_eq!(result, StepResult::CombatWon);
        // No mutation: side / phase / block unchanged.
        assert_eq!(state.side, Side::Player);
        assert_eq!(state.phase, CombatPhase::EnemyTurnStart);
        assert_eq!(state.creatures[0].block, 99);
        assert_eq!(state.creatures[1].block, 99);
    }

    /// `is_over=true` + `player_won=false` short-circuits to
    /// `CombatLost`.
    #[test]
    fn enemy_turn_start_short_circuits_when_combat_over_lost() {
        let mut state = state_for_enemy_turn_start(1);
        state.is_over = true;
        state.player_won = false;
        state.creatures[0].block = 42;

        let result = enemy_turn_start(&mut state);

        assert_eq!(result, StepResult::CombatLost);
        assert_eq!(state.side, Side::Player);
        assert_eq!(state.phase, CombatPhase::EnemyTurnStart);
        assert_eq!(state.creatures[0].block, 42);
    }

    /// Phase advances `EnemyTurnStart` -> `EnemyTurnExec`. P3-5
    /// (sts2-rs-hrz) consumes the `EnemyTurnExec` phase via the
    /// per-enemy intent-perform loop.
    #[test]
    fn enemy_turn_start_advances_phase_to_exec() {
        let mut state = state_for_enemy_turn_start(1);
        assert_eq!(state.phase, CombatPhase::EnemyTurnStart);

        let result = enemy_turn_start(&mut state);

        assert_eq!(result, StepResult::Advanced);
        assert_eq!(state.phase, CombatPhase::EnemyTurnExec);
    }

    /// Dead enemies (`current_hp == 0`) are skipped by the block-clear
    /// loop. Mirrors Python's `self.alive_enemies` filter which
    /// excludes dead creatures from the per-enemy walk at
    /// `combat.py:1065-1067`. The dead enemy's block is preserved
    /// (not cleared) because `clear_block` is never called on it.
    #[test]
    fn enemy_turn_start_skips_block_clear_for_dead_enemies() {
        let mut state = state_for_enemy_turn_start(2);
        // Enemy 0: alive with block 10. Enemy 1: dead with block 99.
        state.creatures[0].current_hp = 50;
        state.creatures[0].block = 10;
        state.creatures[1].current_hp = 0;
        state.creatures[1].block = 99;

        enemy_turn_start(&mut state);

        // Alive enemy's block cleared.
        assert_eq!(state.creatures[0].block, 0);
        // Dead enemy's block left untouched (Python's alive_enemies
        // filter never invoked clear_block on this creature).
        assert_eq!(state.creatures[1].block, 99);
    }

    /// CRUELTY coverage-sweep repro shape (sts2-rs-gpsvo): a DEAD,
    /// removable corpse FIRST in `enemy_uids`, an alive enemy carrying
    /// block LAST (mirrors a SmallSlime dying turn3, then the surviving
    /// SlitheringStrangler retaining TWACK block into its next turn). The
    /// later alive enemy's block MUST still clear — the dead-first
    /// ordering must not shadow the `filter_map` index resolution.
    #[test]
    fn enemy_turn_start_clears_block_for_alive_enemy_after_dead_corpse() {
        let mut state = state_for_enemy_turn_start(2);
        // enemy_uids[0]: dead removable corpse (block 99, must stay).
        state.creatures[0].current_hp = 0;
        state.creatures[0].block = 99;
        // enemy_uids[1]: alive, carrying 5 block from a prior move.
        state.creatures[1].current_hp = 24;
        state.creatures[1].block = 5;

        // Sanity: the corpse is the c8why removable kind.
        assert!(
            state.is_removed_corpse(CreatureUid(state.creatures[0].id)),
            "enemy 0 should be a removable corpse"
        );

        enemy_turn_start(&mut state);

        assert_eq!(
            state.creatures[1].block, 0,
            "alive enemy after a dead corpse must clear its block",
        );
        assert_eq!(state.creatures[0].block, 99, "dead corpse block untouched");
    }

    /// Determinism: same seed + same input state -> same final state.
    /// At this pin no listener consumes RNG inside the turn-start
    /// pipeline, but the determinism check locks the property for
    /// Phase 6+ when enemy-owned Poison ticks via the Effect queue.
    #[test]
    fn enemy_turn_start_is_deterministic_given_seed() {
        let mut a = state_for_enemy_turn_start(2);
        a.creatures[0].block = 5;
        a.creatures[1].block = 3;
        let mut b = a.clone();

        enemy_turn_start(&mut a);
        enemy_turn_start(&mut b);

        assert_eq!(a.side, b.side);
        assert_eq!(a.phase, b.phase);
        for (ca, cb) in a.creatures.iter().zip(b.creatures.iter()) {
            assert_eq!(ca.block, cb.block);
            assert_eq!(ca.current_hp, cb.current_hp);
        }
    }

    // ── P3-5 (sts2-rs-hrz) enemy_turn_exec ──────────────────────────────

    use crate::{Power, PowerKind, PowerUid};

    /// Build a `CombatState` with `n` enemies of the given `kind`, each
    /// holding `intent`. Phase = `EnemyTurnExec`, side = `Enemy`. Player
    /// at full HP / no block / no powers. RNG seeded for determinism.
    fn state_for_enemy_turn_exec(n: u32, kind: MonsterKind, intent: Intent) -> CombatState {
        let mut state = CombatState {
            rng: crate::dotnet_rng::Rng::new(0_i32),
            ..Default::default()
        };
        state.phase = CombatPhase::EnemyTurnExec;
        state.side = Side::Enemy;
        state.player.current_hp = 50;
        state.player.max_hp = 50;
        state.player.block = 0;
        state.player.max_energy = 3;
        for i in 1..=n {
            let id = NonZeroU32::new(i).expect("non-zero");
            state.creatures.push(Creature {
                id,
                current_hp: 50,
                max_hp: 50,
                block: 0,
                powers: SmallVec::new(),
                species: Some(kind),
                intent: Some(intent),
                intent_history: IntentHistory::default(),
                monster_id: crate::MonsterId("ShrinkerBeetle"),
                ai: None,
            });
            state.enemy_uids.push(CreatureUid(id));
        }
        state
    }

    /// A co-op board: one teammate (40/60 HP, `block`) whom the enemy turn of
    /// the current round hits, as the wire loader marks it.
    fn coop_enemy_turn(intent: Intent, block: i32) -> CombatState {
        let mut state = state_for_enemy_turn_exec(1, MonsterKind::ShrinkerBeetle, intent);
        state.round = 3;
        state.coop.threat_round = Some(3);
        state.allies.push(crate::PlayerCombatState {
            current_hp: 40,
            max_hp: 60,
            block,
            ..crate::PlayerCombatState::default()
        });
        state
    }

    #[test]
    fn a_monster_attack_hits_the_teammate_through_their_block() {
        let enemy_uid = CreatureUid(NonZeroU32::new(1).expect("nz"));
        let mut state = coop_enemy_turn(Intent::MultiAttack { damage: 5, hits: 3 }, 7);
        let pid = NonZeroU32::new(7001).expect("nz");
        state.powers.push(Power {
            id: pid,
            kind: PowerKind::Strength,
            amount: 1,
            counter: 0,
            applier: None,
            skip_next_tick: false,
        });
        state.creatures[0].powers.push(PowerUid(pid));

        let intent = state.creatures[0].intent;
        perform_intent(&mut state, enemy_uid, intent);
        // 3 hits of 6: 7 block soaks the first and 1 of the second.
        assert_eq!(state.allies[0].block, 0);
        assert_eq!(state.allies[0].current_hp, 40 - (18 - 7));
        assert_eq!(state.player.current_hp, 50 - 18);
    }

    /// Only the enemy turn the board was read on reaches the teammate (their
    /// own turns are not simulated), a dead teammate is not hit, and neither
    /// is a Covered one while we hold Intercept.
    #[test]
    fn the_teammate_is_hit_only_on_the_visible_enemy_turn() {
        let enemy_uid = CreatureUid(NonZeroU32::new(1).expect("nz"));
        let attack = Some(Intent::Attack { damage: 6 });

        let mut later = coop_enemy_turn(Intent::Attack { damage: 6 }, 0);
        later.round = 4;
        perform_intent(&mut later, enemy_uid, attack);
        assert_eq!(later.allies[0].current_hp, 40);

        let mut dead = coop_enemy_turn(Intent::Attack { damage: 6 }, 0);
        dead.allies[0].current_hp = 0;
        perform_intent(&mut dead, enemy_uid, attack);
        assert_eq!(dead.allies[0].current_hp, 0);

        let mut covered = coop_enemy_turn(Intent::Attack { damage: 6 }, 0);
        let pid = NonZeroU32::new(7002).expect("nz");
        covered.powers.push(Power {
            id: pid,
            kind: PowerKind::Intercept,
            amount: 1,
            counter: 0,
            applier: None,
            skip_next_tick: false,
        });
        covered.player.powers.push(PowerUid(pid));
        perform_intent(&mut covered, enemy_uid, attack);
        assert_eq!(covered.allies[0].current_hp, 40);
        assert_eq!(
            covered.player.current_hp,
            50 - 12,
            "Intercept takes both hits"
        );

        let mut solo =
            state_for_enemy_turn_exec(1, MonsterKind::ShrinkerBeetle, Intent::Attack { damage: 6 });
        perform_intent(&mut solo, enemy_uid, attack);
        assert_eq!(solo.player.current_hp, 44);
    }

    #[test]
    fn enemy_vigor_adds_to_first_attack_then_decays() {
        let mut state =
            state_for_enemy_turn_exec(1, MonsterKind::ShrinkerBeetle, Intent::Attack { damage: 6 });
        let enemy_uid = CreatureUid(NonZeroU32::new(1).expect("nz"));
        let pid = NonZeroU32::new(7001).expect("nz");
        state.powers.push(Power {
            id: pid,
            kind: PowerKind::Vigor,
            amount: 6,
            counter: 0,
            applier: None,
            skip_next_tick: false,
        });
        state.creatures[0].powers.push(PowerUid(pid));

        // First attack: 6 base + 6 Vigor = 12 → 50 - 12 = 38.
        let r1 = perform_intent(&mut state, enemy_uid, Some(Intent::Attack { damage: 6 }));
        assert_eq!(r1, StepResult::Advanced);
        assert_eq!(
            state.player.current_hp, 38,
            "first attack gets the Vigor bonus"
        );

        // Vigor removed from every surface.
        assert!(
            !state.powers.iter().any(|p| p.kind == PowerKind::Vigor),
            "spent Vigor must be removed from state.powers"
        );
        assert!(
            state.creatures[0].powers.is_empty(),
            "spent Vigor must be unlinked from the enemy's powers"
        );

        // Second attack: no Vigor left → 6 base only → 38 - 6 = 32.
        let r2 = perform_intent(&mut state, enemy_uid, Some(Intent::Attack { damage: 6 }));
        assert_eq!(r2, StepResult::Advanced);
        assert_eq!(
            state.player.current_hp, 32,
            "second attack has no Vigor bonus"
        );
    }

    fn attach_suck(state: &mut CombatState, amount: i32) {
        let pid = NonZeroU32::new(7201).expect("nz");
        state.powers.push(Power {
            id: pid,
            kind: PowerKind::Suck,
            amount,
            counter: 0,
            applier: None,
            skip_next_tick: false,
        });
        state.creatures[0].powers.push(PowerUid(pid));
    }

    fn enemy_power_amount(state: &CombatState, kind: PowerKind) -> i32 {
        state.creatures[0]
            .powers
            .iter()
            .filter_map(|u| state.powers.iter().find(|p| p.id == u.0))
            .filter(|p| p.kind == kind)
            .map(|p| p.amount)
            .sum()
    }

    #[test]
    fn suck_grants_strength_once_after_the_chain_not_per_hit() {
        let mut state = state_for_enemy_turn_exec(
            1,
            MonsterKind::FossilStalker,
            Intent::MultiAttack { damage: 3, hits: 2 },
        );
        let enemy_uid = CreatureUid(NonZeroU32::new(1).expect("nz"));
        attach_suck(&mut state, 3);

        let r = perform_intent(
            &mut state,
            enemy_uid,
            Some(Intent::MultiAttack { damage: 3, hits: 2 }),
        );
        assert_eq!(r, StepResult::Advanced);
        assert_eq!(
            state.player.current_hp,
            50 - 6,
            "both LASH hits land at base 3 — Suck Strength must not inflate \
             later hits of the same attack"
        );
        assert_eq!(
            enemy_power_amount(&state, PowerKind::Strength),
            6,
            "post-chain Strength = Suck(3) × 2 unblocked hits"
        );
        assert_eq!(
            enemy_power_amount(&state, PowerKind::Suck),
            3,
            "Suck is a permanent counter power — it does not decay on use"
        );

        // Follow-up single attack DOES benefit: 12 + 6 = 18.
        let r2 = perform_intent(&mut state, enemy_uid, Some(Intent::Attack { damage: 12 }));
        assert_eq!(r2, StepResult::Advanced);
        assert_eq!(
            state.player.current_hp,
            44 - 18,
            "the NEXT attack carries the Strength earned by the previous one"
        );
        assert_eq!(
            enemy_power_amount(&state, PowerKind::Strength),
            9,
            "the unblocked follow-up hit stacks another Suck(3) × 1"
        );
    }

    #[test]
    fn suck_ignores_fully_blocked_hits() {
        let mut state = state_for_enemy_turn_exec(
            1,
            MonsterKind::FossilStalker,
            Intent::MultiAttack { damage: 3, hits: 2 },
        );
        let enemy_uid = CreatureUid(NonZeroU32::new(1).expect("nz"));
        attach_suck(&mut state, 3);
        state.player.block = 3;

        let r = perform_intent(
            &mut state,
            enemy_uid,
            Some(Intent::MultiAttack { damage: 3, hits: 2 }),
        );
        assert_eq!(r, StepResult::Advanced);
        assert_eq!(state.player.block, 0, "first hit eats the block");
        assert_eq!(state.player.current_hp, 47, "second hit lands for 3");
        assert_eq!(
            enemy_power_amount(&state, PowerKind::Strength),
            3,
            "only the unblocked hit feeds Suck: Strength = 3 × 1"
        );
    }

    #[test]
    fn suck_counts_a_partially_blocked_hit_once_not_by_damage() {
        let mut state = state_for_enemy_turn_exec(
            1,
            MonsterKind::FossilStalker,
            Intent::MultiAttack { damage: 3, hits: 2 },
        );
        let enemy_uid = CreatureUid(NonZeroU32::new(1).expect("nz"));
        attach_suck(&mut state, 3);
        state.player.block = 4;

        let r = perform_intent(
            &mut state,
            enemy_uid,
            Some(Intent::MultiAttack { damage: 3, hits: 2 }),
        );
        assert_eq!(r, StepResult::Advanced);
        assert_eq!(state.player.block, 0, "hit 1 eats 3, hit 2 eats the last 1");
        assert_eq!(
            state.player.current_hp, 48,
            "only the 2 damage past block reaches HP"
        );
        assert_eq!(
            enemy_power_amount(&state, PowerKind::Strength),
            3,
            "one hit had UnblockedDamage > 0 → Suck(3) × 1"
        );
    }

    #[test]
    fn suck_grants_nothing_when_the_attack_is_fully_blocked() {
        let mut state =
            state_for_enemy_turn_exec(1, MonsterKind::FossilStalker, Intent::Attack { damage: 12 });
        let enemy_uid = CreatureUid(NonZeroU32::new(1).expect("nz"));
        attach_suck(&mut state, 3);
        state.player.block = 20;

        let r = perform_intent(&mut state, enemy_uid, Some(Intent::Attack { damage: 12 }));
        assert_eq!(r, StepResult::Advanced);
        assert_eq!(state.player.current_hp, 50, "hit fully absorbed");
        assert_eq!(state.player.block, 8);
        assert_eq!(
            enemy_power_amount(&state, PowerKind::Strength),
            0,
            "a fully-blocked attack feeds Suck nothing"
        );
    }

    #[test]
    fn preview_damage_matches_what_the_attack_then_delivers() {
        let mut state =
            state_for_enemy_turn_exec(1, MonsterKind::ShrinkerBeetle, Intent::Attack { damage: 9 });
        let enemy_uid = CreatureUid(NonZeroU32::new(1).expect("nz"));
        let pid = NonZeroU32::new(7101).expect("nz");
        state.powers.push(Power {
            id: pid,
            kind: PowerKind::Weak,
            amount: 2,
            counter: 0,
            applier: None,
            skip_next_tick: false,
        });
        state.creatures[0].powers.push(PowerUid(pid));

        // Weak is 3/4 on a powered attack: floor(9 * 3/4) = 6, not the base 9.
        let previewed = preview_damage_to_player(
            &state,
            CreatureRef::Enemy(enemy_uid),
            9,
            ValueProps::MOVE,
            None,
        );
        assert_eq!(previewed, 6, "a Weak dealer telegraphs the baked number");

        let before = state.player.current_hp;
        perform_intent(&mut state, enemy_uid, Some(Intent::Attack { damage: 9 }));
        assert_eq!(
            before - state.player.current_hp,
            previewed,
            "the telegraph must not be able to disagree with the hit"
        );
    }

    #[test]
    fn preview_damage_clamps_a_weakened_one_damage_hit_to_zero() {
        let mut state =
            state_for_enemy_turn_exec(1, MonsterKind::ShrinkerBeetle, Intent::Attack { damage: 1 });
        let enemy_uid = CreatureUid(NonZeroU32::new(1).expect("nz"));
        let pid = NonZeroU32::new(7102).expect("nz");
        state.powers.push(Power {
            id: pid,
            kind: PowerKind::Weak,
            amount: 3,
            counter: 0,
            applier: None,
            skip_next_tick: false,
        });
        state.creatures[0].powers.push(PowerUid(pid));

        assert_eq!(
            preview_damage_to_player(
                &state,
                CreatureRef::Enemy(enemy_uid),
                1,
                ValueProps::MOVE,
                None,
            ),
            0,
            "floor(1 * 3/4) = 0 — the telegraph reads zero, not one"
        );
    }

    #[test]
    fn preview_damage_includes_the_dealers_own_vigor() {
        let mut state =
            state_for_enemy_turn_exec(1, MonsterKind::TerrorEel, Intent::Attack { damage: 16 });
        let enemy_uid = CreatureUid(NonZeroU32::new(1).expect("nz"));
        let pid = NonZeroU32::new(7103).expect("nz");
        state.powers.push(Power {
            id: pid,
            kind: PowerKind::Vigor,
            amount: 6,
            counter: 0,
            applier: None,
            skip_next_tick: false,
        });
        state.creatures[0].powers.push(PowerUid(pid));

        assert_eq!(
            preview_damage_to_player(
                &state,
                CreatureRef::Enemy(enemy_uid),
                16,
                ValueProps::MOVE,
                None,
            ),
            22,
            "the dealer's Vigor is part of the painted intent number"
        );

        // …and the telegraph must not be able to disagree with the hit.
        let before = state.player.current_hp;
        perform_intent(&mut state, enemy_uid, Some(Intent::Attack { damage: 16 }));
        assert_eq!(before - state.player.current_hp, 22);
    }

    /// `Intent::Attack { damage: 6 }` from a single Cultist hits the
    /// player at full HP with no block → `player.current_hp` = 50 - 6 = 44.
    /// Mirrors the canonical Cultist Dark-Strike attack (Python
    /// `attack_intent(damage=6)`).
    #[test]
    fn enemy_attack_intent_applies_damage_to_player() {
        let mut state =
            state_for_enemy_turn_exec(1, MonsterKind::ShrinkerBeetle, Intent::Attack { damage: 6 });

        let result = enemy_turn_exec(&mut state);

        assert_eq!(result, StepResult::Advanced);
        assert_eq!(state.player.current_hp, 44);
        assert_eq!(state.player.block, 0);
    }

    #[test]
    #[serial_test::serial(global_registry)]
    fn enemy_turn_exec_lethal_thorns_stops_later_minions() {
        use crate::card_effects::apply_power_to_creature;

        let mut state =
            state_for_enemy_turn_exec(3, MonsterKind::ShrinkerBeetle, Intent::Attack { damage: 6 });
        let first = state.enemy_uids[0];
        let last = state.enemy_uids[2];
        state.creatures[1].current_hp = 3;
        let player = state.init_player_creature();
        apply_power_to_creature(&mut state, first, PowerKind::Minion, 1);
        apply_power_to_creature(&mut state, last, PowerKind::Minion, 1);
        apply_power_to_creature(&mut state, player, PowerKind::Thorns, 3);

        assert_eq!(enemy_turn_exec(&mut state), StepResult::CombatWon);
        assert_eq!(state.player.current_hp, 38);
        assert_eq!(state.creatures[2].current_hp, 0);
    }

    #[test]
    fn paper_cuts_resolves_after_thorns_but_before_flame_barrier() {
        use crate::card_effects::apply_power_to_creature;

        for (scroll_hp, expected_max_hp) in [(3, 50), (7, 48)] {
            let attack = Intent::Attack { damage: 7 };
            let mut state = state_for_enemy_turn_exec(1, MonsterKind::ScrollOfBiting, attack);
            let scroll = state.enemy_uids[0];
            state.creatures[0].current_hp = scroll_hp;
            state.player.block = 1;
            let player = state.init_player_creature();
            apply_power_to_creature(&mut state, scroll, PowerKind::PaperCuts, 2);
            apply_power_to_creature(&mut state, player, PowerKind::Thorns, 3);
            apply_power_to_creature(&mut state, player, PowerKind::FlameBarrier, 4);

            perform_intent(&mut state, scroll, Some(attack));

            assert_eq!(state.creatures[0].current_hp, 0);
            assert_eq!(state.player.current_hp, 44);
            assert_eq!(state.player.max_hp, expected_max_hp, "scroll HP {scroll_hp}");
        }
    }

    /// `Intent::MultiAttack { damage: 3, hits: 3 }` runs three discrete
    /// `apply_damage` invocations → 9 total HP loss (no block, no
    /// powers). Mirrors Python's `multi_attack_intent` semantics
    /// (`sts2_env/monsters/intents.py`).
    #[test]
    fn enemy_multi_attack_intent_applies_damage_per_hit() {
        let mut state = state_for_enemy_turn_exec(
            1,
            MonsterKind::ShrinkerBeetle,
            Intent::MultiAttack { damage: 3, hits: 3 },
        );

        enemy_turn_exec(&mut state);

        assert_eq!(state.player.current_hp, 41);
        assert_eq!(state.player.block, 0);
    }

    #[test]
    fn enemy_death_blow_intent_damages_player_and_kills_dealer() {
        let mut state = state_for_enemy_turn_exec(
            1,
            MonsterKind::ShrinkerBeetle,
            Intent::DeathBlow { damage: 8 },
        );
        assert_eq!(state.creatures[0].current_hp, 50, "bomb starts at 50 HP");
        let uid = CardUid::new(1).unwrap();
        state.cards.push(cards::Card {
            uid,
            card_id: cards::CardId::Melancholy,
            cost: 3,
            ..cards::Card::pod_defaults()
        });
        state.player.discard.push(uid);

        let result = enemy_turn_exec(&mut state);

        assert_eq!(result, StepResult::Advanced);
        assert_eq!(state.player.current_hp, 42, "player takes the 8 damage");
        assert_eq!(state.cards[0].cost, 2, "one death discounts Melancholy once");
        assert_eq!(
            state.creatures[0].current_hp, 0,
            "DeathBlow kills the dealer after the hit lands"
        );
    }

    #[test]
    #[serial_test::serial(global_registry)]
    fn enemy_death_blow_triggers_death_hooks_again_after_lethal_thorns() {
        crate::relic_effects::ensure_installed();
        let mut state =
            state_for_enemy_turn_exec(2, MonsterKind::GasBomb, Intent::DeathBlow { damage: 8 });
        state.creatures[0].current_hp = 1;
        state.creatures[1].intent = None;
        let player = state.init_player_creature();
        crate::card_effects::apply_power_to_creature(&mut state, player, PowerKind::Thorns, 3);
        state.relics.push(crate::Relic {
            id: NonZeroU32::new(1).unwrap(),
            kind: crate::RelicKind::GremlinHorn,
            counter: 0,
            is_wax: false,
            is_melted: false,
        });
        for i in 1..=2 {
            let uid = CardUid::new(i).unwrap();
            state.cards.push(cards::Card {
                uid,
                card_id: cards::CardId::Melancholy,
                cost: 3,
                ..cards::Card::pod_defaults()
            });
            state.player.draw.push(uid);
        }

        assert_eq!(enemy_turn_exec(&mut state), StepResult::Advanced);
        assert_eq!(state.player.hand.len(), 2, "Gremlin Horn draws twice");
        assert_eq!(state.cards[0].cost, 1, "Melancholy is discounted twice");
    }

    #[test]
    fn enemy_escape_intent_removes_dealer_without_damage() {
        let mut state = state_for_enemy_turn_exec(1, MonsterKind::ShrinkerBeetle, Intent::Escape);
        assert_eq!(state.creatures[0].current_hp, 50, "monster starts alive");

        let result = enemy_turn_exec(&mut state);

        assert_eq!(result, StepResult::Advanced);
        assert_eq!(
            state.player.current_hp, 50,
            "Escape deals no damage to the player"
        );
        assert_eq!(
            state.creatures[0].current_hp, 0,
            "Escape removes the dealer (current_hp = 0)"
        );
    }

    #[test]
    fn battleworn_dummy_time_limit_expires_and_flees() {
        let mut state =
            state_for_enemy_turn_exec(1, MonsterKind::BattleFriendV1, Intent::Defend { block: 0 });
        // 300-HP dummy the player cannot kill in time; carries the 3-turn timer.
        state.creatures[0].current_hp = 300;
        state.creatures[0].max_hp = 300;
        let enemy_id = state.creatures[0].id;
        let pid = NonZeroU32::new(9100).expect("nz");
        state.powers.push(Power {
            id: pid,
            kind: PowerKind::BattlewornDummyTimeLimit,
            amount: 3,
            counter: 0,
            applier: None,
            skip_next_tick: false,
        });
        state.creatures[0].powers.push(PowerUid(pid));

        let timer_amount = |s: &CombatState| s.powers.get_by_id(pid).map(|p| p.amount);

        // Round 1: 3 → 2, dummy alive, not yet timed out.
        state.phase = CombatPhase::EnemyTurnEnd;
        assert_eq!(enemy_turn_end(&mut state), StepResult::Advanced);
        assert_eq!(timer_amount(&state), Some(2));
        assert!(!state.event_combat_timed_out);
        assert_eq!(state.creatures[0].current_hp, 300);

        // Round 2: 2 → 1.
        state.phase = CombatPhase::EnemyTurnEnd;
        assert_eq!(enemy_turn_end(&mut state), StepResult::Advanced);
        assert_eq!(timer_amount(&state), Some(1));
        assert!(!state.event_combat_timed_out);

        // Round 3: amount == 1 → expire: flag set, dummy flees, combat won.
        state.phase = CombatPhase::EnemyTurnEnd;
        assert_eq!(enemy_turn_end(&mut state), StepResult::CombatWon);
        assert!(
            state.event_combat_timed_out,
            "expiry must flag RanOutOfTime"
        );
        assert_eq!(
            state.creatures[0].current_hp, 0,
            "expired dummy flees (hp 0)"
        );
        assert!(state.is_over && state.player_won, "combat ends as a win");
        // The flee must NOT be counted as a gold-scaling escape.
        assert_eq!(state.escaped_creatures, 0);
        let _ = enemy_id;
    }

    #[test]
    fn enemy_defend_intent_grants_monster_block() {
        let mut state =
            state_for_enemy_turn_exec(1, MonsterKind::ShrinkerBeetle, Intent::Defend { block: 10 });
        assert_eq!(state.creatures[0].block, 0, "monster starts with no block");

        let result = enemy_turn_exec(&mut state);

        assert_eq!(result, StepResult::Advanced);
        assert_eq!(
            state.creatures[0].block, 10,
            "monster gained 10 block from its Defend intent"
        );
        assert_eq!(state.player.current_hp, 50, "Defend deals no damage");
    }

    #[test]
    fn enemy_attack_intent_respects_player_block() {
        let mut state =
            state_for_enemy_turn_exec(1, MonsterKind::ShrinkerBeetle, Intent::Attack { damage: 6 });
        state.player.block = 10;

        enemy_turn_exec(&mut state);

        assert_eq!(state.player.block, 4);
        assert_eq!(state.player.current_hp, 50);
    }

    #[test]
    fn enemy_attack_intent_respects_vulnerable_on_player() {
        let mut state =
            state_for_enemy_turn_exec(1, MonsterKind::ShrinkerBeetle, Intent::Attack { damage: 4 });
        let power_uid = PowerUid::new(1).expect("non-zero");
        state.powers.push(Power {
            id: power_uid.0,
            kind: PowerKind::Vulnerable,
            amount: 2,
            counter: 0,
            applier: None,
            skip_next_tick: false,
        });
        state.player.powers.push(power_uid);

        enemy_turn_exec(&mut state);

        // 4 raw → modify_damage applies Vulnerable's 3/2 → floor(6.0) = 6.
        assert_eq!(state.player.current_hp, 44);
    }

    /// DieForYou: a living Osty intercepts a POWERED hit aimed at the player —
    /// the unblocked damage lands on the Osty's HP, the player is unharmed.
    #[test]
    fn die_for_you_redirects_powered_hit_to_living_osty() {
        let mut state =
            state_for_enemy_turn_exec(1, MonsterKind::ShrinkerBeetle, Intent::Attack { damage: 6 });
        let osty = state.summon_osty(10).expect("osty");
        let osty_idx = state.creatures.iter().position(|c| c.id == osty.0).unwrap();

        let r = apply_damage_to_player(
            &mut state,
            CreatureRef::Enemy(CreatureUid(NonZeroU32::new(1).unwrap())),
            6,
            ValueProps::MOVE,
            None,
        );
        assert!(r.is_none());
        assert_eq!(state.player.current_hp, 50, "player tanked by Osty");
        assert_eq!(state.creatures[osty_idx].current_hp, 4, "Osty took the 6");
    }

    /// DieForYou overkill: damage beyond the Osty's HP flows back to the player;
    /// the Osty drops to 0 (corpse retained — not an enemy, not reaped).
    #[test]
    fn die_for_you_overkill_flows_back_to_player() {
        let mut state =
            state_for_enemy_turn_exec(1, MonsterKind::ShrinkerBeetle, Intent::Attack { damage: 6 });
        let osty = state.summon_osty(10).expect("osty");
        let osty_idx = state.creatures.iter().position(|c| c.id == osty.0).unwrap();

        apply_damage_to_player(
            &mut state,
            CreatureRef::Enemy(CreatureUid(NonZeroU32::new(1).unwrap())),
            15,
            ValueProps::MOVE,
            None,
        );
        assert_eq!(state.creatures[osty_idx].current_hp, 0, "Osty killed");
        assert_eq!(state.player.current_hp, 45, "5 overkill hit the player");
        assert_eq!(
            state.player.pet_uid,
            Some(osty),
            "corpse retained for revive"
        );
    }

    /// DieForYou: player block absorbs FIRST, then the unblocked remainder is
    /// redirected to the Osty (Osty's own block is irrelevant).
    #[test]
    fn die_for_you_redirects_only_post_block_remainder() {
        let mut state =
            state_for_enemy_turn_exec(1, MonsterKind::ShrinkerBeetle, Intent::Attack { damage: 6 });
        state.player.block = 4;
        let osty = state.summon_osty(10).expect("osty");
        let osty_idx = state.creatures.iter().position(|c| c.id == osty.0).unwrap();

        apply_damage_to_player(
            &mut state,
            CreatureRef::Enemy(CreatureUid(NonZeroU32::new(1).unwrap())),
            6,
            ValueProps::MOVE,
            None,
        );
        assert_eq!(state.player.block, 0, "player block consumed first");
        assert_eq!(state.player.current_hp, 50, "no HP lost by the player");
        assert_eq!(
            state.creatures[osty_idx].current_hp, 8,
            "Osty took the 2 unblocked"
        );
    }

    /// DieForYou does NOT redirect non-powered damage (Poison/Constrict-style
    /// self-damage, block-grant riders) — the player takes it directly.
    #[test]
    fn die_for_you_does_not_redirect_unpowered() {
        let mut state =
            state_for_enemy_turn_exec(1, MonsterKind::ShrinkerBeetle, Intent::Attack { damage: 6 });
        let osty = state.summon_osty(10).expect("osty");
        let osty_idx = state.creatures.iter().position(|c| c.id == osty.0).unwrap();

        apply_damage_to_player(
            &mut state,
            CreatureRef::Enemy(CreatureUid(NonZeroU32::new(1).unwrap())),
            6,
            ValueProps::UNPOWERED,
            None,
        );
        assert_eq!(state.creatures[osty_idx].current_hp, 10, "Osty untouched");
        assert_eq!(state.player.current_hp, 44, "player took the unpowered hit");
    }

    #[test]
    fn necro_mastery_no_reflect_when_overkill_kills_the_player() {
        let mut state = state_for_enemy_turn_exec(
            1,
            MonsterKind::ShrinkerBeetle,
            Intent::Attack { damage: 33 },
        );
        state.player.current_hp = 3;
        let pid = NonZeroU32::new(9001).expect("nz");
        state.powers.push(Power {
            id: pid,
            kind: PowerKind::NecroMastery,
            amount: 1,
            counter: 0,
            applier: None,
            skip_next_tick: false,
        });
        state.player.powers.push(PowerUid(pid));
        let osty = state.summon_osty(8).expect("osty");
        let osty_idx = state.creatures.iter().position(|c| c.id == osty.0).unwrap();

        apply_damage_to_player(
            &mut state,
            CreatureRef::Enemy(CreatureUid(NonZeroU32::new(1).unwrap())),
            33,
            ValueProps::MOVE,
            None,
        );

        assert_eq!(state.creatures[osty_idx].current_hp, 0, "Osty killed");
        assert_eq!(state.player.current_hp, 0, "overkill killed the player");
        assert_eq!(
            state.creatures[0].current_hp, 50,
            "no reflect: a dead player-dealer deals nothing"
        );
    }

    /// NecroMastery + DieForYou: when the Osty dies but the player SURVIVES the
    /// overkill, the reflect DOES fire (player-dealer alive) — `osty_loss *
    /// Amount` Unblockable damage to every hittable enemy. Mirror of the
    /// death-suppression case above so the gate can't silently swallow the
    /// common survive-the-hit path.
    #[test]
    fn necro_mastery_reflects_when_player_survives_the_overkill() {
        let mut state = state_for_enemy_turn_exec(
            1,
            MonsterKind::ShrinkerBeetle,
            Intent::Attack { damage: 12 },
        );
        // Player at 50 HP, Osty 8 → Osty dies, 4 overkill, player 50→46 (alive).
        let pid = NonZeroU32::new(9001).expect("nz");
        state.powers.push(Power {
            id: pid,
            kind: PowerKind::NecroMastery,
            amount: 2,
            counter: 0,
            applier: None,
            skip_next_tick: false,
        });
        state.player.powers.push(PowerUid(pid));
        let osty = state.summon_osty(8).expect("osty");
        let osty_idx = state.creatures.iter().position(|c| c.id == osty.0).unwrap();

        apply_damage_to_player(
            &mut state,
            CreatureRef::Enemy(CreatureUid(NonZeroU32::new(1).unwrap())),
            12,
            ValueProps::MOVE,
            None,
        );

        assert_eq!(state.creatures[osty_idx].current_hp, 0, "Osty killed");
        assert_eq!(state.player.current_hp, 46, "4 overkill, player survives");
        assert_eq!(
            state.creatures[0].current_hp, 34,
            "reflect fired: osty_loss 8 * NecroMastery 2 = 16"
        );
    }

    #[test]
    fn enemy_turn_skips_an_attacker_killed_by_necro_mastery() {
        let mut state = state_for_enemy_turn_exec(
            2,
            MonsterKind::ShrinkerBeetle,
            Intent::Attack { damage: 15 },
        );
        state.creatures[1].current_hp = 4;
        state.creatures[1].intent = Some(Intent::Attack { damage: 7 });
        let pid = NonZeroU32::new(9001).expect("nz");
        state.powers.push(Power {
            id: pid,
            kind: PowerKind::NecroMastery,
            amount: 1,
            counter: 0,
            applier: None,
            skip_next_tick: false,
        });
        state.player.powers.push(PowerUid(pid));
        state.summon_osty(9).expect("osty");

        assert_eq!(enemy_turn_exec(&mut state), StepResult::Advanced);
        assert_eq!(state.creatures[1].current_hp, 0);
        assert_eq!(state.player.current_hp, 44, "only the first attack lands");
    }

    /// DieForYou with a dead Osty does not redirect — the player takes the hit
    /// (a re-summon would be needed to restore the tank).
    #[test]
    fn die_for_you_dead_osty_does_not_redirect() {
        let mut state =
            state_for_enemy_turn_exec(1, MonsterKind::ShrinkerBeetle, Intent::Attack { damage: 6 });
        state.summon_osty(10).expect("osty");
        state.kill_osty();

        apply_damage_to_player(
            &mut state,
            CreatureRef::Enemy(CreatureUid(NonZeroU32::new(1).unwrap())),
            6,
            ValueProps::MOVE,
            None,
        );
        assert_eq!(state.player.current_hp, 44, "dead Osty cannot tank");
    }

    #[test]
    fn enemy_turn_exec_rolls_next_intent_after_acting() {
        let mut state =
            state_for_enemy_turn_exec(1, MonsterKind::ShrinkerBeetle, Intent::Attack { damage: 6 });

        enemy_turn_exec(&mut state);
        enemy_turn_end(&mut state);

        // Post-turn-end the next-intent roll fires; with no attached AI
        // the roll lands on the `MonsterKind::roll_intent` placeholder
        // for ShrinkerBeetle (Attack 5).
        assert_eq!(
            state.creatures[0].intent,
            Some(Intent::Attack { damage: 5 })
        );
        // The history slot was advanced by the perform step.
        assert_eq!(state.creatures[0].intent_history.turn_index, 1);
    }

    #[test]
    fn mid_combat_summon_resolves_its_branch_initial_on_the_run_stream() {
        use crate::monster_ai::{
            ConditionFn, ConditionalBranch, ConditionalBranchState, MonsterAi, MonsterState,
            MoveRepeatType, MoveState, RandomBranchState, WeightedBranch,
        };
        use smallvec::smallvec as sv;
        use std::collections::BTreeMap;

        fn noop(_: &mut CombatState, _: CreatureUid) {}
        fn always(_: &CombatState) -> bool {
            true
        }

        fn branch_ai() -> MonsterAi {
            let mut states = BTreeMap::new();
            for id in ["A", "B"] {
                states.insert(
                    id,
                    MonsterState::Move(MoveState {
                        id,
                        effect: noop,
                        intents: sv![Intent::Defend { block: 0 }],
                        follow_up: Some("PICK"),
                        must_perform_once: false,
                    }),
                );
            }
            states.insert(
                "PICK",
                MonsterState::RandomBranch(RandomBranchState {
                    id: "PICK",
                    branches: sv![
                        WeightedBranch {
                            state_id: "A",
                            repeat_type: MoveRepeatType::CanRepeatForever,
                            max_times: 1,
                            weight: 1.0,
                            cooldown: 0,
                        },
                        WeightedBranch {
                            state_id: "B",
                            repeat_type: MoveRepeatType::CanRepeatForever,
                            max_times: 1,
                            weight: 1.0,
                            cooldown: 0,
                        },
                    ],
                }),
            );
            // A ConditionalBranch entry point, mirroring the rats' `RAND` →
            // `RAND_NORMAL` shape: it consumes no RNG itself, so the read has
            // to come from the RandomBranch behind it.
            states.insert(
                "ENTRY",
                MonsterState::ConditionalBranch(ConditionalBranchState {
                    id: "ENTRY",
                    branches: sv![ConditionalBranch {
                        condition: ConditionFn::Stateless(always),
                        state_id: "PICK",
                    }],
                }),
            );
            MonsterAi::new_with_combat(states, "ENTRY", &CombatState::default())
        }

        let mut state = CombatState {
            rng: crate::dotnet_rng::Rng::new(0_i32),
            ..Default::default()
        };
        state.phase = CombatPhase::EnemyTurnExec;
        state.side = Side::Enemy;
        state.player.current_hp = 50;
        state.player.max_hp = 50;

        // The factory's pre-resolution must NOT have touched the run stream.
        let summon = state.spawn_enemy(crate::MonsterKind::ShrinkerBeetle);
        state.set_creature_ai(summon, branch_ai());
        assert_eq!(
            state.run_rng.monster_ai.counter(),
            0,
            "attaching an AI may not read the run stream"
        );

        roll_next_enemy_intents(&mut state);
        assert_eq!(
            state.run_rng.monster_ai.counter(),
            1,
            "the summon's branch initial owes exactly one run-stream read"
        );

        // And exactly once: the next pass is an ordinary follow-up roll, not a
        // second initial resolution.
        roll_next_enemy_intents(&mut state);
        assert_eq!(state.run_rng.monster_ai.counter(), 1, "no re-resolution");
    }

    #[test]
    fn turn_exec_advances_monster_ai_for_dsl_enemies() {
        use crate::monster_ai::{MonsterAi, MonsterState, MoveState};
        use smallvec::smallvec as sv;
        use std::collections::BTreeMap;

        fn noop(_: &mut CombatState, _: CreatureUid) {}

        let mut states = BTreeMap::new();
        states.insert(
            "A",
            MonsterState::Move(MoveState {
                id: "A",
                effect: noop,
                intents: sv![Intent::Defend { block: 0 }],
                follow_up: Some("B"),
                must_perform_once: false,
            }),
        );
        states.insert(
            "B",
            MonsterState::Move(MoveState {
                id: "B",
                effect: noop,
                intents: sv![Intent::Defend { block: 0 }],
                follow_up: Some("A"),
                must_perform_once: false,
            }),
        );
        let ai = MonsterAi::new(states, "A");
        assert_eq!(ai.current_move().id, "A");
        assert_eq!(ai.move_history().len(), 0);

        let mut state = CombatState {
            rng: crate::dotnet_rng::Rng::new(0_i32),
            ..Default::default()
        };
        state.phase = CombatPhase::EnemyTurnExec;
        state.side = Side::Enemy;
        state.player.current_hp = 50;
        state.player.max_hp = 50;
        state.player.max_energy = 3;
        let id = NonZeroU32::new(1).expect("non-zero");
        state.creatures.push(Creature {
            id,
            current_hp: 50,
            max_hp: 50,
            block: 0,
            powers: SmallVec::new(),
            species: Some(MonsterKind::ShrinkerBeetle),
            intent: Some(Intent::Defend { block: 0 }),
            intent_history: IntentHistory::default(),
            monster_id: crate::MonsterId("DslCycler"),
            ai: Some(ai),
        });
        state.enemy_uids.push(CreatureUid(id));

        // Bead `sts2-rs-c8why` follow-up: the next-intent roll now lives in
        // `enemy_turn_end` (after `after_turn_end`), so each enemy turn is
        // `enemy_turn_exec` (perform) + `enemy_turn_end` (roll). Drive both.
        let result = enemy_turn_exec(&mut state);
        assert_eq!(result, StepResult::Advanced);
        enemy_turn_end(&mut state);
        let ai_ref = state.creatures[0].ai.as_ref().expect("ai present");
        assert_eq!(ai_ref.move_history().len(), 1);
        assert_eq!(ai_ref.move_history()[0], "A");
        assert_eq!(ai_ref.current_move().id, "B");
        assert_eq!(state.creatures[0].intent, Some(Intent::Defend { block: 0 }));

        state.phase = CombatPhase::EnemyTurnExec;
        enemy_turn_exec(&mut state);
        enemy_turn_end(&mut state);
        let ai_ref = state.creatures[0].ai.as_ref().expect("ai present");
        assert_eq!(ai_ref.move_history().len(), 2);
        assert_eq!(ai_ref.move_history()[1], "B");
        assert_eq!(ai_ref.current_move().id, "A");

        state.phase = CombatPhase::EnemyTurnExec;
        enemy_turn_exec(&mut state);
        enemy_turn_end(&mut state);
        let ai_ref = state.creatures[0].ai.as_ref().expect("ai present");
        assert_eq!(ai_ref.move_history().len(), 3);
        assert_eq!(ai_ref.move_history()[2], "A");
        assert_eq!(ai_ref.current_move().id, "B");

        assert_eq!(state.player.current_hp, 50);
    }

    #[test]
    fn roll_next_intents_adds_painful_stabs_counter_to_multi_claw_hits() {
        use crate::monster_ai::{MonsterAi, MonsterState, MoveState};
        use smallvec::smallvec as sv;
        use std::collections::BTreeMap;

        fn noop(_: &mut CombatState, _: CreatureUid) {}

        fn build_state(claw_counter: i32) -> CombatState {
            let mut states = BTreeMap::new();
            states.insert(
                "MULTI_CLAW",
                MonsterState::Move(MoveState {
                    id: "MULTI_CLAW",
                    effect: noop,
                    intents: sv![Intent::MultiAttack {
                        damage: 10,
                        hits: 3
                    }],
                    follow_up: Some("MULTI_CLAW"),
                    must_perform_once: false,
                }),
            );
            let ai = MonsterAi::new(states, "MULTI_CLAW");

            let mut state = CombatState::default();
            let id = NonZeroU32::new(1).expect("non-zero");
            let pid = NonZeroU32::new(1).expect("non-zero");
            let mut powers: SmallVec<[PowerUid; 8]> = SmallVec::new();
            powers.push(PowerUid(pid));
            let mut power = Power::new(pid, PowerKind::PainfulStabs, 1);
            power.counter = claw_counter;
            state.powers.push(power);
            state.creatures.push(Creature {
                id,
                current_hp: 200,
                max_hp: 200,
                block: 0,
                powers,
                species: Some(MonsterKind::ShrinkerBeetle),
                intent: None,
                intent_history: IntentHistory::default(),
                monster_id: crate::MonsterId("TestSubject"),
                ai: Some(ai),
            });
            state.enemy_uids.push(CreatureUid(id));
            state
        }

        // Counter 0 → base telegraph.
        let mut state = build_state(0);
        roll_next_enemy_intents(&mut state);
        assert_eq!(
            state.creatures[0].intent,
            Some(Intent::MultiAttack {
                damage: 10,
                hits: 3
            }),
            "counter 0 keeps the base 3-hit telegraph"
        );

        // Counter 2 (two MULTI_CLAWs performed) → 3 + 2 hits.
        let mut state = build_state(2);
        roll_next_enemy_intents(&mut state);
        assert_eq!(
            state.creatures[0].intent,
            Some(Intent::MultiAttack {
                damage: 10,
                hits: 5
            }),
            "PainfulStabs counter is added to the telegraphed hit count"
        );
    }

    /// Bead `sts2-rs-iod` regression guard: when `creature.ai.is_none()`,
    /// Step 4 MUST keep using the legacy `MonsterKind::roll_intent`
    /// path with the persisted `intent_history`. Re-locks the existing
    /// o7r invariant from a different angle.
    #[test]
    fn turn_exec_legacy_path_unchanged_when_ai_is_none() {
        let mut state =
            state_for_enemy_turn_exec(1, MonsterKind::ShrinkerBeetle, Intent::Attack { damage: 6 });
        assert!(state.creatures[0].ai.is_none());

        enemy_turn_exec(&mut state);
        // Bead `sts2-rs-c8why`: the roll moved to `enemy_turn_end`.
        enemy_turn_end(&mut state);

        // No-AI path: the post-turn-end roll uses
        // `MonsterKind::roll_intent` placeholder (Attack 5 for
        // ShrinkerBeetle).
        assert_eq!(
            state.creatures[0].intent,
            Some(Intent::Attack { damage: 5 })
        );
        assert_eq!(state.creatures[0].intent_history.turn_index, 1);
    }

    /// If an attack drops the player to 0 HP mid-loop,
    /// `enemy_turn_exec` returns `CombatLost` immediately and does NOT
    /// roll the next intent for any enemy. Mirrors Python's
    /// `if self.is_over: return` short-circuit at combat.py:1081-1082.
    #[test]
    fn enemy_turn_exec_returns_combat_lost_if_player_dies_mid_loop() {
        let mut state =
            state_for_enemy_turn_exec(2, MonsterKind::ShrinkerBeetle, Intent::Attack { damage: 6 });
        state.player.current_hp = 5; // Cultist 0 deals 6 damage → player to 0.

        let result = enemy_turn_exec(&mut state);

        assert_eq!(result, StepResult::CombatLost);
        assert_eq!(state.player.current_hp, 0);
        assert!(state.is_over);
        assert!(!state.player_won);
        // Phase NOT advanced — caller decides what to do with a
        // resolved combat (the play loop handles `Resolved` projection).
        assert_eq!(state.phase, CombatPhase::EnemyTurnExec);
    }

    /// Phase advances `EnemyTurnExec` -> `EnemyTurnEnd` after a clean
    /// per-enemy walk. P3-6 (sts2-rs-p1n) consumes `EnemyTurnEnd`.
    #[test]
    fn enemy_turn_exec_advances_phase_to_enemy_turn_end() {
        let mut state =
            state_for_enemy_turn_exec(1, MonsterKind::ShrinkerBeetle, Intent::Attack { damage: 1 });
        assert_eq!(state.phase, CombatPhase::EnemyTurnExec);

        let result = enemy_turn_exec(&mut state);

        assert_eq!(result, StepResult::Advanced);
        assert_eq!(state.phase, CombatPhase::EnemyTurnEnd);
    }

    /// `is_over=true` short-circuits `enemy_turn_exec` to the matching
    /// `CombatWon` / `CombatLost` without firing any per-enemy intent
    /// or rolling the next intent. Defensive guard mirroring the other
    /// phase fns.
    #[test]
    fn enemy_turn_exec_short_circuits_when_combat_over_won() {
        let mut state =
            state_for_enemy_turn_exec(1, MonsterKind::ShrinkerBeetle, Intent::Attack { damage: 6 });
        state.is_over = true;
        state.player_won = true;

        let result = enemy_turn_exec(&mut state);

        assert_eq!(result, StepResult::CombatWon);
        // No mutation: player HP / phase / intent unchanged.
        assert_eq!(state.player.current_hp, 50);
        assert_eq!(state.phase, CombatPhase::EnemyTurnExec);
        assert_eq!(
            state.creatures[0].intent,
            Some(Intent::Attack { damage: 6 })
        );
    }

    #[test]
    fn enemy_turn_exec_short_circuits_when_combat_over_lost() {
        let mut state =
            state_for_enemy_turn_exec(1, MonsterKind::ShrinkerBeetle, Intent::Attack { damage: 6 });
        state.is_over = true;
        state.player_won = false;

        let result = enemy_turn_exec(&mut state);

        assert_eq!(result, StepResult::CombatLost);
        assert_eq!(state.player.current_hp, 50);
        assert_eq!(state.phase, CombatPhase::EnemyTurnExec);
    }

    /// Dead enemies (`current_hp == 0`) are skipped by both the perform
    /// loop AND the post-walk roll. Mirrors Python's `self.alive_enemies`
    /// filter at `combat.py:1074-1086`.
    #[test]
    fn enemy_turn_exec_skips_dead_enemies() {
        let mut state =
            state_for_enemy_turn_exec(2, MonsterKind::ShrinkerBeetle, Intent::Attack { damage: 6 });
        // Enemy 0 alive at full HP; enemy 1 dead.
        state.creatures[1].current_hp = 0;
        // Mark a sentinel intent on the dead enemy that we'll verify is
        // NOT touched (no roll happened).
        state.creatures[1].intent = Some(Intent::Attack { damage: 999 });

        enemy_turn_exec(&mut state);
        // Bead `sts2-rs-c8why`: the next-intent roll moved to `enemy_turn_end`.
        enemy_turn_end(&mut state);

        // Player took damage from the alive enemy only (not 12).
        assert_eq!(state.player.current_hp, 44);
        // Bead sts2-rs-o7r: alive enemy's intent reflects the persisted
        // After performing the attack, the next-intent roll lands on
        // the `MonsterKind::roll_intent` placeholder for ShrinkerBeetle
        // (Attack 5).
        assert_eq!(
            state.creatures[0].intent,
            Some(Intent::Attack { damage: 5 })
        );
        // Dead enemy's intent was NOT re-rolled — stays at the sentinel.
        assert_eq!(
            state.creatures[1].intent,
            Some(Intent::Attack { damage: 999 }),
        );
    }

    /// Non-attack intents (Defend / Buff / Debuff / `DebuffStrong` /
    /// Sleep / Stun / `StatusCard` / Unknown) are stub no-ops at this
    /// Phase-3 pin: player HP / block unchanged, but the post-loop
    /// next-intent roll still fires. Locks the structural call site
    /// for Phase-5 `effect_fn` DSL extension.
    #[test]
    fn enemy_turn_exec_stubs_non_attack_intents() {
        for stub_intent in [
            Intent::Defend { block: 0 },
            Intent::Buff {
                kind: PowerKind::Strength,
                amount: 0,
            },
            Intent::Debuff {
                kind: PowerKind::Weak,
                amount: 0,
            },
            Intent::DebuffStrong,
            Intent::Sleep,
            Intent::Stun,
            Intent::StatusCard,
            Intent::Unknown,
        ] {
            let mut state = state_for_enemy_turn_exec(1, MonsterKind::ShrinkerBeetle, stub_intent);

            let result = enemy_turn_exec(&mut state);

            assert_eq!(result, StepResult::Advanced, "intent {stub_intent:?}");
            // Player untouched.
            assert_eq!(
                state.player.current_hp, 50,
                "intent {stub_intent:?} should not damage player"
            );
            assert_eq!(state.player.block, 0, "intent {stub_intent:?}");
            // Phase advanced; next intent rolled.
            assert_eq!(state.phase, CombatPhase::EnemyTurnEnd);
            assert!(state.creatures[0].intent.is_some());
        }
    }

    #[test]
    fn enemy_turn_exec_walks_every_alive_enemy() {
        let mut state =
            state_for_enemy_turn_exec(3, MonsterKind::ShrinkerBeetle, Intent::Attack { damage: 6 });

        enemy_turn_exec(&mut state);
        // Bead `sts2-rs-c8why`: the next-intent roll moved to `enemy_turn_end`.
        enemy_turn_end(&mut state);

        // 50 - (3 * 6) = 32.
        assert_eq!(state.player.current_hp, 32);
        for c in &state.creatures {
            assert_eq!(c.intent, Some(Intent::Attack { damage: 5 }));
            assert_eq!(c.intent_history.turn_index, 1);
        }
    }

    /// Determinism: same seed + same input state -> same final state.
    /// Locks the property for Phase-5 RNG-driven `roll_intent` paths
    /// (e.g., `JawWorm`'s weighted picker) once `IntentHistory`
    /// persistence lands.
    #[test]
    fn enemy_turn_exec_is_deterministic_given_seed() {
        let mut a = state_for_enemy_turn_exec(
            2,
            MonsterKind::FuzzyWurmCrawler,
            Intent::Attack { damage: 11 },
        );
        let mut b = a.clone();

        enemy_turn_exec(&mut a);
        enemy_turn_exec(&mut b);

        assert_eq!(a.player.current_hp, b.player.current_hp);
        assert_eq!(a.phase, b.phase);
        for (ca, cb) in a.creatures.iter().zip(b.creatures.iter()) {
            assert_eq!(ca.intent, cb.intent);
            assert_eq!(ca.current_hp, cb.current_hp);
        }
    }

    #[test]
    fn enemy_turn_exec_revives_illusion_at_zero_hp_to_full() {
        let mut state = state_for_enemy_turn_exec(0, MonsterKind::ShrinkerBeetle, Intent::Unknown);

        // Reviving illusion: ShrinkerBeetle (legacy roll_intent) at 0 HP
        // carrying IllusionPower. Its intent is a lethal attack to prove
        // the revive consumes its turn (it must NOT hit the player).
        let illusion_id = NonZeroU32::new(1).expect("non-zero");
        let illusion_power = PowerUid::new(100).expect("non-zero");
        let mut illusion_powers: SmallVec<[PowerUid; 8]> = SmallVec::new();
        illusion_powers.push(illusion_power);
        state.powers.push(Power {
            id: illusion_power.0,
            kind: PowerKind::Illusion,
            amount: 1,
            counter: 0,
            applier: None,
            skip_next_tick: false,
        });
        state.creatures.push(Creature {
            id: illusion_id,
            current_hp: 0,
            max_hp: 6,
            block: 0,
            powers: illusion_powers,
            species: Some(MonsterKind::ShrinkerBeetle),
            intent: Some(Intent::Attack { damage: 99 }),
            intent_history: IntentHistory::default(),
            monster_id: crate::MonsterId("ShrinkerBeetle"),
            ai: None,
        });
        state.enemy_uids.push(CreatureUid(illusion_id));

        // Live primary enemy (slot 1) that attacks for 6.
        let primary_id = NonZeroU32::new(2).expect("non-zero");
        state.creatures.push(Creature {
            id: primary_id,
            current_hp: 50,
            max_hp: 50,
            block: 0,
            powers: SmallVec::new(),
            species: Some(MonsterKind::ShrinkerBeetle),
            intent: Some(Intent::Attack { damage: 6 }),
            intent_history: IntentHistory::default(),
            monster_id: crate::MonsterId("ShrinkerBeetle"),
            ai: None,
        });
        state.enemy_uids.push(CreatureUid(primary_id));

        enemy_turn_exec(&mut state);

        // Illusion revived to full HP (max_hp), not its old 0.
        let illusion = state
            .creatures
            .iter()
            .find(|c| c.id == illusion_id)
            .expect("illusion present");
        assert_eq!(illusion.current_hp, 6, "illusion must revive to max_hp");

        // The illusion's lethal 99-damage intent did NOT fire - only the
        // primary's 6 landed (50 - 6 = 44). Reviving consumes the turn.
        assert_eq!(
            state.player.current_hp, 44,
            "only the primary's 6 damage should land; the revived illusion must not also attack"
        );
    }

    // ── P3-6 (sts2-rs-p1n) enemy_turn_end ───────────────────────────────

    /// Build a `CombatState` ready to invoke `enemy_turn_end`. Phase set
    /// to `EnemyTurnEnd`, side to `Enemy`, round = 1, RNG seeded for
    /// determinism.
    fn state_for_enemy_turn_end() -> CombatState {
        let mut state = CombatState {
            rng: crate::dotnet_rng::Rng::new(0_i32),
            ..Default::default()
        };
        state.phase = CombatPhase::EnemyTurnEnd;
        state.side = Side::Enemy;
        state.round = 1;
        state.player.current_hp = 50;
        state.player.max_hp = 50;
        state
    }

    fn state_for_enemy_turn_end_with_cultist_vuln(amount: i32) -> CombatState {
        let mut state = state_for_enemy_turn_end();
        let creature_id = NonZeroU32::new(1).expect("non-zero");
        let power_uid = PowerUid::new(10).expect("non-zero");
        let mut powers: SmallVec<[PowerUid; 8]> = SmallVec::new();
        powers.push(power_uid);
        state.creatures.push(Creature {
            id: creature_id,
            current_hp: 48,
            max_hp: 48,
            block: 0,
            powers,
            species: Some(MonsterKind::ShrinkerBeetle),
            intent: Some(Intent::Buff {
                kind: PowerKind::Strength,
                amount: 0,
            }),
            intent_history: IntentHistory::default(),
            monster_id: crate::MonsterId("ShrinkerBeetle"),
            ai: None,
        });
        state.enemy_uids.push(CreatureUid(creature_id));
        state.powers.push(Power {
            id: power_uid.0,
            kind: PowerKind::Vulnerable,
            amount,
            counter: 0,
            applier: None,
            skip_next_tick: false,
        });
        state
    }

    /// `enemy_turn_end` advances `EnemyTurnEnd` -> `PlayerTurnStart` and
    /// increments `round` by 1 on a clean walk. Mirrors Python's
    /// `combat.py:1088-1095 + 976-980` post-condition: the next call to
    /// `_start_player_turn` sees `round_number = old + 1`.
    #[test]
    fn enemy_turn_end_increments_round_and_returns_to_player_turn_start() {
        let mut state = state_for_enemy_turn_end();
        assert_eq!(state.round, 1);
        assert_eq!(state.phase, CombatPhase::EnemyTurnEnd);

        let result = enemy_turn_end(&mut state);

        assert_eq!(result, StepResult::Advanced);
        assert_eq!(state.round, 2, "round should bump from 1 to 2");
        assert_eq!(
            state.phase,
            CombatPhase::PlayerTurnStart,
            "phase should advance to PlayerTurnStart for the next round",
        );
    }

    #[test]
    fn enemy_turn_end_ticks_vulnerable_on_enemy() {
        let mut state = state_for_enemy_turn_end_with_cultist_vuln(2);

        enemy_turn_end(&mut state);

        let vuln = state
            .powers
            .iter()
            .find(|p| p.kind == PowerKind::Vulnerable)
            .expect("Vulnerable instance should still be present (Python keeps stale)");
        assert_eq!(
            vuln.amount, 1,
            "Vulnerable(2) should tick down to Vulnerable(1) at enemy turn-end",
        );
    }

    #[test]
    fn enemy_turn_end_removes_zero_amount_debuff() {
        let mut state = state_for_enemy_turn_end_with_cultist_vuln(1);

        enemy_turn_end(&mut state);

        assert!(
            !state.powers.iter().any(|p| p.kind == PowerKind::Vulnerable),
            "Vulnerable(1) ticking to 0 must be removed from the power arena",
        );

        // And it must not serialize (it's gone, not just amount-0-filtered).
        let serialized = crate::parity::combat_state_to_bridge_state(&state);
        let enemies = serialized
            .get("enemies")
            .and_then(|v| v.as_array())
            .expect("enemies array");
        let cultist = &enemies[0];
        let powers = cultist
            .get("powers")
            .and_then(|v| v.as_array())
            .expect("powers array");
        assert!(powers.is_empty(), "removed Vulnerable must not serialize");
    }

    #[test]
    fn enemy_turn_end_repeated_ticks_clamp_at_zero() {
        let mut state = state_for_enemy_turn_end_with_cultist_vuln(1);

        // First tick: 1 -> 0 removes the debuff (bead sts2-rs-o1mwv C.4
        // follow-up). Subsequent ticks must be safe no-ops (no power to
        // tick, no underflow / panic).
        for _ in 0..6 {
            enemy_turn_end(&mut state);
            // Reset phase back to EnemyTurnEnd so we can drive the listener again.
            state.phase = CombatPhase::EnemyTurnEnd;
        }

        assert!(
            !state.powers.iter().any(|p| p.kind == PowerKind::Vulnerable),
            "Vulnerable removed after its first tick to 0; repeated ticks stay safe",
        );
    }

    /// Player-owned Vulnerable also ticks at the enemy turn-end boundary.
    /// Mirrors Python's `fire_after_turn_end(side=ENEMY)` synthetic guard
    /// at `hooks.py:391-403`: the `on_turn_end_enemy_side` walk fires
    /// for EVERY power-listener regardless of `owner.side`, not just
    /// enemy-owned ones.
    #[test]
    fn enemy_turn_end_ticks_player_owned_vulnerable_too() {
        let mut state = state_for_enemy_turn_end();
        let power_uid = PowerUid::new(10).expect("non-zero");
        state.powers.push(Power {
            id: power_uid.0,
            kind: PowerKind::Vulnerable,
            amount: 3,
            counter: 0,
            applier: None,
            skip_next_tick: false,
        });
        state.player.powers.push(power_uid);

        enemy_turn_end(&mut state);

        let vuln = state
            .powers
            .iter()
            .find(|p| p.kind == PowerKind::Vulnerable)
            .expect("Vulnerable instance still attached");
        assert_eq!(
            vuln.amount, 2,
            "player-owned Vulnerable(3) ticks to Vulnerable(2) at enemy turn-end",
        );
    }

    /// Weak and Frail tick down on the same enemy-turn-end boundary as
    /// Vulnerable. Locks the per-power tick-down map against Python's
    /// `WeakPower.on_turn_end_enemy_side` (common.py:101-105) and
    /// `FrailPower.on_turn_end_enemy_side` (common.py:125-129).
    #[test]
    fn enemy_turn_end_ticks_weak_and_frail() {
        let mut state = state_for_enemy_turn_end();
        let weak_uid = PowerUid::new(10).expect("non-zero");
        let frail_uid = PowerUid::new(11).expect("non-zero");
        state.powers.push(Power {
            id: weak_uid.0,
            kind: PowerKind::Weak,
            amount: 2,
            counter: 0,
            applier: None,
            skip_next_tick: false,
        });
        state.powers.push(Power {
            id: frail_uid.0,
            kind: PowerKind::Frail,
            amount: 1,
            counter: 0,
            applier: None,
            skip_next_tick: false,
        });
        state.player.powers.push(weak_uid);
        state.player.powers.push(frail_uid);

        enemy_turn_end(&mut state);

        let weak = state
            .powers
            .iter()
            .find(|p| p.kind == PowerKind::Weak)
            .expect("Weak instance attached");
        assert_eq!(weak.amount, 1, "Weak(2) ticks to Weak(1)");
        assert!(
            !state.powers.iter().any(|p| p.kind == PowerKind::Frail),
            "Frail(1) ticking to 0 must be removed",
        );
    }

    /// `is_over=true` short-circuits `enemy_turn_end` to the matching
    /// `CombatWon` / `CombatLost` without firing hooks, ticking debuffs,
    /// or advancing phase. Defensive guard mirroring the other phase fns.
    #[test]
    fn enemy_turn_end_short_circuits_when_combat_over_won() {
        let mut state = state_for_enemy_turn_end_with_cultist_vuln(2);
        state.is_over = true;
        state.player_won = true;

        let result = enemy_turn_end(&mut state);

        assert_eq!(result, StepResult::CombatWon);
        // Phase / round unchanged; Vulnerable did NOT tick.
        assert_eq!(state.phase, CombatPhase::EnemyTurnEnd);
        assert_eq!(state.round, 1);
        let vuln = state
            .powers
            .iter()
            .find(|p| p.kind == PowerKind::Vulnerable)
            .unwrap();
        assert_eq!(
            vuln.amount, 2,
            "tick-down skipped on combat-over short-circuit"
        );
    }

    #[test]
    fn enemy_turn_end_short_circuits_when_combat_over_lost() {
        let mut state = state_for_enemy_turn_end_with_cultist_vuln(2);
        state.is_over = true;
        state.player_won = false;

        let result = enemy_turn_end(&mut state);

        assert_eq!(result, StepResult::CombatLost);
        assert_eq!(state.phase, CombatPhase::EnemyTurnEnd);
        assert_eq!(state.round, 1);
    }

    #[test]
    fn player_defeat_clears_player_powers() {
        let mut state = state_with_cultists(1);
        state.player.max_hp = 80;
        state.player.current_hp = 30;

        // Establish the player mirror creature (alive, so the apply lands).
        let player_id = NonZeroU32::new(100).expect("non-zero");
        state.creatures.push(Creature {
            id: player_id,
            current_hp: 30,
            max_hp: 80,
            block: 0,
            powers: SmallVec::new(),
            species: Some(MonsterKind::Nibbit),
            intent: None,
            intent_history: IntentHistory::default(),
            monster_id: crate::MonsterId("Player"),
            ai: None,
        });
        state.player.creature_uid = Some(CreatureUid(player_id));

        // Mirror-surface power (Strength → allocates power id 1).
        crate::card_effects::apply_power_to_creature(
            &mut state,
            CreatureUid(player_id),
            PowerKind::Strength,
            2,
        );
        // Legacy-surface power: monster-applied Constrict (the real-bug path),
        // injected with a high id so it can't collide with the allocator.
        let cpow = crate::PowerUid::new(9999).expect("non-zero");
        state.powers.push(crate::Power {
            id: cpow.0,
            kind: PowerKind::Constrict,
            amount: 9,
            counter: 0,
            applier: Some(state.enemy_uids[0]),
            skip_next_tick: false,
        });
        state.player.powers.push(cpow);

        assert!(
            !state.player.powers.is_empty(),
            "precondition: player carries powers before death"
        );

        // Player dies (e.g. to Constrict's end-of-turn self-damage).
        state.player.current_hp = 0;
        let mirror_idx = state
            .creatures
            .iter()
            .position(|c| c.id == player_id)
            .expect("mirror present");
        state.creatures[mirror_idx].current_hp = 0;

        let result = check_combat_end(&mut state);

        assert_eq!(result, StepResult::CombatLost);
        assert!(state.is_over && !state.player_won);
        assert!(
            state.player.powers.is_empty(),
            "legacy player.powers not cleared on defeat"
        );
        let mirror = state
            .creatures
            .iter()
            .find(|c| c.id == player_id)
            .expect("mirror present");
        assert!(
            mirror.powers.is_empty(),
            "player mirror-creature powers not cleared on defeat"
        );
        assert!(
            state
                .powers
                .iter()
                .all(|p| p.kind != PowerKind::Constrict && p.kind != PowerKind::Strength),
            "central power rows not unlinked on defeat"
        );
    }

    #[test]
    fn vulnerable_does_not_tick_on_apply_damage_alone() {
        let mut state = state_for_enemy_turn_end_with_cultist_vuln(2);
        // Apply damage without invoking enemy_turn_end.
        let cultist_uid = state.enemy_uids[0];
        crate::damage::apply_damage(
            &mut state,
            crate::hooks::CreatureRef::Player,
            cultist_uid,
            6,
            crate::hooks::ValueProps::MOVE,
            None,
        );

        let vuln = state
            .powers
            .iter()
            .find(|p| p.kind == PowerKind::Vulnerable)
            .unwrap();
        assert_eq!(
            vuln.amount, 2,
            "apply_damage alone must NOT tick Vulnerable (preserves VTHIN-2 byte-equality)",
        );
    }

    /// Determinism: same seed + same input state -> same final state.
    /// Two state copies seeded identically must produce byte-equal
    /// post-condition (round + phase + power amounts).
    #[test]
    fn enemy_turn_end_is_deterministic_given_seed() {
        let mut a = state_for_enemy_turn_end_with_cultist_vuln(3);
        let mut b = a.clone();

        enemy_turn_end(&mut a);
        enemy_turn_end(&mut b);

        assert_eq!(a.round, b.round);
        assert_eq!(a.phase, b.phase);
        assert_eq!(a.powers, b.powers);
        for (ca, cb) in a.creatures.iter().zip(b.creatures.iter()) {
            assert_eq!(ca.current_hp, cb.current_hp);
            assert_eq!(ca.intent, cb.intent);
        }
    }

    /// `enemy_turn_end` does NOT modify any pile (hand / draw / discard
    /// / exhaust / play) at this Rust pin. The Phase-6 stub for
    /// `_cleanup_cards_end_of_turn` is structurally present but a no-op;
    /// this test locks the no-op behavior so a future Phase-6 revision
    /// won't silently regress pile state at this boundary.
    #[test]
    fn enemy_turn_end_runs_cleanup_on_all_piles_noop_at_phase3_pin() {
        let mut state = state_for_enemy_turn_end();
        // Pre-populate piles to verify they are NOT touched by the
        // Phase-6 cleanup stub.
        state.player.hand.push(CardUid::new(1).unwrap());
        state.player.draw.push(CardUid::new(2).unwrap());
        state.player.discard.push(CardUid::new(3).unwrap());
        state.player.exhaust.push(CardUid::new(4).unwrap());

        enemy_turn_end(&mut state);

        assert_eq!(state.player.hand.len(), 1);
        assert_eq!(state.player.draw.len(), 1);
        assert_eq!(state.player.discard.len(), 1);
        assert_eq!(state.player.exhaust.len(), 1);
    }

    // ── P3-7 (sts2-rs-e3k) check_combat_end + end_turn_dispatch ─────────

    /// `check_combat_end` returns `CombatWon` and sets `is_over=true /
    /// player_won=true` when every enemy in `state.enemy_uids` has
    /// `current_hp <= 0`. Mirrors Python's
    /// `combat.py:_check_combat_end` (line 2456) where
    /// `not self.alive_enemies and not should_stop_combat_ending` triggers
    /// `_end_combat(player_won=True)`.
    #[test]
    fn check_combat_end_returns_combat_won_when_all_enemies_dead() {
        let mut state = state_for_enemy_turn_exec(
            2,
            MonsterKind::ShrinkerBeetle,
            Intent::Buff {
                kind: PowerKind::Strength,
                amount: 0,
            },
        );
        state.creatures[0].current_hp = 0;
        state.creatures[1].current_hp = 0;
        state.player.current_hp = 30; // alive

        let result = check_combat_end(&mut state);

        assert_eq!(result, StepResult::CombatWon);
        assert!(state.is_over, "is_over should be set after victory");
        assert!(state.player_won, "player_won should be true on victory");
    }

    #[test]
    #[serial_test::serial(global_registry)]
    fn check_combat_end_infested_death_spawns_then_resolves_when_cleared() {
        fn spawn_one(state: &mut CombatState, _owner: CreatureUid) {
            let _ = state.spawn_enemy(MonsterKind::Wriggler);
        }
        crate::enemy_death_effects::register(PowerKind::Infested, spawn_one);

        let mut state = state_for_enemy_turn_exec(1, MonsterKind::PhrogParasite, Intent::Stun);
        let phrog = state.enemy_uids[0];
        crate::card_effects::apply_power_to_creature(&mut state, phrog, PowerKind::Infested, 4);
        state.creatures[0].current_hp = 0; // phrog dies
        state.player.current_hp = 30; // alive

        // First check: phrog dead, second phase fires, reinforcement spawns.
        let result = check_combat_end(&mut state);
        assert_eq!(
            result,
            StepResult::Advanced,
            "combat continues while the spawned reinforcement lives"
        );
        assert!(
            !state.is_over,
            "is_over must stay false during second phase"
        );
        let alive = state
            .enemy_uids
            .iter()
            .filter(|u| {
                state
                    .creatures
                    .iter()
                    .any(|c| c.id == u.0 && c.current_hp > 0)
            })
            .count();
        assert_eq!(alive, 1, "exactly the spawned reinforcement is alive");
        assert!(
            state
                .powers
                .iter()
                .any(|p| p.kind == PowerKind::Infested && p.amount == 0),
            "trigger power zeroed so it cannot re-summon"
        );

        // Kill the reinforcement; the zeroed Infested must NOT re-summon.
        for c in &mut state.creatures {
            c.current_hp = 0;
        }
        let result2 = check_combat_end(&mut state);
        assert_eq!(result2, StepResult::CombatWon, "no re-summon → victory");
        assert!(state.is_over && state.player_won);
    }

    #[test]
    #[serial_test::serial(global_registry)]
    fn check_combat_end_primary_death_kills_surviving_minions() {
        let mut state = state_for_enemy_turn_exec(2, MonsterKind::ShrinkerBeetle, Intent::Stun);
        // Tag the second enemy as a minion (secondary); leave it alive.
        let minion_uid = state.enemy_uids[1];
        crate::card_effects::apply_power_to_creature(&mut state, minion_uid, PowerKind::Minion, 1);
        // The primary (index 0) dies; the minion stays alive.
        state.creatures[0].current_hp = 0;
        state.player.current_hp = 30;
        assert!(
            state
                .creatures
                .iter()
                .find(|c| c.id == minion_uid.0)
                .is_some_and(|c| c.current_hp > 0),
            "fixture: minion starts alive"
        );

        let result = check_combat_end(&mut state);

        assert_eq!(
            result,
            StepResult::CombatWon,
            "last primary dead + only minion alive must resolve as victory"
        );
        assert!(state.is_over && state.player_won, "victory flags set");
        let minion_hp = state
            .creatures
            .iter()
            .find(|c| c.id == minion_uid.0)
            .map_or(99, |c| c.current_hp);
        assert!(
            minion_hp <= 0,
            "surviving minion must be killed when the last primary dies (C# Kill(teammates))"
        );
    }

    /// Guard for `sts2-rs-jjwam`: a live PRIMARY enemy keeps combat going even
    /// when a minion is also alive — the collapse only fires once ALL primary
    /// enemies are dead.
    #[test]
    #[serial_test::serial(global_registry)]
    fn check_combat_end_minion_collapse_requires_all_primaries_dead() {
        let mut state = state_for_enemy_turn_exec(2, MonsterKind::ShrinkerBeetle, Intent::Stun);
        let minion_uid = state.enemy_uids[1];
        crate::card_effects::apply_power_to_creature(&mut state, minion_uid, PowerKind::Minion, 1);
        // Primary (index 0) still alive; minion alive too.
        state.player.current_hp = 30;

        let result = check_combat_end(&mut state);

        assert_eq!(
            result,
            StepResult::Advanced,
            "a live primary keeps combat going regardless of minions"
        );
        assert!(!state.is_over, "no premature victory while a primary lives");
    }

    /// `check_combat_end` returns `CombatLost` and sets `is_over=true /
    /// player_won=false` when `state.player.current_hp <= 0`. Mirrors
    /// Python's `_check_combat_end` (line 2455) where the
    /// `_get_first_dead_primary_player` branch fires
    /// `_end_combat(player_won=False)`.
    #[test]
    #[serial_test::serial(global_registry)]
    fn check_combat_end_returns_combat_lost_when_player_dead() {
        let mut state = state_for_enemy_turn_exec(
            1,
            MonsterKind::ShrinkerBeetle,
            Intent::Buff {
                kind: PowerKind::Strength,
                amount: 0,
            },
        );
        state.player.current_hp = 0;

        let result = check_combat_end(&mut state);

        assert_eq!(result, StepResult::CombatLost);
        assert!(state.is_over);
        assert!(!state.player_won);
    }

    /// `should_die_late` listener that heals the player and votes
    /// prevent — stands in for LizardTail's canonical revive
    /// behaviour. Bead `sts2-rs-p62n0`.
    fn h_revive_player_to_30(state: &mut crate::CombatState) -> crate::EffectResult {
        state.player.current_hp = 30;
        crate::EffectResult::Resolved
    }

    /// Abstain stand-in installed at end-of-test to clear the
    /// prevent listener (the channel registry is a process-global
    /// static; sibling death-flip tests rely on the empty state).
    fn h_should_die_late_clear(_state: &mut crate::CombatState) -> crate::EffectResult {
        crate::EffectResult::NotImplemented
    }

    /// `check_combat_end` skips the combat-lost flip when a
    /// `should_die_late` listener heals the player above 0 HP and
    /// votes prevent — mirrors Python's `core/combat.py:3122-3123`
    /// intercept. Bead `sts2-rs-p62n0`.
    ///
    /// Cleans up the listener at the end so sibling tests
    /// (`check_combat_end_returns_combat_lost_when_player_dead`,
    /// `..._treats_negative_player_hp_as_dead`) see an
    /// abstain-only / empty bus and still hit the standard death-
    /// flip path.
    #[test]
    #[serial_test::serial(global_registry)]
    fn check_combat_end_prevented_by_should_die_late_listener() {
        use crate::relic_effects::{register_should_die_late, ShouldDieLateFn};
        use crate::RelicId;

        register_should_die_late(
            RelicId::LizardTail,
            h_revive_player_to_30 as ShouldDieLateFn,
        );

        let mut state = state_for_enemy_turn_exec(
            1,
            MonsterKind::ShrinkerBeetle,
            Intent::Buff {
                kind: PowerKind::Strength,
                amount: 0,
            },
        );
        state.player.current_hp = 0;

        let result = check_combat_end(&mut state);

        assert_eq!(
            result,
            StepResult::Advanced,
            "should_die_late + heal must skip the CombatLost flip"
        );
        assert!(!state.is_over, "combat must NOT be flagged over");
        assert_eq!(
            state.player.current_hp, 30,
            "listener's mid-call heal must persist"
        );

        // Cleanup: re-register an abstain listener so the global
        // bus doesn't leak the prevent vote into sibling tests.
        register_should_die_late(
            RelicId::LizardTail,
            h_should_die_late_clear as ShouldDieLateFn,
        );
    }

    /// Negative HP also triggers the player-death branch. Defensive —
    /// Python's `apply_damage` clamps at 0 but a future Rust caller might
    /// not, and the predicate is documented as `<= 0`.
    #[test]
    #[serial_test::serial(global_registry)]
    fn check_combat_end_treats_negative_player_hp_as_dead() {
        let mut state = state_for_enemy_turn_exec(
            1,
            MonsterKind::ShrinkerBeetle,
            Intent::Buff {
                kind: PowerKind::Strength,
                amount: 0,
            },
        );
        state.player.current_hp = -5;

        let result = check_combat_end(&mut state);

        assert_eq!(result, StepResult::CombatLost);
        assert!(!state.player_won);
    }

    /// `check_combat_end` returns `Advanced` (no mutation) when both
    /// the player AND at least one enemy are alive. Locks the
    /// "combat ongoing" branch.
    #[test]
    fn check_combat_end_returns_advanced_when_combat_ongoing() {
        let mut state = state_for_enemy_turn_exec(
            2,
            MonsterKind::ShrinkerBeetle,
            Intent::Buff {
                kind: PowerKind::Strength,
                amount: 0,
            },
        );
        // Mixed alive/dead — at least one alive enemy keeps combat ongoing.
        state.creatures[0].current_hp = 50;
        state.creatures[1].current_hp = 0;
        state.player.current_hp = 30;

        let result = check_combat_end(&mut state);

        assert_eq!(result, StepResult::Advanced);
        assert!(
            !state.is_over,
            "is_over should NOT be set on ongoing combat"
        );
        assert!(!state.player_won);
    }

    /// `check_combat_end` is idempotent: calling it twice on a resolved
    /// `(is_over=true, player_won=true)` state returns `CombatWon` both
    /// times WITHOUT re-firing the `after_combat_victory` /
    /// `after_combat_end` hooks. Critical for Phase-7 listener bodies
    /// that increment counters or grant rewards (e.g. `BurningBlood`'s
    /// HEAL=6 fires on the FIRST victory only).
    ///
    /// At this Rust pin the dispatchers are no-op walks, so re-firing
    /// is harmless from a correctness standpoint, but the idempotency
    /// guarantee is part of the helper's contract — locked here.
    #[test]
    fn check_combat_end_idempotent_on_already_over_won() {
        let mut state = state_for_enemy_turn_exec(
            1,
            MonsterKind::ShrinkerBeetle,
            Intent::Buff {
                kind: PowerKind::Strength,
                amount: 0,
            },
        );
        state.is_over = true;
        state.player_won = true;
        // Player at full HP (would NOT trigger CombatLost) and enemy
        // alive (would NOT trigger CombatWon) — but is_over already set,
        // so the helper returns the recorded outcome without re-checking.
        state.player.current_hp = 50;
        state.creatures[0].current_hp = 50;

        let result = check_combat_end(&mut state);

        assert_eq!(result, StepResult::CombatWon);
        // State unchanged.
        assert!(state.is_over);
        assert!(state.player_won);
    }

    /// Same idempotency guarantee for the `CombatLost` recorded outcome.
    #[test]
    fn check_combat_end_idempotent_on_already_over_lost() {
        let mut state = state_for_enemy_turn_exec(
            1,
            MonsterKind::ShrinkerBeetle,
            Intent::Buff {
                kind: PowerKind::Strength,
                amount: 0,
            },
        );
        state.is_over = true;
        state.player_won = false;
        state.player.current_hp = 50; // alive but is_over short-circuits
        state.creatures[0].current_hp = 50;

        let result = check_combat_end(&mut state);

        assert_eq!(result, StepResult::CombatLost);
        assert!(state.is_over);
        assert!(!state.player_won);
    }

    /// Player-death branch takes priority over the all-enemies-dead
    /// branch. If both predicates match (player.hp <= 0 AND no alive
    /// enemies), the helper returns `CombatLost`, mirroring Python's
    /// `_get_first_dead_primary_player` short-circuit at the head of
    /// the `_check_combat_end` elif chain (combat.py:2455 fires
    /// before line 2456).
    #[test]
    #[serial_test::serial(global_registry)]
    fn check_combat_end_player_death_takes_priority_over_enemy_death() {
        let mut state = state_for_enemy_turn_exec(
            1,
            MonsterKind::ShrinkerBeetle,
            Intent::Buff {
                kind: PowerKind::Strength,
                amount: 0,
            },
        );
        state.player.current_hp = 0;
        state.creatures[0].current_hp = 0;

        let result = check_combat_end(&mut state);

        assert_eq!(result, StepResult::CombatLost);
        assert!(!state.player_won);
    }

    /// `end_turn_dispatch` walks the full 6-step chain on a clean state
    /// (no combat-end mid-chain): phase advances back to
    /// `PlayerPlayPhase` (after the loop-closing `start_player_turn`)
    /// and `round` increments by 1. Mirrors Python's tail-call to
    /// `_start_player_turn` after the round bump
    /// (combat.py:976-980).
    #[test]
    fn end_turn_dispatch_walks_full_player_to_player_chain() {
        let mut state = CombatState {
            rng: crate::dotnet_rng::Rng::new(0_i32),
            ..Default::default()
        };
        state.phase = CombatPhase::PlayerPlayPhase;
        state.round = 1;
        state.player.current_hp = 50;
        state.player.max_hp = 50;
        state.player.max_energy = 3;
        // One alive enemy so the chain doesn't short-circuit on
        // CombatWon mid-chain. Cultist with Buff intent (no-op stub
        // at this Phase-3 pin — won't damage the player).
        let id = NonZeroU32::new(1).expect("non-zero");
        state.creatures.push(Creature {
            id,
            current_hp: 48,
            max_hp: 48,
            block: 0,
            powers: SmallVec::new(),
            species: Some(MonsterKind::ShrinkerBeetle),
            intent: Some(Intent::Buff {
                kind: PowerKind::Strength,
                amount: 0,
            }),
            intent_history: IntentHistory::default(),
            monster_id: crate::MonsterId("ShrinkerBeetle"),
            ai: None,
        });
        state.enemy_uids.push(CreatureUid(id));

        let result = end_turn_dispatch(&mut state);

        assert_eq!(result, StepResult::Advanced);
        // After the chain: phase back at PlayerPlayPhase (loop closed
        // by start_player_turn).
        assert_eq!(state.phase, CombatPhase::PlayerPlayPhase);
        // Round incremented by enemy_turn_end (1 -> 2).
        assert_eq!(state.round, 2);
        // Player still alive (Buff intent is a stub no-op).
        assert_eq!(state.player.current_hp, 50);
        // Side flipped back to Player by start_player_turn (the
        // pipeline does NOT explicitly reset side, but enemy_turn_end
        // doesn't restore Player either — start_player_turn doesn't
        // touch side; it's still Enemy from enemy_turn_start. This
        // is a known Phase-3 deviation; Python's _start_player_turn
        // also doesn't explicitly reset side because the next
        // _execute_enemy_turn flips it. Phase 6 may add an explicit
        // reset.
    }

    /// `end_turn_dispatch` short-circuits with `CombatLost` if a
    /// mid-chain enemy attack drops the player to 0 HP. The chain
    /// stops at `enemy_turn_exec` and downstream phases
    /// (`enemy_turn_end`, `start_player_turn`) are skipped.
    #[test]
    #[serial_test::serial(global_registry)]
    fn end_turn_dispatch_short_circuits_on_combat_lost() {
        let mut state = CombatState {
            rng: crate::dotnet_rng::Rng::new(0_i32),
            ..Default::default()
        };
        state.phase = CombatPhase::PlayerPlayPhase;
        state.round = 1;
        state.player.current_hp = 5;
        state.player.max_hp = 50;
        state.player.max_energy = 3;
        let id = NonZeroU32::new(1).expect("non-zero");
        state.creatures.push(Creature {
            id,
            current_hp: 48,
            max_hp: 48,
            block: 0,
            powers: SmallVec::new(),
            species: Some(MonsterKind::ShrinkerBeetle),
            intent: Some(Intent::Attack { damage: 6 }),
            intent_history: IntentHistory::default(),
            monster_id: crate::MonsterId("ShrinkerBeetle"),
            ai: None,
        });
        state.enemy_uids.push(CreatureUid(id));

        let result = end_turn_dispatch(&mut state);

        assert_eq!(result, StepResult::CombatLost);
        assert!(state.is_over);
        assert!(!state.player_won);
        assert_eq!(state.player.current_hp, 0);
        // Round NOT incremented (chain stopped at enemy_turn_exec
        // before enemy_turn_end's bump).
        assert_eq!(state.round, 1);
        // Phase did NOT close the loop back to PlayerPlayPhase.
        assert_eq!(state.phase, CombatPhase::EnemyTurnExec);
    }

    /// If the chain enters with `is_over=true` already set (e.g., a
    /// previous `Action::PlayCard` killed the last enemy via Phase-6
    /// effect), `end_turn_dispatch` short-circuits at the very first
    /// step (`end_player_turn_phase_one`'s entry guard) and returns
    /// the recorded outcome.
    #[test]
    fn end_turn_dispatch_short_circuits_when_combat_already_resolved() {
        let mut state = CombatState {
            rng: crate::dotnet_rng::Rng::new(0_i32),
            ..Default::default()
        };
        state.phase = CombatPhase::PlayerPlayPhase;
        state.is_over = true;
        state.player_won = true;

        let result = end_turn_dispatch(&mut state);

        assert_eq!(result, StepResult::CombatWon);
        // Phase unchanged (no advance happened).
        assert_eq!(state.phase, CombatPhase::PlayerPlayPhase);
    }

    // P3-stretch (sts2-rs-o7r): IntentHistory persistence on Creature

    fn cultist_at_enemy_turn_exec(initial_intent: Intent) -> CombatState {
        let mut state = CombatState {
            rng: crate::dotnet_rng::Rng::new(0_i32),
            phase: CombatPhase::EnemyTurnExec,
            round: 1,
            ..Default::default()
        };
        state.player.current_hp = 80;
        state.player.max_hp = 80;
        state.player.max_energy = 3;
        let id = NonZeroU32::new(1).expect("non-zero");
        state.creatures.push(Creature {
            id,
            current_hp: 50,
            max_hp: 50,
            block: 0,
            powers: SmallVec::new(),
            species: Some(MonsterKind::ShrinkerBeetle),
            intent: Some(initial_intent),
            intent_history: IntentHistory::default(),
            monster_id: crate::MonsterId("ShrinkerBeetle"),
            ai: None,
        });
        state.enemy_uids.push(CreatureUid(id));
        state
    }

    // The `enemy_turn_exec_persists_intent_history_cultist_pattern`
    // test was removed in bead `sts2-rs-v1u5`. It pinned the STS1
    // Cultist multi-state-machine behavior (turn-0 = Buff, turn-1+ =
    // Attack 6) via `MonsterKind::roll_intent`; the STS2-native
    // replacement is DSL-driven and the no-AI placeholder no longer
    // models a multi-turn rotation.

    // The `enemy_turn_exec_persists_intent_history_acid_slime_alternation`
    // test was removed in bead `sts2-rs-v1u5` — it pinned the STS1
    // `AcidSlimeS` no-two-in-a-row alternation rule via
    // `MonsterKind::roll_intent`. The STS2-native `LeafSlimeS`
    // replacement is DSL-driven; the no-AI placeholder is
    // deterministic, so the alternation property no longer holds at
    // this layer.

    /// Locks the dispatcher invariant: `enemy_turn_exec` records the
    /// just-performed intent on the creature BEFORE rolling the next
    /// intent. If a future refactor flips the order (record after the
    /// roll), the next-roll would see stale history and we'd regress
    /// to the pre-fix bug. We verify by inspecting that after a single
    /// `enemy_turn_exec` call, the persisted history is exactly the
    /// intent that was just performed (`turn_index` == 1, `last_kind` ==
    /// the dispatched intent's kind).
    #[test]
    fn enemy_turn_exec_records_intent_history_before_next_roll() {
        let mut state = cultist_at_enemy_turn_exec(Intent::Attack { damage: 6 });

        let result = enemy_turn_exec(&mut state);
        assert_eq!(result, StepResult::Advanced);
        // Bead `sts2-rs-c8why`: perform (exec) records history; the next-intent
        // roll now fires in `enemy_turn_end`. History is recorded BEFORE the
        // roll regardless of which function holds the roll.
        enemy_turn_end(&mut state);

        // Post-condition: intent_history reflects exactly the intent
        // that was performed (Attack), not the intent that was rolled
        // for next turn.
        assert_eq!(state.creatures[0].intent_history.turn_index, 1);
        assert_eq!(
            state.creatures[0].intent_history.last_kind,
            Some(crate::IntentKindTag::Attack),
            "history records the performed intent, not the next-rolled one"
        );
        // The next-intent roll lands on the no-AI placeholder for
        // ShrinkerBeetle (Attack 5). The dispatcher contract under
        // test here is that history was recorded BEFORE the roll —
        // the exact placeholder value is incidental.
        assert_eq!(
            state.creatures[0].intent,
            Some(Intent::Attack { damage: 5 }),
            "next-intent roll saw the persisted history before firing",
        );
    }


    use crate::card_effects::EffectResult;
    use crate::relic_effects::{
        self as re, AfterCardPlayedFn, AfterCombatEndFn, AfterCombatVictoryFn, AfterDamageGivenFn,
        AfterEnergyResetFn, AfterSideTurnStartFn, AfterTurnEndFn, BeforeCombatStartFn,
        BeforeSideTurnStartFn, BeforeTurnEndFn, CardEventCtx, DamageGivenCtx,
        ModifyDamageAdditiveFn, ModifyDamageCtx, ModifyHandDrawFn, ModifyHpLostCtx, ModifyHpLostFn,
    };
    use crate::relics::RelicId;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static J87_BEFORE_COMBAT_START: AtomicUsize = AtomicUsize::new(0);
    static J87_BEFORE_SIDE_TURN_START: AtomicUsize = AtomicUsize::new(0);
    static J87_AFTER_SIDE_TURN_START_PLAYER: AtomicUsize = AtomicUsize::new(0);
    static J87_AFTER_SIDE_TURN_START_ENEMY: AtomicUsize = AtomicUsize::new(0);
    static J87_AFTER_ENERGY_RESET: AtomicUsize = AtomicUsize::new(0);
    static J87_BEFORE_TURN_END: AtomicUsize = AtomicUsize::new(0);
    static J87_AFTER_TURN_END: AtomicUsize = AtomicUsize::new(0);
    static J87_AFTER_COMBAT_END: AtomicUsize = AtomicUsize::new(0);
    static J87_AFTER_COMBAT_VICTORY: AtomicUsize = AtomicUsize::new(0);
    static J87_AFTER_CARD_PLAYED: AtomicUsize = AtomicUsize::new(0);
    static J87_MODIFY_HAND_DRAW: AtomicUsize = AtomicUsize::new(0);

    fn j87_h_before_combat_start(_s: &mut CombatState) -> EffectResult {
        J87_BEFORE_COMBAT_START.fetch_add(1, Ordering::SeqCst);
        EffectResult::Resolved
    }
    fn j87_h_before_side_turn_start(_s: &mut CombatState, _side: Side) -> EffectResult {
        J87_BEFORE_SIDE_TURN_START.fetch_add(1, Ordering::SeqCst);
        EffectResult::Resolved
    }
    fn j87_h_after_side_turn_start(_s: &mut CombatState, side: Side) -> EffectResult {
        match side {
            Side::Player => J87_AFTER_SIDE_TURN_START_PLAYER.fetch_add(1, Ordering::SeqCst),
            Side::Enemy => J87_AFTER_SIDE_TURN_START_ENEMY.fetch_add(1, Ordering::SeqCst),
        };
        EffectResult::Resolved
    }
    fn j87_h_after_energy_reset(_s: &mut CombatState) -> EffectResult {
        J87_AFTER_ENERGY_RESET.fetch_add(1, Ordering::SeqCst);
        EffectResult::Resolved
    }
    fn j87_h_before_turn_end(_s: &mut CombatState, _side: Side) -> EffectResult {
        J87_BEFORE_TURN_END.fetch_add(1, Ordering::SeqCst);
        EffectResult::Resolved
    }
    fn j87_h_after_turn_end(_s: &mut CombatState, _side: Side) -> EffectResult {
        J87_AFTER_TURN_END.fetch_add(1, Ordering::SeqCst);
        EffectResult::Resolved
    }
    fn j87_h_after_combat_end(_s: &mut CombatState) -> EffectResult {
        J87_AFTER_COMBAT_END.fetch_add(1, Ordering::SeqCst);
        EffectResult::Resolved
    }
    fn j87_h_after_combat_victory(_s: &mut CombatState) -> EffectResult {
        J87_AFTER_COMBAT_VICTORY.fetch_add(1, Ordering::SeqCst);
        EffectResult::Resolved
    }
    fn j87_h_after_card_played(_s: &mut CombatState, _ctx: &CardEventCtx) -> EffectResult {
        J87_AFTER_CARD_PLAYED.fetch_add(1, Ordering::SeqCst);
        EffectResult::Resolved
    }
    fn j87_h_modify_hand_draw(_s: &CombatState, base: i32) -> i32 {
        J87_MODIFY_HAND_DRAW.fetch_add(1, Ordering::SeqCst);
        // Return base unchanged: the relic_effects registry is
        // process-global; a non-zero fold would leak into every
        // unrelated `turn_start_draws_*` test that runs after this
        // one in the same process. The counter alone proves the
        // fold composition fires from the runtime.
        base
    }

    /// Construct a minimal cost-0 Self_-target blank POD for j87 sentinel
    /// tests. Uses `AscendersBane` as the card id so that if the default
    /// registry happens to be installed by a concurrently-running test (e.g.
    /// `nh5_modify_damage_ctx_carries_originating_card_id_on_player_strike`
    /// or `yva_all_enemies_target_routing_thunderclap_hits_three_enemies`),
    /// the dispatched handler is `play_noop` — which accepts `None` target
    /// safely — rather than `play_strike_ironclad`, which panics when called
    /// with `None`. Without the registry the dispatch returns
    /// `EffectResult::NotImplemented`, also safe. This makes the test
    /// order-independent under parallel execution (bead `sts2-rs-gc1j`).
    ///
    /// The previous `StrikeIronclad` id caused a parallel-test flake: any
    /// thread that ran `install_default_registry` before this test's
    /// `play_card` call would install `play_strike_ironclad`, which asserts
    /// a non-None target — a precondition violated by the `Self_` target type.
    fn j87_blank_strike(uid_u32: u32) -> crate::cards::Card {
        crate::cards::Card {
            uid: crate::CardUid::new(uid_u32).expect("non-zero"),
            card_id: crate::cards::CardId::AscendersBane,
            cost: 0,
            card_type: crate::cards::CardType::Attack,
            target_type: crate::cards::TargetType::Self_,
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

    /// `before_combat_start` listener fires when `start_combat` runs.
    #[test]
    fn j87_before_combat_start_fires_from_start_combat() {
        J87_BEFORE_COMBAT_START.store(0, Ordering::SeqCst);
        re::register_before_combat_start(
            RelicId::BurningBlood,
            j87_h_before_combat_start as BeforeCombatStartFn,
        );
        let mut state = state_with_cultists(1);
        state.relics.push(crate::Relic::new(
            NonZeroU32::new(1).unwrap(),
            crate::RelicKind::BurningBlood,
        ));
        let _ = start_combat(&mut state);
        assert!(
            J87_BEFORE_COMBAT_START.load(Ordering::SeqCst) >= 1,
            "relic_effects::dispatch_before_combat_start did not fire from start_combat — \
             j87 runtime wiring regressed",
        );
    }

    /// `before_side_turn_start` listener fires when `start_player_turn` runs.
    #[test]
    fn j87_before_side_turn_start_fires_from_start_player_turn() {
        J87_BEFORE_SIDE_TURN_START.store(0, Ordering::SeqCst);
        re::register_before_side_turn_start(
            RelicId::RingOfTheSnake,
            j87_h_before_side_turn_start as BeforeSideTurnStartFn,
        );
        let mut state = state_with_cultists(1);
        // Bead `sts2-rs-m4jaj`: the relic dispatcher fires hooks in owned-relic
        // order, so the relic must be in `state.relics` to be invoked.
        state.relics.push(crate::Relic {
            id: std::num::NonZeroU32::new(1).expect("nz"),
            kind: crate::RelicKind::RingOfTheSnake,
            counter: 0,
            is_wax: false,
            is_melted: false,
        });
        let _ = start_combat(&mut state);
        let _ = start_player_turn(&mut state);
        assert!(
            J87_BEFORE_SIDE_TURN_START.load(Ordering::SeqCst) >= 1,
            "relic_effects::dispatch_before_side_turn_start did not fire from start_player_turn",
        );
    }

    #[test]
    fn sturdy_clamp_caps_before_horn_cleat_grants() {
        crate::relic_effects::ensure_installed();
        let mut state = state_with_cultists(1);
        for (slot, kind) in [
            (1u32, crate::RelicKind::SturdyClamp),
            (2u32, crate::RelicKind::HornCleat),
        ] {
            state.relics.push(crate::Relic {
                id: std::num::NonZeroU32::new(slot).expect("nz"),
                kind,
                counter: 0,
                is_wax: false,
                is_melted: false,
            });
        }
        let _ = start_combat(&mut state);
        let _ = start_player_turn(&mut state);
        state.player.block = 24;
        state.round = 2;
        state.phase = crate::CombatPhase::PlayerTurnStart;
        state.side = crate::Side::Player;
        let _ = start_player_turn(&mut state);
        assert_eq!(
            state.player.block,
            10 + 14,
            "retained block capped to 10 FIRST, then HornCleat's round-2 +14"
        );
    }

    /// `after_side_turn_start` fires once per side-turn start (Player side).
    #[test]
    fn j87_after_side_turn_start_fires_on_player_side() {
        J87_AFTER_SIDE_TURN_START_PLAYER.store(0, Ordering::SeqCst);
        re::register_after_side_turn_start(
            RelicId::RingOfTheDrake,
            j87_h_after_side_turn_start as AfterSideTurnStartFn,
        );
        let mut state = state_with_cultists(1);
        // Bead `sts2-rs-b8z17`: the relic dispatcher fires hooks in owned-relic
        // EQUIP order, so the relic must be in `state.relics` to be invoked
        // (same contract as before_side_turn_start / m4jaj).
        state.relics.push(crate::Relic {
            id: std::num::NonZeroU32::new(1).expect("nz"),
            kind: crate::RelicKind::RingOfTheDrake,
            counter: 0,
            is_wax: false,
            is_melted: false,
        });
        let _ = start_combat(&mut state);
        let _ = start_player_turn(&mut state);
        assert!(
            J87_AFTER_SIDE_TURN_START_PLAYER.load(Ordering::SeqCst) >= 1,
            "after_side_turn_start did not fire on Player side",
        );
    }

    /// `after_energy_reset` listener fires from `start_player_turn`.
    #[test]
    fn j87_after_energy_reset_fires_from_start_player_turn() {
        J87_AFTER_ENERGY_RESET.store(0, Ordering::SeqCst);
        re::register_after_energy_reset(
            RelicId::CrackedCore,
            j87_h_after_energy_reset as AfterEnergyResetFn,
        );
        let mut state = state_with_cultists(1);
        let _ = start_combat(&mut state);
        let _ = start_player_turn(&mut state);
        assert!(
            J87_AFTER_ENERGY_RESET.load(Ordering::SeqCst) >= 1,
            "after_energy_reset did not fire from start_player_turn",
        );
    }

    /// `before_turn_end` fires from `end_player_turn_phase_one`.
    #[test]
    fn j87_before_turn_end_fires_from_end_turn_phase_one() {
        J87_BEFORE_TURN_END.store(0, Ordering::SeqCst);
        re::register_before_turn_end(
            RelicId::InfusedCore,
            j87_h_before_turn_end as BeforeTurnEndFn,
        );
        let mut state = state_with_cultists(1);
        // Bead `sts2-rs-b8z17`: relic dispatchers fire owned relics only.
        state.relics.push(crate::Relic {
            id: std::num::NonZeroU32::new(1).expect("nz"),
            kind: crate::RelicKind::InfusedCore,
            counter: 0,
            is_wax: false,
            is_melted: false,
        });
        let _ = start_combat(&mut state);
        let _ = start_player_turn(&mut state);
        let _ = end_player_turn_phase_one(&mut state);
        assert!(
            J87_BEFORE_TURN_END.load(Ordering::SeqCst) >= 1,
            "before_turn_end did not fire from end_player_turn_phase_one",
        );
    }

    /// `after_turn_end` fires from `end_player_turn_phase_two`.
    #[test]
    fn j87_after_turn_end_fires_from_end_turn_phase_two() {
        J87_AFTER_TURN_END.store(0, Ordering::SeqCst);
        re::register_after_turn_end(
            RelicId::BoundPhylactery,
            j87_h_after_turn_end as AfterTurnEndFn,
        );
        let mut state = state_with_cultists(1);
        let _ = start_combat(&mut state);
        let _ = start_player_turn(&mut state);
        let _ = end_player_turn_phase_one(&mut state);
        let _ = end_player_turn_phase_two(&mut state);
        assert!(
            J87_AFTER_TURN_END.load(Ordering::SeqCst) >= 1,
            "after_turn_end did not fire from end_player_turn_phase_two",
        );
    }

    /// `after_combat_end` fires from `check_combat_end` on player death.
    #[test]
    fn j87_after_combat_end_fires_on_player_death() {
        J87_AFTER_COMBAT_END.store(0, Ordering::SeqCst);
        re::register_after_combat_end(
            RelicId::DivineRight,
            j87_h_after_combat_end as AfterCombatEndFn,
        );
        let mut state = state_with_cultists(1);
        state.player.current_hp = 0;
        let result = check_combat_end(&mut state);
        assert_eq!(result, StepResult::CombatLost);
        assert!(
            J87_AFTER_COMBAT_END.load(Ordering::SeqCst) >= 1,
            "after_combat_end did not fire on player-death branch",
        );
    }

    /// `after_combat_victory` fires when all enemies are dead.
    #[test]
    fn j87_after_combat_victory_fires_on_all_enemies_dead() {
        J87_AFTER_COMBAT_VICTORY.store(0, Ordering::SeqCst);
        re::register_after_combat_victory(
            RelicId::PhylacteryUnbound,
            j87_h_after_combat_victory as AfterCombatVictoryFn,
        );
        let mut state = state_with_cultists(1);
        // Player must be alive — PlayerCombatState::default() leaves
        // current_hp == 0 which the death-branch short-circuit catches
        // before the victory branch runs.
        state.player.current_hp = 50;
        // Kill the only enemy so check_combat_end takes the victory branch.
        state.creatures[0].current_hp = 0;
        let result = check_combat_end(&mut state);
        assert_eq!(result, StepResult::CombatWon);
        assert!(
            J87_AFTER_COMBAT_VICTORY.load(Ordering::SeqCst) >= 1,
            "after_combat_victory did not fire on all-enemies-dead branch",
        );
    }

    /// `after_card_played` fires from `play_card` after the effect dispatch.
    #[test]
    fn j87_after_card_played_fires_from_play_card() {
        J87_AFTER_CARD_PLAYED.store(0, Ordering::SeqCst);
        re::register_after_card_played(
            RelicId::DivineDestiny,
            j87_h_after_card_played as AfterCardPlayedFn,
        );
        // Build a state where the player has one card in hand they can play.
        // The `play_card` pre-conditions (PlayerPlayPhase + non-empty hand
        // + energy) need to be satisfied; we set up a minimal POD card
        // with cost 0 + target Self_ (no enemy resolution).
        let mut state = state_with_cultists(1);
        // Bead `sts2-rs-b8z17`: relic dispatchers fire owned relics only.
        state.relics.push(crate::Relic {
            id: std::num::NonZeroU32::new(1).expect("nz"),
            kind: crate::RelicKind::DivineDestiny,
            counter: 0,
            is_wax: false,
            is_melted: false,
        });
        let _ = start_combat(&mut state);
        let card = j87_blank_strike((state.cards.len() + 1) as u32);
        let new_uid = card.uid;
        state.cards.push(card);
        state.player.hand.push(new_uid);
        state.phase = CombatPhase::PlayerPlayPhase;
        let hand_idx = (state.player.hand.len() - 1) as u8;
        let _ = play_card(&mut state, hand_idx, None);
        assert!(
            J87_AFTER_CARD_PLAYED.load(Ordering::SeqCst) >= 1,
            "after_card_played did not fire from play_card",
        );
    }

    /// `modify_hand_draw` listener participates in the runtime fold
    /// chain (hooks → `relic_effects`) in `start_player_turn`. Asserts the
    /// listener fires; the listener returns its input unchanged so the
    /// global registry doesn't leak draw-count deltas into the rest of
    /// the suite (the registry is process-global; only counters are
    /// safe to mutate from a listener body across-test).
    #[test]
    fn j87_modify_hand_draw_fold_fires_from_runtime() {
        J87_MODIFY_HAND_DRAW.store(0, Ordering::SeqCst);
        re::register_modify_hand_draw(
            RelicId::AmethystAubergine,
            j87_h_modify_hand_draw as ModifyHandDrawFn,
        );
        let mut state = state_with_cultists(1);
        // Seed the draw pile so the draw produces visible work — though
        // the test only asserts the listener counter, not hand size.
        for _ in 0..(BASE_DRAW + 2) {
            let card = j87_blank_strike((state.cards.len() + 1) as u32);
            let new_uid = card.uid;
            state.cards.push(card);
            state.player.draw.push(new_uid);
        }
        let _ = start_combat(&mut state);
        let _ = start_player_turn(&mut state);
        assert!(
            J87_MODIFY_HAND_DRAW.load(Ordering::SeqCst) >= 1,
            "modify_hand_draw fold did not fire from start_player_turn — \
             the hooks → relic_effects fold composition regressed",
        );
    }

    // -----------------------------------------------------------------
    // Bead `sts2-rs-6jk` (j87-a) — sentinel tests for the three
    // payload-translation channels that j87 deferred: `after_damage_given`,
    // `modify_damage_additive`, and `modify_hp_lost`. With bead `sts2-rs-d03`
    // Phase 1 closed (player Creature row in `state.creatures` reachable via
    // `state.player.creature_uid`), the `CreatureRef::Player` → `CreatureUid`
    // translation is a real Option-resolving call (not a sentinel). Each
    // test below registers a sentinel listener on its channel via a unique
    // `RelicId`, drives `damage::apply_damage` through one player → cultist
    // hit, and asserts the listener counter advanced.
    // -----------------------------------------------------------------

    static J87A_AFTER_DAMAGE_GIVEN: AtomicUsize = AtomicUsize::new(0);
    static J87A_MODIFY_DAMAGE_ADDITIVE: AtomicUsize = AtomicUsize::new(0);
    static J87A_MODIFY_HP_LOST: AtomicUsize = AtomicUsize::new(0);

    fn j87a_h_after_damage_given(_s: &mut CombatState, _ctx: &DamageGivenCtx) -> EffectResult {
        J87A_AFTER_DAMAGE_GIVEN.fetch_add(1, Ordering::SeqCst);
        EffectResult::Resolved
    }

    fn j87a_h_modify_damage_additive(_s: &CombatState, _ctx: &ModifyDamageCtx) -> i32 {
        J87A_MODIFY_DAMAGE_ADDITIVE.fetch_add(1, Ordering::SeqCst);
        // Return 0 so the runtime numerical balance is unperturbed — the
        // global registry is process-shared with every other damage-routing
        // test in the suite. The counter alone proves the fold composes.
        0
    }

    fn j87a_h_modify_hp_lost(_s: &CombatState, _ctx: &ModifyHpLostCtx, current: i32) -> i32 {
        J87A_MODIFY_HP_LOST.fetch_add(1, Ordering::SeqCst);
        // Identity fold: don't perturb the running amount (process-global
        // registry shared with downstream damage tests).
        current
    }

    /// `relic_effects::dispatch_after_damage_given` fires from
    /// `damage::apply_damage` (player → enemy hit) once `state.player.
    /// creature_uid` resolves via d03's player-Creature initialization.
    #[test]
    fn j87a_after_damage_given_fires_from_apply_damage() {
        J87A_AFTER_DAMAGE_GIVEN.store(0, Ordering::SeqCst);
        re::register_after_damage_given(
            RelicId::FakeMerchantsRug,
            j87a_h_after_damage_given as AfterDamageGivenFn,
        );
        let mut state = state_with_cultists(1);
        // Bead `sts2-rs-b8z17`: relic dispatchers fire owned relics only.
        state.relics.push(crate::Relic {
            id: std::num::NonZeroU32::new(1).expect("nz"),
            kind: crate::RelicKind::FakeMerchantsRug,
            counter: 0,
            is_wax: false,
            is_melted: false,
        });
        let _ = start_combat(&mut state);
        let cultist_uid = state.enemy_uids[0];
        let _ = crate::damage::apply_damage(
            &mut state,
            crate::hooks::CreatureRef::Player,
            cultist_uid,
            6,
            crate::hooks::ValueProps::MOVE,
            None,
        );
        assert!(
            J87A_AFTER_DAMAGE_GIVEN.load(Ordering::SeqCst) >= 1,
            "relic_effects::dispatch_after_damage_given did not fire from \
             damage::apply_damage — 6jk wiring regressed",
        );
    }

    /// `relic_effects::dispatch_modify_damage_additive` fires inside the
    /// `damage::apply_damage` pipeline (folded into `raw_damage` before
    /// `hooks::modify_damage`).
    #[test]
    fn j87a_modify_damage_additive_fires_from_apply_damage() {
        J87A_MODIFY_DAMAGE_ADDITIVE.store(0, Ordering::SeqCst);
        re::register_modify_damage_additive(
            RelicId::FestivePopper,
            j87a_h_modify_damage_additive as ModifyDamageAdditiveFn,
        );
        let mut state = state_with_cultists(1);
        // Bead `sts2-rs-b8z17`: relic dispatchers fire owned relics only.
        state.relics.push(crate::Relic {
            id: std::num::NonZeroU32::new(1).expect("nz"),
            kind: crate::RelicKind::FestivePopper,
            counter: 0,
            is_wax: false,
            is_melted: false,
        });
        let _ = start_combat(&mut state);
        let cultist_uid = state.enemy_uids[0];
        let _ = crate::damage::apply_damage(
            &mut state,
            crate::hooks::CreatureRef::Player,
            cultist_uid,
            6,
            crate::hooks::ValueProps::MOVE,
            None,
        );
        assert!(
            J87A_MODIFY_DAMAGE_ADDITIVE.load(Ordering::SeqCst) >= 1,
            "relic_effects::dispatch_modify_damage_additive did not fire \
             from damage::apply_damage — 6jk wiring regressed",
        );
    }

    /// `relic_effects::dispatch_modify_hp_lost` fires inside the
    /// `damage::apply_damage` pipeline (folded AFTER `hooks::modify_hp_lost`
    /// when `unblocked > 0`). The cultist target has 0 block in the fixture
    /// so a `raw_damage=6` hit clears block trivially and the fold runs.
    #[test]
    fn j87a_modify_hp_lost_fires_from_apply_damage() {
        J87A_MODIFY_HP_LOST.store(0, Ordering::SeqCst);
        re::register_modify_hp_lost(RelicId::Permafrost, j87a_h_modify_hp_lost as ModifyHpLostFn);
        let mut state = state_with_cultists(1);
        // Bead `sts2-rs-b8z17`: relic dispatchers fire owned relics only.
        state.relics.push(crate::Relic {
            id: std::num::NonZeroU32::new(1).expect("nz"),
            kind: crate::RelicKind::Permafrost,
            counter: 0,
            is_wax: false,
            is_melted: false,
        });
        let _ = start_combat(&mut state);
        let cultist_uid = state.enemy_uids[0];
        let _ = crate::damage::apply_damage(
            &mut state,
            crate::hooks::CreatureRef::Player,
            cultist_uid,
            6,
            crate::hooks::ValueProps::MOVE,
            None,
        );
        assert!(
            J87A_MODIFY_HP_LOST.load(Ordering::SeqCst) >= 1,
            "relic_effects::dispatch_modify_hp_lost did not fire from \
             damage::apply_damage — 6jk wiring regressed",
        );
    }


    static NH5_CAPTURED_CARD: std::sync::Mutex<Option<crate::cards::CardId>> =
        std::sync::Mutex::new(None);

    fn nh5_h_modify_damage_additive(_s: &CombatState, ctx: &ModifyDamageCtx) -> i32 {
        // Only capture the FIRST non-None ctx.card we see — sentinel
        // listeners from other tests may also drive this channel with
        // `card == None` (parity_harness, intent paths). We retain
        // whatever first card-bearing dispatch the test triggers.
        if let Some(card) = ctx.card {
            let mut slot = NH5_CAPTURED_CARD.lock().expect("poisoned");
            if slot.is_none() {
                *slot = Some(card);
            }
        }
        0
    }

    /// Build a Strike (Ironclad) POD that targets one enemy and deals 6
    /// base damage — distinct from `j87_blank_strike`'s Self_-target
    /// zero-damage stub so the dispatched `deal_damage_player_to_enemy`
    /// path actually fires.
    fn nh5_strike_ironclad(uid_u32: u32) -> crate::cards::Card {
        crate::cards::Card {
            uid: crate::CardUid::new(uid_u32).expect("non-zero"),
            card_id: crate::cards::CardId::StrikeIronclad,
            cost: 1,
            card_type: crate::cards::CardType::Attack,
            target_type: crate::cards::TargetType::Enemy,
            upgraded: false,
            base_damage: 6,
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
    #[serial_test::serial(global_registry)]
    fn nh5_modify_damage_ctx_carries_originating_card_id_on_player_strike() {
        // Reset capture slot.
        *NH5_CAPTURED_CARD.lock().expect("poisoned") = None;

        // Install the sentinel listener on a unique RelicId so the
        // process-global registry doesn't collide with other tests.
        re::register_modify_damage_additive(
            RelicId::HappyFlower,
            nh5_h_modify_damage_additive as ModifyDamageAdditiveFn,
        );

        // Make sure the content-side card registry is installed so
        // `dispatch(StrikeIronclad, ...)` resolves to the real handler
        // that calls `deal_damage_player_to_enemy`.
        crate::card_effects::install_default_registry();

        let mut state = state_with_cultists(1);
        // Bead `sts2-rs-b8z17`: relic dispatchers fire owned relics only, so the
        // sentinel listener's relic (HappyFlower) must be equipped.
        state.relics.push(crate::Relic {
            id: std::num::NonZeroU32::new(1).expect("nz"),
            kind: crate::RelicKind::HappyFlower,
            counter: 0,
            is_wax: false,
            is_melted: false,
        });
        state.player.current_hp = 50;
        state.player.max_hp = 50;
        let _ = start_combat(&mut state);
        // Make sure the player has energy to spend (Strike costs 1).
        state.player.energy = 3;

        let card = nh5_strike_ironclad((state.cards.len() + 1) as u32);
        let new_uid = card.uid;
        state.cards.push(card);
        state.player.hand.push(new_uid);
        state.phase = CombatPhase::PlayerPlayPhase;
        let hand_idx = (state.player.hand.len() - 1) as u8;

        let enemy_idx: u8 = 0; // first (and only) cultist
        let _ = play_card(&mut state, hand_idx, Some(enemy_idx));

        let captured = *NH5_CAPTURED_CARD.lock().expect("poisoned");
        assert_eq!(
            captured,
            Some(crate::cards::CardId::StrikeIronclad),
            "ModifyDamageCtx.card should carry the originating CardId on \
             a player-attack path — 4nh5 plumbing regressed",
        );
    }

    // -----------------------------------------------------------------
    // sts2-rs-yva — AllEnemies target routing smoke test.
    //
    // Plays an `AllEnemies` Thunderclap via `play_card` on a 3-enemy
    // board; asserts every alive enemy takes damage in a single play.
    // Regression guard for the `TargetType::AllEnemies` short-circuit
    // that this bead removed.
    // -----------------------------------------------------------------

    /// Build a Thunderclap POD that targets `AllEnemies` (4 base damage,
    /// per the Python pin `sts2_env/cards/ironclad.py`).
    fn yva_thunderclap(uid_u32: u32) -> crate::cards::Card {
        crate::cards::Card {
            uid: crate::CardUid::new(uid_u32).expect("non-zero"),
            card_id: crate::cards::CardId::Thunderclap,
            cost: 1,
            card_type: crate::cards::CardType::Attack,
            target_type: crate::cards::TargetType::AllEnemies,
            upgraded: false,
            base_damage: 4,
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

    /// Test-only handler for the `Thunderclap` `CardId` registered into
    /// the global dispatch table. Fans `base_damage` from the resolving
    /// card across `state.enemy_uids` — a hand-rolled mirror of
    /// `sts2-content::cards::ironclad::play_thunderclap` so this test
    /// stays in-crate (sts2-core can't depend on sts2-content).
    fn yva_h_thunderclap_aoe(
        state: &mut CombatState,
        _t: Option<CreatureUid>,
    ) -> crate::card_effects::EffectResult {
        let card_uid = *state
            .player
            .play
            .last()
            .expect("dispatch contract: card on Play pile");
        let idx = card_uid.0.get() as usize - 1;
        let dmg = state.cards[idx].base_damage;
        let uids: smallvec::SmallVec<[CreatureUid; 8]> = state.enemy_uids.iter().copied().collect();
        for uid in uids {
            let alive = state
                .creatures
                .iter()
                .any(|c| c.id == uid.0 && c.current_hp > 0);
            if alive {
                let _ = crate::card_effects::deal_damage_player_to_enemy(state, uid, dmg);
            }
        }
        crate::card_effects::EffectResult::Resolved
    }

    #[test]
    #[serial_test::serial(global_registry)]
    fn yva_all_enemies_target_routing_thunderclap_hits_three_enemies() {
        // The default registry has Strike/Defend/Bash/AscendersBane only.
        // Install a Thunderclap entry here so `dispatch(Thunderclap, …)`
        // resolves to a real handler when `play_card` runs.
        crate::card_effects::install_default_registry();
        crate::card_effects::register(
            crate::cards::CardId::Thunderclap,
            yva_h_thunderclap_aoe as crate::card_effects::PlayCardFn,
        );

        let mut state = state_with_cultists(3);
        state.player.current_hp = 50;
        state.player.max_hp = 50;
        let _ = start_combat(&mut state);
        state.player.energy = 3;

        let card = yva_thunderclap((state.cards.len() + 1) as u32);
        let new_uid = card.uid;
        state.cards.push(card);
        state.player.hand.push(new_uid);
        state.phase = CombatPhase::PlayerPlayPhase;
        let hand_idx = (state.player.hand.len() - 1) as u8;

        // Snapshot per-enemy HP pre-play.
        let hp_before: Vec<i32> = state
            .enemy_uids
            .iter()
            .map(|&uid| {
                state
                    .creatures
                    .iter()
                    .find(|c| c.id == uid.0)
                    .expect("enemy present")
                    .current_hp
            })
            .collect();

        // `AllEnemies` dispatch passes `target = None`; the engine arm
        // (post-yva) no longer short-circuits.
        let _ = play_card(&mut state, hand_idx, None);

        let hp_after: Vec<i32> = state
            .enemy_uids
            .iter()
            .map(|&uid| {
                state
                    .creatures
                    .iter()
                    .find(|c| c.id == uid.0)
                    .expect("enemy present")
                    .current_hp
            })
            .collect();

        assert_eq!(hp_before.len(), 3, "test setup: 3-enemy board");
        for (i, (h0, h1)) in hp_before.iter().zip(hp_after.iter()).enumerate() {
            assert!(
                h0 - h1 >= 4,
                "enemy {i} took {} damage from Thunderclap; expected ≥ 4 \
                 — `TargetType::AllEnemies` dispatch may be short-circuiting",
                h0 - h1,
            );
        }

        // Energy was spent (cost 1) and the card cycled Hand → Discard.
        assert_eq!(state.player.energy, 2, "Thunderclap cost 1 not deducted");
        assert!(
            state.player.hand.iter().all(|&u| u != new_uid),
            "Thunderclap should have left the hand",
        );
        assert!(
            state.player.discard.contains(&new_uid),
            "Thunderclap should have landed in the discard pile",
        );
    }

    // -----------------------------------------------------------------
    // Bead `sts2-rs-zlx.5` — modify_card_cost surface integration tests.
    //
    // These verify that `play_card` reads the resolved cost via
    // `hooks::effective_card_cost` and consumes the appropriate Free*
    // stack when a free play lands.
    // -----------------------------------------------------------------

    /// Helper: build a cost-2 Skill (DefendIronclad-shaped) with the
    /// given uid. Self_-targeted, no damage/block — the dispatch
    /// registry treats this as `NotImplemented` and only the energy +
    /// pile plumbing runs, which is exactly what we want to inspect.
    fn zlx5_cost2_skill(uid_u32: u32) -> crate::cards::Card {
        // `MayhemCard` is intentionally NOT in the default dispatch
        // registry (see `cards::dispatch::unimplemented_card_returns_not_implemented`).
        // Picking it here means the card-effect dispatch path returns
        // `NotImplemented` regardless of whether the global registry
        // has been installed by a sibling test — the test asserts on
        // energy / power-list mutation only, which `play_card` does
        // before invoking the handler.
        crate::cards::Card {
            uid: crate::CardUid::new(uid_u32).expect("non-zero"),
            card_id: crate::cards::CardId::MayhemCard,
            cost: 2,
            card_type: crate::cards::CardType::Skill,
            target_type: crate::cards::TargetType::Self_,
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

    fn zlx5_cost2_attack(uid_u32: u32) -> crate::cards::Card {
        let mut c = zlx5_cost2_skill(uid_u32);
        c.card_type = crate::cards::CardType::Attack;
        c
    }

    fn zlx5_cost1_power(uid_u32: u32) -> crate::cards::Card {
        let mut c = zlx5_cost2_skill(uid_u32);
        c.cost = 1;
        c.card_type = crate::cards::CardType::Power;
        c
    }

    #[test]
    fn power_card_play_removes_card_from_all_piles() {
        let mut state = state_with_cultists(1);
        let _ = start_combat(&mut state);
        state.phase = CombatPhase::PlayerPlayPhase;
        state.player.energy = 3;

        let pre_hand = state.player.hand.len();
        let pre_discard = state.player.discard.len();
        let pre_exhaust = state.player.exhaust.len();

        let pow = zlx5_cost1_power((state.cards.len() + 1) as u32);
        let pow_uid = pow.uid;
        state.cards.push(pow);
        state.player.hand.push(pow_uid);
        let hand_idx = (state.player.hand.len() - 1) as u8;
        let _ = play_card(&mut state, hand_idx, None);

        assert_eq!(
            state.player.hand.len(),
            pre_hand,
            "Power leaves hand (back to pre-push baseline)",
        );
        assert_eq!(
            state.player.discard.len(),
            pre_discard,
            "Power does NOT enter discard pile",
        );
        assert_eq!(
            state.player.exhaust.len(),
            pre_exhaust,
            "Power does NOT enter exhaust pile",
        );
        assert!(
            state.player.play.iter().all(|&u| u != pow_uid),
            "Power not lingering on play pile",
        );
        assert!(
            !state.player.discard.contains(&pow_uid),
            "Power uid not in discard pile",
        );
    }

    /// `Corruption` zeroes a Skill's energy spend at play time. Without
    /// the `modify_card_cost` wiring, `state.player.energy` would
    /// decrement by the raw `card.cost = 2`; with the channel live,
    /// the Skill should cost 0 and energy stays at the pre-play value.
    #[test]
    fn zlx5_corruption_play_card_spends_zero_energy_on_skill() {
        use crate::{Power, PowerKind};

        let mut state = state_with_cultists(1);
        let _ = start_combat(&mut state);
        state.phase = CombatPhase::PlayerPlayPhase;
        state.player.energy = 3;

        // Install Corruption.
        let pid = std::num::NonZeroU32::new(99).unwrap();
        state.powers.push(Power {
            id: pid,
            kind: PowerKind::Corruption,
            amount: 1,
            counter: 0,
            applier: None,
            skip_next_tick: false,
        });
        state.player.powers.push(crate::PowerUid(pid));

        let card = zlx5_cost2_skill((state.cards.len() + 1) as u32);
        let new_uid = card.uid;
        state.cards.push(card);
        state.player.hand.push(new_uid);
        let energy_before = state.player.energy;

        let hand_idx = (state.player.hand.len() - 1) as u8;
        let _ = play_card(&mut state, hand_idx, None);

        assert_eq!(
            state.player.energy, energy_before,
            "Corruption: Skill should cost 0 — energy must not decrement",
        );
    }

    #[test]
    fn zlx5_free_attack_consumes_on_play() {
        use crate::{Power, PowerKind};

        let mut state = state_with_cultists(1);
        let _ = start_combat(&mut state);
        state.phase = CombatPhase::PlayerPlayPhase;
        state.player.energy = 3;

        let pid = std::num::NonZeroU32::new(77).unwrap();
        state.powers.push(Power {
            id: pid,
            kind: PowerKind::FreeAttack,
            amount: 1,
            counter: 0,
            applier: None,
            skip_next_tick: false,
        });
        state.player.powers.push(crate::PowerUid(pid));

        let card = zlx5_cost2_attack((state.cards.len() + 1) as u32);
        let new_uid = card.uid;
        state.cards.push(card);
        state.player.hand.push(new_uid);
        let energy_before = state.player.energy;

        let hand_idx = (state.player.hand.len() - 1) as u8;
        let _ = play_card(&mut state, hand_idx, None);

        assert_eq!(
            state.player.energy, energy_before,
            "FreeAttack: Attack should cost 0",
        );
        // The power was at amount=1; after the play it should be
        // gone from the player's power list AND the arena.
        assert!(
            !state.player.powers.iter().any(|u| u.0 == pid),
            "FreeAttack should drop from player.powers when amount hits 0",
        );
        assert!(
            !state.powers.iter().any(|p| p.id == pid),
            "FreeAttack should drop from state.powers when amount hits 0",
        );
    }

    /// Bead `sts2-rs-09x5n`: the HAND-PLAY NostalgiaPower redirect
    /// (`play_card`'s routing block) must `cards::pin_top` the card it
    /// sends to draw-top, exactly like the auto-play resolver — a
    /// definite-position insert the player just watched happen.
    #[test]
    fn nostalgia_hand_play_redirect_pins_draw_top() {
        use crate::{Power, PowerKind};

        let mut state = state_with_cultists(1);
        let _ = start_combat(&mut state);
        state.phase = CombatPhase::PlayerPlayPhase;
        state.player.energy = 3;

        let pid = std::num::NonZeroU32::new(55).unwrap();
        state.powers.push(Power {
            id: pid,
            kind: PowerKind::Nostalgia,
            amount: 1,
            counter: 0,
            applier: None,
            skip_next_tick: false,
        });
        state.player.powers.push(crate::PowerUid(pid));

        let card = zlx5_cost2_attack((state.cards.len() + 1) as u32);
        let new_uid = card.uid;
        state.cards.push(card);
        state.player.hand.push(new_uid);

        let hand_idx = (state.player.hand.len() - 1) as u8;
        let _ = play_card(&mut state, hand_idx, None);

        assert_eq!(
            state.player.draw.first().copied(),
            Some(new_uid),
            "NostalgiaPower redirects the first-Amount hand play to draw-top"
        );
        assert!(!state.player.discard.contains(&new_uid));
        assert_eq!(
            state.player.pinned_top.first().copied(),
            Some(new_uid),
            "the hand-play Nostalgia redirect must pin Top(0)"
        );
    }

    #[test]
    fn q6bix_corruption_routes_played_skill_to_exhaust() {
        use crate::{Power, PowerKind};

        let mut state = state_with_cultists(1);
        let _ = start_combat(&mut state);
        state.phase = CombatPhase::PlayerPlayPhase;
        state.player.energy = 3;

        let pid = std::num::NonZeroU32::new(88).unwrap();
        state.powers.push(Power {
            id: pid,
            kind: PowerKind::Corruption,
            amount: 1,
            counter: 0,
            applier: None,
            skip_next_tick: false,
        });
        state.player.powers.push(crate::PowerUid(pid));

        // A plain (non-exhaust) Skill in hand.
        let card = zlx5_cost2_skill((state.cards.len() + 1) as u32);
        let new_uid = card.uid;
        state.cards.push(card);
        state.player.hand.push(new_uid);

        let hand_idx = (state.player.hand.len() - 1) as u8;
        let _ = play_card(&mut state, hand_idx, None);

        assert!(
            state.player.exhaust.contains(&new_uid),
            "Corruption routes the played Skill to Exhaust"
        );
        assert!(
            !state.player.discard.contains(&new_uid),
            "Corruption-exhausted Skill must not land in Discard"
        );
    }

    /// q6bix F-Q: a `FreeAttack` applied through the card path lands on
    /// the player's mirror creature (`state.creatures[player].powers`),
    /// NOT legacy `state.player.powers`. `consume_free_card_power` must
    /// walk the mirror+legacy union or the stack is never consumed
    /// (Unrelenting left a stray FreeAttack: sweep PLAYER_STATE c1/r2).
    #[test]
    fn q6bix_free_attack_consumes_from_mirror_power() {
        use crate::cards::CardType;
        use crate::PowerKind;

        let mut state = CombatState::default();
        state.player.current_hp = 80;
        state.player.max_hp = 80;
        let player_uid = state.init_player_creature();
        crate::card_effects::apply_power_to_creature(
            &mut state,
            player_uid,
            PowerKind::FreeAttack,
            1,
        );
        // Sanity: applied to the mirror, invisible to legacy player.powers.
        assert!(
            state.player.powers.is_empty(),
            "card-applied FreeAttack lives on the mirror, not legacy"
        );

        let consumed = consume_free_card_power(&mut state, CardType::Attack);
        assert_eq!(consumed, Some(PowerKind::FreeAttack));
        // Consumed to 0 → dropped from the union entirely.
        assert_eq!(
            state.player_power_amount(PowerKind::FreeAttack),
            0,
            "FreeAttack must be removed from the mirror+legacy union"
        );
        assert!(
            !state.powers.iter().any(|p| p.kind == PowerKind::FreeAttack),
            "FreeAttack power struct must be removed from the arena"
        );
    }

    /// Default (no cost-mod power) state: energy decrements by the
    /// raw card cost. Locks the no-regression baseline for the new
    /// channel.
    #[test]
    fn zlx5_no_modifier_spends_raw_cost() {
        let mut state = state_with_cultists(1);
        let _ = start_combat(&mut state);
        state.phase = CombatPhase::PlayerPlayPhase;
        state.player.energy = 3;

        let card = zlx5_cost2_skill((state.cards.len() + 1) as u32);
        let new_uid = card.uid;
        state.cards.push(card);
        state.player.hand.push(new_uid);
        let energy_before = state.player.energy;

        let hand_idx = (state.player.hand.len() - 1) as u8;
        let _ = play_card(&mut state, hand_idx, None);

        assert_eq!(
            i32::from(energy_before) - i32::from(state.player.energy),
            2,
            "default: cost-2 Skill should spend 2 energy",
        );
    }

    // ── EchoForm (bead `sts2-rs-8ett`) ──────────────────────────────────
    //
    // Verifies the first-in-series-driven echo on
    // `PlayerCombatState.cards_first_in_series_this_turn`: with amount=1, the
    // first card each turn fires `after_card_played` twice (one initial play
    // + one echo replay); the second card fires it once (its first-in-series
    // index 1 is no longer `< amount`). The counter counts UP and resets to 0
    // each turn.

    #[test]
    fn echo_form_doubles_first_card_each_turn() {
        use crate::{Power, PowerKind};

        // Reset the j87 after_card_played counter and register the
        // sentinel listener on the relic_effects bus — `play_card`
        // re-dispatches that bus on each echo replay, so each
        // replay bumps the counter once.
        J87_AFTER_CARD_PLAYED.store(0, Ordering::SeqCst);
        re::register_after_card_played(
            RelicId::DivineDestiny,
            j87_h_after_card_played as AfterCardPlayedFn,
        );

        let mut state = state_with_cultists(1);
        // Bead `sts2-rs-b8z17`: the after_card_played fire-counter is a sentinel
        // listener on DivineDestiny, which now must be equipped to fire.
        state.relics.push(crate::Relic {
            id: std::num::NonZeroU32::new(1).expect("nz"),
            kind: crate::RelicKind::DivineDestiny,
            counter: 0,
            is_wax: false,
            is_melted: false,
        });
        let _ = start_combat(&mut state);

        let pid = std::num::NonZeroU32::new(123).unwrap();
        state.powers.push(Power {
            id: pid,
            kind: PowerKind::EchoForm,
            amount: 1,
            counter: 0,
            applier: None,
            skip_next_tick: false,
        });
        state.player.powers.push(crate::PowerUid(pid));

        let _ = start_player_turn(&mut state);
        assert_eq!(
            state.player.cards_first_in_series_this_turn, 0,
            "start_player_turn should reset cards_first_in_series_this_turn to 0",
        );

        // Play card #1 — should fire after_card_played twice (1 + echo).
        let card1 = j87_blank_strike((state.cards.len() + 1) as u32);
        let card1_uid = card1.uid;
        state.cards.push(card1);
        state.player.hand.push(card1_uid);
        let hand_idx = (state.player.hand.len() - 1) as u8;
        let before = J87_AFTER_CARD_PLAYED.load(Ordering::SeqCst);
        let _ = play_card(&mut state, hand_idx, None);
        assert_eq!(state.player.card_plays_started_this_turn, 2);
        let after_first = J87_AFTER_CARD_PLAYED.load(Ordering::SeqCst);
        assert_eq!(
            after_first - before,
            2,
            "EchoForm(1): first card should fire after_card_played twice (initial + echo replay)",
        );
        assert_eq!(
            state.player.cards_first_in_series_this_turn, 1,
            "EchoForm(1): one first-in-series play recorded after the first card",
        );

        // Play card #2 — first-in-series index 1 is not < amount 1, no echo.
        let card2 = j87_blank_strike((state.cards.len() + 1) as u32);
        let card2_uid = card2.uid;
        state.cards.push(card2);
        state.player.hand.push(card2_uid);
        let hand_idx = (state.player.hand.len() - 1) as u8;
        let before = J87_AFTER_CARD_PLAYED.load(Ordering::SeqCst);
        let _ = play_card(&mut state, hand_idx, None);
        let after_second = J87_AFTER_CARD_PLAYED.load(Ordering::SeqCst);
        assert_eq!(
            after_second - before,
            1,
            "EchoForm(1): second card should fire after_card_played once (counter exhausted)",
        );
    }

    #[test]
    fn echo_form_budget_is_not_reopened_by_a_wire_rebuild() {
        use crate::{Power, PowerKind};

        // Same sentinel wiring as `echo_form_doubles_first_card_each_turn`:
        // the fire-counter is a listener on DivineDestiny, so the relic has to
        // be both registered and equipped for a play to be counted at all.
        J87_AFTER_CARD_PLAYED.store(0, Ordering::SeqCst);
        re::register_after_card_played(
            RelicId::DivineDestiny,
            j87_h_after_card_played as AfterCardPlayedFn,
        );

        let mut state = state_with_cultists(1);
        state.relics.push(crate::Relic {
            id: std::num::NonZeroU32::new(1).expect("nz"),
            kind: crate::RelicKind::DivineDestiny,
            counter: 0,
            is_wax: false,
            is_melted: false,
        });
        let _ = start_combat(&mut state);

        let pid = std::num::NonZeroU32::new(125).unwrap();
        state.powers.push(Power {
            id: pid,
            kind: PowerKind::EchoForm,
            amount: 1,
            counter: 0,
            applier: None,
            skip_next_tick: false,
        });
        state.player.powers.push(crate::PowerUid(pid));
        let _ = start_player_turn(&mut state);

        // Card #1 spends the budget: initial play + one echo.
        let card1 = j87_blank_strike((state.cards.len() + 1) as u32);
        let uid1 = card1.uid;
        state.cards.push(card1);
        state.player.hand.push(uid1);
        let idx = (state.player.hand.len() - 1) as u8;
        let before = J87_AFTER_CARD_PLAYED.load(Ordering::SeqCst);
        let _ = play_card(&mut state, idx, None);
        assert_eq!(
            J87_AFTER_CARD_PLAYED.load(Ordering::SeqCst) - before,
            2,
            "EchoForm(1) echoes the first card of the turn",
        );

        // THE RECONSTRUCTION. `state_from_dict` defaults this field to 0; the
        // power's counter is carried, so the budget must stay closed.
        state.player.cards_first_in_series_this_turn = 0;
        assert_eq!(
            echo_form_first_in_series_this_turn(&state),
            1,
            "the carried per-power counter must survive the field reset",
        );

        let card2 = j87_blank_strike((state.cards.len() + 1) as u32);
        let uid2 = card2.uid;
        state.cards.push(card2);
        state.player.hand.push(uid2);
        let idx = (state.player.hand.len() - 1) as u8;
        let before = J87_AFTER_CARD_PLAYED.load(Ordering::SeqCst);
        let _ = play_card(&mut state, idx, None);
        assert_eq!(
            J87_AFTER_CARD_PLAYED.load(Ordering::SeqCst) - before,
            1,
            "a card played after a wire rebuild must NOT be echoed again",
        );
    }

    /// The first-in-series counter resets to 0 at side-turn-start, so the
    /// EchoForm budget refreshes each turn (the first `Amount` cards are
    /// echoable again).
    #[test]
    fn echo_form_counter_resets_at_turn_start() {
        use crate::{Power, PowerKind};

        let mut state = state_with_cultists(1);
        let _ = start_combat(&mut state);

        let pid = std::num::NonZeroU32::new(124).unwrap();
        state.powers.push(Power {
            id: pid,
            kind: PowerKind::EchoForm,
            amount: 2,
            counter: 0,
            applier: None,
            skip_next_tick: false,
        });
        state.player.powers.push(crate::PowerUid(pid));

        let _ = start_player_turn(&mut state);
        assert_eq!(
            state.player.cards_first_in_series_this_turn, 0,
            "turn-start should reset the first-in-series counter to 0",
        );

        // Simulate several first-in-series plays this turn.
        state.player.cards_first_in_series_this_turn = 5;

        // Move through the turn lifecycle back to PlayerTurnStart so a
        // second `start_player_turn` can run. We bypass the
        // enemy-turn execution path (which would need monster AI) by
        // resetting the phase + side directly to the turn-start
        // boundary the runtime would otherwise reach.
        state.phase = CombatPhase::PlayerTurnStart;
        state.round = 2;

        let _ = start_player_turn(&mut state);
        assert_eq!(
            state.player.cards_first_in_series_this_turn, 0,
            "the next turn-start should reset the counter back to 0",
        );
    }

    #[test]
    fn echo_form_amount_two_doubles_first_two_cards() {
        use crate::{Power, PowerKind};

        J87_AFTER_CARD_PLAYED.store(0, Ordering::SeqCst);
        re::register_after_card_played(
            RelicId::DivineDestiny,
            j87_h_after_card_played as AfterCardPlayedFn,
        );

        let mut state = state_with_cultists(1);
        state.relics.push(crate::Relic {
            id: std::num::NonZeroU32::new(1).expect("nz"),
            kind: crate::RelicKind::DivineDestiny,
            counter: 0,
            is_wax: false,
            is_melted: false,
        });
        let _ = start_combat(&mut state);

        let pid = std::num::NonZeroU32::new(125).unwrap();
        state.powers.push(Power {
            id: pid,
            kind: PowerKind::EchoForm,
            amount: 2,
            counter: 0,
            applier: None,
            skip_next_tick: false,
        });
        state.player.powers.push(crate::PowerUid(pid));
        let _ = start_player_turn(&mut state);

        let fire_for_next_card = |state: &mut CombatState| {
            let card = j87_blank_strike((state.cards.len() + 1) as u32);
            let uid = card.uid;
            state.cards.push(card);
            state.player.hand.push(uid);
            let hand_idx = (state.player.hand.len() - 1) as u8;
            let before = J87_AFTER_CARD_PLAYED.load(Ordering::SeqCst);
            let _ = play_card(state, hand_idx, None);
            J87_AFTER_CARD_PLAYED.load(Ordering::SeqCst) - before
        };

        assert_eq!(
            fire_for_next_card(&mut state),
            2,
            "card #1 echoed (1 + echo)"
        );
        assert_eq!(
            fire_for_next_card(&mut state),
            2,
            "card #2 echoed (1 + echo)"
        );
        assert_eq!(
            fire_for_next_card(&mut state),
            1,
            "card #3 NOT echoed — budget of 2 distinct cards exhausted",
        );
    }

    /// EchoForm GAINED mid-turn echoes the cards played AFTER it. Regression
    /// for bead `sts2-rs-8ett` — the prior turn-start budget snapshot read 0
    /// (no EchoForm at turn start) so cards played after an Echo Form played
    /// that same turn never doubled (Defect sweep `ORB_STATE|CHILL` seed 3434
    /// / `ORB_STATE|HOTFIX` seed 819). The capture reads the LIVE amount per
    /// play, so a card played after the EchoForm grant is echoed.
    #[test]
    fn echo_form_gained_midturn_echoes_subsequent_cards() {
        use crate::{Power, PowerKind};

        J87_AFTER_CARD_PLAYED.store(0, Ordering::SeqCst);
        re::register_after_card_played(
            RelicId::DivineDestiny,
            j87_h_after_card_played as AfterCardPlayedFn,
        );

        let mut state = state_with_cultists(1);
        state.relics.push(crate::Relic {
            id: std::num::NonZeroU32::new(1).expect("nz"),
            kind: crate::RelicKind::DivineDestiny,
            counter: 0,
            is_wax: false,
            is_melted: false,
        });
        let _ = start_combat(&mut state);
        // No EchoForm at turn start.
        let _ = start_player_turn(&mut state);

        // One first-in-series play happens BEFORE EchoForm exists.
        let card1 = j87_blank_strike((state.cards.len() + 1) as u32);
        let uid1 = card1.uid;
        state.cards.push(card1);
        state.player.hand.push(uid1);
        let idx1 = (state.player.hand.len() - 1) as u8;
        let _ = play_card(&mut state, idx1, None);
        assert_eq!(
            state.player.cards_first_in_series_this_turn, 1,
            "one first-in-series play recorded",
        );

        let pid = std::num::NonZeroU32::new(126).unwrap();
        state.powers.push(Power {
            id: pid,
            kind: PowerKind::EchoForm,
            amount: 3,
            counter: 0,
            applier: None,
            skip_next_tick: false,
        });
        state.player.powers.push(crate::PowerUid(pid));

        let card2 = j87_blank_strike((state.cards.len() + 1) as u32);
        let uid2 = card2.uid;
        state.cards.push(card2);
        state.player.hand.push(uid2);
        let idx2 = (state.player.hand.len() - 1) as u8;
        let before = J87_AFTER_CARD_PLAYED.load(Ordering::SeqCst);
        let _ = play_card(&mut state, idx2, None);
        assert_eq!(
            J87_AFTER_CARD_PLAYED.load(Ordering::SeqCst) - before,
            2,
            "card after a mid-turn EchoForm gain is echoed (first-in-series \
             index 1 < live amount 3)",
        );
    }

    // ──────────────────────────────────────────────────────────────────
    // Bead `sts2-rs-c68o` — FreeThisTurn cleanup wiring
    // ──────────────────────────────────────────────────────────────────

    /// `clear_per_turn_card_vars` resets `VarKey::FreeThisTurn` to 0 on
    /// every card in the arena (regardless of pile membership), so a
    /// card spawned by `InfernalBlade` that survives into the next turn
    /// reverts to its base cost. Bead `sts2-rs-c68o`.
    #[test]
    fn clear_per_turn_card_vars_clears_freethisturn_flag() {
        use crate::cards::{Card, CardId, CardType, TargetType, VarKey};
        use crate::CardUid;

        let mut state = CombatState::default();
        // Two cards: one with FreeThisTurn=1, one untouched.
        let uid_a = CardUid::new(1).expect("nz");
        let uid_b = CardUid::new(2).expect("nz");
        let mk = |uid: CardUid, free: i32| -> Card {
            let mut c = Card {
                uid,
                card_id: CardId::StrikeIronclad,
                cost: 1,
                card_type: CardType::Attack,
                target_type: TargetType::Enemy,
                upgraded: false,
                base_damage: 6,
                base_block: 0,
                ..Card::pod_defaults()
            };
            if free != 0 {
                c.set_combat_var(VarKey::FreeThisTurn, free);
            }
            c
        };
        state.cards.push(mk(uid_a, 1));
        state.cards.push(mk(uid_b, 0));

        assert_eq!(state.cards[0].combat_var(VarKey::FreeThisTurn), 1);
        assert_eq!(state.cards[1].combat_var(VarKey::FreeThisTurn), 0);

        clear_per_turn_card_vars(&mut state);

        assert_eq!(
            state.cards[0].combat_var(VarKey::FreeThisTurn),
            0,
            "FreeThisTurn=1 card must be cleared to 0",
        );
        assert_eq!(
            state.cards[1].combat_var(VarKey::FreeThisTurn),
            0,
            "FreeThisTurn=0 card stays 0 (no-op)",
        );
    }

    /// Bead `sts2-rs-r6l9`: playing cards bumps the per-CardType
    /// bucket on `PlayerCombatState::cards_played_this_turn`, the
    /// `count_player_cards_played_this_turn` accessor returns the
    /// matching slot, and the buckets reset to zero at the start of
    /// the next player turn.
    ///
    /// Mirrors Python's `_played_cards_this_turn` append at
    /// `sts2-rl-agent@01c094d:sts2_env/core/combat.py:931` plus the
    /// turn-boundary reset at `combat.py:678`. This is the surface
    /// `LunarBlast` (hits = skills played this turn) consumes.
    #[test]
    fn r6l9_cards_played_this_turn_increments_per_type_and_resets() {
        use crate::cards::CardType;

        let mut state = state_with_cultists(1);
        let _ = start_combat(&mut state);
        state.phase = CombatPhase::PlayerPlayPhase;
        state.player.energy = 9;

        // Sanity: empty buckets at turn start.
        assert_eq!(state.count_player_cards_played_this_turn(None), 0);
        assert_eq!(
            state.count_player_cards_played_this_turn(Some(CardType::Skill)),
            0,
        );

        // Play one Skill (Mayhem, registry-unimplemented — we only
        // assert on the play-card side-effects, which run before card
        // dispatch).
        let skill = zlx5_cost2_skill((state.cards.len() + 1) as u32);
        let skill_uid = skill.uid;
        state.cards.push(skill);
        state.player.hand.push(skill_uid);
        let hand_idx = (state.player.hand.len() - 1) as u8;
        let _ = play_card(&mut state, hand_idx, None);

        // Play one Attack (cost-2 Mayhem-shaped Attack).
        let atk = zlx5_cost2_attack((state.cards.len() + 1) as u32);
        let atk_uid = atk.uid;
        state.cards.push(atk);
        state.player.hand.push(atk_uid);
        let hand_idx = (state.player.hand.len() - 1) as u8;
        let _ = play_card(&mut state, hand_idx, None);

        assert_eq!(
            state.count_player_cards_played_this_turn(Some(CardType::Skill)),
            1,
            "one Skill play this turn",
        );
        assert_eq!(
            state.count_player_cards_played_this_turn(Some(CardType::Attack)),
            1,
            "one Attack play this turn",
        );
        assert_eq!(
            state.count_player_cards_played_this_turn(Some(CardType::Power)),
            0,
            "no Power played this turn",
        );
        assert_eq!(
            state.count_player_cards_played_this_turn(None),
            2,
            "card_type=None sums all buckets",
        );

        // Drive a turn boundary: directly invoke start_player_turn —
        // this exercises the reset path without depending on the rest
        // of the end-turn pipeline (which can short-circuit on a dead
        // board / pending enemy moves and leave the buckets stale).
        state.phase = CombatPhase::PlayerTurnStart;
        state.is_over = false;
        let _ = start_player_turn(&mut state);

        assert_eq!(
            state.count_player_cards_played_this_turn(None),
            0,
            "buckets reset at the start of the next player turn",
        );
        assert_eq!(
            state.count_player_cards_played_this_turn(Some(CardType::Skill)),
            0,
        );
        assert_eq!(
            state.count_player_cards_played_this_turn(Some(CardType::Attack)),
            0,
        );
    }

    /// Bead `sts2-rs-x646`: the per-turn stars-gained tally on
    /// `PlayerCombatState::stars_gained_this_turn` increments via
    /// direct mutation, is summed by
    /// `count_player_stars_gained_this_turn`, and resets to zero at
    /// the start of the next player turn.
    ///
    /// Mirrors Python's `_stars_gained_this_turn` lifecycle at
    /// `sts2-rl-agent@01c094d:sts2_env/core/combat.py` (init line
    /// 132, reset lines 646/677, append inside `gain_stars` line
    /// 1453, summed by `count_stars_gained_this_turn` lines
    /// 1550-1551). At this Rust pin no `gain_stars` runtime exists
    /// in `sts2-core` (the helper lives in
    /// `sts2-content::cards::regent`); the field is also bumped
    /// inside `relic_effects::on_after_side_turn_start_divine_right`
    /// for the DivineRight short-circuit. This test is therefore a
    /// scaffolding sentinel — direct mutation + the
    /// turn-boundary reset path. `gain_stars` parity for content
    /// listeners is covered by the regent / DivineRight bead suites.
    #[test]
    fn x646_stars_gained_this_turn_increments_and_resets() {
        let mut state = state_with_cultists(1);
        let _ = start_combat(&mut state);
        state.phase = CombatPhase::PlayerPlayPhase;

        // Sanity: zero at turn start.
        assert_eq!(state.count_player_stars_gained_this_turn(), 0);

        // Direct mutation (the increment path used by both
        // `cards::regent::gain_stars` and the DivineRight
        // short-circuit in `relic_effects`).
        state.player.stars_gained_this_turn = state.player.stars_gained_this_turn.saturating_add(2);
        state.player.stars_gained_this_turn = state.player.stars_gained_this_turn.saturating_add(3);

        assert_eq!(
            state.count_player_stars_gained_this_turn(),
            5,
            "two gains (2 + 3) sum to 5",
        );

        // Drive a turn boundary directly: invoke start_player_turn —
        // exercises the reset path without needing a full end-turn
        // pipeline (which can short-circuit on a dead board).
        state.phase = CombatPhase::PlayerTurnStart;
        state.is_over = false;
        let _ = start_player_turn(&mut state);

        assert_eq!(
            state.count_player_stars_gained_this_turn(),
            0,
            "stars_gained_this_turn resets at the start of the next player turn",
        );
    }

    /// Bead `sts2-rs-jm6e` (ozy.4-rider): each powered player→enemy
    /// hit dealt by `crate::damage::apply_damage` bumps
    /// `PlayerCombatState::powered_hits_this_turn`, the
    /// `count_player_powered_hits_this_turn` accessor returns the
    /// running total, an `UNPOWERED`-tagged hit (Poison-style tick)
    /// does NOT increment, and the counter resets to zero at the
    /// start of the next player turn.
    ///
    /// Mirrors Python's `_damage_events_this_turn` append at
    /// `sts2-rl-agent@01c094d:sts2_env/core/damage.py:161` plus the
    /// `props.is_powered()` filter in `combat.py:1519-1531` and the
    /// turn-boundary clear at `combat.py:678`. This is the surface
    /// `BeatIntoShape` (`sts2-rl-agent@01c094d:sts2_env/cards/
    /// regent.py:599-607`) consumes via
    /// `combat.count_powered_hits_this_turn(owner, target)`.
    #[test]
    fn jm6e_powered_hits_this_turn_increments_on_player_hit_and_resets() {
        let mut state = state_with_cultists(1);
        let _ = start_combat(&mut state);
        let cultist_uid = state.enemy_uids[0];

        // Sanity: empty counter at turn start.
        assert_eq!(state.count_player_powered_hits_this_turn(), 0);

        // First powered player→enemy hit: counter goes 0 → 1.
        let _ = crate::damage::apply_damage(
            &mut state,
            crate::hooks::CreatureRef::Player,
            cultist_uid,
            6,
            crate::hooks::ValueProps::MOVE,
            None,
        );
        assert_eq!(
            state.count_player_powered_hits_this_turn(),
            1,
            "one powered player hit this turn",
        );

        // Second powered player→enemy hit: counter goes 1 → 2.
        let _ = crate::damage::apply_damage(
            &mut state,
            crate::hooks::CreatureRef::Player,
            cultist_uid,
            6,
            crate::hooks::ValueProps::MOVE,
            None,
        );
        assert_eq!(
            state.count_player_powered_hits_this_turn(),
            2,
            "two powered player hits this turn",
        );

        // UNPOWERED hit (Poison-style tick): is_powered() is false
        // because the UNPOWERED bit is set, so the counter MUST
        // stay at 2. Python `combat.py:1525` filters on
        // `props.is_powered()` — the same predicate gates the
        // increment here.
        let _ = crate::damage::apply_damage(
            &mut state,
            crate::hooks::CreatureRef::Player,
            cultist_uid,
            3,
            crate::hooks::ValueProps::UNBLOCKABLE.union(crate::hooks::ValueProps::UNPOWERED),
            None,
        );
        assert_eq!(
            state.count_player_powered_hits_this_turn(),
            2,
            "UNPOWERED hit does not increment the powered-hits counter",
        );

        // Drive a turn boundary via `start_player_turn` (matches the
        // r6l9 sentinel — exercises just the reset path, no end-turn
        // pipeline interactions).
        state.phase = CombatPhase::PlayerTurnStart;
        state.is_over = false;
        let _ = start_player_turn(&mut state);

        assert_eq!(
            state.count_player_powered_hits_this_turn(),
            0,
            "powered-hits counter resets at the start of the next player turn",
        );
    }

    #[test]
    fn jm6e_per_target_powered_hits_are_independent_and_reset() {
        let mut state = state_with_cultists(2);
        let _ = start_combat(&mut state);
        let enemy_a = state.enemy_uids[0];
        let enemy_b = state.enemy_uids[1];

        // Two powered hits on A, one on B.
        for _ in 0..2 {
            let _ = crate::damage::apply_damage(
                &mut state,
                crate::hooks::CreatureRef::Player,
                enemy_a,
                4,
                crate::hooks::ValueProps::MOVE,
                None,
            );
        }
        let _ = crate::damage::apply_damage(
            &mut state,
            crate::hooks::CreatureRef::Player,
            enemy_b,
            4,
            crate::hooks::ValueProps::MOVE,
            None,
        );

        assert_eq!(
            state.count_player_powered_hits_on_target_this_turn(enemy_a),
            2,
            "two powered hits keyed to enemy A",
        );
        assert_eq!(
            state.count_player_powered_hits_on_target_this_turn(enemy_b),
            1,
            "one powered hit keyed to enemy B (independent of A)",
        );
        // Combat-wide scalar still totals all targets.
        assert_eq!(
            state.count_player_powered_hits_this_turn(),
            3,
            "combat-wide scalar is the sum across targets",
        );

        // UNPOWERED hit does not increment the per-target tally either.
        let _ = crate::damage::apply_damage(
            &mut state,
            crate::hooks::CreatureRef::Player,
            enemy_b,
            3,
            crate::hooks::ValueProps::UNBLOCKABLE.union(crate::hooks::ValueProps::UNPOWERED),
            None,
        );
        assert_eq!(
            state.count_player_powered_hits_on_target_this_turn(enemy_b),
            1,
            "UNPOWERED hit does not bump the per-target tally",
        );

        // Turn boundary clears the per-target tally.
        state.phase = CombatPhase::PlayerTurnStart;
        state.is_over = false;
        let _ = start_player_turn(&mut state);
        assert_eq!(
            state.count_player_powered_hits_on_target_this_turn(enemy_a),
            0,
            "per-target tally resets at the next player turn",
        );
        assert_eq!(
            state.count_player_powered_hits_on_target_this_turn(enemy_b),
            0,
            "per-target tally resets at the next player turn",
        );
    }

    // -----------------------------------------------------------------
    // Bead `sts2-rs-n4wd` — X-cost `energy_spent` surface.
    //
    // `play_card` records the available energy on the played
    // `CardInstance.energy_spent` and drains `state.player.energy`
    // to 0 *before* dispatching the card body. This mirrors Python's
    // X-cost path in `_execute_card_play` and is the canonical way
    // X-cost handlers (Skewer / Tempest / Whirlwind / MultiCast /
    // HeavenlyDrill) read the spend.
    // -----------------------------------------------------------------

    /// Helper: build a Self_-targeted X-cost Skill (cost = -1) with the
    /// given uid. The card has no registered handler so dispatch
    /// returns `NotImplemented` and only the energy / pile plumbing
    /// runs — exactly what we need to assert the X-cost surface.
    fn n4wd_x_cost_skill(uid_u32: u32) -> crate::cards::Card {
        crate::cards::Card {
            uid: crate::CardUid::new(uid_u32).expect("non-zero"),
            // `MayhemCard` is intentionally not in the default registry
            // (matches the `zlx5_cost2_skill` rationale above).
            card_id: crate::cards::CardId::MayhemCard,
            cost: -1,
            card_type: crate::cards::CardType::Skill,
            target_type: crate::cards::TargetType::Self_,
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

    /// X-cost play with energy=3 → `energy_spent` set to 3, player
    /// energy drained to 0.
    #[test]
    fn n4wd_x_cost_records_energy_spent_and_drains_energy() {
        let mut state = state_with_cultists(1);
        let _ = start_combat(&mut state);
        state.phase = CombatPhase::PlayerPlayPhase;
        state.player.energy = 3;

        let card = n4wd_x_cost_skill((state.cards.len() + 1) as u32);
        let new_uid = card.uid;
        state.cards.push(card);
        state.player.hand.push(new_uid);
        let hand_idx = (state.player.hand.len() - 1) as u8;

        let _ = play_card(&mut state, hand_idx, None);

        let idx = new_uid.0.get() as usize - 1;
        assert_eq!(
            state.cards[idx].energy_spent, 3,
            "X-cost: energy_spent should be set to the pre-play energy (3)",
        );
        assert_eq!(
            state.player.energy, 0,
            "X-cost: player energy should be drained to 0",
        );
    }

    /// X-cost with energy=0 (player drained from prior plays) → spend
    /// is 0, no underflow, card resolves cleanly.
    #[test]
    fn n4wd_x_cost_with_zero_energy_no_underflow() {
        let mut state = state_with_cultists(1);
        let _ = start_combat(&mut state);
        state.phase = CombatPhase::PlayerPlayPhase;
        state.player.energy = 0;

        let card = n4wd_x_cost_skill((state.cards.len() + 1) as u32);
        let new_uid = card.uid;
        state.cards.push(card);
        state.player.hand.push(new_uid);
        let hand_idx = (state.player.hand.len() - 1) as u8;

        let _ = play_card(&mut state, hand_idx, None);

        let idx = new_uid.0.get() as usize - 1;
        assert_eq!(state.cards[idx].energy_spent, 0);
        assert_eq!(state.player.energy, 0);
    }

    #[test]
    fn n4wd_non_x_cost_records_the_energy_paid() {
        let mut state = state_with_cultists(1);
        let _ = start_combat(&mut state);
        state.phase = CombatPhase::PlayerPlayPhase;
        state.player.energy = 3;

        let card = zlx5_cost2_skill((state.cards.len() + 1) as u32);
        let new_uid = card.uid;
        state.cards.push(card);
        state.player.hand.push(new_uid);
        let hand_idx = (state.player.hand.len() - 1) as u8;

        let _ = play_card(&mut state, hand_idx, None);

        let idx = new_uid.0.get() as usize - 1;
        assert_eq!(
            state.cards[idx].energy_spent, 2,
            "a cost-2 card records the 2 energy it paid",
        );
        assert_eq!(
            state.player.energy, 1,
            "non-X-cost cost-2 spend should leave 3-2 = 1 energy",
        );
    }

    // ── 6ynt.3.1 turn-end-in-hand effects ──────────────────────────────

    use crate::cards::{Card, CardId, CardType, TargetType};

    /// Build a curse `Card` with the given uid + id. Per-card scalars
    /// (cost, base_damage, ...) are intentionally zeroed: the
    /// turn-end-in-hand dispatcher reads only `card_id`. The Card fields
    /// match the status / curse specs in
    /// `crates/sts2-content/src/cards/{status,curse}_specs_generated.rs`
    /// closely enough for the predicate filter — exact scalar parity is
    /// outside the scope of this helper.
    fn mk_curse(uid: CardUid, id: CardId) -> Card {
        Card {
            uid,
            card_id: id,
            cost: 0,
            card_type: CardType::Curse,
            target_type: TargetType::None,
            upgraded: false,
            base_damage: 0,
            base_block: 0,
            ..Card::pod_defaults()
        }
    }

    /// Build a `CombatState` already in `PlayerEndTurnPhaseOne` with one
    /// curse card in hand. Player has 50/50 HP, no block, no powers.
    /// `state.cards` is populated so the predicate filter resolves the
    /// uid; `init_player_creature` is called so the player has a uid
    /// (required by `apply_damage_to_player` + `apply_power_to_creature`).
    fn state_with_curse_in_hand(curse: CardId) -> CombatState {
        let mut state = CombatState {
            rng: crate::dotnet_rng::Rng::new(0_i32),
            ..Default::default()
        };
        state.phase = CombatPhase::PlayerEndTurnPhaseOne;
        state.round = 1;
        state.player.current_hp = 50;
        state.player.max_hp = 50;
        let _ = state.init_player_creature();
        let uid = CardUid::new(1).expect("non-zero");
        state.cards.push(mk_curse(uid, curse));
        state.player.hand.push(uid);
        state
    }

    /// BURN: 2 self-damage at turn end, absorbable by block. Card moves
    /// Hand → Play → Discard. Mirrors Python `combat.py:2381-2389`.
    #[test]
    fn turn_end_burn_deals_two_self_damage() {
        let mut state = state_with_curse_in_hand(CardId::Burn);
        let hp_before = state.player.current_hp;

        let result = end_player_turn_phase_two(&mut state);

        assert_eq!(result, StepResult::Advanced);
        assert_eq!(state.player.current_hp, hp_before - 2);
        // Card landed in discard (curse is non-ethereal) and play pile is empty.
        assert_eq!(state.player.hand.len(), 0);
        assert_eq!(state.player.play.len(), 0);
        assert_eq!(state.player.discard.len(), 1);
    }

    /// BURN with 5 block absorbs the 2 self-damage (UNPOWERED|MOVE, not
    /// UNBLOCKABLE).
    #[test]
    fn turn_end_burn_is_blockable() {
        let mut state = state_with_curse_in_hand(CardId::Burn);
        state.player.block = 5;
        let hp_before = state.player.current_hp;

        end_player_turn_phase_two(&mut state);

        // BURN's 2 damage absorbed by the 5 block; HP unchanged.
        assert_eq!(state.player.current_hp, hp_before);
    }

    /// DECAY: identical shape to BURN — 2 self-damage, blockable.
    #[test]
    fn turn_end_decay_deals_two_self_damage() {
        let mut state = state_with_curse_in_hand(CardId::Decay);
        let hp_before = state.player.current_hp;

        end_player_turn_phase_two(&mut state);

        assert_eq!(state.player.current_hp, hp_before - 2);
    }

    #[test]
    fn turn_end_toxic_deals_five_self_damage() {
        let mut state = state_with_curse_in_hand(CardId::Toxic);
        let hp_before = state.player.current_hp;

        end_player_turn_phase_two(&mut state);

        assert_eq!(state.player.current_hp, hp_before - 5);
    }

    /// TOXIC with 5 block absorbs the 5 self-damage (no UNBLOCKABLE).
    #[test]
    fn turn_end_toxic_is_blockable() {
        let mut state = state_with_curse_in_hand(CardId::Toxic);
        state.player.block = 5;
        let hp_before = state.player.current_hp;

        end_player_turn_phase_two(&mut state);

        assert_eq!(state.player.current_hp, hp_before);
    }

    #[test]
    fn turn_end_infection_deals_three_self_damage() {
        let mut state = state_with_curse_in_hand(CardId::Infection);
        let hp_before = state.player.current_hp;

        end_player_turn_phase_two(&mut state);

        assert_eq!(state.player.current_hp, hp_before - 3);
    }

    /// BECKON: 6 UNBLOCKABLE HP loss — bypasses block entirely.
    #[test]
    fn turn_end_beckon_deals_six_unblockable() {
        let mut state = state_with_curse_in_hand(CardId::Beckon);
        state.player.block = 99;
        let hp_before = state.player.current_hp;

        end_player_turn_phase_two(&mut state);

        assert_eq!(state.player.current_hp, hp_before - 6);
        // Block remains intact — UNBLOCKABLE skips absorption.
        assert_eq!(state.player.block, 99);
    }

    /// BAD_LUCK: 13 UNBLOCKABLE HP loss.
    #[test]
    fn turn_end_bad_luck_deals_thirteen_unblockable() {
        let mut state = state_with_curse_in_hand(CardId::BadLuck);
        state.player.block = 50;
        let hp_before = state.player.current_hp;

        end_player_turn_phase_two(&mut state);

        assert_eq!(state.player.current_hp, hp_before - 13);
        assert_eq!(state.player.block, 50);
    }

    /// BAD_LUCK lethals a low-HP player and short-circuits the pipeline
    /// to `CombatLost`. Mirrors Python's `_check_combat_end()` inside
    /// the BAD_LUCK arm (`combat.py:2400`).
    #[test]
    fn turn_end_bad_luck_lethal_short_circuits() {
        let mut state = state_with_curse_in_hand(CardId::BadLuck);
        state.player.current_hp = 10;

        let result = end_player_turn_phase_two(&mut state);

        assert_eq!(result, StepResult::CombatLost);
        assert_eq!(state.player.current_hp, 0);
        assert!(state.is_over);
        assert!(!state.player_won);
    }

    #[test]
    fn turn_end_debt_still_charges_after_lethal_hand_damage() {
        let mut state = state_with_curse_in_hand(CardId::Wither);
        state.player.current_hp = 1;
        state.gold = 27;
        for id in 2..=3 {
            let uid = CardUid::new(id).expect("non-zero");
            state.cards.push(mk_curse(uid, CardId::Debt));
            state.player.hand.push(uid);
        }

        assert_eq!(
            end_player_turn_phase_two(&mut state),
            StepResult::CombatLost
        );
        assert_eq!(state.gold, 7);
    }

    #[test]
    fn turn_end_debt_loses_live_combat_gold() {
        // `state_with_curse_in_hand` defaults gold = 0; set > 10 to
        // observe the full loss.
        let mut state = state_with_curse_in_hand(CardId::Debt);
        state.gold = 50;
        let hp_before = state.player.current_hp;

        end_player_turn_phase_two(&mut state);

        assert_eq!(state.player.current_hp, hp_before);
        assert_eq!(state.player.discard.len(), 1);
        assert_eq!(
            state.gold, 40,
            "DEBT must lose 10 gold from live combat gold"
        );
    }

    #[test]
    fn turn_end_debt_clamps_gold_loss_to_available() {
        let mut state = state_with_curse_in_hand(CardId::Debt);
        state.gold = 5;

        end_player_turn_phase_two(&mut state);

        assert_eq!(state.gold, 0, "DEBT must clamp the loss to available gold");
    }

    /// DOUBT: applies WEAK 1 to the player.
    #[test]
    fn turn_end_doubt_applies_weak() {
        let mut state = state_with_curse_in_hand(CardId::Doubt);
        let player_uid = state.player.creature_uid.expect("creature uid set");

        end_player_turn_phase_two(&mut state);

        // Walk the player's powers and assert WEAK 1 is present.
        let creature = state
            .creatures
            .iter()
            .find(|c| c.id == player_uid.0)
            .expect("player creature");
        let weak = creature
            .powers
            .iter()
            .find_map(|p_uid| {
                state
                    .powers
                    .iter()
                    .find(|p| p.id == p_uid.0 && matches!(p.kind, crate::PowerKind::Weak))
            })
            .expect("WEAK power applied");
        assert_eq!(weak.amount, 1);
    }

    /// SHAME: applies FRAIL 1 to the player.
    #[test]
    fn turn_end_shame_applies_frail() {
        let mut state = state_with_curse_in_hand(CardId::Shame);
        let player_uid = state.player.creature_uid.expect("creature uid set");

        end_player_turn_phase_two(&mut state);

        let creature = state
            .creatures
            .iter()
            .find(|c| c.id == player_uid.0)
            .expect("player creature");
        let frail = creature
            .powers
            .iter()
            .find_map(|p_uid| {
                state
                    .powers
                    .iter()
                    .find(|p| p.id == p_uid.0 && matches!(p.kind, crate::PowerKind::Frail))
            })
            .expect("FRAIL power applied");
        assert_eq!(frail.amount, 1);
    }

    #[test]
    #[serial_test::serial(global_registry)]
    fn turn_end_regret_counts_only_the_hand_before_lightning_kills() {
        crate::relic_effects::install_default_registry();
        let mut state = state_with_cultists(2);
        state.phase = CombatPhase::PlayerPlayPhase;
        state.round = 1;
        for enemy in &mut state.creatures {
            enemy.current_hp = 3;
        }
        state.init_player_creature();
        state.player.orbs = crate::orbs::OrbSlots::with_default_capacity();
        state.player.orbs.channel(crate::orbs::Orb::Lightning);
        state.relics.push(crate::Relic::new(
            NonZeroU32::new(1).unwrap(),
            crate::RelicKind::GremlinHorn,
        ));
        let held = CardUid::new(1).unwrap();
        let drawn = CardUid::new(2).unwrap();
        state.cards.push(mk_curse(held, CardId::Regret));
        state.cards.push(mk_curse(drawn, CardId::Regret));
        state.player.hand.push(held);
        state.player.draw.push(drawn);

        assert_eq!(end_player_turn_phase_one(&mut state), StepResult::Advanced);
        assert_eq!(state.player.hand.as_slice(), &[held, drawn]);
        assert_eq!(end_player_turn_phase_two(&mut state), StepResult::Advanced);
        // The held copy counts itself. The copy drawn by Gremlin Horn costs no HP.
        assert_eq!(state.player.current_hp, 80 - 1);
    }

    /// REGRET: HP loss equals the snapshot of hand size at turn-end.
    /// With a 3-card hand of REGRET / REGRET / REGRET the snapshot is
    /// 3, and each card deals 3 UNBLOCKABLE HP loss — total 9.
    #[test]
    fn turn_end_regret_uses_hand_snapshot() {
        let mut state = state_for_end_turn_phase_one(0);
        state.player.current_hp = 50;
        state.player.max_hp = 50;
        state.player.block = 99; // proves UNBLOCKABLE bypass.
        let _ = state.init_player_creature();
        for i in 1..=3u32 {
            let uid = CardUid::new(i).expect("non-zero");
            state.cards.push(mk_curse(uid, CardId::Regret));
            state.player.hand.push(uid);
        }

        assert_eq!(end_player_turn_phase_one(&mut state), StepResult::Advanced);
        end_player_turn_phase_two(&mut state);

        // Each REGRET applies 3 HP loss (snapshot = 3). Total: 9. Block
        // unchanged (UNBLOCKABLE).
        assert_eq!(state.player.current_hp, 50 - 9);
        assert_eq!(state.player.block, 99);
    }

    /// REGRET's hand snapshot is taken BEFORE any in-hand effect
    /// discards a card. With a hand of REGRET + BURN (size 2), both
    /// cards trigger and REGRET sees snapshot=2 — even though BURN
    /// would shrink the hand by the time REGRET runs if the snapshot
    /// were re-evaluated.
    #[test]
    fn turn_end_regret_snapshot_is_pre_loop() {
        let mut state = state_for_end_turn_phase_one(0);
        state.player.current_hp = 50;
        state.player.max_hp = 50;
        let _ = state.init_player_creature();
        let uid_regret = CardUid::new(1).expect("non-zero");
        let uid_burn = CardUid::new(2).expect("non-zero");
        state.cards.push(mk_curse(uid_regret, CardId::Regret));
        state.cards.push(mk_curse(uid_burn, CardId::Burn));
        state.player.hand.push(uid_burn);
        state.player.hand.push(uid_regret);

        assert_eq!(end_player_turn_phase_one(&mut state), StepResult::Advanced);
        end_player_turn_phase_two(&mut state);

        // REGRET reads snapshot=2 → 2 unblockable HP loss; BURN → 2
        // self-damage. Total: 4 HP loss.
        assert_eq!(state.player.current_hp, 50 - 4);
    }

    /// Non-turn-end-in-hand cards (e.g. a Strike) are NOT discarded by
    /// the step-3 loop — they go through the normal flush at step 5.
    /// The pile mutation observed at step 5 is identical regardless of
    /// step 3, so we just assert that no extra HP / block churn fires.
    #[test]
    fn turn_end_filter_skips_non_curses() {
        let mut state = CombatState {
            rng: crate::dotnet_rng::Rng::new(0_i32),
            ..Default::default()
        };
        state.phase = CombatPhase::PlayerEndTurnPhaseOne;
        state.round = 1;
        state.player.current_hp = 50;
        state.player.max_hp = 50;
        let _ = state.init_player_creature();
        let uid = CardUid::new(1).expect("non-zero");
        state.cards.push(Card {
            uid,
            card_id: CardId::StrikeIronclad,
            cost: 1,
            card_type: CardType::Attack,
            target_type: TargetType::Enemy,
            upgraded: false,
            base_damage: 6,
            base_block: 0,
            ..Card::pod_defaults()
        });
        state.player.hand.push(uid);
        let hp_before = state.player.current_hp;

        end_player_turn_phase_two(&mut state);

        assert_eq!(state.player.current_hp, hp_before);
        // Strike still flushed to discard at step 5.
        assert_eq!(state.player.discard.len(), 1);
    }

    // ──────────────────────────────────────────────────────────────────
    // Bead `sts2-rs-76t5` — OneTwoPunch via card-play-count channel
    // ──────────────────────────────────────────────────────────────────
    //
    // Verifications use enemy HP delta from a Strike play (registered
    // via `card_effects::install_default_registry`) so we side-step
    // parallel-test races on the global j87 after-card-played counter.

    /// Build a Strike (Ironclad) instance attached to `state`. Returns
    /// the new card uid + hand index.
    fn push_strike_to_hand(state: &mut CombatState) -> (crate::CardUid, u8) {
        use crate::cards::{Card, CardId, CardType, TargetType};
        let uid = crate::CardUid::new((state.cards.len() + 1) as u32).expect("nz");
        state.cards.push(Card {
            uid,
            card_id: CardId::StrikeIronclad,
            cost: 0,
            card_type: CardType::Attack,
            target_type: TargetType::Enemy,
            upgraded: false,
            base_damage: 6,
            base_block: 0,
            ..Card::pod_defaults()
        });
        state.player.hand.push(uid);
        let idx = (state.player.hand.len() - 1) as u8;
        (uid, idx)
    }

    #[test]
    #[serial_test::serial(global_registry)]
    fn one_two_punch_doubles_first_attack() {
        use crate::{Power, PowerKind};

        crate::card_effects::ensure_installed();

        let mut state = state_with_cultists(1);
        let _ = start_combat(&mut state);

        let pid = std::num::NonZeroU32::new(7601).unwrap();
        state.powers.push(Power {
            id: pid,
            kind: PowerKind::OneTwoPunch,
            amount: 1,
            counter: 0,
            applier: None,
            skip_next_tick: false,
        });
        state.player.powers.push(crate::PowerUid(pid));

        let _ = start_player_turn(&mut state);
        let enemy_uid = state.enemy_uids[0];
        let enemy_idx = state
            .creatures
            .iter()
            .position(|c| c.id == enemy_uid.0)
            .expect("enemy creature");
        let hp_before = state.creatures[enemy_idx].current_hp;

        // Play card #1 (Strike, base_damage=6) — should hit twice for
        // 12 damage total (initial + OneTwoPunch replay).
        let (_uid, hand_idx) = push_strike_to_hand(&mut state);
        let _ = play_card(&mut state, hand_idx, Some(0));
        let hp_after_first = state.creatures[enemy_idx].current_hp;
        assert_eq!(
            hp_before - hp_after_first,
            12,
            "OneTwoPunch(1): first Attack should hit twice (6 + 6 = 12 damage)",
        );

        // OneTwoPunch power instance should be popped (amount 1 → 0 →
        // RemovePower).
        assert!(
            !state.powers.iter().any(|p| p.id == pid),
            "OneTwoPunch(1): power instance should be removed after exhaustion",
        );
        assert!(
            !state.player.powers.iter().any(|u| u.0 == pid),
            "OneTwoPunch(1): player.powers should not retain the popped uid",
        );

        // Play card #2 (Strike) — power is gone, single hit (6 damage).
        let (_uid2, hand_idx) = push_strike_to_hand(&mut state);
        let _ = play_card(&mut state, hand_idx, Some(0));
        let hp_after_second = state.creatures[enemy_idx].current_hp;
        assert_eq!(
            hp_after_first - hp_after_second,
            6,
            "OneTwoPunch exhausted: second Attack should hit once (6 damage)",
        );
    }

    #[test]
    #[serial_test::serial(global_registry)]
    fn one_two_punch_decrements_when_amount_above_one() {
        use crate::{Power, PowerKind};

        crate::card_effects::ensure_installed();

        let mut state = state_with_cultists(1);
        let _ = start_combat(&mut state);

        let pid = std::num::NonZeroU32::new(7602).unwrap();
        state.powers.push(Power {
            id: pid,
            kind: PowerKind::OneTwoPunch,
            amount: 2,
            counter: 0,
            applier: None,
            skip_next_tick: false,
        });
        state.player.powers.push(crate::PowerUid(pid));

        let _ = start_player_turn(&mut state);
        let enemy_uid = state.enemy_uids[0];
        let enemy_idx = state
            .creatures
            .iter()
            .position(|c| c.id == enemy_uid.0)
            .expect("enemy creature");
        let hp_before = state.creatures[enemy_idx].current_hp;

        // First Attack play (Strike → 12 damage from 2 hits).
        let (_uid1, hand_idx) = push_strike_to_hand(&mut state);
        let _ = play_card(&mut state, hand_idx, Some(0));
        let hp_after_first = state.creatures[enemy_idx].current_hp;
        assert_eq!(
            hp_before - hp_after_first,
            12,
            "OneTwoPunch(2): first Attack still gets the bonus play (2 hits)",
        );
        assert_eq!(
            state.powers.get_by_id(pid).map(|p| p.amount),
            Some(1),
            "OneTwoPunch(2): amount should decrement to 1 after first Attack",
        );

        // Second Attack play — bonus still applies (1 → 0 → popped).
        let (_uid2, hand_idx) = push_strike_to_hand(&mut state);
        let _ = play_card(&mut state, hand_idx, Some(0));
        let hp_after_second = state.creatures[enemy_idx].current_hp;
        assert_eq!(
            hp_after_first - hp_after_second,
            12,
            "OneTwoPunch(1 remaining): second Attack still gets the bonus play",
        );
        assert!(
            !state.powers.iter().any(|p| p.id == pid),
            "OneTwoPunch: power instance should be removed when amount hits 0",
        );
    }

    /// `OneTwoPunch` does NOT trigger on a Skill (only Attacks). The
    /// power instance is left untouched and the player's block reflects
    /// a single Defend play (5).
    #[test]
    #[serial_test::serial(global_registry)]
    fn one_two_punch_skips_non_attacks() {
        use crate::cards::{Card, CardId, CardType, TargetType};
        use crate::{Power, PowerKind};

        crate::card_effects::ensure_installed();

        let mut state = state_with_cultists(1);
        let _ = start_combat(&mut state);

        let pid = std::num::NonZeroU32::new(7603).unwrap();
        state.powers.push(Power {
            id: pid,
            kind: PowerKind::OneTwoPunch,
            amount: 1,
            counter: 0,
            applier: None,
            skip_next_tick: false,
        });
        state.player.powers.push(crate::PowerUid(pid));

        let _ = start_player_turn(&mut state);
        let block_before = state.player.block;

        // Defend (Self_, +5 block).
        let uid = crate::CardUid::new((state.cards.len() + 1) as u32).expect("nz");
        state.cards.push(Card {
            uid,
            card_id: CardId::DefendIronclad,
            cost: 0,
            card_type: CardType::Skill,
            target_type: TargetType::Self_,
            upgraded: false,
            base_damage: 0,
            base_block: 5,
            ..Card::pod_defaults()
        });
        state.player.hand.push(uid);
        let hand_idx = (state.player.hand.len() - 1) as u8;
        let _ = play_card(&mut state, hand_idx, None);

        assert_eq!(
            state.player.block - block_before,
            5,
            "OneTwoPunch should not double-apply Defend (+5 block, not +10)",
        );
        assert_eq!(
            state.powers.get_by_id(pid).map(|p| p.amount),
            Some(1),
            "OneTwoPunch amount should be unchanged after a Skill play",
        );
    }

    #[test]
    #[serial_test::serial(global_registry)]
    fn qjw41_chains_before_turn_end_clears_bound_from_all_player_cards() {
        use crate::cards::{Card, CardId, CardType, TargetType};
        use crate::{card_afflictions, Power, PowerKind};

        crate::card_effects::ensure_installed();

        let mut state = state_with_cultists(1);
        let _ = start_combat(&mut state);

        // Pre-seed 3 Attack cards in hand, each with Bound.
        let first_uid = state.cards.len() + 1;
        for i in 0..3u32 {
            let raw = u32::try_from(first_uid + i as usize).expect("fits");
            let uid = crate::CardUid::new(raw).expect("nz");
            let mut card = Card {
                uid,
                card_id: CardId::StrikeIronclad,
                cost: 1,
                card_type: CardType::Attack,
                target_type: TargetType::Enemy,
                upgraded: false,
                base_damage: 6,
                base_block: 0,
                ..Card::pod_defaults()
            };
            assert!(card.set_affliction(card_afflictions::CardAffliction::new(
                card_afflictions::CardAfflictionKind::Bound,
                1,
            )));
            state.cards.push(card);
            state.player.hand.push(uid);
        }

        let pid = std::num::NonZeroU32::new(99001).unwrap();
        state.powers.push(Power {
            id: pid,
            kind: PowerKind::ChainsOfBinding,
            amount: 3,
            counter: 0,
            applier: None,
            skip_next_tick: false,
        });
        state.player.powers.push(crate::PowerUid(pid));

        // Advance to PlayerPlayPhase (start_combat leaves the state at
        // PlayerTurnStart; end_player_turn_phase_one debug-asserts phase
        // == PlayerPlayPhase).
        let _ = start_player_turn(&mut state);

        assert_eq!(
            state
                .cards
                .iter()
                .filter(|c| c.affliction.is_some())
                .count(),
            3,
            "preseed: 3 Bound cards before turn end",
        );

        let _ = end_player_turn_phase_one(&mut state);

        assert_eq!(
            state
                .cards
                .iter()
                .filter(|c| c.affliction.is_some())
                .count(),
            0,
            "qjw41: all Bound afflictions cleared on player turn end",
        );
    }

    #[test]
    #[serial_test::serial(global_registry)]
    fn f0own_chains_blocks_second_bound_card_play_in_same_turn() {
        use crate::cards::{Card, CardId, CardType, TargetType};
        use crate::{card_afflictions, Power, PowerKind};

        crate::card_effects::ensure_installed();

        let mut state = state_with_cultists(1);
        let _ = start_combat(&mut state);

        // Pre-seed 2 Strike cards in hand, each with Bound.
        let first_uid = state.cards.len() + 1;
        let mut uids = Vec::new();
        for i in 0..2u32 {
            let raw = u32::try_from(first_uid + i as usize).expect("fits");
            let uid = crate::CardUid::new(raw).expect("nz");
            let mut card = Card {
                uid,
                card_id: CardId::StrikeIronclad,
                cost: 1,
                card_type: CardType::Attack,
                target_type: TargetType::Enemy,
                upgraded: false,
                base_damage: 6,
                base_block: 0,
                ..Card::pod_defaults()
            };
            assert!(card.set_affliction(card_afflictions::CardAffliction::new(
                card_afflictions::CardAfflictionKind::Bound,
                1,
            )));
            state.cards.push(card);
            state.player.hand.push(uid);
            uids.push(uid);
        }

        let pid = std::num::NonZeroU32::new(99101).unwrap();
        state.powers.push(Power {
            id: pid,
            kind: PowerKind::ChainsOfBinding,
            amount: 3,
            counter: 0,
            applier: None,
            skip_next_tick: false,
        });
        state.player.powers.push(crate::PowerUid(pid));

        let _ = start_player_turn(&mut state);

        // Ensure enough energy for two attempts (default starts at 3).
        assert!(state.player.energy >= 2, "preseed energy >= 2");
        let energy_before = state.player.energy;
        let hand_len_before = state.player.hand.len();

        // First play: Bound card, should succeed.
        let _ = play_card(&mut state, 0, Some(0));
        assert!(
            state.combat_log.chains_bound_card_played_this_turn,
            "first Bound play must set chains_bound_card_played_this_turn",
        );
        assert_eq!(
            state.player.hand.len(),
            hand_len_before - 1,
            "first Bound play removes the card from hand",
        );
        let energy_after_first = state.player.energy;
        assert!(
            energy_after_first < energy_before,
            "first play spent energy"
        );

        // Second play: Bound card, should be rejected.
        // Find the remaining Bound card's hand index.
        let remaining_uid = uids[1];
        let hand_idx = state
            .player
            .hand
            .iter()
            .position(|u| *u == remaining_uid)
            .expect("second Bound card still in hand") as u8;
        let result = play_card(&mut state, hand_idx, Some(0));

        assert!(
            matches!(result, StepResult::Advanced),
            "second Bound play must be rejected as Advanced no-op",
        );
        assert_eq!(
            state.player.energy, energy_after_first,
            "rejected second play must NOT spend energy",
        );
        assert!(
            state.player.hand.contains(&remaining_uid),
            "rejected card must stay in hand",
        );
    }

    #[test]
    #[serial_test::serial(global_registry)]
    fn ybtmu_chains_of_binding_filters_second_bound_card_from_legal_actions() {
        use crate::cards::{Card, CardId, CardType, TargetType};
        use crate::{card_afflictions, Power, PowerKind};

        crate::card_effects::ensure_installed();

        let mut state = state_with_cultists(1);
        let _ = start_combat(&mut state);

        let first_uid = state.cards.len() + 1;
        let mut uids = Vec::new();
        for i in 0..2u32 {
            let raw = u32::try_from(first_uid + i as usize).expect("fits");
            let uid = crate::CardUid::new(raw).expect("nz");
            let mut card = Card {
                uid,
                card_id: CardId::StrikeIronclad,
                cost: 1,
                card_type: CardType::Attack,
                target_type: TargetType::Enemy,
                upgraded: false,
                base_damage: 6,
                base_block: 0,
                ..Card::pod_defaults()
            };
            assert!(card.set_affliction(card_afflictions::CardAffliction::new(
                card_afflictions::CardAfflictionKind::Bound,
                1,
            )));
            state.cards.push(card);
            state.player.hand.push(uid);
            uids.push(uid);
        }

        let pid = std::num::NonZeroU32::new(99301).unwrap();
        state.powers.push(Power {
            id: pid,
            kind: PowerKind::ChainsOfBinding,
            amount: 3,
            counter: 0,
            applier: None,
            skip_next_tick: false,
        });
        state.player.powers.push(crate::PowerUid(pid));

        let _ = start_player_turn(&mut state);
        assert!(state.player.energy >= 2, "preseed energy >= 2");

        // Before any Bound play, BOTH Bound cards are playable.
        let plays_before = crate::legal_actions(&state)
            .iter()
            .filter(|a| matches!(a, crate::Action::PlayCard { .. }))
            .count();
        assert!(
            plays_before >= 2,
            "both Bound cards must be legal before any Bound play (got {plays_before})",
        );

        // Play the first Bound card.
        let _ = play_card(&mut state, 0, Some(0));
        assert!(
            state.combat_log.chains_bound_card_played_this_turn,
            "first Bound play sets chains_bound_card_played_this_turn",
        );

        // The remaining Bound card must NOT be listed as legal anymore —
        // `play_card` would reject it, so `legal_actions` must agree.
        let remaining_uid = uids[1];
        let remaining_hand_idx = state
            .player
            .hand
            .iter()
            .position(|u| *u == remaining_uid)
            .expect("second Bound card still in hand") as u8;
        let still_listed = crate::legal_actions(&state).iter().any(|a| {
            matches!(
                a,
                crate::Action::PlayCard { hand_index, .. } if *hand_index == remaining_hand_idx
            )
        });
        assert!(
            !still_listed,
            "second Bound card must be filtered from legal_actions after the first Bound play",
        );
    }

    #[test]
    #[serial_test::serial(global_registry)]
    fn ybtmu_sloth_limits_player_to_amount_card_plays_per_turn() {
        use crate::cards::{Card, CardId, CardType, TargetType};
        use crate::{Power, PowerKind};

        crate::card_effects::ensure_installed();

        let mut state = state_with_cultists(1);
        let _ = start_combat(&mut state);

        let first_uid = state.cards.len() + 1;
        let mut uids = Vec::new();
        for i in 0..2u32 {
            let raw = u32::try_from(first_uid + i as usize).expect("fits");
            let uid = crate::CardUid::new(raw).expect("nz");
            state.cards.push(Card {
                uid,
                card_id: CardId::StrikeIronclad,
                cost: 1,
                card_type: CardType::Attack,
                target_type: TargetType::Enemy,
                upgraded: false,
                base_damage: 6,
                base_block: 0,
                ..Card::pod_defaults()
            });
            state.player.hand.push(uid);
            uids.push(uid);
        }

        let pid = std::num::NonZeroU32::new(99201).unwrap();
        state.powers.push(Power {
            id: pid,
            kind: PowerKind::Sloth,
            amount: 1,
            counter: 0,
            applier: None,
            skip_next_tick: false,
        });
        state.player.powers.push(crate::PowerUid(pid));

        let _ = start_player_turn(&mut state);
        assert!(state.player.energy >= 2, "preseed energy >= 2");

        // 0 cards played < cap 1 → plays are legal.
        assert!(
            crate::legal_actions(&state)
                .iter()
                .any(|a| matches!(a, crate::Action::PlayCard { .. })),
            "Sloth(1) with 0 plays this turn still allows a play",
        );

        // First play succeeds.
        let _ = play_card(&mut state, 0, Some(0));
        assert_eq!(
            state.count_player_cards_played_this_turn(None),
            1,
            "first play counts toward the per-turn total",
        );

        // 1 played >= cap 1 → no further plays are legal, and play_card no-ops.
        assert!(
            !crate::legal_actions(&state)
                .iter()
                .any(|a| matches!(a, crate::Action::PlayCard { .. })),
            "Sloth(1) blocks all plays after the cap is reached",
        );
        let energy_before = state.player.energy;
        let remaining_uid = uids[1];
        let hand_idx = state
            .player
            .hand
            .iter()
            .position(|u| *u == remaining_uid)
            .expect("second card still in hand") as u8;
        let result = play_card(&mut state, hand_idx, Some(0));
        assert!(
            matches!(result, StepResult::Advanced),
            "second play rejected as Advanced no-op",
        );
        assert_eq!(
            state.player.energy, energy_before,
            "rejected play spends no energy",
        );
        assert!(
            state.player.hand.contains(&remaining_uid),
            "rejected card stays in hand",
        );
    }

    // Synthetic stand-ins for KnowledgeDemon's CURSE_OF_KNOWLEDGE `effect_fn`
    // (the real one lives in `sts2-content`, which core cannot depend on).
    // Each stamps the pre-increment curse counter exactly as the content
    // effect does; `open_monster_curse_select` turns that into the screen.
    fn curse_stamp_0(state: &mut CombatState, _owner: CreatureUid) {
        state.pending_curse_choice = Some(0);
    }
    fn curse_stamp_1(state: &mut CombatState, _owner: CreatureUid) {
        state.pending_curse_choice = Some(1);
    }
    fn curse_stamp_2(state: &mut CombatState, _owner: CreatureUid) {
        state.pending_curse_choice = Some(2);
    }
    fn curse_noop(_state: &mut CombatState, _owner: CreatureUid) {}

    /// A 2-state moveset shaped like KnowledgeDemon's: a `DebuffIntent` curse
    /// move that opens the blocking screen, following up into a plain attack.
    fn curse_test_ai(counter: u8) -> crate::monster_ai::MonsterAi {
        use std::collections::BTreeMap;

        use crate::monster_ai::{MonsterAi, MonsterState, MoveState};

        let effect: crate::monster_ai::EffectFn = match counter {
            0 => curse_stamp_0,
            1 => curse_stamp_1,
            _ => curse_stamp_2,
        };
        let mut s: BTreeMap<&'static str, MonsterState> = BTreeMap::new();
        s.insert(
            "CURSE",
            MonsterState::Move(MoveState {
                id: "CURSE",
                effect,
                intents: smallvec::smallvec![Intent::Debuff {
                    kind: PowerKind::Weak,
                    amount: 0
                }],
                follow_up: Some("SLAP"),
                must_perform_once: false,
            }),
        );
        s.insert(
            "SLAP",
            MonsterState::Move(MoveState {
                id: "SLAP",
                effect: curse_noop,
                intents: smallvec::smallvec![Intent::Attack { damage: 1 }],
                follow_up: Some("CURSE"),
                must_perform_once: false,
            }),
        );
        MonsterAi::new(s, "CURSE")
    }

    fn drive_curse_choice(counter: u8, pick: u8) -> CombatState {
        crate::card_effects::ensure_installed();
        let mut state = state_with_cultists(1);
        let _ = start_combat(&mut state);
        // Arm the lone enemy with the curse-shaped moveset and telegraph it.
        let uid = state.enemy_uids[0];
        state.creatures[0].ai = Some(curse_test_ai(counter));
        if let Some(ai) = state.creatures[0].ai.as_mut() {
            ai.set_owner(uid);
        }
        state.creatures[0].intent = Some(Intent::Debuff {
            kind: PowerKind::Weak,
            amount: 0,
        });
        let round_before = state.round;
        state.side = Side::Enemy;
        state.phase = CombatPhase::EnemyTurnExec;

        let result = enemy_turn_exec(&mut state);
        assert_eq!(
            result,
            StepResult::PendingChoice,
            "the curse move must suspend the enemy turn on its blocking screen",
        );
        assert_eq!(
            state.phase,
            CombatPhase::EnemyTurnExec,
            "the suspended state is still mid-enemy-turn (C# pauses in place)",
        );
        assert_eq!(
            state.round, round_before,
            "the round does NOT advance while the screen is open",
        );
        assert!(
            state.pending_enemy_exec_resume.is_some(),
            "the rest of the enemy turn is parked",
        );
        let pc = state.pending_choice.as_ref().expect("curse choice opened");
        assert_eq!(pc.kind, crate::ChoiceKind::MonsterCurseSelect);
        assert_eq!(pc.options.len(), 2);
        assert_eq!(pc.options[0].card_id, crate::cards::CardId::Disintegration);

        let mut sel: smallvec::SmallVec<[u8; 4]> = smallvec::SmallVec::new();
        sel.push(pick);
        let _ = crate::apply(&mut state, crate::Action::ResolveChoice { selection: sel });
        assert!(
            state.pending_choice.is_none(),
            "resolution clears the choice",
        );
        assert!(
            state.pending_curse_choice.is_none(),
            "resolution consumes the curse marker",
        );
        assert!(
            state.pending_enemy_exec_resume.is_none(),
            "resolution consumes the parked enemy turn",
        );
        assert_eq!(
            state.round,
            round_before + 1,
            "the parked enemy turn completes on resolution (round advances)",
        );
        state
    }

    /// The suspended enemy turn resumes at the monster that had not yet acted:
    /// with the curse monster in slot 0 and a plain attacker in slot 1, the
    /// attacker's damage lands only AFTER the curse screen is answered.
    #[test]
    #[serial_test::serial(global_registry)]
    fn curse_screen_suspends_the_rest_of_the_enemy_turn() {
        crate::card_effects::ensure_installed();
        let mut state = state_with_cultists(2);
        let _ = start_combat(&mut state);
        let curse_uid = state.enemy_uids[0];
        state.creatures[0].ai = Some(curse_test_ai(0));
        if let Some(ai) = state.creatures[0].ai.as_mut() {
            ai.set_owner(curse_uid);
        }
        state.creatures[0].intent = Some(Intent::Debuff {
            kind: PowerKind::Weak,
            amount: 0,
        });
        state.creatures[1].intent = Some(Intent::Attack { damage: 7 });
        let hp_before = state.player.current_hp;
        state.side = Side::Enemy;
        state.phase = CombatPhase::EnemyTurnExec;

        assert_eq!(enemy_turn_exec(&mut state), StepResult::PendingChoice);
        assert_eq!(
            state.player.current_hp, hp_before,
            "the second monster has NOT acted while the screen is open",
        );
        assert_eq!(
            state
                .pending_enemy_exec_resume
                .as_ref()
                .map(|r| r.next_index),
            Some(1),
            "the walk is parked on the not-yet-acted monster",
        );

        let mut sel: smallvec::SmallVec<[u8; 4]> = smallvec::SmallVec::new();
        sel.push(0);
        let _ = crate::apply(&mut state, crate::Action::ResolveChoice { selection: sel });
        assert_eq!(
            state.player.current_hp,
            hp_before - 7,
            "the parked monster acts once the screen is answered",
        );
    }

    fn player_power_amt(state: &CombatState, kind: PowerKind) -> i32 {
        state
            .player
            .powers
            .iter()
            .find_map(|puid| {
                state
                    .powers
                    .iter()
                    .find(|p| p.id == puid.0 && p.kind == kind)
                    .map(|p| p.amount)
            })
            .unwrap_or(0)
    }

    #[test]
    #[serial_test::serial(global_registry)]
    fn ybtmu_curse_choice_index0_applies_disintegration_by_counter() {
        use crate::PowerKind;
        // Option 0 = Disintegration; amount = {6,7,8} by counter.
        let s0 = drive_curse_choice(0, 0);
        assert_eq!(player_power_amt(&s0, PowerKind::Disintegration), 6);
        let s1 = drive_curse_choice(1, 0);
        assert_eq!(player_power_amt(&s1, PowerKind::Disintegration), 7);
        let s2 = drive_curse_choice(2, 0);
        assert_eq!(player_power_amt(&s2, PowerKind::Disintegration), 8);
    }

    #[test]
    #[serial_test::serial(global_registry)]
    fn ybtmu_curse_choice_index1_applies_counter_alt_power() {
        use crate::PowerKind;
        let s0 = drive_curse_choice(0, 1);
        assert_eq!(player_power_amt(&s0, PowerKind::MindRot), 1);
        assert_eq!(player_power_amt(&s0, PowerKind::Disintegration), 0);
        let s1 = drive_curse_choice(1, 1);
        assert_eq!(player_power_amt(&s1, PowerKind::Sloth), 3);
        let s2 = drive_curse_choice(2, 1);
        assert_eq!(player_power_amt(&s2, PowerKind::WasteAway), 1);
    }

    #[test]
    #[serial_test::serial(global_registry)]
    fn one_two_punch_removed_on_player_turn_end() {
        use crate::hooks::{self, TurnSideCtx};
        use crate::{Power, PowerKind, Side};

        crate::card_effects::ensure_installed();

        let mut state = state_with_cultists(1);
        let _ = start_combat(&mut state);

        let pid = std::num::NonZeroU32::new(7604).unwrap();
        state.powers.push(Power {
            id: pid,
            kind: PowerKind::OneTwoPunch,
            amount: 1,
            counter: 0,
            applier: None,
            skip_next_tick: false,
        });
        state.player.powers.push(crate::PowerUid(pid));

        let _ = start_player_turn(&mut state);
        hooks::dispatch_after_turn_end(&mut state, &TurnSideCtx { side: Side::Player });

        assert!(
            !state.powers.iter().any(|p| p.id == pid),
            "OneTwoPunch should be removed on owner-side turn end",
        );
        assert!(
            !state.player.powers.iter().any(|u| u.0 == pid),
            "player.powers should not retain the popped uid",
        );
    }

    /// `OneTwoPunch` is NOT removed on the enemy-side turn-end pass —
    /// the owner-side guard mirrors Python `if side == owner.side`.
    #[test]
    #[serial_test::serial(global_registry)]
    fn one_two_punch_persists_through_enemy_turn_end() {
        use crate::hooks::{self, TurnSideCtx};
        use crate::{Power, PowerKind, Side};

        crate::card_effects::ensure_installed();

        let mut state = state_with_cultists(1);
        let _ = start_combat(&mut state);

        let pid = std::num::NonZeroU32::new(7605).unwrap();
        state.powers.push(Power {
            id: pid,
            kind: PowerKind::OneTwoPunch,
            amount: 1,
            counter: 0,
            applier: None,
            skip_next_tick: false,
        });
        state.player.powers.push(crate::PowerUid(pid));

        let _ = start_player_turn(&mut state);
        hooks::dispatch_after_turn_end(&mut state, &TurnSideCtx { side: Side::Enemy });

        assert!(
            state.powers.iter().any(|p| p.id == pid),
            "OneTwoPunch should NOT be removed by enemy-side after_turn_end",
        );
    }

    /// `RagePower` is removed at owner-side turn end. Mirrors Python
    /// `RagePower.after_turn_end` at
    /// `sts2-rl-agent@01c094d:sts2_env/powers/card_play_effects.py:168-172`.
    /// Without removal, Rage's "+block on attack played" body fires
    /// across all subsequent turns.
    #[test]
    #[serial_test::serial(global_registry)]
    fn rage_removed_on_player_turn_end() {
        use crate::hooks::{self, TurnSideCtx};
        use crate::{Power, PowerKind, Side};

        crate::card_effects::ensure_installed();

        let mut state = state_with_cultists(1);
        let _ = start_combat(&mut state);

        let pid = std::num::NonZeroU32::new(7610).unwrap();
        state.powers.push(Power {
            id: pid,
            kind: PowerKind::Rage,
            amount: 3,
            counter: 0,
            applier: None,
            skip_next_tick: false,
        });
        state.player.powers.push(crate::PowerUid(pid));

        let _ = start_player_turn(&mut state);
        hooks::dispatch_after_turn_end(&mut state, &TurnSideCtx { side: Side::Player });

        assert!(
            !state.powers.iter().any(|p| p.id == pid),
            "Rage should be removed on owner-side turn end",
        );
        assert!(
            !state.player.powers.iter().any(|u| u.0 == pid),
            "player.powers should not retain the popped Rage uid",
        );
    }

    /// `FlameBarrierPower` is removed at the *opposite*-side turn end —
    /// for a player-applied FlameBarrier, that's the end of the enemy
    /// turn. Mirrors Python
    /// `FlameBarrierPower.after_turn_end` at
    /// `sts2-rl-agent@01c094d:sts2_env/powers/damage_reactions.py:105-111`
    /// (`if owner.side != side: pop`).
    #[test]
    #[serial_test::serial(global_registry)]
    fn flame_barrier_removed_on_enemy_turn_end() {
        use crate::hooks::{self, TurnSideCtx};
        use crate::{Power, PowerKind, Side};

        crate::card_effects::ensure_installed();

        let mut state = state_with_cultists(1);
        let _ = start_combat(&mut state);

        let pid = std::num::NonZeroU32::new(7611).unwrap();
        state.powers.push(Power {
            id: pid,
            kind: PowerKind::FlameBarrier,
            amount: 4,
            counter: 0,
            applier: None,
            skip_next_tick: false,
        });
        state.player.powers.push(crate::PowerUid(pid));

        let _ = start_player_turn(&mut state);

        // Player-side turn-end pass: FlameBarrier must NOT be removed yet.
        hooks::dispatch_after_turn_end(&mut state, &TurnSideCtx { side: Side::Player });
        assert!(
            state.powers.iter().any(|p| p.id == pid),
            "FlameBarrier must survive owner-side turn end (opposite-side guard)",
        );

        // Enemy-side turn-end pass: now the opposite-side guard fires.
        hooks::dispatch_after_turn_end(&mut state, &TurnSideCtx { side: Side::Enemy });
        assert!(
            !state.powers.iter().any(|p| p.id == pid),
            "FlameBarrier should be removed at the end of the enemy turn",
        );
    }

    /// `RupturePower`: when the owner loses HP on their own turn (and
    /// damage > 0), gain `amount` Strength. Mirrors Python
    /// `RupturePower.after_damage_received` at
    /// `sts2-rl-agent@01c094d:sts2_env/powers/card_play_effects.py:217-229`.
    /// Wired inline in `dispatch_after_damage_received` because the post-
    /// mitigation `damage` value isn't visible in the per-listener fn.
    #[test]
    #[serial_test::serial(global_registry)]
    fn rupture_grants_strength_on_player_damage() {
        use crate::combat_loop::{CreatureRef, ValueProps};
        use crate::hooks::{self, DamageCtx};
        use crate::{Power, PowerKind, Side};

        crate::card_effects::ensure_installed();

        let mut state = state_with_cultists(1);
        state.player.current_hp = 50;
        state.player.max_hp = 50;
        state.init_player_creature();
        state.side = Side::Player;

        let pid = std::num::NonZeroU32::new(7620).unwrap();
        state.powers.push(Power {
            id: pid,
            kind: PowerKind::Rupture,
            amount: 2,
            counter: 0,
            applier: None,
            skip_next_tick: false,
        });
        state.player.powers.push(crate::PowerUid(pid));

        // Simulate a powered hit on the player (damage = 5).
        let ctx = DamageCtx {
            dealer: CreatureRef::Enemy(state.enemy_uids[0]),
            target: CreatureRef::Player,
            props: ValueProps::MOVE,
        };
        hooks::dispatch_after_damage_received(&mut state, &ctx, 5);

        let str_amount = state
            .powers
            .iter()
            .find(|p| p.kind == PowerKind::Strength)
            .map_or(0, |p| p.amount);
        assert_eq!(
            str_amount, 2,
            "Rupture(2) on own-turn HP loss should grant +2 Strength",
        );
    }

    /// `RupturePower` does NOT fire when `damage == 0` (Python gate
    /// `damage > 0`), even if the player is otherwise targeted.
    #[test]
    #[serial_test::serial(global_registry)]
    fn rupture_does_not_fire_on_zero_damage() {
        use crate::combat_loop::{CreatureRef, ValueProps};
        use crate::hooks::{self, DamageCtx};
        use crate::{Power, PowerKind, Side};

        crate::card_effects::ensure_installed();

        let mut state = state_with_cultists(1);
        state.player.current_hp = 50;
        state.player.max_hp = 50;
        state.init_player_creature();
        state.side = Side::Player;

        let pid = std::num::NonZeroU32::new(7621).unwrap();
        state.powers.push(Power {
            id: pid,
            kind: PowerKind::Rupture,
            amount: 2,
            counter: 0,
            applier: None,
            skip_next_tick: false,
        });
        state.player.powers.push(crate::PowerUid(pid));

        let ctx = DamageCtx {
            dealer: CreatureRef::Enemy(state.enemy_uids[0]),
            target: CreatureRef::Player,
            props: ValueProps::MOVE,
        };
        hooks::dispatch_after_damage_received(&mut state, &ctx, 0);

        assert!(
            !state.powers.iter().any(|p| p.kind == PowerKind::Strength),
            "Rupture must not fire on damage == 0",
        );
    }

    /// `JuggernautPower`: when the player gains block, deal `amount`
    /// unpowered damage to a random alive enemy. Mirrors Python
    /// `JuggernautPower.after_block_gained` at
    /// `sts2-rl-agent@01c094d:sts2_env/powers/card_play_effects.py:249-265`.
    #[test]
    #[serial_test::serial(global_registry)]
    fn juggernaut_deals_damage_on_player_block_gain() {
        use crate::{Power, PowerKind};

        crate::card_effects::ensure_installed();

        let mut state = state_with_cultists(1);
        let _ = start_combat(&mut state);
        let _ = start_player_turn(&mut state);

        let pid = std::num::NonZeroU32::new(7622).unwrap();
        state.powers.push(Power {
            id: pid,
            kind: PowerKind::Juggernaut,
            amount: 5,
            counter: 0,
            applier: None,
            skip_next_tick: false,
        });
        state.player.powers.push(crate::PowerUid(pid));

        let enemy_uid = state.enemy_uids[0];
        let enemy_idx = state
            .creatures
            .iter()
            .position(|c| c.id == enemy_uid.0)
            .expect("enemy creature");
        let hp_before = state.creatures[enemy_idx].current_hp;

        crate::card_effects::gain_block_player(&mut state, 8);

        let hp_after = state.creatures[enemy_idx].current_hp;
        assert_eq!(
            hp_before - hp_after,
            5,
            "Juggernaut(5) should deal 5 unpowered damage to the random enemy on block gain",
        );
        assert!(
            state.player.block >= 8,
            "Player should still have gained the block (Juggernaut is a side effect)",
        );
    }

    // ── sts2-rs-3guy: request_end_turn_after_play rider ────────────────────

    #[test]
    #[serial_test::serial(global_registry)]
    fn request_end_turn_after_play_advances_phase() {
        crate::card_effects::ensure_installed();
        let mut state = state_with_cultists(1);
        let _ = start_combat(&mut state);
        let _ = start_player_turn(&mut state);
        assert_eq!(state.phase, CombatPhase::PlayerPlayPhase);
        let round_before = state.round;

        // Simulate a VoidForm-style handler by raising the flag before
        // the play resolves. (The real VoidForm body raises this from
        // inside `card_effects::dispatch`; the test bypasses by setting
        // it pre-play to keep the fixture self-contained.)
        state.player.request_end_turn_after_play = true;

        let (_uid, hand_idx) = push_strike_to_hand(&mut state);
        let res = play_card(&mut state, hand_idx, Some(0));

        // The full chain ran: the enemy took its turn and the player is
        // back in the play phase of the NEXT round — NOT parked in
        // `PlayerEndTurnPhaseOne` with the enemy turn skipped.
        assert_eq!(
            state.phase,
            CombatPhase::PlayerPlayPhase,
            "request_end_turn_after_play: should land back in the next player's play phase",
        );
        assert_eq!(
            state.round,
            round_before + 1,
            "request_end_turn_after_play: the round must advance (enemy turn ran)",
        );
        assert!(
            !state.player.request_end_turn_after_play,
            "request_end_turn_after_play: flag should be cleared after consumption",
        );
        assert!(
            matches!(res, StepResult::Advanced),
            "request_end_turn_after_play: should signal Advanced on rider trigger",
        );
    }

    /// With the flag low, `play_card` leaves the phase unchanged (still
    /// `PlayerPlayPhase`) so the player can keep playing cards. Locks
    /// in the "default off" contract — the rider is opt-in per
    /// handler, not a global side-effect.
    #[test]
    #[serial_test::serial(global_registry)]
    fn request_end_turn_after_play_does_not_fire_when_low() {
        crate::card_effects::ensure_installed();
        let mut state = state_with_cultists(1);
        let _ = start_combat(&mut state);
        let _ = start_player_turn(&mut state);
        assert!(!state.player.request_end_turn_after_play);

        let (_uid, hand_idx) = push_strike_to_hand(&mut state);
        let _ = play_card(&mut state, hand_idx, Some(0));

        assert_eq!(
            state.phase,
            CombatPhase::PlayerPlayPhase,
            "no rider: phase should stay at PlayerPlayPhase",
        );
    }

    /// `start_player_turn` clears any stale `request_end_turn_after_play`
    /// at the top of the player's turn. Guards against a save/load
    /// round-trip that captured the state mid-play before the
    /// bottom-of-`play_card` consumer ran.
    #[test]
    #[serial_test::serial(global_registry)]
    fn request_end_turn_after_play_resets_at_turn_start() {
        crate::card_effects::ensure_installed();
        let mut state = state_with_cultists(1);
        let _ = start_combat(&mut state);
        state.player.request_end_turn_after_play = true;

        let _ = start_player_turn(&mut state);

        assert!(
            !state.player.request_end_turn_after_play,
            "start_player_turn should clear any stale end-turn-after-play flag",
        );
    }

    /// Bead `sts2-rs-79tv9` (dvqa1.2): the cross-creature AfterDeath
    /// dispatch fires every registered listener once per
    /// `(dead, witness)` pair, drains
    /// `combat_log.newly_dead_this_turn`, and skips the dead
    /// creature itself + any creature without a listener. Empty
    /// carrier → no-op.
    #[test]
    fn after_death_dispatch_fires_once_per_witness_and_drains() {
        use crate::monster_ai::{MonsterAi, MonsterState, MoveState};
        use smallvec::smallvec as sv;
        use std::collections::BTreeMap;
        use std::sync::atomic::{AtomicI32, Ordering};

        // Shared listener counter. `fn` pointers can't capture
        // closures, so use a static atomic the listener increments
        // and the test reads.
        static FIRED: AtomicI32 = AtomicI32::new(0);
        fn listener(_state: &mut CombatState, _dead: CreatureUid, _owner: CreatureUid) {
            FIRED.fetch_add(1, Ordering::SeqCst);
        }
        fn noop_effect(_: &mut CombatState, _: CreatureUid) {}

        fn make_ai_with_listener() -> MonsterAi {
            let mut states = BTreeMap::new();
            states.insert(
                "M",
                MonsterState::Move(MoveState {
                    id: "M",
                    effect: noop_effect,
                    intents: sv![Intent::Defend { block: 0 }],
                    follow_up: Some("M"),
                    must_perform_once: false,
                }),
            );
            let mut ai = MonsterAi::new(states, "M");
            ai.after_death = Some(listener);
            ai
        }

        FIRED.store(0, Ordering::SeqCst);

        // Build a CombatState with three creatures:
        //   - witness_a:  alive, listener registered (should fire)
        //   - witness_b:  alive, NO listener (should NOT fire)
        //   - dead:       hp=0, listener registered (must be skipped
        //                 because we exclude the dead uid itself even
        //                 when its AI has a listener)
        let mut state = CombatState {
            rng: crate::dotnet_rng::Rng::new(0_i32),
            ..Default::default()
        };
        let mk = |id_u32: u32, hp: i32, ai: Option<MonsterAi>| Creature {
            id: NonZeroU32::new(id_u32).expect("non-zero"),
            current_hp: hp,
            max_hp: 50,
            block: 0,
            powers: SmallVec::new(),
            species: Some(MonsterKind::ShrinkerBeetle),
            intent: None,
            intent_history: IntentHistory::default(),
            monster_id: crate::MonsterId("AfterDeathTest"),
            ai,
        };
        state
            .creatures
            .push(mk(1, 30, Some(make_ai_with_listener()))); // witness_a
        state.creatures.push(mk(2, 30, None)); // witness_b
        state
            .creatures
            .push(mk(3, 0, Some(make_ai_with_listener()))); // dead

        let dead_uid = CreatureUid(NonZeroU32::new(3).expect("non-zero"));
        state.combat_log.newly_dead_this_turn.push(dead_uid);

        super::dispatch_after_death_listeners(&mut state);

        // Listener fires exactly once: witness_a observed dead.
        // witness_b has no listener; dead is excluded as itself.
        assert_eq!(FIRED.load(Ordering::SeqCst), 1);
        assert!(state.combat_log.newly_dead_this_turn.is_empty());

        // Empty carrier → no-op (idempotent re-call).
        super::dispatch_after_death_listeners(&mut state);
        assert_eq!(FIRED.load(Ordering::SeqCst), 1);
    }

    /// Default `after_death = None` means a perform_intent that
    /// leaves no deaths is a complete no-op of this dispatch lane —
    /// guards against accidental firing on the empty path.
    #[test]
    fn after_death_dispatch_noop_on_empty_carrier() {
        let mut state = CombatState {
            rng: crate::dotnet_rng::Rng::new(0_i32),
            ..Default::default()
        };
        assert!(state.combat_log.newly_dead_this_turn.is_empty());
        // Should not panic, allocate, or fire anything.
        super::dispatch_after_death_listeners(&mut state);
        assert!(state.combat_log.newly_dead_this_turn.is_empty());
    }
}
