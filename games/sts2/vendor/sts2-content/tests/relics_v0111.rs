//! GH #795 (S8c): v0.111.0 relic behaviour changes that need a played combat
//! to observe (card plays, turn-start ordering, block breaks).
//!
//! Each test pairs the v0.111.0 behaviour (`*_v0111`) with the v0.107.1 one
//! it replaces, on the same fixture, so the v0.107.1 arm stays pinned.

use smallvec::SmallVec;
use std::num::NonZeroU32;

use sts2_content::cards::dispatch as content_dispatch;
use sts2_core::cards::{Card, CardId, CardType, TargetType};
use sts2_core::{
    CombatPhase, CombatState, Creature, CreatureUid, GameVersion, IntentHistory, MonsterId,
    MonsterKind, Relic, RelicKind,
};

/// One Nibbit at 40 HP, player on 3 energy in the play phase, holding the
/// given relics.
fn fresh(version: GameVersion, relics: &[RelicKind]) -> CombatState {
    content_dispatch::ensure_installed();
    sts2_content::relics::dispatch::ensure_installed();
    let mut state = CombatState {
        game_version: version,
        ..CombatState::default()
    };
    let id = NonZeroU32::new(1).expect("nz");
    state.creatures.push(Creature {
        id,
        current_hp: 40,
        max_hp: 40,
        block: 0,
        powers: SmallVec::new(),
        species: Some(MonsterKind::Nibbit),
        intent: None,
        intent_history: IntentHistory::default(),
        monster_id: MonsterId("Nibbit"),
        ai: None,
    });
    state.enemy_uids.push(CreatureUid(id));
    state.player.current_hp = 80;
    state.player.max_hp = 80;
    state.player.energy = 3;
    state.player.max_energy = 3;
    let _ = state.init_player_creature();
    state.phase = CombatPhase::PlayerPlayPhase;
    state.round = 1;
    for (i, &kind) in relics.iter().enumerate() {
        state.relics.push(Relic {
            id: NonZeroU32::new(u32::try_from(i + 1).expect("u32")).expect("nz"),
            kind,
            counter: kind.initial_counter(),
            is_wax: false,
            is_melted: false,
        });
    }
    state
}

fn push_hand_card(state: &mut CombatState, card_id: CardId, card_type: CardType) {
    let raw = u32::try_from(state.cards.len() + 1).expect("u32");
    let uid = sts2_core::CardUid::new(raw).expect("nz");
    let (target_type, base_damage, base_block) = match card_type {
        CardType::Attack => (TargetType::Enemy, 6, 0),
        _ => (TargetType::Self_, 0, 5),
    };
    state.cards.push(Card {
        uid,
        card_id,
        cost: 1,
        card_type,
        target_type,
        upgraded: false,
        base_damage,
        base_block,
        ..Card::pod_defaults()
    });
    state.player.hand.push(uid);
}

/// Play Strike then Defend; return the card HistoryCourse would replay.
fn last_replayable(version: GameVersion) -> Option<CardId> {
    let mut state = fresh(version, &[RelicKind::HistoryCourse]);
    push_hand_card(&mut state, CardId::StrikeIronclad, CardType::Attack);
    push_hand_card(&mut state, CardId::DefendIronclad, CardType::Skill);
    let _ = sts2_core::combat_loop::play_card(&mut state, 0, Some(0));
    let _ = sts2_core::combat_loop::play_card(&mut state, 0, None);
    state
        .combat_log
        .last_attack_skill_played
        .map(|(id, _, _)| id)
}

/// v0.107.1: HistoryCourse replays the last Attack OR Skill — the Defend.
#[test]
fn history_course_tracks_last_attack_or_skill_v0107() {
    assert_eq!(
        last_replayable(GameVersion::V0_107_1),
        Some(CardId::DefendIronclad)
    );
}

#[test]
fn history_course_tracks_last_attack_or_skill_v0111() {
    assert_eq!(
        last_replayable(GameVersion::V0_111_0),
        Some(CardId::StrikeIronclad)
    );
}

/// HistoryCourse replays last round's Shiv while the player holds
/// FanOfKnives. Returns the `combat_targets` draws the replay spent.
fn history_course_fan_of_knives_shiv_targets(version: GameVersion) -> u32 {
    let mut state = fresh(version, &[RelicKind::HistoryCourse]);
    let player = state.player.creature_uid.expect("player");
    sts2_core::card_effects::apply_power_to_creature(
        &mut state,
        player,
        sts2_core::PowerKind::FanOfKnives,
        1,
    );
    state.round = 2;
    state.combat_log.prev_round_last_attack_skill_played = Some((CardId::Shiv, false, None));
    let before = state.run_rng.combat_targets.counter();
    let _ = sts2_core::relic_effects::dispatch_before_play_phase_start(&mut state);
    state.run_rng.combat_targets.counter() - before
}

#[test]
fn history_course_fan_of_knives_shiv_rolls_no_target_both_versions() {
    for version in [GameVersion::V0_107_1, GameVersion::V0_111_0] {
        assert_eq!(
            history_course_fan_of_knives_shiv_targets(version),
            0,
            "{version:?}"
        );
    }
}

/// Hand draws over `turns` turn starts, folded the way `combat_loop` does:
/// `modify_hand_draw` first, then the relic `before_hand_draw` walk.
fn draws_over_turns(version: GameVersion, relic: RelicKind, turns: usize) -> Vec<i32> {
    let mut state = fresh(version, &[relic]);
    (0..turns)
        .map(|_| {
            let draw = sts2_core::relic_effects::dispatch_modify_hand_draw(&state, 5);
            let _ = sts2_core::relic_effects::dispatch_before_hand_draw(&mut state);
            draw
        })
        .collect()
}

#[test]
fn pendulum_adds_to_every_third_hand_draw_v0111() {
    assert_eq!(
        draws_over_turns(GameVersion::V0_111_0, RelicKind::Pendulum, 6),
        vec![5, 5, 6, 5, 5, 6]
    );
    assert_eq!(
        draws_over_turns(GameVersion::V0_107_1, RelicKind::Pendulum, 6),
        vec![5; 6]
    );
}

#[test]
fn pollinous_core_adds_to_every_fourth_hand_draw_v0111() {
    assert_eq!(
        draws_over_turns(GameVersion::V0_111_0, RelicKind::PollinousCore, 8),
        vec![5, 5, 5, 7, 5, 5, 5, 7]
    );
    assert_eq!(
        draws_over_turns(GameVersion::V0_107_1, RelicKind::PollinousCore, 8),
        vec![5; 8]
    );
}

fn push_spec_card(state: &mut CombatState, card_id: CardId) {
    let raw = u32::try_from(state.cards.len() + 1).expect("u32");
    let uid = sts2_core::CardUid::new(raw).expect("nz");
    let mut card = sts2_content::cards::spec_index::card_pod_from_id(card_id, false).expect("spec");
    card.uid = uid;
    state.cards.push(card);
    state.player.hand.push(uid);
}

fn enemy_vulnerable(state: &CombatState) -> i32 {
    state.creatures[0]
        .powers
        .iter()
        .filter_map(|p| state.powers.get_by_id(p.0))
        .find(|p| p.kind == sts2_core::PowerKind::Vulnerable)
        .map_or(0, |p| p.amount)
}

/// Strike (6) through 3 enemy Block with HandDrill held.
fn hand_drill_after_strike(version: GameVersion) -> i32 {
    let mut state = fresh(version, &[RelicKind::HandDrill]);
    state.creatures[0].block = 3;
    push_spec_card(&mut state, CardId::StrikeIronclad);
    let _ = sts2_core::combat_loop::play_card(&mut state, 0, Some(0));
    enemy_vulnerable(&state)
}

#[test]
fn hand_drill_vulnerable_on_attack_block_break_v0111() {
    assert_eq!(hand_drill_after_strike(GameVersion::V0_107_1), 2);
    assert_eq!(hand_drill_after_strike(GameVersion::V0_111_0), 2);
}

/// Card counts of successive combat card rewards with LastingCandy held,
/// dispatching `BeforeCombatRewardOffered` after each set like `RunManager`.
fn lasting_candy_reward_sizes(version: GameVersion, from_combat: bool) -> Vec<(usize, bool)> {
    use sts2_core::run_effects::{dispatch_before_combat_reward_offered, CombatRewardsSet};
    use sts2_core::runstate::{CardReward, CardRewardGenerationOptions, Reward, RoomType};
    sts2_content::relics::dispatch::ensure_installed();
    content_dispatch::ensure_installed();
    let mut rs = sts2_core::runstate::RunState::new();
    rs.game_version = version;
    rs.relics.push(sts2_core::RelicId::LastingCandy);
    let set = CombatRewardsSet {
        room_type: RoomType::Monster,
        rewards: vec![Reward::Card(CardReward::empty())],
    };
    (0..4)
        .map(|_| {
            let opts = CardRewardGenerationOptions {
                is_from_combat: from_combat,
                ..CardRewardGenerationOptions::default()
            };
            let cards = sts2_content::cards::spec_index::roll_card_reward_cards(
                &mut rs,
                opts,
                sts2_core::CharacterId::Ironclad,
            );
            dispatch_before_combat_reward_offered(&mut rs, &set);
            let last_is_power = cards.last().is_some_and(|c| c.card_type == CardType::Power);
            (cards.len(), last_is_power)
        })
        .collect()
}

#[test]
fn lasting_candy_extra_power_on_every_second_combat_reward_v0111() {
    let sizes: Vec<usize> = lasting_candy_reward_sizes(GameVersion::V0_111_0, true)
        .into_iter()
        .map(|(n, _)| n)
        .collect();
    assert_eq!(sizes, vec![3, 4, 3, 4]);
    assert!(lasting_candy_reward_sizes(GameVersion::V0_111_0, true)[1].1);
    assert!(lasting_candy_reward_sizes(GameVersion::V0_111_0, false)
        .iter()
        .all(|&(n, _)| n == 3));
    // v0.107.1 counts combat ends on the combat side; the run-side hook
    // never fires, so the bare reward roll never adds a card here.
    assert!(lasting_candy_reward_sizes(GameVersion::V0_107_1, true)
        .iter()
        .all(|&(n, _)| n == 3));
}

/// The 4th card LastingCandy adds to the 2nd combat card reward of a v0.111.0
/// Ironclad run seeded `seed` holding `extra` too, or `None` if none was added.
fn lasting_candy_fourth_card(seed: i32, extra: &[sts2_core::RelicId]) -> Option<sts2_core::Card> {
    use sts2_core::run_effects::{dispatch_before_combat_reward_offered, CombatRewardsSet};
    use sts2_core::runstate::{CardReward, CardRewardGenerationOptions, Reward, RoomType};
    sts2_content::relics::dispatch::ensure_installed();
    content_dispatch::ensure_installed();
    let mut rs = sts2_core::runstate::RunState::new();
    rs.game_version = GameVersion::V0_111_0;
    rs.character_id = sts2_core::CharacterId::Ironclad;
    rs.rng = sts2_core::RunRngSet::new(seed);
    rs.relics.push(sts2_core::RelicId::LastingCandy);
    rs.relics.extend_from_slice(extra);
    let set = CombatRewardsSet {
        room_type: RoomType::Monster,
        rewards: vec![Reward::Card(CardReward::empty())],
    };
    let mut fourth = None;
    for _ in 0..2 {
        let opts = CardRewardGenerationOptions {
            is_from_combat: true,
            ..CardRewardGenerationOptions::default()
        };
        let cards = sts2_content::cards::spec_index::roll_card_reward_cards(
            &mut rs,
            opts,
            sts2_core::CharacterId::Ironclad,
        );
        dispatch_before_combat_reward_offered(&mut rs, &set);
        fourth = cards.get(3).copied();
    }
    fourth
}

#[test]
fn lasting_candy_reads_dingy_rug_widened_pool_v0111() {
    let mut colorless = 0;
    for seed in 0..64 {
        let card = lasting_candy_fourth_card(seed, &[sts2_core::RelicId::DingyRug])
            .expect("the 2nd combat reward gets a 4th card");
        assert_eq!(card.card_type, CardType::Power, "seed {seed}: {card:?}");
        if sts2_content::cards::spec_index::character_for_card_id(card.card_id).is_none() {
            colorless += 1;
        }
    }
    assert!(colorless > 0, "DingyRug's colorless Powers are candidates");
    // Without DingyRug the candidates are Ironclad Powers only.
    for seed in 0..64 {
        let card = lasting_candy_fourth_card(seed, &[]).expect("4th card");
        assert_eq!(
            sts2_content::cards::spec_index::character_for_card_id(card.card_id),
            Some(sts2_core::CharacterId::Ironclad)
        );
    }
}

/// Expose strips the target's Block with the player as remover. v0.111.0
/// HandDrill fires on that non-damage break too (2) before Expose's own
/// Vulnerable (2); v0.107.1 HandDrill only saw damage.
#[test]
fn hand_drill_fires_on_expose_strip_v0111() {
    for (version, expect) in [(GameVersion::V0_107_1, 2), (GameVersion::V0_111_0, 4)] {
        let mut state = fresh(version, &[RelicKind::HandDrill]);
        state.creatures[0].block = 5;
        push_spec_card(&mut state, CardId::Expose);
        let _ = sts2_core::combat_loop::play_card(&mut state, 0, Some(0));
        assert_eq!(enemy_vulnerable(&state), expect, "{version}");
    }
}
