use std::num::NonZeroU32;

use smallvec::SmallVec;

use sts2_core::encounters::EncounterSpec;
use sts2_core::monsters::MonsterKind;
use sts2_core::runstate::RunState;
use sts2_core::{CombatState, Creature, CreatureUid, IntentHistory, MonsterId};

use crate::monster_dispatch::{build_ai_for_version, MonsterSpawnArgs, SpawnPosition};

#[must_use]
pub fn build_event_combat(
    rs: &mut RunState,
    req: &sts2_core::events::EventCombatRequest,
) -> CombatState {
    use crate::monsters::shared::DenseVegetationWrigglerSlot as Slot;
    use sts2_core::events::{BattlewornDummySetting, EventEncounter};
    use sts2_core::runstate::RoomType;
    let members: Vec<(MonsterKind, MonsterSpawnArgs)> = match req.encounter {
        EventEncounter::BattlewornDummy(BattlewornDummySetting::Setting1) => {
            vec![(MonsterKind::BattleFriendV1, MonsterSpawnArgs::None)]
        }
        EventEncounter::BattlewornDummy(BattlewornDummySetting::Setting2) => {
            vec![(MonsterKind::BattleFriendV2, MonsterSpawnArgs::None)]
        }
        EventEncounter::BattlewornDummy(BattlewornDummySetting::Setting3) => {
            vec![(MonsterKind::BattleFriendV3, MonsterSpawnArgs::None)]
        }
        EventEncounter::MysteriousKnight => {
            vec![(MonsterKind::MysteriousKnight, MonsterSpawnArgs::None)]
        }
        EventEncounter::FakeMerchant => {
            vec![(MonsterKind::FakeMerchantMonster, MonsterSpawnArgs::None)]
        }
        EventEncounter::PunchOff => vec![
            (
                MonsterKind::PunchConstruct,
                MonsterSpawnArgs::PunchConstruct { starts_with_fast_punch: true },
            ),
            (
                MonsterKind::PunchConstruct,
                MonsterSpawnArgs::PunchConstruct { starts_with_fast_punch: false },
            ),
        ],
        EventEncounter::DenseVegetation => [Slot::First, Slot::Second, Slot::Third, Slot::Fourth]
            .into_iter()
            .map(|slot| {
                (
                    MonsterKind::DenseVegetationWriggler,
                    MonsterSpawnArgs::DenseVegetationWriggler { slot },
                )
            })
            .collect(),
    };
    let kinds: Vec<MonsterKind> = members.iter().map(|&(kind, _)| kind).collect();
    // sls2：战斗布局事件复用进门时建好的怪物血量（`RunState::sls2_event_layout_hps`），不再从 niche 重抽
    let layout = rs.sls2_event_layout_hps.take().filter(|h| {
        h.len() == kinds.len()
            && matches!(req.encounter, EventEncounter::PunchOff | EventEncounter::MysteriousKnight)
    });
    let hps = layout.unwrap_or_else(|| {
        sts2_core::monsters::roll_unique_max_hps_for(
            &kinds,
            &mut rs.rng.niche,
            rs.ascension_level,
            rs.game_version,
        )
    });
    let roster: Vec<(MonsterKind, MonsterSpawnArgs, i32)> = members
        .into_iter()
        .zip(hps)
        .map(|((kind, args), hp)| (kind, args, hp))
        .collect();
    let reductions: Vec<i32> = if matches!(req.encounter, EventEncounter::PunchOff) {
        let mut enc_rng = rs.rng.named_at(
            i64::from(rs.total_floor + i32::from(rs.act_index)),
            "PUNCH_OFF_EVENT_ENCOUNTER",
        );
        (0..2).map(|_| enc_rng.next_int_exclusive(2, 10)).collect()
    } else {
        Vec::new()
    };
    let mut state = enter_combat_from_roster(rs, &roster, RoomType::Monster);
    for (uid, red) in state.enemy_uids.clone().iter().zip(reductions) {
        if let Some(c) = state.creatures.iter_mut().find(|c| c.id == uid.0) {
            c.current_hp = (c.current_hp - red).max(1);
        }
    }
    state
}

#[must_use]
pub fn enter_combat(rs: &RunState, encounter: &EncounterSpec) -> CombatState {
    // Legacy [`EncounterSpec`] path: members carry pinned HP and no
    // spawn args. The EncounterDef-based run-loop builder
    // (`run_callbacks::build_combat_for_room_act1`) calls
    // [`enter_combat_with_slots`] directly with rolled HP + real
    // [`MonsterSpawnArgs`]; this wrapper keeps the spec-driven callers
    // (scenario fixtures, the `select_encounter` fallback for Acts 2–3)
    // working unchanged.
    let roster: Vec<(MonsterKind, MonsterSpawnArgs, i32)> = encounter
        .members
        .iter()
        .map(|m| (m.kind, MonsterSpawnArgs::None, m.hp))
        .collect();
    // Spec-driven path has no map/room context, so the room-type flags stay
    // unset (the prior `..default()` behavior). The live full-run builder
    // (`run_callbacks::build_combat_for_room`) carries the real `RoomType`.
    enter_combat_from_roster(rs, &roster, sts2_core::runstate::RoomType::Unknown)
}

#[must_use]
pub fn spawn_position(index: usize, len: usize) -> SpawnPosition {
    SpawnPosition {
        alone: len == 1,
        front: index == 0,
        back: len > 1 && index == len - 1,
        index: u8::try_from(index).unwrap_or(u8::MAX),
    }
}

pub fn spawn_roster(
    state: &mut CombatState,
    roster: &[(MonsterKind, MonsterSpawnArgs, i32)],
) -> SmallVec<[CreatureUid; 8]> {
    let n = roster.len();
    let mut uids: SmallVec<[CreatureUid; 8]> = SmallVec::with_capacity(n);
    for (i, &(kind, args, hp)) in roster.iter().enumerate() {
        let raw = u32::try_from(state.creatures.len() + 1).expect("creature arena fits in u32");
        let id = NonZeroU32::new(raw).expect("non-zero");
        state.creatures.push(Creature {
            id,
            current_hp: hp,
            max_hp: hp,
            block: 0,
            powers: SmallVec::new(),
            species: Some(kind),
            monster_id: MonsterId(python_name(kind)),
            intent: None,
            intent_history: IntentHistory::default(),
            ai: Some(build_ai_for_version(
                kind,
                args,
                spawn_position(i, n),
                state.ascension,
                state.game_version,
            )),
        });
        let uid = CreatureUid(id);
        state.enemy_uids.push(uid);
        uids.push(uid);
    }
    if state.player.creature_uid.is_none() {
        let _ = state.init_player_creature();
    }
    for &uid in &uids {
        state.apply_creature_spawn_buffs(uid);
    }
    uids
}

/// Build a fresh combat from `rs` + a resolved `roster` of
/// `(kind, spawn_args, hp)` triples.
///
/// Identical run-side setup to [`enter_combat`] (player HP, master-deck →
/// draw pile, relic mirror, act snapshot, Setup→PlayerTurnStart advance);
/// the only difference is that each enemy's HP and [`MonsterSpawnArgs`]
/// come pre-resolved from the caller rather than from a pinned
/// [`EncounterSpec`]. This lets the run loop roll roster randomizers +
/// per-monster starting HP from the content [`crate::encounters::EncounterDef`]
/// table while reusing one combat-assembly path.
pub fn enter_combat_from_roster(
    rs: &RunState,
    roster: &[(MonsterKind, MonsterSpawnArgs, i32)],
    room_type: sts2_core::runstate::RoomType,
) -> CombatState {
    enter_combat_with_slots(rs, roster, room_type, &[])
}

/// Build combat with the initial positions from [`crate::encounters::EncounterDef::member_slots`].
pub fn enter_combat_with_slots(
    rs: &RunState,
    roster: &[(MonsterKind, MonsterSpawnArgs, i32)],
    room_type: sts2_core::runstate::RoomType,
    member_slots: &[u8],
) -> CombatState {
    use sts2_core::runstate::RoomType;
    let mut state = CombatState {
        ascension: rs.ascension_level,
        // The run's game build rides into combat beside ascension (GH #787).
        game_version: rs.game_version,
        rng: sts2_core::dotnet_rng::Rng::from_seed(rs.rng.seed),
        run_rng: rs.rng.clone(),
        ..CombatState::default()
    };

    state.player.character = Some(rs.character_id);

    state.player.current_hp = rs.current_hp;
    state.player.max_hp = rs.max_hp;
    // Bead `sts2-rs-RP17`: snapshot the run gold into the combat so combat-side
    // relics (`SealOfGold`) can read/spend it; `exit_combat` writes it back.
    state.gold = rs.gold;
    let _ = state.init_player_creature();

    for card in rs.master_deck.iter().rev() {
        // Insertion normalizes the card for this build. Derive enchantment
        // overrides afterwards so they preserve version-specific keywords.
        let uid = state.add_card_to_draw_pile(*card);
        sts2_core::card_effects::apply_enchant_keywords(&mut state.cards[uid.get() as usize - 1]);
    }

    // Bead `sts2-rs-01o`: seed the combat-side potion belt from the
    // run-level belt so potions procured out of combat (Lost Coffer,
    // PhialHolster, Tiny Mailbox …) are drinkable this fight. Capped at
    // the combat-side `MAX_POTIONS` ceiling; `exit_combat` writes the
    // survivors back.
    state.player.potions.clear();
    for &kind in rs.potions.iter().take(sts2_core::potions::MAX_POTIONS) {
        state.player.potions.push(kind);
    }
    state.player.potion_slot_indices.clear();
    if rs.potion_slot_indices.len() == rs.potions.len() {
        for &s in rs
            .potion_slot_indices
            .iter()
            .take(sts2_core::potions::MAX_POTIONS)
        {
            state.player.potion_slot_indices.push(s);
        }
    } else {
        for i in 0..state.player.potions.len() {
            state.player.potion_slot_indices.push(i as u8);
        }
    }
    state.player.potion_slots =
        u8::try_from((rs.max_potion_slots.max(0) as usize).min(sts2_core::potions::MAX_POTIONS))
            .unwrap_or(sts2_core::potions::MAX_POTIONS as u8);

    let mut relics = Vec::with_capacity(rs.relics.len());
    for (i, &relic_id) in rs.relics.iter().enumerate() {
        let Some(kind) = relic_id.to_relic_kind() else {
            continue;
        };
        let counter = rs
            .relic_counters
            .get(&relic_id)
            .copied()
            .unwrap_or_else(|| kind.initial_counter());
        // Lava Lamp's "took damage" flag lasts one combat.
        let counter = if relic_id == sts2_core::RelicId::LavaLamp {
            0
        } else {
            counter
        };
        let raw = u32::try_from(i + 1).expect("relic count fits in u32");
        relics.push(sts2_core::Relic {
            id: NonZeroU32::new(raw).expect("non-zero"),
            kind,
            counter,
            is_wax: rs.wax_relics.contains(&relic_id),
            is_melted: rs.melted_relics.contains(&relic_id),
        });
    }
    state.relics.extend(relics);

    state.act_index = rs.act_index;

    let uids = spawn_roster(&mut state, roster);
    // Whispering Earring can play Void Form and advance through the first
    // enemy turn during startup. Summoners already need their slots then.
    state.assign_encounter_slots(member_slots);
    // Fur Coat: enemies in a room it marked start at 1 HP.
    state.fur_coat_room = rs.owns_active_relic(sts2_core::RelicId::FurCoat)
        && rs
            .current_room
            .and_then(|r| r.map_coord)
            .zip(rs.current_act_map.as_ref())
            .is_some_and(|(coord, map)| map.is_marked_by(coord, sts2_core::RelicId::FurCoat));
    for uid in uids {
        state.apply_fur_coat_to(uid);
    }

    state.is_elite = room_type == RoomType::Elite;
    state.is_boss = room_type == RoomType::Boss;

    let _ = sts2_core::combat_loop::start_combat(&mut state);
    let _ = sts2_core::combat_loop::start_player_turn(&mut state);

    state
}

const FISHING_ROD_COMBATS: i32 = 3;

pub fn exit_combat(rs: &mut RunState, combat: &CombatState) {
    rs.max_hp = combat.player.max_hp;
    rs.current_hp = combat.player.current_hp.min(rs.max_hp);

    // Bead `sts2-rs-01o`: write the combat-side potion belt back to the
    // run-level belt, so potions drunk this fight are gone and any kept
    // ones persist to the next room. Combat-only potions added at fight
    // start (e.g. PetrifiedToad's Potion-Shaped Rock) currently round-
    // trip too — a faithfulness nuance left for a follow-up.
    rs.potions = combat.player.potions.iter().copied().collect();
    // Carry the physical slot mapping back too — holes drunk this fight
    // must keep steering where the next reward-claim drop lands.
    rs.potion_slot_indices =
        if combat.player.potion_slot_indices.len() == combat.player.potions.len() {
            combat.player.potion_slot_indices.iter().copied().collect()
        } else {
            (0..rs.potions.len() as u8).collect()
        };

    // Relic-counter flushback (bead `sts2-rs-pfiwm`): write each
    // run-carried relic's combat-side `counter` back into
    // `rs.relic_counters` keyed by [`sts2_core::RelicId`], so
    // cross-combat countdown / accumulator state persists to the next
    // room. This is the symmetric inverse of the `enter_combat` mirror
    // and subsumes the former LavaLamp-only flushback — e.g. the
    // run-side `modify_card_reward_options_late` listener (bead
    // `sts2-rs-67co3`) reads LavaLamp's post-combat "took damage" flag,
    // and EmberTea / Nunchaku persist their decremented countdowns.
    //
    // Keyed by walking `rs.relics` (the run's own owned list): each
    // `RelicKind` maps back to a unique `RelicId`, and combat-only rows
    // not carried by the run are ignored. Disjoint-field borrow of
    // `rs.relics` (read) and `rs.relic_counters` (write).
    for &relic_id in &rs.relics {
        let Some(kind) = relic_id.to_relic_kind() else {
            continue;
        };
        if let Some(r) = combat.relics.iter().find(|r| r.kind == kind) {
            // These counters last one combat, including in back-to-back boss fights.
            let counter = match relic_id {
                sts2_core::RelicId::PaelsTears | sts2_core::RelicId::BurningSticks => 0,
                _ => r.counter,
            };
            rs.relic_counters.insert(relic_id, counter);
        }
    }

    if rs.owns_active_relic(sts2_core::RelicId::PumpkinCandle) {
        if let Some(c) = rs
            .relic_counters
            .get_mut(&sts2_core::RelicId::PumpkinCandle)
        {
            *c = (*c - 1).max(0);
        }
    }

    let grimoire_stacks = combat.player_power_amount(sts2_core::PowerKind::ForbiddenGrimoire);
    if rs.sls2_stage_rewards {
        // The pending reward queue would force removal after the card offer.
        rs.sls2_card_removal_rewards = grimoire_stacks.max(0) as u32;
    } else if grimoire_stacks > 0 {
        rs.add_card_removal_reward(grimoire_stacks as u32);
    }

    remove_swiped_cards_from_master_deck(rs, combat);

    let total_monsters = combat.enemy_uids.len();
    rs.last_combat_gold_proportion = if total_monsters == 0 {
        1.0
    } else {
        1.0 - f64::from(combat.escaped_creatures) / total_monsters as f64
    };
    let merc = rs
        .current_encounter_idx
        .and_then(|i| {
            crate::encounters::act1_overgrowth::ACT1_ENCOUNTERS
                .iter()
                .chain(crate::encounters::act2_hive::ACT2_ENCOUNTERS)
                .chain(crate::encounters::act3_glory::ACT3_ENCOUNTERS)
                .chain(crate::encounters::act1_underdocks::ACT1_UNDERDOCKS_ENCOUNTERS)
                .nth(i)
        })
        .is_some_and(|e| e.id == "GREMLIN_MERC_NORMAL");
    if rs.sls2_real_mode && merc && !rs.event_combat.is_some() {
        let fat_escaped = combat.sls2_escaped_species.contains(&sts2_core::monsters::MonsterKind::FatGremlin);
        let stolen: i32 =
            combat.powers.iter().filter(|p| p.kind == sts2_core::PowerKind::Thievery).map(|p| p.counter.max(0)).sum();
        rs.last_combat_gold_proportion = if !fat_escaped {
            1.0
        } else if stolen <= 0 {
            0.5
        } else {
            0.0
        };
    }

    rs.gold = combat.gold;

    // Royalties is a room reward. Act 3 bosses skip it, including the
    // first fight of a double boss, so there is no reward draw to queue.
    if combat.player_won && !(combat.is_boss && rs.act_index >= 3) {
        let royalties_stacks = combat.player_power_amount(sts2_core::PowerKind::Royalties);
        if royalties_stacks > 0 {
            rs.gain_gold(sts2_core::powers::regent::royalties_gold_on_victory(
                royalties_stacks,
            ));
            rs.sls2_extra_gold_reward_draws = rs.sls2_extra_gold_reward_draws.saturating_add(1);
        }
    }

    if combat.player_won {
        // The Hunt: each fatal blow adds a card reward to this fight's rewards.
        let hunts = combat.player_power_amount(sts2_core::PowerKind::TheHunt).clamp(0, 255);
        rs.sls2_extra_card_rewards = hunts as u8;
    }

    if combat.player_won && combat.heist_recovered_gold > 0 {
        rs.gain_gold(combat.heist_recovered_gold);
        rs.sls2_extra_gold_reward_draws = rs.sls2_extra_gold_reward_draws.saturating_add(1);
    }

    propagate_scaling_cards_to_master_deck(rs, combat);
    propagate_goopy_to_master_deck(rs, combat);

    rs.rng = combat.run_rng.clone();

    if combat.player_won && combat.is_elite {
        use sts2_core::RelicId::{SwordOfJade, SwordOfStone, WarHammer};

        // The combat victory listener already counted this elite. Finish the
        // transformation in the same relic slot once the counter reaches zero.
        if rs.owns_active_relic(SwordOfStone) && rs.relic_counters.get(&SwordOfStone) == Some(&0) {
            rs.transform_relic(SwordOfStone, SwordOfJade);
            rs.relic_counters.remove(&SwordOfStone);
        }
        if rs.owns_active_relic(WarHammer) {
            let _ = rs.upgrade_random_cards_stable(4);
        }
    }

    if combat.player_won {
        // Improvement (Mad Science rider): each stack upgrades one random
        // upgradable card of the deck for good when the fight is won.
        let stacks = combat.player_power_amount(sts2_core::PowerKind::Improvement);
        let version = rs.game_version;
        for _ in 0..stacks.max(0) {
            let candidates: Vec<usize> = (0..rs.master_deck.len())
                .filter(|&i| rs.master_deck[i].is_upgradable())
                .collect();
            if candidates.is_empty() {
                break;
            }
            let pick = rs
                .rng
                .combat_card_selection
                .next_int_exclusive(0, candidates.len() as i32) as usize;
            let _ = rs.master_deck[candidates[pick]].upgrade_for(version);
        }
    }

    if combat.player_won
        && rs.owns_active_relic(sts2_core::RelicId::FishingRod)
        && !combat.is_elite
        && !combat.is_boss
    {
        let combats_seen = {
            let counter = rs
                .relic_counters
                .entry(sts2_core::RelicId::FishingRod)
                .or_insert(0);
            *counter = counter.saturating_add(1);
            *counter
        };
        if combats_seen % FISHING_ROD_COMBATS == 0 {
            let upgradable: Vec<usize> = rs
                .master_deck
                .iter()
                .enumerate()
                .filter(|(_, c)| c.is_upgradable())
                .map(|(i, _)| i)
                .collect();
            if let Ok(last) = i32::try_from(upgradable.len().wrapping_sub(1)) {
                if !upgradable.is_empty() {
                    let idx = rs.rng.niche.next_int(0, last) as usize;
                    let deck_idx = upgradable[idx];
                    let version = rs.game_version;
                    rs.master_deck[deck_idx].upgrade_for(version);
                }
            }
        }
    }

    let toy_box_used_up = rs.game_version >= sts2_core::GameVersion::V0_111_0
        && rs
            .relic_counters
            .get(&sts2_core::RelicId::ToyBox)
            .copied()
            .unwrap_or(0)
            >= crate::relics::shop_event::TOY_BOX_COMBATS
                * i32::try_from(crate::relics::shop_event::toy_box_relics(rs.game_version))
                    .unwrap_or(i32::MAX);
    if combat.player_won && !toy_box_used_up && rs.owns_active_relic(sts2_core::RelicId::ToyBox) {
        let combats_seen = {
            let counter = rs
                .relic_counters
                .entry(sts2_core::RelicId::ToyBox)
                .or_insert(0);
            *counter = counter.saturating_add(1);
            *counter
        };
        if combats_seen % crate::relics::shop_event::TOY_BOX_COMBATS == 0 {
            // Melting does NOT remove the relic — it stays in `rs.relics`
            // (and so keeps counting for relic-count effects and the shop's
            // already-owned exclusion); it only drops out of every hook
            // listener list. `None` once all 4 wax relics are gone.
            let _ = rs.melt_next_wax_relic();
        }
    }
}

fn remove_swiped_cards_from_master_deck(rs: &mut RunState, combat: &CombatState) {
    // The combat deck is built from the run deck in reverse, so deck card `j`
    // of `n` is combat card uid `n - j`. Use that to take the stolen instance
    // itself; among identical cards the first match would be the wrong one.
    let n = rs.master_deck.len();
    let mut taken: Vec<usize> = Vec::new();
    for stolen in &combat.swipe_stolen {
        if stolen.reclaimed && !rs.sls2_real_mode {
            continue;
        }
        let free = |j: usize, taken: &[usize]| !taken.contains(&j);
        let by_uid = stolen
            .card_uid
            .and_then(|uid| n.checked_sub(uid.get() as usize))
            // The uid names the instance; its combat copy may have been
            // upgraded for the fight only (Razor Tooth, Armaments), so the
            // upgrade state is not compared here.
            .filter(|&j| free(j, &taken) && rs.master_deck[j].card_id == stolen.card_id);
        let exact = by_uid.or_else(|| {
            (0..n).find(|&j| {
                free(j, &taken)
                    && rs.master_deck[j].card_id == stolen.card_id
                    && rs.master_deck[j].upgraded == stolen.upgraded
            })
        });
        let found = if rs.sls2_real_mode {
            exact.or_else(|| {
                (0..n).find(|&j| free(j, &taken) && rs.master_deck[j].card_id == stolen.card_id)
            })
        } else {
            exact
        };
        if let Some(idx) = found {
            taken.push(idx);
            if stolen.reclaimed {
                rs.sls2_special_card_rewards.push(rs.master_deck[idx]);
            }
        }
    }
    taken.sort_unstable_by(|a, b| b.cmp(a));
    for idx in taken {
        rs.master_deck.remove(idx);
    }
}

fn propagate_goopy_to_master_deck(rs: &mut RunState, combat: &CombatState) {
    use sts2_core::cards::EnchantmentId;
    let n = rs.master_deck.len();
    if !rs.master_deck.iter().any(|c| c.has_enchantment(EnchantmentId::Goopy)) {
        return;
    }
    let mut pairs: Vec<(usize, usize)> = Vec::with_capacity(n);
    let mut k = 0;
    for j in (0..n).rev() {
        while k < combat.cards.len() && combat.cards[k].card_id != rs.master_deck[j].card_id {
            k += 1;
        }
        if k == combat.cards.len() {
            return;
        }
        pairs.push((k, j));
        k += 1;
    }
    for (k, j) in pairs {
        let amount = combat.cards[k].enchantment(EnchantmentId::Goopy);
        let master = &mut rs.master_deck[j];
        if master.has_enchantment(EnchantmentId::Goopy) && amount > master.enchantment(EnchantmentId::Goopy) {
            master.set_enchantment(EnchantmentId::Goopy, amount);
        }
    }
}

fn propagate_scaling_cards_to_master_deck(rs: &mut RunState, combat: &CombatState) {
    use sts2_core::cards::CardId;

    // Distinct scaler ids present in the master deck (tiny set; usually 0–1).
    let mut scaler_ids: SmallVec<[(CardId, sts2_core::cards::RunScaledStat); 2]> = SmallVec::new();
    for c in &rs.master_deck {
        if let Some(stat) = sts2_core::cards::run_persistent_scaled_stat(c.card_id) {
            if !scaler_ids.iter().any(|&(id, _)| id == c.card_id) {
                scaler_ids.push((c.card_id, stat));
            }
        }
    }

    for (id, stat) in scaler_ids {
        // Combat copies of this id, in combat-arena (reverse master) order,
        // bucketed by upgrade flag so an upgraded and non-upgraded scaler in
        // the same deck pair to their own kind.
        let mut combat_base_up: SmallVec<[i32; 2]> = SmallVec::new();
        let mut combat_base_down: SmallVec<[i32; 2]> = SmallVec::new();
        for c in combat.cards.iter().rev() {
            if c.card_id != id {
                continue;
            }
            if c.upgraded {
                combat_base_up.push(stat.get(c));
            } else {
                combat_base_down.push(stat.get(c));
            }
        }

        // A copy upgraded only for this combat (Bellows, Stone Cracker, …)
        // still belongs to its un-upgraded deck card. When every deck copy
        // has exactly one combat copy that started in the deck, pair them by
        // position and ignore the upgrade flag.
        let deck_copies: SmallVec<[i32; 2]> = combat
            .cards
            .iter()
            .rev()
            .filter(|c| {
                c.card_id == id
                    && c.combat_var(sts2_core::cards::VarKey::GeneratedInCombat) == 0
            })
            .map(|c| stat.get(c))
            .collect();
        let master_count = rs.master_deck.iter().filter(|m| m.card_id == id).count();
        if deck_copies.len() == master_count {
            for (m, &combat_base) in rs
                .master_deck
                .iter_mut()
                .filter(|m| m.card_id == id)
                .zip(deck_copies.iter())
            {
                let master = stat.get_mut(m);
                *master = (*master).max(combat_base);
            }
            continue;
        }

        let (mut next_up, mut next_down) = (0usize, 0usize);
        for m in &mut rs.master_deck {
            if m.card_id != id {
                continue;
            }
            let combat_base = if m.upgraded {
                let v = combat_base_up.get(next_up).copied();
                next_up += 1;
                v
            } else {
                let v = combat_base_down.get(next_down).copied();
                next_down += 1;
                v
            };
            if let Some(combat_base) = combat_base {
                // Only grow — never shrink. The combat copy started at the
                // master value and accumulated; a missing/unplayed copy leaves
                // the master untouched.
                let master = stat.get_mut(m);
                *master = (*master).max(combat_base);
            }
        }
    }
}

/// Reset the LavaLamp per-combat-flag. Mirrors Python
/// `LavaLamp.before_combat_start` (`shop_event.py:451-452`):
/// `self._took_damage = False` at the start of each combat.
///
/// Call this before [`enter_combat`] when constructing a run-loop
/// driver that hasn't routed `after_room_entered` through the
/// existing run-side reset hook. Idempotent: a no-op when the run
/// doesn't carry LavaLamp.
///
/// Bead `sts2-rs-o62e7`.
pub fn reset_lava_lamp_flag(rs: &mut RunState) {
    if rs.owns_active_relic(sts2_core::RelicId::LavaLamp) {
        rs.relic_counters.insert(sts2_core::RelicId::LavaLamp, 0);
    }
}

/// Map a [`MonsterKind`] to the Python-pin stable name string used by
/// `MonsterId`. Wraps the existing `MonsterKind::python_name` so the
/// bridge has a single seam if the mapping ever needs to diverge.
#[inline]
fn python_name(kind: MonsterKind) -> &'static str {
    kind.python_name()
}

#[must_use]
pub fn gremlin_merc_gold_proportion(fat_gremlin_escaped: bool, gold_was_stolen: bool) -> f64 {
    if !fat_gremlin_escaped {
        return 1.0;
    }
    if gold_was_stolen {
        0.0
    } else {
        0.5
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    use sts2_core::encounters::{act1_boss_pool, act1_normal_pool, select_first};

    fn fresh_run() -> RunState {
        RunState {
            current_hp: 72,
            max_hp: 80,
            ..RunState::default()
        }
    }

    #[test]
    fn gremlin_merc_gold_proportion_v0107_branches() {
        let close = |a: f64, b: f64| (a - b).abs() < f64::EPSILON;
        // No FatGremlin escape ⇒ full gold (gold-stolen flag is irrelevant).
        assert!(close(gremlin_merc_gold_proportion(false, false), 1.0));
        assert!(close(gremlin_merc_gold_proportion(false, true), 1.0));
        // Escaped without stealing ⇒ 50% (was 0% under the base formula).
        assert!(close(gremlin_merc_gold_proportion(true, false), 0.5));
        // Escaped with stolen gold ⇒ 0%.
        assert!(close(gremlin_merc_gold_proportion(true, true), 0.0));
    }

    #[test]
    fn enter_combat_returns_state_in_player_play_phase() {
        // Bead `sts2-rs-9i1c2`: enter_combat must advance Setup →
        // PlayerTurnStart → PlayerPlayPhase before returning so the
        // first `combat_loop::play_card` from the dispatch table
        // doesn't trip the `debug_assert_eq!(state.phase ==
        // PlayerPlayPhase)` guard. Mirrors Python's
        // `enter_combat → start_combat → start_player_turn` sequence.
        let rs = fresh_run();
        let encounter = select_first(act1_normal_pool());
        let state = enter_combat(&rs, encounter);
        assert_eq!(state.phase, sts2_core::CombatPhase::PlayerPlayPhase);
        assert!(state.round >= 1, "start_combat sets round=1");
    }

    #[test]
    fn enter_combat_applies_enchantments_to_versioned_keywords() {
        use sts2_core::card_effects::{card_exhausts_inst, card_retain_inst};
        use sts2_core::cards::{CardId, EnchantmentId};

        crate::cards::dispatch::ensure_installed();
        let mut rs = fresh_run();
        rs.game_version = sts2_core::GameVersion::V0_111_0;
        for (enchantment, exhaust, retain) in [
            (EnchantmentId::Corrupted, true, false),
            (EnchantmentId::Steady, true, true),
            (EnchantmentId::SoulsPower, false, false),
        ] {
            // Arcane Scroll can grant a card built with the original keywords.
            let mut card = crate::cards::spec_index::card_pod_from_id(CardId::Shatter, false)
                .expect("Shatter registered");
            card.set_enchantment(enchantment, 1);
            rs.master_deck.clear();
            rs.master_deck.push(card);
            let state = enter_combat(&rs, select_first(act1_normal_pool()));
            let shatter = &state.cards[0];
            assert_eq!(card_exhausts_inst(shatter), exhaust, "{enchantment:?}");
            assert_eq!(card_retain_inst(shatter), retain, "{enchantment:?}");
        }
    }

    #[test]
    fn dampen_preserves_enchantments_that_add_or_remove_exhaust() {
        use sts2_core::cards::{CardId, EnchantmentId};
        use sts2_core::runstate::RoomType;
        use sts2_core::{apply, Action};

        crate::cards::dispatch::ensure_installed();
        let roster = [(MonsterKind::MagiKnight, MonsterSpawnArgs::None, 80)];
        for (id, enchantment, exhaust) in [
            (CardId::DefendSilent, EnchantmentId::Goopy, true),
            (CardId::BladeDance, EnchantmentId::SoulsPower, false),
        ] {
            let mut rs = fresh_run();
            rs.game_version = sts2_core::GameVersion::V0_111_0;
            let mut card = crate::cards::spec_index::card_pod_from_id(id, true).unwrap();
            card.set_enchantment(enchantment, 1);
            rs.master_deck.clear();
            rs.master_deck.push(card);
            let mut state = enter_combat_from_roster(&rs, &roster, RoomType::Elite);
            // The Magi Knight uses Dampen on its second turn.
            apply(&mut state, Action::EndTurn);
            apply(&mut state, Action::EndTurn);
            let uid = state.player.hand[0];
            assert!(!state.cards[uid.get() as usize - 1].upgraded);
            sts2_core::combat_loop::play_card(&mut state, 0, None);
            assert_eq!(state.player.exhaust.contains(&uid), exhaust, "{id:?}");
            assert_eq!(state.player.discard.contains(&uid), !exhaust, "{id:?}");
        }
    }

    #[test]
    fn echoing_slash_repeats_with_restored_damage_when_dampen_ends() {
        use sts2_core::cards::CardId;
        use sts2_core::runstate::RoomType;
        use sts2_core::{apply, Action};

        crate::cards::dispatch::ensure_installed();
        let mut rs = fresh_run();
        rs.game_version = sts2_core::GameVersion::V0_111_0;
        let slash = crate::cards::spec_index::card_pod_from_id(CardId::EchoingSlash, true).unwrap();
        rs.master_deck.clear();
        rs.master_deck.push(slash);
        let roster = [
            (MonsterKind::FlailKnight, MonsterSpawnArgs::None, 100),
            (MonsterKind::MagiKnight, MonsterSpawnArgs::None, 9),
        ];
        let mut state = enter_combat_from_roster(&rs, &roster, RoomType::Elite);
        apply(&mut state, Action::EndTurn);
        apply(&mut state, Action::EndTurn);
        assert_eq!(state.cards[0].base_damage, 10);

        sts2_core::combat_loop::play_card(&mut state, 0, None);
        let survivor = state
            .creatures
            .iter()
            .find(|c| c.species == Some(MonsterKind::FlailKnight))
            .unwrap();
        assert_eq!(survivor.current_hp, 100 - 10 - 13);
    }

    #[test]
    fn bone_shards_uses_restored_block_when_damage_lifts_dampen() {
        use sts2_core::cards::CardId;
        use sts2_core::runstate::RoomType;
        use sts2_core::{apply, Action};

        crate::cards::dispatch::ensure_installed();
        let mut rs = fresh_run();
        rs.game_version = sts2_core::GameVersion::V0_111_0;
        let shards = crate::cards::spec_index::card_pod_from_id(CardId::BoneShards, true).unwrap();
        rs.master_deck.clear();
        rs.master_deck.push(shards);
        let roster = [
            (MonsterKind::FlailKnight, MonsterSpawnArgs::None, 100),
            (MonsterKind::MagiKnight, MonsterSpawnArgs::None, 9),
        ];
        let mut state = enter_combat_from_roster(&rs, &roster, RoomType::Elite);
        apply(&mut state, Action::EndTurn);
        apply(&mut state, Action::EndTurn);
        state.summon_osty(1);
        assert!(!state.cards[0].upgraded);

        sts2_core::combat_loop::play_card(&mut state, 0, None);
        let survivor = state
            .creatures
            .iter()
            .find(|c| c.species == Some(MonsterKind::FlailKnight))
            .unwrap();
        assert_eq!(survivor.current_hp, 100 - 9);
        assert_eq!(state.player.block, 12);
    }

    #[test]
    fn enter_combat_copies_player_hp_and_max_hp() {
        let rs = fresh_run();
        let encounter = select_first(act1_normal_pool());
        let state = enter_combat(&rs, encounter);
        assert_eq!(state.player.current_hp, 72);
        assert_eq!(state.player.max_hp, 80);
        // Player-Creature mirror also reflects HP.
        let uid = state
            .player
            .creature_uid
            .expect("player-Creature initialized");
        let pc = state
            .creatures
            .iter()
            .find(|c| c.id == uid.0)
            .expect("player-Creature row");
        assert_eq!(pc.current_hp, 72);
        assert_eq!(pc.max_hp, 80);
    }

    #[test]
    fn enter_combat_spawns_encounter_members_with_declared_hp_and_ai() {
        let rs = fresh_run();
        let encounter = select_first(act1_normal_pool());
        let state = enter_combat(&rs, encounter);
        assert_eq!(state.enemy_uids.len(), 1);
        let enemy_uid = state.enemy_uids[0];
        let enemy = state
            .creatures
            .iter()
            .find(|c| c.id == enemy_uid.0)
            .expect("Nibbit row");
        assert_eq!(enemy.species, Some(MonsterKind::Nibbit));
        assert_eq!(enemy.current_hp, 45);
        assert_eq!(enemy.max_hp, 45);
        assert!(enemy.ai.is_some(), "Nibbit AI wired");
    }

    #[test]
    fn enter_combat_from_roster_propagates_ascension_to_state_and_attack_damage() {
        use sts2_core::Intent;

        let acid_goop_damage = |state: &CombatState| {
            let enemy = state
                .creatures
                .iter()
                .find(|c| c.id == state.enemy_uids[0].0)
                .expect("wurm row");
            match enemy
                .ai
                .as_ref()
                .expect("wurm AI wired")
                .current_move()
                .intents[0]
            {
                Intent::Attack { damage } => damage,
                other => panic!("FIRST_ACID_GOOP must be an Attack, got {other:?}"),
            }
        };

        let roster = [(MonsterKind::FuzzyWurmCrawler, MonsterSpawnArgs::None, 57)];

        let base = enter_combat_from_roster(
            &fresh_run(),
            &roster,
            sts2_core::runstate::RoomType::Monster,
        );
        assert_eq!(base.ascension, 0, "A0 run carries ascension 0 into combat");
        assert_eq!(
            acid_goop_damage(&base),
            4,
            "A0 AcidGoop damage is the base 4"
        );

        let rs9 = RunState {
            ascension_level: 9,
            ..fresh_run()
        };
        let deadly =
            enter_combat_from_roster(&rs9, &roster, sts2_core::runstate::RoomType::Monster);
        assert_eq!(
            deadly.ascension, 9,
            "A9 run carries ascension 9 into combat"
        );
        assert_eq!(
            acid_goop_damage(&deadly),
            6,
            "A9 (DeadlyEnemies) scales AcidGoop damage to 6"
        );
    }

    #[test]
    fn enter_combat_from_roster_scales_on_spawn_powers_858() {
        use sts2_core::powers::PowerKind;

        fn enemy_power(state: &CombatState, power: PowerKind) -> i32 {
            let uid = state.enemy_uids[0];
            let c = state.creatures.iter().find(|c| c.id == uid.0).unwrap();
            c.powers
                .iter()
                .filter_map(|pu| state.powers.get_by_id(pu.0))
                .filter(|p| p.kind == power)
                .map(|p| p.amount)
                .sum()
        }

        let cases: [(MonsterKind, i32, PowerKind, [i32; 3]); 3] = [
            (MonsterKind::TerrorEel, 150, PowerKind::Shriek, [70, 75, 75]),
            (
                MonsterKind::FrogKnight,
                199,
                PowerKind::Plating,
                [15, 19, 19],
            ),
            (
                MonsterKind::InfestedPrism,
                171,
                PowerKind::VitalSpark,
                [2, 2, 3],
            ),
        ];
        for (kind, hp, power, wants) in cases {
            for (asc, want) in [7u8, 8, 10].into_iter().zip(wants) {
                let rs = RunState {
                    ascension_level: asc,
                    ..fresh_run()
                };
                let state = enter_combat_from_roster(
                    &rs,
                    &[(kind, MonsterSpawnArgs::None, hp)],
                    sts2_core::runstate::RoomType::Monster,
                );
                assert_eq!(
                    enemy_power(&state, power),
                    want,
                    "{kind:?} {power:?} at A{asc}"
                );
                if kind == MonsterKind::FrogKnight {
                    let uid = state.enemy_uids[0];
                    let block = state
                        .creatures
                        .iter()
                        .find(|c| c.id == uid.0)
                        .unwrap()
                        .block;
                    assert_eq!(block, want, "FrogKnight opening block at A{asc}");
                }
            }
        }
    }

    #[test]
    fn enter_combat_from_roster_plumbs_room_type_flags() {
        use sts2_core::runstate::RoomType;

        let roster = [(MonsterKind::FuzzyWurmCrawler, MonsterSpawnArgs::None, 57)];

        let elite = enter_combat_from_roster(&fresh_run(), &roster, RoomType::Elite);
        assert!(elite.is_elite, "Elite room sets is_elite");
        assert!(!elite.is_boss, "Elite room leaves is_boss false");

        let boss = enter_combat_from_roster(&fresh_run(), &roster, RoomType::Boss);
        assert!(boss.is_boss, "Boss room sets is_boss");
        assert!(!boss.is_elite, "Boss room leaves is_elite false");

        let normal = enter_combat_from_roster(&fresh_run(), &roster, RoomType::Monster);
        assert!(!normal.is_elite, "Monster room leaves is_elite false");
        assert!(!normal.is_boss, "Monster room leaves is_boss false");
    }

    #[test]
    fn enter_combat_boss_pool_spawns_vantom_at_173() {
        let rs = fresh_run();
        let encounter = select_first(act1_boss_pool());
        let state = enter_combat(&rs, encounter);
        assert_eq!(state.enemy_uids.len(), 1);
        let enemy = state
            .creatures
            .iter()
            .find(|c| c.id == state.enemy_uids[0].0)
            .expect("Vantom row");
        assert_eq!(enemy.species, Some(MonsterKind::Vantom));
        assert_eq!(enemy.current_hp, 173);
        assert!(enemy.ai.is_some(), "Vantom AI wired");
    }

    #[test]
    fn enter_combat_mirrors_run_relics_into_combat() {
        // Bead `sts2-rs-pfiwm`: every run-carried relic is
        // materialized into a combat-side `Relic` row (keyed by
        // `RelicKind`) so its listeners fire.
        let mut rs = fresh_run();
        rs.relics.push(sts2_core::RelicId::BurningBlood);
        let state = enter_combat(&rs, select_first(act1_normal_pool()));
        assert!(
            state
                .relics
                .iter()
                .any(|r| r.kind == sts2_core::RelicKind::BurningBlood),
            "BurningBlood mirrored into combat"
        );
    }

    #[test]
    fn enter_combat_preserves_relic_order() {
        // Relic trigger order is observable — the mirror must keep
        // `rs.relics` pickup order.
        let mut rs = fresh_run();
        rs.relics.push(sts2_core::RelicId::BurningBlood);
        rs.relics.push(sts2_core::RelicId::Anchor);
        rs.relics.push(sts2_core::RelicId::Vajra);
        let state = enter_combat(&rs, select_first(act1_normal_pool()));
        let kinds: Vec<_> = state.relics.iter().map(|r| r.kind).collect();
        assert_eq!(
            kinds,
            vec![
                sts2_core::RelicKind::BurningBlood,
                sts2_core::RelicKind::Anchor,
                sts2_core::RelicKind::Vajra,
            ]
        );
    }

    /// TinkerTime grants a MadScience whose `(type, rider)` morph is packed
    /// into the master_deck card's `VarKey::Generic` slot. That morph must
    /// (1) flow into combat — `enter_combat` clones the deck card — and
    /// (2) survive a combat boundary: after `exit_combat`, a SECOND combat
    /// still sees the moded card. This is the run-persistent storage the
    /// TinkerTime port relies on (no end-of-combat reset on the run side).
    /// Bead `sts2-rs-2guyj`.
    #[test]
    fn mad_science_morph_survives_combat_boundary() {
        use crate::cards::colorless::helpers::{
            pack_tinker_time, set_mad_science_variant, TinkerTimeRider,
        };
        use sts2_core::cards::{CardId, CardType, VarKey};

        let mut rs = fresh_run();
        // Grant a moded MadScience exactly as the TinkerTime rider handler does.
        let mut card = crate::cards::spec_index::card_pod_from_id(CardId::MadScience, false)
            .expect("MadScience registered in COLORLESS_SPECS");
        set_mad_science_variant(&mut card, CardType::Power, TinkerTimeRider::Expertise);
        rs.master_deck.push(card);
        let expected = pack_tinker_time(CardType::Power, TinkerTimeRider::Expertise);

        // (1) The morph flows into the first combat's card store.
        let combat1 = enter_combat(&rs, select_first(act1_normal_pool()));
        let in_combat1 = combat1
            .cards
            .iter()
            .find(|c| c.card_id == CardId::MadScience)
            .expect("MadScience cloned into combat");
        assert_eq!(in_combat1.combat_var(VarKey::Generic), expected);

        // Boundary: leave combat.
        exit_combat(&mut rs, &combat1);

        // The run-side deck card still carries the morph...
        let deck_card = rs
            .master_deck
            .iter()
            .find(|c| c.card_id == CardId::MadScience)
            .expect("MadScience still in the deck");
        assert_eq!(
            deck_card.combat_var(VarKey::Generic),
            expected,
            "morph survives exit_combat",
        );

        // (2) ...and a SECOND combat still sees the moded card.
        let combat2 = enter_combat(&rs, select_first(act1_normal_pool()));
        let in_combat2 = combat2
            .cards
            .iter()
            .find(|c| c.card_id == CardId::MadScience)
            .expect("MadScience cloned into the second combat");
        assert_eq!(
            in_combat2.combat_var(VarKey::Generic),
            expected,
            "morph survives the combat boundary",
        );
    }

    #[test]
    fn enter_combat_mirrors_neow_relics_as_inert_markers() {
        // 2026-07-17 soft-drop census wave 3: the last W9 Neow reward
        // deferrals (PhialHolster / NeowsBones / HeftyTablet) gained
        // combat-inert marker kinds (following WingedBoots /
        // NeowsTalisman from wave 2), so `RelicId::to_relic_kind` is
        // now total and EVERY run-side relic materializes a combat row.
        // The markers have zero combat listeners — the row is a no-op —
        // but its presence keeps the state-dict registry, the pycli
        // adapter, and run-bridged combat consistent.
        let mut rs = fresh_run();
        rs.relics.push(sts2_core::RelicId::BurningBlood);
        rs.relics.push(sts2_core::RelicId::PhialHolster); // inert marker (wave 3)
        rs.relics.push(sts2_core::RelicId::WingedBoots); // inert marker (wave 2)
        rs.relics.push(sts2_core::RelicId::Anchor);
        let state = enter_combat(&rs, select_first(act1_normal_pool()));
        let kinds: Vec<_> = state.relics.iter().map(|r| r.kind).collect();
        assert_eq!(
            kinds,
            vec![
                sts2_core::RelicKind::BurningBlood,
                sts2_core::RelicKind::PhialHolster,
                sts2_core::RelicKind::WingedBoots,
                sts2_core::RelicKind::Anchor,
            ],
            "every relic mirrors into combat; inert markers are no-op rows"
        );
    }

    #[test]
    fn enter_combat_seeds_counter_from_initial_counter_when_uncounted() {
        // A countdown relic the run has never recorded a counter for
        // seeds from `RelicKind::initial_counter()` (EmberTea = 5), not 0.
        let mut rs = fresh_run();
        rs.relics.push(sts2_core::RelicId::EmberTea);
        let state = enter_combat(&rs, select_first(act1_normal_pool()));
        let ember = state
            .relics
            .iter()
            .find(|r| r.kind == sts2_core::RelicKind::EmberTea)
            .expect("EmberTea mirrored");
        assert_eq!(ember.counter, 5, "seeds from initial_counter, not 0");
    }

    #[test]
    fn enter_combat_prefers_recorded_counter_over_initial() {
        // Once a relic has been through a combat, the run-side
        // `relic_counters` value (e.g. EmberTea decremented to 3) wins
        // over the fresh `initial_counter`.
        let mut rs = fresh_run();
        rs.relics.push(sts2_core::RelicId::EmberTea);
        rs.relic_counters.insert(sts2_core::RelicId::EmberTea, 3);
        let state = enter_combat(&rs, select_first(act1_normal_pool()));
        let ember = state
            .relics
            .iter()
            .find(|r| r.kind == sts2_core::RelicKind::EmberTea)
            .expect("EmberTea mirrored");
        assert_eq!(ember.counter, 3, "recorded counter wins");
    }

    #[test]
    fn relic_parity_gate_combat_start_grants_match_csharp() {
        use sts2_core::PowerKind;

        // Install the process-global relic dispatch registries so the
        // per-relic `before_combat_start` listeners actually fire.
        crate::relics::dispatch::ensure_installed();
        sts2_core::relic_effects::ensure_installed();

        let power_cases = [
            (sts2_core::RelicId::Vajra, PowerKind::Strength, 1),
            (sts2_core::RelicId::BronzeScales, PowerKind::Thorns, 3),
            (
                sts2_core::RelicId::OddlySmoothStone,
                PowerKind::Dexterity,
                1,
            ),
        ];
        for (relic, power, expected) in power_cases {
            let mut rs = fresh_run();
            rs.relics.push(relic);
            let state = enter_combat(&rs, select_first(act1_normal_pool()));
            assert_eq!(
                state.player_power_amount(power),
                expected,
                "{relic:?}: expected {expected} {power:?} at combat start (C# value)"
            );
            // Control: the same combat without the relic grants nothing.
            let bare = enter_combat(&fresh_run(), select_first(act1_normal_pool()));
            assert_eq!(
                bare.player_power_amount(power),
                0,
                "{power:?} only present because {relic:?} fired"
            );
        }

        let mut rs = fresh_run();
        rs.relics.push(sts2_core::RelicId::Anchor);
        let state = enter_combat(&rs, select_first(act1_normal_pool()));
        assert_eq!(
            state.player.block, 10,
            "Anchor grants 10 block at combat start (C# value)"
        );
        let bare = enter_combat(&fresh_run(), select_first(act1_normal_pool()));
        assert_eq!(
            bare.player.block, 0,
            "block only present because Anchor fired"
        );
    }

    #[test]
    fn meat_on_the_bone_checks_hp_after_chosen_cheese() {
        use sts2_core::RelicId::{ChosenCheese, MeatOnTheBone};

        crate::relics::dispatch::ensure_installed();
        sts2_core::relic_effects::ensure_installed();
        for (hp, max_hp, relics, expected) in [
            (40, 80, vec![MeatOnTheBone], (52, 80)),
            (40, 80, vec![MeatOnTheBone, ChosenCheese], (41, 81)),
            (40, 80, vec![ChosenCheese, MeatOnTheBone], (41, 81)),
            (39, 79, vec![ChosenCheese, MeatOnTheBone], (52, 80)),
        ] {
            let mut rs = fresh_run();
            rs.current_hp = hp;
            rs.max_hp = max_hp;
            rs.relics.extend(relics);
            let mut combat = enter_combat(&rs, select_first(act1_normal_pool()));
            combat.player_won = true;
            let _ = sts2_core::relic_effects::dispatch_after_combat_victory(&mut combat);
            exit_combat(&mut rs, &combat);
            let _ = sts2_core::run_effects::dispatch_after_combat_end(&mut rs);
            assert_eq!((rs.current_hp, rs.max_hp), expected, "{hp}/{max_hp}");
        }
    }

    #[test]
    fn sword_of_stone_transforms_on_fifth_elite_win() {
        use sts2_core::runstate::RoomType::{Boss, Elite, Monster};
        use sts2_core::RelicId::{Anchor, SwordOfJade, SwordOfStone};

        crate::relics::dispatch::ensure_installed();
        sts2_core::relic_effects::ensure_installed();
        let mut rs = fresh_run();
        rs.relics.extend([SwordOfStone, Anchor]);
        let roster = [(MonsterKind::FuzzyWurmCrawler, MonsterSpawnArgs::None, 57)];
        for room in [Elite, Elite, Boss, Elite, Monster, Elite, Elite] {
            assert_eq!(rs.relics, [SwordOfStone, Anchor]);
            let mut combat = enter_combat_from_roster(&rs, &roster, room);
            let enemy = combat.enemy_uids[0];
            sts2_core::creature_by_id_mut(&mut combat.creatures, enemy.0)
                .unwrap()
                .current_hp = 0;
            let _ = sts2_core::combat_loop::check_combat_end(&mut combat);
            assert!(combat.player_won);
            exit_combat(&mut rs, &combat);
        }
        assert_eq!(rs.relics, [SwordOfJade, Anchor]);
        let next = enter_combat_from_roster(&rs, &roster, Monster);
        assert_eq!(next.player_power_amount(sts2_core::PowerKind::Strength), 3);
    }

    #[test]
    fn lethal_beat_down_leaves_letter_opener_reset() {
        use crate::cards::spec_index::card_pod_from_id;
        use sts2_core::cards::CardId::{BeatDown, StrikeIronclad};
        use sts2_core::runstate::RoomType;
        use sts2_core::RelicId::LetterOpener;

        crate::cards::dispatch::ensure_installed();
        sts2_core::relic_effects::ensure_installed();
        let mut rs = fresh_run();
        rs.game_version = sts2_core::GameVersion::V0_111_0;
        rs.relics.push(LetterOpener);
        rs.master_deck.clear();
        for id in [BeatDown, StrikeIronclad, StrikeIronclad] {
            rs.master_deck.push(card_pod_from_id(id, false).unwrap());
        }
        let nibbit = MonsterSpawnArgs::Nibbit {
            is_alone: true,
            is_front: true,
        };
        let roster = [(MonsterKind::Nibbit, nibbit, 6)];
        let mut combat = enter_combat_from_roster(&rs, &roster, RoomType::Monster);
        // Checking for a second Strike ends combat before Beat Down finishes.
        for uid in combat.player.hand.clone() {
            if combat.cards[uid.get() as usize - 1].card_id == StrikeIronclad {
                sts2_core::cards::discard(&mut combat.player, uid).unwrap();
            }
        }
        sts2_core::combat_loop::play_card(&mut combat, 0, None);
        assert!(combat.player_won);
        exit_combat(&mut rs, &combat);
        assert_eq!(rs.relic_counters[&LetterOpener], 0);
    }

    #[test]
    fn exit_combat_flushes_relic_counters_back_to_run() {
        // The combat-side counter (e.g. EmberTea decremented this
        // fight) is written back keyed by RelicId for the next room.
        let mut rs = fresh_run();
        rs.relics.push(sts2_core::RelicId::EmberTea);
        let mut state = enter_combat(&rs, select_first(act1_normal_pool()));
        // Simulate the relic's per-combat decrement.
        for r in &mut state.relics {
            if r.kind == sts2_core::RelicKind::EmberTea {
                r.counter = 4;
            }
        }
        exit_combat(&mut rs, &state);
        assert_eq!(
            rs.relic_counters.get(&sts2_core::RelicId::EmberTea),
            Some(&4),
            "decremented counter flushed back to run"
        );
    }

    #[test]
    fn enter_combat_seeds_potion_belt_from_run_state() {
        // Bead `sts2-rs-01o`: potions held at the run level are seeded
        // into the combat-side belt so they're drinkable this fight.
        let mut rs = fresh_run();
        rs.potions.push(sts2_core::potions::PotionKind::FirePotion);
        rs.potions
            .push(sts2_core::potions::PotionKind::EnergyPotion);
        let state = enter_combat(&rs, select_first(act1_normal_pool()));
        assert_eq!(
            state.player.potions.as_slice(),
            &[
                sts2_core::potions::PotionKind::FirePotion,
                sts2_core::potions::PotionKind::EnergyPotion,
            ]
        );
    }

    #[test]
    fn exit_combat_writes_potion_belt_back_to_run_state() {
        // Bead `sts2-rs-01o`: potions drunk in combat are gone; kept
        // ones persist to the next room.
        let mut rs = fresh_run();
        rs.potions.push(sts2_core::potions::PotionKind::FirePotion);
        rs.potions
            .push(sts2_core::potions::PotionKind::EnergyPotion);
        let mut state = enter_combat(&rs, select_first(act1_normal_pool()));
        // Simulate drinking the Fire Potion (remove first slot).
        state.player.potions.remove(0);

        exit_combat(&mut rs, &state);
        assert_eq!(
            rs.potions,
            vec![sts2_core::potions::PotionKind::EnergyPotion],
            "drunk potion removed; remaining potion persists"
        );
    }

    #[test]
    fn belt_slot_hole_from_combat_drink_steers_next_reward_claim() {
        use sts2_core::potions::PotionKind;
        let mut rs = fresh_run();
        assert!(rs.add_potion_to_belt(PotionKind::FirePotion));
        assert!(rs.add_potion_to_belt(PotionKind::EnergyPotion));
        let mut state = enter_combat(&rs, select_first(act1_normal_pool()));
        // Drink the Fire Potion (visible index 0) via the slot-aware
        // helper the use_potion path calls.
        assert_eq!(state.player.remove_potion_at(0), PotionKind::FirePotion);
        exit_combat(&mut rs, &state);
        assert_eq!(rs.potions, vec![PotionKind::EnergyPotion]);
        // The post-combat drop fills the emptied slot 0 → lists FIRST.
        assert!(rs.claim_potion_reward(PotionKind::BlockPotion));
        assert_eq!(
            rs.potions,
            vec![PotionKind::BlockPotion, PotionKind::EnergyPotion],
            "reward potion fills the drunk slot 0 and lists before the held potion"
        );
    }

    #[test]
    fn enter_combat_propagates_act_index() {
        let mut rs = fresh_run();
        rs.act_index = 3;
        let state = enter_combat(&rs, select_first(act1_normal_pool()));
        assert_eq!(state.act_index, 3);
    }

    #[test]
    fn exit_combat_writes_back_current_hp() {
        let mut rs = fresh_run();
        let mut state = enter_combat(&rs, select_first(act1_normal_pool()));
        // Simulate damage during combat.
        state.player.current_hp = 41;

        exit_combat(&mut rs, &state);
        assert_eq!(rs.current_hp, 41);
    }

    #[test]
    fn exit_combat_writes_back_max_hp_gain() {
        // Combat-side max-HP gains (Feed kill, FruitJuice, …) must persist to the
        // run. enter_combat carries max_hp IN; exit_combat must carry it back OUT,
        // and clamp current_hp to the FRESH max — not the stale pre-combat value.
        let mut rs = fresh_run();
        let before = rs.max_hp;
        let mut state = enter_combat(&rs, select_first(act1_normal_pool()));
        // Simulate an in-combat +3 max-HP gain that also raises current_hp.
        state.player.max_hp = before + 3;
        state.player.current_hp = before + 3;

        exit_combat(&mut rs, &state);
        assert_eq!(rs.max_hp, before + 3, "in-combat +3 max_hp persists to run");
        assert_eq!(
            rs.current_hp,
            before + 3,
            "current_hp clamps to the fresh (raised) max, not the stale one"
        );
    }

    #[test]
    fn exit_combat_clamps_current_hp_to_max_hp() {
        let mut rs = fresh_run();
        let mut state = enter_combat(&rs, select_first(act1_normal_pool()));
        // Hypothetical over-heal beyond max_hp — bridge clamps.
        state.player.current_hp = 999;
        exit_combat(&mut rs, &state);
        assert_eq!(rs.current_hp, rs.max_hp);
    }

    // ─── sts2-rs-o62e7: LavaLamp firing-site shim ─────────────────────

    #[test]
    fn enter_combat_seeds_lava_lamp_mirror_when_run_carries_it() {
        let mut rs = fresh_run();
        rs.relics.push(sts2_core::RelicId::LavaLamp);
        let state = enter_combat(&rs, select_first(act1_normal_pool()));
        let lava_lamp = state
            .relics
            .iter()
            .find(|r| r.kind == sts2_core::RelicKind::LavaLamp)
            .expect("LavaLamp mirror row pushed by enter_combat");
        assert_eq!(lava_lamp.counter, 0, "fresh combat starts clean");
    }

    #[test]
    fn enter_combat_skips_lava_lamp_mirror_when_run_lacks_it() {
        let rs = fresh_run();
        let state = enter_combat(&rs, select_first(act1_normal_pool()));
        assert!(
            !state
                .relics
                .iter()
                .any(|r| r.kind == sts2_core::RelicKind::LavaLamp),
            "no LavaLamp ownership → no mirror row"
        );
    }

    #[test]
    fn exit_combat_flushes_lava_lamp_flag_back_to_run_state() {
        crate::relics::dispatch::ensure_installed();
        sts2_core::relic_effects::ensure_installed();
        let mut rs = fresh_run();
        rs.relics.push(sts2_core::RelicId::LavaLamp);
        let mut state = enter_combat(&rs, select_first(act1_normal_pool()));
        // Simulate the combat-side listener firing on a damage event:
        // the dispatcher routes through `on_after_damage_received_lava_lamp`,
        // which latches `Relic.counter = 1`.
        let ctx = sts2_core::hooks::DamageCtx {
            // LavaLamp gates on `target == Player`; dealer is
            // unused so any variant is fine. Mirror the "unknown
            // dealer" shape from the Phase-2 fixture: `Player`.
            dealer: sts2_core::hooks::CreatureRef::Player,
            target: sts2_core::hooks::CreatureRef::Player,
            props: sts2_core::hooks::ValueProps::NONE,
        };
        let _ = sts2_core::relic_effects::dispatch_after_damage_received(&mut state, &ctx, 5);
        exit_combat(&mut rs, &state);
        assert_eq!(
            rs.relic_counters[&sts2_core::RelicId::LavaLamp],
            1,
            "damage taken → counter mirrored to run state"
        );
    }

    #[test]
    fn exit_combat_writes_zero_for_clean_combat() {
        let mut rs = fresh_run();
        rs.relics.push(sts2_core::RelicId::LavaLamp);
        let state = enter_combat(&rs, select_first(act1_normal_pool()));
        // No damage dispatched — counter stays at 0.
        exit_combat(&mut rs, &state);
        assert_eq!(
            rs.relic_counters[&sts2_core::RelicId::LavaLamp],
            0,
            "clean combat → counter is 0"
        );
    }

    /// **Full chain (real damage)** — a real combat damage event routed
    /// through `apply_damage_to_player` auto-fires the registered
    /// `after_damage_received` listener (no manual dispatch), latching the
    /// combat-side flag; `exit_combat` mirrors it to the run state; and the
    /// run-side `modify_card_reward_options_late` listener then leaves the
    /// reward cards un-upgraded. Locks in the end-to-end o62e7 wiring.
    #[test]
    fn lava_lamp_full_chain_real_damage_blocks_reward_upgrade() {
        use sts2_core::cards::CardId;
        crate::relics::dispatch::ensure_installed();
        sts2_core::relic_effects::ensure_installed();
        let mut rs = fresh_run();
        rs.relics.push(sts2_core::RelicId::LavaLamp);
        let mut state = enter_combat(&rs, select_first(act1_normal_pool()));
        // Real (non-unblockable) damage through the combat pipeline — the
        // pipeline calls dispatch_after_damage_received itself.
        let _ = sts2_core::combat_loop::apply_damage_to_player(
            &mut state,
            sts2_core::hooks::CreatureRef::Player,
            5,
            sts2_core::hooks::ValueProps::MOVE,
            None,
        );
        let counter = state
            .relics
            .iter()
            .find(|r| r.kind == sts2_core::RelicKind::LavaLamp)
            .expect("mirror row present")
            .counter;
        assert_eq!(counter, 1, "real damage auto-latches the LavaLamp flag");
        exit_combat(&mut rs, &state);
        assert_eq!(
            rs.relic_counters[&sts2_core::RelicId::LavaLamp],
            1,
            "flag flushed to run state"
        );
        // Reward path: took damage → cards NOT upgraded.
        let mut cards =
            vec![
                crate::cards::spec_index::card_pod_from_id(CardId::StrikeIronclad, false)
                    .expect("strike pod"),
            ];
        let _ =
            sts2_core::run_effects::dispatch_modify_card_reward_options_late(&mut rs, &mut cards);
        assert!(
            !cards[0].upgraded,
            "took damage → reward cards stay un-upgraded"
        );
    }

    /// **Full chain (clean combat)** — no damage taken leaves the flag at
    /// 0 through `exit_combat`, and the reward listener upgrades the
    /// upgradable reward cards.
    #[test]
    fn lava_lamp_full_chain_clean_combat_upgrades_reward() {
        use sts2_core::cards::CardId;
        crate::relics::dispatch::ensure_installed();
        sts2_core::relic_effects::ensure_installed();
        let mut rs = fresh_run();
        rs.relics.push(sts2_core::RelicId::LavaLamp);
        let state = enter_combat(&rs, select_first(act1_normal_pool()));
        // No damage dispatched.
        exit_combat(&mut rs, &state);
        assert_eq!(rs.relic_counters[&sts2_core::RelicId::LavaLamp], 0);
        let mut cards =
            vec![
                crate::cards::spec_index::card_pod_from_id(CardId::StrikeIronclad, false)
                    .expect("strike pod"),
            ];
        let _ =
            sts2_core::run_effects::dispatch_modify_card_reward_options_late(&mut rs, &mut cards);
        assert!(
            cards[0].upgraded,
            "no damage → reward cards upgraded by LavaLamp"
        );
    }

    #[test]
    fn after_damage_received_lava_lamp_gates_on_unblockable() {
        crate::relics::dispatch::ensure_installed();
        sts2_core::relic_effects::ensure_installed();
        let mut rs = fresh_run();
        rs.relics.push(sts2_core::RelicId::LavaLamp);
        let mut state = enter_combat(&rs, select_first(act1_normal_pool()));
        let player_uid = state
            .player
            .creature_uid
            .expect("player-Creature initialized");
        // UNBLOCKABLE damage must NOT trip the flag (Python parity).
        let ctx = sts2_core::hooks::DamageCtx {
            dealer: sts2_core::hooks::CreatureRef::Enemy(player_uid),
            target: sts2_core::hooks::CreatureRef::Player,
            props: sts2_core::hooks::ValueProps::UNBLOCKABLE,
        };
        let _ = sts2_core::relic_effects::dispatch_after_damage_received(&mut state, &ctx, 5);
        let lava_lamp = state
            .relics
            .iter()
            .find(|r| r.kind == sts2_core::RelicKind::LavaLamp)
            .expect("mirror row present");
        assert_eq!(
            lava_lamp.counter, 0,
            "UNBLOCKABLE damage must not latch the flag"
        );
    }

    #[test]
    fn reset_lava_lamp_flag_clears_run_state_slot_when_owned() {
        let mut rs = fresh_run();
        rs.relics.push(sts2_core::RelicId::LavaLamp);
        rs.relic_counters.insert(sts2_core::RelicId::LavaLamp, 1);
        reset_lava_lamp_flag(&mut rs);
        assert_eq!(rs.relic_counters[&sts2_core::RelicId::LavaLamp], 0);
    }

    #[test]
    fn reset_lava_lamp_flag_is_noop_when_unowned() {
        let mut rs = fresh_run();
        // No LavaLamp in rs.relics.
        reset_lava_lamp_flag(&mut rs);
        assert!(!rs
            .relic_counters
            .contains_key(&sts2_core::RelicId::LavaLamp));
    }

    /// End-to-end: combat damage on LavaLamp owner → exit_combat
    /// flushes the flag → run-side modify_card_reward_options_late
    /// listener SUPPRESSES upgrades (damage taken). Then a clean
    /// combat → upgrades fire. Exercises both o62e7 (firing site) +
    /// 67co3 (consumer) in one flow.
    #[test]
    fn lava_lamp_end_to_end_dirty_then_clean_combat() {
        crate::relics::dispatch::ensure_installed();
        sts2_core::relic_effects::ensure_installed();

        let mut rs = fresh_run();
        rs.relics.push(sts2_core::RelicId::LavaLamp);

        // === Combat 1: dirty (player takes damage) ===
        reset_lava_lamp_flag(&mut rs);
        let mut state = enter_combat(&rs, select_first(act1_normal_pool()));
        let ctx = sts2_core::hooks::DamageCtx {
            dealer: sts2_core::hooks::CreatureRef::Player,
            target: sts2_core::hooks::CreatureRef::Player,
            props: sts2_core::hooks::ValueProps::NONE,
        };
        let _ = sts2_core::relic_effects::dispatch_after_damage_received(&mut state, &ctx, 3);
        exit_combat(&mut rs, &state);
        let mut cards = vec![sts2_core::cards::Card {
            card_id: sts2_core::cards::CardId::StrikeIronclad,
            upgraded: false,
            ..sts2_core::cards::Card::pod_defaults()
        }];
        let _ =
            sts2_core::run_effects::dispatch_modify_card_reward_options_late(&mut rs, &mut cards);
        assert!(
            !cards[0].upgraded,
            "dirty combat → card reward NOT upgraded"
        );

        // === Combat 2: clean (no damage) ===
        reset_lava_lamp_flag(&mut rs);
        let state = enter_combat(&rs, select_first(act1_normal_pool()));
        // No damage dispatched.
        exit_combat(&mut rs, &state);
        let mut cards = vec![sts2_core::cards::Card {
            card_id: sts2_core::cards::CardId::StrikeIronclad,
            upgraded: false,
            ..sts2_core::cards::Card::pod_defaults()
        }];
        let _ =
            sts2_core::run_effects::dispatch_modify_card_reward_options_late(&mut rs, &mut cards);
        assert!(cards[0].upgraded, "clean combat → card reward upgraded");
    }

    #[test]
    fn the_scythe_growth_persists_across_combat_round_trip() {
        use crate::cards::necrobinder::the_scythe::play_the_scythe;
        use sts2_core::cards::CardId;

        crate::cards::dispatch::ensure_installed();

        let mut rs = fresh_run();
        rs.master_deck.push(
            crate::cards::spec_index::card_pod_from_id(CardId::TheScythe, false)
                .expect("scythe spec"),
        );
        // Sanity: master starts at the spec base.
        assert_eq!(rs.master_deck[0].base_damage, 13);

        // === Combat 1 ===
        let mut state = enter_combat(&rs, select_first(act1_normal_pool()));
        // The combat copy starts at the master's base.
        let scythe_idx = state
            .cards
            .iter()
            .position(|c| c.card_id == CardId::TheScythe)
            .expect("scythe cloned into combat");
        assert_eq!(state.cards[scythe_idx].base_damage, 13);

        // Drive two plays through the real handler.
        let enemy = state.enemy_uids[0];
        let uid = state.cards[scythe_idx].uid;
        state.player.play.push(uid);
        play_the_scythe(&mut state, Some(enemy));
        state.player.play.pop();
        state.player.play.push(uid);
        play_the_scythe(&mut state, Some(enemy));
        state.player.play.pop();
        assert_eq!(
            state.cards[scythe_idx].base_damage, 21,
            "two plays: 13 → 17 → 21 (v0.107.1 Increase 4)"
        );

        exit_combat(&mut rs, &state);
        assert_eq!(
            rs.master_deck[0].base_damage, 21,
            "growth folded back onto the master-deck Scythe"
        );

        // === Combat 2 starts boosted ===
        let state2 = enter_combat(&rs, select_first(act1_normal_pool()));
        let scythe2 = state2
            .cards
            .iter()
            .find(|c| c.card_id == CardId::TheScythe)
            .expect("scythe cloned into combat 2");
        assert_eq!(
            scythe2.base_damage, 21,
            "next combat's Scythe copy starts from the accumulated value"
        );
    }

    #[test]
    fn genetic_algorithm_growth_persists_across_combat_round_trip() {
        use crate::cards::defect::genetic_algorithm::play_genetic_algorithm;
        use sts2_core::cards::CardId;

        crate::cards::dispatch::ensure_installed();

        let mut rs = fresh_run();
        rs.master_deck.push(
            crate::cards::spec_index::card_pod_from_id(CardId::GeneticAlgorithm, false)
                .expect("genetic algorithm spec"),
        );
        assert_eq!(
            rs.master_deck[0].base_block, 1,
            "C# CurrentBlock starts at 1"
        );

        // === Combat 1: two plays, 1 -> 4 -> 7 ===
        let mut state = enter_combat(&rs, select_first(act1_normal_pool()));
        let ga_idx = state
            .cards
            .iter()
            .position(|c| c.card_id == CardId::GeneticAlgorithm)
            .expect("GA cloned into combat");
        assert_eq!(state.cards[ga_idx].base_block, 1);
        let uid = state.cards[ga_idx].uid;
        for _ in 0..2 {
            state.player.play.push(uid);
            play_genetic_algorithm(&mut state, None);
            state.player.play.pop();
        }
        assert_eq!(state.cards[ga_idx].base_block, 7, "two plays: 1 -> 4 -> 7");

        exit_combat(&mut rs, &state);
        assert_eq!(
            rs.master_deck[0].base_block, 7,
            "growth folded back onto the master-deck GA"
        );
        assert_eq!(rs.master_deck[0].base_damage, 0, "damage stat untouched");

        // === Combat 2 starts boosted ===
        let state2 = enter_combat(&rs, select_first(act1_normal_pool()));
        let ga2 = state2
            .cards
            .iter()
            .find(|c| c.card_id == CardId::GeneticAlgorithm)
            .expect("GA cloned into combat 2");
        assert_eq!(
            ga2.base_block, 7,
            "next combat's GA starts from the accumulated value"
        );
    }

    #[test]
    fn exit_combat_stages_forbidden_grimoire_card_removals() {
        let mut rs = fresh_run();
        let mut combat = enter_combat(&rs, select_first(act1_normal_pool()));
        let player_uid = combat
            .player
            .creature_uid
            .expect("player-Creature initialized");
        sts2_core::card_effects::apply_power_to_creature(
            &mut combat,
            player_uid,
            sts2_core::PowerKind::ForbiddenGrimoire,
            2,
        );

        exit_combat(&mut rs, &combat);

        assert_eq!(
            rs.pending_rewards,
            vec![sts2_core::runstate::Reward::RemoveCard { count: 2 }],
            "ForbiddenGrimoire(2) stages 2 card-removal picks at combat end"
        );
    }

    /// No ForbiddenGrimoire → no card-removal reward staged.
    #[test]
    fn exit_combat_stages_no_removal_without_grimoire() {
        let mut rs = fresh_run();
        let combat = enter_combat(&rs, select_first(act1_normal_pool()));
        exit_combat(&mut rs, &combat);
        assert!(
            !rs.pending_rewards
                .iter()
                .any(|r| matches!(r, sts2_core::runstate::Reward::RemoveCard { .. })),
            "no Grimoire → no card-removal reward"
        );
    }

    #[test]
    fn exit_combat_grants_royalties_gold_on_victory() {
        let mut rs = fresh_run();
        let gold_before = rs.gold;
        let mut combat = enter_combat(&rs, select_first(act1_normal_pool()));
        combat.player_won = true;
        let player_uid = combat
            .player
            .creature_uid
            .expect("player-Creature initialized");
        sts2_core::card_effects::apply_power_to_creature(
            &mut combat,
            player_uid,
            sts2_core::PowerKind::Royalties,
            30,
        );

        exit_combat(&mut rs, &combat);

        assert_eq!(
            rs.gold,
            gold_before + 30,
            "Royalties(30) on victory grants 30 gold"
        );
        assert_eq!(rs.sls2_extra_gold_reward_draws, 1);
    }

    #[test]
    fn exit_combat_skips_royalties_only_for_act_three_bosses() {
        use sts2_core::runstate::RoomType::{Boss, Monster};

        for (act, room, payout) in [(2, Boss, 40), (3, Monster, 40), (3, Boss, 0)] {
            let mut rs = fresh_run();
            rs.act_index = act;
            let gold_before = rs.gold;
            let roster = [(MonsterKind::Nibbit, MonsterSpawnArgs::None, 45)];
            let mut combat = enter_combat_from_roster(&rs, &roster, room);
            combat.player_won = true;
            let player_uid = combat.player.creature_uid.unwrap();
            sts2_core::card_effects::apply_power_to_creature(
                &mut combat,
                player_uid,
                sts2_core::PowerKind::Royalties,
                40,
            );

            exit_combat(&mut rs, &combat);

            assert_eq!(rs.gold, gold_before + payout, "act {act} {room:?}");
            assert_eq!(rs.sls2_extra_gold_reward_draws, u8::from(payout > 0));
        }
    }

    #[test]
    fn exit_combat_no_royalties_gold_on_loss() {
        let mut rs = fresh_run();
        let gold_before = rs.gold;
        let mut combat = enter_combat(&rs, select_first(act1_normal_pool()));
        combat.player_won = false;
        let player_uid = combat
            .player
            .creature_uid
            .expect("player-Creature initialized");
        sts2_core::card_effects::apply_power_to_creature(
            &mut combat,
            player_uid,
            sts2_core::PowerKind::Royalties,
            30,
        );

        exit_combat(&mut rs, &combat);

        assert_eq!(rs.gold, gold_before, "no Royalties gold on a lost combat");
    }

    #[test]
    fn exit_combat_removes_escaped_swiped_card_from_master_deck() {
        use sts2_core::cards::CardId;
        let mut rs = fresh_run();
        for _ in 0..2 {
            rs.master_deck.push(
                crate::cards::spec_index::card_pod_from_id(CardId::StrikeIronclad, false)
                    .expect("strike spec"),
            );
        }
        let mut combat = enter_combat(&rs, select_first(act1_normal_pool()));
        let before = rs.master_deck.len();
        let victim = rs.master_deck[0].card_id;
        let victim_up = rs.master_deck[0].upgraded;
        let same = |c: &sts2_core::cards::Card| c.card_id == victim && c.upgraded == victim_up;
        let count_before = rs.master_deck.iter().filter(|c| same(c)).count();
        let thief = *combat.enemy_uids.first().expect("combat has an enemy");

        combat.record_swipe_steal(thief, victim, victim_up);
        exit_combat(&mut rs, &combat);

        assert_eq!(
            rs.master_deck.len(),
            before - 1,
            "an escaped thief's stolen card is removed from the run deck"
        );
        assert_eq!(
            rs.master_deck.iter().filter(|c| same(c)).count(),
            count_before - 1,
            "exactly one matching (card_id, upgraded) card is removed"
        );
    }

    #[test]
    fn exit_combat_sets_gold_proportion_from_escaped_creatures() {
        let mut rs = fresh_run();
        let mut combat = enter_combat(&rs, select_first(act1_normal_pool()));
        let total = combat.enemy_uids.len();
        assert!(total >= 1, "fixture combat has at least one enemy");

        // No escapes → full gold.
        combat.escaped_creatures = 0;
        exit_combat(&mut rs, &combat);
        assert!((rs.last_combat_gold_proportion - 1.0).abs() < 1e-9);

        // Every monster fled → 0 proportion (no gold).
        combat.escaped_creatures = total as u32;
        exit_combat(&mut rs, &combat);
        assert!(
            rs.last_combat_gold_proportion.abs() < 1e-9,
            "all fled ⇒ GoldProportion 0, got {}",
            rs.last_combat_gold_proportion
        );
        // And the gold roll yields nothing (no Rewards read) at proportion 0.
        assert_eq!(
            rs.roll_encounter_gold(sts2_core::runstate::RoomType::Monster, 0.0),
            None
        );
    }

    #[test]
    fn exit_combat_returns_heist_gold_on_victory_only() {
        let mut rs = fresh_run();
        let mut combat = enter_combat(&rs, select_first(act1_normal_pool()));
        combat.gold = rs.gold;
        combat.heist_recovered_gold = 42;

        let before = rs.gold;
        combat.player_won = false;
        exit_combat(&mut rs, &combat);
        assert_eq!(
            rs.gold, before,
            "a lost combat never reaches the rewards screen"
        );

        let mut rs = fresh_run();
        let mut combat = enter_combat(&rs, select_first(act1_normal_pool()));
        combat.gold = rs.gold;
        combat.heist_recovered_gold = 42;
        let before = rs.gold;
        combat.player_won = true;
        exit_combat(&mut rs, &combat);
        assert_eq!(
            rs.gold,
            before + 42,
            "killing the carrier returns exactly the gold it was holding"
        );
    }

    #[test]
    fn exit_combat_keeps_reclaimed_swiped_card_in_master_deck() {
        use sts2_core::cards::CardId;
        let mut rs = fresh_run();
        for _ in 0..2 {
            rs.master_deck.push(
                crate::cards::spec_index::card_pod_from_id(CardId::StrikeIronclad, false)
                    .expect("strike spec"),
            );
        }
        let mut combat = enter_combat(&rs, select_first(act1_normal_pool()));
        let before = rs.master_deck.len();
        let victim = rs.master_deck[0].card_id;
        let victim_up = rs.master_deck[0].upgraded;
        let thief = *combat.enemy_uids.first().expect("combat has an enemy");

        combat.record_swipe_steal(thief, victim, victim_up);
        combat.reclaim_swipe_on_death(thief);
        exit_combat(&mut rs, &combat);

        assert_eq!(
            rs.master_deck.len(),
            before,
            "a killed thief's stolen card stays in the run deck"
        );
    }

    // ─── cargo-mutants coverage: enter_combat_from_roster field/op kills ──

    /// The run's RNG streams must be carried into the combat verbatim:
    /// `state.run_rng` is a clone of `rs.rng` (same master seed) and the
    /// legacy `state.rng` is `Rng::new(rs.rng.seed)`. With a non-default run
    /// seed, deleting either field from the `CombatState { … }` expression
    /// (which falls back to the `..default()` seed-0 RNGs) is observable.
    /// Bead `sts2-rs-jenwp` (M3b combat-RNG carry-in).
    #[test]
    fn enter_combat_from_roster_carries_run_rng_streams() {
        const SEED: i32 = 0x5EED;
        let rs = RunState {
            rng: sts2_core::run_rng_set::RunRngSet::new(SEED),
            ..fresh_run()
        };
        let roster = [(MonsterKind::FuzzyWurmCrawler, MonsterSpawnArgs::None, 57)];
        let state = enter_combat_from_roster(&rs, &roster, sts2_core::runstate::RoomType::Monster);

        // `run_rng` field present → clone of rs.rng, NOT the default seed-0 set.
        assert_eq!(
            state.run_rng.seed,
            u64::from(SEED as u32),
            "run_rng must be the run's RNG bundle (seed carried in), not the default seed-0 set"
        );
        // `rng` field present → `Rng::new(rs.rng.seed)`, NOT the default seed-0.
        assert_eq!(
            state.rng.seed(),
            u64::from(SEED as u32),
            "legacy combat rng must be seeded from the run's master seed, not 0"
        );
    }

    /// `SpawnPosition.alone = (n == 1)` drives the Nibbit AI's opening move:
    /// a SOLO Nibbit opens on BUTT; a Nibbit in a pair does not. Flipping the
    /// `==` (to `!=`) inverts `alone` and shifts the opening state, so the move
    /// id distinguishes original from mutant.
    #[test]
    fn enter_combat_from_roster_spawn_position_alone_drives_nibbit_opener() {
        let solo = [(MonsterKind::Nibbit, MonsterSpawnArgs::None, 45)];
        let state =
            enter_combat_from_roster(&fresh_run(), &solo, sts2_core::runstate::RoomType::Monster);
        let move_id = nibbit_opening_move(&state, 0);
        assert_eq!(
            move_id, "BUTT",
            "a SOLO Nibbit (alone == true) opens on BUTT"
        );
    }

    /// `SpawnPosition.front = (i == 0)` drives the (non-alone) Nibbit opener:
    /// the FRONT (index 0) Nibbit of a pair opens on SLICE, the back one on
    /// HISS. Flipping the `==` inverts which index counts as front.
    #[test]
    fn enter_combat_from_roster_spawn_position_front_drives_nibbit_opener() {
        let pair = [
            (MonsterKind::Nibbit, MonsterSpawnArgs::None, 45),
            (MonsterKind::Nibbit, MonsterSpawnArgs::None, 45),
        ];
        let state =
            enter_combat_from_roster(&fresh_run(), &pair, sts2_core::runstate::RoomType::Monster);
        // front (alone == false, front == true) → SLICE
        assert_eq!(
            nibbit_opening_move(&state, 0),
            "SLICE",
            "the front Nibbit (i == 0, not alone) opens on SLICE"
        );
        // back (alone == false, front == false) → HISS
        assert_eq!(
            nibbit_opening_move(&state, 1),
            "HISS",
            "a non-front, non-alone Nibbit opens on HISS"
        );
    }

    /// Read the opening move id of the `slot`-th spawned enemy, assuming it's a
    /// Nibbit (whose initial DSL state is chosen by alone/front).
    fn nibbit_opening_move(state: &CombatState, slot: usize) -> &'static str {
        let uid = state.enemy_uids[slot];
        state
            .creatures
            .iter()
            .find(|c| c.id == uid.0)
            .expect("nibbit row")
            .ai
            .as_ref()
            .expect("nibbit AI wired")
            .current_move()
            .id
    }

    /// `monster_id` is set from `python_name(kind)` — the stable Python-pin
    /// name string. Replacing `python_name` with a constant ("xyzzy" / "")
    /// changes the spawned creature's `monster_id`, so pinning it to the real
    /// name kills both constant-return mutants.
    #[test]
    fn enter_combat_from_roster_sets_monster_id_from_python_name() {
        let roster = [(MonsterKind::Nibbit, MonsterSpawnArgs::None, 45)];
        let state = enter_combat_from_roster(
            &fresh_run(),
            &roster,
            sts2_core::runstate::RoomType::Monster,
        );
        let uid = state.enemy_uids[0];
        let enemy = state
            .creatures
            .iter()
            .find(|c| c.id == uid.0)
            .expect("nibbit row");
        assert_eq!(
            enemy.monster_id,
            MonsterId("Nibbit"),
            "monster_id must come from MonsterKind::python_name, not a placeholder"
        );
    }

    /// `exit_combat`'s gold-proportion is `1 - escaped / total`. A multi-monster
    /// roster with a PARTIAL escape (1 of 2 fled) makes the division load-bearing:
    /// `1 - 1/2 = 0.5`, where swapping `/` for `*` would give `1 - 1*2 = -1`. The
    /// existing single-enemy test can't see this (`1/1 == 1*1`). Bead
    /// `sts2-rs-RP15`.
    #[test]
    fn exit_combat_gold_proportion_partial_escape_two_monsters() {
        let mut rs = fresh_run();
        let roster = [
            (MonsterKind::FuzzyWurmCrawler, MonsterSpawnArgs::None, 57),
            (MonsterKind::FuzzyWurmCrawler, MonsterSpawnArgs::None, 57),
        ];
        let mut combat =
            enter_combat_from_roster(&rs, &roster, sts2_core::runstate::RoomType::Monster);
        assert_eq!(combat.enemy_uids.len(), 2, "two-monster roster");

        combat.escaped_creatures = 1;
        exit_combat(&mut rs, &combat);
        assert!(
            (rs.last_combat_gold_proportion - 0.5).abs() < 1e-9,
            "1 of 2 fled ⇒ proportion 0.5, got {}",
            rs.last_combat_gold_proportion
        );
    }

    /// `run_persistent_scaled_stat` must return `Some` ONLY for the
    /// `DeckVersion` scalers. A catch-all mutant would treat every card as a scaler and propagate any
    /// combat-side `base_damage` growth onto the master deck. Seed a NON-scaler
    /// card (Strike), bump its combat copy's `base_damage`, and assert the
    /// master row is left untouched. Bead `sts2-rs-RP114`.
    #[test]
    fn non_scaler_card_growth_not_propagated_to_master_deck() {
        use sts2_core::cards::CardId;
        let mut rs = fresh_run();
        rs.master_deck.push(
            crate::cards::spec_index::card_pod_from_id(CardId::StrikeIronclad, false)
                .expect("strike spec"),
        );
        let master_base = rs.master_deck[0].base_damage;

        let mut state = enter_combat(&rs, select_first(act1_normal_pool()));
        let idx = state
            .cards
            .iter()
            .position(|c| c.card_id == CardId::StrikeIronclad)
            .expect("strike cloned into combat");
        // Simulate combat-side growth that MUST NOT leak to the master deck for
        // a non-scaler card.
        state.cards[idx].base_damage = master_base + 99;

        exit_combat(&mut rs, &state);
        assert_eq!(
            rs.master_deck[0].base_damage, master_base,
            "a non-scaler (Strike) must NOT propagate base_damage growth to the master deck"
        );
    }

    /// `remove_swiped_cards_from_master_deck` matches the stolen card by
    /// `(card_id && upgraded)`. With two same-id cards differing only by upgrade,
    /// stealing the UPGRADED one must remove the upgraded copy — never the
    /// un-upgraded one. An `&&`→`||` mutant matches on id alone and would strip
    /// the wrong (first-found) copy. Bead `sts2-rs-RP13`.
    #[test]
    fn exit_combat_swipe_removes_exact_upgraded_match_not_just_id() {
        use sts2_core::cards::CardId;
        let mut rs = fresh_run();
        // index 0: un-upgraded Strike, index 1: upgraded Strike.
        rs.master_deck.push(
            crate::cards::spec_index::card_pod_from_id(CardId::StrikeIronclad, false)
                .expect("strike spec"),
        );
        rs.master_deck.push(
            crate::cards::spec_index::card_pod_from_id(CardId::StrikeIronclad, true)
                .expect("strike+ spec"),
        );
        let mut combat = enter_combat(&rs, select_first(act1_normal_pool()));
        let thief = *combat.enemy_uids.first().expect("combat has an enemy");

        // Steal the UPGRADED Strike.
        combat.record_swipe_steal(thief, CardId::StrikeIronclad, true);
        exit_combat(&mut rs, &combat);

        assert_eq!(rs.master_deck.len(), 1, "exactly one card removed");
        assert!(
            !rs.master_deck[0].upgraded,
            "the upgraded Strike was stolen → only the un-upgraded copy remains"
        );
    }

    /// `propagate_scaling_cards_to_master_deck` only collects ids for which
    /// `run_persistent_scaled_stat(id).is_some() && !already_seen`. If the guard is dropped,
    /// EVERY distinct master-deck id would be collected as a "scaler"; the loop
    /// then pairs a non-scaler's combat copy onto its master row and would leak
    /// its growth. A deck of {Scythe, Strike} where the Strike copy grew lets the
    /// Strike leak under the mutant but stay put under the original.
    #[test]
    fn propagate_only_collects_actual_scaler_ids() {
        use crate::cards::necrobinder::the_scythe::play_the_scythe;
        use sts2_core::cards::CardId;
        crate::cards::dispatch::ensure_installed();

        let mut rs = fresh_run();
        rs.master_deck.push(
            crate::cards::spec_index::card_pod_from_id(CardId::TheScythe, false)
                .expect("scythe spec"),
        );
        rs.master_deck.push(
            crate::cards::spec_index::card_pod_from_id(CardId::StrikeIronclad, false)
                .expect("strike spec"),
        );
        let strike_master_base = rs
            .master_deck
            .iter()
            .find(|c| c.card_id == CardId::StrikeIronclad)
            .unwrap()
            .base_damage;

        let mut state = enter_combat(&rs, select_first(act1_normal_pool()));
        // Grow the Strike combat copy (a NON-scaler) — must NOT propagate.
        let strike_idx = state
            .cards
            .iter()
            .position(|c| c.card_id == CardId::StrikeIronclad)
            .expect("strike in combat");
        state.cards[strike_idx].base_damage = strike_master_base + 50;
        // Also actually play the Scythe so the scaler path has real work.
        let scythe_idx = state
            .cards
            .iter()
            .position(|c| c.card_id == CardId::TheScythe)
            .expect("scythe in combat");
        let enemy = state.enemy_uids[0];
        let uid = state.cards[scythe_idx].uid;
        state.player.play.push(uid);
        play_the_scythe(&mut state, Some(enemy));
        state.player.play.pop();

        exit_combat(&mut rs, &state);

        let strike_master_after = rs
            .master_deck
            .iter()
            .find(|c| c.card_id == CardId::StrikeIronclad)
            .unwrap()
            .base_damage;
        assert_eq!(
            strike_master_after, strike_master_base,
            "Strike is not a scaler → its combat growth must not reach the master deck"
        );
        let scythe_master = rs
            .master_deck
            .iter()
            .find(|c| c.card_id == CardId::TheScythe)
            .unwrap()
            .base_damage;
        assert!(
            scythe_master > 13,
            "the Scythe (real scaler) still propagated its growth"
        );
    }

    /// Pairing index advance in `propagate_scaling_cards_to_master_deck`:
    /// two same-bucket (un-upgraded) Scythes are paired to their own combat
    /// copies positionally via `next_down += 1`. Give the two combat copies
    /// DIFFERENT accumulated values; the per-master pairing must advance the
    /// cursor so each master gets its own copy's value (and `max`-guarded so
    /// neither shrinks). An `+=`→`-=`/`*=` mutant stalls/garbles the cursor and
    /// mis-pairs (both masters read combat copy 0). Bead `sts2-rs-RP114`.
    #[test]
    fn propagate_pairs_two_scythes_positionally() {
        use sts2_core::cards::CardId;

        let mut rs = fresh_run();
        // Two un-upgraded Scythes in the master deck.
        for _ in 0..2 {
            rs.master_deck.push(
                crate::cards::spec_index::card_pod_from_id(CardId::TheScythe, false)
                    .expect("scythe spec"),
            );
        }

        let mut state = enter_combat(&rs, select_first(act1_normal_pool()));
        // Combat-arena order is reverse master order; both copies are
        // un-upgraded so they bucket together. Assign distinct grown values.
        let scythe_idxs: Vec<usize> = state
            .cards
            .iter()
            .enumerate()
            .filter(|(_, c)| c.card_id == CardId::TheScythe)
            .map(|(i, _)| i)
            .collect();
        assert_eq!(scythe_idxs.len(), 2, "two Scythe combat copies");
        // Give them clearly different accumulated values, both above base (13).
        state.cards[scythe_idxs[0]].base_damage = 40;
        state.cards[scythe_idxs[1]].base_damage = 25;

        exit_combat(&mut rs, &state);

        // The two master Scythes must receive the two distinct combat values
        // (as a multiset) — proving the pairing cursor advanced. A stalled
        // cursor would give {40, 40}; the original gives {40, 25}.
        let mut master_vals: Vec<i32> = rs
            .master_deck
            .iter()
            .filter(|c| c.card_id == CardId::TheScythe)
            .map(|c| c.base_damage)
            .collect();
        master_vals.sort_unstable();
        assert_eq!(
            master_vals,
            vec![25, 40],
            "each master Scythe paired to its own combat copy's value (cursor advanced)"
        );
    }

    /// Same positional-pairing proof for the UPGRADED bucket (`next_up += 1`,
    /// the other arm of the if/else). Two upgraded Scythes with distinct grown
    /// combat values must each pair to their own copy; a stalled/garbled
    /// `next_up` cursor (`+=`→`-=`/`*=`) collapses both to combat copy 0.
    #[test]
    fn propagate_pairs_two_upgraded_scythes_positionally() {
        use sts2_core::cards::CardId;

        let mut rs = fresh_run();
        for _ in 0..2 {
            rs.master_deck.push(
                crate::cards::spec_index::card_pod_from_id(CardId::TheScythe, true)
                    .expect("scythe+ spec"),
            );
        }

        let mut state = enter_combat(&rs, select_first(act1_normal_pool()));
        let scythe_idxs: Vec<usize> = state
            .cards
            .iter()
            .enumerate()
            .filter(|(_, c)| c.card_id == CardId::TheScythe && c.upgraded)
            .map(|(i, _)| i)
            .collect();
        assert_eq!(scythe_idxs.len(), 2, "two upgraded Scythe combat copies");
        let upgraded_base = state.cards[scythe_idxs[0]].base_damage;
        state.cards[scythe_idxs[0]].base_damage = upgraded_base + 30;
        state.cards[scythe_idxs[1]].base_damage = upgraded_base + 10;

        exit_combat(&mut rs, &state);

        let mut master_vals: Vec<i32> = rs
            .master_deck
            .iter()
            .filter(|c| c.card_id == CardId::TheScythe)
            .map(|c| c.base_damage)
            .collect();
        master_vals.sort_unstable();
        assert_eq!(
            master_vals,
            vec![upgraded_base + 10, upgraded_base + 30],
            "each upgraded master Scythe paired to its own combat copy (next_up advanced)"
        );
    }

    /// FishingRod (v0.107.1): every 3rd *normal* combat upgrades a random
    /// upgradable deck card. The first two combats must NOT upgrade; the
    /// third must. Bead `sts2-rs-v0107-content-port-wb8lk.6`.
    #[test]
    fn fishing_rod_upgrades_a_card_only_on_the_third_normal_combat() {
        use sts2_core::cards::CardId;
        use sts2_core::runstate::RoomType;

        let roster = [(MonsterKind::FuzzyWurmCrawler, MonsterSpawnArgs::None, 57)];
        let mut rs = fresh_run();
        rs.relics.push(sts2_core::RelicId::FishingRod);
        rs.master_deck =
            vec![
                crate::cards::spec_index::card_pod_from_id(CardId::StrikeIronclad, false)
                    .expect("Strike POD"),
            ];
        assert!(
            rs.master_deck[0].is_upgradable(),
            "starting Strike is upgradable"
        );

        for combat_n in 1i32..=2 {
            let mut state = enter_combat_from_roster(&rs, &roster, RoomType::Monster);
            state.player_won = true;
            exit_combat(&mut rs, &state);
            assert!(
                !rs.master_deck[0].upgraded,
                "no upgrade after normal combat #{combat_n}"
            );
            assert_eq!(
                rs.relic_counters.get(&sts2_core::RelicId::FishingRod),
                Some(&combat_n),
                "CombatsSeen ticks each normal combat"
            );
        }

        // Combat 3: CombatsSeen % 3 == 0 -> upgrade the (only) upgradable card.
        let mut state = enter_combat_from_roster(&rs, &roster, RoomType::Monster);
        state.player_won = true;
        exit_combat(&mut rs, &state);
        assert!(
            rs.master_deck[0].upgraded,
            "FishingRod upgrades a deck card on the 3rd normal combat"
        );

        rs.master_deck[0] =
            crate::cards::spec_index::card_pod_from_id(CardId::StrikeIronclad, false)
                .expect("Strike POD");
        let mut lost = enter_combat_from_roster(&rs, &roster, RoomType::Monster);
        lost.player_won = false;
        exit_combat(&mut rs, &lost);
        assert!(
            !rs.master_deck[0].upgraded,
            "a lost combat leaves the deck untouched"
        );
        assert_eq!(
            rs.relic_counters.get(&sts2_core::RelicId::FishingRod),
            Some(&3),
            "CombatsSeen does not tick on a lost combat"
        );
    }

    /// FishingRod's Niche pick must read the POST-combat cursor and PERSIST
    /// its advance into the run stream (regression for the
    /// `…wb8lk.6` blocker: the draw was placed BEFORE the
    /// `rs.rng = combat.run_rng.clone()` flushback, so it read the stale
    /// pre-combat cursor AND was clobbered by the flushback — desyncing the
    /// run-wide niche stream after every firing). A multi-card upgradable deck
    /// makes the picked index non-trivial; the assertions hold regardless of
    /// whether this particular combat advanced niche.
    #[test]
    fn fishing_rod_niche_draw_reads_post_combat_cursor_and_persists() {
        use sts2_core::cards::CardId;
        use sts2_core::runstate::RoomType;

        let roster = [(MonsterKind::FuzzyWurmCrawler, MonsterSpawnArgs::None, 57)];
        let mut rs = fresh_run();
        rs.relics.push(sts2_core::RelicId::FishingRod);
        // Four distinct upgradable cards so the Niche index 0..=3 selects a
        // specific, identifiable card.
        rs.master_deck = [
            CardId::StrikeIronclad,
            CardId::DefendIronclad,
            CardId::Bash,
            CardId::Anger,
        ]
        .into_iter()
        .map(|id| crate::cards::spec_index::card_pod_from_id(id, false).expect("upgradable POD"))
        .collect();
        assert!(
            rs.master_deck.iter().all(sts2_core::Card::is_upgradable),
            "all four seed cards are upgradable"
        );

        // Combats 1 and 2: counter ticks, no upgrade. Each marked won so
        // FishingRod's win-gated hook fires.
        for _ in 1i32..=2 {
            let mut state = enter_combat_from_roster(&rs, &roster, RoomType::Monster);
            state.player_won = true;
            exit_combat(&mut rs, &state);
        }

        // Combat 3 triggers. Capture the post-combat niche cursor and the index
        // the FIXED code must pick (probe a clone of the flushed-in stream).
        let mut state = enter_combat_from_roster(&rs, &roster, RoomType::Monster);
        state.player_won = true;
        let post_combat_counter = state.run_rng.niche.counter();
        let last = i32::try_from(rs.master_deck.len() - 1).unwrap();
        let expected_idx = state.run_rng.clone().niche.next_int(0, last) as usize;
        exit_combat(&mut rs, &state);

        // (a) the card the POST-combat cursor selects is the one upgraded.
        for (i, card) in rs.master_deck.iter().enumerate() {
            assert_eq!(
                card.upgraded,
                i == expected_idx,
                "only deck card {expected_idx} (post-combat Niche pick) is upgraded; card {i} mismatch"
            );
        }
        // (b) the FishingRod draw advanced the RUN niche stream by exactly one
        // past the flushback value — i.e. the advance persisted (pre-fix it was
        // discarded, leaving the counter at the flushback value).
        assert_eq!(
            rs.rng.niche.counter(),
            post_combat_counter + 1,
            "FishingRod's niche advance persists into the run stream"
        );
    }

    /// FishingRod ignores Elite/Boss combats (`RoomType != Monster`): the
    /// counter never ticks and no card is upgraded across 3 elite fights.
    #[test]
    fn fishing_rod_does_not_count_elite_or_boss_combats() {
        use sts2_core::cards::CardId;
        use sts2_core::runstate::RoomType;

        let roster = [(MonsterKind::FuzzyWurmCrawler, MonsterSpawnArgs::None, 57)];
        let mut rs = fresh_run();
        rs.relics.push(sts2_core::RelicId::FishingRod);
        rs.master_deck =
            vec![
                crate::cards::spec_index::card_pod_from_id(CardId::StrikeIronclad, false)
                    .expect("Strike POD"),
            ];

        for room in [RoomType::Elite, RoomType::Boss, RoomType::Elite] {
            let state = enter_combat_from_roster(&rs, &roster, room);
            exit_combat(&mut rs, &state);
        }
        assert!(
            !rs.master_deck[0].upgraded,
            "Elite/Boss combats never trigger FishingRod"
        );
        assert_eq!(
            rs.relic_counters
                .get(&sts2_core::RelicId::FishingRod)
                .copied()
                .unwrap_or(0),
            0,
            "CombatsSeen does not tick on Elite/Boss rooms"
        );
    }

    #[test]
    fn toy_box_melts_wax_relics_in_inventory_order_every_third_combat_v0111() {
        use sts2_core::runstate::RoomType;
        use sts2_core::RelicId;
        let roster = [(MonsterKind::FuzzyWurmCrawler, MonsterSpawnArgs::None, 57)];
        for (version, expect) in [
            (sts2_core::GameVersion::V0_107_1, 17),
            (sts2_core::GameVersion::V0_111_0, 15),
        ] {
            let mut rs = fresh_run();
            rs.game_version = version;
            rs.relics.push(RelicId::ToyBox);
            for _ in 0..17 {
                let mut state = enter_combat_from_roster(&rs, &roster, RoomType::Monster);
                state.player_won = true;
                exit_combat(&mut rs, &state);
            }
            assert_eq!(
                rs.relic_counters.get(&RelicId::ToyBox),
                Some(&expect),
                "{version}: CombatsSeen after 17 won combats"
            );
        }
    }

    #[test]
    fn toy_box_melts_wax_relics_in_inventory_order_every_third_combat() {
        use sts2_core::runstate::RoomType;
        use sts2_core::RelicId;
        let roster = [(MonsterKind::FuzzyWurmCrawler, MonsterSpawnArgs::None, 57)];
        let mut rs = fresh_run();
        rs.relics.push(RelicId::ToyBox);
        // [A wax, B wax, C not-wax, D wax, E wax] in pickup order.
        let wax_a = RelicId::Akabeko;
        let wax_b = RelicId::Vajra;
        let plain_c = RelicId::Anchor;
        let wax_d = RelicId::Lantern;
        let wax_e = RelicId::PenNib;
        for id in [wax_a, wax_b, plain_c, wax_d, wax_e] {
            rs.relics.push(id);
        }
        for id in [wax_a, wax_b, wax_d, wax_e] {
            rs.wax_relics.insert(id);
        }

        let mut order: Vec<RelicId> = Vec::new();
        for combat_n in 1i32..=12 {
            let mut state = enter_combat_from_roster(&rs, &roster, RoomType::Monster);
            // The relic mirror must carry wax/melt state INTO combat.
            for (id, expect_wax) in [(wax_a, true), (plain_c, false)] {
                let kind = id.to_relic_kind().expect("mapped");
                let r = state
                    .relics
                    .iter()
                    .find(|r| r.kind == kind)
                    .expect("mirrored");
                assert_eq!(r.is_wax, expect_wax, "wax mirrored for {id:?}");
                assert_eq!(
                    r.is_melted,
                    rs.melted_relics.contains(&id),
                    "melt mirrored for {id:?}"
                );
            }
            state.player_won = true;
            let before = rs.melted_relics.len();
            exit_combat(&mut rs, &state);
            assert_eq!(
                rs.relic_counters.get(&RelicId::ToyBox),
                Some(&combat_n),
                "CombatsSeen ticks every won combat"
            );
            if rs.melted_relics.len() > before {
                let fresh = *rs
                    .melted_relics
                    .iter()
                    .find(|id| !order.contains(id))
                    .expect("newly melted");
                order.push(fresh);
                assert_eq!(combat_n % 3, 0, "melts only on every 3rd combat");
            }
        }

        assert_eq!(
            order,
            vec![wax_a, wax_b, wax_d, wax_e],
            "inventory order, non-wax skipped"
        );
        assert!(
            !rs.melted_relics.contains(&plain_c),
            "non-wax relic never melts"
        );
        assert_eq!(rs.relics.len(), 6, "melting keeps every relic equipped");
        assert!(
            !rs.owns_active_relic(wax_a) && rs.owns_active_relic(plain_c),
            "melted relics drop out of the run-side hook guard only"
        );
    }
}
