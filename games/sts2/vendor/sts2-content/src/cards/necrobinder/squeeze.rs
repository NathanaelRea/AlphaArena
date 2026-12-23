use super::prelude::*;

pub(crate) fn preview_squeeze(
    state: &CombatState,
    card: &Card,
    _target: Option<CreatureUid>,
) -> i32 {
    let (base_addend, per_stack) = if card.upgraded { (30, 6) } else { (25, 5) };
    base_addend + per_stack * osty_attack_card_count(state)
}

pub(crate) fn play_squeeze(state: &mut CombatState, target: Option<CreatureUid>) -> EffectResult {
    let t = target.expect("Squeeze: enemy target required");

    let dmg = resolving_preview(state, preview_squeeze, target);

    let _ = deal_damage_from_osty_to_enemy(state, t, dmg);

    EffectResult::Resolved
}

fn osty_attack_card_count(state: &CombatState) -> i32 {
    let resolving = sts2_core::card_effects::resolving_card_uid(state);
    let mut count = 0i32;
    for pile in [
        state.player.hand.as_slice(),
        state.player.draw.as_slice(),
        state.player.discard.as_slice(),
        state.player.exhaust.as_slice(),
        state.player.play.as_slice(),
    ] {
        for &uid in pile {
            if Some(uid) == resolving {
                continue;
            }
            let idx = uid.0.get() as usize - 1;
            if state
                .cards
                .get(idx)
                .is_some_and(|c| card_is_osty_attack(c.card_id))
            {
                count += 1;
            }
        }
    }
    count
}

pub(crate) fn card_is_osty_attack(id: CardId) -> bool {
    id.is_osty_attack()
}

#[must_use]
pub(crate) const fn spec() -> CardSpec {
    CardSpec {
        id: CardId::Squeeze,
        name: "SQUEEZE",
        cost: 3,
        card_type: CardType::Attack,
        target_type: TargetType::Enemy,
        rarity: CardRarity::Rare,
        base_damage: 25,
        base_block: 0,
        keywords: CardKeywords::NONE,
        ..CardSpec::base()
    }
}

#[allow(clippy::unnecessary_wraps, dead_code)]
pub(crate) fn upgrade() -> Option<CardUpgradeDelta> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mint(state: &mut CombatState, id: CardId) -> sts2_core::CardUid {
        let mut card = crate::cards::spec_index::card_pod_from_id(id, false).expect("spec exists");
        let raw = u32::try_from(state.cards.len() + 1).expect("fits");
        let uid = sts2_core::CardUid::new(raw).expect("nz");
        card.uid = uid;
        state.cards.push(card);
        uid
    }

    #[test]
    fn osty_attack_predicate_membership() {
        for id in [
            CardId::Squeeze,
            CardId::Poke,
            CardId::Flatten,
            CardId::Unleash,
            CardId::Snap,
            CardId::BoneShards,
            CardId::SweepingGaze,
        ] {
            assert!(card_is_osty_attack(id), "{id:?} is OstyAttack");
        }
        assert!(!card_is_osty_attack(CardId::DefendNecrobinder));
        assert!(!card_is_osty_attack(CardId::StrikeNecrobinder));
    }

    /// The Squeeze multiplier counts every OstyAttack card across ALL piles
    /// (hand/draw/discard/exhaust/play) EXCEPT the resolving Squeeze on top of
    /// Play, and ignores non-OstyAttack cards. Bead `sts2-rs-osty-attack-count`.
    #[test]
    fn osty_attack_count_spans_all_piles_and_excludes_resolving() {
        let mut state = CombatState::default();
        // OstyAttack cards spread across piles.
        let poke = mint(&mut state, CardId::Poke);
        state.player.hand.push(poke);
        let flatten = mint(&mut state, CardId::Flatten);
        state.player.draw.push(flatten);
        let snap = mint(&mut state, CardId::Snap);
        state.player.discard.push(snap);
        let bone = mint(&mut state, CardId::BoneShards);
        state.player.exhaust.push(bone);
        // Non-OstyAttack filler that must NOT be counted.
        let defend = mint(&mut state, CardId::DefendNecrobinder);
        state.player.hand.push(defend);
        // Play pile: another OstyAttack (Unleash, counted) + the resolving
        // Squeeze on TOP (excluded).
        let unleash = mint(&mut state, CardId::Unleash);
        state.player.play.push(unleash);
        let squeeze = mint(&mut state, CardId::Squeeze);
        state.player.play.push(squeeze);

        // Poke, Flatten, Snap, BoneShards, Unleash = 5 (Squeeze excluded; Defend ignored).
        assert_eq!(osty_attack_card_count(&state), 5);
    }
}
