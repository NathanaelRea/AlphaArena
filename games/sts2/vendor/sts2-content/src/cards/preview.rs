use sts2_core::cards::{Card, CardId};
use sts2_core::hooks::CreatureRef;
use sts2_core::{CombatState, CreatureUid};

#[derive(Clone, Copy, PartialEq, Eq)]
enum ValueKind {
    /// `CalculatedDamage` dealt by the player.
    Damage,
    OstyDamage,
    /// `CalculatedBlock`.
    Block,
    /// A plain count — hits, cards, Doom, Energy, Focus, Forge, Shivs, Channels.
    Count,
}

/// A card's "what would this be right now" calculation.
///
/// Takes the card explicitly rather than reading the resolving card, so it can
/// be asked about any instance in any pile.
pub(crate) type PreviewFn = fn(&CombatState, &Card, Option<CreatureUid>) -> i32;

/// Run a `preview_*` against the card currently being played.
///
/// The bridge that lets a play handler reuse its own preview: it supplies the
/// in-flight card the handler's old `current_damage()` / `current_upgraded()`
/// reads were implicitly about. Returns 0 when nothing is resolving, matching
/// those helpers' own behaviour.
pub(crate) fn resolving_preview(
    state: &CombatState,
    f: PreviewFn,
    target: Option<CreatureUid>,
) -> i32 {
    sts2_core::card_effects::resolving_card_inst(state).map_or(0, |card| f(state, card, target))
}

/// The number `card`'s `{Calculated*}` placeholder resolves to on this board,
/// or `None` for the ~530 cards that state no runtime-calculated value.
///
/// `target` is the creature the player is currently aiming at, or `None` for an
/// untargeted render (see the module docs).
///
/// Display consumers must treat `None` as "this card has no such number",
/// **not** as zero: a card whose face says `(Hits 0 times)` reads as a fact,
/// and for these cards zero is never the truth on a live board.
#[must_use]
pub fn calculated_value(
    state: &CombatState,
    card: &Card,
    target: Option<CreatureUid>,
) -> Option<i32> {
    // Cards whose placeholder is `CalculatedDamage` (see `ValueKind`).
    let (f, kind) = calc_fn(state, card.card_id)?;
    let raw = f(state, card, target);
    Some(match kind {
        ValueKind::Damage => modified_damage(state, raw, CreatureRef::Player, target),
        // No living Osty means no hit at all, so the face shows nothing to fold.
        ValueKind::OstyDamage => match sts2_core::card_effects::osty_dealer_ref(state) {
            Some(dealer) => modified_damage(state, raw, dealer, target),
            None => raw.max(0),
        },
        ValueKind::Block => sts2_core::hooks::modify_block(
            state,
            raw,
            &sts2_core::hooks::BlockCtx {
                target: CreatureRef::Player,
                props: sts2_core::hooks::ValueProps::MOVE,
                card_source: Some(card.uid),
            },
        ),
        ValueKind::Count => raw,
    })
}
/// sls2：`calculated_value` 的查表部分——卡牌的计算函数与数值种类。
fn calc_fn(state: &CombatState, id: CardId) -> Option<(PreviewFn, ValueKind)> {
    Some(match id {
        CardId::AshenStrike => (
            crate::cards::ironclad::ashen_strike::preview_ashen_strike,
            ValueKind::Damage,
        ),
        CardId::BodySlam => (
            crate::cards::ironclad::body_slam::preview_body_slam,
            ValueKind::Damage,
        ),
        CardId::Bully => (
            crate::cards::ironclad::bully::preview_bully,
            ValueKind::Damage,
        ),
        CardId::CrescentSpear => (
            crate::cards::regent::crescent_spear::preview_crescent_spear,
            ValueKind::Damage,
        ),
        CardId::DeathMarch => (
            crate::cards::necrobinder::death_march::preview_death_march,
            ValueKind::Damage,
        ),
        CardId::GangUp => (
            crate::cards::colorless::gang_up::preview_gang_up,
            ValueKind::Damage,
        ),
        CardId::GoldAxe => (
            crate::cards::colorless::gold_axe::preview_gold_axe,
            ValueKind::Damage,
        ),
        CardId::MementoMori => (
            crate::cards::silent::memento_mori::preview_memento_mori,
            ValueKind::Damage,
        ),
        CardId::MindBlast => (
            crate::cards::colorless::mind_blast::preview_mind_blast,
            ValueKind::Damage,
        ),
        CardId::Murder => (
            crate::cards::silent::murder::preview_murder,
            ValueKind::Damage,
        ),
        CardId::PerfectedStrike => (
            crate::cards::ironclad::perfected_strike::preview_perfected_strike,
            ValueKind::Damage,
        ),
        CardId::PreciseCut => (
            crate::cards::silent::precise_cut::preview_precise_cut,
            ValueKind::Damage,
        ),
        CardId::Protector => (
            crate::cards::necrobinder::protector::preview_protector,
            ValueKind::OstyDamage,
        ),
        CardId::Rend => (
            crate::cards::colorless::rend::preview_rend,
            ValueKind::Damage,
        ),
        CardId::SoulStorm => (
            crate::cards::necrobinder::soul_storm::preview_soul_storm,
            ValueKind::Damage,
        ),
        CardId::Squeeze => (
            crate::cards::necrobinder::squeeze::preview_squeeze,
            ValueKind::OstyDamage,
        ),
        CardId::Supermassive => (
            crate::cards::regent::supermassive::preview_supermassive,
            ValueKind::Damage,
        ),
        CardId::TimesUp => (
            crate::cards::necrobinder::times_up::preview_times_up,
            ValueKind::Damage,
        ),
        CardId::Unleash => (
            crate::cards::necrobinder::unleash::preview_unleash,
            ValueKind::OstyDamage,
        ),
        // `CalculatedBlock` and the plain counts.
        CardId::Barrage => (
            crate::cards::defect::barrage::preview_barrage,
            ValueKind::Count,
        ),
        CardId::BeatIntoShape => (
            crate::cards::regent::beat_into_shape::preview_beat_into_shape,
            ValueKind::Count,
        ),
        CardId::CompileDriver => (
            crate::cards::defect::compile_driver::preview_compile_driver,
            ValueKind::Count,
        ),
        CardId::DemonicShield => (
            crate::cards::ironclad::demonic_shield::preview_demonic_shield,
            ValueKind::Block,
        ),
        CardId::ExpectAFight => (
            crate::cards::ironclad::expect_a_fight::preview_expect_a_fight,
            if state.game_version >= sts2_core::GameVersion::V0_111_0 {
                ValueKind::Block
            } else {
                ValueKind::Count
            },
        ),
        CardId::Finisher => (
            crate::cards::silent::finisher::preview_finisher,
            ValueKind::Count,
        ),
        CardId::FlakCannon => (
            crate::cards::defect::flak_cannon::preview_flak_cannon,
            ValueKind::Count,
        ),
        CardId::Flechettes => (
            crate::cards::silent::flechettes::preview_flechettes,
            ValueKind::Count,
        ),
        CardId::HelixDrill => (
            crate::cards::defect::helix_drill::preview_helix_drill,
            ValueKind::Count,
        ),
        CardId::KnifeTrap => (
            crate::cards::silent::knife_trap::preview_knife_trap,
            ValueKind::Count,
        ),
        CardId::LunarBlast => (
            crate::cards::regent::lunar_blast::preview_lunar_blast,
            ValueKind::Count,
        ),
        CardId::Mirage => (
            crate::cards::silent::mirage::preview_mirage,
            ValueKind::Block,
        ),
        CardId::NoEscape => (
            crate::cards::necrobinder::no_escape::preview_no_escape,
            ValueKind::Count,
        ),
        CardId::PullFromBelow => (
            crate::cards::necrobinder::pull_from_below::preview_pull_from_below,
            ValueKind::Count,
        ),
        CardId::Radiate => (
            crate::cards::regent::radiate::preview_radiate,
            ValueKind::Count,
        ),
        CardId::Rattle => (
            crate::cards::necrobinder::rattle::preview_rattle,
            ValueKind::Count,
        ),
        CardId::Sacrifice => (
            crate::cards::necrobinder::sacrifice::preview_sacrifice,
            ValueKind::Block,
        ),
        CardId::Stack => (
            crate::cards::colorless::stack::preview_stack,
            ValueKind::Block,
        ),
        CardId::Synchronize => (
            crate::cards::defect::synchronize::preview_synchronize,
            ValueKind::Count,
        ),
        CardId::TearAsunder => (
            crate::cards::ironclad::tear_asunder::preview_tear_asunder,
            ValueKind::Count,
        ),
        CardId::Voltaic => (
            crate::cards::defect::voltaic::preview_voltaic,
            ValueKind::Count,
        ),
        _ => return None,
    })
}

#[must_use]
pub fn calculated_raw(state: &CombatState, card: &Card, target: Option<CreatureUid>) -> Option<(i32, &'static str)> {
    let (f, kind) = calc_fn(state, card.card_id)?;
    let name = match kind {
        ValueKind::Damage => "Damage",
        ValueKind::OstyDamage => "OstyDamage",
        ValueKind::Block => "Block",
        ValueKind::Count => "Count",
    };
    Some((f(state, card, target), name))
}

fn modified_damage(
    state: &CombatState,
    raw: i32,
    dealer: CreatureRef,
    target: Option<CreatureUid>,
) -> i32 {
    let ctx = sts2_core::hooks::DamageCtx {
        dealer,
        target: target.map_or_else(|| absent_creature(state), CreatureRef::Enemy),
        props: sts2_core::hooks::ValueProps::MOVE,
    };
    sts2_core::hooks::modify_damage(state, raw, &ctx).max(0)
}

fn absent_creature(state: &CombatState) -> CreatureRef {
    let free = state
        .creatures
        .iter()
        .map(|c| c.id.get())
        .max()
        .unwrap_or(0)
        .saturating_add(1);
    CreatureRef::Enemy(CreatureUid::new(free).expect("max id + 1 is non-zero"))
}
