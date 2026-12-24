//! The public Rust release predates format 28. Give this projection its own
//! schema and expose only the features the engine actually computes.
use aa_sim::schema::{ActionType, EntityType, Field, Schema, Setting};
use serde_json::Value;
use sts2_core::{CombatState, RelicKind, cards, hooks, relic_effects, runstate::RunState};
use sts2_serve::obs::{self, Frame, Tok, Zone, vocab};

const ACTIONS: [&str; 19] = [
    "none",
    "end_turn",
    "play_card",
    "use_potion",
    "discard_potion",
    "select_card",
    "confirm_selection",
    "pick_card_reward",
    "card_reward_alt",
    "pick_bundle",
    "take_reward",
    "leave",
    "event_option",
    "rest_option",
    "buy",
    "map_move",
    "pick_relic",
    "skip_relic",
    "minigame_cell",
];

// Header positions in AlphaDefect. Process lifetime counters and unknown
// future content must never enter a policy, even when games share a thread.
const PUBLIC: [(usize, &str); 21] = [
    (1, "decision"),
    (6, "act"),
    (7, "floor"),
    (8, "hp"),
    (9, "max_hp"),
    (10, "gold"),
    (11, "combat"),
    (12, "combats_won"),
    (13, "steps"),
    (16, "boss"),
    (17, "second_boss"),
    (23, "stage"),
    (24, "bosses_won"),
    (25, "bosses_left"),
    (26, "can_draw"),
    (27, "hand_space"),
    (28, "removals"),
    (29, "removal_cost"),
    (31, "hand_draw"),
    (32, "retained"),
    (33, "draw_space"),
];

pub fn schema() -> Value {
    let record = EntityType::new("record", 320)
        .names("content")
        .fields([
            Field::cat_size("kind", 24),
            Field::cat_size("zone", 24),
            Field::reference("owner", "record"),
            Field::float("aux"),
        ])
        .fields((0..obs::TOK_FEATS).map(|i| Field::float(&format!("public{i}"))))
        .fields((0..obs::TOK_PRIV).map(|i| Field::float(&format!("hidden{i}")).privileged()))
        .fields([Field::float("group").no_norm(), Field::float("members")]);
    let mut schema = Schema::new("sts2_rust", "0.111-aa2")
        .capabilities(&["deterministic_seed", "snapshot_restore", "json_frames"])
        .setting(Setting::cat("mode", &["run", "practice"], "run"))
        .setting(Setting::cat(
            "character",
            &["IRONCLAD", "SILENT", "DEFECT", "REGENT", "NECROBINDER"],
            "IRONCLAD",
        ))
        .setting(Setting::int("ascension", 0, 10, 10))
        .name_list(
            "content",
            (0..vocab::all_keys().len()).map(|i| format!("c{i}")),
        )
        .entity(record)
        .entity(EntityType::new("state", 1).fields(PUBLIC.map(|(_, name)| Field::float(name))))
        .action_fields(
            (0..obs::CAND_FEATS).map(|i| Field::float(&format!("preview{i}")).hint("previews")),
        )
        .max_actions(200)
        .scalars(["floor"]);
    for action in ACTIONS {
        schema = schema.action(
            ActionType::new(action)
                .names("content")
                .optional_slot("source", "record")
                .optional_slot("target", "record"),
        );
    }
    schema.build()
}

pub struct View {
    pub header: [i32; 34],
    pub frame: Frame,
}

impl View {
    pub fn new(
        mut frame: Frame,
        rs: &RunState,
        combat: Option<&CombatState>,
        steps: i32,
        wins: i32,
        stage: i32,
        defeated: i32,
    ) -> Self {
        let mut h = [0; 34];
        h[..obs::HEADER_INTS].copy_from_slice(&frame.header);
        h[12] = wins;
        h[13] = steps;
        h[14] = 0;
        h[23] = stage;
        if h[16] != 0 {
            h[24] = defeated;
            h[25] = (1 + i32::from(h[17] != 0) - defeated).max(0);
        }
        h[26] = 1;
        h[28] = rs.card_shop_removals_used as i32;
        if h[1] == obs::Kind::Shop as i32 {
            h[29] = frame
                .ti
                .chunks_exact(obs::TOK_INTS)
                .position(|t| t[0] == Tok::Option as i32 && vocab::key(t[1]) == "SHOP:CARD_REMOVAL")
                .map_or(0, |i| frame.tf[i * obs::TOK_FEATS + 24] as i32);
        }
        if let Some(st) = combat.filter(|_| h[11] != 0) {
            h[26] = i32::from(!cards::card_effect_draw_blocked(st));
            h[27] = cards::HAND_LIMIT.saturating_sub(st.player.hand.len()) as i32;
            h[31] = hand_draw(st);
            let flush = hooks::dispatch_should_flush(st, &hooks::CombatLifecycleCtx::default());
            for (i, row) in frame
                .ti
                .as_chunks::<{ obs::TOK_INTS }>()
                .0
                .iter()
                .enumerate()
            {
                if row[0] == Tok::Card as i32 && row[2] == Zone::Hand as i32 {
                    let f = &frame.tf[i * obs::TOK_FEATS..];
                    if f[9] == 0.0 && (!flush || f[10] != 0.0) {
                        h[32] += 1;
                    }
                }
            }
            h[33] = h[31].min((cards::HAND_LIMIT as i32 - h[32]).max(0));
            obs::run::deck_view(&mut frame, rs, st);
            add_stats(&mut frame, st);
        }
        h[2] = frame.num_tokens() as i32;
        Self { frame, header: h }
    }

    pub fn encode(&self, dst: &mut aa_sim::Frame, forced: Option<usize>) {
        let src = &self.frame;
        let mut groups = vec![0; src.num_tokens()];
        let mut referenced = vec![false; groups.len()];
        let actions = || {
            src.ci
                .as_chunks::<{ obs::CAND_INTS }>()
                .0
                .iter()
                .enumerate()
                .filter(|(i, _)| forced.is_none_or(|a| a == *i))
        };
        for (_, a) in actions() {
            for &index in &a[1..3] {
                if index >= 0 {
                    referenced[index as usize] = true;
                }
            }
        }
        let mut piles = [0; 8];
        for (i, t) in src.ti.as_chunks::<{ obs::TOK_INTS }>().0.iter().enumerate() {
            if referenced[i] {
                continue;
            }
            match (t[0], t[2]) {
                (4, 4..=7) | (5, 1) => {
                    let pile = &mut piles[t[2] as usize];
                    if *pile == 0 {
                        *pile = i + 1;
                    }
                    groups[i] = *pile;
                }
                (3 | 15, _) if t[3] >= 0 => {
                    let owner = t[3] as usize;
                    if src.ti[owner * obs::TOK_INTS] == Tok::Creature as i32 {
                        groups[i] = owner + 1;
                        groups[owner] = owner + 1;
                    }
                }
                _ => {}
            }
        }
        let mut counts = vec![0; groups.len() + 1];
        for &g in &groups {
            counts[g] += 1;
        }
        counts[0] = 1;
        for (i, t) in src.ti.as_chunks::<{ obs::TOK_INTS }>().0.iter().enumerate() {
            assert!(!matches!(t[0], 17 | 20), "future-content record");
            let mut row = [0.0; 4 + obs::TOK_FEATS + obs::TOK_PRIV + 2];
            row[..4].copy_from_slice(&[t[0] as f32, t[2] as f32, t[3] as f32, t[4] as f32]);
            let end = 4 + obs::TOK_FEATS;
            row[4..end].copy_from_slice(&src.tf[i * obs::TOK_FEATS..(i + 1) * obs::TOK_FEATS]);
            row[end..end + 2].copy_from_slice(&src.tp[i * 2..i * 2 + 2]);
            row[end + 2] = groups[i] as f32;
            row[end + 3] = counts[groups[i]] as f32;
            dst.entity(0, t[1], &row);
        }
        dst.entity(1, 0, &PUBLIC.map(|(i, _)| self.header[i] as f32));
        for (i, a) in actions() {
            let j = i * obs::CAND_FEATS;
            dst.action(
                a[0] as usize,
                a[3],
                &a[1..3],
                &src.cf[j..j + obs::CAND_FEATS],
            );
        }
    }
}

fn hand_draw(st: &CombatState) -> i32 {
    let base = 5 + hooks::dispatch_modify_hand_draw(st, &hooks::HandDrawCtx::default());
    let mut n = relic_effects::dispatch_modify_hand_draw(st, base);
    // The game queries the current hooks without ticking the start-of-turn counters.
    for r in st.relics.iter().filter(|r| !r.is_melted) {
        match r.kind {
            RelicKind::Pendulum => n += i32::from(r.counter == 0) - i32::from(r.counter == 2),
            RelicKind::PollinousCore if r.counter == 3 => n -= 2,
            RelicKind::Pocketwatch => {
                n += 3 * i32::from(r.counter & 255 <= 3);
                n -= 3 * i32::from(st.turn_number() > 1 && (r.counter >> 8) <= 3);
            }
            _ => {}
        }
    }
    n.max(0)
}

fn add_stats(frame: &mut Frame, st: &CombatState) {
    use sts2_core::monsters::test_subject::{second_form_hp, third_form_hp};
    let tokens = frame.num_tokens();
    for i in 0..tokens {
        let row = &frame.ti[i * obs::TOK_INTS..];
        if row[0] != Tok::Creature as i32 {
            continue;
        }
        // Only the player has the player flag set. Osty shares the ally zone.
        let zone = if row[2] == Zone::Ally as i32 && frame.tf[i * obs::TOK_FEATS + 5] != 0.0 {
            frame.begin();
            let log = &st.combat_log;
            frame.f[1] = log.card_plays_finished_this_turn as f32;
            for j in 0..3 {
                frame.f[j + 2] = st.player.cards_played_this_turn[j] as f32;
            }
            frame.f[5] = log.energy_spent_this_turn as f32;
            frame.f[14] = log.hp_lost_this_combat as f32;
            frame.f[6] = log.unblocked_damage_received_this_combat as f32;
            frame.f[7] = log.hp_lost_this_turn as f32;
            frame.f[8] = st.player.hand.len() as f32;
            frame.f[9] = st.player.draw.len() as f32;
            frame.f[10] = st.player.discard.len() as f32;
            frame.f[11] = st.player.exhaust.len() as f32;
            frame.f[13] = frame
                .ti
                .chunks_exact(obs::TOK_INTS)
                .enumerate()
                .filter(|(_, t)| t[0] == Tok::Creature as i32 && t[2] == Zone::Enemy as i32)
                .map(|(j, _)| frame.tf[j * obs::TOK_FEATS + 8])
                .sum();
            frame.f[12] = log.cards_exhausted_this_turn as f32;
            Zone::Ally
        } else if vocab::key(row[1]) == "MONSTER.TEST_SUBJECT" {
            // The host keeps the creature during a revive but only annotates live forms.
            let hp = frame.tf[i * obs::TOK_FEATS];
            if hp <= 0.0 {
                continue;
            }
            let max_hp = frame.tf[i * obs::TOK_FEATS + 1] as i32;
            let second = second_form_hp(st.ascension);
            let third = third_form_hp(st.ascension);
            let (form, later) = if max_hp == third {
                (2, 0)
            } else if max_hp == second {
                (1, third)
            } else {
                (0, second + third)
            };
            frame.begin();
            frame.f[..3].copy_from_slice(&[1., form as f32, (2 - form) as f32]);
            frame.p = [later as f32, hp + later as f32];
            Zone::Enemy
        } else {
            continue;
        };
        frame.emit(Tok::CombatStat, 0, zone, i as i32, 0);
    }
}
