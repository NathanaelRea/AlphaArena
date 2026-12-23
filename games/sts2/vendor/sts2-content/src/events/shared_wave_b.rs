use sts2_core::cards::{CardId, CardType};
use sts2_core::dotnet_rng::Rng;
use sts2_core::events::{EventCombatRequest, EventEncounter};
use sts2_core::{
    CardReward, EventEffect, EventId, EventOptionInfo, EventVarSpec, PotionReward, RelicId, Reward,
    RunState,
};

use crate::cards::colorless::helpers::{set_mad_science_variant, TinkerTimeRider};
use crate::cards::spec_index::card_pod_from_id;

use super::{
    always_allowed, deck_has_basic_card, default_option_info_from_spec, round_tea_party_allowed,
    EventOptionSpec, EventOutcome, EventSpec,
};

// ── Reflections ──────────────────────────────────────────────────────

/// `Reflections::touch` — Python downgrades 2 then upgrades 4 cards
/// (`shared.py:1345-1359`). Order matters: a card downgraded in the
/// first step becomes eligible for the upgrade in the second. On a
/// fresh deck (no upgraded cards) the downgrade is a no-op and the
/// net effect is +4 upgrades. Bead `6ynt.4.deck-add`.
fn reflections_touch(state: &mut RunState) -> EventOutcome {
    let (downgraded, upgraded) = reflections_touch_mirror(state);
    EventOutcome::finished(format!(
        "Touched a mirror — downgraded {downgraded}, upgraded {upgraded} card(s)."
    ))
}

fn reflections_touch_mirror(state: &mut RunState) -> (usize, usize) {
    let version = state.game_version;
    let mut rng = state.rng.named(REFLECTIONS_STREAM);
    let mut upgraded_cards: Vec<usize> = (0..state.master_deck.len())
        .filter(|&i| state.master_deck[i].upgraded)
        .collect();
    let mut downgraded = 0;
    for _ in 0..2 {
        if upgraded_cards.is_empty() {
            break;
        }
        let pick = rng.next_int_exclusive(0, upgraded_cards.len() as i32) as usize;
        let deck_idx = upgraded_cards.remove(pick);
        if state.master_deck[deck_idx].downgrade_for(version) {
            downgraded += 1;
        }
    }
    let mut upgradable_cards: Vec<usize> = (0..state.master_deck.len())
        .filter(|&i| state.master_deck[i].is_upgradable())
        .collect();
    let mut upgraded = 0;
    for _ in 0..4 {
        if upgradable_cards.is_empty() {
            break;
        }
        let pick = rng.next_int_exclusive(0, upgradable_cards.len() as i32) as usize;
        let deck_idx = upgradable_cards.remove(pick);
        if state.master_deck[deck_idx].upgrade_for(version) {
            upgraded += 1;
        }
    }
    (downgraded, upgraded)
}

const REFLECTIONS_STREAM: &str = "REFLECTIONS";

/// `Reflections::shatter` — Python duplicates the entire deck and
/// adds a BadLuck curse (`shared.py:1361-1376`). Each clone gets a
/// fresh instance UID so pile bookkeeping can tell the copies apart,
/// matching Python's `CardInstance.clone(new_id)`. The UID is derived
/// from the copy's position: the game draws no random numbers here, so
/// the rewards stream must stay untouched.
fn reflections_shatter(state: &mut RunState) -> EventOutcome {
    let original_len = state.master_deck.len();
    let mut clones = Vec::with_capacity(original_len);
    for i in 0..original_len {
        let source = &state.master_deck[i];
        let seed = u64::from(source.uid.0.get())
            ^ (i as u64 + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        // A duplicate is a new card: Bing Bong copies it even when its
        // source was itself a Bing Bong copy.
        let mut clone = source.clone_with_seed(seed);
        clone.tags = clone.tags.without(sts2_core::cards::CardTag::BingBongCopy);
        clones.push(clone);
    }
    for clone in clones {
        state.add_card_to_deck_with_hooks(clone, sts2_core::relic_effects::AddSource::EventGain);
    }
    let gained_curse = if let Some(curse) =
        crate::cards::spec_index::card_pod_from_id(CardId::BadLuck, false)
    {
        state.add_card_to_deck_with_hooks(curse, sts2_core::relic_effects::AddSource::EventGain);
        true
    } else {
        false
    };
    EventOutcome::finished(format!(
        "Shattered a mirror — duplicated {original_len} card(s){}.",
        if gained_curse {
            ", gained a Bad Luck curse"
        } else {
            ""
        }
    ))
}

const REFLECTIONS_OPTIONS: &[EventOptionSpec] = &[
    EventOptionSpec {
        option_id: "touch",
        loc_key: "REFLECTIONS.pages.INITIAL.options.TOUCH_A_MIRROR",
        default_label: "Touch a Mirror",
        default_description: "Downgrade 2, upgrade 4 cards.",
        default_vars: &[],
        vars_fn: None,
        title_vars_fn: None,
        handler: reflections_touch,
    },
    EventOptionSpec {
        option_id: "shatter",
        loc_key: "REFLECTIONS.pages.INITIAL.options.SHATTER",
        default_label: "Shatter",
        default_description: "Duplicate entire deck, gain Bad Luck curse.",
        default_vars: &[],
        vars_fn: None,
        title_vars_fn: None,
        handler: reflections_shatter,
    },
];

pub const REFLECTIONS: EventSpec = EventSpec {
    id: EventId::Reflections,
    python_name: "Reflections",
    is_allowed: always_allowed,
    generate_options: default_option_info_from_spec,
    options: REFLECTIONS_OPTIONS,
};

// ── RoundTeaParty ────────────────────────────────────────────────────

/// `RoundTeaParty.pick_fight` damage (`shared.py:1417`, lose_hp(11)).
pub const ROUND_TEA_PARTY_FIGHT_DAMAGE: i32 = 11;

fn round_tea_party_enjoy_tea(state: &mut RunState) -> EventOutcome {
    let missing = state.max_hp - state.current_hp;
    state.heal(missing);
    state.offer_relic_rewards(RelicId::RoyalPoison, 1);
    EventOutcome::finished("Gained Royal Poison relic, healed to full.")
}

fn round_tea_party_pick_fight(state: &mut RunState) -> EventOutcome {
    state.event_state.page = 1;
    EventOutcome {
        finished: false,
        description: "You ready yourself for a fight.".to_string(),
        effects: Vec::new(),
    }
}

fn round_tea_party_continue_fight(state: &mut RunState) -> EventOutcome {
    let lost = state.lose_hp(ROUND_TEA_PARTY_FIGHT_DAMAGE);
    let rarity = state.roll_reward_relic_rarity();
    if let Some(id) = state.pop_relic_from_grab_bag(rarity) {
        state.grant_event_relic(id);
    }
    EventOutcome::finished(format!("Took {lost} damage, claimed a relic."))
}

const ROUND_TEA_PARTY_PAGE0_OPTIONS: usize = 2;

/// Multi-page presenter: page 0 = the two initial options; page 1 = the single
/// `ContinueFight` follow-up opened by [`round_tea_party_pick_fight`].
fn round_tea_party_generate_options(state: &RunState, spec: &EventSpec) -> Vec<EventOptionInfo> {
    if state.event_state.page == 1 {
        return vec![EventOptionInfo {
            option_id: "continue_fight",
            loc_key: "ROUND_TEA_PARTY.pages.PICK_FIGHT.options.CONTINUE_FIGHT",
            vars: Vec::new(),
            title_vars: Vec::new(),
            label: "Continue the Fight".to_string(),
            description: "Take 11 damage, claim a relic.".to_string(),
            enabled: true,
        }];
    }
    spec.options[..ROUND_TEA_PARTY_PAGE0_OPTIONS]
        .iter()
        .map(|opt| EventOptionInfo {
            option_id: opt.option_id,
            loc_key: opt.loc_key,
            vars: Vec::new(),
            title_vars: Vec::new(),
            label: opt.default_label.to_string(),
            description: opt.default_description.to_string(),
            enabled: true,
        })
        .collect()
}

const ROUND_TEA_PARTY_OPTIONS: &[EventOptionSpec] = &[
    EventOptionSpec {
        option_id: "enjoy_tea",
        loc_key: "ROUND_TEA_PARTY.pages.INITIAL.options.ENJOY_TEA",
        default_label: "Enjoy Tea",
        default_description: "Gain Royal Poison relic, heal to full HP.",
        default_vars: &[("Relic", EventVarSpec::Text("Royal Poison"))],
        vars_fn: None,
        title_vars_fn: None,
        handler: round_tea_party_enjoy_tea,
    },
    EventOptionSpec {
        option_id: "pick_fight",
        loc_key: "ROUND_TEA_PARTY.pages.INITIAL.options.PICK_FIGHT",
        default_label: "Pick a Fight",
        default_description: "Take 11 damage, gain a relic.",
        default_vars: &[(
            "Damage",
            EventVarSpec::Int(ROUND_TEA_PARTY_FIGHT_DAMAGE as i64),
        )],
        vars_fn: None,
        title_vars_fn: None,
        handler: round_tea_party_pick_fight,
    },
    // ── page 1: the ContinueFight follow-up ──
    EventOptionSpec {
        option_id: "continue_fight",
        loc_key: "ROUND_TEA_PARTY.pages.PICK_FIGHT.options.CONTINUE_FIGHT",
        default_label: "Continue the Fight",
        default_description: "Take 11 damage, claim a relic.",
        default_vars: &[],
        vars_fn: None,
        title_vars_fn: None,
        handler: round_tea_party_continue_fight,
    },
];

pub const ROUND_TEA_PARTY: EventSpec = EventSpec {
    id: EventId::RoundTeaParty,
    python_name: "RoundTeaParty",
    is_allowed: round_tea_party_allowed,
    generate_options: round_tea_party_generate_options,
    options: ROUND_TEA_PARTY_OPTIONS,
};

// ── SapphireSeed ─────────────────────────────────────────────────────

/// `SapphireSeed.eat` heal (`shared.py:1446`, heal(9)).
pub const SAPPHIRE_SEED_EAT_HEAL: i32 = 9;

fn sapphire_seed_eat(state: &mut RunState) -> EventOutcome {
    let healed = state.heal(SAPPHIRE_SEED_EAT_HEAL);
    let _ = state.upgrade_random_cards(1);
    EventOutcome::finished(format!("Healed {healed} HP; pick a card to upgrade."))
}

fn sown_can_enchant(c: &sts2_core::cards::Card) -> bool {
    use sts2_core::cards::CardType;
    !matches!(c.card_type, CardType::Status | CardType::Curse)
        && c.enchantments.is_empty()
        && (c.cost >= 0 || c.is_x_cost())
}

fn sapphire_seed_plant(state: &mut RunState) -> EventOutcome {
    use sts2_core::cards::EnchantmentId;
    let eligible = state
        .master_deck
        .iter()
        .filter(|c| sown_can_enchant(c))
        .count();
    if state.interactive_card_transform && eligible > 1 {
        state
            .pending_deck_enchants
            .push(sts2_core::PendingDeckEnchant {
                enchantment: EnchantmentId::Sown,
                amount: 1,
                type_restriction: None,
                secondary_type: None,
            });
        EventOutcome::finished("Pick a card to enchant with Sown.")
    } else {
        if let Some(card) = state.master_deck.iter_mut().find(|c| sown_can_enchant(c)) {
            card.enchantments.push((EnchantmentId::Sown, 1));
        }
        EventOutcome::finished("Enchanted a card with Sown.")
    }
}

const SAPPHIRE_SEED_OPTIONS: &[EventOptionSpec] = &[
    EventOptionSpec {
        option_id: "eat",
        loc_key: "SAPPHIRE_SEED.pages.INITIAL.options.EAT",
        default_label: "Eat",
        default_description: "Heal 9 HP, upgrade 1 card.",
        default_vars: &[("Heal", EventVarSpec::Int(SAPPHIRE_SEED_EAT_HEAL as i64))],
        vars_fn: None,
        title_vars_fn: None,
        handler: sapphire_seed_eat,
    },
    EventOptionSpec {
        option_id: "plant",
        loc_key: "SAPPHIRE_SEED.pages.INITIAL.options.PLANT",
        default_label: "Plant the Seed",
        default_description: "Enchant a card with Sown.",
        default_vars: &[("Enchantment", EventVarSpec::Text("Sown"))],
        vars_fn: None,
        title_vars_fn: None,
        handler: sapphire_seed_plant,
    },
];

pub const SAPPHIRE_SEED: EventSpec = EventSpec {
    id: EventId::SapphireSeed,
    python_name: "SapphireSeed",
    is_allowed: always_allowed,
    generate_options: default_option_info_from_spec,
    options: SAPPHIRE_SEED_OPTIONS,
};

// ── SelfHelpBook ─────────────────────────────────────────────────────

pub const SELF_HELP_BOOK_ENCHANT_AMOUNT: i32 = 2;

fn self_help_card_eligible(
    version: sts2_core::GameVersion,
    c: &sts2_core::cards::Card,
    card_type: sts2_core::cards::CardType,
    enchantment: sts2_core::cards::EnchantmentId,
) -> bool {
    c.card_type == card_type
        && c.enchantments.is_empty()
        && (c.cost >= 0 || c.is_x_cost())
        && (enchantment != sts2_core::cards::EnchantmentId::Nimble || c.eligible_for_nimble(version))
}

fn self_help_has_eligible(
    state: &RunState,
    card_type: sts2_core::cards::CardType,
    enchantment: sts2_core::cards::EnchantmentId,
) -> bool {
    state
        .master_deck
        .iter()
        .any(|c| self_help_card_eligible(state.game_version, c, card_type, enchantment))
}

fn self_help_select_and_enchant(
    state: &mut RunState,
    enchantment: sts2_core::cards::EnchantmentId,
    card_type: sts2_core::cards::CardType,
    finished: &str,
) -> EventOutcome {
    let eligible = state
        .master_deck
        .iter()
        .filter(|c| self_help_card_eligible(state.game_version, c, card_type, enchantment))
        .count();
    if state.interactive_card_transform && eligible > 1 {
        state
            .pending_deck_enchants
            .push(sts2_core::PendingDeckEnchant {
                enchantment,
                amount: SELF_HELP_BOOK_ENCHANT_AMOUNT,
                type_restriction: Some(card_type),
                secondary_type: None,
            });
    } else if let Some(card) = state
        .master_deck
        .iter_mut()
        .find(|c| self_help_card_eligible(state.game_version, c, card_type, enchantment))
    {
        card.enchantments
            .push((enchantment, SELF_HELP_BOOK_ENCHANT_AMOUNT));
    }
    EventOutcome::finished(finished.to_owned())
}

fn self_help_book_read_back(state: &mut RunState) -> EventOutcome {
    self_help_select_and_enchant(
        state,
        sts2_core::cards::EnchantmentId::Sharp,
        sts2_core::cards::CardType::Attack,
        "Enchanted an Attack with Sharp +2.",
    )
}

fn self_help_book_read_passage(state: &mut RunState) -> EventOutcome {
    self_help_select_and_enchant(
        state,
        sts2_core::cards::EnchantmentId::Nimble,
        sts2_core::cards::CardType::Skill,
        "Enchanted a Skill with Nimble +2.",
    )
}

fn self_help_book_read_entire(state: &mut RunState) -> EventOutcome {
    self_help_select_and_enchant(
        state,
        sts2_core::cards::EnchantmentId::Swift,
        sts2_core::cards::CardType::Power,
        "Enchanted a Power with Swift +2.",
    )
}

fn self_help_book_skip(_state: &mut RunState) -> EventOutcome {
    EventOutcome::finished("Nothing worth reading — closed the book.")
}

fn self_help_book_options(state: &RunState, _spec: &EventSpec) -> Vec<EventOptionInfo> {
    use sts2_core::cards::{CardType, EnchantmentId};
    let attack = self_help_has_eligible(state, CardType::Attack, EnchantmentId::Sharp);
    let skill = self_help_has_eligible(state, CardType::Skill, EnchantmentId::Nimble);
    let power = self_help_has_eligible(state, CardType::Power, EnchantmentId::Swift);
    if !(attack || skill || power) {
        return vec![EventOptionInfo {
            option_id: "no_options",
            loc_key: "SELF_HELP_BOOK.pages.INITIAL.options.NO_OPTIONS",
            vars: Vec::new(),
            title_vars: Vec::new(),
            label: "Close the Book".to_string(),
            description: "Nothing to enchant.".to_string(),
            enabled: true,
        }];
    }
    vec![
        EventOptionInfo {
            option_id: "read_back",
            loc_key: "SELF_HELP_BOOK.pages.INITIAL.options.READ_THE_BACK",
            vars: Vec::new(),
            title_vars: Vec::new(),
            label: "Read the Back".to_string(),
            description: "Enchant an Attack with Sharp +2.".to_string(),
            enabled: attack,
        },
        EventOptionInfo {
            option_id: "read_passage",
            loc_key: "SELF_HELP_BOOK.pages.INITIAL.options.READ_PASSAGE",
            vars: Vec::new(),
            title_vars: Vec::new(),
            label: "Read a Passage".to_string(),
            description: "Enchant a Skill with Nimble +2.".to_string(),
            enabled: skill,
        },
        EventOptionInfo {
            option_id: "read_entire",
            loc_key: "SELF_HELP_BOOK.pages.INITIAL.options.READ_ENTIRE_BOOK",
            vars: Vec::new(),
            title_vars: Vec::new(),
            label: "Read Entire Book".to_string(),
            description: "Enchant a Power with Swift +2.".to_string(),
            enabled: power,
        },
    ]
}

const SELF_HELP_BOOK_OPTIONS: &[EventOptionSpec] = &[
    EventOptionSpec {
        option_id: "read_back",
        loc_key: "SELF_HELP_BOOK.pages.INITIAL.options.READ_THE_BACK",
        default_label: "Read the Back",
        default_description: "Enchant an Attack with Sharp +2.",
        default_vars: &[
            ("Enchantment1", EventVarSpec::Text("Sharp")),
            (
                "Enchantment1Amount",
                EventVarSpec::Int(SELF_HELP_BOOK_ENCHANT_AMOUNT as i64),
            ),
        ],
        vars_fn: None,
        title_vars_fn: None,
        handler: self_help_book_read_back,
    },
    EventOptionSpec {
        option_id: "read_passage",
        loc_key: "SELF_HELP_BOOK.pages.INITIAL.options.READ_PASSAGE",
        default_label: "Read a Passage",
        default_description: "Enchant a Skill with Nimble +2.",
        default_vars: &[
            ("Enchantment2", EventVarSpec::Text("Nimble")),
            (
                "Enchantment2Amount",
                EventVarSpec::Int(SELF_HELP_BOOK_ENCHANT_AMOUNT as i64),
            ),
        ],
        vars_fn: None,
        title_vars_fn: None,
        handler: self_help_book_read_passage,
    },
    EventOptionSpec {
        option_id: "read_entire",
        loc_key: "SELF_HELP_BOOK.pages.INITIAL.options.READ_ENTIRE_BOOK",
        default_label: "Read Entire Book",
        default_description: "Enchant a Power with Swift +2.",
        default_vars: &[
            ("Enchantment3", EventVarSpec::Text("Swift")),
            (
                "Enchantment3Amount",
                EventVarSpec::Int(SELF_HELP_BOOK_ENCHANT_AMOUNT as i64),
            ),
        ],
        vars_fn: None,
        title_vars_fn: None,
        handler: self_help_book_read_entire,
    },
    EventOptionSpec {
        option_id: "no_options",
        loc_key: "SELF_HELP_BOOK.pages.INITIAL.options.NO_OPTIONS",
        default_label: "Close the Book",
        default_description: "Nothing to enchant.",
        default_vars: &[],
        vars_fn: None,
        title_vars_fn: None,
        handler: self_help_book_skip,
    },
];

pub const SELF_HELP_BOOK: EventSpec = EventSpec {
    id: EventId::SelfHelpBook,
    python_name: "SelfHelpBook",
    is_allowed: always_allowed,
    generate_options: self_help_book_options,
    options: SELF_HELP_BOOK_OPTIONS,
};

// ── SpiritGrafter ────────────────────────────────────────────────────

/// `SpiritGrafter.let_it_in` heal (`shared.py:1567`, heal(25)).
pub const SPIRIT_GRAFTER_HEAL: i32 = 25;
pub const SPIRIT_GRAFTER_DAMAGE: i32 = 10;

fn spirit_grafter_let_it_in(state: &mut RunState) -> EventOutcome {
    let healed = state.heal(SPIRIT_GRAFTER_HEAL);
    if let Some(card) = card_pod_from_id(CardId::Metamorphosis, false) {
        state.add_card_to_deck_with_hooks(card, sts2_core::relic_effects::AddSource::EventGain);
    }
    EventOutcome::finished(format!("Healed {healed} HP, gained Metamorphosis."))
}

fn spirit_grafter_rejection(state: &mut RunState) -> EventOutcome {
    let queued_before = state.pending_deck_upgrades;
    let _ = state.upgrade_random_cards(1);
    if state.pending_deck_upgrades > queued_before {
        state.pending_post_upgrade_hp_loss += SPIRIT_GRAFTER_DAMAGE;
        return EventOutcome::finished("Upgrade a card, then take damage.");
    }
    let lost = state.lose_hp(SPIRIT_GRAFTER_DAMAGE);
    EventOutcome::finished(format!("Upgraded a card, took {lost} damage."))
}

const SPIRIT_GRAFTER_OPTIONS: &[EventOptionSpec] = &[
    EventOptionSpec {
        option_id: "let_it_in",
        loc_key: "SPIRIT_GRAFTER.pages.INITIAL.options.LET_IT_IN",
        default_label: "Let It In",
        default_description: "Heal 25 HP, gain Metamorphosis card.",
        default_vars: &[(
            "LetItInHealAmount",
            EventVarSpec::Int(SPIRIT_GRAFTER_HEAL as i64),
        )],
        vars_fn: None,
        title_vars_fn: None,
        handler: spirit_grafter_let_it_in,
    },
    EventOptionSpec {
        option_id: "rejection",
        loc_key: "SPIRIT_GRAFTER.pages.INITIAL.options.REJECTION",
        default_label: "Rejection",
        default_description: "Remove 1 card, take 9 damage.",
        default_vars: &[(
            "RejectionHpLoss",
            EventVarSpec::Int(SPIRIT_GRAFTER_DAMAGE as i64),
        )],
        vars_fn: None,
        title_vars_fn: None,
        handler: spirit_grafter_rejection,
    },
];

pub const SPIRIT_GRAFTER: EventSpec = EventSpec {
    id: EventId::SpiritGrafter,
    python_name: "SpiritGrafter",
    is_allowed: always_allowed,
    generate_options: default_option_info_from_spec,
    options: SPIRIT_GRAFTER_OPTIONS,
};

// ── SunkenStatue ─────────────────────────────────────────────────────

pub const SUNKEN_STATUE_DIVE_GOLD: i32 = 111;
pub const SUNKEN_STATUE_GOLD_VARIANCE: i32 = 10;
/// `SunkenStatue.dive` damage (`shared.py:1638`, lose_hp(7)).
pub const SUNKEN_STATUE_DIVE_DAMAGE: i32 = 7;
pub const SUNKEN_STATUE_STREAM: &str = "SUNKEN_STATUE";

fn sunken_statue_rolled_gold(state: &RunState) -> i32 {
    let mut rng = state.rng.named(SUNKEN_STATUE_STREAM);
    SUNKEN_STATUE_DIVE_GOLD
        + rng.next_int(-SUNKEN_STATUE_GOLD_VARIANCE, SUNKEN_STATUE_GOLD_VARIANCE)
}

fn sunken_statue_grab_sword(state: &mut RunState) -> EventOutcome {
    state.grant_event_relic(RelicId::SwordOfStone);
    EventOutcome::finished("Gained Sword of Stone relic.")
}

fn sunken_statue_dive(state: &mut RunState) -> EventOutcome {
    let gold = sunken_statue_rolled_gold(state);
    state.gain_gold(gold);
    let lost = state.lose_hp(SUNKEN_STATUE_DIVE_DAMAGE);
    EventOutcome::finished(format!("Gained {gold} gold, took {lost} damage."))
}

const SUNKEN_STATUE_OPTIONS: &[EventOptionSpec] = &[
    EventOptionSpec {
        option_id: "grab_sword",
        loc_key: "SUNKEN_STATUE.pages.INITIAL.options.GRAB_SWORD",
        default_label: "Grab the Sword",
        default_description: "Gain Sword of Stone relic.",
        default_vars: &[("Relic", EventVarSpec::Text("Sword of Stone"))],
        vars_fn: None,
        title_vars_fn: None,
        handler: sunken_statue_grab_sword,
    },
    EventOptionSpec {
        option_id: "dive",
        loc_key: "SUNKEN_STATUE.pages.INITIAL.options.DIVE_INTO_WATER",
        default_label: "Dive Into Water",
        default_description: "Gain ~111 gold, take 7 damage.",
        default_vars: &[(
            "HpLoss",
            EventVarSpec::Int(SUNKEN_STATUE_DIVE_DAMAGE as i64),
        )],
        vars_fn: Some(|s| vec![("Gold", sunken_statue_rolled_gold(s).into())]),
        title_vars_fn: None,
        handler: sunken_statue_dive,
    },
];

pub const SUNKEN_STATUE: EventSpec = EventSpec {
    id: EventId::SunkenStatue,
    python_name: "SunkenStatue",
    is_allowed: always_allowed,
    generate_options: default_option_info_from_spec,
    options: SUNKEN_STATUE_OPTIONS,
};

// ── SunkenTreasury ───────────────────────────────────────────────────

/// `SunkenTreasury.first_chest` gold (`shared.py:1658`, 60 ±8).
pub const SUNKEN_TREASURY_SMALL_GOLD: i32 = 60;
/// `SunkenTreasury.second_chest` gold (`shared.py:1659`, 333 ±30).
pub const SUNKEN_TREASURY_LARGE_GOLD: i32 = 333;

fn sunken_treasury_golds(state: &RunState) -> (i32, i32) {
    let mut rng = state.rng.named("SUNKEN_TREASURY");
    let small = SUNKEN_TREASURY_SMALL_GOLD + rng.next_int_exclusive(0, 16) - 8;
    let large = SUNKEN_TREASURY_LARGE_GOLD + rng.next_int_exclusive(0, 61) - 30;
    (small, large)
}

fn sunken_treasury_first_chest(state: &mut RunState) -> EventOutcome {
    let gold = if state.sls2_real_mode { sunken_treasury_golds(state).0 } else { SUNKEN_TREASURY_SMALL_GOLD };
    state.gain_gold(gold);
    EventOutcome::finished(format!("Gained {gold} gold."))
}

fn sunken_treasury_second_chest(state: &mut RunState) -> EventOutcome {
    let gold = if state.sls2_real_mode { sunken_treasury_golds(state).1 } else { SUNKEN_TREASURY_LARGE_GOLD };
    state.gain_gold(gold);
    if let Some(curse) = card_pod_from_id(CardId::Greed, false) {
        state.add_card_to_deck_with_hooks(curse, sts2_core::relic_effects::AddSource::EventGain);
    }
    EventOutcome::finished(format!(
        "Gained {SUNKEN_TREASURY_LARGE_GOLD} gold, gained a Greed curse."
    ))
}

const SUNKEN_TREASURY_OPTIONS: &[EventOptionSpec] = &[
    EventOptionSpec {
        option_id: "first_chest",
        loc_key: "SUNKEN_TREASURY.pages.INITIAL.options.FIRST_CHEST",
        default_label: "Small Chest",
        default_description: "Gain ~60 gold.",
        default_vars: &[(
            "SmallChestGold",
            EventVarSpec::Int(SUNKEN_TREASURY_SMALL_GOLD as i64),
        )],
        vars_fn: None,
        title_vars_fn: None,
        handler: sunken_treasury_first_chest,
    },
    EventOptionSpec {
        option_id: "second_chest",
        loc_key: "SUNKEN_TREASURY.pages.INITIAL.options.SECOND_CHEST",
        default_label: "Large Chest",
        default_description: "Gain ~333 gold + Greed curse.",
        default_vars: &[(
            "LargeChestGold",
            EventVarSpec::Int(SUNKEN_TREASURY_LARGE_GOLD as i64),
        )],
        vars_fn: None,
        title_vars_fn: None,
        handler: sunken_treasury_second_chest,
    },
];

pub const SUNKEN_TREASURY: EventSpec = EventSpec {
    id: EventId::SunkenTreasury,
    python_name: "SunkenTreasury",
    is_allowed: always_allowed,
    generate_options: default_option_info_from_spec,
    options: SUNKEN_TREASURY_OPTIONS,
};

// ── TabletOfTruth ────────────────────────────────────────────────────

/// `TabletOfTruth.smash` heal (`shared.py:1715`, heal(20)).
pub const TABLET_OF_TRUTH_SMASH_HEAL: i32 = 20;
/// First-step decipher cost (`shared.py:1699`, _DECIPHER_COSTS[0] = 3).
pub const TABLET_OF_TRUTH_FIRST_DECIPHER_COST: i32 = 3;
pub const TABLET_OF_TRUTH_STREAM: &str = "TABLET_OF_TRUTH";

fn tablet_of_truth_smash(state: &mut RunState) -> EventOutcome {
    let healed = state.heal(TABLET_OF_TRUTH_SMASH_HEAL);
    EventOutcome::finished(format!("Smashed tablet, healed {healed} HP."))
}

pub const TABLET_OF_TRUTH_MAX_DECIPHERS: u8 = 5;

const TABLET_OF_TRUTH_DECIPHER_COSTS: [i32; 4] = [TABLET_OF_TRUTH_FIRST_DECIPHER_COST, 6, 12, 24];

const TABLET_OF_TRUTH_DECIPHER_KEYS: [&str; TABLET_OF_TRUTH_MAX_DECIPHERS as usize] = [
    "TABLET_OF_TRUTH.pages.INITIAL.options.DECIPHER_1",
    "TABLET_OF_TRUTH.pages.DECIPHER_1.options.DECIPHER",
    "TABLET_OF_TRUTH.pages.DECIPHER_2.options.DECIPHER",
    "TABLET_OF_TRUTH.pages.DECIPHER_3.options.DECIPHER",
    "TABLET_OF_TRUTH.pages.DECIPHER_4.options.DECIPHER",
];

#[must_use]
pub fn tablet_of_truth_decipher_cost(state: &RunState) -> i32 {
    match TABLET_OF_TRUTH_DECIPHER_COSTS.get(state.event_state.page as usize) {
        Some(&fixed) => fixed,
        None => state.max_hp - 1,
    }
}

fn tablet_of_truth_decipher(state: &mut RunState) -> EventOutcome {
    let count = state.event_state.page;
    let cost = tablet_of_truth_decipher_cost(state);
    state.event_state.page = count.saturating_add(1);

    if cost >= state.max_hp {
        let to_lose = state.max_hp - 1;
        state.lose_max_hp(to_lose);
        state.current_hp = 0;
        return EventOutcome::finished(format!(
            "Deciphered the tablet at {cost} Max HP — it took everything."
        ));
    }
    state.lose_max_hp(cost);

    let version = state.game_version;
    let upgraded = if count + 1 == TABLET_OF_TRUTH_MAX_DECIPHERS {
        state
            .master_deck
            .iter_mut()
            .filter(|c| c.is_upgradable())
            .fold(0usize, |n, c| n + usize::from(c.upgrade_for(version)))
    } else {
        let candidates: Vec<usize> = state
            .master_deck
            .iter()
            .enumerate()
            .filter_map(|(i, c)| c.is_upgradable().then_some(i))
            .collect();
        if candidates.is_empty() {
            0
        } else {
            let mut rng = state
                .event_state
                .rng
                .take()
                .unwrap_or_else(|| state.rng.named(TABLET_OF_TRUTH_STREAM));
            let j = rng.next_int_exclusive(0, candidates.len() as i32) as usize;
            state.event_state.rng = Some(rng);
            usize::from(state.master_deck[candidates[j]].upgrade_for(version))
        }
    };

    let finished = state.event_state.page >= TABLET_OF_TRUTH_MAX_DECIPHERS;
    EventOutcome {
        finished,
        description: format!("Lost {cost} Max HP, upgraded {upgraded} card(s)."),
        effects: Vec::new(),
    }
}

fn tablet_of_truth_give_up(_state: &mut RunState) -> EventOutcome {
    EventOutcome::finished("Left the tablet unfinished.")
}

fn tablet_of_truth_options(state: &RunState, spec: &EventSpec) -> Vec<EventOptionInfo> {
    let page = state.event_state.page;
    let cost = tablet_of_truth_decipher_cost(state);
    let last = usize::from(page) + 1 == TABLET_OF_TRUTH_MAX_DECIPHERS as usize;
    let decipher = EventOptionInfo {
        option_id: "decipher",
        loc_key: TABLET_OF_TRUTH_DECIPHER_KEYS
            [(page as usize).min(TABLET_OF_TRUTH_DECIPHER_KEYS.len() - 1)],
        label: "Decipher".to_string(),
        description: if last {
            format!("Lose {cost} Max HP, upgrade every card.")
        } else {
            format!("Lose {cost} Max HP, upgrade a card.")
        },
        enabled: true,
        vars: vec![("DecipherMaxHpLoss", sts2_core::EventVar::Int(cost.into()))],
        title_vars: Vec::new(),
    };
    let second = if page == 0 {
        default_option_info_from_spec(state, spec)
            .into_iter()
            .find(|o| o.option_id == "smash")
    } else {
        default_option_info_from_spec(state, spec)
            .into_iter()
            .find(|o| o.option_id == "give_up")
    };
    let mut out = vec![decipher];
    out.extend(second);
    out
}

const TABLET_OF_TRUTH_OPTIONS: &[EventOptionSpec] = &[
    EventOptionSpec {
        option_id: "decipher",
        loc_key: "TABLET_OF_TRUTH.pages.INITIAL.options.DECIPHER_1",
        default_label: "Decipher",
        default_description: "Lose 3 Max HP, upgrade a card.",
        default_vars: &[(
            "DecipherMaxHpLoss",
            EventVarSpec::Int(TABLET_OF_TRUTH_FIRST_DECIPHER_COST as i64),
        )],
        vars_fn: None,
        title_vars_fn: None,
        handler: tablet_of_truth_decipher,
    },
    EventOptionSpec {
        option_id: "smash",
        loc_key: "TABLET_OF_TRUTH.pages.INITIAL.options.SMASH",
        default_label: "Smash",
        default_description: "Heal 20 HP.",
        default_vars: &[(
            "SmashHPGain",
            EventVarSpec::Int(TABLET_OF_TRUTH_SMASH_HEAL as i64),
        )],
        vars_fn: None,
        title_vars_fn: None,
        handler: tablet_of_truth_smash,
    },
    EventOptionSpec {
        option_id: "give_up",
        loc_key: "TABLET_OF_TRUTH.pages.DECIPHER.options.GIVE_UP",
        default_label: "Give Up",
        default_description: "Walk away.",
        default_vars: &[],
        vars_fn: None,
        title_vars_fn: None,
        handler: tablet_of_truth_give_up,
    },
];

pub const TABLET_OF_TRUTH: EventSpec = EventSpec {
    id: EventId::TabletOfTruth,
    python_name: "TabletOfTruth",
    is_allowed: always_allowed,
    generate_options: tablet_of_truth_options,
    options: TABLET_OF_TRUTH_OPTIONS,
};

// ── Tanx ─────────────────────────────────────────────────────────────

/// Default Tanx weapon-relic picks (`shared.py:1774-1789`). Python
/// rolls 3 from a 9-relic pool via `rng.up_front`; pinned to first 3
/// alphabetical until `RunState.rng` lands (sub-bead `6ynt.4.rng`).
pub const TANX_WEAPON_1: RelicId = RelicId::Claws;
pub const TANX_WEAPON_2: RelicId = RelicId::Crossbow;
pub const TANX_WEAPON_3: RelicId = RelicId::IronClub;

fn tanx_weapon_1(state: &mut RunState) -> EventOutcome {
    state.offer_relic_rewards(TANX_WEAPON_1, 1);
    EventOutcome::finished("Obtained a weapon relic from Tanx.")
}

fn tanx_weapon_2(state: &mut RunState) -> EventOutcome {
    state.offer_relic_rewards(TANX_WEAPON_2, 1);
    EventOutcome::finished("Obtained a weapon relic from Tanx.")
}

fn tanx_weapon_3(state: &mut RunState) -> EventOutcome {
    state.offer_relic_rewards(TANX_WEAPON_3, 1);
    EventOutcome::finished("Obtained a weapon relic from Tanx.")
}

const TANX_OPTIONS: &[EventOptionSpec] = &[
    EventOptionSpec {
        option_id: "weapon_1",
        loc_key: "",
        default_label: "Claws",
        default_description: "Gain a weapon relic.",
        default_vars: &[],
        vars_fn: None,
        title_vars_fn: None,
        handler: tanx_weapon_1,
    },
    EventOptionSpec {
        option_id: "weapon_2",
        loc_key: "",
        default_label: "Crossbow",
        default_description: "Gain a weapon relic.",
        default_vars: &[],
        vars_fn: None,
        title_vars_fn: None,
        handler: tanx_weapon_2,
    },
    EventOptionSpec {
        option_id: "weapon_3",
        loc_key: "",
        default_label: "Iron Club",
        default_description: "Gain a weapon relic.",
        default_vars: &[],
        vars_fn: None,
        title_vars_fn: None,
        handler: tanx_weapon_3,
    },
];

pub const TANX: EventSpec = EventSpec {
    id: EventId::Tanx,
    python_name: "Tanx",
    is_allowed: always_allowed,
    generate_options: default_option_info_from_spec,
    options: TANX_OPTIONS,
};

// ── Tezcatara ────────────────────────────────────────────────────────

pub const TEZCATARA_COMFORT_1: RelicId = RelicId::NutritiousSoup;
pub const TEZCATARA_COMFORT_1_NO_SOUP: RelicId = RelicId::VeryHotCocoa;
pub const TEZCATARA_COMFORT_2: RelicId = RelicId::BiiigHug;
pub const TEZCATARA_COMFORT_3: RelicId = RelicId::GoldenCompass;

#[must_use]
pub fn tezcatara_deck_has_basic_strike(state: &RunState) -> bool {
    use sts2_core::cards::CardTag;
    let rank = sts2_core::lookup_card_rarity_rank();
    state.master_deck.iter().any(|c| {
        c.has_tag(CardTag::Strike) && rank.is_none_or(|f| f(c.card_id, state.game_version) == 1)
    })
}

/// Tezcatara option list: pool-1 label reflects whether `NutritiousSoup` is
/// offered (deck has a basic Strike) or the pool falls back to `VeryHotCocoa`.
fn tezcatara_generate_options(state: &RunState, _spec: &EventSpec) -> Vec<EventOptionInfo> {
    let soup = tezcatara_deck_has_basic_strike(state);
    vec![
        EventOptionInfo {
            option_id: "comfort_1",
            loc_key: "",
            vars: Vec::new(),
            title_vars: Vec::new(),
            label: if soup {
                "Nutritious Soup"
            } else {
                "Very Hot Cocoa"
            }
            .to_string(),
            description: "Gain a comfort relic.".to_string(),
            enabled: true,
        },
        EventOptionInfo {
            option_id: "comfort_2",
            loc_key: "",
            vars: Vec::new(),
            title_vars: Vec::new(),
            label: "Biiig Hug".to_string(),
            description: "Gain a comfort relic.".to_string(),
            enabled: true,
        },
        EventOptionInfo {
            option_id: "comfort_3",
            loc_key: "",
            vars: Vec::new(),
            title_vars: Vec::new(),
            label: "Golden Compass".to_string(),
            description: "Gain a comfort relic.".to_string(),
            enabled: true,
        },
    ]
}

fn tezcatara_comfort_1(state: &mut RunState) -> EventOutcome {
    let relic = if tezcatara_deck_has_basic_strike(state) {
        TEZCATARA_COMFORT_1
    } else {
        TEZCATARA_COMFORT_1_NO_SOUP
    };
    state.offer_relic_rewards(relic, 1);
    EventOutcome::finished("Obtained a relic from Tezcatara.")
}

fn tezcatara_comfort_2(state: &mut RunState) -> EventOutcome {
    state.offer_relic_rewards(TEZCATARA_COMFORT_2, 1);
    EventOutcome::finished("Obtained a relic from Tezcatara.")
}

fn tezcatara_comfort_3(state: &mut RunState) -> EventOutcome {
    state.offer_relic_rewards(TEZCATARA_COMFORT_3, 1);
    EventOutcome::finished("Obtained a relic from Tezcatara.")
}

const TEZCATARA_OPTIONS: &[EventOptionSpec] = &[
    EventOptionSpec {
        option_id: "comfort_1",
        loc_key: "",
        default_label: "Nutritious Soup",
        default_description: "Gain a comfort relic.",
        default_vars: &[],
        vars_fn: None,
        title_vars_fn: None,
        handler: tezcatara_comfort_1,
    },
    EventOptionSpec {
        option_id: "comfort_2",
        loc_key: "",
        default_label: "Biiig Hug",
        default_description: "Gain a comfort relic.",
        default_vars: &[],
        vars_fn: None,
        title_vars_fn: None,
        handler: tezcatara_comfort_2,
    },
    EventOptionSpec {
        option_id: "comfort_3",
        loc_key: "",
        default_label: "Golden Compass",
        default_description: "Gain a comfort relic.",
        default_vars: &[],
        vars_fn: None,
        title_vars_fn: None,
        handler: tezcatara_comfort_3,
    },
];

pub const TEZCATARA: EventSpec = EventSpec {
    id: EventId::Tezcatara,
    python_name: "Tezcatara",
    is_allowed: always_allowed,
    generate_options: tezcatara_generate_options,
    options: TEZCATARA_OPTIONS,
};

// ── TheLanternKey ────────────────────────────────────────────────────

/// `TheLanternKey.return_key` gold (`shared.py:1865`, gain_gold(100)).
pub const THE_LANTERN_KEY_RETURN_GOLD: i32 = 100;

fn the_lantern_key_return_key(state: &mut RunState) -> EventOutcome {
    state.gain_gold(THE_LANTERN_KEY_RETURN_GOLD);
    EventOutcome::finished(format!("Gained {THE_LANTERN_KEY_RETURN_GOLD} gold."))
}

fn the_lantern_key_keep_key(state: &mut RunState) -> EventOutcome {
    state.event_state.page = 1;
    EventOutcome {
        finished: false,
        description: "You pocket the key. A knight steps from the shadows.".to_string(),
        effects: Vec::new(),
    }
}

fn the_lantern_key_fight(state: &mut RunState) -> EventOutcome {
    state.event_combat = Some(EventCombatRequest::no_resume(
        EventEncounter::MysteriousKnight,
        EventId::TheLanternKey,
        vec![Reward::Card(CardReward::from_options(vec![
            CardId::LanternKey,
        ]))],
    ));
    EventOutcome {
        finished: false,
        description: "A knight steps from the shadows. Fight!".to_string(),
        effects: Vec::new(),
    }
}

const THE_LANTERN_KEY_PAGE0_OPTIONS: usize = 2;

/// Multi-page presenter: page 0 = the two initial options; page 1 = the single
/// `Fight` follow-up opened by [`the_lantern_key_keep_key`].
fn the_lantern_key_generate_options(state: &RunState, spec: &EventSpec) -> Vec<EventOptionInfo> {
    if state.event_state.page == 1 {
        return vec![EventOptionInfo {
            option_id: "fight",
            loc_key: "THE_LANTERN_KEY.pages.KEEP_THE_KEY.options.FIGHT",
            vars: Vec::new(),
            title_vars: Vec::new(),
            label: "Fight".to_string(),
            description: "Fight the knight for the Lantern Key.".to_string(),
            enabled: true,
        }];
    }
    spec.options[..THE_LANTERN_KEY_PAGE0_OPTIONS]
        .iter()
        .map(|opt| EventOptionInfo {
            option_id: opt.option_id,
            loc_key: opt.loc_key,
            vars: Vec::new(),
            title_vars: Vec::new(),
            label: opt.default_label.to_string(),
            description: opt.default_description.to_string(),
            enabled: true,
        })
        .collect()
}

const THE_LANTERN_KEY_OPTIONS: &[EventOptionSpec] = &[
    EventOptionSpec {
        option_id: "return_key",
        loc_key: "THE_LANTERN_KEY.pages.INITIAL.options.RETURN_THE_KEY",
        default_label: "Return the Key",
        default_description: "Gain 100 gold.",
        default_vars: &[(
            "Gold",
            EventVarSpec::Int(THE_LANTERN_KEY_RETURN_GOLD as i64),
        )],
        vars_fn: None,
        title_vars_fn: None,
        handler: the_lantern_key_return_key,
    },
    EventOptionSpec {
        option_id: "keep_key",
        loc_key: "THE_LANTERN_KEY.pages.INITIAL.options.KEEP_THE_KEY",
        default_label: "Keep the Key",
        default_description: "Fight for Lantern Key card.",
        default_vars: &[],
        vars_fn: None,
        title_vars_fn: None,
        handler: the_lantern_key_keep_key,
    },
    // ── page 1: the Fight follow-up ──
    EventOptionSpec {
        option_id: "fight",
        loc_key: "THE_LANTERN_KEY.pages.KEEP_THE_KEY.options.FIGHT",
        default_label: "Fight",
        default_description: "Fight the knight for the Lantern Key.",
        default_vars: &[],
        vars_fn: None,
        title_vars_fn: None,
        handler: the_lantern_key_fight,
    },
];

pub const THE_LANTERN_KEY: EventSpec = EventSpec {
    id: EventId::TheLanternKey,
    python_name: "TheLanternKey",
    is_allowed: always_allowed,
    generate_options: the_lantern_key_generate_options,
    options: THE_LANTERN_KEY_OPTIONS,
};

// ── ThisOrThat ───────────────────────────────────────────────────────

/// `ThisOrThat.plain` damage (`shared.py:1906`, lose_hp(6)).
pub const THIS_OR_THAT_PLAIN_DAMAGE: i32 = 6;
/// `ThisOrThat.plain` gold (`shared.py:1895`, rng_int(41,69)).
/// Pinned to midpoint 55 until `RunState.rng` lands.
pub const THIS_OR_THAT_PLAIN_GOLD: i32 = 55;

fn this_or_that_gold(state: &RunState) -> i32 {
    let mut rng = state.rng.named("THIS_OR_THAT");
    rng.next_int_exclusive(41, 69)
}

fn this_or_that_plain(state: &mut RunState) -> EventOutcome {
    let lost = state.lose_hp(THIS_OR_THAT_PLAIN_DAMAGE);
    let gold = this_or_that_gold(state);
    state.gain_gold(gold);
    EventOutcome::finished(format!("Took {lost} damage, gained {gold} gold."))
}

fn this_or_that_ornate(state: &mut RunState) -> EventOutcome {
    let rarity = state.roll_reward_relic_rarity();
    let granted = state.pop_relic_from_grab_bag(rarity);
    if let Some(id) = granted {
        state.obtain_relic(id);
    }
    if let Some(curse) = crate::cards::spec_index::card_pod_from_id(CardId::Clumsy, false) {
        state.add_card_to_deck_with_hooks(curse, sts2_core::relic_effects::AddSource::EventGain);
    }
    EventOutcome::finished(format!(
        "Gained {} and a Clumsy curse.",
        granted.map_or("no relic (bag empty)", |id| id.to_python_name())
    ))
}

const THIS_OR_THAT_OPTIONS: &[EventOptionSpec] = &[
    EventOptionSpec {
        option_id: "plain",
        loc_key: "THIS_OR_THAT.pages.INITIAL.options.PLAIN",
        default_label: "Plain",
        default_description: "Take 6 damage, gain ~55 gold.",
        default_vars: &[(
            "HpLoss",
            EventVarSpec::Int(THIS_OR_THAT_PLAIN_DAMAGE as i64),
        )],
        vars_fn: Some(|s| vec![("Gold", this_or_that_gold(s).into())]),
        title_vars_fn: None,
        handler: this_or_that_plain,
    },
    EventOptionSpec {
        option_id: "ornate",
        loc_key: "THIS_OR_THAT.pages.INITIAL.options.ORNATE",
        default_label: "Ornate",
        default_description: "Gain a relic + Clumsy curse.",
        default_vars: &[("Curse", EventVarSpec::Text("Clumsy"))],
        vars_fn: None,
        title_vars_fn: None,
        handler: this_or_that_ornate,
    },
];

pub const THIS_OR_THAT: EventSpec = EventSpec {
    id: EventId::ThisOrThat,
    python_name: "ThisOrThat",
    is_allowed: always_allowed,
    generate_options: default_option_info_from_spec,
    options: THIS_OR_THAT_OPTIONS,
};


/// [`CardType`] → TinkerTime scratch code (Attack=0, Skill=1, Power=2), matching
/// `pack_tinker_time`'s mode indexing.
fn tt_type_code(t: CardType) -> i16 {
    match t {
        CardType::Skill => 1,
        CardType::Power => 2,
        _ => 0,
    }
}

fn tt_type_from_code(code: i16) -> CardType {
    match code {
        1 => CardType::Skill,
        2 => CardType::Power,
        _ => CardType::Attack,
    }
}

fn tt_riders_for(t: CardType) -> [TinkerTimeRider; 3] {
    match t {
        CardType::Attack => [
            TinkerTimeRider::Sapping,
            TinkerTimeRider::Violence,
            TinkerTimeRider::Choking,
        ],
        CardType::Skill => [
            TinkerTimeRider::Energized,
            TinkerTimeRider::Wisdom,
            TinkerTimeRider::Chaos,
        ],
        // Power (and any fallback).
        _ => [
            TinkerTimeRider::Expertise,
            TinkerTimeRider::Curious,
            TinkerTimeRider::Improvement,
        ],
    }
}

/// The card type a rider belongs to (inverse of [`tt_riders_for`]).
fn tt_rider_type(r: TinkerTimeRider) -> CardType {
    match r {
        TinkerTimeRider::Sapping | TinkerTimeRider::Violence | TinkerTimeRider::Choking => {
            CardType::Attack
        }
        TinkerTimeRider::Energized | TinkerTimeRider::Wisdom | TinkerTimeRider::Chaos => {
            CardType::Skill
        }
        // Power riders + the `None` fallback.
        _ => CardType::Power,
    }
}

/// `(option_id, loc_key, label)` for a card-type page option. The game names
/// these rows Weapon / Protector / Gadget, not Attack / Skill / Power — one
/// reason to render from `loc_key` rather than the label here.
fn tt_type_option(t: CardType) -> (&'static str, &'static str, &'static str) {
    match t {
        CardType::Skill => (
            "skill",
            "TINKER_TIME.pages.CHOOSE_CARD_TYPE.options.SKILL",
            "Skill",
        ),
        CardType::Power => (
            "power",
            "TINKER_TIME.pages.CHOOSE_CARD_TYPE.options.POWER",
            "Power",
        ),
        _ => (
            "attack",
            "TINKER_TIME.pages.CHOOSE_CARD_TYPE.options.ATTACK",
            "Attack",
        ),
    }
}

/// `(option_id, loc_key, label)` for a rider page option. `None` is the
/// no-rider fallback and has no row of its own.
fn tt_rider_option(r: TinkerTimeRider) -> (&'static str, &'static str, &'static str) {
    match r {
        TinkerTimeRider::Sapping => (
            "sapping",
            "TINKER_TIME.pages.CHOOSE_RIDER.options.SAPPING",
            "Sapping",
        ),
        TinkerTimeRider::Violence => (
            "violence",
            "TINKER_TIME.pages.CHOOSE_RIDER.options.VIOLENCE",
            "Violence",
        ),
        TinkerTimeRider::Choking => (
            "choking",
            "TINKER_TIME.pages.CHOOSE_RIDER.options.CHOKING",
            "Choking",
        ),
        TinkerTimeRider::Energized => (
            "energized",
            "TINKER_TIME.pages.CHOOSE_RIDER.options.ENERGIZED",
            "Energized",
        ),
        TinkerTimeRider::Wisdom => (
            "wisdom",
            "TINKER_TIME.pages.CHOOSE_RIDER.options.WISDOM",
            "Wisdom",
        ),
        TinkerTimeRider::Chaos => (
            "chaos",
            "TINKER_TIME.pages.CHOOSE_RIDER.options.CHAOS",
            "Chaos",
        ),
        TinkerTimeRider::Expertise => (
            "expertise",
            "TINKER_TIME.pages.CHOOSE_RIDER.options.EXPERTISE",
            "Expertise",
        ),
        TinkerTimeRider::Curious => (
            "curious",
            "TINKER_TIME.pages.CHOOSE_RIDER.options.CURIOUS",
            "Curious",
        ),
        TinkerTimeRider::Improvement => (
            "improvement",
            "TINKER_TIME.pages.CHOOSE_RIDER.options.IMPROVEMENT",
            "Improvement",
        ),
        TinkerTimeRider::None => ("none", "", "None"),
    }
}

fn tt_option(
    option_id: &'static str,
    loc_key: &'static str,
    label: &str,
    description: &str,
) -> EventOptionInfo {
    EventOptionInfo {
        option_id,
        loc_key,
        vars: Vec::new(),
        title_vars: Vec::new(),
        label: label.to_string(),
        description: description.to_string(),
        enabled: true,
    }
}

/// Multi-page presenter: renders the current page's option list from
/// `event_state.page` + `event_state.scratch`.
fn tinker_time_generate_options(state: &RunState, _spec: &EventSpec) -> Vec<EventOptionInfo> {
    match state.event_state.page {
        1 => state
            .event_state
            .scratch
            .iter()
            .map(|&code| {
                let (id, loc_key, label) = tt_type_option(tt_type_from_code(code));
                tt_option(
                    id,
                    loc_key,
                    label,
                    "Create a Mad Science card of this type.",
                )
            })
            .collect(),
        2 => state
            .event_state
            .scratch
            .iter()
            .map(|&code| {
                let (id, loc_key, label) = tt_rider_option(TinkerTimeRider::from_u8(code as u8));
                tt_option(id, loc_key, label, "Attach this rider effect.")
            })
            .collect(),
        // Page 0 (and any unexpected cursor) → the single initial option.
        _ => vec![tt_option(
            "choose_card_type",
            "TINKER_TIME.pages.INITIAL.options.CHOOSE_CARD_TYPE",
            "Tinker",
            "Choose the base type for Mad Science.",
        )],
    }
}

fn tinker_time_not_finished(description: &str) -> EventOutcome {
    EventOutcome {
        finished: false,
        description: description.to_string(),
        effects: Vec::new(),
    }
}

fn tinker_time_take_rng(state: &mut RunState) -> Rng {
    state.event_state.rng.take().unwrap_or_else(|| {
        state.rng.named("TINKER_TIME")
    })
}

fn tinker_time_choose_card_type(state: &mut RunState) -> EventOutcome {
    let mut rng = tinker_time_take_rng(state);
    let mut types = [CardType::Attack, CardType::Skill, CardType::Power];
    rng.shuffle(&mut types);
    state.event_state.rng = Some(rng);
    state.event_state.scratch = vec![tt_type_code(types[0]), tt_type_code(types[1])];
    state.event_state.page = 1;
    tinker_time_not_finished("Pick the base card type.")
}

fn tinker_time_pick_type(state: &mut RunState, chosen: CardType) -> EventOutcome {
    let mut riders = tt_riders_for(chosen);
    let mut rng = tinker_time_take_rng(state);
    rng.shuffle(&mut riders);
    state.event_state.rng = Some(rng);
    state.event_state.scratch = vec![i16::from(riders[0].to_u8()), i16::from(riders[1].to_u8())];
    state.event_state.page = 2;
    tinker_time_not_finished("Pick the rider effect.")
}

fn tinker_time_pick_attack(state: &mut RunState) -> EventOutcome {
    tinker_time_pick_type(state, CardType::Attack)
}
fn tinker_time_pick_skill(state: &mut RunState) -> EventOutcome {
    tinker_time_pick_type(state, CardType::Skill)
}
fn tinker_time_pick_power(state: &mut RunState) -> EventOutcome {
    tinker_time_pick_type(state, CardType::Power)
}

/// CHOOSE_RIDER pick → create the moded MadScience card and add it to the deck.
/// The morph is packed into the card's `VarKey::Generic` slot via
/// [`set_mad_science_variant`]; because `master_deck` cards are cloned fresh
/// into each combat (run_bridge `enter_combat`) and never reset on the run
/// side, the variant is run-persistent across combats. Bead `sts2-rs-2guyj`.
fn tinker_time_grant(rider: TinkerTimeRider) -> EventOutcome {
    let mode = tt_rider_type(rider);
    let mut card = card_pod_from_id(CardId::MadScience, false)
        .expect("MadScience is registered in COLORLESS_SPECS");
    set_mad_science_variant(&mut card, mode, rider);
    EventOutcome::finished("Tinkered — created a Mad Science card.")
        .with_effects(vec![EventEffect::AddCardToDeck(card)])
}

fn tt_rider_sapping(_s: &mut RunState) -> EventOutcome {
    tinker_time_grant(TinkerTimeRider::Sapping)
}
fn tt_rider_violence(_s: &mut RunState) -> EventOutcome {
    tinker_time_grant(TinkerTimeRider::Violence)
}
fn tt_rider_choking(_s: &mut RunState) -> EventOutcome {
    tinker_time_grant(TinkerTimeRider::Choking)
}
fn tt_rider_energized(_s: &mut RunState) -> EventOutcome {
    tinker_time_grant(TinkerTimeRider::Energized)
}
fn tt_rider_wisdom(_s: &mut RunState) -> EventOutcome {
    tinker_time_grant(TinkerTimeRider::Wisdom)
}
fn tt_rider_chaos(_s: &mut RunState) -> EventOutcome {
    tinker_time_grant(TinkerTimeRider::Chaos)
}
fn tt_rider_expertise(_s: &mut RunState) -> EventOutcome {
    tinker_time_grant(TinkerTimeRider::Expertise)
}
fn tt_rider_curious(_s: &mut RunState) -> EventOutcome {
    tinker_time_grant(TinkerTimeRider::Curious)
}
fn tt_rider_improvement(_s: &mut RunState) -> EventOutcome {
    tinker_time_grant(TinkerTimeRider::Improvement)
}

/// Flat option table across ALL pages (the dispatcher keys `option_id` here;
/// [`tinker_time_generate_options`] decides which subset each page presents).
const TINKER_TIME_OPTIONS: &[EventOptionSpec] = &[
    EventOptionSpec {
        option_id: "choose_card_type",
        loc_key: "TINKER_TIME.pages.INITIAL.options.CHOOSE_CARD_TYPE",
        default_label: "Tinker",
        default_description: "Choose the base type for Mad Science.",
        default_vars: &[],
        vars_fn: None,
        title_vars_fn: None,
        handler: tinker_time_choose_card_type,
    },
    EventOptionSpec {
        option_id: "attack",
        loc_key: "TINKER_TIME.pages.CHOOSE_CARD_TYPE.options.ATTACK",
        default_label: "Attack",
        default_description: "Create an Attack.",
        default_vars: &[],
        vars_fn: None,
        title_vars_fn: None,
        handler: tinker_time_pick_attack,
    },
    EventOptionSpec {
        option_id: "skill",
        loc_key: "TINKER_TIME.pages.CHOOSE_CARD_TYPE.options.SKILL",
        default_label: "Skill",
        default_description: "Create a Skill.",
        default_vars: &[],
        vars_fn: None,
        title_vars_fn: None,
        handler: tinker_time_pick_skill,
    },
    EventOptionSpec {
        option_id: "power",
        loc_key: "TINKER_TIME.pages.CHOOSE_CARD_TYPE.options.POWER",
        default_label: "Power",
        default_description: "Create a Power.",
        default_vars: &[],
        vars_fn: None,
        title_vars_fn: None,
        handler: tinker_time_pick_power,
    },
    EventOptionSpec {
        option_id: "sapping",
        loc_key: "TINKER_TIME.pages.CHOOSE_RIDER.options.SAPPING",
        default_label: "Sapping",
        default_description: "Attach the Sapping rider.",
        default_vars: &[
            ("SappingWeak", EventVarSpec::Int(2)),
            ("SappingVulnerable", EventVarSpec::Int(2)),
        ],
        vars_fn: None,
        title_vars_fn: None,
        handler: tt_rider_sapping,
    },
    EventOptionSpec {
        option_id: "violence",
        loc_key: "TINKER_TIME.pages.CHOOSE_RIDER.options.VIOLENCE",
        default_label: "Violence",
        default_description: "Attach the Violence rider.",
        default_vars: &[],
        vars_fn: None,
        title_vars_fn: None,
        handler: tt_rider_violence,
    },
    EventOptionSpec {
        option_id: "choking",
        loc_key: "TINKER_TIME.pages.CHOOSE_RIDER.options.CHOKING",
        default_label: "Choking",
        default_description: "Attach the Choking rider.",
        default_vars: &[("ChokingDamage", EventVarSpec::Int(6))],
        vars_fn: None,
        title_vars_fn: None,
        handler: tt_rider_choking,
    },
    EventOptionSpec {
        option_id: "energized",
        loc_key: "TINKER_TIME.pages.CHOOSE_RIDER.options.ENERGIZED",
        default_label: "Energized",
        default_description: "Attach the Energized rider.",
        default_vars: &[],
        vars_fn: None,
        title_vars_fn: None,
        handler: tt_rider_energized,
    },
    EventOptionSpec {
        option_id: "wisdom",
        loc_key: "TINKER_TIME.pages.CHOOSE_RIDER.options.WISDOM",
        default_label: "Wisdom",
        default_description: "Attach the Wisdom rider.",
        default_vars: &[("WisdomCards", EventVarSpec::Int(3))],
        vars_fn: None,
        title_vars_fn: None,
        handler: tt_rider_wisdom,
    },
    EventOptionSpec {
        option_id: "chaos",
        loc_key: "TINKER_TIME.pages.CHOOSE_RIDER.options.CHAOS",
        default_label: "Chaos",
        default_description: "Attach the Chaos rider.",
        default_vars: &[],
        vars_fn: None,
        title_vars_fn: None,
        handler: tt_rider_chaos,
    },
    EventOptionSpec {
        option_id: "expertise",
        loc_key: "TINKER_TIME.pages.CHOOSE_RIDER.options.EXPERTISE",
        default_label: "Expertise",
        default_description: "Attach the Expertise rider.",
        default_vars: &[
            ("ExpertiseStrength", EventVarSpec::Int(2)),
            ("ExpertiseDexterity", EventVarSpec::Int(2)),
        ],
        vars_fn: None,
        title_vars_fn: None,
        handler: tt_rider_expertise,
    },
    EventOptionSpec {
        option_id: "curious",
        loc_key: "TINKER_TIME.pages.CHOOSE_RIDER.options.CURIOUS",
        default_label: "Curious",
        default_description: "Attach the Curious rider.",
        default_vars: &[("CuriousReduction", EventVarSpec::Int(1))],
        vars_fn: None,
        title_vars_fn: None,
        handler: tt_rider_curious,
    },
    EventOptionSpec {
        option_id: "improvement",
        loc_key: "TINKER_TIME.pages.CHOOSE_RIDER.options.IMPROVEMENT",
        default_label: "Improvement",
        default_description: "Attach the Improvement rider.",
        default_vars: &[],
        vars_fn: None,
        title_vars_fn: None,
        handler: tt_rider_improvement,
    },
];

pub const TINKER_TIME: EventSpec = EventSpec {
    id: EventId::TinkerTime,
    python_name: "TinkerTime",
    is_allowed: always_allowed,
    generate_options: tinker_time_generate_options,
    options: TINKER_TIME_OPTIONS,
};

// ── Trial ────────────────────────────────────────────────────────────


const TRIAL_STREAM: &str = "TRIAL";
const TRIAL_PAGE_REJECTED: u8 = 1;
const TRIAL_PAGE_JUDGING: u8 = 2;

fn trial_not_finished(description: &str) -> EventOutcome {
    EventOutcome {
        finished: false,
        description: description.to_string(),
        effects: Vec::new(),
    }
}

fn trial_add_curse(state: &mut RunState, id: CardId) {
    if let Some(card) = card_pod_from_id(id, false) {
        state.add_card_to_deck_with_hooks(card, sts2_core::relic_effects::AddSource::EventGain);
    }
}

fn trial_accept(state: &mut RunState) -> EventOutcome {
    let mut rng = state.event_state.rng.take().unwrap_or_else(|| state.rng.named(TRIAL_STREAM));
    let kind = rng.next_int_exclusive(0, 3);
    state.event_state.rng = Some(rng);
    state.event_state.scratch = vec![i16::try_from(kind).unwrap_or(0)];
    state.event_state.page = TRIAL_PAGE_JUDGING;
    trial_not_finished("The trial begins.")
}

fn trial_reject(state: &mut RunState) -> EventOutcome {
    state.event_state.page = TRIAL_PAGE_REJECTED;
    trial_not_finished("Rejected the trial.")
}

fn trial_double_down(_state: &mut RunState) -> EventOutcome {
    trial_not_finished("Double down (abandon run) is not offered.")
}

/// MerchantGuilty：Regret，再两次 `PullNextRelicFromFront`（各在 Rewards 流抽一次稀有度）直接获得。
fn trial_merchant_guilty(state: &mut RunState) -> EventOutcome {
    trial_add_curse(state, CardId::Regret);
    for _ in 0..2 {
        let rarity = state.roll_reward_relic_rarity();
        if let Some(id) = state.pop_relic_from_grab_bag(rarity) {
            state.obtain_relic(id);
        }
    }
    EventOutcome::finished("Guilty: two relics and Regret.")
}

/// MerchantInnocent：Shame，再选 2 张牌升级。
fn trial_merchant_innocent(state: &mut RunState) -> EventOutcome {
    trial_add_curse(state, CardId::Shame);
    let upgradable = state.master_deck.iter().filter(|c| c.is_upgradable()).count();
    state.pending_deck_upgrades = state.pending_deck_upgrades.saturating_add(upgradable.min(2) as u32);
    EventOutcome::finished("Innocent: Shame, upgrade 2 cards.")
}

fn trial_noble_guilty(state: &mut RunState) -> EventOutcome {
    state.heal(10);
    EventOutcome::finished("Guilty: heal 10.")
}

fn trial_noble_innocent(state: &mut RunState) -> EventOutcome {
    trial_add_curse(state, CardId::Regret);
    state.gain_gold(300);
    EventOutcome::finished("Innocent: Regret and 300 gold.")
}

/// NondescriptGuilty：Doubt，再 `OfferCustom` 两份卡牌奖励（`ForNonCombatWithDefaultOdds`：基础稀有度、
/// 不抽升级判定），按顺序生成、各过一次卡牌奖励钩子。
fn trial_nondescript_guilty(state: &mut RunState) -> EventOutcome {
    trial_add_curse(state, CardId::Doubt);
    for _ in 0..2 {
        let cards = trial_card_reward_roll(state);
        let mut reward = CardReward::from_cards(&cards);
        // Driftwood rolls the same kind of cards again.
        reward.reroll = sts2_core::runstate::CardRewardReroll::EventBaseOdds;
        state.pending_rewards.push(Reward::Card(reward));
    }
    EventOutcome::finished("Guilty: Doubt and two card rewards.")
}

/// One of Trial's card rewards: three cards at base odds, without upgrades.
pub fn trial_card_reward_roll(state: &mut RunState) -> Vec<sts2_core::cards::Card> {
    let cards: Vec<sts2_core::cards::Card> = crate::cards::spec_index::roll_event_card_reward_options_no_upgrade(state, 3)
        .into_iter()
        .filter_map(|id| card_pod_from_id(id, false))
        .collect();
    state.offer_card_slate(cards, true)
}

fn trial_nondescript_innocent(state: &mut RunState) -> EventOutcome {
    trial_add_curse(state, CardId::Doubt);
    let used = state.event_state.rng.as_ref().map_or(1, |r| r.counter());
    for i in 0..2u32 {
        state.pending_deck_transforms.push(sts2_core::PendingDeckTransform {
            event_stream_roll: Some((TRIAL_STREAM, used + i)),
            ..Default::default()
        });
    }
    EventOutcome::finished("Innocent: Doubt, transform 2 cards.")
}

const TRIAL_OPTIONS: &[EventOptionSpec] = &[
    EventOptionSpec {
        option_id: "accept",
        loc_key: "TRIAL.pages.INITIAL.options.ACCEPT",
        default_label: "Accept the Trial",
        default_description: "Judge a defendant.",
        default_vars: &[],
        vars_fn: None,
        title_vars_fn: None,
        handler: trial_accept,
    },
    EventOptionSpec {
        option_id: "reject",
        loc_key: "TRIAL.pages.INITIAL.options.REJECT",
        default_label: "Reject",
        default_description: "Reconsider (or abandon run).",
        default_vars: &[],
        vars_fn: None,
        title_vars_fn: None,
        handler: trial_reject,
    },
    EventOptionSpec {
        option_id: "reject_accept",
        loc_key: "TRIAL.pages.REJECT.options.ACCEPT",
        default_label: "Accept the Trial",
        default_description: "Judge a defendant.",
        default_vars: &[],
        vars_fn: None,
        title_vars_fn: None,
        handler: trial_accept,
    },
    EventOptionSpec {
        option_id: "double_down",
        loc_key: "TRIAL.pages.REJECT.options.DOUBLE_DOWN",
        default_label: "Double Down",
        default_description: "Abandon the run.",
        default_vars: &[],
        vars_fn: None,
        title_vars_fn: None,
        handler: trial_double_down,
    },
    EventOptionSpec {
        option_id: "merchant_guilty",
        loc_key: "TRIAL.pages.MERCHANT.options.GUILTY",
        default_label: "Guilty",
        default_description: "Obtain 2 relics. Add Regret.",
        default_vars: &[],
        vars_fn: None,
        title_vars_fn: None,
        handler: trial_merchant_guilty,
    },
    EventOptionSpec {
        option_id: "merchant_innocent",
        loc_key: "TRIAL.pages.MERCHANT.options.INNOCENT",
        default_label: "Innocent",
        default_description: "Upgrade 2 cards. Add Shame.",
        default_vars: &[],
        vars_fn: None,
        title_vars_fn: None,
        handler: trial_merchant_innocent,
    },
    EventOptionSpec {
        option_id: "noble_guilty",
        loc_key: "TRIAL.pages.NOBLE.options.GUILTY",
        default_label: "Guilty",
        default_description: "Heal 10 HP.",
        default_vars: &[],
        vars_fn: None,
        title_vars_fn: None,
        handler: trial_noble_guilty,
    },
    EventOptionSpec {
        option_id: "noble_innocent",
        loc_key: "TRIAL.pages.NOBLE.options.INNOCENT",
        default_label: "Innocent",
        default_description: "Gain 300 gold. Add Regret.",
        default_vars: &[],
        vars_fn: None,
        title_vars_fn: None,
        handler: trial_noble_innocent,
    },
    EventOptionSpec {
        option_id: "nondescript_guilty",
        loc_key: "TRIAL.pages.NONDESCRIPT.options.GUILTY",
        default_label: "Guilty",
        default_description: "2 card rewards. Add Doubt.",
        default_vars: &[],
        vars_fn: None,
        title_vars_fn: None,
        handler: trial_nondescript_guilty,
    },
    EventOptionSpec {
        option_id: "nondescript_innocent",
        loc_key: "TRIAL.pages.NONDESCRIPT.options.INNOCENT",
        default_label: "Innocent",
        default_description: "Transform 2 cards. Add Doubt.",
        default_vars: &[],
        vars_fn: None,
        title_vars_fn: None,
        handler: trial_nondescript_innocent,
    },
];

fn trial_generate_options(state: &RunState, spec: &EventSpec) -> Vec<EventOptionInfo> {
    let ids: [&str; 2] = match state.event_state.page {
        TRIAL_PAGE_REJECTED => ["reject_accept", "double_down"],
        TRIAL_PAGE_JUDGING => match state.event_state.scratch.first().copied().unwrap_or(0) {
            0 => ["merchant_guilty", "merchant_innocent"],
            1 => ["noble_guilty", "noble_innocent"],
            _ => ["nondescript_guilty", "nondescript_innocent"],
        },
        _ => ["accept", "reject"],
    };
    let all = default_option_info_from_spec(state, spec);
    ids.iter().filter_map(|id| all.iter().find(|o| o.option_id == *id).cloned()).collect()
}

pub const TRIAL: EventSpec = EventSpec {
    id: EventId::Trial,
    python_name: "Trial",
    is_allowed: always_allowed,
    generate_options: trial_generate_options,
    options: TRIAL_OPTIONS,
};

// ── UnrestSite ───────────────────────────────────────────────────────

/// `UnrestSite.kill` max-HP loss (`shared.py:2269`, lose_max_hp(8)).
pub const UNREST_SITE_KILL_MAX_HP_LOSS: i32 = 8;

/// `UnrestSite.is_allowed` — `current_hp <= max_hp * 0.70`
/// (`shared.py:2247`). The percentage threshold uses integer math
/// (`max_hp * 70 / 100`) to avoid f64 in `const fn` context.
fn unrest_site_allowed(state: &RunState) -> bool {
    state.current_hp <= state.max_hp * 70 / 100
}

fn unrest_site_rest(state: &mut RunState) -> EventOutcome {
    let missing = state.max_hp - state.current_hp;
    let healed = state.heal(missing);
    if let Some(curse) = crate::cards::spec_index::card_pod_from_id(CardId::PoorSleep, false) {
        state.add_card_to_deck_with_hooks(curse, sts2_core::relic_effects::AddSource::EventGain);
    }
    EventOutcome::finished(format!("Healed {healed} HP, gained a Poor Sleep curse."))
}

fn unrest_site_kill(state: &mut RunState) -> EventOutcome {
    let lost = UNREST_SITE_KILL_MAX_HP_LOSS;
    state.max_hp = state.max_hp.saturating_sub(lost);
    if state.current_hp > state.max_hp {
        state.current_hp = state.max_hp;
    }
    let rarity = state.roll_reward_relic_rarity();
    let granted = state.pop_relic_from_grab_bag(rarity);
    if let Some(id) = granted {
        state.obtain_relic(id);
    }
    EventOutcome::finished(format!(
        "Lost {lost} Max HP, gained {}.",
        granted.map_or("no relic (bag empty)", |id| id.to_python_name())
    ))
}

const UNREST_SITE_OPTIONS: &[EventOptionSpec] = &[
    EventOptionSpec {
        option_id: "rest",
        loc_key: "UNREST_SITE.pages.INITIAL.options.REST",
        default_label: "Rest",
        default_description: "Heal to full, gain Poor Sleep curse.",
        default_vars: &[],
        vars_fn: None,
        title_vars_fn: None,
        handler: unrest_site_rest,
    },
    EventOptionSpec {
        option_id: "kill",
        loc_key: "UNREST_SITE.pages.INITIAL.options.KILL",
        default_label: "Kill",
        default_description: "Lose 8 Max HP, gain a relic.",
        default_vars: &[(
            "MaxHpLoss",
            EventVarSpec::Int(UNREST_SITE_KILL_MAX_HP_LOSS as i64),
        )],
        vars_fn: None,
        title_vars_fn: None,
        handler: unrest_site_kill,
    },
];

pub const UNREST_SITE: EventSpec = EventSpec {
    id: EventId::UnrestSite,
    python_name: "UnrestSite",
    is_allowed: unrest_site_allowed,
    generate_options: default_option_info_from_spec,
    options: UNREST_SITE_OPTIONS,
};

// ── Vakuu ────────────────────────────────────────────────────────────

/// Default Vakuu relic picks (`shared.py:2291-2293`). Pinned to first
/// alphabetical of each themed pool until `RunState.rng` lands.
pub const VAKUU_RELIC_1: RelicId = RelicId::BloodSoakedRose;
pub const VAKUU_RELIC_2: RelicId = RelicId::PreservedFog;
pub const VAKUU_RELIC_3: RelicId = RelicId::ChoicesParadox;

fn vakuu_relic_1(state: &mut RunState) -> EventOutcome {
    state.offer_relic_rewards(VAKUU_RELIC_1, 1);
    EventOutcome::finished("Obtained a relic from Vakuu.")
}

fn vakuu_relic_2(state: &mut RunState) -> EventOutcome {
    state.offer_relic_rewards(VAKUU_RELIC_2, 1);
    EventOutcome::finished("Obtained a relic from Vakuu.")
}

fn vakuu_relic_3(state: &mut RunState) -> EventOutcome {
    state.offer_relic_rewards(VAKUU_RELIC_3, 1);
    EventOutcome::finished("Obtained a relic from Vakuu.")
}

const VAKUU_OPTIONS: &[EventOptionSpec] = &[
    EventOptionSpec {
        option_id: "relic_1",
        loc_key: "",
        default_label: "Blood Soaked Rose",
        default_description: "Gain a relic.",
        default_vars: &[],
        vars_fn: None,
        title_vars_fn: None,
        handler: vakuu_relic_1,
    },
    EventOptionSpec {
        option_id: "relic_2",
        loc_key: "",
        default_label: "Preserved Fog",
        default_description: "Gain a relic.",
        default_vars: &[],
        vars_fn: None,
        title_vars_fn: None,
        handler: vakuu_relic_2,
    },
    EventOptionSpec {
        option_id: "relic_3",
        loc_key: "",
        default_label: "Choices Paradox",
        default_description: "Gain a relic.",
        default_vars: &[],
        vars_fn: None,
        title_vars_fn: None,
        handler: vakuu_relic_3,
    },
];

pub const VAKUU: EventSpec = EventSpec {
    id: EventId::Vakuu,
    python_name: "Vakuu",
    is_allowed: always_allowed,
    generate_options: default_option_info_from_spec,
    options: VAKUU_OPTIONS,
};

// ── Wellspring ───────────────────────────────────────────────────────

fn wellspring_bottle(state: &mut RunState) -> EventOutcome {
    let kind = crate::potions::all::roll_event_potion_full_pool(
        &mut state.rng.rewards,
        state.character_id,
    );
    if let Some(kind) = kind {
        if state.sls2_stage_rewards {
            state.pending_rewards.push(sts2_core::runstate::Reward::Potion(PotionReward::with_kind(kind)));
        } else {
            let _ = state.procure_potion(PotionReward::with_kind(kind));
        }
    }
    EventOutcome::finished("Gained a random potion.")
}

fn wellspring_bathe(state: &mut RunState) -> EventOutcome {
    use sts2_core::cards::CardId;
    let guilty = crate::cards::spec_index::card_pod_from_id(CardId::Guilty, false);
    if state.interactive_card_removal {
        // Surface a removal `card_select` (run loop offers RemoveDeckCard per
        // deck card while `pending_deck_removals > 0`); the deferred Guilty
        // lands once the pick completes.
        state.pending_deck_removals += 1;
        if let Some(card) = guilty {
            state.pending_post_removal_cards.push(card);
        }
    } else {
        // Parity-fuzz / headless auto mode: remove from the deck front + add the
        // Guilty immediately (matches the non-interactive `remove_cards_from_deck`
        // convention other events use).
        let _ = state.remove_cards_from_deck(1);
        if let Some(card) = guilty {
            state.add_card_to_deck_with_hooks(card, sts2_core::relic_effects::AddSource::EventGain);
        }
    }
    EventOutcome::finished("Bathed in the spring — removed a card and gained a Guilty curse.")
}

const WELLSPRING_OPTIONS: &[EventOptionSpec] = &[
    EventOptionSpec {
        option_id: "bottle",
        loc_key: "WELLSPRING.pages.INITIAL.options.BOTTLE",
        default_label: "Bottle",
        default_description: "Gain a random potion.",
        default_vars: &[],
        vars_fn: None,
        title_vars_fn: None,
        handler: wellspring_bottle,
    },
    EventOptionSpec {
        option_id: "bathe",
        loc_key: "WELLSPRING.pages.INITIAL.options.BATHE",
        default_label: "Bathe",
        default_description: "Remove 1 card, gain Guilty curse.",
        default_vars: &[("BatheCurses", EventVarSpec::Int(1))],
        vars_fn: None,
        title_vars_fn: None,
        handler: wellspring_bathe,
    },
];

pub const WELLSPRING: EventSpec = EventSpec {
    id: EventId::Wellspring,
    python_name: "Wellspring",
    is_allowed: always_allowed,
    generate_options: default_option_info_from_spec,
    options: WELLSPRING_OPTIONS,
};

// ── WoodCarvings ─────────────────────────────────────────────────────

fn wood_carvings_transform(
    state: &mut RunState,
    target_id: CardId,
    finished: &str,
) -> EventOutcome {
    let Some(target) = crate::cards::spec_index::card_pod_from_id(target_id, false) else {
        return EventOutcome::finished(finished.to_owned());
    };
    if state.interactive_card_transform {
        state
            .pending_deck_transforms
            .push(sts2_core::PendingDeckTransform {
                basic_only: true,
                fixed_target: Some(target),
                ..Default::default()
            });
    } else {
        let rank = sts2_core::lookup_card_rarity_rank();
        let version = state.game_version;
        let idx = state.master_deck.iter().position(|c| match rank {
            Some(f) => f(c.card_id, version) == 1,
            None => true,
        });
        if let Some(idx) = idx {
            state.master_deck.remove(idx);
            state.add_card_to_deck_with_hooks(
                target,
                sts2_core::relic_effects::AddSource::EventGain,
            );
        }
    }
    EventOutcome::finished(finished.to_owned())
}

fn wood_carvings_bird(state: &mut RunState) -> EventOutcome {
    wood_carvings_transform(state, CardId::Peck, "Transformed a Basic card into Peck.")
}

fn wood_carvings_snake(state: &mut RunState) -> EventOutcome {
    use sts2_core::cards::EnchantmentId;
    if state.interactive_card_transform {
        state
            .pending_deck_enchants
            .push(sts2_core::PendingDeckEnchant {
                enchantment: EnchantmentId::Slither,
                amount: 1,
                type_restriction: None,
                secondary_type: None,
            });
    } else {
        // Auto mode: enchant the first eligible card (mirror of
        // `RunManager::enchant_eligible_deck_indices`'s filter).
        use sts2_core::cards::CardType;
        if let Some(card) = state.master_deck.iter_mut().find(|c| {
            !matches!(c.card_type, CardType::Status | CardType::Curse)
                && c.enchantments.is_empty()
                && c.cost >= 0
        }) {
            card.enchantments.push((EnchantmentId::Slither, 1));
        }
    }
    EventOutcome::finished("Enchanted a card with Slither.")
}

fn wood_carvings_torus(state: &mut RunState) -> EventOutcome {
    wood_carvings_transform(
        state,
        CardId::ToricToughness,
        "Transformed a Basic card into Toric Toughness.",
    )
}

const WOOD_CARVINGS_OPTIONS: &[EventOptionSpec] = &[
    EventOptionSpec {
        option_id: "bird",
        loc_key: "WOOD_CARVINGS.pages.INITIAL.options.BIRD",
        default_label: "Bird",
        default_description: "Transform a Basic card into Peck.",
        default_vars: &[("BirdCard", EventVarSpec::Text("Peck"))],
        vars_fn: None,
        title_vars_fn: None,
        handler: wood_carvings_bird,
    },
    EventOptionSpec {
        option_id: "snake",
        loc_key: "WOOD_CARVINGS.pages.INITIAL.options.SNAKE",
        default_label: "Snake",
        default_description: "Enchant a card with Slither.",
        default_vars: &[("SnakeEnchantment", EventVarSpec::Text("Slither"))],
        vars_fn: None,
        title_vars_fn: None,
        handler: wood_carvings_snake,
    },
    EventOptionSpec {
        option_id: "torus",
        loc_key: "WOOD_CARVINGS.pages.INITIAL.options.TORUS",
        default_label: "Torus",
        default_description: "Transform a Basic card into Toric Toughness.",
        default_vars: &[("ToricCard", EventVarSpec::Text("Toric Toughness"))],
        vars_fn: None,
        title_vars_fn: None,
        handler: wood_carvings_torus,
    },
];

pub const WOOD_CARVINGS: EventSpec = EventSpec {
    id: EventId::WoodCarvings,
    python_name: "WoodCarvings",
    is_allowed: deck_has_basic_card,
    generate_options: default_option_info_from_spec,
    options: WOOD_CARVINGS_OPTIONS,
};

// ── ZenWeaver ────────────────────────────────────────────────────────

/// `ZenWeaver.is_allowed` — `gold >= 125` (`shared.py:2501`).
pub const ZEN_WEAVER_MIN_GOLD: i32 = 125;
/// `breathing` cost (`shared.py:2516`, lose_gold(50)).
pub const ZEN_WEAVER_BREATHING_COST: i32 = 50;
/// `emotional` cost (`shared.py:2536`, lose_gold(125)).
pub const ZEN_WEAVER_EMOTIONAL_COST: i32 = 125;
/// `acupuncture` cost (`shared.py:2566`, lose_gold(250)).
pub const ZEN_WEAVER_ACUPUNCTURE_COST: i32 = 250;

fn zen_weaver_allowed(state: &RunState) -> bool {
    state.gold >= ZEN_WEAVER_MIN_GOLD
}

fn zen_weaver_breathing(state: &mut RunState) -> EventOutcome {
    state.gold = state.gold.saturating_sub(ZEN_WEAVER_BREATHING_COST);
    for _ in 0..2 {
        if let Some(card) = card_pod_from_id(CardId::Enlightenment, false) {
            state.add_card_to_deck_with_hooks(card, sts2_core::relic_effects::AddSource::EventGain);
        }
    }
    EventOutcome::finished(format!(
        "Paid {ZEN_WEAVER_BREATHING_COST}g, gained 2 Enlightenment cards."
    ))
}

fn zen_weaver_emotional(state: &mut RunState) -> EventOutcome {
    if state.gold < ZEN_WEAVER_EMOTIONAL_COST {
        return EventOutcome::finished("Could not afford Emotional Awareness.");
    }
    zen_weaver_remove(state, 1);
    zen_weaver_pay(state, ZEN_WEAVER_EMOTIONAL_COST);
    EventOutcome::finished(format!(
        "Paid {ZEN_WEAVER_EMOTIONAL_COST}g, removed a card."
    ))
}

fn zen_weaver_acupuncture(state: &mut RunState) -> EventOutcome {
    if state.gold < ZEN_WEAVER_ACUPUNCTURE_COST {
        return EventOutcome::finished("Could not afford Arachnid Acupuncture.");
    }
    zen_weaver_remove(state, 2);
    zen_weaver_pay(state, ZEN_WEAVER_ACUPUNCTURE_COST);
    EventOutcome::finished(format!(
        "Paid {ZEN_WEAVER_ACUPUNCTURE_COST}g, removed 2 cards."
    ))
}

fn zen_weaver_pay(state: &mut RunState, cost: i32) {
    if state.interactive_card_removal {
        state.pending_post_removal_gold_loss += cost;
    } else {
        state.gold = state.gold.saturating_sub(cost);
    }
}

fn zen_weaver_remove(state: &mut RunState, count: u32) {
    if state.interactive_card_removal {
        state.pending_deck_removals += count;
    } else {
        let _ = state.remove_cards_from_deck(count as usize);
    }
}

/// The game locks an option the player cannot pay for (the event only
/// needs 125 gold to appear, Arachnid Acupuncture costs 250).
fn zen_weaver_options(state: &RunState, spec: &EventSpec) -> Vec<EventOptionInfo> {
    let mut options = default_option_info_from_spec(state, spec);
    for option in &mut options {
        let cost = match option.option_id {
            "breathing" => ZEN_WEAVER_BREATHING_COST,
            "emotional" => ZEN_WEAVER_EMOTIONAL_COST,
            _ => ZEN_WEAVER_ACUPUNCTURE_COST,
        };
        option.enabled = state.gold >= cost;
    }
    options
}

const ZEN_WEAVER_OPTIONS: &[EventOptionSpec] = &[
    EventOptionSpec {
        option_id: "breathing",
        loc_key: "ZEN_WEAVER.pages.INITIAL.options.BREATHING_TECHNIQUES",
        default_label: "Breathing Techniques",
        default_description: "Pay 50g, gain 2 Enlightenment cards.",
        default_vars: &[(
            "BreathingTechniquesCost",
            EventVarSpec::Int(ZEN_WEAVER_BREATHING_COST as i64),
        )],
        vars_fn: None,
        title_vars_fn: None,
        handler: zen_weaver_breathing,
    },
    EventOptionSpec {
        option_id: "emotional",
        loc_key: "ZEN_WEAVER.pages.INITIAL.options.EMOTIONAL_AWARENESS",
        default_label: "Emotional Awareness",
        default_description: "Pay 125g, remove 1 card.",
        default_vars: &[(
            "EmotionalAwarenessCost",
            EventVarSpec::Int(ZEN_WEAVER_EMOTIONAL_COST as i64),
        )],
        vars_fn: None,
        title_vars_fn: None,
        handler: zen_weaver_emotional,
    },
    EventOptionSpec {
        option_id: "acupuncture",
        loc_key: "ZEN_WEAVER.pages.INITIAL.options.ARACHNID_ACUPUNCTURE",
        default_label: "Arachnid Acupuncture",
        default_description: "Pay 250g, remove 2 cards.",
        default_vars: &[(
            "ArachnidAcupunctureCost",
            EventVarSpec::Int(ZEN_WEAVER_ACUPUNCTURE_COST as i64),
        )],
        vars_fn: None,
        title_vars_fn: None,
        handler: zen_weaver_acupuncture,
    },
];

pub const ZEN_WEAVER: EventSpec = EventSpec {
    id: EventId::ZenWeaver,
    python_name: "ZenWeaver",
    is_allowed: zen_weaver_allowed,
    generate_options: zen_weaver_options,
    options: ZEN_WEAVER_OPTIONS,
};

#[cfg(test)]
mod tests {
    use super::*;

    fn fresh_state() -> RunState {
        RunState::new()
    }

    #[test]
    fn self_help_nimble_requires_block_gaining_skill() {
        crate::cards::dispatch::ensure_installed();
        use sts2_core::cards::{CardId, CardType, EnchantmentId};
        let defend = crate::cards::spec_index::card_pod_from_id(CardId::DefendIronclad, false)
            .expect("Defend registered");
        let trance = crate::cards::spec_index::card_pod_from_id(CardId::BattleTrance, false)
            .expect("Battle Trance registered");
        assert!(self_help_card_eligible(
            sts2_core::GameVersion::V0_107_1,
            &defend,
            CardType::Skill,
            EnchantmentId::Nimble
        ));
        assert!(!self_help_card_eligible(
            sts2_core::GameVersion::V0_107_1,
            &trance,
            CardType::Skill,
            EnchantmentId::Nimble
        ));
    }

    #[test]
    fn this_or_that_is_allowed_in_act_1_with_no_gold() {
        let mut rs = fresh_state();
        rs.act_index = 1;
        rs.gold = 0;
        assert!(
            (THIS_OR_THAT.is_allowed)(&rs),
            "ThisOrThat is always allowed (C# has no IsAllowed gate)",
        );
    }

    #[test]
    fn this_or_that_plain_rolls_gold_in_range() {
        let mut rs = fresh_state();
        let gold_before = rs.gold;
        let _ = this_or_that_plain(&mut rs);
        let gained = rs.gold - gold_before;
        assert!(
            (41..=68).contains(&gained),
            "Plain gold roll must land in [41, 68], got {gained}",
        );
    }

    #[test]
    fn this_or_that_ornate_adds_clumsy_curse_no_pending_reward() {
        crate::cards::dispatch::install_default_registry();
        let mut rs = fresh_state();
        let deck_before = rs.master_deck.len();
        let _ = this_or_that_ornate(&mut rs);
        assert_eq!(
            rs.master_deck.len(),
            deck_before + 1,
            "Ornate appends exactly one card (the Clumsy curse)",
        );
        assert_eq!(
            rs.master_deck.last().map(|c| c.card_id),
            Some(sts2_core::cards::CardId::Clumsy),
            "the appended card is Clumsy",
        );
        assert!(
            rs.pending_rewards.is_empty(),
            "Ornate grants the relic directly (no stale Reward::Relic)",
        );
    }

    // ── per-event spec sentinels ──────────────────────────────────

    #[test]
    fn wood_carvings_interactive_queues_deck_picks() {
        // Interactive hosts: Bird/Torus queue a Basic-only fixed-target
        // transform (Peck / ToricToughness, no RNG); Snake queues a
        // 1-stack Slither enchant. Resolution is exercised by the
        // run_manager tests; this pins the handler→queue wiring.
        crate::cards::dispatch::ensure_installed();
        let mut rs = fresh_state();
        rs.interactive_card_transform = true;
        seed_deck(&mut rs, 3);
        wood_carvings_bird(&mut rs);
        wood_carvings_torus(&mut rs);
        wood_carvings_snake(&mut rs);
        assert_eq!(rs.pending_deck_transforms.len(), 2);
        assert!(rs.pending_deck_transforms.iter().all(|t| t.basic_only));
        assert_eq!(
            rs.pending_deck_transforms[0]
                .fixed_target
                .as_ref()
                .map(|c| c.card_id),
            Some(CardId::Peck)
        );
        assert_eq!(
            rs.pending_deck_transforms[1]
                .fixed_target
                .as_ref()
                .map(|c| c.card_id),
            Some(CardId::ToricToughness)
        );
        assert_eq!(rs.pending_deck_enchants.len(), 1);
        assert_eq!(
            rs.pending_deck_enchants[0].enchantment,
            sts2_core::cards::EnchantmentId::Slither
        );
        assert_eq!(rs.pending_deck_enchants[0].amount, 1);
        // No deck mutation until the player picks.
        assert_eq!(rs.master_deck.len(), 3);
        assert!(rs.master_deck.iter().all(|c| c.enchantments.is_empty()));
    }

    #[test]
    fn wood_carvings_auto_mode_transforms_first_basic_and_enchants_first_eligible() {
        crate::cards::dispatch::ensure_installed();
        let mut rs = fresh_state();
        seed_deck(&mut rs, 2);
        wood_carvings_bird(&mut rs);
        // First Basic (Strike at slot 0) removed, Peck appended at tail.
        assert_eq!(rs.master_deck.len(), 2);
        assert_eq!(rs.master_deck[1].card_id, CardId::Peck);
        wood_carvings_snake(&mut rs);
        // First eligible card gains 1 Slither stack.
        assert_eq!(
            rs.master_deck[0].enchantments.as_slice(),
            &[(sts2_core::cards::EnchantmentId::Slither, 1)]
        );
    }

    #[test]
    fn reflections_spec_matches_python_pin() {
        assert_eq!(REFLECTIONS.python_name, "Reflections");
        assert_eq!(REFLECTIONS.options.len(), 2);
        let rs = fresh_state();
        assert!((REFLECTIONS.is_allowed)(&rs));
    }

    /// Seed a deck of `n` un-upgraded StrikeIronclad cards.
    fn seed_deck(rs: &mut RunState, n: usize) {
        for _ in 0..n {
            rs.master_deck.push(
                crate::cards::spec_index::card_pod_from_id(CardId::StrikeIronclad, false)
                    .expect("strike exists"),
            );
        }
    }

    fn push_card(rs: &mut RunState, id: CardId) {
        rs.master_deck
            .push(crate::cards::spec_index::card_pod_from_id(id, false).expect("card exists"));
    }

    #[test]
    fn self_help_book_options_lock_per_missing_card_type() {
        crate::cards::dispatch::ensure_installed();
        let mut rs = fresh_state();
        seed_deck(&mut rs, 2);
        let opts = (SELF_HELP_BOOK.generate_options)(&rs, &SELF_HELP_BOOK);
        assert_eq!(opts.len(), 3);
        assert!(opts[0].enabled, "Sharp/Attack live");
        assert!(!opts[1].enabled, "Nimble/Skill locked (no Skill in deck)");
        assert!(!opts[2].enabled, "Swift/Power locked (no Power in deck)");
    }

    #[test]
    fn self_help_book_options_skill_only_still_shows_three_options() {
        // Skill-only deck (no Attack, no Power). Kills the 340:26 `||`→`&&`
        // mutant: `attack || skill || power` mis-mutated to
        // `attack || (skill && power)` (the second `||` only, `&&` binding
        // tighter). With attack=false, skill=true, power=false the original
        // `false||true||false` = true ⇒ 3 READ options, but the mutant
        // `false||(true&&false)` = false ⇒ collapses to the single skip.
        // (The Attacks-only `lock_per_missing_card_type` test cannot catch
        // this: there attack=true short-circuits both forms to true.)
        crate::cards::dispatch::ensure_installed();
        let mut rs = fresh_state();
        push_card(&mut rs, CardId::DefendIronclad); // sole eligible: a Skill
        let opts = (SELF_HELP_BOOK.generate_options)(&rs, &SELF_HELP_BOOK);
        assert_eq!(
            opts.len(),
            3,
            "one eligible Skill must still render the 3 READ options"
        );
        assert!(!opts[0].enabled, "Sharp/Attack locked (no Attack)");
        assert!(opts[1].enabled, "Nimble/Skill live");
        assert!(!opts[2].enabled, "Swift/Power locked (no Power)");
    }

    #[test]
    fn self_help_book_options_collapse_to_skip_when_nothing_enchantable() {
        crate::cards::dispatch::ensure_installed();
        let rs = fresh_state();
        let opts = (SELF_HELP_BOOK.generate_options)(&rs, &SELF_HELP_BOOK);
        assert_eq!(opts.len(), 1);
        assert_eq!(opts[0].option_id, "no_options");
        assert!(opts[0].enabled);
    }

    #[test]
    fn self_help_book_interactive_queues_type_restricted_enchant() {
        crate::cards::dispatch::ensure_installed();
        let mut rs = fresh_state();
        rs.interactive_card_transform = true;
        seed_deck(&mut rs, 2); // two Attacks → interactive pick
        self_help_book_read_back(&mut rs);
        assert_eq!(rs.pending_deck_enchants.len(), 1);
        let pending = &rs.pending_deck_enchants[0];
        assert_eq!(pending.enchantment, sts2_core::cards::EnchantmentId::Sharp);
        assert_eq!(pending.amount, SELF_HELP_BOOK_ENCHANT_AMOUNT);
        assert_eq!(
            pending.type_restriction,
            Some(sts2_core::cards::CardType::Attack)
        );
        // No deck mutation until the player picks.
        assert!(rs.master_deck.iter().all(|c| c.enchantments.is_empty()));
    }

    #[test]
    fn self_help_book_single_eligible_auto_enchants_without_select() {
        crate::cards::dispatch::ensure_installed();
        let mut rs = fresh_state();
        rs.interactive_card_transform = true;
        seed_deck(&mut rs, 2);
        push_card(&mut rs, CardId::DefendIronclad); // sole Skill
        self_help_book_read_passage(&mut rs);
        assert!(rs.pending_deck_enchants.is_empty());
        let defend = rs
            .master_deck
            .iter()
            .find(|c| c.card_id == CardId::DefendIronclad)
            .expect("defend still in deck");
        assert_eq!(
            defend.enchantments.as_slice(),
            &[(
                sts2_core::cards::EnchantmentId::Nimble,
                SELF_HELP_BOOK_ENCHANT_AMOUNT
            )]
        );
    }

    #[test]
    fn self_help_book_auto_mode_enchants_first_eligible_of_type() {
        crate::cards::dispatch::ensure_installed();
        let mut rs = fresh_state();
        push_card(&mut rs, CardId::DefendIronclad);
        seed_deck(&mut rs, 2);
        self_help_book_read_back(&mut rs);
        // First Attack (slot 1) gets Sharp; the Skill at slot 0 untouched.
        assert!(rs.master_deck[0].enchantments.is_empty());
        assert_eq!(
            rs.master_deck[1].enchantments.as_slice(),
            &[(
                sts2_core::cards::EnchantmentId::Sharp,
                SELF_HELP_BOOK_ENCHANT_AMOUNT
            )]
        );
        assert!(rs.master_deck[2].enchantments.is_empty());
    }

    #[test]
    fn reflections_touch_upgrades_four_cards() {
        let mut rs = fresh_state();
        seed_deck(&mut rs, 8);
        let outcome = (REFLECTIONS.options[0].handler)(&mut rs);
        assert!(outcome.finished);
        // Fresh deck has nothing to downgrade; exactly 4 get upgraded.
        let upgraded = rs.master_deck.iter().filter(|c| c.upgraded).count();
        assert_eq!(upgraded, 4);
    }

    #[test]
    fn reflections_touch_draws_event_stream_both_versions() {
        let ids = [
            CardId::StrikeIronclad,
            CardId::DefendIronclad,
            CardId::Bash,
            CardId::Anger,
            CardId::Clash,
            CardId::IronWave,
            CardId::PommelStrike,
            CardId::ShrugItOff,
        ];
        for (seed, version) in (0..16_u64).flat_map(|seed| {
            [
                sts2_core::GameVersion::V0_107_1,
                sts2_core::GameVersion::V0_111_0,
            ]
            .map(|v| (seed, v))
        }) {
            let mut rs = fresh_state();
            rs.game_version = version;
            rs.rng = sts2_core::RunRngSet::new_for(rs.game_version, seed);
            for &id in &ids {
                push_card(&mut rs, id);
            }
            for i in [1, 3, 6] {
                let _ = rs.master_deck[i].upgrade_for(rs.game_version);
            }
            let mut rng = rs.rng.named("REFLECTIONS");
            let mut expect: Vec<bool> = rs.master_deck.iter().map(|c| c.upgraded).collect();
            let mut pool: Vec<usize> = (0..expect.len()).filter(|&i| expect[i]).collect();
            for _ in 0..2 {
                let k = rng.next_int_exclusive(0, pool.len() as i32) as usize;
                expect[pool.remove(k)] = false;
            }
            let mut pool: Vec<usize> = (0..expect.len()).filter(|&i| !expect[i]).collect();
            for _ in 0..4 {
                let k = rng.next_int_exclusive(0, pool.len() as i32) as usize;
                expect[pool.remove(k)] = true;
            }
            let (niche, rewards) = (rs.rng.niche.counter(), rs.rng.rewards.counter());

            let outcome = (REFLECTIONS.options[0].handler)(&mut rs);
            assert!(outcome.finished);
            let got: Vec<bool> = rs.master_deck.iter().map(|c| c.upgraded).collect();
            assert_eq!(got, expect, "seed {seed}");
            assert_eq!(rs.rng.niche.counter(), niche);
            assert_eq!(rs.rng.rewards.counter(), rewards);
        }
    }

    #[test]
    fn reflections_shatter_duplicates_deck_and_adds_curse() {
        let mut rs = fresh_state();
        seed_deck(&mut rs, 5);
        let outcome = (REFLECTIONS.options[1].handler)(&mut rs);
        assert!(outcome.finished);
        // 5 originals + 5 clones + 1 BadLuck curse.
        assert_eq!(rs.master_deck.len(), 11);
        assert_eq!(rs.master_deck.last().unwrap().card_id, CardId::BadLuck);
        // Clones carry distinct instance UIDs from their sources.
        assert_ne!(rs.master_deck[0].uid, rs.master_deck[5].uid);
    }

    /// With Bing Bong, every shattered duplicate is copied again, including
    /// the duplicate of an earlier Bing Bong copy.
    #[test]
    fn reflections_shatter_duplicates_are_copied_by_bing_bong() {
        use sts2_core::relic_effects::AddSource;
        crate::relics::dispatch::ensure_installed();
        let mut rs = fresh_state();
        rs.master_deck.clear();
        rs.relics.push(RelicId::BingBong);
        let card = crate::cards::spec_index::card_pod_from_id(CardId::Bash, false).unwrap();
        rs.add_card_to_deck_with_hooks(card, AddSource::Reward);
        assert_eq!(rs.master_deck.len(), 2);
        let _ = (REFLECTIONS.options[1].handler)(&mut rs);
        let bash = rs.master_deck.iter().filter(|c| c.card_id == CardId::Bash).count();
        assert_eq!(bash, 6, "2 + two duplicates + a Bing Bong copy of each");
    }

    #[test]
    fn round_tea_party_enjoy_tea_heals_and_queues_relic() {
        let mut rs = fresh_state();
        rs.current_hp = 10;
        let outcome = (ROUND_TEA_PARTY.options[0].handler)(&mut rs);
        assert!(outcome.finished);
        assert_eq!(rs.current_hp, rs.max_hp);
        assert_eq!(rs.relic_rewards.len(), 1);
        assert_eq!(rs.relic_rewards[0].relic_id, RelicId::RoyalPoison);
    }

    #[test]
    fn round_tea_party_pick_fight_opens_continue_fight_page_without_damage() {
        let mut rs = fresh_state();
        let hp_before = rs.current_hp;
        let outcome = (ROUND_TEA_PARTY.options[1].handler)(&mut rs);
        assert!(!outcome.finished, "pick_fight is a multi-page step");
        assert_eq!(rs.current_hp, hp_before, "no damage until continue_fight");
        assert!(rs.pending_rewards.is_empty());
        assert_eq!(rs.event_state.page, 1);
        // Page 1 presents exactly the single ContinueFight follow-up.
        let page1 = round_tea_party_generate_options(&rs, &ROUND_TEA_PARTY);
        assert_eq!(page1.len(), 1);
        assert_eq!(page1[0].option_id, "continue_fight");
        // ContinueFight: 11 unblockable self-damage, finishes.
        let outcome = (ROUND_TEA_PARTY.options[2].handler)(&mut rs);
        assert!(outcome.finished);
        assert_eq!(rs.current_hp, hp_before - ROUND_TEA_PARTY_FIGHT_DAMAGE);
    }

    #[test]
    fn round_tea_party_page0_presents_two_options() {
        let rs = fresh_state();
        let opts = round_tea_party_generate_options(&rs, &ROUND_TEA_PARTY);
        assert_eq!(opts.len(), 2);
        assert_eq!(opts[0].option_id, "enjoy_tea");
        assert_eq!(opts[1].option_id, "pick_fight");
    }

    #[test]
    fn sapphire_seed_eat_heals_9_and_offers_upgrade_pick() {
        crate::cards::dispatch::ensure_installed();
        let mut rs = fresh_state();
        rs.current_hp = 10;
        rs.interactive_card_upgrade = true;
        seed_deck(&mut rs, 1);
        let outcome = (SAPPHIRE_SEED.options[0].handler)(&mut rs);
        assert!(outcome.finished);
        assert_eq!(rs.current_hp, 19);
        // Interactive host: a pick-1 upgrade card_select, not a stale reward.
        assert!(
            rs.pending_rewards.is_empty(),
            "no stale UpgradeCards reward"
        );
        assert_eq!(
            rs.pending_deck_upgrades, 1,
            "queues a pick-1 upgrade card_select"
        );
    }

    #[test]
    fn sapphire_seed_plant_interactive_queues_unrestricted_sown_enchant() {
        crate::cards::dispatch::ensure_installed();
        let mut rs = fresh_state();
        rs.interactive_card_transform = true;
        seed_deck(&mut rs, 2);
        let outcome = (SAPPHIRE_SEED.options[1].handler)(&mut rs);
        assert!(outcome.finished);
        assert_eq!(rs.pending_deck_enchants.len(), 1);
        let pending = &rs.pending_deck_enchants[0];
        assert_eq!(pending.enchantment, sts2_core::cards::EnchantmentId::Sown);
        assert_eq!(pending.amount, 1);
        assert_eq!(pending.type_restriction, None);
    }

    #[test]
    fn sapphire_seed_plant_single_eligible_auto_enchants() {
        crate::cards::dispatch::ensure_installed();
        let mut rs = fresh_state();
        rs.interactive_card_transform = true;
        seed_deck(&mut rs, 1);
        let outcome = (SAPPHIRE_SEED.options[1].handler)(&mut rs);
        assert!(outcome.finished);
        assert!(rs.pending_deck_enchants.is_empty());
        assert_eq!(
            rs.master_deck[0].enchantments.as_slice(),
            &[(sts2_core::cards::EnchantmentId::Sown, 1)]
        );
    }

    #[test]
    fn spirit_grafter_let_it_in_heals_25_and_adds_metamorphosis() {
        let mut rs = fresh_state();
        rs.current_hp = 30;
        let deck_before = rs.master_deck.len();
        let outcome = (SPIRIT_GRAFTER.options[0].handler)(&mut rs);
        assert!(outcome.finished);
        assert_eq!(rs.current_hp, 55);
        assert_eq!(rs.master_deck.len(), deck_before + 1);
        assert!(rs
            .master_deck
            .iter()
            .any(|c| c.card_id == CardId::Metamorphosis));
    }

    #[test]
    fn spirit_grafter_rejection_loses_10_hp_and_upgrades() {
        let mut rs = fresh_state();
        seed_deck(&mut rs, 3);
        let hp_before = rs.current_hp;
        let upgraded_before = rs.master_deck.iter().filter(|c| c.upgraded).count();
        let outcome = (SPIRIT_GRAFTER.options[1].handler)(&mut rs);
        assert!(outcome.finished);
        assert_eq!(rs.current_hp, hp_before - 10);
        // Headless (non-interactive) mode upgrades one deck card immediately.
        let upgraded_after = rs.master_deck.iter().filter(|c| c.upgraded).count();
        assert_eq!(upgraded_after, upgraded_before + 1);
    }

    #[test]
    fn spirit_grafter_rejection_damages_after_the_pick_both_versions() {
        for version in [
            sts2_core::GameVersion::V0_107_1,
            sts2_core::GameVersion::V0_111_0,
        ] {
            let mut rs = fresh_state();
            rs.game_version = version;
            rs.interactive_card_upgrade = true;
            seed_deck(&mut rs, 3);
            let hp_before = rs.current_hp;
            let outcome = (SPIRIT_GRAFTER.options[1].handler)(&mut rs);
            assert!(outcome.finished);
            assert_eq!(rs.pending_deck_upgrades, 1);
            assert_eq!(rs.current_hp, hp_before, "no damage before the pick");
            assert_eq!(rs.pending_post_upgrade_hp_loss, SPIRIT_GRAFTER_DAMAGE);

            let mut headless = fresh_state();
            headless.game_version = version;
            seed_deck(&mut headless, 3);
            let hp = headless.current_hp;
            let _ = (SPIRIT_GRAFTER.options[1].handler)(&mut headless);
            assert_eq!(headless.current_hp, hp - SPIRIT_GRAFTER_DAMAGE);
            assert_eq!(headless.pending_post_upgrade_hp_loss, 0);
        }
    }

    #[test]
    fn sunken_statue_grab_sword_offers_sword_of_stone() {
        let mut rs = fresh_state();
        let outcome = (SUNKEN_STATUE.options[0].handler)(&mut rs);
        assert!(outcome.finished);
        assert_eq!(rs.relic_rewards.len(), 1);
        assert_eq!(rs.relic_rewards[0].relic_id, RelicId::SwordOfStone);
    }

    #[test]
    fn sunken_statue_dive_gains_111_pm_10_gold_loses_7_hp() {
        let mut rs = fresh_state();
        let gold_before = rs.gold;
        let hp_before = rs.current_hp;
        let expected_roll = sunken_statue_rolled_gold(&rs);
        let outcome = (SUNKEN_STATUE.options[1].handler)(&mut rs);
        assert!(outcome.finished);
        assert_eq!(rs.gold, gold_before + expected_roll);
        assert!(
            (SUNKEN_STATUE_DIVE_GOLD - SUNKEN_STATUE_GOLD_VARIANCE
                ..=SUNKEN_STATUE_DIVE_GOLD + SUNKEN_STATUE_GOLD_VARIANCE)
                .contains(&expected_roll),
            "rolled gold {expected_roll} out of 111±10 band"
        );
        assert_eq!(rs.current_hp, hp_before - SUNKEN_STATUE_DIVE_DAMAGE);
    }

    #[test]
    fn sunken_treasury_first_chest_gains_60() {
        let mut rs = fresh_state();
        let gold_before = rs.gold;
        let outcome = (SUNKEN_TREASURY.options[0].handler)(&mut rs);
        assert!(outcome.finished);
        assert_eq!(rs.gold, gold_before + SUNKEN_TREASURY_SMALL_GOLD);
    }

    #[test]
    fn sunken_treasury_second_chest_gains_333() {
        let mut rs = fresh_state();
        let gold_before = rs.gold;
        let outcome = (SUNKEN_TREASURY.options[1].handler)(&mut rs);
        assert!(outcome.finished);
        assert_eq!(rs.gold, gold_before + SUNKEN_TREASURY_LARGE_GOLD);
    }

    #[test]
    fn tablet_of_truth_smash_heals_20() {
        let mut rs = fresh_state();
        rs.current_hp = 30;
        let outcome = (TABLET_OF_TRUTH.options[1].handler)(&mut rs);
        assert!(outcome.finished);
        assert_eq!(rs.current_hp, 50);
    }

    #[test]
    fn tablet_of_truth_decipher_loses_max_hp_3() {
        let mut rs = fresh_state();
        let max_before = rs.max_hp;
        let outcome = (TABLET_OF_TRUTH.options[0].handler)(&mut rs);
        assert!(
            !outcome.finished,
            "the first Decipher opens page 1, it does not end the event"
        );
        assert_eq!(rs.max_hp, max_before - 3);
    }

    #[test]
    fn tablet_of_truth_decipher_upgrades_one_card() {
        let mut rs = fresh_state();
        seed_deck(&mut rs, 8);
        let upgradable_before = rs.master_deck.iter().filter(|c| c.is_upgradable()).count();
        assert!(upgradable_before > 0, "fixture needs an upgradable card");
        let upgraded_before = rs.master_deck.iter().filter(|c| c.upgraded).count();
        let outcome = (TABLET_OF_TRUTH.options[0].handler)(&mut rs);
        assert!(!outcome.finished);
        let upgraded_after = rs.master_deck.iter().filter(|c| c.upgraded).count();
        assert_eq!(
            upgraded_after,
            upgraded_before + 1,
            "decipher upgrades exactly one deck card"
        );
    }

    /// GH #487. The escalation is the whole point of the event: a model that
    /// prices every page at 3 tells the run policy that the last Decipher is
    /// the same cheap deal as the first, and it walked a live A9 run to 1/1
    /// Max HP at p=94% on exactly that reading.
    #[test]
    fn tablet_of_truth_decipher_price_escalates_3_6_12_24_then_all_but_one() {
        let mut rs = fresh_state();
        rs.max_hp = 200;
        rs.current_hp = 200;
        seed_deck(&mut rs, 30);
        let mut prices = Vec::new();
        for step in 0..TABLET_OF_TRUTH_MAX_DECIPHERS {
            assert_eq!(rs.event_state.page, step);
            prices.push(tablet_of_truth_decipher_cost(&rs));
            let before = rs.max_hp;
            let outcome = (TABLET_OF_TRUTH.options[0].handler)(&mut rs);
            assert_eq!(before - rs.max_hp, *prices.last().unwrap());
            assert_eq!(
                outcome.finished,
                step + 1 == TABLET_OF_TRUTH_MAX_DECIPHERS,
                "only the fifth Decipher ends the event"
            );
        }
        // 200 → 197 → 191 → 179 → 155, then the last page prices itself at
        // `MaxHp - 1` = 154 and leaves exactly 1.
        assert_eq!(prices, vec![3, 6, 12, 24, 154]);
        assert_eq!(rs.max_hp, 1);
        assert_eq!(rs.current_hp, 1);
    }

    /// The fifth Decipher upgrades the WHOLE deck (`_decipherCount == 4`
    /// branch), not one card.
    #[test]
    fn tablet_of_truth_last_page_upgrades_every_upgradable_card() {
        let mut rs = fresh_state();
        rs.max_hp = 200;
        rs.current_hp = 200;
        seed_deck(&mut rs, 10);
        rs.event_state.page = 4;
        let upgradable = rs.master_deck.iter().filter(|c| c.is_upgradable()).count();
        assert!(upgradable > 1, "fixture needs several upgradable cards");
        let outcome = (TABLET_OF_TRUTH.options[0].handler)(&mut rs);
        assert!(outcome.finished);
        assert_eq!(
            rs.master_deck.iter().filter(|c| c.is_upgradable()).count(),
            0,
            "every upgradable card is upgraded on the last page"
        );
    }

    /// `LoseMaxHpAndUpgrade`'s `if (!(hp < MaxHp))` branch: the price at or
    /// above Max HP drops you to 1 Max HP and then KILLS you — it does not
    /// merely clamp. This is the branch the option's `ThatWillKillPlayerIf`
    /// flags, and the one a lethal-choice veto has to be able to preview.
    #[test]
    fn tablet_of_truth_decipher_at_or_above_max_hp_kills() {
        let mut rs = fresh_state();
        rs.max_hp = 6;
        rs.current_hp = 6;
        rs.event_state.page = 1; // page 1 costs 6
        let outcome = (TABLET_OF_TRUTH.options[0].handler)(&mut rs);
        assert!(outcome.finished);
        assert_eq!(rs.max_hp, 1);
        assert_eq!(rs.current_hp, 0, "CreatureCmd.Kill, not a clamp");
    }

    /// Page 0 offers Smash; every escalation page swaps it for Give Up, and
    /// Give Up ends the event without touching Max HP.
    #[test]
    fn tablet_of_truth_pages_swap_smash_for_give_up() {
        let mut rs = fresh_state();
        let initial = (TABLET_OF_TRUTH.generate_options)(&rs, &TABLET_OF_TRUTH);
        assert_eq!(
            initial.iter().map(|o| o.option_id).collect::<Vec<_>>(),
            vec!["decipher", "smash"]
        );
        assert_eq!(
            initial[0].loc_key,
            "TABLET_OF_TRUTH.pages.INITIAL.options.DECIPHER_1"
        );
        rs.event_state.page = 2;
        let later = (TABLET_OF_TRUTH.generate_options)(&rs, &TABLET_OF_TRUTH);
        assert_eq!(
            later.iter().map(|o| o.option_id).collect::<Vec<_>>(),
            vec!["decipher", "give_up"]
        );
        assert_eq!(
            later[0].loc_key,
            "TABLET_OF_TRUTH.pages.DECIPHER_2.options.DECIPHER"
        );
        assert_eq!(
            later[0].vars,
            vec![("DecipherMaxHpLoss", sts2_core::EventVar::Int(12))],
            "the page's own price reaches the display layer, not the initial 3"
        );
        let max_before = rs.max_hp;
        let outcome = (TABLET_OF_TRUTH.options[2].handler)(&mut rs);
        assert!(outcome.finished);
        assert_eq!(rs.max_hp, max_before);
    }

    #[test]
    fn tanx_weapon_options_queue_distinct_relics() {
        for (idx, expected) in [(0, TANX_WEAPON_1), (1, TANX_WEAPON_2), (2, TANX_WEAPON_3)] {
            let mut rs = fresh_state();
            let outcome = (TANX.options[idx].handler)(&mut rs);
            assert!(outcome.finished);
            assert_eq!(rs.relic_rewards.len(), 1);
            assert_eq!(rs.relic_rewards[0].relic_id, expected);
        }
    }

    /// Seed a single basic Strike so `tezcatara_deck_has_basic_strike` is true.
    fn seed_basic_strike(rs: &mut RunState) {
        crate::cards::dispatch::ensure_installed();
        rs.master_deck.push(
            crate::cards::spec_index::card_pod_from_id(
                sts2_core::cards::CardId::StrikeIronclad,
                false,
            )
            .expect("strike exists"),
        );
    }

    #[test]
    fn tezcatara_three_pools_queue_distinct_relics() {
        // With a basic Strike in the deck, pool 1 includes NutritiousSoup.
        for (idx, expected) in [
            (0, TEZCATARA_COMFORT_1),
            (1, TEZCATARA_COMFORT_2),
            (2, TEZCATARA_COMFORT_3),
        ] {
            let mut rs = fresh_state();
            seed_basic_strike(&mut rs);
            let outcome = (TEZCATARA.options[idx].handler)(&mut rs);
            assert!(outcome.finished);
            assert_eq!(rs.relic_rewards[0].relic_id, expected);
        }
    }

    #[test]
    fn tezcatara_soup_gated_on_basic_strike() {
        // No basic Strike → pool-1 representative is VeryHotCocoa, NOT soup.
        let mut rs = fresh_state();
        let outcome = (TEZCATARA.options[0].handler)(&mut rs);
        assert!(outcome.finished);
        assert_eq!(rs.relic_rewards[0].relic_id, TEZCATARA_COMFORT_1_NO_SOUP);

        // With a basic Strike → soup is offered.
        let mut rs2 = fresh_state();
        seed_basic_strike(&mut rs2);
        let outcome2 = (TEZCATARA.options[0].handler)(&mut rs2);
        assert!(outcome2.finished);
        assert_eq!(rs2.relic_rewards[0].relic_id, TEZCATARA_COMFORT_1);
    }

    /// A non-basic Strike (Common rarity, e.g. PommelStrike) carries the Strike
    /// tag but must NOT satisfy the basic-Strike gate.
    #[test]
    fn tezcatara_non_basic_strike_does_not_open_soup() {
        crate::cards::dispatch::ensure_installed();
        let mut rs = fresh_state();
        rs.master_deck.push(
            crate::cards::spec_index::card_pod_from_id(
                sts2_core::cards::CardId::PommelStrike,
                false,
            )
            .expect("pommel strike exists"),
        );
        assert!(
            !tezcatara_deck_has_basic_strike(&rs),
            "Common Strike-tagged card is not a basic Strike",
        );
    }

    /// The option-list label reflects the gate (soup vs cocoa).
    #[test]
    fn tezcatara_option_label_tracks_soup_gate() {
        let mut rs = fresh_state();
        let no_soup = (TEZCATARA.generate_options)(&rs, &TEZCATARA);
        assert_eq!(no_soup[0].label, "Very Hot Cocoa");

        seed_basic_strike(&mut rs);
        let soup = (TEZCATARA.generate_options)(&rs, &TEZCATARA);
        assert_eq!(soup[0].label, "Nutritious Soup");
    }

    #[test]
    fn the_lantern_key_return_gains_100_gold() {
        let mut rs = fresh_state();
        let gold_before = rs.gold;
        let outcome = (THE_LANTERN_KEY.options[0].handler)(&mut rs);
        assert!(outcome.finished);
        assert_eq!(rs.gold, gold_before + 100);
    }

    #[test]
    fn the_lantern_key_keep_opens_fight_page_then_grants_lantern_key() {
        let mut rs = fresh_state();
        let outcome = (THE_LANTERN_KEY.options[1].handler)(&mut rs);
        assert!(!outcome.finished, "keep_key is a multi-page step");
        assert!(rs.pending_rewards.is_empty());
        assert_eq!(rs.event_state.page, 1);
        // Page 1 presents exactly the single Fight follow-up.
        let page1 = the_lantern_key_generate_options(&rs, &THE_LANTERN_KEY);
        assert_eq!(page1.len(), 1);
        assert_eq!(page1[0].option_id, "fight");
        // Fight (bead `sts2-rs-ck9z6`, GH #166): stages a real no-resume
        // MysteriousKnight combat whose victory reward is the LanternKey card.
        let outcome = (THE_LANTERN_KEY.options[2].handler)(&mut rs);
        assert!(!outcome.finished, "fight defers finish to post-combat");
        assert!(
            rs.pending_rewards.is_empty(),
            "card reward waits for victory"
        );
        let req = rs.event_combat.as_ref().expect("fight staged");
        assert!(!req.resume);
        assert_eq!(
            req.encounter,
            sts2_core::events::EventEncounter::MysteriousKnight
        );
        assert_eq!(req.victory_rewards.len(), 1);
        assert!(matches!(req.victory_rewards[0], Reward::Card(_)));
    }

    #[test]
    fn the_lantern_key_page0_presents_two_options() {
        let rs = fresh_state();
        let opts = the_lantern_key_generate_options(&rs, &THE_LANTERN_KEY);
        assert_eq!(opts.len(), 2);
        assert_eq!(opts[0].option_id, "return_key");
        assert_eq!(opts[1].option_id, "keep_key");
    }

    #[test]
    fn this_or_that_plain_loses_6_gains_rolled_gold() {
        let mut rs = fresh_state();
        let gold_before = rs.gold;
        let hp_before = rs.current_hp;
        let outcome = (THIS_OR_THAT.options[0].handler)(&mut rs);
        assert!(outcome.finished);
        assert_eq!(rs.current_hp, hp_before - 6);
        let gained = rs.gold - gold_before;
        assert!(
            (41..=68).contains(&gained),
            "rolled gold in [41,68], got {gained}"
        );
    }

    #[test]
    fn unrest_site_is_allowed_gates_on_70pct_max_hp() {
        let mut rs = fresh_state();
        rs.max_hp = 100;
        rs.current_hp = 71;
        assert!(!(UNREST_SITE.is_allowed)(&rs));
        rs.current_hp = 70;
        assert!((UNREST_SITE.is_allowed)(&rs));
        rs.current_hp = 30;
        assert!((UNREST_SITE.is_allowed)(&rs));
    }

    #[test]
    fn unrest_site_rest_heals_to_full() {
        let mut rs = fresh_state();
        rs.max_hp = 100;
        rs.current_hp = 30;
        let outcome = (UNREST_SITE.options[0].handler)(&mut rs);
        assert!(outcome.finished);
        assert_eq!(rs.current_hp, rs.max_hp);
    }

    #[test]
    fn unrest_site_kill_loses_8_max_hp_and_directly_obtains_grab_bag_relic() {
        let mut rs = fresh_state();
        // One-relic-per-bucket synthetic bag: whatever rarity the
        // Rewards roll lands, exactly one of these is granted directly.
        let mut by_rarity = std::collections::BTreeMap::new();
        by_rarity.insert(sts2_core::RelicRarity::Common, vec![RelicId::PrayerWheel]);
        by_rarity.insert(sts2_core::RelicRarity::Uncommon, vec![RelicId::Nunchaku]);
        by_rarity.insert(sts2_core::RelicRarity::Rare, vec![RelicId::RoyalPoison]);
        rs.populate_relic_grab_bag_by_rarity(by_rarity, vec![], vec![]);
        let max_before = rs.max_hp;
        let outcome = (UNREST_SITE.options[1].handler)(&mut rs);
        assert!(outcome.finished);
        assert_eq!(rs.max_hp, max_before - 8);
        assert!(rs.pending_rewards.is_empty());
        assert!(rs.relic_rewards.is_empty());
        assert_eq!(rs.relics.len(), 1);
        // The granted relic is drained from the bag.
        assert!(!rs.relic_grab_bag.contains(&rs.relics[0]));
    }

    #[test]
    fn unrest_site_rest_heals_to_full_and_adds_poor_sleep() {
        crate::cards::dispatch::ensure_installed();
        let mut rs = fresh_state();
        rs.max_hp = 80;
        rs.current_hp = 40;
        let outcome = (UNREST_SITE.options[0].handler)(&mut rs);
        assert!(outcome.finished);
        assert_eq!(rs.current_hp, 80);
        assert_eq!(
            rs.master_deck.last().map(|c| c.card_id),
            Some(CardId::PoorSleep)
        );
    }

    #[test]
    fn vakuu_three_pools_queue_distinct_relics() {
        for (idx, expected) in [(0, VAKUU_RELIC_1), (1, VAKUU_RELIC_2), (2, VAKUU_RELIC_3)] {
            let mut rs = fresh_state();
            let outcome = (VAKUU.options[idx].handler)(&mut rs);
            assert!(outcome.finished);
            assert_eq!(rs.relic_rewards[0].relic_id, expected);
        }
    }

    #[test]
    fn wellspring_bottle_queues_potion_reward() {
        let mut rs = fresh_state();
        let outcome = (WELLSPRING.options[0].handler)(&mut rs);
        assert!(outcome.finished);
        assert_eq!(rs.pending_rewards.len(), 1);
        assert!(matches!(rs.pending_rewards[0], Reward::Potion(_)));
    }

    #[test]
    fn zen_weaver_is_allowed_gates_on_125_gold() {
        let mut rs = fresh_state();
        rs.gold = 124;
        assert!(!(ZEN_WEAVER.is_allowed)(&rs));
        rs.gold = 125;
        assert!((ZEN_WEAVER.is_allowed)(&rs));
    }

    #[test]
    fn zen_weaver_breathing_spends_50_and_adds_two_enlightenment() {
        let mut rs = fresh_state();
        rs.gold = 200;
        let deck_before = rs.master_deck.len();
        let outcome = (ZEN_WEAVER.options[0].handler)(&mut rs);
        assert!(outcome.finished);
        assert_eq!(rs.gold, 150);
        assert_eq!(rs.master_deck.len(), deck_before + 2);
        assert_eq!(
            rs.master_deck
                .iter()
                .filter(|c| c.card_id == CardId::Enlightenment)
                .count(),
            2
        );
    }

    #[test]
    fn zen_weaver_emotional_spends_125_and_removes_one_card() {
        let mut rs = fresh_state();
        rs.gold = 300;
        seed_deck(&mut rs, 3);
        let deck_before = rs.master_deck.len();
        let outcome = (ZEN_WEAVER.options[1].handler)(&mut rs);
        assert!(outcome.finished);
        assert_eq!(rs.gold, 175);
        assert_eq!(rs.master_deck.len(), deck_before - 1);
    }

    #[test]
    fn zen_weaver_acupuncture_parks_cost_until_removals_drain_both_versions() {
        for version in [
            sts2_core::GameVersion::V0_107_1,
            sts2_core::GameVersion::V0_111_0,
        ] {
            let mut rs = fresh_state();
            rs.game_version = version;
            rs.interactive_card_removal = true;
            rs.gold = 500;
            seed_deck(&mut rs, 3);
            let outcome = (ZEN_WEAVER.options[2].handler)(&mut rs);
            assert!(outcome.finished);
            assert_eq!(rs.gold, 500, "unpaid while the removal screen is up");
            assert_eq!(rs.pending_deck_removals, 2);
            assert_eq!(rs.pending_post_removal_gold_loss, 250, "{version:?}");
        }
    }

    #[test]
    fn zen_weaver_acupuncture_spends_250_and_removes_two_cards() {
        let mut rs = fresh_state();
        rs.gold = 500;
        seed_deck(&mut rs, 3);
        let deck_before = rs.master_deck.len();
        let outcome = (ZEN_WEAVER.options[2].handler)(&mut rs);
        assert!(outcome.finished);
        assert_eq!(rs.gold, 250);
        assert_eq!(rs.master_deck.len(), deck_before - 2);
    }

    #[test]
    fn zen_weaver_emotional_no_op_when_unaffordable() {
        let mut rs = fresh_state();
        rs.gold = 100;
        let outcome = (ZEN_WEAVER.options[1].handler)(&mut rs);
        assert!(outcome.finished);
        assert_eq!(rs.gold, 100);
    }

    // ── flavor-only stubs (just confirm they return finished) ─────

    #[test]
    fn deferred_stubs_finish_without_panic() {
        let stubs = [
            REFLECTIONS.options[0].handler,
            REFLECTIONS.options[1].handler,
            SAPPHIRE_SEED.options[1].handler,
            SELF_HELP_BOOK.options[3].handler,
            TRIAL.options[0].handler,
            TRIAL.options[1].handler,
            WELLSPRING.options[1].handler,
            WOOD_CARVINGS.options[0].handler,
            WOOD_CARVINGS.options[1].handler,
            WOOD_CARVINGS.options[2].handler,
        ];
        for handler in stubs {
            let mut rs = fresh_state();
            let outcome = handler(&mut rs);
            assert!(outcome.finished);
        }
    }

    // ── TinkerTime multi-page event (bead `sts2-rs-2guyj`) ─────────────

    use crate::cards::colorless::helpers::pack_tinker_time;
    use sts2_core::cards::VarKey;

    /// Decode a MadScience card's packed `(mode_idx, rider)` morph.
    fn decode_morph(card: &sts2_core::cards::Card) -> (i16, TinkerTimeRider) {
        let packed = card.combat_var(VarKey::Generic);
        (
            (packed >> 4) as i16,
            TinkerTimeRider::from_u8((packed & 0xF) as u8),
        )
    }

    /// Drive the full 3-page flow (always picking option 0) and assert it
    /// grants a MadScience whose stored morph is internally consistent
    /// (the chosen rider belongs to the chosen card type) and that the
    /// per-event scratch is cleared on finish.
    #[test]
    fn tinker_time_three_page_flow_grants_consistent_moded_mad_science() {
        let mut rs = fresh_state();
        rs.rng.seed = 777;
        rs.enter_event_room(EventId::TinkerTime);

        // Page 0: a single "choose_card_type" option.
        let p0 = crate::events::dispatch::present(&rs).unwrap();
        assert_eq!(p0.len(), 1);
        assert_eq!(p0[0].option_id, "choose_card_type");

        let out = crate::events::dispatch::resolve(&mut rs, "choose_card_type").unwrap();
        assert!(!out.finished, "intermediate page must NOT finish the event");
        assert!(rs.current_event.is_some(), "event still active mid-flow");
        assert_eq!(rs.event_state.page, 1);

        // Page 1: exactly 2 distinct card-type options drawn from 3.
        let p1 = crate::events::dispatch::present(&rs).unwrap();
        assert_eq!(p1.len(), 2, "TakeRandom(2) of [Attack,Skill,Power]");
        assert_ne!(p1[0].option_id, p1[1].option_id);
        for o in &p1 {
            assert!(matches!(o.option_id, "attack" | "skill" | "power"));
        }
        let type_pick = p1[0].option_id;
        let out = crate::events::dispatch::resolve(&mut rs, type_pick).unwrap();
        assert!(!out.finished);
        assert_eq!(rs.event_state.page, 2);

        // Page 2: exactly 2 distinct rider options for the chosen type.
        let p2 = crate::events::dispatch::present(&rs).unwrap();
        assert_eq!(p2.len(), 2, "TakeRandom(2) of the type's 3 riders");
        assert_ne!(p2[0].option_id, p2[1].option_id);
        let rider_pick = p2[0].option_id;

        let before = rs.master_deck.len();
        let out = crate::events::dispatch::resolve(&mut rs, rider_pick).unwrap();
        assert!(out.finished, "picking a rider finishes the event");
        assert!(rs.current_event.is_none(), "event room exited on grant");
        assert_eq!(rs.master_deck.len(), before + 1, "exactly one card added");

        let card = rs.master_deck.last().unwrap();
        assert_eq!(card.card_id, CardId::MadScience);
        let (mode_idx, rider) = decode_morph(card);
        assert_ne!(rider, TinkerTimeRider::None, "a real rider was attached");
        // The rider must belong to the chosen card type.
        assert_eq!(
            mode_idx,
            tt_type_code(tt_rider_type(rider)),
            "stored mode matches the rider's owning type",
        );

        // Scratch is cleared on exit.
        assert_eq!(rs.event_state.page, 0);
        assert!(rs.event_state.scratch.is_empty());
        assert!(rs.event_state.rng.is_none());
    }

    #[test]
    #[ignore = "v0.103.2-oracle fixture (NetId=1 + System.Random); re-derive vs v0.107.1 oracle — sts2-rs-nbxaw"]
    fn tinker_time_rng_parity_vs_csharp_headless() {
        const CSHARP_EVENT_SEED: u32 = 3_665_743_748;

        let hash = sts2_core::deterministic_hash_code("TINKER_TIME") as u32;
        let master = CSHARP_EVENT_SEED.wrapping_sub(hash);

        let mut rs = fresh_state();
        rs.rng.seed = u64::from(master);
        rs.enter_event_room(EventId::TinkerTime);

        // Page 0 → card-type draw. Rust's event stream MUST seed identically.
        crate::events::dispatch::resolve(&mut rs, "choose_card_type").unwrap();
        assert_eq!(
            rs.event_state.rng.as_ref().unwrap().seed(),
            u64::from(CSHARP_EVENT_SEED),
            "Rust event RNG stream seeds identically to the C# engine",
        );

        let type_ids: Vec<&str> = crate::events::dispatch::present(&rs)
            .unwrap()
            .iter()
            .map(|o| o.option_id)
            .collect();
        assert_eq!(
            type_ids,
            vec!["power", "attack"],
            "matches C# card-type offer",
        );

        crate::events::dispatch::resolve(&mut rs, "power").unwrap();
        let rider_ids: Vec<&str> = crate::events::dispatch::present(&rs)
            .unwrap()
            .iter()
            .map(|o| o.option_id)
            .collect();
        assert_eq!(rider_ids, vec!["improvement", "curious"]);

        let rider_pick = rider_ids[0].to_string();
        crate::events::dispatch::resolve(&mut rs, &rider_pick).unwrap();
        let card = rs.master_deck.last().unwrap();
        let (mode_idx, rider) = decode_morph(card);
        assert_eq!(mode_idx, 2, "Power"); // Power = mode_idx 2
        assert_eq!(
            card.combat_var(VarKey::Generic),
            pack_tinker_time(CardType::Power, rider),
        );
    }

    /// The two `TakeRandom` draws share ONE event RNG stream whose counter
    /// advances across pages — re-seeding per page would re-draw from the
    /// start. Pins that the rider draw depends on the card-type draw having
    /// already consumed RNG (different seeds → the flow stays deterministic
    /// but the page-2 offer set is a function of the continued stream).
    #[test]
    fn tinker_time_event_rng_persists_across_pages() {
        let mut rs = fresh_state();
        rs.rng.seed = 12345;
        rs.enter_event_room(EventId::TinkerTime);
        crate::events::dispatch::resolve(&mut rs, "choose_card_type").unwrap();
        // After page 0 the stream exists and its counter has advanced past
        // the initial state (3-element shuffle = 2 swaps).
        let rng = rs.event_state.rng.clone().expect("event rng created");
        // v0.107.1 single-player event seed has additive player term 0, so a
        // fresh stream is `Rng::with_name(seed, "TINKER_TIME")` at counter 0.
        let fresh = rs.rng.named("TINKER_TIME");
        assert_ne!(rng, fresh, "counter advanced by the first TakeRandom draw");
    }

    // ── mutant-coverage pins (sts2-content cargo-mutants survivors) ──

    /// Kills `sown_can_enchant -> true` (line 176) and both `&&` → `||`
    /// swaps (lines 178/179): an enchanted card fails the
    /// `enchantments.is_empty()` clause, a Curse fails the type clause.
    /// Each clause must AND, so the predicate is false in each case —
    /// `true` / `||` mutants would wrongly report eligible.
    #[test]
    fn sown_can_enchant_requires_all_clauses() {
        crate::cards::dispatch::ensure_installed();
        use sts2_core::cards::EnchantmentId;
        // Plain un-enchanted Attack → eligible.
        let strike =
            crate::cards::spec_index::card_pod_from_id(CardId::StrikeIronclad, false).unwrap();
        assert!(sown_can_enchant(&strike), "fresh Attack is enchantable");
        // Already enchanted → the `enchantments.is_empty()` clause fails.
        let mut enchanted = strike;
        enchanted.enchantments.push((EnchantmentId::Sown, 1));
        assert!(
            !sown_can_enchant(&enchanted),
            "an already-enchanted card is NOT eligible (&& not ||, not const true)"
        );
        // A Curse → the type clause fails.
        let curse = crate::cards::spec_index::card_pod_from_id(CardId::BadLuck, false).unwrap();
        assert!(
            !sown_can_enchant(&curse),
            "a Curse is NOT eligible (&& not ||, not const true)"
        );
    }

    /// Kills `self_help_book_read_entire -> Default::default()` (line 319):
    /// the handler must actually enchant a Power with Swift +2, not return
    /// an empty outcome. Auto-mode (non-interactive) mutates the deck card.
    #[test]
    fn self_help_book_read_entire_enchants_power_with_swift() {
        crate::cards::dispatch::ensure_installed();
        let mut rs = fresh_state();
        push_card(&mut rs, CardId::Inflame); // an Ironclad Power
        let power_idx = rs
            .master_deck
            .iter()
            .position(|c| c.card_type == sts2_core::cards::CardType::Power)
            .expect("fixture seeds a Power");
        let outcome = self_help_book_read_entire(&mut rs);
        assert!(outcome.finished);
        assert_eq!(
            rs.master_deck[power_idx].enchantments.as_slice(),
            &[(
                sts2_core::cards::EnchantmentId::Swift,
                SELF_HELP_BOOK_ENCHANT_AMOUNT
            )],
            "read_entire enchants the Power (not a default no-op)"
        );
    }

    /// Kills the `sunken_statue_rolled_gold` arithmetic mutants
    /// (line 479: `+`→`-`, `delete -`): the granted gold must equal the
    /// base PLUS the signed `[-10, 10]` roll. Computed against an
    /// INDEPENDENT raw-RNG draw so a mutated handler can't agree with a
    /// mutated expectation.
    #[test]
    fn sunken_statue_rolled_gold_is_base_plus_signed_variance() {
        let rs = fresh_state();
        let mut raw = rs.rng.named(SUNKEN_STATUE_STREAM);
        let variance = raw.next_int(-SUNKEN_STATUE_GOLD_VARIANCE, SUNKEN_STATUE_GOLD_VARIANCE);
        assert_eq!(
            sunken_statue_rolled_gold(&rs),
            SUNKEN_STATUE_DIVE_GOLD + variance,
            "rolled gold = 111 + NextInt(-10, 10) (kills +/- and delete-neg mutants)"
        );
    }

    /// Kills `tablet_of_truth_decipher` `current_hp > max_hp` → `==` / `<`
    /// (line 585): with current_hp seeded AT the pre-decipher max, after the
    /// 3 Max-HP loss it sits ABOVE the new max, so the original clamps it
    /// down; the `==`/`<` mutants leave it stranded above max_hp.
    #[test]
    fn tablet_of_truth_decipher_clamps_current_hp_to_reduced_max() {
        let mut rs = fresh_state();
        rs.max_hp = 50;
        rs.current_hp = 50; // == max, so after -3 it sits ABOVE the new max
        let _ = tablet_of_truth_decipher(&mut rs);
        assert_eq!(rs.max_hp, 47);
        assert_eq!(
            rs.current_hp, 47,
            "current_hp clamps to the reduced max (> comparison, not == / <)"
        );
    }

    /// Kills `unrest_site_kill` `current_hp > max_hp` → `==` / `<`
    /// (line 984): same clamp shape as the tablet.
    #[test]
    fn unrest_site_kill_clamps_current_hp_to_reduced_max() {
        let mut rs = fresh_state();
        rs.max_hp = 60;
        rs.current_hp = 60; // == max, so after -8 it sits ABOVE the new max
        let _ = unrest_site_kill(&mut rs);
        assert_eq!(rs.max_hp, 52);
        assert_eq!(
            rs.current_hp, 52,
            "current_hp clamps to the reduced max (> comparison, not == / <)"
        );
    }

    /// Kills `wellspring_bathe` `pending_deck_removals += 1` → `-=` / `*=`
    /// (line 1108): from a non-zero base the increment must land at base+1,
    /// which `-=` (base-1) and `*=` (base) both miss.
    #[test]
    fn wellspring_bathe_interactive_increments_pending_removals() {
        crate::cards::dispatch::ensure_installed();
        let mut rs = fresh_state();
        rs.interactive_card_removal = true;
        rs.pending_deck_removals = 2;
        let outcome = wellspring_bathe(&mut rs);
        assert!(outcome.finished);
        assert_eq!(
            rs.pending_deck_removals, 3,
            "bathe adds exactly one removal request (+=, not -= / *=)"
        );
        assert_eq!(
            rs.pending_post_removal_cards.last().map(|c| c.card_id),
            Some(CardId::Guilty),
            "the deferred Guilty curse is queued post-removal"
        );
    }

    /// Kills `wood_carvings_snake` auto-mode `&&` → `||` swaps (lines
    /// 1210/1211). Deck front is an ALREADY-ENCHANTED, cost-positive Attack
    /// — eligible on the type & cost clauses but NOT on `is_empty()`. The
    /// original `type && is_empty && cost>=0` is false there, so the Slither
    /// skips to the fresh Strike behind it. Either `&&`→`||` swap makes the
    /// front card match first (giving it a second stack), which both
    /// assertions catch. (A Curse fixture can't kill these — its negative
    /// cost masks the `||` flip.)
    #[test]
    fn wood_carvings_snake_auto_skips_enchanted_card_enchants_fresh() {
        crate::cards::dispatch::ensure_installed();
        use sts2_core::cards::EnchantmentId;
        let mut rs = fresh_state();
        // slot 0: an Attack already carrying Sown — type ok, cost ok,
        // is_empty() FALSE.
        let mut enchanted =
            crate::cards::spec_index::card_pod_from_id(CardId::StrikeIronclad, false).unwrap();
        enchanted.enchantments.push((EnchantmentId::Sown, 1));
        rs.master_deck.push(enchanted);
        seed_deck(&mut rs, 1); // slot 1: fresh Strike, fully eligible
        wood_carvings_snake(&mut rs);
        assert_eq!(
            rs.master_deck[0].enchantments.as_slice(),
            &[(EnchantmentId::Sown, 1)],
            "the already-enchanted front card is skipped (all && clauses hold; no || )"
        );
        assert_eq!(
            rs.master_deck[1].enchantments.as_slice(),
            &[(EnchantmentId::Slither, 1)],
            "the fresh Strike behind it gains Slither"
        );
    }

    /// Kills `zen_weaver_emotional` affordability `<` → `<=` (line 1280):
    /// at EXACTLY the cost the player can afford, so the spend happens.
    /// `<=` would refuse at the exact price, leaving gold untouched.
    #[test]
    fn zen_weaver_emotional_affords_at_exact_cost() {
        let mut rs = fresh_state();
        rs.gold = ZEN_WEAVER_EMOTIONAL_COST; // exactly 125
        let outcome = zen_weaver_emotional(&mut rs);
        assert!(outcome.finished);
        assert_eq!(rs.gold, 0, "exact-cost gold is spent (< guard, not <=)");
    }

    /// Kills `zen_weaver_acupuncture` affordability `<` → `==` / `<=`
    /// (line 1290): at EXACTLY the cost the spend happens. `<=` refuses at
    /// the exact price; `==` takes the can't-afford branch when equal —
    /// both leave gold untouched here.
    #[test]
    fn zen_weaver_acupuncture_affords_at_exact_cost() {
        let mut rs = fresh_state();
        rs.gold = ZEN_WEAVER_ACUPUNCTURE_COST; // exactly 250
        let outcome = zen_weaver_acupuncture(&mut rs);
        assert!(outcome.finished);
        assert_eq!(
            rs.gold, 0,
            "exact-cost gold is spent (< guard, not == / <=)"
        );
    }

    #[test]
    fn all_wave_b_specs_python_names_match_event_ids() {
        let specs = [
            (&REFLECTIONS, "Reflections"),
            (&ROUND_TEA_PARTY, "RoundTeaParty"),
            (&SAPPHIRE_SEED, "SapphireSeed"),
            (&SELF_HELP_BOOK, "SelfHelpBook"),
            (&SPIRIT_GRAFTER, "SpiritGrafter"),
            (&SUNKEN_STATUE, "SunkenStatue"),
            (&SUNKEN_TREASURY, "SunkenTreasury"),
            (&TABLET_OF_TRUTH, "TabletOfTruth"),
            (&TANX, "Tanx"),
            (&TEZCATARA, "Tezcatara"),
            (&THE_LANTERN_KEY, "TheLanternKey"),
            (&THIS_OR_THAT, "ThisOrThat"),
            (&TINKER_TIME, "TinkerTime"),
            (&TRIAL, "Trial"),
            (&UNREST_SITE, "UnrestSite"),
            (&VAKUU, "Vakuu"),
            (&WELLSPRING, "Wellspring"),
            (&WOOD_CARVINGS, "WoodCarvings"),
            (&ZEN_WEAVER, "ZenWeaver"),
        ];
        for (spec, expected_name) in specs {
            assert_eq!(spec.python_name, expected_name);
            assert_eq!(spec.id.python_name(), expected_name);
            assert!(!spec.options.is_empty(), "{expected_name} has no options");
        }
    }
}
