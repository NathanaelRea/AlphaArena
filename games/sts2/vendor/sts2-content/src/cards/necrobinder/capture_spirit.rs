use super::prelude::*;

use sts2_core::cards::CardId as CoreCardId;
use sts2_core::damage::apply_damage;
use sts2_core::hooks::{CreatureRef, ValueProps};

pub(crate) fn play_capture_spirit(
    state: &mut CombatState,
    target: Option<CreatureUid>,
) -> EffectResult {
    let t = target.expect("CaptureSpirit: AnyEnemy-targeted");

    let dmg = current_damage(state);
    // Direct HP loss bypasses block without triggering attack reactions like Skittish.
    let props = ValueProps::UNBLOCKABLE.union(ValueProps::UNPOWERED);
    let _ = apply_damage(
        state,
        CreatureRef::Player,
        t,
        dmg,
        props,
        Some(CoreCardId::CaptureSpirit),
    );

    let souls = if current_card_upgraded(state) { 4 } else { 3 };
    for _ in 0..souls {
        let soul = card_from_spec(&status_specs::soul());
        let _ = spawn_card_into_draw_pile_random_position(state, soul);
    }

    EffectResult::Resolved
}

#[must_use]
pub(crate) const fn spec() -> CardSpec {
    CardSpec {
        id: CardId::CaptureSpirit,
        name: "CAPTURE_SPIRIT",
        cost: 1,
        card_type: CardType::Skill,
        target_type: TargetType::Enemy,
        rarity: CardRarity::Uncommon,
        base_damage: 3,
        base_block: 0,
        keywords: CardKeywords::NONE,
        ..CardSpec::base()
    }
}

#[allow(clippy::unnecessary_wraps, dead_code)]
pub(crate) fn upgrade() -> Option<CardUpgradeDelta> {
    // Spec-level damage upgrade (3 -> 4) lives in the central
    // `card_upgrades_generated::upgrade_delta` table (the authoritative path
    // for this pool, mirroring Regent/newer-pool convention). The CardsVar
    // bump (3 -> 4 Souls) is effect-level, gated in the handler on
    // `current_card_upgraded`. Returning None here avoids a duplicate source
    // of truth.
    None
}
