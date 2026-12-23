//! GH #792: run-level v0.111.0 behaviour that lives in `sts2-core` — rest
//! site Cook, forced potion rewards, the `BeforeCombatRewardOffered` hook.
//! Each `*_v0111` test pins the v0.111.0 rule next to the unchanged v0.107.1
//! one. Runs under nextest (one process per test), so the hook-registry
//! writes below cannot leak into another test.

use std::sync::atomic::{AtomicUsize, Ordering};

use sts2_core::card_effects::EffectResult;
use sts2_core::cards::{Card, CardId};
use sts2_core::run_effects::{
    dispatch_before_combat_reward_offered, register_before_combat_reward_offered,
    register_should_force_potion_reward, CombatRewardsSet,
};
use sts2_core::runstate::{
    CardReward, RestSiteActionOutcome, RestSiteOption, Reward, RoomType, RunState,
};
use sts2_core::{GameVersion, RelicId};

fn run(version: GameVersion) -> RunState {
    let mut rs = RunState::new();
    rs.game_version = version;
    rs.max_hp = 80;
    rs.current_hp = 60;
    rs.master_deck = (0..6)
        .map(|_| {
            let mut c = Card::pod_defaults();
            c.card_id = CardId::StrikeIronclad;
            c
        })
        .collect();
    rs
}

#[test]
fn cook_removes_two_cards_and_gains_five_max_hp_v0111() {
    let mut rs = run(GameVersion::V0_111_0);
    let out = rs.do_rest_site_action(RestSiteOption::Cook { enabled: true });
    assert_eq!(out, RestSiteActionOutcome::Cooked);
    assert_eq!(rs.master_deck.len(), 4);
    assert_eq!((rs.max_hp, rs.current_hp), (85, 65));
}

#[test]
fn cook_interactive_defers_the_gain_to_the_removal_v0111() {
    let mut rs = run(GameVersion::V0_111_0);
    rs.interactive_card_removal = true;
    let out = rs.do_rest_site_action(RestSiteOption::Cook { enabled: true });
    assert_eq!(out, RestSiteActionOutcome::Cooked);
    assert_eq!(rs.pending_deck_removals, 2);
    assert_eq!(rs.pending_post_removal_max_hp_gain, 5);
    assert_eq!((rs.max_hp, rs.master_deck.len()), (80, 6), "nothing yet");
}

/// v0.107.1 Cook stays the pre-port no-op (bit-identical baseline).
#[test]
fn cook_is_unchanged_in_v0107() {
    let mut rs = run(GameVersion::V0_107_1);
    let before = rs.clone();
    let out = rs.do_rest_site_action(RestSiteOption::Cook { enabled: true });
    assert_eq!(out, RestSiteActionOutcome::Unsupported);
    assert_eq!(rs, before);
}

fn force_always(_rs: &mut RunState, _rt: RoomType, force: &mut bool) -> EffectResult {
    *force = true;
    EffectResult::Resolved
}

#[test]
fn forced_potion_reward_skips_the_roll_v0111() {
    register_should_force_potion_reward(RelicId::WhiteBeastStatue, force_always);

    let mut new = run(GameVersion::V0_111_0);
    let (odds, rng) = (new.potion_reward_odds, new.rng.rewards.clone());
    assert!(new.roll_potion_reward(RoomType::Monster));
    assert_eq!(new.potion_reward_odds, odds, "no pity swing");
    assert_eq!(new.rng.rewards, rng, "no NextFloat");

    let mut old = run(GameVersion::V0_107_1);
    let (odds, rng) = (old.potion_reward_odds, old.rng.rewards.clone());
    assert!(old.roll_potion_reward(RoomType::Monster));
    assert_ne!(old.potion_reward_odds, odds, "v0.107.1 swings pity");
    assert_ne!(old.rng.rewards, rng, "v0.107.1 draws");
}

static OFFERED: AtomicUsize = AtomicUsize::new(0);

fn count_offer(_rs: &mut RunState, set: &CombatRewardsSet) -> EffectResult {
    assert!(set.has_card_reward());
    OFFERED.fetch_add(1, Ordering::SeqCst);
    EffectResult::Resolved
}

#[test]
fn before_combat_reward_offered_fires_only_v0111() {
    register_before_combat_reward_offered(RelicId::LastingCandy, count_offer);
    let set = CombatRewardsSet {
        room_type: RoomType::Monster,
        rewards: vec![Reward::Card(CardReward::from_options(vec![CardId::Bash]))],
    };
    let mut old = run(GameVersion::V0_107_1);
    dispatch_before_combat_reward_offered(&mut old, &set);
    assert_eq!(OFFERED.load(Ordering::SeqCst), 0);
    let mut new = run(GameVersion::V0_111_0);
    dispatch_before_combat_reward_offered(&mut new, &set);
    assert_eq!(OFFERED.load(Ordering::SeqCst), 1);
}
