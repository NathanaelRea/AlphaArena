//! Act2-pool events wave A (alphabetical first 10 of 19). Bead
//! `sts2-rs-6ynt.4.6`.
//!
//! Port pin:
//! `sts2-rl-agent@01c094d:sts2_env/events/act2.py`. Wave B
//! (RelicTrader..WhisperingHollow, 9 events) lands via `sts2-rs-6ynt.4.7`.
//!
//! ## Deferral conventions
//!
//! Some handler legs short-circuit to a `finished: true` outcome whose
//! description names the deferred surface, matching the wave-A shared-pool
//! precedent in [`super::shared`]. The remaining deferrals are now tracked
//! under umbrella `sts2-rs-m3n0g` (the old `6ynt.4.*` tokens below were
//! never filed as beads).
//!
//! **Status corrected 2026-06-26** (verified against current bodies):
//! - `6ynt.4.act-gate` — **DONE.** Every `is_allowed` predicate is wired
//!   (`crystal_sphere_allowed`, `allowed_act_2_only`, `fake_merchant_allowed`,
//!   `allowed_act_2_plus`, `ranwid_the_elder_allowed`, …). The per-handler
//!   "deferred to 6ynt.4.act-gate" notes below are stale.
//! - `6ynt.4.deck-add` — the deck-mutation SURFACE exists
//!   (`pending_deck_{removals,transforms,upgrades,enchants}`) and several
//!   handlers use it; the leftover stubs just aren't wired (`sts2-rs-m3n0g.2`).
//! - `6ynt.4.multi-page` — genuinely missing surface (`sts2-rs-m3n0g.3`):
//!   DollRoom 2-doll pick, EndlessConveyor belt loop, FakeMerchant inventory.
//! - `6ynt.4.rng` — event-side relic-pool roll still missing
//!   (`sts2-rs-m3n0g.1`): random doll/relic, uncommon potion, relic-trade pool.
//! - `6ynt.4.potion-add` — `Reward::Potion` LANDED. PotionCourier grab/ransack
//!   are now wired (`sts2-rs-m3n0g.4`); FakeMerchant.throw_foul still routes
//!   through the event→combat bridge (`sts2-rs-m3n0g.5`).

use sts2_core::events::{EventCombatRequest, EventEncounter};
use sts2_core::{
    EventId, EventOptionInfo, EventOutcome, EventVarSpec, RelicId, RelicReward, Reward, RunState,
};

use super::{
    allowed_act_2_only, allowed_act_2_plus, always_allowed, any_enchantable_deck_card,
    crystal_sphere_allowed, endless_conveyor_allowed, fake_merchant_allowed,
    luminous_choir_allowed, morphic_grove_allowed, ranwid_the_elder_allowed, EventOptionSpec,
    EventSpec,
};

// ── CrystalSphere ────────────────────────────────────────────────────

const CRYSTAL_SPHERE_STREAM: &str = "CRYSTAL_SPHERE";

pub const CRYSTAL_SPHERE_BASE_COST: i32 = 50;

const CRYSTAL_SPHERE_UNCOVER_DIVINATIONS: u32 = 3;

const CRYSTAL_SPHERE_PAYMENT_PLAN_DIVINATIONS: u32 = 6;

fn crystal_sphere_rng_and_cost(state: &RunState) -> (sts2_core::dotnet_rng::Rng, i32) {
    let mut rng = state.rng.named(CRYSTAL_SPHERE_STREAM);
    let cost = CRYSTAL_SPHERE_BASE_COST + rng.next_int_exclusive(1, 50);
    (rng, cost)
}

/// The rolled Uncover Future cost (`UncoverFutureCost`).
#[must_use]
pub fn crystal_sphere_pay_cost(state: &RunState) -> i32 {
    crystal_sphere_rng_and_cost(state).1
}

fn crystal_sphere_generate_options(state: &RunState, spec: &EventSpec) -> Vec<EventOptionInfo> {
    let cost = crystal_sphere_pay_cost(state);
    let mut options = super::default_option_info_from_spec(state, spec);
    if let Some(pay) = options.first_mut() {
        pay.label = format!("Uncover Future ({cost}g)");
        pay.description = format!("Spend {cost} gold for 3 divinations.");
    }
    options
}

fn crystal_sphere_pay(state: &mut RunState) -> EventOutcome {
    let (mut rng, cost) = crystal_sphere_rng_and_cost(state);
    state.gold = state.gold.saturating_sub(cost).max(0);
    super::crystal_sphere::play_headless_and_offer(
        state,
        &mut rng,
        CRYSTAL_SPHERE_UNCOVER_DIVINATIONS,
    );
    EventOutcome::finished(format!("Paid {cost} gold and gazed into the sphere."))
}

fn crystal_sphere_debt(state: &mut RunState) -> EventOutcome {
    use sts2_core::cards::CardId;
    let (mut rng, _cost) = crystal_sphere_rng_and_cost(state);
    super::crystal_sphere::add_curse_to_deck(state, CardId::Debt);
    super::crystal_sphere::play_headless_and_offer(
        state,
        &mut rng,
        CRYSTAL_SPHERE_PAYMENT_PLAN_DIVINATIONS,
    );
    EventOutcome::finished("Took the Payment Plan and gazed into the sphere.")
}

const CRYSTAL_SPHERE_OPTIONS: &[EventOptionSpec] = &[
    EventOptionSpec {
        option_id: "pay",
        loc_key: "CRYSTAL_SPHERE.pages.INITIAL.options.UNCOVER_FUTURE",
        default_label: "Uncover Future",
        default_description: "Pay 51-99 gold for 3 divinations.",
        default_vars: &[("UncoverFutureProphesizeCount", EventVarSpec::Int(3))],
        vars_fn: Some(|s| {
            vec![(
                "UncoverFutureCost",
                sts2_core::EventVar::Int(i64::from(crystal_sphere_pay_cost(s))),
            )]
        }),
        title_vars_fn: None,
        handler: crystal_sphere_pay,
    },
    EventOptionSpec {
        option_id: "debt",
        loc_key: "CRYSTAL_SPHERE.pages.INITIAL.options.PAYMENT_PLAN",
        default_label: "Payment Plan",
        default_description: "6 divinations, gain Debt curse.",
        default_vars: &[
            ("CurseTitle", EventVarSpec::Text("Debt")),
            ("PaymentPlanCount", EventVarSpec::Int(6)),
        ],
        vars_fn: None,
        title_vars_fn: None,
        handler: crystal_sphere_debt,
    },
];

pub const CRYSTAL_SPHERE: EventSpec = EventSpec {
    id: EventId::CrystalSphere,
    python_name: "CrystalSphere",
    is_allowed: crystal_sphere_allowed,
    generate_options: crystal_sphere_generate_options,
    options: CRYSTAL_SPHERE_OPTIONS,
};

// ── DollRoom ─────────────────────────────────────────────────────────

pub const DOLL_ROOM_TAKE_TIME_DAMAGE: i32 = 5;
pub const DOLL_ROOM_EXAMINE_DAMAGE: i32 = 15;

const DOLL_ROOM_STREAM: &str = "DOLL_ROOM";

const DOLL_ROOM_DOLLS: [(RelicId, &str); 3] = [
    (RelicId::DaughterOfTheWind, "doll_daughter"),
    (RelicId::MrStruggles, "doll_mr_struggles"),
    (RelicId::BingBong, "doll_bingbong"),
];

fn doll_room_rng(state: &RunState) -> sts2_core::dotnet_rng::Rng {
    state.rng.named(DOLL_ROOM_STREAM)
}

fn doll_room_grant(state: &mut RunState, relic: RelicId) -> EventOutcome {
    state.grant_event_relic(relic);
    EventOutcome::finished("Took a doll home.")
}

fn doll_room_random(state: &mut RunState) -> EventOutcome {
    let mut rng = doll_room_rng(state);
    let idx = rng.next_int_exclusive(0, DOLL_ROOM_DOLLS.len() as i32) as usize;
    doll_room_grant(state, DOLL_ROOM_DOLLS[idx].0)
}

fn doll_room_open_pick(state: &mut RunState, damage: i32, take: usize) -> EventOutcome {
    state.lose_hp(damage);
    let mut codes: Vec<i16> = (0..DOLL_ROOM_DOLLS.len() as i16).collect();
    let mut rng = doll_room_rng(state);
    let entry = |c: i16| DOLL_ROOM_DOLLS[c as usize].0.to_python_name();
    rng.stable_shuffle_by(&mut codes, &|a: i16, b: i16| entry(a).cmp(entry(b)));
    codes.truncate(take);
    state.event_state.scratch = codes;
    state.event_state.page = 1;
    EventOutcome {
        finished: false,
        description: "Choose a doll.".to_string(),
        effects: Vec::new(),
    }
}

fn doll_room_take_time(state: &mut RunState) -> EventOutcome {
    doll_room_open_pick(state, DOLL_ROOM_TAKE_TIME_DAMAGE, 2)
}

fn doll_room_examine(state: &mut RunState) -> EventOutcome {
    doll_room_open_pick(state, DOLL_ROOM_EXAMINE_DAMAGE, 3)
}

fn doll_room_pick_daughter(state: &mut RunState) -> EventOutcome {
    doll_room_grant(state, RelicId::DaughterOfTheWind)
}
fn doll_room_pick_mr_struggles(state: &mut RunState) -> EventOutcome {
    doll_room_grant(state, RelicId::MrStruggles)
}
fn doll_room_pick_bingbong(state: &mut RunState) -> EventOutcome {
    doll_room_grant(state, RelicId::BingBong)
}

/// Multi-page presenter: page 0 = the three approach options; page 1 = the
/// offered dolls (the `StableShuffle`d subset stored in `event_state.scratch`).
fn doll_room_generate_options(state: &RunState, spec: &EventSpec) -> Vec<EventOptionInfo> {
    if state.event_state.page == 1 {
        return state
            .event_state
            .scratch
            .iter()
            .map(|&code| {
                let (relic, option_id) = DOLL_ROOM_DOLLS[code as usize];
                EventOptionInfo {
                    option_id,
                    loc_key: doll_title(relic),
                    vars: Vec::new(),
                    title_vars: Vec::new(),
                    label: format!("{relic:?}"),
                    description: "Take this doll.".to_string(),
                    enabled: true,
                }
            })
            .collect();
    }
    // sls2：第一页只有三个入口选项（选娃娃的三项在第二页才出现）
    super::default_option_info_from_spec(state, spec).into_iter().take(3).collect()
}

fn doll_title(relic: RelicId) -> &'static str {
    match relic {
        RelicId::DaughterOfTheWind => "Daughter of the Wind",
        RelicId::MrStruggles => "Mr. Struggles",
        _ => "Bing Bong",
    }
}

const DOLL_ROOM_OPTIONS: &[EventOptionSpec] = &[
    // ── page 0: the three approaches ──
    EventOptionSpec {
        option_id: "random",
        loc_key: "DOLL_ROOM.pages.INITIAL.options.RANDOM",
        default_label: "Random",
        default_description: "Get a random doll relic.",
        default_vars: &[],
        vars_fn: None,
        title_vars_fn: None,
        handler: doll_room_random,
    },
    EventOptionSpec {
        option_id: "take_time",
        loc_key: "DOLL_ROOM.pages.INITIAL.options.TAKE_SOME_TIME",
        default_label: "Take Some Time",
        default_description: "Take 5 damage, choose from 2 dolls.",
        default_vars: &[(
            "TakeTimeHpLoss",
            EventVarSpec::Int(DOLL_ROOM_TAKE_TIME_DAMAGE as i64),
        )],
        vars_fn: None,
        title_vars_fn: None,
        handler: doll_room_take_time,
    },
    EventOptionSpec {
        option_id: "examine",
        loc_key: "DOLL_ROOM.pages.INITIAL.options.EXAMINE",
        default_label: "Examine",
        default_description: "Take 15 damage, choose from 3 dolls.",
        default_vars: &[(
            "ExamineHpLoss",
            EventVarSpec::Int(DOLL_ROOM_EXAMINE_DAMAGE as i64),
        )],
        vars_fn: None,
        title_vars_fn: None,
        handler: doll_room_examine,
    },
    // ── page 1: pick one of the offered dolls (subset presented per page) ──
    EventOptionSpec {
        option_id: "doll_daughter",
        loc_key: "",
        default_label: "Daughter of the Wind",
        default_description: "Take this doll.",
        default_vars: &[],
        vars_fn: None,
        title_vars_fn: None,
        handler: doll_room_pick_daughter,
    },
    EventOptionSpec {
        option_id: "doll_mr_struggles",
        loc_key: "",
        default_label: "Mr. Struggles",
        default_description: "Take this doll.",
        default_vars: &[],
        vars_fn: None,
        title_vars_fn: None,
        handler: doll_room_pick_mr_struggles,
    },
    EventOptionSpec {
        option_id: "doll_bingbong",
        loc_key: "",
        default_label: "Bing Bong",
        default_description: "Take this doll.",
        default_vars: &[],
        vars_fn: None,
        title_vars_fn: None,
        handler: doll_room_pick_bingbong,
    },
];

pub const DOLL_ROOM: EventSpec = EventSpec {
    id: EventId::DollRoom,
    python_name: "DollRoom",
    is_allowed: allowed_act_2_only,
    generate_options: doll_room_generate_options,
    options: DOLL_ROOM_OPTIONS,
};

// ── EndlessConveyor ──────────────────────────────────────────────────

pub const ENDLESS_CONVEYOR_GRAB_COST: i32 = 40;

const DISH_CAVIAR: i16 = 0;
const DISH_SPICY_SNAPPY: i16 = 1;
const DISH_JELLY_LIVER: i16 = 2;
const DISH_FRIED_EEL: i16 = 3;
const DISH_SUSPICIOUS_CONDIMENT: i16 = 4;
const DISH_CLAM_ROLL: i16 = 5;
const DISH_GOLDEN_FYSH: i16 = 6;
const DISH_SEAPUNK_SALAD: i16 = 7;

const fn dish_option_key(dish: i16) -> &'static str {
    match dish {
        DISH_CAVIAR => "ENDLESS_CONVEYOR.pages.ALL.options.CAVIAR",
        DISH_SPICY_SNAPPY => "ENDLESS_CONVEYOR.pages.ALL.options.SPICY_SNAPPY",
        DISH_JELLY_LIVER => "ENDLESS_CONVEYOR.pages.ALL.options.JELLY_LIVER",
        DISH_FRIED_EEL => "ENDLESS_CONVEYOR.pages.ALL.options.FRIED_EEL",
        DISH_SUSPICIOUS_CONDIMENT => "ENDLESS_CONVEYOR.pages.ALL.options.SUSPICIOUS_CONDIMENT",
        DISH_CLAM_ROLL => "ENDLESS_CONVEYOR.pages.ALL.options.CLAM_ROLL",
        DISH_GOLDEN_FYSH => "ENDLESS_CONVEYOR.pages.ALL.options.GOLDEN_FYSH",
        _ => "ENDLESS_CONVEYOR.pages.ALL.options.SEAPUNK_SALAD",
    }
}

const ENDLESS_CONVEYOR_FYSH_GOLD: i32 = 75;
const ENDLESS_CONVEYOR_CLAM_HEAL: i32 = 10;
const ENDLESS_CONVEYOR_CAVIAR_MAX_HP: i32 = 4;

const ENDLESS_CONVEYOR_STREAM: &str = "ENDLESS_CONVEYOR";

#[derive(Clone, Copy)]
struct ConveyorScratch {
    grabs: i16,
    dish: i16,
    pending: bool,
    skip: i16,
}

fn conveyor_scratch(state: &RunState) -> ConveyorScratch {
    let sc = &state.event_state.scratch;
    if sc.len() < 4 {
        return ConveyorScratch { grabs: 0, dish: -1, pending: true, skip: 0 };
    }
    ConveyorScratch { grabs: sc[0], dish: sc[1], pending: sc[2] != 0, skip: sc[3] }
}

fn conveyor_roll(state: &RunState, sc: ConveyorScratch) -> (ConveyorScratch, sts2_core::dotnet_rng::Rng) {
    let mut rng = state
        .event_state
        .rng
        .clone()
        .unwrap_or_else(|| state.rng.named(ENDLESS_CONVEYOR_STREAM));
    if !sc.pending {
        return (sc, rng);
    }
    for _ in 0..sc.skip {
        let _ = rng.next_int(0, 1);
    }
    let grabs = sc.grabs + 1;
    if grabs % 5 == 0 {
        return (ConveyorScratch { grabs, dish: DISH_SEAPUNK_SALAD, pending: false, skip: 0 }, rng);
    }
    let mut list: Vec<(i16, f32)> = vec![
        (DISH_CAVIAR, 6.0),
        (DISH_SPICY_SNAPPY, 3.0),
        (DISH_JELLY_LIVER, 3.0),
        (DISH_FRIED_EEL, 3.0),
    ];
    let cap = (state.max_potion_slots.max(0) as usize).min(sts2_core::potions::MAX_POTIONS);
    if state.potions.len() < cap {
        list.push((DISH_SUSPICIOUS_CONDIMENT, 3.0));
    }
    // The first dish is rolled before room-entry healing. The dispatcher
    // clears event_entry_hp on the first choice, so later rolls use live HP.
    if state.event_entry_hp.unwrap_or(state.current_hp) != state.max_hp {
        list.push((DISH_CLAM_ROLL, 6.0));
    }
    if grabs > 1 {
        list.push((DISH_GOLDEN_FYSH, 1.0));
    }
    list.retain(|&(d, _)| d != sc.dish);
    let total: f32 = list.iter().map(|&(_, w)| w).sum();
    let r = (rng.next_float(1.0) as f32) * total;
    let mut acc = 0.0f32;
    let mut dish = sc.dish;
    for &(d, w) in &list {
        acc += w;
        if r < acc {
            dish = d;
            break;
        }
    }
    (ConveyorScratch { grabs, dish, pending: false, skip: 0 }, rng)
}

fn conveyor_store(state: &mut RunState, sc: ConveyorScratch, rng: sts2_core::dotnet_rng::Rng) {
    state.event_state.scratch = vec![sc.grabs, sc.dish, i16::from(sc.pending), sc.skip];
    state.event_state.rng = Some(rng);
}

/// 把待抽的菜抽出来并保存，返回当前菜与事件随机数。
fn conveyor_commit(state: &mut RunState) -> (ConveyorScratch, sts2_core::dotnet_rng::Rng) {
    let (sc, rng) = conveyor_roll(state, conveyor_scratch(state));
    conveyor_store(state, sc, rng.clone());
    (sc, rng)
}

/// Keep the opening dish and its RNG position even if the player drinks a
/// potion or the dispatcher clears the entry snapshot before the purchase.
pub(super) fn start_endless_conveyor(state: &mut RunState) {
    conveyor_commit(state);
}

fn endless_conveyor_grab(state: &mut RunState) -> EventOutcome {
    let (sc, mut rng) = conveyor_commit(state);
    if sc.dish != DISH_GOLDEN_FYSH {
        state.gold = state.gold.saturating_sub(ENDLESS_CONVEYOR_GRAB_COST).max(0);
    }
    let mut skip = 0i16;
    match sc.dish {
        DISH_CAVIAR => state.gain_max_hp(ENDLESS_CONVEYOR_CAVIAR_MAX_HP),
        DISH_CLAM_ROLL => {
            let _ = state.heal(ENDLESS_CONVEYOR_CLAM_HEAL);
        }
        DISH_GOLDEN_FYSH => state.gain_gold(ENDLESS_CONVEYOR_FYSH_GOLD),
        DISH_SPICY_SNAPPY => {
            let upgradable: Vec<usize> = state
                .master_deck
                .iter()
                .enumerate()
                .filter_map(|(i, c)| c.is_upgradable().then_some(i))
                .collect();
            if !upgradable.is_empty() {
                let pick = rng.next_int_exclusive(0, upgradable.len() as i32) as usize;
                state.master_deck[upgradable[pick]].upgrade_for(state.game_version);
            }
        }
        DISH_JELLY_LIVER => {
            if !state.master_deck.is_empty() {
                state.pending_deck_transforms.push(sts2_core::PendingDeckTransform {
                    event_stream_roll: Some((ENDLESS_CONVEYOR_STREAM, rng.counter())),
                    ..Default::default()
                });
                skip = 1;
            }
        }
        DISH_FRIED_EEL => {
            let ids = crate::cards::spec_index::roll_colorless_reward_options_no_upgrade(state, 1);
            if let Some(card) = ids
                .into_iter()
                .next()
                .and_then(|id| crate::cards::spec_index::card_pod_from_id(id, false))
            {
                state.add_card_to_deck_with_hooks(card, sts2_core::relic_effects::AddSource::EventGain);
            }
        }
        DISH_SUSPICIOUS_CONDIMENT => {
            let kind = crate::potions::all::roll_event_potion_full_pool(&mut state.rng.rewards, state.character_id);
            if let Some(kind) = kind {
                if state.sls2_stage_rewards {
                    state.pending_rewards.push(Reward::Potion(sts2_core::PotionReward::with_kind(kind)));
                } else {
                    let _ = state.procure_potion(sts2_core::PotionReward::with_kind(kind));
                }
            }
        }
        _ => {
            if let Some(card) = crate::cards::spec_index::card_pod_from_id(sts2_core::cards::CardId::FeedingFrenzyCard, false) {
                state.add_card_to_deck_with_hooks(card, sts2_core::relic_effects::AddSource::EventGain);
            }
        }
    }
    conveyor_store(state, ConveyorScratch { pending: true, skip, ..sc }, rng);
    state.event_state.page = 1;
    EventOutcome {
        finished: false,
        description: "Grabbed a dish.".to_string(),
        effects: Vec::new(),
    }
}

fn endless_conveyor_locked(_state: &mut RunState) -> EventOutcome {
    EventOutcome { finished: false, description: "Locked.".to_string(), effects: Vec::new() }
}

fn endless_conveyor_leave(_state: &mut RunState) -> EventOutcome {
    EventOutcome::finished("Left the conveyor.")
}

fn endless_conveyor_observe(state: &mut RunState) -> EventOutcome {
    let (_, mut rng) = conveyor_commit(state);
    let upgradable: Vec<usize> = state
        .master_deck
        .iter()
        .enumerate()
        .filter_map(|(i, c)| c.is_upgradable().then_some(i))
        .collect();
    if upgradable.is_empty() {
        return EventOutcome::finished("Observed chef — no upgradable card.");
    }
    let pick = rng.next_int_exclusive(0, upgradable.len() as i32) as usize;
    state.master_deck[upgradable[pick]].upgrade_for(state.game_version);
    EventOutcome::finished("Observed chef — upgraded a card.")
}

const ENDLESS_CONVEYOR_OPTIONS: &[EventOptionSpec] = &[
    EventOptionSpec {
        option_id: "grab",
        loc_key: "",
        default_label: "Grab Something (40g)",
        default_description: "Random dish (40g per grab).",
        default_vars: &[],
        vars_fn: None,
        title_vars_fn: None,
        handler: endless_conveyor_grab,
    },
    EventOptionSpec {
        option_id: "locked",
        loc_key: "ENDLESS_CONVEYOR.pages.ALL.options.LOCKED",
        default_label: "Locked",
        default_description: "Not enough gold.",
        default_vars: &[],
        vars_fn: None,
        title_vars_fn: None,
        handler: endless_conveyor_locked,
    },
    EventOptionSpec {
        option_id: "observe",
        loc_key: "ENDLESS_CONVEYOR.pages.INITIAL.options.OBSERVE_CHEF",
        default_label: "Observe Chef",
        default_description: "Upgrade 1 random card (free).",
        default_vars: &[],
        vars_fn: None,
        title_vars_fn: None,
        handler: endless_conveyor_observe,
    },
    EventOptionSpec {
        option_id: "leave",
        loc_key: "ENDLESS_CONVEYOR.pages.GRAB_SOMETHING_OFF_THE_BELT.options.LEAVE",
        default_label: "Leave",
        default_description: "Leave.",
        default_vars: &[],
        vars_fn: None,
        title_vars_fn: None,
        handler: endless_conveyor_leave,
    },
];

/// 当前页：第一个选项是拿菜（金币不够时换成锁定项），第二个是开局页的 Observe Chef 或之后的 Leave。
fn endless_conveyor_options(state: &RunState, spec: &EventSpec) -> Vec<EventOptionInfo> {
    let (sc, _) = conveyor_roll(state, conveyor_scratch(state));
    let all = super::default_option_info_from_spec(state, spec);
    let can_grab = state.gold >= ENDLESS_CONVEYOR_GRAB_COST;
    let second = if state.event_state.page == 0 { "observe" } else { "leave" };
    let mut out = Vec::with_capacity(2);
    for mut info in all.iter().cloned() {
        if info.option_id == "grab" && can_grab {
            info.loc_key = dish_option_key(sc.dish);
            out.insert(0, info);
        } else if info.option_id == "locked" && !can_grab {
            info.enabled = false;
            out.insert(0, info);
        } else if info.option_id == second {
            out.push(info);
        }
    }
    out
}

/// Port pin: `sts2-rl-agent@01c094d:sts2_env/events/act2.py:179`.
/// `is_allowed`: `endless_conveyor_allowed` (`gold >= 105`) — wired.
/// `observe` (1-card upgrade) wired via the event-RNG replay
/// (`CalculateVars→RollDish` NextFloat + `ObserveChef` NextItem) — bead
/// `sts2-rs-778r7`. `grab` belt loop + dish pool stay deferred
/// (`6ynt.4.multi-page` + `6ynt.4.rng`).
pub const ENDLESS_CONVEYOR: EventSpec = EventSpec {
    id: EventId::EndlessConveyor,
    python_name: "EndlessConveyor",
    is_allowed: endless_conveyor_allowed,
    generate_options: endless_conveyor_options,
    options: ENDLESS_CONVEYOR_OPTIONS,
};

// ── FakeMerchant ─────────────────────────────────────────────────────

pub const FAKE_MERCHANT_BUY_COST: i32 = 50;

use sts2_core::shop::fake_merchant_stock;

fn fake_merchant_buy(state: &mut RunState) -> EventOutcome {
    state.gold = state.gold.saturating_sub(FAKE_MERCHANT_BUY_COST);
    let stock = fake_merchant_stock(state);
    let relic = stock.first().copied().unwrap_or(RelicId::FakeAnchor);
    state.grant_event_relic(relic);
    EventOutcome::finished(format!("Bought a fake relic ({FAKE_MERCHANT_BUY_COST}g)."))
}

fn fake_merchant_throw_foul(state: &mut RunState) -> EventOutcome {
    if let Some(pos) = state
        .potions
        .iter()
        .position(|&p| p == sts2_core::potions::PotionKind::FoulPotion)
    {
        let _ = state.remove_potion_from_belt(pos);
    }
    stage_fake_merchant_combat(state);
    EventOutcome {
        finished: false,
        description: "You hurl the foul potion. The merchant drops the act — fight!".to_string(),
        effects: Vec::new(),
    }
}

/// Both the event option and the shop action have already consumed the potion.
pub fn stage_fake_merchant_combat(state: &mut RunState) {
    let mut victory_rewards = vec![Reward::Relic(RelicReward::new(RelicId::FakeMerchantsRug))];
    victory_rewards.extend(
        fake_merchant_stock(state)
            .into_iter()
            // Only unsold relics drop. These fakes are unique to this shop,
            // and purchases remain owned even if the shelf was closed.
            .filter(|id| !state.relics.contains(id))
            .map(|id| Reward::Relic(RelicReward::new(id))),
    );
    state.event_combat = Some(EventCombatRequest::no_resume(
        EventEncounter::FakeMerchant,
        EventId::FakeMerchant,
        victory_rewards,
    ));
}

fn fake_merchant_generate_options(state: &RunState, spec: &EventSpec) -> Vec<EventOptionInfo> {
    let can_buy = state.gold >= FAKE_MERCHANT_BUY_COST && !fake_merchant_stock(state).is_empty();
    let has_foul = state
        .potions
        .contains(&sts2_core::potions::PotionKind::FoulPotion);
    let mut options = super::default_option_info_from_spec(state, spec);
    for opt in &mut options {
        opt.enabled = match opt.option_id {
            "buy" => can_buy,
            "throw_foul" => has_foul,
            _ => true,
        };
    }
    options
}

fn fake_merchant_leave(_state: &mut RunState) -> EventOutcome {
    EventOutcome::finished("Left the fake merchant.")
}

const FAKE_MERCHANT_OPTIONS: &[EventOptionSpec] = &[
    EventOptionSpec {
        option_id: "buy",
        loc_key: "",
        default_label: "Buy a Relic (50g)",
        default_description: "Purchase a fake relic.",
        default_vars: &[],
        vars_fn: None,
        title_vars_fn: None,
        handler: fake_merchant_buy,
    },
    EventOptionSpec {
        option_id: "throw_foul",
        loc_key: "",
        default_label: "Throw Foul Potion",
        default_description: "Fight for real rewards.",
        default_vars: &[],
        vars_fn: None,
        title_vars_fn: None,
        handler: fake_merchant_throw_foul,
    },
    EventOptionSpec {
        option_id: "leave",
        loc_key: "",
        default_label: "Leave",
        default_description: "Leave the merchant.",
        default_vars: &[],
        vars_fn: None,
        title_vars_fn: None,
        handler: fake_merchant_leave,
    },
];

/// Port pin: `sts2-rl-agent@01c094d:sts2_env/events/act2.py:303`.
/// `is_allowed`: `fake_merchant_allowed`
/// (`current_act_index >= 1 && (gold >= 100 || has_foul)`) — wired.
/// `buy` needs 50 gold and `throw_foul` a held Foul Potion (GH #885).
pub const FAKE_MERCHANT: EventSpec = EventSpec {
    id: EventId::FakeMerchant,
    python_name: "FakeMerchant",
    is_allowed: fake_merchant_allowed,
    generate_options: fake_merchant_generate_options,
    options: FAKE_MERCHANT_OPTIONS,
};

// ── FieldOfManSizedHoles ─────────────────────────────────────────────

fn field_of_man_sized_holes_resist(state: &mut RunState) -> EventOutcome {
    use sts2_core::cards::CardId;
    let normality = crate::cards::spec_index::card_pod_from_id(CardId::Normality, false);
    if state.interactive_card_removal {
        state.pending_deck_removals += 2;
        if let Some(card) = normality {
            state.pending_post_removal_cards.push(card);
        }
    } else {
        let _ = state.remove_cards_from_deck(2);
        if let Some(card) = normality {
            state.add_card_to_deck_with_hooks(card, sts2_core::relic_effects::AddSource::EventGain);
        }
    }
    EventOutcome::finished("Resisted — removed 2 cards and gained a Normality curse.")
}

fn field_of_man_can_enchant(c: &sts2_core::cards::Card) -> bool {
    use sts2_core::cards::CardType;
    !matches!(c.card_type, CardType::Status | CardType::Curse)
        && c.enchantments.is_empty()
        && c.cost >= 0
}

fn field_of_man_sized_holes_enter(state: &mut RunState) -> EventOutcome {
    use sts2_core::cards::EnchantmentId;
    let eligible = state
        .master_deck
        .iter()
        .filter(|c| field_of_man_can_enchant(c))
        .count();
    if state.interactive_card_transform && eligible > 1 {
        state
            .pending_deck_enchants
            .push(sts2_core::PendingDeckEnchant {
                enchantment: EnchantmentId::PerfectFit,
                amount: 1,
                type_restriction: None,
                secondary_type: None,
            });
        EventOutcome::finished("Pick a card to enchant with Perfect Fit.")
    } else {
        if let Some(card) = state
            .master_deck
            .iter_mut()
            .find(|c| field_of_man_can_enchant(c))
        {
            card.enchantments.push((EnchantmentId::PerfectFit, 1));
        }
        EventOutcome::finished("Enchanted a card with Perfect Fit.")
    }
}

const FIELD_OF_MAN_SIZED_HOLES_OPTIONS: &[EventOptionSpec] = &[
    EventOptionSpec {
        option_id: "resist",
        loc_key: "FIELD_OF_MAN_SIZED_HOLES.pages.INITIAL.options.RESIST",
        default_label: "Resist",
        default_description: "Remove 2 cards, gain Normality curse.",
        default_vars: &[
            ("Cards", EventVarSpec::Int(2)),
            ("ResistCurse", EventVarSpec::Text("Normality")),
        ],
        vars_fn: None,
        title_vars_fn: None,
        handler: field_of_man_sized_holes_resist,
    },
    EventOptionSpec {
        option_id: "enter",
        loc_key: "FIELD_OF_MAN_SIZED_HOLES.pages.INITIAL.options.ENTER_YOUR_HOLE",
        default_label: "Enter Your Hole",
        default_description: "Enchant a card with Perfect Fit.",
        default_vars: &[("Enchantment", EventVarSpec::Text("Perfect Fit"))],
        vars_fn: None,
        title_vars_fn: None,
        handler: field_of_man_sized_holes_enter,
    },
];

/// Port pin: `sts2-rl-agent@01c094d:sts2_env/events/act2.py:436`.
/// `is_allowed`: `any_enchantable_deck_card` (`any(can_enchant_card)`) — wired.
/// resist (remove 2 + Normality) / enter (PerfectFit enchant) wired via the
/// deck-mutation surface (`sts2-rs-m3n0g.2`).
pub const FIELD_OF_MAN_SIZED_HOLES: EventSpec = EventSpec {
    id: EventId::FieldOfManSizedHoles,
    python_name: "FieldOfManSizedHoles",
    is_allowed: any_enchantable_deck_card,
    generate_options: super::default_option_info_from_spec,
    options: FIELD_OF_MAN_SIZED_HOLES_OPTIONS,
};

// ── JungleMazeAdventure ──────────────────────────────────────────────

pub const JUNGLE_MAZE_SOLO_DAMAGE: i32 = 18;
const JUNGLE_MAZE_SOLO_GOLD_BASE: f64 = 150.0;
const JUNGLE_MAZE_JOIN_GOLD_BASE: f64 = 50.0;

fn jungle_maze_gold(rs: &RunState) -> (i32, i32) {
    let (solo, join) = jungle_maze_gold_exact(rs);
    (solo as i32, join as i32)
}

/// The unrounded rolls: the game floors only after gold multipliers apply.
fn jungle_maze_gold_exact(rs: &RunState) -> (f64, f64) {
    let mut rng = rs.rng.named("JUNGLE_MAZE_ADVENTURE");
    let solo = JUNGLE_MAZE_SOLO_GOLD_BASE + f64::from(rng.next_float_range(-15.0, 15.0) as f32);
    let join = JUNGLE_MAZE_JOIN_GOLD_BASE + f64::from(rng.next_float_range(-15.0, 15.0) as f32);
    (solo, join)
}

fn jungle_maze_generate_options(state: &RunState, _spec: &EventSpec) -> Vec<EventOptionInfo> {
    let (solo_gold, join_gold) = jungle_maze_gold(state);
    vec![
        EventOptionInfo {
            option_id: "solo",
            loc_key: "JUNGLE_MAZE_ADVENTURE.pages.INITIAL.options.SOLO_QUEST",
            vars: Vec::new(),
            title_vars: Vec::new(),
            label: "Solo Quest".to_string(),
            description: format!("Take {JUNGLE_MAZE_SOLO_DAMAGE} damage, gain {solo_gold} gold."),
            enabled: true,
        },
        EventOptionInfo {
            option_id: "join",
            loc_key: "JUNGLE_MAZE_ADVENTURE.pages.INITIAL.options.JOIN_FORCES",
            vars: Vec::new(),
            title_vars: Vec::new(),
            label: "Join Forces".to_string(),
            description: format!("Gain {join_gold} gold."),
            enabled: true,
        },
    ]
}

fn jungle_maze_solo(state: &mut RunState) -> EventOutcome {
    let (solo_gold, _join) = jungle_maze_gold(state);
    let lost = state.lose_hp(JUNGLE_MAZE_SOLO_DAMAGE);
    state.gain_gold_fractional(jungle_maze_gold_exact(state).0);
    EventOutcome::finished(format!("Took {lost} damage, gained {solo_gold} gold."))
}

fn jungle_maze_join(state: &mut RunState) -> EventOutcome {
    let (_solo, join_gold) = jungle_maze_gold(state);
    state.gain_gold_fractional(jungle_maze_gold_exact(state).1);
    EventOutcome::finished(format!("Gained {join_gold} gold."))
}

const JUNGLE_MAZE_OPTIONS: &[EventOptionSpec] = &[
    EventOptionSpec {
        option_id: "solo",
        loc_key: "JUNGLE_MAZE_ADVENTURE.pages.INITIAL.options.SOLO_QUEST",
        default_label: "Solo Quest",
        default_description: "Take 18 damage, gain ~150 gold.",
        default_vars: &[("SoloHp", EventVarSpec::Int(JUNGLE_MAZE_SOLO_DAMAGE as i64))],
        vars_fn: Some(|s| vec![("SoloGold", jungle_maze_gold(s).0.into())]),
        title_vars_fn: None,
        handler: jungle_maze_solo,
    },
    EventOptionSpec {
        option_id: "join",
        loc_key: "JUNGLE_MAZE_ADVENTURE.pages.INITIAL.options.JOIN_FORCES",
        default_label: "Join Forces",
        default_description: "Gain ~50 gold.",
        default_vars: &[],
        vars_fn: Some(|s| vec![("JoinForcesGold", jungle_maze_gold(s).1.into())]),
        title_vars_fn: None,
        handler: jungle_maze_join,
    },
];

/// Port pin: `sts2-rl-agent@01c094d:sts2_env/events/act2.py:505`.
pub const JUNGLE_MAZE_ADVENTURE: EventSpec = EventSpec {
    id: EventId::JungleMazeAdventure,
    python_name: "JungleMazeAdventure",
    is_allowed: always_allowed,
    generate_options: jungle_maze_generate_options,
    options: JUNGLE_MAZE_OPTIONS,
};

// ── LuminousChoir ────────────────────────────────────────────────────

pub const LUMINOUS_CHOIR_TRIBUTE_BASE_COST: i32 = 149;
pub const LUMINOUS_CHOIR_STREAM: &str = "LUMINOUS_CHOIR";
pub const LUMINOUS_CHOIR_FALLBACK_RELIC: RelicId = RelicId::Circlet;

fn luminous_choir_rolled_cost(state: &RunState) -> i32 {
    let mut rng = state.rng.named(LUMINOUS_CHOIR_STREAM);
    LUMINOUS_CHOIR_TRIBUTE_BASE_COST - rng.next_int_exclusive(0, 50)
}

fn luminous_choir_generate_options(state: &RunState, _spec: &EventSpec) -> Vec<EventOptionInfo> {
    let cost = luminous_choir_rolled_cost(state);
    vec![
        EventOptionInfo {
            option_id: "reach",
            loc_key: "LUMINOUS_CHOIR.pages.INITIAL.options.REACH_INTO_THE_FLESH",
            vars: Vec::new(),
            title_vars: Vec::new(),
            label: "Reach Into the Flesh".to_string(),
            description: "Remove 2 cards, gain Spore Mind curse.".to_string(),
            enabled: true,
        },
        EventOptionInfo {
            option_id: "tribute",
            loc_key: "LUMINOUS_CHOIR.pages.INITIAL.options.OFFER_TRIBUTE",
            vars: Vec::new(),
            title_vars: Vec::new(),
            label: if state.gold >= cost {
                format!("Offer Tribute ({cost}g)")
            } else {
                "Offer Tribute".to_string()
            },
            description: "Gain a relic.".to_string(),
            enabled: state.gold >= cost,
        },
    ]
}

fn luminous_choir_reach(state: &mut RunState) -> EventOutcome {
    use sts2_core::cards::CardId;
    let spore_mind = crate::cards::spec_index::card_pod_from_id(CardId::SporeMind, false);
    if state.interactive_card_removal {
        // Surface a removal `card_select` (the run loop offers RemoveDeckCard per
        // deck card while `pending_deck_removals > 0`); the deferred Spore Mind
        // lands once both picks complete.
        state.pending_deck_removals += 2;
        if let Some(card) = spore_mind {
            state.pending_post_removal_cards.push(card);
        }
    } else {
        // Parity-fuzz / headless auto mode: remove from the deck front + add the
        // curse immediately.
        let _ = state.remove_cards_from_deck(2);
        if let Some(card) = spore_mind {
            state.add_card_to_deck_with_hooks(card, sts2_core::relic_effects::AddSource::EventGain);
        }
    }
    EventOutcome::finished("Reached into the flesh — removed 2 cards and gained Spore Mind.")
}

fn luminous_choir_tribute(state: &mut RunState) -> EventOutcome {
    let cost = luminous_choir_rolled_cost(state);
    state.gold = state.gold.saturating_sub(cost);
    let rarity = state.roll_reward_relic_rarity();
    let relic = state
        .pop_relic_from_grab_bag(rarity)
        .unwrap_or(LUMINOUS_CHOIR_FALLBACK_RELIC);
    state.grant_event_relic(relic);
    EventOutcome::finished(format!("Paid {cost}g — gained a relic."))
}

const LUMINOUS_CHOIR_OPTIONS: &[EventOptionSpec] = &[
    EventOptionSpec {
        option_id: "reach",
        loc_key: "LUMINOUS_CHOIR.pages.INITIAL.options.REACH_INTO_THE_FLESH",
        default_label: "Reach Into the Flesh",
        default_description: "Remove 2 cards, gain Spore Mind curse.",
        default_vars: &[],
        vars_fn: None,
        title_vars_fn: None,
        handler: luminous_choir_reach,
    },
    EventOptionSpec {
        option_id: "tribute",
        loc_key: "LUMINOUS_CHOIR.pages.INITIAL.options.OFFER_TRIBUTE",
        default_label: "Offer Tribute",
        default_description: "Pay ~125g for a relic.",
        default_vars: &[],
        vars_fn: Some(|s| vec![("Gold", luminous_choir_rolled_cost(s).into())]),
        title_vars_fn: None,
        handler: luminous_choir_tribute,
    },
];

/// Port pin: `sts2-rl-agent@01c094d:sts2_env/events/act2.py:545`.
/// `is_allowed`: `luminous_choir_allowed` (`gold >= 149`) — wired.
pub const LUMINOUS_CHOIR: EventSpec = EventSpec {
    id: EventId::LuminousChoir,
    python_name: "LuminousChoir",
    is_allowed: luminous_choir_allowed,
    generate_options: luminous_choir_generate_options,
    options: LUMINOUS_CHOIR_OPTIONS,
};

// ── MorphicGrove ─────────────────────────────────────────────────────

pub const MORPHIC_GROVE_GROUP_COST: i32 = 100;
/// `MorphicGrove::loner` Max HP gain (`act2.py:658`).
pub const MORPHIC_GROVE_LONER_MAX_HP: i32 = 5;
pub const MORPHIC_GROVE_TRANSFORM_COUNT: usize = 2;

const MORPHIC_GROVE_STREAM: &str = "MORPHIC_GROVE";

fn morphic_grove_group(state: &mut RunState) -> EventOutcome {
    let lost = state.gold;
    state.gold = 0;
    if state.interactive_card_transform {
        for skip_reads in 0..MORPHIC_GROVE_TRANSFORM_COUNT {
            state
                .pending_deck_transforms
                .push(sts2_core::PendingDeckTransform {
                    event_stream_roll: Some((MORPHIC_GROVE_STREAM, skip_reads as u32)),
                    ..Default::default()
                });
        }
        EventOutcome::finished(format!("Lost {lost}g (all); pick 2 cards to transform."))
    } else {
        let mut done = 0;
        for skip_reads in 0..MORPHIC_GROVE_TRANSFORM_COUNT {
            let Some(original) = state.master_deck.first().map(|c| c.card_id) else {
                break;
            };
            if let Some(new_id) = crate::cards::spec_index::roll_transform_replacement_event_stream(
                state,
                state.character_id,
                original,
                MORPHIC_GROVE_STREAM,
                skip_reads as u32,
            ) {
                if let Some(card) = crate::cards::spec_index::card_pod_from_id(new_id, false) {
                    state.master_deck.remove(0);
                    state.add_card_to_deck_with_hooks(
                        card,
                        sts2_core::relic_effects::AddSource::EventGain,
                    );
                    done += 1;
                }
            } else {
                break;
            }
        }
        EventOutcome::finished(format!("Lost {lost}g (all); transformed {done} cards."))
    }
}

fn morphic_grove_loner(state: &mut RunState) -> EventOutcome {
    state.gain_max_hp(MORPHIC_GROVE_LONER_MAX_HP);
    EventOutcome::finished(format!("Gained {MORPHIC_GROVE_LONER_MAX_HP} Max HP."))
}

const MORPHIC_GROVE_OPTIONS: &[EventOptionSpec] = &[
    EventOptionSpec {
        option_id: "group",
        loc_key: "MORPHIC_GROVE.pages.INITIAL.options.GROUP",
        default_label: "Group",
        default_description: "Lose all gold, transform 2 cards (unlocked at 100g+).",
        default_vars: &[],
        vars_fn: None,
        title_vars_fn: None,
        handler: morphic_grove_group,
    },
    EventOptionSpec {
        option_id: "loner",
        loc_key: "MORPHIC_GROVE.pages.INITIAL.options.LONER",
        default_label: "Loner",
        default_description: "Gain 5 Max HP.",
        default_vars: &[(
            "MaxHp",
            EventVarSpec::Int(MORPHIC_GROVE_LONER_MAX_HP as i64),
        )],
        vars_fn: None,
        title_vars_fn: None,
        handler: morphic_grove_loner,
    },
];

/// Port pin: `sts2-rl-agent@01c094d:sts2_env/events/act2.py:613`.
/// `is_allowed`: `morphic_grove_allowed` (`gold >= 100`) — wired.
pub const MORPHIC_GROVE: EventSpec = EventSpec {
    id: EventId::MorphicGrove,
    python_name: "MorphicGrove",
    is_allowed: morphic_grove_allowed,
    generate_options: super::default_option_info_from_spec,
    options: MORPHIC_GROVE_OPTIONS,
};

// ── PotionCourier ────────────────────────────────────────────────────

pub const POTION_COURIER_FOUL_POTIONS: usize = 3;

fn potion_courier_grab(state: &mut RunState) -> EventOutcome {
    use sts2_core::{potions::PotionKind, PotionReward, Reward};
    for _ in 0..POTION_COURIER_FOUL_POTIONS {
        state
            .pending_rewards
            .push(Reward::Potion(PotionReward::with_kind(
                PotionKind::FoulPotion,
            )));
    }
    EventOutcome::finished("Grabbed 3 Foul Potions.")
}

fn potion_courier_ransack(state: &mut RunState) -> EventOutcome {
    use sts2_core::{PotionReward, Reward};
    if let Some(kind) = crate::potions::all::roll_event_potion_full_pool_uncommon(
        &mut state.rng.rewards,
        state.character_id,
    ) {
        state
            .pending_rewards
            .push(Reward::Potion(PotionReward::with_kind(kind)));
    }
    EventOutcome::finished("Ransacked the courier — gained an uncommon potion.")
}

const POTION_COURIER_OPTIONS: &[EventOptionSpec] = &[
    EventOptionSpec {
        option_id: "grab",
        loc_key: "POTION_COURIER.pages.INITIAL.options.GRAB_POTIONS",
        default_label: "Grab Potions",
        default_description: "Gain 3 Foul Potions.",
        default_vars: &[(
            "FoulPotions",
            EventVarSpec::Int(POTION_COURIER_FOUL_POTIONS as i64),
        )],
        vars_fn: None,
        title_vars_fn: None,
        handler: potion_courier_grab,
    },
    EventOptionSpec {
        option_id: "ransack",
        loc_key: "POTION_COURIER.pages.INITIAL.options.RANSACK",
        default_label: "Ransack",
        default_description: "Gain 1 uncommon potion.",
        default_vars: &[],
        vars_fn: None,
        title_vars_fn: None,
        handler: potion_courier_ransack,
    },
];

/// Port pin: `sts2-rl-agent@01c094d:sts2_env/events/act2.py:664`.
/// `is_allowed`: `allowed_act_2_plus` (`current_act_index > 0`) — wired.
/// grab/ransack potion-add wired via `Reward::Potion` (`sts2-rs-m3n0g.4`).
pub const POTION_COURIER: EventSpec = EventSpec {
    id: EventId::PotionCourier,
    python_name: "PotionCourier",
    is_allowed: allowed_act_2_plus,
    generate_options: super::default_option_info_from_spec,
    options: POTION_COURIER_OPTIONS,
};

// ── RanwidTheElder ───────────────────────────────────────────────────

/// `RanwidTheElder::gold` cost (`act2.py:750`).
pub const RANWID_GOLD_COST: i32 = 100;

const RANWID_STREAM: &str = "RANWID_THE_ELDER";

fn ranwid_asks_for(state: &RunState) -> (Option<usize>, Option<RelicId>) {
    let mut rng = state.rng.named(RANWID_STREAM);
    let potion = (!state.potions.is_empty()).then(|| {
        let len = i32::try_from(state.potions.len()).unwrap_or(1);
        usize::try_from(rng.next_int_exclusive(0, len)).unwrap_or(0)
    });
    let tradable: Vec<RelicId> = state
        .relics
        .iter()
        .copied()
        .filter(|&id| super::relic_trader_can_take(state, id))
        .collect();
    let relic = (!tradable.is_empty()).then(|| {
        let len = i32::try_from(tradable.len()).unwrap_or(1);
        tradable[usize::try_from(rng.next_int_exclusive(0, len)).unwrap_or(0)]
    });
    (potion, relic)
}

fn ranwid_grant_front_relic(state: &mut RunState) {
    let rarity = state.roll_reward_relic_rarity();
    if let Some(id) = state.pop_relic_from_grab_bag(rarity) {
        state.grant_event_relic(id);
    }
}

fn ranwid_potion(state: &mut RunState) -> EventOutcome {
    if let (Some(idx), _) = ranwid_asks_for(state) {
        state.remove_potion_from_belt(idx);
    }
    ranwid_grant_front_relic(state);
    EventOutcome::finished("Gave Ranwid a potion for a relic.")
}

fn ranwid_gold(state: &mut RunState) -> EventOutcome {
    state.gold = state.gold.saturating_sub(RANWID_GOLD_COST);
    ranwid_grant_front_relic(state);
    EventOutcome::finished(format!("Gave Ranwid {RANWID_GOLD_COST}g for a relic."))
}

fn ranwid_relic(state: &mut RunState) -> EventOutcome {
    if let (_, Some(id)) = ranwid_asks_for(state) {
        state.lose_relic(id);
    }
    for _ in 0..2 {
        ranwid_grant_front_relic(state);
    }
    EventOutcome::finished("Gave Ranwid a relic for two.")
}

/// `{Potion}` / `{Relic}`: the option TITLES name what Ranwid is asking for
/// ("Give Fire Potion"). Empty when there is nothing to give, so the option
/// falls back to the shorthand rather than printing a bare variable.
fn ranwid_vars(state: &RunState, want_relic: bool) -> Vec<(&'static str, sts2_core::EventVar)> {
    let (potion, relic) = ranwid_asks_for(state);
    if want_relic {
        relic
            .map(|id| {
                (
                    "Relic",
                    sts2_core::EventVar::Text(format!("{}.title", id.to_python_name())),
                )
            })
            .into_iter()
            .collect()
    } else {
        potion
            .map(|idx| {
                (
                    "Potion",
                    sts2_core::EventVar::Text(format!(
                        "{}.title",
                        state.potions[idx].python_name()
                    )),
                )
            })
            .into_iter()
            .collect()
    }
}

const RANWID_OPTIONS: &[EventOptionSpec] = &[
    EventOptionSpec {
        option_id: "potion",
        loc_key: "RANWID_THE_ELDER.pages.INITIAL.options.POTION",
        default_label: "Give a Potion",
        default_description: "Lose a potion, gain a relic.",
        default_vars: &[],
        vars_fn: Some(|s| ranwid_vars(s, false)),
        title_vars_fn: None,
        handler: ranwid_potion,
    },
    EventOptionSpec {
        option_id: "gold",
        loc_key: "RANWID_THE_ELDER.pages.INITIAL.options.GOLD",
        default_label: "Give 100 Gold",
        default_description: "Lose 100g, gain a relic.",
        default_vars: &[("Gold", EventVarSpec::Int(RANWID_GOLD_COST as i64))],
        vars_fn: None,
        title_vars_fn: None,
        handler: ranwid_gold,
    },
    EventOptionSpec {
        option_id: "relic",
        loc_key: "RANWID_THE_ELDER.pages.INITIAL.options.RELIC",
        default_label: "Give a Relic",
        default_description: "Lose a relic, gain 2 relics.",
        default_vars: &[],
        vars_fn: Some(|s| ranwid_vars(s, true)),
        title_vars_fn: None,
        handler: ranwid_relic,
    },
];

/// Port pin: `sts2-rl-agent@01c094d:sts2_env/events/act2.py:695`.
/// `is_allowed`: `ranwid_the_elder_allowed`
/// (`current_act_index > 0 && gold >= 100 && held_potions && relics`) — wired.
pub const RANWID_THE_ELDER: EventSpec = EventSpec {
    id: EventId::RanwidTheElder,
    python_name: "RanwidTheElder",
    is_allowed: ranwid_the_elder_allowed,
    generate_options: super::default_option_info_from_spec,
    options: RANWID_OPTIONS,
};

#[cfg(test)]
mod tests {
    use super::*;

    fn rs_with_gold(gold: i32) -> RunState {
        let mut rs = RunState::new();
        rs.gold = gold;
        rs
    }

    // ── DollRoom multi-page (m3n0g.3) ──────────────────────────────

    #[test]
    fn doll_room_random_obtains_one_doll_and_finishes() {
        let mut rs = RunState::new();
        rs.direct_event_relic_grant = true;
        let before = rs.relics.len();
        let out = doll_room_random(&mut rs);
        assert!(
            out.finished,
            "random doll finishes immediately (single page)"
        );
        assert_eq!(rs.relics.len(), before + 1, "exactly one doll obtained");
        let granted = *rs.relics.last().unwrap();
        assert!(
            DOLL_ROOM_DOLLS.iter().any(|(r, _)| *r == granted),
            "granted relic {granted:?} must be one of the three dolls",
        );
        // The roll is a pure function of the run seed.
        let mut rs2 = RunState::new();
        rs2.direct_event_relic_grant = true;
        let _ = doll_room_random(&mut rs2);
        assert_eq!(rs2.relics.last(), Some(&granted), "roll is deterministic");
    }

    #[test]
    fn doll_room_take_time_opens_two_doll_page_without_finishing() {
        let mut rs = RunState::new();
        rs.current_hp = 50;
        let out = doll_room_take_time(&mut rs);
        assert!(!out.finished, "take-time lingers for the doll-pick page");
        assert_eq!(rs.current_hp, 50 - DOLL_ROOM_TAKE_TIME_DAMAGE);
        assert_eq!(rs.event_state.page, 1, "advanced to the pick page");
        let opts = doll_room_generate_options(&rs, &DOLL_ROOM);
        assert_eq!(opts.len(), 2, "Take Some Time offers 2 dolls");
        assert!(opts.iter().all(|o| o.enabled));
    }

    #[test]
    fn doll_room_take_time_shuffles_in_entry_order_both_versions() {
        for (seed, version) in (0..32).flat_map(|seed| {
            [
                sts2_core::GameVersion::V0_107_1,
                sts2_core::GameVersion::V0_111_0,
            ]
            .map(|v| (seed, v))
        }) {
            let mut rs = RunState::new();
            rs.game_version = version;
            rs.rng = sts2_core::run_rng_set::RunRngSet::new_for(rs.game_version, seed);
            rs.current_hp = 50;
            let mut expected: Vec<i16> = vec![2, 0, 1];
            doll_room_rng(&rs).shuffle(&mut expected);
            expected.truncate(2);
            let _ = doll_room_take_time(&mut rs);
            assert_eq!(rs.event_state.scratch, expected, "seed {seed} {version:?}");
        }
    }

    #[test]
    fn doll_room_examine_opens_three_doll_page_without_finishing() {
        let mut rs = RunState::new();
        rs.current_hp = 60;
        let out = doll_room_examine(&mut rs);
        assert!(!out.finished);
        assert_eq!(rs.current_hp, 60 - DOLL_ROOM_EXAMINE_DAMAGE);
        assert_eq!(rs.event_state.page, 1);
        let opts = doll_room_generate_options(&rs, &DOLL_ROOM);
        assert_eq!(opts.len(), 3, "Examine offers all 3 dolls");
    }

    #[test]
    fn doll_room_page1_pick_grants_the_chosen_doll_and_finishes() {
        let mut rs = RunState::new();
        rs.direct_event_relic_grant = true;
        rs.event_state.page = 1;
        let before = rs.relics.len();
        let out = doll_room_pick_mr_struggles(&mut rs);
        assert!(out.finished, "picking a doll finishes the event");
        assert_eq!(rs.relics.len(), before + 1);
        assert!(rs.relics.contains(&RelicId::MrStruggles));
    }

    // ── CrystalSphere (GH #817) ────────────────────────────────────

    #[test]
    fn crystal_sphere_cost_is_fifty_plus_first_event_rng_draw() {
        for seed in 0..20u32 {
            let mut rs = RunState::new();
            rs.rng = sts2_core::RunRngSet::new(seed as i32 * 7919 + 13);
            let mut rng = rs.rng.named("CRYSTAL_SPHERE");
            let want = 50 + rng.next_int_exclusive(1, 50);
            let cost = crystal_sphere_pay_cost(&rs);
            assert_eq!(cost, want);
            assert!((51..=99).contains(&cost));
        }
    }

    /// Uncover Future spends the rolled cost (and only gains gold back from
    /// revealed gold items, 10 or 30 each).
    #[test]
    fn crystal_sphere_pay_deducts_rolled_cost() {
        let mut rs = rs_with_gold(200);
        let cost = crystal_sphere_pay_cost(&rs);
        let outcome = (CRYSTAL_SPHERE.options[0].handler)(&mut rs);
        assert!(outcome.finished);
        let gained = rs.gold - (200 - cost);
        assert!(
            (0..=5 * 10 + 2 * 30).contains(&gained) && gained % 10 == 0,
            "gold after paying {cost}: {}",
            rs.gold
        );
        assert!(
            !rs.master_deck
                .iter()
                .any(|c| c.card_id == sts2_core::cards::CardId::Debt),
            "no Debt on Uncover Future"
        );
    }

    /// Payment Plan adds Debt first and charges no gold.
    #[test]
    fn crystal_sphere_debt_adds_debt_curse_without_spending_gold() {
        use sts2_core::cards::CardId;
        let mut rs = rs_with_gold(50);
        let deck_before = rs.master_deck.len();
        let outcome = (CRYSTAL_SPHERE.options[1].handler)(&mut rs);
        assert!(outcome.finished);
        assert!(rs.gold >= 50, "Payment Plan charges no gold");
        assert_eq!(
            rs.master_deck[deck_before].card_id,
            CardId::Debt,
            "Debt first"
        );
    }

    #[test]
    fn crystal_sphere_options_are_ungated_and_carry_the_cost() {
        let rs = rs_with_gold(0);
        let opts = (CRYSTAL_SPHERE.generate_options)(&rs, &CRYSTAL_SPHERE);
        assert_eq!(opts.len(), 2);
        assert!(opts.iter().all(|o| o.enabled));
        let cost = crystal_sphere_pay_cost(&rs);
        assert!(opts[0].vars.contains(&(
            "UncoverFutureCost",
            sts2_core::EventVar::Int(i64::from(cost))
        )));
    }

    // ── DollRoom ───────────────────────────────────────────────────

    #[test]
    fn doll_room_random_queues_relic_reward() {
        // Without `direct_event_relic_grant`, grant_event_relic defers to
        // the relic-reward queue (the run-loop drains it).
        let mut rs = RunState::new();
        let outcome = (DOLL_ROOM.options[0].handler)(&mut rs);
        assert!(outcome.finished);
        assert_eq!(rs.relic_rewards.len(), 1);
    }

    // (take_time / examine no longer finish-and-queue — they open the
    // multi-page doll-pick sub-page; see the multi-page tests above.)

    // ── EndlessConveyor ────────────────────────────────────────────

    #[test]
    fn endless_conveyor_fixes_first_dish_before_planisphere_heals() {
        use crate::events::dispatch::{bind_pending_event_callback, present, resolve_by_index};
        use sts2_core::map::{MapCoord, MapPointType};
        use sts2_core::potions::PotionKind;
        use sts2_core::runstate::{Room, RoomType};

        crate::relics::dispatch::ensure_installed();
        crate::cards::dispatch::ensure_installed();
        let mut rs = rs_with_gold(150);
        rs.sls2_real_mode = true;
        rs.game_version = sts2_core::GameVersion::V0_111_0;
        rs.rng = sts2_core::RunRngSet::new_for(
            rs.game_version,
            rs.game_version.run_seed_hash("AA65047"),
        );
        rs.acts[0].event_ids_shuffled = vec!["EndlessConveyor"];
        rs.relics.push(RelicId::Planisphere);
        rs.max_potion_slots = 2;
        rs.potions = vec![PotionKind::EntropicBrew, PotionKind::BloodPotion];
        rs.current_hp = rs.max_hp - 1;
        rs.enter_room(Room::at(MapCoord::new(0, 1), MapPointType::Unknown, RoomType::Event));
        assert_eq!(rs.current_hp, rs.max_hp);
        bind_pending_event_callback(&mut rs);

        // At full HP the same roll would give Jelly Liver (a transform).
        assert_eq!(present(&rs).unwrap()[0].loc_key, dish_option_key(DISH_FRIED_EEL));
        resolve_by_index(&mut rs, 0).unwrap();
        assert_eq!(rs.master_deck.len(), 1);
        assert_eq!(rs.event_state.rng.as_ref().unwrap().counter(), 1);
        assert_eq!(present(&rs).unwrap()[0].loc_key, dish_option_key(DISH_SPICY_SNAPPY));
    }

    #[test]
    fn endless_conveyor_grab_deducts_grab_cost() {
        let mut rs = rs_with_gold(100);
        let outcome = (ENDLESS_CONVEYOR.options[0].handler)(&mut rs);
        assert!(outcome.finished);
        assert_eq!(rs.gold, 100 - ENDLESS_CONVEYOR_GRAB_COST);
    }

    #[test]
    fn endless_conveyor_observe_upgrades_one_card_without_spending_gold() {
        crate::cards::dispatch::ensure_installed();
        use sts2_core::cards::CardId;
        let mut rs = rs_with_gold(100);
        rs.rng.seed = 7777;
        // Three upgradable cards; exactly one should end up upgraded.
        for _ in 0..3 {
            rs.master_deck.push(
                crate::cards::spec_index::card_pod_from_id(CardId::StrikeIronclad, false).unwrap(),
            );
        }
        let upgraded_before = rs.master_deck.iter().filter(|c| c.upgraded).count();
        assert_eq!(upgraded_before, 0);
        let outcome = (ENDLESS_CONVEYOR.options[1].handler)(&mut rs);
        assert!(outcome.finished);
        assert_eq!(rs.gold, 100, "observe is free");
        let upgraded_after = rs.master_deck.iter().filter(|c| c.upgraded).count();
        assert_eq!(upgraded_after, 1, "exactly one card upgraded");
        assert_eq!(rs.master_deck.len(), 3, "deck size unchanged");
    }

    #[test]
    fn endless_conveyor_observe_noop_when_no_upgradable_card() {
        crate::cards::dispatch::ensure_installed();
        let mut rs = rs_with_gold(100);
        let outcome = (ENDLESS_CONVEYOR.options[1].handler)(&mut rs);
        assert!(outcome.finished);
        assert!(rs.master_deck.is_empty());
    }

    #[test]
    fn endless_conveyor_observe_pick_is_deterministic_under_same_seed() {
        crate::cards::dispatch::ensure_installed();
        use sts2_core::cards::CardId;
        let build = || {
            let mut rs = rs_with_gold(100);
            rs.rng.seed = 31415;
            for _ in 0..6 {
                rs.master_deck.push(
                    crate::cards::spec_index::card_pod_from_id(CardId::StrikeIronclad, false)
                        .unwrap(),
                );
            }
            rs
        };
        let mut a = build();
        let mut b = build();
        (ENDLESS_CONVEYOR.options[1].handler)(&mut a);
        (ENDLESS_CONVEYOR.options[1].handler)(&mut b);
        let upgraded_idx = |rs: &RunState| {
            rs.master_deck
                .iter()
                .position(|c| c.upgraded)
                .expect("one card upgraded")
        };
        assert_eq!(
            upgraded_idx(&a),
            upgraded_idx(&b),
            "same seed ⇒ same upgrade target (RollDish NextFloat + NextItem replay)"
        );
    }

    // ── FakeMerchant ───────────────────────────────────────────────

    #[test]
    fn fake_merchant_buy_deducts_50g_and_queues_relic() {
        let mut rs = rs_with_gold(200);
        let outcome = (FAKE_MERCHANT.options[0].handler)(&mut rs);
        assert!(outcome.finished);
        assert_eq!(rs.gold, 200 - FAKE_MERCHANT_BUY_COST);
        assert_eq!(rs.relic_rewards.len(), 1);
    }

    #[test]
    fn fake_merchant_throw_needs_a_held_foul_potion() {
        // GH #885: without a Foul Potion there is nothing to throw, so the
        // fight is not on offer; the slot stays put (buy, throw_foul, leave).
        let rs = rs_with_gold(200);
        let opts = fake_merchant_generate_options(&rs, &FAKE_MERCHANT);
        let ids: Vec<_> = opts.iter().map(|o| o.option_id).collect();
        assert_eq!(ids, ["buy", "throw_foul", "leave"]);
        assert!(opts[0].enabled);
        assert!(!opts[1].enabled, "no Foul Potion held");
        assert!(opts[2].enabled);

        let mut rs = rs_with_gold(200);
        rs.potions.push(sts2_core::potions::PotionKind::FoulPotion);
        let opts = fake_merchant_generate_options(&rs, &FAKE_MERCHANT);
        assert!(opts[1].enabled, "Foul Potion held");
    }

    #[test]
    fn fake_merchant_buy_needs_50_gold() {
        let opts = fake_merchant_generate_options(&rs_with_gold(49), &FAKE_MERCHANT);
        assert!(!opts[0].enabled, "49g cannot buy");
        let opts = fake_merchant_generate_options(&rs_with_gold(50), &FAKE_MERCHANT);
        assert!(opts[0].enabled, "50g can buy");
    }

    #[test]
    fn fake_merchant_leave_is_finished_noop() {
        let mut rs = rs_with_gold(200);
        let outcome = (FAKE_MERCHANT.options[2].handler)(&mut rs);
        assert!(outcome.finished);
        assert_eq!(rs.gold, 200);
    }

    // ── FieldOfManSizedHoles ───────────────────────────────────────

    #[test]
    fn field_of_man_sized_holes_resist_removes_two_and_adds_normality() {
        use sts2_core::cards::CardId;
        let mut rs = RunState::new();
        for _ in 0..3 {
            rs.master_deck.push(
                crate::cards::spec_index::card_pod_from_id(CardId::StrikeIronclad, false).unwrap(),
            );
        }
        let deck_before = rs.master_deck.len();
        let outcome = (FIELD_OF_MAN_SIZED_HOLES.options[0].handler)(&mut rs);
        assert!(outcome.finished);
        // Net: −2 removed, +1 Normality = −1.
        assert_eq!(rs.master_deck.len(), deck_before - 1);
        assert!(rs
            .master_deck
            .iter()
            .any(|c| c.card_id == CardId::Normality));
    }

    #[test]
    fn field_of_man_sized_holes_enter_enchants_a_card_with_perfect_fit() {
        use sts2_core::cards::{CardId, EnchantmentId};
        let mut rs = RunState::new();
        rs.master_deck.push(
            crate::cards::spec_index::card_pod_from_id(CardId::StrikeIronclad, false).unwrap(),
        );
        let outcome = (FIELD_OF_MAN_SIZED_HOLES.options[1].handler)(&mut rs);
        assert!(outcome.finished);
        assert!(rs.master_deck.iter().any(|c| c
            .enchantments
            .iter()
            .any(|(e, _)| *e == EnchantmentId::PerfectFit)));
    }

    // ── JungleMazeAdventure ────────────────────────────────────────

    #[test]
    fn jungle_maze_solo_costs_hp_and_grants_rolled_gold() {
        let mut rs = RunState::new();
        let (solo_gold, _join) = jungle_maze_gold(&rs);
        // The per-event RNG swing keeps the reward in [135, 165].
        assert!(
            (135..=165).contains(&solo_gold),
            "solo gold {solo_gold} within the ±15 swing"
        );
        let (hp_before, gold_before) = (rs.current_hp, rs.gold);
        let outcome = (JUNGLE_MAZE_ADVENTURE.options[0].handler)(&mut rs);
        assert!(outcome.finished);
        assert_eq!(rs.current_hp, hp_before - JUNGLE_MAZE_SOLO_DAMAGE);
        assert_eq!(rs.gold, gold_before + solo_gold);
    }

    #[test]
    fn jungle_maze_join_grants_rolled_gold_safe() {
        let mut rs = RunState::new();
        let (_solo, join_gold) = jungle_maze_gold(&rs);
        assert!(
            (35..=65).contains(&join_gold),
            "join gold {join_gold} within the ±15 swing"
        );
        let (hp_before, gold_before) = (rs.current_hp, rs.gold);
        let outcome = (JUNGLE_MAZE_ADVENTURE.options[1].handler)(&mut rs);
        assert!(outcome.finished);
        assert_eq!(rs.current_hp, hp_before);
        assert_eq!(rs.gold, gold_before + join_gold);
    }

    #[test]
    fn jungle_maze_gold_is_deterministic_per_seed() {
        // Same run seed → identical per-event roll (fresh stream keyed by
        // base seed + hash("JUNGLE_MAZE_ADVENTURE")); different seeds vary.
        let mut a = RunState::new();
        a.rng = sts2_core::run_rng_set::RunRngSet::new(7);
        let mut b = RunState::new();
        b.rng = sts2_core::run_rng_set::RunRngSet::new(7);
        let mut c = RunState::new();
        c.rng = sts2_core::run_rng_set::RunRngSet::new(8);
        assert_eq!(jungle_maze_gold(&a), jungle_maze_gold(&b));
        assert_ne!(jungle_maze_gold(&a), jungle_maze_gold(&c));
    }

    // ── LuminousChoir ──────────────────────────────────────────────

    #[test]
    fn luminous_choir_reach_interactive_queues_two_removals_and_defers_spore_mind() {
        use sts2_core::cards::CardId;
        let mut rs = RunState::new();
        rs.interactive_card_removal = true;
        let deck_before = rs.master_deck.len();
        let outcome = (LUMINOUS_CHOIR.options[0].handler)(&mut rs);
        assert!(outcome.finished);
        assert_eq!(
            rs.pending_deck_removals, 2,
            "surfaces a 2-card removal select"
        );
        assert_eq!(rs.master_deck.len(), deck_before, "no eager deck mutation");
        assert_eq!(
            rs.pending_post_removal_cards.len(),
            1,
            "Spore Mind deferred"
        );
        assert_eq!(
            rs.pending_post_removal_cards[0].card_id,
            CardId::SporeMind,
            "the deferred curse is Spore Mind"
        );
    }

    #[test]
    fn luminous_choir_reach_auto_removes_two_and_adds_spore_mind() {
        use sts2_core::cards::CardId;
        let mut rs = RunState::new(); // interactive_card_removal defaults off
                                      // Seed a deck so the 2-card front removal has cards to take.
        for _ in 0..4 {
            if let Some(c) =
                crate::cards::spec_index::card_pod_from_id(CardId::StrikeNecrobinder, false)
            {
                rs.master_deck.push(c);
            }
        }
        let deck_before = rs.master_deck.len();
        let outcome = (LUMINOUS_CHOIR.options[0].handler)(&mut rs);
        assert!(outcome.finished);
        assert_eq!(
            rs.pending_deck_removals, 0,
            "auto mode does not surface a select"
        );
        // -2 removed, +1 Spore Mind = net -1.
        assert_eq!(rs.master_deck.len(), deck_before - 1);
        assert!(
            rs.master_deck
                .iter()
                .any(|c| c.card_id == CardId::SporeMind),
            "Spore Mind added in auto mode"
        );
    }

    #[test]
    fn luminous_choir_tribute_deducts_cost_and_queues_relic() {
        let mut rs = rs_with_gold(200);
        let expected_cost = luminous_choir_rolled_cost(&rs);
        assert!((100..=149).contains(&expected_cost));
        let outcome = (LUMINOUS_CHOIR.options[1].handler)(&mut rs);
        assert!(outcome.finished);
        assert_eq!(rs.gold, 200 - expected_cost);
        assert_eq!(rs.relic_rewards.len(), 1);
    }

    #[test]
    fn luminous_choir_cost_in_100_149_across_seeds() {
        for seed in 0..400u32 {
            let mut rs = rs_with_gold(500);
            rs.rng = sts2_core::run_rng_set::RunRngSet::new(seed as i32);
            let cost = luminous_choir_rolled_cost(&rs);
            assert!(
                (100..=149).contains(&cost),
                "seed {seed}: tribute cost {cost} outside [100, 149]"
            );
        }
    }

    #[test]
    fn luminous_choir_options_disable_tribute_when_broke() {
        let rs = rs_with_gold(0);
        let opts = (LUMINOUS_CHOIR.generate_options)(&rs, &LUMINOUS_CHOIR);
        assert_eq!(opts.len(), 2);
        assert!(opts[0].enabled);
        assert!(!opts[1].enabled);
    }

    // ── MorphicGrove ───────────────────────────────────────────────

    #[test]
    fn morphic_grove_group_zeroes_all_gold() {
        let mut rs = rs_with_gold(200);
        let outcome = (MORPHIC_GROVE.options[0].handler)(&mut rs);
        assert!(outcome.finished);
        assert_eq!(rs.gold, 0);
    }

    #[test]
    fn morphic_grove_loner_gains_5_max_hp() {
        let mut rs = RunState::new();
        let max_before = rs.max_hp;
        let outcome = (MORPHIC_GROVE.options[1].handler)(&mut rs);
        assert!(outcome.finished);
        assert_eq!(rs.max_hp, max_before + MORPHIC_GROVE_LONER_MAX_HP);
    }

    // ── PotionCourier ──────────────────────────────────────────────

    #[test]
    fn potion_courier_grab_queues_three_foul_potions() {
        use sts2_core::{potions::PotionKind, PotionReward, Reward};
        let mut rs = RunState::new();
        let outcome = (POTION_COURIER.options[0].handler)(&mut rs);
        assert!(outcome.finished);
        assert_eq!(rs.pending_rewards.len(), POTION_COURIER_FOUL_POTIONS);
        assert!(rs.pending_rewards.iter().all(|r| matches!(
            r,
            Reward::Potion(p) if *p == PotionReward::with_kind(PotionKind::FoulPotion)
        )));
    }

    #[test]
    fn potion_courier_ransack_queues_one_uncommon_potion() {
        use sts2_core::{potions::PotionRarity, Reward};
        let mut rs = RunState::new();
        let outcome = (POTION_COURIER.options[1].handler)(&mut rs);
        assert!(outcome.finished);
        // Ironclad's pool always has Uncommons, so exactly one reward queues.
        assert_eq!(rs.pending_rewards.len(), 1);
        let Reward::Potion(p) = &rs.pending_rewards[0] else {
            panic!("expected a Potion reward");
        };
        let kind = p.potion_kind.expect("ransack pre-rolls the potion kind");
        assert_eq!(
            crate::potions::all::spec_for(kind).rarity,
            PotionRarity::Uncommon,
        );
    }

    // ── RanwidTheElder ─────────────────────────────────────────────

    /// A stocked Ranwid: two potions, three tradable relics, a full bag.
    fn ranwid_state() -> RunState {
        use sts2_core::potions::PotionKind;
        let mut rs = rs_with_gold(200);
        rs.act_index = 2;
        rs.direct_event_relic_grant = true;
        rs.potions = vec![PotionKind::BloodPotion, PotionKind::FirePotion];
        rs.potion_slot_indices = vec![0, 1];
        rs.relics = vec![RelicId::Anchor, RelicId::BloodVial, RelicId::HappyFlower];
        rs.relic_grab_bag_by_rarity.insert(
            sts2_core::runstate::RelicRarity::Common,
            vec![RelicId::BagOfMarbles, RelicId::Gorget, RelicId::MealTicket],
        );
        rs.relic_grab_bag_by_rarity.insert(
            sts2_core::runstate::RelicRarity::Uncommon,
            vec![RelicId::Kifuda, RelicId::Shuriken, RelicId::Tingsha],
        );
        rs.relic_grab_bag_by_rarity.insert(
            sts2_core::runstate::RelicRarity::Rare,
            vec![RelicId::Brimstone, RelicId::Astrolabe, RelicId::CallingBell],
        );
        rs
    }

    #[test]
    fn ranwid_potion_trades_the_potion_he_asked_for() {
        crate::cards::dispatch::ensure_installed();
        let mut rs = ranwid_state();
        let (asked, _) = ranwid_asks_for(&rs);
        let taken = rs.potions[asked.expect("a potion on the belt")];
        let outcome = (RANWID_THE_ELDER.options[0].handler)(&mut rs);
        assert!(outcome.finished);
        assert_eq!(rs.potions.len(), 1, "one potion given up");
        assert!(!rs.potions.contains(&taken));
        assert_eq!(rs.relics.len(), 4, "one relic back");
    }

    #[test]
    fn ranwid_gold_deducts_100g() {
        crate::cards::dispatch::ensure_installed();
        let mut rs = ranwid_state();
        let outcome = (RANWID_THE_ELDER.options[1].handler)(&mut rs);
        assert!(outcome.finished);
        assert_eq!(rs.gold, 200 - RANWID_GOLD_COST);
        assert_eq!(rs.relics.len(), 4, "one relic back");
    }

    /// Give one relic, get TWO — the whole point of the option, and it did
    /// nothing at all before.
    #[test]
    fn ranwid_relic_takes_one_and_gives_two() {
        crate::cards::dispatch::ensure_installed();
        let mut rs = ranwid_state();
        let (_, asked) = ranwid_asks_for(&rs);
        let given = asked.expect("a tradable relic");
        let outcome = (RANWID_THE_ELDER.options[2].handler)(&mut rs);
        assert!(outcome.finished);
        assert!(!rs.relics.contains(&given), "{given:?} handed over");
        assert_eq!(rs.relics.len(), 4, "3 - 1 + 2");
    }

    // ── FakeMerchant throw_foul (mutant coverage) ────────────────────

    #[test]
    fn fake_merchant_throw_foul_stages_event_combat() {
        // Bead `sts2-rs-ck9z6` (GH #166): throw_foul now enters a real
        // event→combat (NOT a finished outcome) — it stages a no-resume
        // FakeMerchant fight whose victory reward is FakeMerchantsRug.
        let mut rs = RunState::new();
        let outcome = fake_merchant_throw_foul(&mut rs);
        assert!(!outcome.finished, "throw_foul defers finish to post-combat");
        assert!(
            !outcome.description.is_empty(),
            "throw_foul carries a description",
        );
        let req = rs.event_combat.as_ref().expect("combat staged");
        assert!(!req.resume);
        assert_eq!(
            req.encounter,
            sts2_core::events::EventEncounter::FakeMerchant
        );
    }

    #[test]
    fn fake_merchant_victory_offers_rug_then_unsold_relics_in_shelf_order() {
        use sts2_core::shop::{buy_relic, generate_fake_merchant_inventory, ShopPurchaseOutcome};

        let mut rs = rs_with_gold(200);
        rs.enter_event_room(EventId::FakeMerchant);
        let mut shelf = generate_fake_merchant_inventory(&mut rs);
        for slot in [5, 2] {
            assert_eq!(
                buy_relic(&mut rs, &mut shelf, slot),
                ShopPurchaseOutcome::Bought
            );
        }

        stage_fake_merchant_combat(&mut rs);
        let mut expected = vec![Reward::Relic(RelicReward::new(RelicId::FakeMerchantsRug))];
        for slot in [0, 1, 3, 4] {
            let id = shelf.relics[slot].relic_id.unwrap();
            expected.push(Reward::Relic(RelicReward::new(id)));
        }
        assert_eq!(rs.event_combat.unwrap().victory_rewards, expected);
    }

    // ── JungleMazeAdventure gold (mutant coverage) ───────────────────

    #[test]
    fn jungle_maze_gold_rolls_base_plus_signed_swing() {
        // Kills the `base + swing` → `base - swing` mutants AND the
        // `delete -` (on the `-15.0` swing bound) mutants. v0.107.1 MegaRandom
        // re-rolls seed 0 to a +10 solo swing and a non-zero join swing, so
        // both the sign flip and the bound-collapse still change the result.
        let rs = RunState::new();
        assert_eq!(rs.rng.seed, 0, "default seed pins the roll");
        let (solo, join) = jungle_maze_gold(&rs);
        assert_eq!(solo, 160, "150 base + (+10) solo swing");
        assert_eq!(join, 61, "50 base + (+11) join swing");
    }

    #[test]
    fn jungle_maze_generate_options_returns_two_options() {
        // Kills `-> Vec<EventOptionInfo> with vec![]`: the generator always
        // surfaces the two choices with the rolled gold interpolated.
        let rs = RunState::new();
        let opts = jungle_maze_generate_options(&rs, &JUNGLE_MAZE_ADVENTURE);
        assert_eq!(opts.len(), 2, "solo + join options");
        assert_eq!(opts[0].option_id, "solo");
        assert_eq!(opts[1].option_id, "join");
        // Rolled solo gold (160) must be interpolated into the label text.
        assert!(
            opts[0].description.contains("160"),
            "solo gold interpolated: {}",
            opts[0].description,
        );
    }

    // ── MorphicGrove group (mutant coverage) ─────────────────────────

    #[test]
    fn morphic_grove_group_auto_transforms_two_cards() {
        // Kills the `done += 1` → `*=`/`-=` mutants: with two transformable
        // deck cards the non-interactive path reports exactly 2 transformed.
        crate::cards::dispatch::ensure_installed();
        let mut rs = RunState::new();
        rs.character_id = sts2_core::CharacterId::Ironclad;
        rs.gold = 150;
        rs.master_deck.clear();
        for _ in 0..2 {
            rs.master_deck.push(
                crate::cards::spec_index::card_pod_from_id(
                    sts2_core::cards::CardId::StrikeIronclad,
                    false,
                )
                .expect("strike pod exists"),
            );
        }
        assert!(!rs.interactive_card_transform, "non-interactive path");
        let outcome = morphic_grove_group(&mut rs);
        assert!(outcome.finished);
        assert_eq!(rs.gold, 0, "Group loses all gold");
        assert_eq!(rs.master_deck.len(), 2, "transform replaces, not removes");
        assert!(
            outcome.description.contains("transformed 2 cards"),
            "exactly 2 transformed: {}",
            outcome.description,
        );
    }

    #[test]
    fn morphic_grove_group_auto_transforms_off_event_stream_not_niche() {
        crate::cards::dispatch::ensure_installed();
        let mut rs = RunState::new();
        rs.character_id = sts2_core::CharacterId::Ironclad;
        rs.gold = 150;
        rs.master_deck.clear();
        for _ in 0..2 {
            rs.master_deck.push(
                crate::cards::spec_index::card_pod_from_id(
                    sts2_core::cards::CardId::StrikeIronclad,
                    false,
                )
                .expect("strike pod exists"),
            );
        }
        let niche_before = rs.rng.niche.counter();
        let outcome = morphic_grove_group(&mut rs);
        assert!(outcome.finished);
        assert_eq!(
            rs.rng.niche.counter(),
            niche_before,
            "v0.107.1 transforms off the event stream, not the niche stream",
        );
    }

    #[test]
    fn morphic_grove_group_interactive_queues_event_stream_picks() {
        let mut rs = RunState::new();
        rs.gold = 150;
        rs.interactive_card_transform = true;
        let outcome = morphic_grove_group(&mut rs);
        assert!(outcome.finished);
        assert_eq!(
            rs.pending_deck_transforms.len(),
            MORPHIC_GROVE_TRANSFORM_COUNT
        );
        assert_eq!(
            rs.pending_deck_transforms[0].event_stream_roll,
            Some((MORPHIC_GROVE_STREAM, 0)),
        );
        assert_eq!(
            rs.pending_deck_transforms[1].event_stream_roll,
            Some((MORPHIC_GROVE_STREAM, 1)),
        );
    }
}
