use sts2_core::{
    CardReward, EventId, EventOptionInfo, EventOutcome, EventVarSpec, PotionReward, RelicId,
    RelicReward, Reward, RunState,
};

use super::{allowed_act_1_or_2, default_option_info_from_spec, EventOptionSpec, EventSpec};

// ── BrainLeech ───────────────────────────────────────────────────────

/// `BrainLeech.rip` HP cost. Port pin: `act1.py:42`.
pub const BRAIN_LEECH_RIP_DAMAGE: i32 = 5;

fn brain_leech_share_knowledge(state: &mut RunState) -> EventOutcome {
    let option_ids = crate::cards::spec_index::roll_character_reward_options_no_upgrade(state, 5);
    let option_cards: Vec<sts2_core::Card> = option_ids
        .into_iter()
        .filter_map(|id| crate::cards::spec_index::card_pod_from_id(id, false))
        .collect();
    let option_cards = state.offer_card_slate(option_cards, false);
    state
        .pending_card_selects
        .push(sts2_core::runstate::PendingCardSelect::from_cards(
            &option_cards,
        ));
    EventOutcome::finished("Pick 1 of 5 character cards to gain.")
}

fn brain_leech_rip(state: &mut RunState) -> EventOutcome {
    let lost = state.lose_hp(BRAIN_LEECH_RIP_DAMAGE);
    let options = crate::cards::spec_index::roll_colorless_reward_options_no_upgrade(state, 3);
    let cards: Vec<sts2_core::Card> = options
        .into_iter()
        .filter_map(|id| crate::cards::spec_index::card_pod_from_id(id, false))
        .collect();
    let cards = state.offer_card_slate(cards, true);
    let reward = CardReward::from_cards(&cards);
    state.pending_rewards.push(Reward::Card(reward));
    EventOutcome::finished(format!("Took {lost} damage, gained a colorless card."))
}

const BRAIN_LEECH_OPTIONS: &[EventOptionSpec] = &[
    EventOptionSpec {
        option_id: "share_knowledge",
        loc_key: "BRAIN_LEECH.pages.INITIAL.options.SHARE_KNOWLEDGE",
        default_label: "Share Knowledge",
        default_description: "Pick 1 of 5 character cards to gain.",
        default_vars: &[
            ("CardChoiceCount", EventVarSpec::Int(1)),
            ("FromCardChoiceCount", EventVarSpec::Int(5)),
        ],
        vars_fn: None,
        title_vars_fn: None,
        handler: brain_leech_share_knowledge,
    },
    EventOptionSpec {
        option_id: "rip",
        loc_key: "BRAIN_LEECH.pages.INITIAL.options.RIP",
        default_label: "Rip",
        default_description: "Take 5 damage, gain a colorless card.",
        default_vars: &[(
            "RipHpLoss",
            EventVarSpec::Int(BRAIN_LEECH_RIP_DAMAGE as i64),
        )],
        vars_fn: None,
        title_vars_fn: None,
        handler: brain_leech_rip,
    },
];

/// `BrainLeech` static spec. Port pin:
/// `sts2-rl-agent@01c094d:sts2_env/events/act1.py:23`.
pub const BRAIN_LEECH: EventSpec = EventSpec {
    id: EventId::BrainLeech,
    python_name: "BrainLeech",
    is_allowed: allowed_act_1_or_2,
    generate_options: default_option_info_from_spec,
    options: BRAIN_LEECH_OPTIONS,
};

// ── RoomFullOfCheese ─────────────────────────────────────────────────

/// `RoomFullOfCheese.search` HP cost. Port pin: `act1.py:75`.
pub const ROOM_FULL_OF_CHEESE_SEARCH_DAMAGE: i32 = 14;

pub const ROOM_FULL_OF_CHEESE_GORGE_OPTIONS: usize = 8;
pub const ROOM_FULL_OF_CHEESE_GORGE_PICK: usize = 2;

fn room_full_of_cheese_gorge(state: &mut RunState) -> EventOutcome {
    let options =
        crate::cards::spec_index::roll_gorge_common_cards(state, ROOM_FULL_OF_CHEESE_GORGE_OPTIONS);
    let options = state.offer_card_slate(options, false);
    let pick = ROOM_FULL_OF_CHEESE_GORGE_PICK.min(options.len());
    state
        .pending_card_grants
        .push(sts2_core::runstate::PendingCardGrant { options, pick, optional: false });
    EventOutcome::finished("Pick 2 of 8 common cards to gain.")
}

fn room_full_of_cheese_search(state: &mut RunState) -> EventOutcome {
    let lost = state.lose_hp(ROOM_FULL_OF_CHEESE_SEARCH_DAMAGE);
    state.grant_event_relic(RelicId::ChosenCheese);
    EventOutcome::finished(format!("Took {lost} damage, gained Chosen Cheese relic."))
}

const ROOM_FULL_OF_CHEESE_OPTIONS: &[EventOptionSpec] = &[
    EventOptionSpec {
        option_id: "gorge",
        loc_key: "ROOM_FULL_OF_CHEESE.pages.INITIAL.options.GORGE",
        default_label: "Gorge",
        default_description: "Pick 2 of 8 common cards.",
        default_vars: &[],
        vars_fn: None,
        title_vars_fn: None,
        handler: room_full_of_cheese_gorge,
    },
    EventOptionSpec {
        option_id: "search",
        loc_key: "ROOM_FULL_OF_CHEESE.pages.INITIAL.options.SEARCH",
        default_label: "Search",
        default_description: "Take 14 damage, gain Chosen Cheese relic.",
        default_vars: &[(
            "Damage",
            EventVarSpec::Int(ROOM_FULL_OF_CHEESE_SEARCH_DAMAGE as i64),
        )],
        vars_fn: None,
        title_vars_fn: None,
        handler: room_full_of_cheese_search,
    },
];

/// `RoomFullOfCheese` static spec. Port pin:
/// `sts2-rl-agent@01c094d:sts2_env/events/act1.py:53`.
pub const ROOM_FULL_OF_CHEESE: EventSpec = EventSpec {
    id: EventId::RoomFullOfCheese,
    python_name: "RoomFullOfCheese",
    is_allowed: allowed_act_1_or_2,
    generate_options: default_option_info_from_spec,
    options: ROOM_FULL_OF_CHEESE_OPTIONS,
};

// ── TheLegendsWereTrue ───────────────────────────────────────────────

/// `TheLegendsWereTrue.find_exit` HP cost. Port pin: `act1.py:115`.
pub const THE_LEGENDS_FIND_EXIT_DAMAGE: i32 = 8;

/// `TheLegendsWereTrue.is_allowed` HP gate. Port pin: `act1.py:96`.
pub const THE_LEGENDS_HP_THRESHOLD: i32 = 10;

fn the_legends_is_allowed(state: &RunState) -> bool {
    state.act_index == 1 && state.current_hp >= THE_LEGENDS_HP_THRESHOLD
}

fn the_legends_nab_map(state: &mut RunState) -> EventOutcome {
    if let Some(card) =
        crate::cards::spec_index::card_pod_from_id(sts2_core::cards::CardId::SpoilsMap, false)
    {
        state.add_card_to_deck_with_hooks(card, sts2_core::relic_effects::AddSource::EventGain);
    }
    EventOutcome::finished("Gained Spoils Map card.")
}

fn the_legends_find_exit(state: &mut RunState) -> EventOutcome {
    let lost = state.lose_hp(THE_LEGENDS_FIND_EXIT_DAMAGE);
    if let Some(kind) =
        crate::potions::all::roll_event_potion_full_pool(&mut state.rng.rewards, state.character_id)
    {
        state
            .pending_rewards
            .push(Reward::Potion(PotionReward::with_kind(kind)));
    }
    EventOutcome::finished(format!("Took {lost} damage, gained a potion reward."))
}

const THE_LEGENDS_OPTIONS: &[EventOptionSpec] = &[
    EventOptionSpec {
        option_id: "nab_map",
        loc_key: "THE_LEGENDS_WERE_TRUE.pages.INITIAL.options.NAB_THE_MAP",
        default_label: "Nab the Map",
        default_description: "Gain Spoils Map card.",
        default_vars: &[],
        vars_fn: None,
        title_vars_fn: None,
        handler: the_legends_nab_map,
    },
    EventOptionSpec {
        option_id: "find_exit",
        loc_key: "THE_LEGENDS_WERE_TRUE.pages.INITIAL.options.SLOWLY_FIND_AN_EXIT",
        default_label: "Slowly Find an Exit",
        default_description: "Take 8 damage, gain a potion.",
        default_vars: &[(
            "Damage",
            EventVarSpec::Int(THE_LEGENDS_FIND_EXIT_DAMAGE as i64),
        )],
        vars_fn: None,
        title_vars_fn: None,
        handler: the_legends_find_exit,
    },
];

/// `TheLegendsWereTrue` static spec. Port pin:
/// `sts2-rl-agent@01c094d:sts2_env/events/act1.py:85`.
pub const THE_LEGENDS_WERE_TRUE: EventSpec = EventSpec {
    id: EventId::TheLegendsWereTrue,
    python_name: "TheLegendsWereTrue",
    is_allowed: the_legends_is_allowed,
    generate_options: default_option_info_from_spec,
    options: THE_LEGENDS_OPTIONS,
};

// ── TeaMaster ────────────────────────────────────────────────────────

/// `TeaMaster.bone_tea` cost. Port pin: `act1.py:162`.
pub const TEA_MASTER_BONE_COST: i32 = 50;
/// `TeaMaster.ember_tea` cost. Port pin: `act1.py:171`.
pub const TEA_MASTER_EMBER_COST: i32 = 150;

fn tea_master_is_allowed(state: &RunState) -> bool {
    state.act_index < 3 && state.gold >= TEA_MASTER_EMBER_COST
}

fn tea_master_generate_options(state: &RunState, _spec: &EventSpec) -> Vec<EventOptionInfo> {
    // Python interpolates the cost into the label and disables the
    // option when gold < cost. Mirror that here (the option_id keys
    // stay literal so resolve-by-id still works).
    let gold = state.gold;
    vec![
        EventOptionInfo {
            option_id: "bone_tea",
            loc_key: "TEA_MASTER.pages.INITIAL.options.BONE_TEA",
            vars: Vec::new(),
            title_vars: Vec::new(),
            label: if gold >= TEA_MASTER_BONE_COST {
                "Bone Tea (50g)".to_string()
            } else {
                "Bone Tea".to_string()
            },
            description: "Gain Bone Tea relic.".to_string(),
            enabled: gold >= TEA_MASTER_BONE_COST,
        },
        EventOptionInfo {
            option_id: "ember_tea",
            loc_key: "TEA_MASTER.pages.INITIAL.options.EMBER_TEA",
            vars: Vec::new(),
            title_vars: Vec::new(),
            label: if gold >= TEA_MASTER_EMBER_COST {
                "Ember Tea (150g)".to_string()
            } else {
                "Ember Tea".to_string()
            },
            description: "Gain Ember Tea relic.".to_string(),
            enabled: gold >= TEA_MASTER_EMBER_COST,
        },
        EventOptionInfo {
            option_id: "discourtesy",
            loc_key: "TEA_MASTER.pages.INITIAL.options.TEA_OF_DISCOURTESY",
            vars: Vec::new(),
            title_vars: Vec::new(),
            label: "Tea of Discourtesy".to_string(),
            description: "Free: gain Tea of Discourtesy relic.".to_string(),
            enabled: true,
        },
    ]
}

/// Subtract `amount` from `state.gold`, saturating at 0. Inlined here
/// pending a dedicated `RunState::lose_gold` surface (see module
/// note).
fn lose_gold_saturating(state: &mut RunState, amount: i32) {
    state.gold = state.gold.saturating_sub(amount);
}

fn tea_master_bone_tea(state: &mut RunState) -> EventOutcome {
    lose_gold_saturating(state, TEA_MASTER_BONE_COST);
    state.relic_rewards.push(RelicReward::new(RelicId::BoneTea));
    EventOutcome::finished("Paid 50g, gained Bone Tea relic.")
}

fn tea_master_ember_tea(state: &mut RunState) -> EventOutcome {
    lose_gold_saturating(state, TEA_MASTER_EMBER_COST);
    state
        .relic_rewards
        .push(RelicReward::new(RelicId::EmberTea));
    EventOutcome::finished("Paid 150g, gained Ember Tea relic.")
}

fn tea_master_discourtesy(state: &mut RunState) -> EventOutcome {
    state
        .relic_rewards
        .push(RelicReward::new(RelicId::TeaOfDiscourtesy));
    EventOutcome::finished("Gained Tea of Discourtesy relic.")
}

const TEA_MASTER_OPTIONS: &[EventOptionSpec] = &[
    EventOptionSpec {
        option_id: "bone_tea",
        loc_key: "TEA_MASTER.pages.INITIAL.options.BONE_TEA",
        default_label: "Bone Tea (50g)",
        default_description: "Gain Bone Tea relic.",
        default_vars: &[(
            "BoneTeaCost",
            EventVarSpec::Int(TEA_MASTER_BONE_COST as i64),
        )],
        vars_fn: None,
        title_vars_fn: None,
        handler: tea_master_bone_tea,
    },
    EventOptionSpec {
        option_id: "ember_tea",
        loc_key: "TEA_MASTER.pages.INITIAL.options.EMBER_TEA",
        default_label: "Ember Tea (150g)",
        default_description: "Gain Ember Tea relic.",
        default_vars: &[(
            "EmberTeaCost",
            EventVarSpec::Int(TEA_MASTER_EMBER_COST as i64),
        )],
        vars_fn: None,
        title_vars_fn: None,
        handler: tea_master_ember_tea,
    },
    EventOptionSpec {
        option_id: "discourtesy",
        loc_key: "TEA_MASTER.pages.INITIAL.options.TEA_OF_DISCOURTESY",
        default_label: "Tea of Discourtesy",
        default_description: "Free: gain Tea of Discourtesy relic.",
        default_vars: &[],
        vars_fn: None,
        title_vars_fn: None,
        handler: tea_master_discourtesy,
    },
];

/// `TeaMaster` static spec. Port pin:
/// `sts2-rl-agent@01c094d:sts2_env/events/act1.py:131`.
pub const TEA_MASTER: EventSpec = EventSpec {
    id: EventId::TeaMaster,
    python_name: "TeaMaster",
    is_allowed: tea_master_is_allowed,
    generate_options: tea_master_generate_options,
    options: TEA_MASTER_OPTIONS,
};

#[cfg(test)]
mod tests {
    use super::*;

    // ── BrainLeech ───────────────────────────────────────────────────

    #[test]
    fn brain_leech_spec_matches_python_pin() {
        assert_eq!(BRAIN_LEECH.python_name, "BrainLeech");
        assert_eq!(BRAIN_LEECH.id.python_name(), "BrainLeech");
        assert_eq!(BRAIN_LEECH.options.len(), 2);
        assert_eq!(BRAIN_LEECH.options[0].option_id, "share_knowledge");
        assert_eq!(BRAIN_LEECH.options[1].option_id, "rip");
    }

    #[test]
    fn brain_leech_rip_loses_5_hp_and_queues_card_reward() {
        let mut rs = RunState::new();
        let hp_before = rs.current_hp;
        let outcome = (BRAIN_LEECH.options[1].handler)(&mut rs);
        assert!(outcome.finished);
        assert_eq!(rs.current_hp, hp_before - BRAIN_LEECH_RIP_DAMAGE);
        assert_eq!(rs.pending_rewards.len(), 1);
        assert!(matches!(rs.pending_rewards[0], Reward::Card(_)));
    }

    #[test]
    fn brain_leech_share_knowledge_queues_five_card_pick_no_damage() {
        crate::cards::dispatch::ensure_installed();
        let mut rs = RunState::new();
        rs.character_id = sts2_core::CharacterId::Ironclad;
        let hp_before = rs.current_hp;
        let outcome = (BRAIN_LEECH.options[0].handler)(&mut rs);
        assert!(outcome.finished);
        assert_eq!(rs.current_hp, hp_before, "share_knowledge must not lose HP");
        assert!(rs.pending_rewards.is_empty());
        assert_eq!(rs.pending_card_selects.len(), 1);
        assert_eq!(rs.pending_card_selects[0].options.len(), 5);
    }

    #[test]
    fn brain_leech_rip_queues_three_pre_resolved_colorless_options() {
        crate::cards::dispatch::ensure_installed();
        let mut rs = RunState::new();
        rs.character_id = sts2_core::CharacterId::Ironclad;
        let outcome = (BRAIN_LEECH.options[1].handler)(&mut rs);
        assert!(outcome.finished);
        assert_eq!(rs.pending_rewards.len(), 1);
        match &rs.pending_rewards[0] {
            Reward::Card(reward) => {
                assert_eq!(reward.options.len(), 3, "pre-populated colorless 3");
                for id in &reward.options {
                    assert_eq!(
                        sts2_core::cards::character_of(*id),
                        "colorless",
                        "{id:?} must come from the colorless pool"
                    );
                }
            }
            other => panic!("expected Card reward, got {other:?}"),
        }
    }

    fn silver_crucible_rs(
        character: sts2_core::CharacterId,
        version: sts2_core::GameVersion,
    ) -> RunState {
        crate::cards::dispatch::ensure_installed();
        crate::relics::dispatch::ensure_installed();
        sts2_core::relic_effects::ensure_installed();
        let mut rs = RunState::new();
        rs.game_version = version;
        rs.character_id = character;
        rs.relics.push(RelicId::SilverCrucible);
        rs
    }

    const BOTH_BUILDS: [sts2_core::GameVersion; 2] = [
        sts2_core::GameVersion::V0_107_1,
        sts2_core::GameVersion::V0_111_0,
    ];

    #[test]
    fn brain_leech_share_knowledge_silver_crucible_skips_slate() {
        for version in BOTH_BUILDS {
            let mut rs = silver_crucible_rs(sts2_core::CharacterId::Silent, version);
            let outcome = (BRAIN_LEECH.options[0].handler)(&mut rs);
            assert!(outcome.finished);
            let select = &rs.pending_card_selects[0];
            assert_eq!(select.options.len(), 5);
            assert!(
                select.upgraded.iter().all(|&u| !u),
                "{version}: {:?}",
                select.upgraded
            );
            assert_eq!(
                rs.relic_counters
                    .get(&RelicId::SilverCrucible)
                    .copied()
                    .unwrap_or(0),
                0,
                "{version}: no charge spent"
            );
            assert!(
                !rs.card_slate_not_card_reward,
                "flag cleared after the walk"
            );
        }
    }

    #[test]
    fn brain_leech_rip_silver_crucible_upgrades_colorless() {
        for version in BOTH_BUILDS {
            let mut rs = silver_crucible_rs(sts2_core::CharacterId::Ironclad, version);
            let outcome = (BRAIN_LEECH.options[1].handler)(&mut rs);
            assert!(outcome.finished);
            let Reward::Card(reward) = &rs.pending_rewards[0] else {
                panic!("expected Card reward, got {:?}", rs.pending_rewards[0]);
            };
            assert_eq!(reward.options.len(), 3);
            assert_eq!(reward.upgraded.len(), 3, "flags parallel options");
            assert!(
                reward.upgraded.iter().any(|&u| u),
                "{version}: {:?}",
                reward.upgraded
            );
            assert_ne!(
                rs.relic_counters
                    .get(&RelicId::SilverCrucible)
                    .copied()
                    .unwrap_or(0),
                0,
                "{version}: one charge spent"
            );
        }
    }

    #[test]
    fn brain_leech_rip_reward_keeps_fresnel_enchant() {
        for version in BOTH_BUILDS {
            let mut rs = silver_crucible_rs(sts2_core::CharacterId::Ironclad, version);
            rs.relics.clear();
            rs.relics.push(RelicId::FresnelLens);
            let mut found = false;
            for seed in 0..40 {
                rs.rng = sts2_core::RunRngSet::new(seed);
                rs.pending_rewards.clear();
                let _ = (BRAIN_LEECH.options[1].handler)(&mut rs);
                let Reward::Card(reward) = &rs.pending_rewards[0] else {
                    panic!("expected Card reward");
                };
                assert_eq!(reward.enchantments.len(), reward.options.len());
                if reward
                    .enchantments
                    .iter()
                    .any(|e| e.get(sts2_core::cards::EnchantmentId::Nimble) == 2)
                {
                    found = true;
                    break;
                }
            }
            assert!(found, "{version}: no seed rolled a block card to enchant");
        }
    }

    #[test]
    fn brain_leech_share_knowledge_no_crucible_offers_unupgraded() {
        // Without SilverCrucible, ShareKnowledge offers the bare slate with
        // no offered upgrade (NoUpgradeRoll) — all flags false.
        crate::cards::dispatch::ensure_installed();
        let mut rs = RunState::new();
        rs.character_id = sts2_core::CharacterId::Ironclad;
        let outcome = (BRAIN_LEECH.options[0].handler)(&mut rs);
        assert!(outcome.finished);
        assert_eq!(rs.pending_card_selects.len(), 1);
        let select = &rs.pending_card_selects[0];
        assert_eq!(select.options.len(), 5);
        assert!(
            select.upgraded.iter().all(|&u| !u),
            "no offered upgrade without SilverCrucible; got {:?}",
            select.upgraded
        );
    }

    // ── RoomFullOfCheese ─────────────────────────────────────────────

    #[test]
    fn room_full_of_cheese_spec_matches_python_pin() {
        assert_eq!(ROOM_FULL_OF_CHEESE.python_name, "RoomFullOfCheese");
        assert_eq!(ROOM_FULL_OF_CHEESE.options.len(), 2);
        assert_eq!(ROOM_FULL_OF_CHEESE.options[0].option_id, "gorge");
        assert_eq!(ROOM_FULL_OF_CHEESE.options[1].option_id, "search");
    }

    #[test]
    fn room_full_of_cheese_search_loses_14_hp_and_queues_relic() {
        let mut rs = RunState::new();
        let hp_before = rs.current_hp;
        let outcome = (ROOM_FULL_OF_CHEESE.options[1].handler)(&mut rs);
        assert!(outcome.finished);
        assert_eq!(rs.current_hp, hp_before - ROOM_FULL_OF_CHEESE_SEARCH_DAMAGE);
        assert_eq!(rs.relic_rewards.len(), 1);
        assert_eq!(rs.relic_rewards[0].relic_id, RelicId::ChosenCheese);
    }

    #[test]
    fn room_full_of_cheese_search_direct_grant_obtains_relic_immediately() {
        let mut rs = RunState::new();
        rs.direct_event_relic_grant = true;
        let outcome = (ROOM_FULL_OF_CHEESE.options[1].handler)(&mut rs);
        assert!(outcome.finished);
        assert!(
            rs.relics.contains(&RelicId::ChosenCheese),
            "ChosenCheese obtained immediately"
        );
        assert!(
            rs.relic_rewards.is_empty(),
            "no relic reward queued under direct grant"
        );
    }

    #[test]
    fn room_full_of_cheese_gorge_queues_pick2_of_8_card_grant_no_damage() {
        let mut rs = RunState::new();
        rs.character_id = sts2_core::CharacterId::Regent;
        rs.act_index = 1;
        let hp_before = rs.current_hp;
        let outcome = (ROOM_FULL_OF_CHEESE.options[0].handler)(&mut rs);
        assert!(outcome.finished);
        assert_eq!(rs.current_hp, hp_before, "Gorge deals no damage");
        assert!(
            rs.pending_rewards.is_empty(),
            "Gorge no longer queues a card_reward placeholder",
        );
        assert_eq!(
            rs.pending_card_grants.len(),
            1,
            "Gorge queues exactly one multi-pick grant",
        );
        let grant = &rs.pending_card_grants[0];
        assert_eq!(grant.pick, ROOM_FULL_OF_CHEESE_GORGE_PICK, "pick 2");
        assert_eq!(
            grant.options.len(),
            ROOM_FULL_OF_CHEESE_GORGE_OPTIONS,
            "8 generated Common options",
        );
        // Uniform odds + NoUpgradeRoll: every generated option is a base
        // (non-upgraded) Common card (no SilverCrucible relic here).
        for c in &grant.options {
            assert!(!c.upgraded, "Gorge options are base (NoUpgradeRoll)");
        }
    }

    // ── TheLegendsWereTrue ───────────────────────────────────────────

    #[test]
    fn the_legends_were_true_spec_matches_python_pin() {
        assert_eq!(THE_LEGENDS_WERE_TRUE.python_name, "TheLegendsWereTrue");
        assert_eq!(THE_LEGENDS_WERE_TRUE.options.len(), 2);
        assert_eq!(THE_LEGENDS_WERE_TRUE.options[0].option_id, "nab_map");
        assert_eq!(THE_LEGENDS_WERE_TRUE.options[1].option_id, "find_exit");
    }

    #[test]
    fn the_legends_were_true_is_allowed_gates_on_hp() {
        let mut rs = RunState::new();
        rs.current_hp = THE_LEGENDS_HP_THRESHOLD;
        assert!((THE_LEGENDS_WERE_TRUE.is_allowed)(&rs));
        rs.current_hp = THE_LEGENDS_HP_THRESHOLD - 1;
        assert!(!(THE_LEGENDS_WERE_TRUE.is_allowed)(&rs));
    }

    #[test]
    fn the_legends_find_exit_loses_8_hp_and_queues_potion() {
        let mut rs = RunState::new();
        let hp_before = rs.current_hp;
        let outcome = (THE_LEGENDS_WERE_TRUE.options[1].handler)(&mut rs);
        assert!(outcome.finished);
        assert_eq!(rs.current_hp, hp_before - THE_LEGENDS_FIND_EXIT_DAMAGE);
        assert_eq!(rs.pending_rewards.len(), 1);
        assert!(matches!(rs.pending_rewards[0], Reward::Potion(_)));
    }

    #[test]
    fn the_legends_nab_map_appends_spoils_map_no_damage_no_reward() {
        crate::cards::dispatch::ensure_installed();
        let mut rs = RunState::new();
        let hp_before = rs.current_hp;
        let outcome = (THE_LEGENDS_WERE_TRUE.options[0].handler)(&mut rs);
        assert!(outcome.finished);
        assert_eq!(rs.current_hp, hp_before);
        assert!(rs.pending_rewards.is_empty());
        assert_eq!(
            rs.master_deck.last().map(|c| c.card_id),
            Some(sts2_core::cards::CardId::SpoilsMap)
        );
    }

    // ── TeaMaster ────────────────────────────────────────────────────

    #[test]
    fn tea_master_spec_matches_python_pin() {
        assert_eq!(TEA_MASTER.python_name, "TeaMaster");
        assert_eq!(TEA_MASTER.options.len(), 3);
        assert_eq!(TEA_MASTER.options[0].option_id, "bone_tea");
        assert_eq!(TEA_MASTER.options[1].option_id, "ember_tea");
        assert_eq!(TEA_MASTER.options[2].option_id, "discourtesy");
    }

    #[test]
    fn tea_master_is_allowed_gates_on_150_gold() {
        let mut rs = RunState::new();
        rs.gold = TEA_MASTER_EMBER_COST;
        assert!((TEA_MASTER.is_allowed)(&rs));
        rs.gold = TEA_MASTER_EMBER_COST - 1;
        assert!(!(TEA_MASTER.is_allowed)(&rs));
    }

    #[test]
    fn tea_master_bone_tea_costs_50_and_queues_relic() {
        let mut rs = RunState::new();
        rs.gold = 200;
        let outcome = (TEA_MASTER.options[0].handler)(&mut rs);
        assert!(outcome.finished);
        assert_eq!(rs.gold, 200 - TEA_MASTER_BONE_COST);
        assert_eq!(rs.relic_rewards.len(), 1);
        assert_eq!(rs.relic_rewards[0].relic_id, RelicId::BoneTea);
    }

    #[test]
    fn tea_master_ember_tea_costs_150_and_queues_relic() {
        let mut rs = RunState::new();
        rs.gold = 200;
        let outcome = (TEA_MASTER.options[1].handler)(&mut rs);
        assert!(outcome.finished);
        assert_eq!(rs.gold, 200 - TEA_MASTER_EMBER_COST);
        assert_eq!(rs.relic_rewards.len(), 1);
        assert_eq!(rs.relic_rewards[0].relic_id, RelicId::EmberTea);
    }

    #[test]
    fn tea_master_discourtesy_is_free_and_queues_relic() {
        let mut rs = RunState::new();
        let gold_before = rs.gold;
        let outcome = (TEA_MASTER.options[2].handler)(&mut rs);
        assert!(outcome.finished);
        assert_eq!(rs.gold, gold_before);
        assert_eq!(rs.relic_rewards.len(), 1);
        assert_eq!(rs.relic_rewards[0].relic_id, RelicId::TeaOfDiscourtesy);
    }

    #[test]
    fn tea_master_disallowed_in_act_3_even_with_gold() {
        // Kills `act_index < 3` → `<= 3`: at act 3 with ample gold the
        // original disallows (Acts 1–2 only), the `<=` mutant would allow.
        let mut rs = RunState::new();
        rs.gold = TEA_MASTER_EMBER_COST + 100;
        rs.act_index = 2;
        assert!((TEA_MASTER.is_allowed)(&rs), "act 2 with gold is allowed");
        rs.act_index = 3;
        assert!(
            !(TEA_MASTER.is_allowed)(&rs),
            "act 3 must be disallowed (boundary)",
        );
    }

    #[test]
    fn tea_master_options_disable_when_gold_too_low() {
        let mut rs = RunState::new();
        rs.gold = 60;
        let opts = (TEA_MASTER.generate_options)(&rs, &TEA_MASTER);
        assert_eq!(opts.len(), 3);
        assert!(opts[0].enabled, "bone_tea enabled at 60g");
        assert!(!opts[1].enabled, "ember_tea disabled at 60g");
        assert!(opts[2].enabled, "discourtesy always enabled");
    }
}
