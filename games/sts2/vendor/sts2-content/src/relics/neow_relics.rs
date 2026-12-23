use sts2_core::card_effects::EffectResult;
use sts2_core::cards::{Card, CardId, EnchantmentId};
use sts2_core::relics::RelicId;
use sts2_core::run_effects::{
    register_after_obtained, register_modify_card_reward_options_late, AfterObtainedRunFn,
    ModifyCardRewardOptionsLateRunFn,
};
use sts2_core::runstate::{PotionReward, RelicReward, RunState};
use sts2_core::NeowRelic;

use crate::cards::spec_index::{
    card_pod_from_id, rarity_for_card_id_in, sample_distinct_cards_of_rarity,
};
use crate::cards::CardRarity;
use crate::potions::all::create_random_potions_out_of_combat;

const BASIC_STRIKE_IDS: &[CardId] = &[
    CardId::StrikeIronclad,
    CardId::StrikeSilent,
    CardId::StrikeDefect,
    CardId::StrikeRegent,
    CardId::StrikeNecrobinder,
];

/// Per-character Basic Defend ids — see [`BASIC_STRIKE_IDS`].
const BASIC_DEFEND_IDS: &[CardId] = &[
    CardId::DefendIronclad,
    CardId::DefendSilent,
    CardId::DefendDefect,
    CardId::DefendRegent,
    CardId::DefendNecrobinder,
];

/// Register the W9 Neow-relic run-side listeners. Called from
/// [`crate::relics::dispatch::install_default_registry`]. Idempotent.
pub fn install_pool() {
    register_after_obtained(
        RelicId::NeowsTalisman,
        listener_neows_talisman as AfterObtainedRunFn,
    );
    register_after_obtained(
        RelicId::NeowsBones,
        listener_neows_bones as AfterObtainedRunFn,
    );
    register_after_obtained(
        RelicId::HeftyTablet,
        listener_hefty_tablet as AfterObtainedRunFn,
    );
    register_after_obtained(
        RelicId::PhialHolster,
        listener_phial_holster as AfterObtainedRunFn,
    );
    // Bead `sts2-rs-v0107-content-port-wb8lk.6`: SilkenTress (v0.107.1
    // Ancient/Neow curse relic). AfterObtained loses all gold; the first
    // card reward afterward is Glam-enchanted (one-time `IsUsedUp` latch).
    register_after_obtained(
        RelicId::SilkenTress,
        listener_silken_tress as AfterObtainedRunFn,
    );
    register_modify_card_reward_options_late(
        RelicId::SilkenTress,
        listener_silken_tress_card_reward as ModifyCardRewardOptionsLateRunFn,
    );
    // v0.111.0-only Neow curse options (GH #792). Offered only by the
    // v0.111.0 curse pool (`sts2_core::neow_offers::curse_pool_for`), so a
    // v0.107.1 run can never obtain them and these listeners never fire.
    register_after_obtained(
        RelicId::DowsingRod,
        listener_dowsing_rod as AfterObtainedRunFn,
    );
    register_after_obtained(
        RelicId::NeowsSacrifice,
        listener_neows_sacrifice as AfterObtainedRunFn,
    );
    // Kaleidoscope (v0.107.1 Ancient/Neow positive relic) is offered at
    // Neow (see `sts2_core::neow_offers::POSITIVE_POOL`) but its
    // `AfterObtained` — gain 2 card rewards each drawn from 3 random
    // *other*-character pools — is DEFERRED pending the
    // `CardRewardAlternative` reward surface (port doc §0). No listener is
    // registered, so picking it currently grants no card rewards; do NOT
    // fake the cross-character pool draw.
}

fn listener_neows_talisman(rs: &mut RunState) -> EffectResult {
    if rs.last_obtained_relic != Some(RelicId::NeowsTalisman) {
        return EffectResult::NotImplemented;
    }
    upgrade_last_basic(rs, BASIC_STRIKE_IDS);
    upgrade_last_basic(rs, BASIC_DEFEND_IDS);
    EffectResult::Resolved
}

fn upgrade_last_basic(rs: &mut RunState, ids: &[CardId]) {
    let version = rs.game_version;
    if let Some(card) = rs.master_deck.iter_mut().rev().find(|c| {
        ids.contains(&c.card_id)
            && rarity_for_card_id_in(c.card_id, version) == Some(CardRarity::Basic)
    }) {
        card.upgrade_for(version);
    }
}

fn listener_dowsing_rod(rs: &mut RunState) -> EffectResult {
    if rs.last_obtained_relic != Some(RelicId::DowsingRod) {
        return EffectResult::NotImplemented;
    }
    if let Some(card) = card_pod_from_id(CardId::Dowsing, false) {
        rs.add_card_to_deck_with_hooks(card, sts2_core::relic_effects::AddSource::RelicGain);
    }
    EffectResult::Resolved
}

fn listener_neows_sacrifice(rs: &mut RunState) -> EffectResult {
    if rs.last_obtained_relic != Some(RelicId::NeowsSacrifice) {
        return EffectResult::NotImplemented;
    }
    let _ = rs.procure_potion(PotionReward::with_kind(
        sts2_core::potions::PotionKind::Ambergris,
    ));
    if let Some(card) = card_pod_from_id(CardId::Guilty, false) {
        rs.add_card_to_deck_with_hooks(card, sts2_core::relic_effects::AddSource::RelicGain);
    }
    EffectResult::Resolved
}

fn listener_silken_tress(rs: &mut RunState) -> EffectResult {
    if rs.last_obtained_relic != Some(RelicId::SilkenTress) {
        return EffectResult::NotImplemented;
    }
    let all_gold = rs.gold;
    rs.gain_gold(-all_gold);
    EffectResult::Resolved
}

fn listener_silken_tress_card_reward(rs: &mut RunState, cards: &mut Vec<Card>) -> EffectResult {
    if !rs.owns_active_relic(RelicId::SilkenTress) {
        return EffectResult::NotImplemented;
    }
    if rs.card_slate_not_card_reward {
        return EffectResult::NotImplemented;
    }
    if rs.relic_counters.get(&RelicId::SilkenTress).copied() == Some(1) {
        return EffectResult::NotImplemented;
    }
    let pool = crate::names::deck_card_spec_pool();
    for card in cards.iter_mut() {
        let Some(spec) = pool.iter().find(|s| s.id == card.card_id) else {
            continue;
        };
        if crate::enchantments::can_enchant_card(spec, card, EnchantmentId::Glam) {
            let _ = crate::enchantments::apply_static_enchantment(card, EnchantmentId::Glam, 1);
        }
    }
    // `AfterModifyingCardRewardOptions` → `IsUsed = true` (`:75-83`).
    rs.relic_counters.insert(RelicId::SilkenTress, 1);
    EffectResult::Resolved
}

const NEOWS_BONES_VALID_POOL: &[NeowRelic] = &[
    NeowRelic::CursedPearl,
    NeowRelic::HeftyTablet,
    NeowRelic::LargeCapsule,
    NeowRelic::LeafyPoultice,
    NeowRelic::PrecariousShears,
    NeowRelic::SilkenTress,
    NeowRelic::SilverCrucible,
    NeowRelic::ArcaneScroll,
    NeowRelic::BoomingConch,
    NeowRelic::FishingRod,
    NeowRelic::GoldenPearl,
    NeowRelic::Kaleidoscope,
    NeowRelic::LeadPaperweight,
    NeowRelic::LostCoffer,
    NeowRelic::NeowsTorment,
    NeowRelic::NewLeaf,
    NeowRelic::PhialHolster,
    NeowRelic::PreciseScissors,
    NeowRelic::ScrollBoxes,
    NeowRelic::WingedBoots,
    NeowRelic::LavaRock,
    NeowRelic::NeowsTalisman,
    NeowRelic::NutritiousOyster,
    NeowRelic::Pomander,
    NeowRelic::SmallCapsule,
    NeowRelic::StoneHumidifier,
];

const NEOWS_BONES_CURSES: usize = 1;

pub(crate) const NEOWS_BONES_CURSE_POOL: &[CardId] = &[
    CardId::Clumsy,
    CardId::Debt,
    CardId::Decay,
    CardId::Doubt,
    CardId::Guilty,
    CardId::Injury,
    CardId::Normality,
    CardId::Regret,
    CardId::Shame,
    CardId::Writhe,
];

fn listener_neows_bones(rs: &mut RunState) -> EffectResult {
    // Self-only + recursion guard. This listener grants relics by
    // re-entering `accept_relic_reward` (which re-fires the
    // `after_obtained` walk). Gating on `relics.contains(NeowsBones)`
    // would recurse forever; `last_obtained_relic` is set to the
    // just-granted id by each inner `accept_relic_reward`, so the
    // re-entrant dispatch sees `!= NeowsBones` and bails.
    if rs.last_obtained_relic != Some(RelicId::NeowsBones) {
        return EffectResult::NotImplemented;
    }

    let mut pool: Vec<NeowRelic> = match rs.game_version {
        sts2_core::GameVersion::V0_107_1 => NEOWS_BONES_VALID_POOL.to_vec(),
        sts2_core::GameVersion::V0_111_0 => NEOWS_BONES_VALID_POOL_V0111.to_vec(),
    };
    rs.rng.rewards.shuffle(&mut pool);

    let to_grant: Vec<RelicId> = pool
        .iter()
        .take(2)
        .filter_map(|nr| nr.to_relic_id())
        .collect();
    if rs.sls2_stage_rewards {
        for rid in to_grant {
            rs.relic_rewards.push(RelicReward::new(rid));
        }
        rs.sls2_rewards_no_skip = true;
        rs.last_obtained_relic = Some(RelicId::NeowsBones);
        rs.pending_neows_bones_curses = rs.pending_neows_bones_curses.saturating_add(NEOWS_BONES_CURSES as u32);
        return EffectResult::Resolved;
    }
    let mut remaining = to_grant.into_iter();
    if let Some(first) = remaining.next() {
        rs.relic_rewards.push(RelicReward::new(first));
        let idx = rs.relic_rewards.len() - 1;
        let _ = rs.accept_relic_reward(idx);
    }
    for rid in remaining {
        if rs.has_pending_grant_choice() || !rs.pending_post_pick_relic_grants.is_empty() {
            // A prior grant surfaced an interactive pick — defer the rest,
            // preserving grant order.
            rs.pending_post_pick_relic_grants.push(rid);
        } else {
            rs.relic_rewards.push(RelicReward::new(rid));
            let idx = rs.relic_rewards.len() - 1;
            let _ = rs.accept_relic_reward(idx);
        }
    }

    // Restore the pickup marker the inner grants cleared, so any later
    // listener in this same dispatch walk still observes NeowsBones.
    rs.last_obtained_relic = Some(RelicId::NeowsBones);

    let curse_count = NEOWS_BONES_CURSES as u32;
    rs.pending_neows_bones_curses = rs.pending_neows_bones_curses.saturating_add(curse_count);

    EffectResult::Resolved
}

const NEOWS_BONES_VALID_POOL_V0111: &[NeowRelic] = &[
    NeowRelic::CursedPearl,
    NeowRelic::DowsingRod,
    NeowRelic::HeftyTablet,
    NeowRelic::LargeCapsule,
    NeowRelic::LeafyPoultice,
    NeowRelic::NeowsSacrifice,
    NeowRelic::PrecariousShears,
    NeowRelic::SilkenTress,
    NeowRelic::SilverCrucible,
    NeowRelic::ArcaneScroll,
    NeowRelic::BoomingConch,
    NeowRelic::FishingRod,
    NeowRelic::GoldenPearl,
    NeowRelic::Kaleidoscope,
    NeowRelic::LeadPaperweight,
    NeowRelic::LostCoffer,
    NeowRelic::NeowsTorment,
    NeowRelic::NewLeaf,
    NeowRelic::PhialHolster,
    NeowRelic::PreciseScissors,
    NeowRelic::ScrollBoxes,
    NeowRelic::WingedBoots,
    NeowRelic::LavaRock,
    NeowRelic::NeowsTalisman,
    NeowRelic::NutritiousOyster,
    NeowRelic::Pomander,
    NeowRelic::SmallCapsule,
    NeowRelic::StoneHumidifier,
];

#[must_use]
pub fn roll_neows_bones_curse(rs: &mut RunState) -> Option<sts2_core::cards::Card> {
    let last = NEOWS_BONES_CURSE_POOL.len().checked_sub(1)?;
    let idx = rs.rng.niche.next_int(0, last as i32) as usize;
    card_pod_from_id(NEOWS_BONES_CURSE_POOL[idx], false)
}

const HEFTY_TABLET_CARD_COUNT: usize = 3;

fn listener_hefty_tablet(rs: &mut RunState) -> EffectResult {
    // Self-only: this listener queues a choice + always adds a curse, so
    // it must fire exactly once — on HeftyTablet's own pickup. Gating on
    // `relics.contains()` would re-fire on every subsequent relic obtain.
    if rs.last_obtained_relic != Some(RelicId::HeftyTablet) {
        return EffectResult::NotImplemented;
    }

    // (1) Roll 3 distinct Rare cards from the character pool via the
    //     Rewards RNG (CreateForReward: Uniform odds, Rarity==Rare,
    //     NoUpgradeRoll).
    let options = sample_distinct_cards_of_rarity(
        rs,
        rs.character_id,
        CardRarity::Rare,
        HEFTY_TABLET_CARD_COUNT,
    );

    let post_add: Vec<sts2_core::Card> = card_pod_from_id(CardId::Injury, false)
        .into_iter()
        .collect();
    if options.is_empty() {
        rs.add_cards_to_deck_with_hooks(post_add, sts2_core::relic_effects::AddSource::RelicGain);
    } else {
        rs.pending_card_selects
            .push(sts2_core::runstate::PendingCardSelect::with_post_add(
                options, post_add,
            ));
    }

    EffectResult::Resolved
}

const PHIAL_HOLSTER_POTION_SLOTS: i32 = 1;

const PHIAL_HOLSTER_POTION_COUNT: usize = 2;

fn listener_phial_holster(rs: &mut RunState) -> EffectResult {
    // Self-only + recursion guard: this listener can be reached via a
    // NeowsBones grant (which re-enters the after_obtained walk), so gate
    // on the just-obtained relic rather than `relics.contains()`.
    if rs.last_obtained_relic != Some(RelicId::PhialHolster) {
        return EffectResult::NotImplemented;
    }

    rs.gain_potion_slots(PHIAL_HOLSTER_POTION_SLOTS);

    let potions = create_random_potions_out_of_combat(
        rs.rng.combat_potion_mut(),
        rs.character_id,
        PHIAL_HOLSTER_POTION_COUNT,
    );
    for kind in potions {
        let _ = rs.procure_potion(PotionReward::with_kind(kind));
    }

    EffectResult::Resolved
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cards::spec_index::rarity_for_card_id;
    use sts2_core::run_effects::dispatch_after_obtained;

    fn card(id: CardId) -> sts2_core::cards::Card {
        let mut c = sts2_core::cards::Card::pod_defaults();
        c.card_id = id;
        c
    }

    #[test]
    fn neows_talisman_upgrades_last_basic_strike_and_defend() {
        crate::relics::dispatch::ensure_installed();
        let mut rs = RunState::new();
        rs.master_deck = vec![
            card(CardId::StrikeIronclad),
            card(CardId::StrikeIronclad),
            card(CardId::DefendIronclad),
            card(CardId::Bash),
        ];
        rs.relics.push(RelicId::NeowsTalisman);
        rs.last_obtained_relic = Some(RelicId::NeowsTalisman);
        let _ = dispatch_after_obtained(&mut rs);

        assert!(!rs.master_deck[0].upgraded, "first Strike untouched (Last)");
        assert!(rs.master_deck[1].upgraded, "last Strike upgraded");
        assert!(rs.master_deck[2].upgraded, "last Defend upgraded");
        assert!(!rs.master_deck[3].upgraded, "Bash untouched");
    }

    #[test]
    fn neows_talisman_applies_upgrade_stat_delta_not_just_flag() {
        crate::cards::dispatch::install_default_registry();
        crate::relics::dispatch::ensure_installed();
        let mut rs = RunState::new();
        rs.master_deck = vec![
            card_pod_from_id(CardId::StrikeIronclad, false).expect("strike pod"),
            card_pod_from_id(CardId::DefendIronclad, false).expect("defend pod"),
        ];
        let base_strike_dmg = rs.master_deck[0].base_damage;
        let up_strike_dmg = card_pod_from_id(CardId::StrikeIronclad, true)
            .expect("strike+ pod")
            .base_damage;
        let base_defend_block = rs.master_deck[1].base_block;
        let up_defend_block = card_pod_from_id(CardId::DefendIronclad, true)
            .expect("defend+ pod")
            .base_block;
        // The upgrade must actually change the stats, else the assertion
        // below is vacuous.
        assert!(up_strike_dmg > base_strike_dmg, "Strike+ deals more");
        assert!(up_defend_block > base_defend_block, "Defend+ blocks more");

        rs.relics.push(RelicId::NeowsTalisman);
        rs.last_obtained_relic = Some(RelicId::NeowsTalisman);
        let _ = dispatch_after_obtained(&mut rs);

        assert_eq!(
            rs.master_deck[0].base_damage, up_strike_dmg,
            "upgraded Strike carries the upgraded base_damage into combat"
        );
        assert_eq!(
            rs.master_deck[1].base_block, up_defend_block,
            "upgraded Defend carries the upgraded base_block into combat"
        );
    }

    /// No-op (no panic) when the deck has no Basic Strike/Defend.
    #[test]
    fn neows_talisman_noop_without_basics() {
        crate::relics::dispatch::ensure_installed();
        let mut rs = RunState::new();
        rs.master_deck = vec![card(CardId::Bash)];
        rs.relics.push(RelicId::NeowsTalisman);
        rs.last_obtained_relic = Some(RelicId::NeowsTalisman);
        let _ = dispatch_after_obtained(&mut rs);
        assert!(!rs.master_deck[0].upgraded);
    }

    /// `NeowsBones::after_obtained` grants the first 2 shuffled valid
    /// relics and adds exactly 1 generatable curse — without recursing
    /// (the grant path re-enters `accept_relic_reward`). The expected
    /// grant is derived by replaying the same `Rewards` shuffle on a
    /// cloned stream, so the test pins both the count and the identity
    /// without hardcoding a seed-specific outcome.
    #[test]
    fn neows_bones_grants_two_relics_and_one_curse() {
        crate::relics::dispatch::ensure_installed();
        let mut rs = RunState::new();

        // Predict the shuffle by replaying it on a clone of the stream.
        let mut probe = rs.rng.rewards.clone();
        let mut pool = NEOWS_BONES_VALID_POOL.to_vec();
        probe.shuffle(&mut pool);
        let expected_granted: Vec<RelicId> = pool
            .iter()
            .take(2)
            .filter_map(|nr| nr.to_relic_id())
            .collect();

        rs.relic_rewards.push(RelicReward::new(RelicId::NeowsBones));
        let _ = rs.accept_relic_reward(0);

        assert!(
            rs.relics.contains(&RelicId::NeowsBones),
            "NeowsBones itself recorded"
        );
        // Each predicted top-2 relic is granted — synchronously (in `relics`)
        // OR, when an earlier grant surfaces an interactive pick, deferred to
        // `pending_post_pick_relic_grants` (the run loop grants it once the pick
        // resolves; see `neows_bones_defers_second_grant_when_pending_list_nonempty`).
        // Under the v0.107.1 PlayerRngSet seed (player term 0, not the stale
        // NetId=1 — bead `sts2-rs-ms8mm` family) the seed-0 top-2 is
        // [LostCoffer, LeafyPoultice], and LostCoffer's AfterObtained surfaces a
        // pick, so LeafyPoultice defers.
        for rid in &expected_granted {
            assert!(
                rs.relics.contains(rid) || rs.pending_post_pick_relic_grants.contains(rid),
                "expected granted-or-deferred relic {rid:?}"
            );
        }
        // No pool relic grants further relics on obtain, so the count is exact:
        // NeowsBones + the (Some-mapping) top-2, split across granted + deferred.
        assert_eq!(
            rs.relics.len() + rs.pending_post_pick_relic_grants.len(),
            1 + expected_granted.len()
        );

        assert!(
            rs.pending_post_pick_cards.is_empty(),
            "curse roll is deferred as a count, not an eager card"
        );
        assert_eq!(
            rs.pending_neows_bones_curses, 1,
            "exactly one curse deferred for post-grant settle (rolled at drain)"
        );
    }

    /// Same starting state ⇒ identical grants + curse (RNG determinism).
    #[test]
    fn neows_bones_deterministic_for_same_state() {
        crate::relics::dispatch::ensure_installed();
        let run = || {
            let mut rs = RunState::new();
            rs.relic_rewards.push(RelicReward::new(RelicId::NeowsBones));
            let _ = rs.accept_relic_reward(0);
            let deck: Vec<CardId> = rs.master_deck.iter().map(|c| c.card_id).collect();
            let deferred: Vec<CardId> = rs
                .pending_post_pick_cards
                .iter()
                .map(|c| c.card_id)
                .collect();
            (rs.relics.clone(), deck, deferred)
        };
        assert_eq!(run(), run());
    }

    /// `HeftyTablet::after_obtained` queues a skippable 3-distinct-Rare
    /// card-select and always adds exactly one Injury — without recursing.
    #[test]
    fn hefty_tablet_queues_three_rare_select_and_adds_injury() {
        crate::relics::dispatch::ensure_installed();
        let mut rs = RunState::new(); // default character: Ironclad
        rs.relic_rewards
            .push(RelicReward::new(RelicId::HeftyTablet));
        let _ = rs.accept_relic_reward(0);

        assert_eq!(rs.master_deck.len(), 0, "no immediate deck add");
        assert_eq!(rs.pending_card_selects[0].post_add.len(), 1);
        assert_eq!(
            rs.pending_card_selects[0].post_add[0].card_id,
            CardId::Injury
        );

        // One pending card-select with 3 distinct Rare options.
        assert_eq!(rs.pending_card_selects.len(), 1);
        let opts = rs.pending_card_selects[0].options.clone();
        assert_eq!(opts.len(), 3, "three rare options, got {opts:?}");
        let mut distinct = opts.clone();
        distinct.sort();
        distinct.dedup();
        assert_eq!(distinct.len(), 3, "options distinct, got {opts:?}");
        for id in &opts {
            assert_eq!(
                rarity_for_card_id(*id),
                Some(CardRarity::Rare),
                "option {id:?} must be Rare"
            );
        }
    }

    /// Same starting state ⇒ identical rolled options + curse.
    #[test]
    fn hefty_tablet_deterministic_for_same_state() {
        crate::relics::dispatch::ensure_installed();
        let run = || {
            let mut rs = RunState::new();
            rs.relic_rewards
                .push(RelicReward::new(RelicId::HeftyTablet));
            let _ = rs.accept_relic_reward(0);
            (
                rs.pending_card_selects[0].options.clone(),
                rs.master_deck.iter().map(|c| c.card_id).collect::<Vec<_>>(),
            )
        };
        assert_eq!(run(), run());
    }

    /// `PhialHolster::after_obtained` grants +1 max potion slot and procures
    /// exactly 2 random potions into `pending_rewards` — without recursing.
    #[test]
    fn phial_holster_gains_slot_and_procures_two_potions() {
        use sts2_core::runstate::Reward;
        crate::relics::dispatch::ensure_installed();
        let mut rs = RunState::new(); // default character: Ironclad
        let slots_before = rs.max_potion_slots;

        rs.relic_rewards
            .push(RelicReward::new(RelicId::PhialHolster));
        let _ = rs.accept_relic_reward(0);

        assert!(rs.relics.contains(&RelicId::PhialHolster));
        assert_eq!(
            rs.max_potion_slots,
            slots_before + PHIAL_HOLSTER_POTION_SLOTS,
            "one extra potion slot"
        );

        let potions: Vec<_> = rs
            .pending_rewards
            .iter()
            .filter_map(|r| match r {
                Reward::Potion(p) => p.potion_kind,
                _ => None,
            })
            .collect();
        assert_eq!(potions.len(), 2, "two potions procured, got {potions:?}");
    }

    /// `roll_neows_bones_curse` rolls a real curse POD from the
    /// generatable curse pool (never `None`). Kills the `-> None` body
    /// replacement.
    #[test]
    fn roll_neows_bones_curse_returns_a_pool_curse() {
        crate::cards::dispatch::install_default_registry();
        let mut rs = RunState::new();
        let card = roll_neows_bones_curse(&mut rs).expect("a curse is always rolled");
        assert!(
            NEOWS_BONES_CURSE_POOL.contains(&card.card_id),
            "rolled curse {:?} must come from the curse pool",
            card.card_id
        );
    }

    /// `NeowsBones` defers the 2nd grant when a grant is already pending
    /// (`has_pending_grant_choice() || !pending_post_pick_relic_grants
    /// .is_empty()`). Pre-seeding `pending_post_pick_relic_grants` makes
    /// the right operand true while the left stays false: under `||` the
    /// 2nd relic must be DEFERRED (pushed to the pending list, not
    /// granted). An `&&` mutation would grant it immediately.
    #[test]
    fn neows_bones_defers_second_grant_when_pending_list_nonempty() {
        crate::relics::dispatch::ensure_installed();
        let mut rs = RunState::new();

        // Predict the top-2 grants by replaying the shuffle.
        let mut probe = rs.rng.rewards.clone();
        let mut pool = NEOWS_BONES_VALID_POOL.to_vec();
        probe.shuffle(&mut pool);
        let expected_granted: Vec<RelicId> = pool
            .iter()
            .take(2)
            .filter_map(|nr| nr.to_relic_id())
            .collect();
        assert_eq!(expected_granted.len(), 2, "two relics map to RelicIds");
        let second = expected_granted[1];

        // Seed the pending-grant list with an unrelated marker so the
        // `!is_empty()` operand is true (left operand stays false: no
        // pending choice). Choose a relic that is not the second grant.
        let marker = if second == RelicId::Anchor {
            RelicId::Lantern
        } else {
            RelicId::Anchor
        };
        rs.pending_post_pick_relic_grants.push(marker);
        assert!(
            !rs.has_pending_grant_choice(),
            "no interactive choice pending (left operand of the || is false)"
        );

        rs.relic_rewards.push(RelicReward::new(RelicId::NeowsBones));
        let _ = rs.accept_relic_reward(0);

        // The 2nd grant must be deferred onto the pending list, NOT in
        // the owned relics. (The 1st grant is always immediate.)
        assert!(
            !rs.relics.contains(&second),
            "2nd grant {second:?} must be deferred (||), not granted (&&)"
        );
        assert!(
            rs.pending_post_pick_relic_grants.contains(&second),
            "2nd grant {second:?} queued onto pending_post_pick_relic_grants"
        );
    }

    /// Same starting state ⇒ identical rolled potions (RNG determinism).
    #[test]
    fn phial_holster_deterministic_for_same_state() {
        use sts2_core::runstate::Reward;
        crate::relics::dispatch::ensure_installed();
        let run = || {
            let mut rs = RunState::new();
            rs.relic_rewards
                .push(RelicReward::new(RelicId::PhialHolster));
            let _ = rs.accept_relic_reward(0);
            rs.pending_rewards
                .iter()
                .filter_map(|r| match r {
                    Reward::Potion(p) => p.potion_kind,
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(run(), run());
    }

    #[test]
    fn silken_tress_after_obtained_zeroes_all_gold() {
        let mut rs = RunState::new();
        rs.gold = 137;
        rs.relics.push(RelicId::SilkenTress);
        rs.last_obtained_relic = Some(RelicId::SilkenTress);
        assert_eq!(listener_silken_tress(&mut rs), EffectResult::Resolved);
        assert_eq!(rs.gold, 0, "SilkenTress loses all gold");
    }

    /// `SilkenTress` only fires for a different relic's pickup if it is the
    /// last-obtained relic — the `after_obtained` self-gate.
    #[test]
    fn silken_tress_after_obtained_self_gated() {
        let mut rs = RunState::new();
        rs.gold = 50;
        rs.relics.push(RelicId::SilkenTress);
        rs.last_obtained_relic = Some(RelicId::Anchor);
        assert_eq!(listener_silken_tress(&mut rs), EffectResult::NotImplemented);
        assert_eq!(
            rs.gold, 50,
            "gold untouched when SilkenTress was not just picked"
        );
    }

    #[test]
    fn silken_tress_glams_first_card_reward_then_latches() {
        let mut rs = RunState::new();
        rs.relics.push(RelicId::SilkenTress);

        let mut first = vec![
            card_pod_from_id(CardId::StrikeIronclad, false).expect("Strike POD"),
            card_pod_from_id(CardId::Bash, false).expect("Bash POD"),
        ];
        assert_eq!(
            listener_silken_tress_card_reward(&mut rs, &mut first),
            EffectResult::Resolved
        );
        assert!(
            first.iter().all(|c| c.has_enchantment(EnchantmentId::Glam)),
            "first reward's cards are Glam-enchanted"
        );
        assert_eq!(
            rs.relic_counters.get(&RelicId::SilkenTress).copied(),
            Some(1),
            "IsUsed latch set after the first card reward"
        );

        // Second card reward: latched -> untouched.
        let mut second = vec![card_pod_from_id(CardId::StrikeIronclad, false).expect("Strike POD")];
        assert_eq!(
            listener_silken_tress_card_reward(&mut rs, &mut second),
            EffectResult::NotImplemented
        );
        assert!(
            !second[0].has_enchantment(EnchantmentId::Glam),
            "later rewards are not enchanted (one-time IsUsedUp)"
        );
    }

    /// Without owning SilkenTress, the card-reward listener is a no-op.
    #[test]
    fn silken_tress_card_reward_noop_when_not_owned() {
        let mut rs = RunState::new();
        let mut cards = vec![card_pod_from_id(CardId::StrikeIronclad, false).expect("Strike POD")];
        assert_eq!(
            listener_silken_tress_card_reward(&mut rs, &mut cards),
            EffectResult::NotImplemented
        );
        assert!(!cards[0].has_enchantment(EnchantmentId::Glam));
    }

    // ── v0.111.0 (GH #792) ───────────────────────────────────────────

    fn rs_v0111() -> RunState {
        let mut rs = RunState::new();
        rs.game_version = sts2_core::GameVersion::V0_111_0;
        rs
    }

    #[test]
    fn dowsing_rod_adds_dowsing_card_v0111() {
        crate::relics::dispatch::ensure_installed();
        let mut rs = rs_v0111();
        let before = rs.master_deck.len();
        rs.relics.push(RelicId::DowsingRod);
        rs.last_obtained_relic = Some(RelicId::DowsingRod);
        let _ = dispatch_after_obtained(&mut rs);
        assert_eq!(rs.master_deck.len(), before + 1);
        let c = rs.master_deck.last().unwrap();
        assert_eq!(c.card_id, CardId::Dowsing);
        assert_eq!(c.cost, -1);
        assert!(!c.is_upgradable(), "MaxUpgradeLevel => 0");
        assert_eq!(rarity_for_card_id(CardId::Dowsing), Some(CardRarity::Quest));
        assert!(rs.pending_rewards.is_empty());
    }

    #[test]
    fn neows_sacrifice_procures_ambergris_and_adds_guilty_v0111() {
        crate::relics::dispatch::ensure_installed();
        let mut rs = rs_v0111();
        rs.relics.push(RelicId::NeowsSacrifice);
        rs.last_obtained_relic = Some(RelicId::NeowsSacrifice);
        let _ = dispatch_after_obtained(&mut rs);
        assert_eq!(
            rs.master_deck.last().map(|c| c.card_id),
            Some(CardId::Guilty)
        );
        assert!(matches!(
            rs.pending_rewards.as_slice(),
            [sts2_core::runstate::Reward::Potion(p)]
                if p.potion_kind == Some(sts2_core::potions::PotionKind::Ambergris)
        ));
    }

    #[test]
    fn neows_bones_pool_includes_the_new_curse_options_v0111() {
        assert_eq!(
            NEOWS_BONES_VALID_POOL_V0111.len(),
            NEOWS_BONES_VALID_POOL.len() + 2
        );
        let without_new: Vec<NeowRelic> = NEOWS_BONES_VALID_POOL_V0111
            .iter()
            .copied()
            .filter(|r| !matches!(r, NeowRelic::DowsingRod | NeowRelic::NeowsSacrifice))
            .collect();
        assert_eq!(without_new, NEOWS_BONES_VALID_POOL);
        assert_eq!(NEOWS_BONES_VALID_POOL_V0111[1], NeowRelic::DowsingRod);
        assert_eq!(NEOWS_BONES_VALID_POOL_V0111[5], NeowRelic::NeowsSacrifice);
    }
}
