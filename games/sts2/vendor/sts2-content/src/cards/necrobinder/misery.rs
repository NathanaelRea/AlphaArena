use super::prelude::*;

pub(crate) fn play_misery(state: &mut CombatState, target: Option<CreatureUid>) -> EffectResult {
    let t = target.expect("Misery: Enemy-targeted");

    // 1. Snapshot the target's debuffs (kind + amount) before the hit.
    let original_debuffs: Vec<(PowerKind, i32)> = state
        .creatures
        .iter()
        .find(|c| c.id == t.0)
        .map(|c| {
            c.powers
                .iter()
                .filter_map(|p_uid| state.powers.get_by_id(p_uid.0))
                .filter(|p| sts2_core::afflictions::is_debuff_for_amount(p.kind, p.amount))
                .map(|p| (p.kind, p.amount))
                .collect()
        })
        .unwrap_or_default();

    // 2. Deal the attack damage to the target.
    let _ = deal_damage_player_to_enemy(state, t, current_damage(state));

    if state.game_version >= sts2_core::GameVersion::V0_111_0 {
        copy_debuffs_v0111(state, t, &original_debuffs);
        return EffectResult::Resolved;
    }
    // 3. Copy each snapshotted debuff onto every other hittable enemy.
    if !original_debuffs.is_empty() {
        let others: Vec<CreatureUid> = state
            .active_enemy_uids()
            .into_iter()
            .filter(|uid| *uid != t)
            .collect();
        for enemy in others {
            let alive = state
                .creatures
                .iter()
                .any(|c| c.id == enemy.0 && c.current_hp > 0);
            if !alive {
                continue;
            }
            for &(kind, amount) in &original_debuffs {
                if amount < 0 {
                    apply_power_signed_to_creature(state, enemy, kind, amount);
                } else {
                    apply_power_to_enemy(state, enemy, kind, amount);
                }
            }
        }
    }

    EffectResult::Resolved
}

#[must_use]
pub(crate) const fn spec() -> CardSpec {
    CardSpec {
        id: CardId::Misery,
        name: "MISERY",
        cost: 0,
        card_type: CardType::Attack,
        target_type: TargetType::Enemy,
        rarity: CardRarity::Rare,
        base_damage: 7,
        base_block: 0,
        keywords: CardKeywords::NONE,
        ..CardSpec::base()
    }
}

#[allow(clippy::unnecessary_wraps, dead_code)]
pub(crate) fn upgrade() -> Option<CardUpgradeDelta> {
    None
}

fn copy_debuffs_v0111(state: &mut CombatState, t: CreatureUid, original: &[(PowerKind, i32)]) {
    use sts2_core::afflictions::is_temporary_power_debuff;
    let mut amounts: Vec<(PowerKind, i32)> = original.to_vec();
    for i in 0..amounts.len() {
        let (kind, amount) = amounts[i];
        if is_temporary_power_debuff(kind) {
            if let Some(slot) = amounts.iter_mut().find(|(k, _)| *k == PowerKind::Strength) {
                slot.1 += amount;
            }
        }
    }
    if amounts.is_empty() {
        return;
    }
    let others: Vec<CreatureUid> = state
        .active_enemy_uids()
        .into_iter()
        .filter(|uid| *uid != t)
        .collect();
    for enemy in others {
        let alive = state
            .creatures
            .iter()
            .any(|c| c.id == enemy.0 && c.current_hp > 0);
        if !alive {
            continue;
        }
        for &(kind, amount) in &amounts {
            if amount == 0 {
                continue;
            }
            if is_temporary_power_debuff(kind) {
                let prev = creature_power_amount(state, enemy, kind);
                apply_power_to_enemy(state, enemy, kind, amount);
                if creature_power_amount(state, enemy, kind) > prev {
                    apply_power_signed_to_creature(state, enemy, PowerKind::Strength, -amount);
                }
            } else if kind == PowerKind::Strength && amount < 0 {
                // Only the loss left after folding temporary powers is a
                // separate debuff for Sleight of Flesh.
                lose_enemy_strength_as_debuff(state, enemy, -amount);
            } else if kind == PowerKind::Imbalanced {
                // Keep the enemy as the applier so this copy cannot trigger
                // Sleight of Flesh or activate Unsettling Lamp.
                card_effects::apply_power_to_creature_with_applier(
                    state,
                    enemy,
                    kind,
                    amount,
                    Some(t),
                );
            } else if amount < 0 {
                apply_power_signed_to_creature(state, enemy, kind, amount);
            } else {
                apply_power_to_enemy(state, enemy, kind, amount);
            }
        }
    }
}

/// The `amount` of `kind` on creature `uid` (0 when absent).
fn creature_power_amount(state: &CombatState, uid: CreatureUid, kind: PowerKind) -> i32 {
    state
        .creatures
        .iter()
        .find(|c| c.id == uid.0)
        .and_then(|c| {
            c.powers
                .iter()
                .filter_map(|p| state.powers.get_by_id(p.0))
                .find(|p| p.kind == kind)
                .map(|p| p.amount)
        })
        .unwrap_or(0)
}

#[test]
fn misery_copied_strength_loss_triggers_sleight_of_flesh() {
    let mut state = CombatState::default();
    state.game_version = sts2_core::GameVersion::V0_111_0;
    let source = state.spawn_enemy(sts2_core::MonsterKind::Nibbit);
    let other = state.spawn_enemy(sts2_core::MonsterKind::Nibbit);
    apply_power_signed_to_creature(&mut state, source, PowerKind::Strength, -2);
    apply_power_to_player(&mut state, PowerKind::SleightOfFlesh, 9);

    play_misery(&mut state, Some(source));

    assert_eq!(
        creature_power_amount(&state, other, PowerKind::Strength),
        -2
    );
    let enemy = sts2_core::creature_by_id(&state.creatures, other.0).unwrap();
    assert_eq!(enemy.current_hp, enemy.max_hp - 9);
}

#[test]
fn misery_copies_imbalanced_without_triggering_sleight_of_flesh() {
    let mut state = CombatState::default();
    state.game_version = sts2_core::GameVersion::V0_111_0;
    let rock = state.spawn_enemy(sts2_core::MonsterKind::BowlbugRock);
    let other = state.spawn_enemy(sts2_core::MonsterKind::BowlbugSilk);
    apply_power_to_player(&mut state, PowerKind::SleightOfFlesh, 9);

    play_misery(&mut state, Some(rock));

    assert_eq!(
        creature_power_amount(&state, other, PowerKind::Imbalanced),
        1
    );
    let enemy = sts2_core::creature_by_id(&state.creatures, other.0).unwrap();
    assert_eq!(enemy.current_hp, enemy.max_hp);
}

#[test]
fn misery_doubles_imbalanced_only_after_weak_triggers_unsettling_lamp() {
    crate::relics::dispatch::ensure_installed();
    let mut state = CombatState::default();
    state.game_version = sts2_core::GameVersion::V0_111_0;
    let rock = state.spawn_enemy(sts2_core::MonsterKind::BowlbugRock);
    let first = state.spawn_enemy(sts2_core::MonsterKind::BowlbugEgg);
    let second = state.spawn_enemy(sts2_core::MonsterKind::BowlbugSilk);
    apply_power_to_enemy(&mut state, rock, PowerKind::Weak, 1);
    state.relics.push(sts2_core::Relic {
        id: NonZeroU32::new(1).unwrap(),
        kind: sts2_core::RelicKind::UnsettlingLamp,
        counter: 0,
        is_wax: false,
        is_melted: false,
    });
    let mut card = card_from_spec(&spec());
    card.uid = sts2_core::CardUid::new(1).unwrap();
    state.player.play.push(card.uid);
    state.cards.push(card);

    play_misery(&mut state, Some(rock));

    for (enemy, expected) in [(first, 1), (second, 2)] {
        assert_eq!(
            creature_power_amount(&state, enemy, PowerKind::Imbalanced),
            expected
        );
        assert_eq!(creature_power_amount(&state, enemy, PowerKind::Weak), 2);
    }
}
