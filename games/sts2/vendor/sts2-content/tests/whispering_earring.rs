use smallvec::SmallVec;

use sts2_content::monster_dispatch::{build_ai, MonsterSpawnArgs, SpawnPosition};
use sts2_core::cards::CardId;
use sts2_core::combat_loop::{start_combat, start_player_turn};
use sts2_core::{
    CardUid, CombatPhase, CombatState, Creature, CreatureUid, IntentHistory, MonsterId,
    MonsterKind, PlayerCombatState, Relic, RelicKind, StepResult,
};

fn enemy(id: u32, hp: i32, index: u8, alone: bool) -> Creature {
    Creature {
        id: CreatureUid::new(id).expect("non-zero").0,
        current_hp: hp,
        max_hp: hp,
        block: 0,
        powers: SmallVec::new(),
        species: Some(MonsterKind::ShrinkerBeetle),
        monster_id: MonsterId(MonsterKind::ShrinkerBeetle.python_name()),
        intent: None,
        intent_history: IntentHistory::default(),
        ai: Some(build_ai(
            MonsterKind::ShrinkerBeetle,
            MonsterSpawnArgs::None,
            SpawnPosition {
                alone,
                front: true,
                back: true,
                index,
            },
        )),
    }
}

fn earring(melted: bool) -> Relic {
    Relic {
        id: std::num::NonZeroU32::new(1).expect("non-zero"),
        kind: RelicKind::WhisperingEarring,
        counter: 0,
        is_wax: false,
        is_melted: melted,
    }
}

struct Setup {
    draw: Vec<CardId>,
    imbued: Option<CardId>,
    enemy_hps: Vec<i32>,
    relics: Vec<Relic>,
}

impl Setup {
    fn new(draw: &[CardId]) -> Self {
        Self {
            draw: draw.to_vec(),
            imbued: None,
            enemy_hps: vec![400],
            relics: vec![earring(false)],
        }
    }
}

/// Build a combat whose turn-1 draw deals `draw` (top first) and run turn 1's
/// start. Returns the state and the card uids in `draw` order.
fn run_turn_one(setup: Setup) -> (CombatState, Vec<CardUid>, StepResult) {
    run_turn(setup, None)
}

fn run_turn(setup: Setup, round: Option<u16>) -> (CombatState, Vec<CardUid>, StepResult) {
    sts2_content::cards::dispatch::ensure_installed();
    sts2_content::relics::dispatch::ensure_installed();
    sts2_core::register_card_factory(sts2_content::cards::spec_index::card_pod_from_id);

    let mut cards = sts2_core::CardStore::new();
    let mut uids = Vec::new();
    for &id in &setup.draw {
        let uid = CardUid::new(u32::try_from(cards.len() + 1).expect("fits")).expect("non-zero");
        let mut card = sts2_content::cards::spec_index::card_pod_from_id(id, false).expect("spec");
        if setup.imbued == Some(id) {
            card.set_enchantment(sts2_core::cards::EnchantmentId::Imbued, 1);
        }
        card.uid = uid;
        cards.push(card);
        uids.push(uid);
    }
    let alone = setup.enemy_hps.len() == 1;
    let creatures: Vec<Creature> = setup
        .enemy_hps
        .iter()
        .enumerate()
        .map(|(i, &hp)| {
            enemy(
                u32::try_from(i + 1).expect("fits"),
                hp,
                u8::try_from(i).expect("fits"),
                alone,
            )
        })
        .collect();
    let enemy_uids: SmallVec<[CreatureUid; 8]> =
        creatures.iter().map(|c| CreatureUid(c.id)).collect();
    let player = PlayerCombatState {
        current_hp: 80,
        max_hp: 80,
        character: Some(sts2_core::potions::CharacterId::Ironclad),
        ..PlayerCombatState::default()
    };
    let mut state = CombatState {
        rng: sts2_core::dotnet_rng::Rng::new(7),
        run_rng: sts2_core::run_rng_set::RunRngSet::new(7),
        creatures,
        cards,
        relics: setup.relics.into(),
        player,
        enemy_uids,
        ..CombatState::default()
    };
    let _ = start_combat(&mut state);
    state.player.hand.clear();
    state.player.discard.clear();
    state.player.exhaust.clear();
    state.player.draw = uids.iter().copied().collect();
    if let Some(r) = round {
        state.round = r;
    }
    let res = start_player_turn(&mut state);
    (state, uids, res)
}

fn ids(state: &CombatState, pile: &[CardUid]) -> Vec<CardId> {
    pile.iter()
        .map(|u| state.cards[u.0.get() as usize - 1].card_id)
        .collect()
}

fn hp(state: &CombatState, idx: usize) -> i32 {
    let uid = state.enemy_uids[idx];
    state
        .creatures
        .iter()
        .find(|c| c.id == uid.0)
        .expect("enemy")
        .current_hp
}

const STRIKE: CardId = CardId::StrikeIronclad;
const DEFEND: CardId = CardId::DefendIronclad;

/// Repeatedly plays the FIRST playable card in hand, paying its cost, until
/// none is playable: 4 energy (3 + the Earring) buys Bash (2), Strike (1),
/// Defend (1); the second Strike / Defend are left in hand.
#[test]
fn plays_first_playable_card_repeatedly_and_pays_cost() {
    let (state, _uids, res) =
        run_turn_one(Setup::new(&[CardId::Bash, STRIKE, DEFEND, STRIKE, DEFEND]));
    assert_eq!(res, StepResult::Advanced);
    assert_eq!(state.phase, CombatPhase::PlayerPlayPhase);
    assert!(state.pending_choice.is_none());
    assert_eq!(state.player.energy, 0, "every auto-play paid its cost");
    assert_eq!(ids(&state, &state.player.hand), vec![STRIKE, DEFEND]);
    assert_eq!(
        ids(&state, &state.player.discard),
        vec![CardId::Bash, STRIKE, DEFEND],
        "played in hand order"
    );
    // Bash 8, then the Strike's 6 under Bash's Vulnerable = 9.
    assert_eq!(hp(&state, 0), 400 - 8 - 9);
    assert_eq!(state.player.block, 5);
    assert_eq!(state.combat_log.energy_spent_this_turn, 4);
}

#[test]
fn black_hole_triggers_on_star_gains_but_not_earring_payments() {
    for (attack, damage) in [(CardId::FallingStar, 8), (CardId::Stardust, 10)] {
        let (state, _, _) = run_turn_one(Setup::new(&[
            CardId::BlackHole,
            CardId::ChildOfTheStars,
            CardId::Venerate,
            attack,
        ]));
        assert_eq!(state.player.stars, 0, "{attack:?}");
        assert_eq!(state.player.block, 4, "{attack:?}");
        // Venerate triggers Black Hole once, then the attack spends both stars.
        assert_eq!(hp(&state, 0), 400 - 3 - damage, "{attack:?}");
    }
}

#[test]
fn skips_unaffordable_cards_for_the_first_playable_one() {
    let (state, _uids, _) = run_turn_one(Setup::new(&[
        CardId::Bash,
        STRIKE,
        CardId::Bash,
        CardId::Bash,
        DEFEND,
    ]));
    // Bash (2) → 2 left, Strike (1) → 1 left; both remaining Bashes are now
    // unaffordable, so the Defend behind them is played.
    assert_eq!(state.player.energy, 0);
    assert_eq!(
        ids(&state, &state.player.hand),
        vec![CardId::Bash, CardId::Bash]
    );
    assert_eq!(
        ids(&state, &state.player.discard),
        vec![CardId::Bash, STRIKE, DEFEND]
    );
}

#[test]
fn aims_at_the_leftmost_enemy_without_an_rng_read() {
    let mut setup = Setup::new(&[STRIKE, STRIKE, STRIKE, STRIKE, STRIKE]);
    setup.enemy_hps = vec![100, 100];
    let targets_before = {
        let (s, _, _) = {
            let mut probe = Setup::new(&[DEFEND, DEFEND, DEFEND, DEFEND, DEFEND]);
            probe.enemy_hps = vec![100, 100];
            probe.relics = Vec::new();
            run_turn_one(probe)
        };
        s.run_rng.combat_targets.counter()
    };
    let (state, _, _) = run_turn_one(setup);
    assert_eq!(hp(&state, 0), 100 - 4 * 6, "four Strikes, all on the left");
    assert_eq!(hp(&state, 1), 100);
    assert_eq!(
        state.run_rng.combat_targets.counter(),
        targets_before,
        "the leftmost pick reads no combat_targets"
    );
}

/// An X-cost card spends ALL energy through `SpendResources`, and that is
/// its X (`skipXCapture`): Whirlwind first with 4 energy hits 4 times.
#[test]
fn x_cost_card_captures_the_energy_it_spent() {
    let (state, _, _) = run_turn_one(Setup::new(&[
        CardId::Whirlwind,
        STRIKE,
        DEFEND,
        DEFEND,
        DEFEND,
    ]));
    assert_eq!(state.player.energy, 0);
    assert_eq!(hp(&state, 0), 400 - 4 * 5, "Whirlwind X=4");
    assert_eq!(
        ids(&state, &state.player.hand),
        vec![STRIKE, DEFEND, DEFEND, DEFEND]
    );
}

#[test]
fn prepaid_x_does_not_return_right_hand_hand() {
    let (state, uids, _) = run_turn_one(Setup::new(&[CardId::RightHandHand, CardId::Eradicate]));
    // The Earring spends all four energy before the auto-play. Eradicate
    // keeps its four hits, but Right Hand Hand sees a zero-energy play.
    assert_eq!(state.cards[uids[1].0.get() as usize - 1].energy_spent, 4);
    assert_eq!(state.player.card_plays_started_this_turn, 2);
    assert_eq!(state.player.discard.as_slice(), uids.as_slice());
}

/// The loop is capped at 13 plays (`maxCardsToPlay`).
#[test]
fn stops_after_thirteen_plays() {
    // FlashOfSteel costs 0 and draws one, so the hand never runs dry; only
    // the cap stops the loop.
    let (state, _, _) = run_turn_one(Setup::new(&[CardId::FlashOfSteel; 25]));
    assert_eq!(state.player.discard.len(), 13);
    assert_eq!(state.player.hand.len(), 5);
    assert_eq!(state.player.draw.len(), 25 - 5 - 13);
    assert_eq!(state.player.energy, 4);
    assert_eq!(
        hp(&state, 0),
        400 - 13 * 5,
        "thirteen 5-damage FlashOfSteels"
    );
}

/// It stops as soon as the combat is over: the remaining cards stay in hand.
#[test]
fn stops_when_combat_ends() {
    let mut setup = Setup::new(&[STRIKE, STRIKE, STRIKE, STRIKE, STRIKE]);
    setup.enemy_hps = vec![10];
    let (state, _, res) = run_turn_one(setup);
    assert_eq!(res, StepResult::CombatWon);
    assert!(state.is_over);
    assert_eq!(state.player.hand.len(), 3, "two Strikes killed it");
    assert_eq!(state.player.energy, 2);
}

/// Only the first turn: on turn 2 nothing is auto-played.
#[test]
fn turn_two_does_nothing() {
    let (state, _, _) = run_turn(
        Setup::new(&[STRIKE, STRIKE, STRIKE, DEFEND, DEFEND]),
        Some(2),
    );
    assert_eq!(state.player.hand.len(), 5);
    assert_eq!(state.player.energy, 4);
    assert_eq!(hp(&state, 0), 400);
}

/// A melted Earring does nothing at all (no auto-play, no +1 energy).
#[test]
fn melted_earring_does_nothing() {
    let mut setup = Setup::new(&[STRIKE, STRIKE, STRIKE, DEFEND, DEFEND]);
    setup.relics = vec![earring(true)];
    let (state, _, _) = run_turn_one(setup);
    assert_eq!(state.player.hand.len(), 5);
    assert_eq!(state.player.energy, 3);
}

#[test]
fn earring_waits_for_the_players_imbued_survivor_discard() {
    let mut setup = Setup::new(&[STRIKE, DEFEND, CardId::Survivor]);
    setup.imbued = Some(CardId::Survivor);
    let (mut state, _, start) = run_turn_one(setup);
    assert_eq!(start, StepResult::PendingChoice);
    assert_eq!(state.player.block, 8);
    assert_eq!(state.player.energy, 4);
    assert_eq!(ids(&state, &state.player.hand), vec![STRIKE, DEFEND]);
    assert!(state.pending_choice.is_some());

    let result = sts2_core::apply(
        &mut state,
        sts2_core::Action::ResolveChoice {
            selection: smallvec::smallvec![0],
        },
    );
    assert_eq!(result, StepResult::Advanced);
    assert_eq!(state.player.block, 13);
    assert_eq!(state.player.energy, 3);
    assert_eq!(
        ids(&state, &state.player.discard),
        vec![STRIKE, CardId::Survivor, DEFEND]
    );
    assert_eq!(state.phase, CombatPhase::PlayerPlayPhase);
    assert!(state.pending_choice.is_none());
}

#[test]
fn selection_inside_a_played_card_resolves_vakuu_style() {
    let (state, uids, res) = run_turn_one(Setup::new(&[
        CardId::Purity,
        STRIKE,
        DEFEND,
        STRIKE,
        DEFEND,
    ]));
    assert_eq!(res, StepResult::Advanced);
    assert!(state.pending_choice.is_none(), "nothing surfaced");
    assert_eq!(state.phase, CombatPhase::PlayerPlayPhase);
    // Purity (exhausts itself) + the first three remaining hand cards.
    let exhausted: Vec<CardUid> = state.player.exhaust.iter().copied().collect();
    for u in &uids[1..4] {
        assert!(exhausted.contains(u), "{u:?} exhausted: {exhausted:?}");
    }
    // The last Defend is then auto-played with the energy left.
    assert!(state.player.hand.is_empty());
    assert_eq!(state.player.block, 5);
    assert_eq!(state.player.energy, 3);
}
