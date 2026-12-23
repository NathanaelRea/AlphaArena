use super::*;

fn arena(a: usize, b: usize) -> Skirmish {
    Skirmish {
        walls: 0,
        cover: 0,
        pilots: [Pilot::new(a), Pilot::new(b)],
        ply: 0,
        bot: 1,
        scoring: Scoring::Standard,
    }
}

fn result(g: &Skirmish) -> ([f32; 2], [f32; 12]) {
    assert!(g.is_over());
    assert_eq!(g.n_actions(), 0);
    assert_eq!(g.reference_action(), None);
    let mut scores = [0.0; 2];
    let mut scalars = [0.0; 12];
    g.outcome(&mut Outcome::new(&mut scores, &mut scalars, 2));
    assert_eq!(scores.iter().sum::<f32>(), 1.0);
    assert_eq!(scalars[3..6].iter().sum::<f32>(), 1.0);
    assert_eq!(scalars[3..6], scalars[9..12]);
    (scores, scalars)
}

#[test]
fn pairing_layout_and_frames() {
    let mut f = Frame::new(aa_sim::spec::<Skirmish>());
    let mut rng = Rng::new(23);
    for seed in (0..256).step_by(2) {
        let mut g = Skirmish::generate(seed, 0);
        assert_eq!(g.state_key(), Skirmish::generate(seed + 1, 0).state_key());
        assert_eq!(g.walls.count_ones(), 2);
        assert_eq!(g.cover.count_ones(), 6);
        assert_eq!(g.walls & g.cover, 0);
        assert_eq!(g.pilots[0].pos + g.pilots[1].pos, N - 1);
        for i in 0..N {
            for mask in [g.cover, g.walls] {
                assert_eq!(mask >> i & 1, mask >> (N - 1 - i) & 1);
            }
        }
        while !g.is_over() {
            let s = g.to_play();
            let view = |c| if s == 0 { c } else { N - 1 - c };
            assert_eq!(
                g.state_key(),
                g.sample_hidden(&mut rng).unwrap().state_key()
            );
            f.clear();
            g.encode(&mut f);
            f.validate().unwrap();
            assert_eq!(f.to_play(), s);
            assert_eq!(f.n_actions(), g.n_actions());
            for i in 0..2 {
                let p = g.pilots[s ^ i];
                assert_eq!(f.row(1, i)[1], view(p.pos) as f32);
                assert_eq!(f.row(2, view(p.pos))[5], (i + 1) as f32);
            }
            for (a, m) in g.moves().into_iter().enumerate() {
                let next = g.after(m);
                assert_eq!(next.to_play(), 1 - s);
                let dest = if matches!(m, Move::Strike | Move::Burst) {
                    next.pilots[1 - s].pos
                } else {
                    next.pilots[s].pos
                };
                assert_eq!(f.action_slots(a), &[view(dest) as i32]);
                assert_ne!(next.pilots[0].pos, next.pilots[1].pos);
                assert_eq!(next.walls & (1 << dest), 0);
            }
            g.step(rng.below(g.n_actions() as u32) as usize);
        }
        result(&g);
    }
}

#[test]
fn dashes_require_clear_lane_and_energy() {
    let mut g = arena(4, 24);
    assert!(g.moves().contains(&Move::Dash(14)));
    assert!(!g.moves().contains(&Move::Step(5)));
    assert!(!g.moves().contains(&Move::Dash(6)));
    g.walls = 1 << 9;
    assert!(!g.moves().contains(&Move::Dash(14)));
    g.walls = 0;
    g.pilots[1].pos = 9;
    assert!(!g.moves().contains(&Move::Dash(14)));
    g.pilots[1].pos = 24;
    let mut g = g.after(Move::Dash(14)).after(Move::Brace);
    for energy in [0, 1] {
        assert_eq!(g.pilots[0].energy, energy);
        assert!(
            !g.moves()
                .iter()
                .any(|m| matches!(m, Move::Burst | Move::Dash(_)))
        );
        g = g.after(Move::Brace).after(Move::Brace);
    }
    assert!(g.moves().contains(&Move::Burst));
}

#[test]
fn shots_cover_brace_and_range() {
    let mut g = arena(0, 6);
    g.walls = 1 << 1;
    assert!(g.moves().contains(&Move::Strike));
    g.walls |= 1 << 5;
    assert!(!g.moves().contains(&Move::Strike));
    assert!(!g.moves().contains(&Move::Burst));
    g.walls = 0;
    assert_eq!(g.after(Move::Strike).pilots[1].hp, HP - 2);
    g.cover = 1 << 6;
    assert_eq!(g.after(Move::Strike).pilots[1].hp, HP - 1);
    assert_eq!(g.after(Move::Burst).pilots[1].hp, HP - 3);
    g.pilots[1].braced = true;
    assert_eq!(g.after(Move::Burst).pilots[1].hp, HP - 2);
    assert_eq!(g.after(Move::Strike).pilots[1].hp, HP - 1);
    g.pilots[0].pos = 5;
    assert_eq!(g.after(Move::Strike).pilots[1].hp, HP - 2);
    assert!(!g.after(Move::Strike).after(Move::Strike).pilots[1].braced);
    let g = arena(0, 4);
    assert!(g.moves().contains(&Move::Burst));
    assert!(!g.moves().contains(&Move::Strike));
    assert!(!arena(0, 9).moves().contains(&Move::Burst));
}

#[test]
fn terminal_rules() {
    let mut g = arena(11, 13);
    g.pilots[0].points = 3;
    let (scores, s) = result(&g.after(Move::Brace));
    assert_eq!(scores, [1.0, 0.0]);
    assert_eq!(s[4], 1.0);
    g.pilots[1].hp = 1;
    let (scores, s) = result(&g.after(Move::Burst));
    assert_eq!(scores, [1.0, 0.0]);
    assert_eq!(s[3], 1.0);
    let mut g = arena(0, 24);
    g.ply = LIMIT - 1;
    let (scores, s) = result(&g.after(Move::Brace));
    assert_eq!(scores, [0.5, 0.5]);
    assert_eq!(s[5], 1.0);
    g.pilots[0].hp -= 1;
    assert_eq!(result(&g.after(Move::Brace)).0, [0.0, 1.0]);
    g.pilots[0].points = 1;
    assert_eq!(result(&g.after(Move::Brace)).0, [1.0, 0.0]);
}

#[test]
fn paired_bots() {
    for (a, _) in BOTS[..OPTIMAL].iter().enumerate() {
        for (b, _) in BOTS.iter().enumerate().take(a + 1) {
            let mut score = 0.0;
            let mut seat_zero = 0.0;
            let mut causes = [0.0; 3];
            for seed in 0..256 {
                let seat = seed as usize % 2;
                let mut g = Skirmish::generate(seed, a);
                while !g.is_over() {
                    g.bot = if g.to_play() == seat { a } else { b };
                    g.step(g.reference_action().unwrap());
                }
                let (scores, scalars) = result(&g);
                score += scores[seat];
                seat_zero += scores[0];
                for i in 0..3 {
                    causes[i] += scalars[3 + i];
                }
            }
            if a == b {
                assert_eq!(score, 128.0);
            }
            println!(
                "{} vs {} {score}/256 {causes:?} seat0={seat_zero}",
                BOTS[a], BOTS[b]
            );
        }
    }
}

#[test]
fn reference_setting_is_not_an_observation_or_rule_change() {
    let spec = aa_sim::spec::<Skirmish>();
    let mut encoded = Vec::new();
    for (index, name) in BOTS.iter().enumerate() {
        let settings = spec
            .parse_settings(&format!(r#"{{"bot":"{name}"}}"#))
            .unwrap();
        let mut game = Skirmish::new(12, &settings);
        assert_eq!(game.bot, index);
        let mut trace = Vec::new();
        while !game.is_over() {
            let mut f = Frame::new(spec);
            game.encode(&mut f);
            f.write_binary(&mut trace);
            game.step(0);
        }
        encoded.push((trace, result(&game)));
    }
    assert!(encoded.windows(2).all(|p| p[0] == p[1]));
}

#[test]
fn relay_points_require_passing_up_an_attack() {
    let g = arena(6, 13).after(Move::Step(11));
    assert_eq!(g.pilots[0].points, 1);
    assert_eq!(g.after(Move::Strike).pilots[1].points, 0);
    assert_eq!(g.after(Move::Burst).pilots[1].points, 0);
    assert_eq!(g.after(Move::Brace).pilots[1].points, 1);
    let g = arena(1, 13).after(Move::Dash(11));
    assert_eq!(g.pilots[0].points, 1);
    assert_eq!(g.pilots[0].energy, 0);
}

#[test]
fn openings_preserve_pairing_and_expose_only_the_initial_change() {
    let spec = aa_sim::spec::<Skirmish>();
    let default = spec.parse_settings("{}").unwrap();
    for opening in [
        "standard",
        "guard",
        "handicap",
        "slow",
        "relay_delay",
        "burst_delay",
        "both_delay",
    ] {
        let settings = spec
            .parse_settings(&format!(r#"{{"opening":"{opening}"}}"#))
            .unwrap();
        for seed in (0..128).step_by(2) {
            let base = Skirmish::generate(seed, 1);
            assert_eq!(Skirmish::new(seed, &default).state_key(), base.state_key());
            let mut game = Skirmish::new(seed, &settings);
            let mut paired = Skirmish::new(seed + 1, &settings);
            assert_eq!(game.walls, base.walls);
            assert_eq!(game.cover, base.cover);
            for seat in [0, 1] {
                assert_eq!(game.pilots[seat].pos, base.pilots[seat].pos);
            }
            let slow = match opening {
                "slow" => true,
                "burst_delay" => base.pilots[0].pos == 2,
                "relay_delay" | "both_delay" => {
                    matches!(base.pilots[0].pos, 1 | 3)
                        && base.walls & (1 << (5 + base.pilots[0].pos)) == 0
                }
                _ => false,
            };
            let mut f = Frame::new(spec);
            game.encode(&mut f);
            f.validate().unwrap();
            assert_eq!(
                &f.row(1, 0)[2..],
                &[
                    if opening == "handicap" { 5.0 } else { 6.0 },
                    if slow { 1.0 } else { 2.0 },
                    0.0,
                    0.0
                ]
            );
            assert_eq!(
                &f.row(1, 1)[2..],
                &[
                    6.0,
                    if slow && opening == "both_delay" {
                        1.0
                    } else {
                        2.0
                    },
                    0.0,
                    (opening == "guard") as u8 as f32
                ]
            );
            if slow {
                assert!(
                    !game
                        .moves()
                        .iter()
                        .any(|m| matches!(m, Move::Dash(_) | Move::Burst))
                );
            } else {
                assert_eq!(game.moves(), base.moves());
            }
            while !game.is_over() {
                assert_eq!(game.state_key(), paired.state_key());
                let a = game.reference_action().unwrap();
                assert_eq!(paired.reference_action(), Some(a));
                game.step(a);
                paired.step(a);
            }
            assert_eq!(result(&game), result(&paired));
        }
    }
}

#[test]
fn opening_guard_protects_only_until_the_second_pilot_acts() {
    let settings = aa_sim::spec::<Skirmish>()
        .parse_settings(r#"{"opening":"guard"}"#)
        .unwrap();
    let g = (0..128)
        .map(|s| Skirmish::new(s, &settings))
        .find(|g| g.moves().contains(&Move::Burst))
        .unwrap();
    let hit = g.after(Move::Burst);
    assert_eq!(hit.pilots[1].hp, HP - 2);
    let movement = hit
        .moves()
        .into_iter()
        .find(|m| matches!(m, Move::Step(_)))
        .unwrap();
    assert!(!hit.after(movement).pilots[1].braced);
}

// Exhaust the support of generate(), including all legal cover combinations.
// There are 5 spawns × 4 wall pairs × C(10, 3) choices of cover.
fn layouts() -> Vec<Skirmish> {
    let mut all = Vec::new();
    for start in 0..SIDE {
        for wall in [5, 6, 8, 9] {
            let mut g = arena(start, N - 1 - start);
            g.walls = pair(wall);
            for a in 0..12 {
                for b in a + 1..12 {
                    for c in b + 1..12 {
                        g.cover = pair(a) | pair(b) | pair(c);
                        if g.cover & (g.walls | pair(start)) == 0 {
                            all.push(g);
                        }
                    }
                }
            }
        }
    }
    all
}

// The attacking pilot follows one fixed script. The other pilot can play any
// legal response, even one that neither a trained agent nor a reference bot uses.
fn survives_all_replies(g: Skirmish, attacker: usize, deadline: u8) -> bool {
    if g.is_over() {
        return g.rank(attacker) > g.rank(1 - attacker);
    }
    if g.ply >= deadline {
        return false;
    }
    if g.to_play() == attacker {
        return g.moves().contains(&Move::Brace)
            && survives_all_replies(g.after(Move::Brace), attacker, deadline);
    }
    g.moves()
        .into_iter()
        .all(|m| survives_all_replies(g.after(m), attacker, deadline))
}

#[test]
fn dash_and_brace_forces_a_win_on_every_open_relay_lane() {
    let boards = layouts();
    assert_eq!(boards.len(), 2400);
    let mut exposed = 0;
    for g in boards {
        if let Some(dash) = relay_dash(g) {
            exposed += 1;
            assert!(
                survives_all_replies(g.after(dash), 0, 7),
                "{}",
                g.describe()
            );
        }
    }
    assert_eq!(exposed, 720);
}

fn relay_dash(g: Skirmish) -> Option<Move> {
    g.moves()
        .into_iter()
        .find(|m| matches!(m, Move::Dash(p) if RELAYS.contains(p)))
}

#[test]
fn delaying_only_the_first_pilot_transfers_the_forced_win() {
    let mut cases = 0;
    for mut g in layouts() {
        if relay_dash(g).is_none() {
            continue;
        }
        g.apply_opening("relay_delay");
        assert!(relay_dash(g).is_none());
        cases += 1;
        for m in g.moves() {
            let h = g.after(m);
            let dash = relay_dash(h).unwrap();
            assert!(survives_all_replies(h.after(dash), 1, 8));
        }
    }
    assert_eq!(cases, 720);
}

#[test]
fn delaying_both_pilots_removes_the_opening_dash() {
    for mut g in layouts() {
        let exposed = relay_dash(g).is_some();
        let original = g.state_key();
        g.apply_opening("both_delay");
        assert_eq!(g.state_key() != original, exposed);
        assert!(relay_dash(g).is_none());
        for m in g.moves() {
            assert!(relay_dash(g.after(m)).is_none());
        }
    }
}

// Existential moves for the attacker, universal responses for the opponent.
// Prune states that can no longer reach the points goal before the deadline.
fn forces_capture(g: Skirmish, attacker: usize, deadline: u8) -> bool {
    if g.is_over() {
        return g.pilots[attacker].points == GOAL;
    }
    let attacking = g.to_play() == attacker;
    if g.ply >= deadline
        || g.pilots[attacker].points + (deadline - g.ply + u8::from(attacking)) / 2 < GOAL
    {
        return false;
    }
    let mut moves = g.moves().into_iter();
    let succeeds = |m| forces_capture(g.after(m), attacker, deadline);
    if attacking {
        moves.any(succeeds)
    } else {
        moves.all(succeeds)
    }
}

#[test]
fn delaying_both_still_allows_a_forced_capture_in_five_turns() {
    let mut wins = [0; 2];
    for mut g in layouts() {
        if relay_dash(g).is_none() {
            continue;
        }
        g.apply_opening("both_delay");
        for (seat, count) in wins.iter_mut().enumerate() {
            *count += usize::from(forces_capture(g, seat, 9 + seat as u8));
        }
    }
    assert_eq!(wins, [720, 0]);
}

#[test]
fn alternative_scoring_prevents_forced_capture_in_five_turns() {
    for scoring in [Scoring::FreshBrace, Scoring::Arrival] {
        let mut wins = [0; 2];
        for mut g in layouts() {
            g.scoring = scoring;
            for (seat, count) in wins.iter_mut().enumerate() {
                *count += usize::from(forces_capture(g, seat, 9 + seat as u8));
            }
        }
        assert_eq!(wins, [0, 0], "{scoring:?}");
    }
}

#[test]
fn brace_scoring_does_not_change_defense_or_energy() {
    for (rule, first, second) in [
        ("standard", 2, 3),
        ("fresh_brace", 2, 2),
        ("arrival", 1, 1),
        ("contested", 2, 2),
    ] {
        let settings = aa_sim::spec::<Skirmish>()
            .parse_settings(&format!(r#"{{"scoring":"{rule}"}}"#))
            .unwrap();
        let mut g = arena(1, 13);
        g.scoring = Skirmish::new(0, &settings).scoring;
        g = g
            .after(Move::Dash(11))
            .after(Move::Brace)
            .after(Move::Brace);
        assert_eq!(g.pilots[0].points, first);
        g = g.after(Move::Strike).after(Move::Brace);
        assert_eq!(g.pilots[0].points, second);
        assert_eq!(g.pilots[0].energy, 2);
        assert_eq!(g.pilots[0].hp, HP - 1);
        assert!(g.pilots[0].braced);
    }
}

// A wider check includes knockouts and strategies that switch between objectives.
// Each memo table belongs to one layout, attacker, scoring rule and deadline.
fn forces_win(
    g: Skirmish,
    attacker: usize,
    deadline: u8,
    cache: &mut std::collections::HashMap<[u8; 11], bool>,
) -> bool {
    if g.is_over() {
        return g.rank(attacker) > g.rank(1 - attacker);
    }
    let attacking = g.to_play() == attacker;
    let remaining = (deadline - g.ply + u8::from(attacking)) / 2;
    if g.ply >= deadline
        || (g.pilots[attacker].points + remaining < GOAL
            && g.pilots[1 - attacker].hp > 3 * remaining)
    {
        return false;
    }
    let [a, b] = g.pilots;
    let key = [
        g.ply,
        a.pos as u8,
        a.hp,
        a.energy,
        a.points,
        a.braced as u8,
        b.pos as u8,
        b.hp,
        b.energy,
        b.points,
        b.braced as u8,
    ];
    if let Some(&result) = cache.get(&key) {
        return result;
    }
    let mut moves = g.moves();
    // Explore attacks and scoring moves first. This changes search order only.
    moves.sort_unstable_by_key(|&m| match m {
        Move::Burst | Move::Strike => 0,
        Move::Step(p) | Move::Dash(p) if RELAYS.contains(&p) => 1,
        Move::Brace => 2,
        _ => 3,
    });
    let succeeds = |m| forces_win(g.after(m), attacker, deadline, cache);
    let result = if attacking {
        moves.into_iter().any(succeeds)
    } else {
        moves.into_iter().all(succeeds)
    };
    cache.insert(key, result);
    result
}

#[test]
#[ignore = "exhaustive search across all layouts, run in release mode"]
fn forced_wins_by_horizon() {
    for (turns, baseline) in [(4, 720), (5, 1680), (6, 1680), (7, 2160)] {
        for scoring in [
            Scoring::Contested,
            Scoring::FreshBrace,
            Scoring::Standard,
            Scoring::Arrival,
        ] {
            let mut wins = [0; 2];
            let mut cache = std::collections::HashMap::new();
            for mut g in layouts() {
                g.scoring = scoring;
                for (seat, count) in wins.iter_mut().enumerate() {
                    cache.clear();
                    *count +=
                        usize::from(forces_win(g, seat, 2 * turns - 1 + seat as u8, &mut cache));
                }
            }
            println!("{turns} {scoring:?} forced wins {wins:?}");
            let expected = match scoring {
                Scoring::Standard => baseline,
                Scoring::Contested if turns == 7 => 180,
                _ => 0,
            };
            assert_eq!(wins, [expected, 0]);
        }
    }
}

#[test]
fn distant_pilot_cannot_contest_a_repeated_brace() {
    let mut g = arena(11, 24);
    g.scoring = Scoring::Contested;
    g.pilots[0].braced = true;
    assert_eq!(g.after(Move::Brace).pilots[0].points, 1);
    g.pilots[1].pos = 13;
    assert_eq!(g.after(Move::Brace).pilots[0].points, 0);
}

#[test]
fn scoring_costs_only_apply_to_relay_actions() {
    for (rule, dash, brace, shield, energy) in [
        ("standard", 1, 1, true, 1),
        ("channel", 1, 0, true, 1),
        ("exposed", 1, 1, false, 1),
        ("grounded", 0, 1, true, 1),
        ("circuit", 0, 1, false, 1),
    ] {
        let settings = aa_sim::spec::<Skirmish>()
            .parse_settings(&format!(r#"{{"scoring":"{rule}"}}"#))
            .unwrap();
        let mut g = arena(1, 24);
        g.scoring = Skirmish::new(0, &settings).scoring;
        assert!(g.after(Move::Brace).pilots[0].braced);
        let first = g.after(Move::Dash(11));
        assert_eq!(first.pilots[0].points, dash);
        let next = first.after(Move::Brace).after(Move::Brace);
        assert_eq!(next.pilots[0].points, dash + brace);
        assert_eq!(next.pilots[0].braced, shield);
        assert_eq!(next.pilots[0].energy, energy);
        if rule == "channel" {
            let charged = next.after(Move::Brace).after(Move::Brace);
            assert_eq!(charged.pilots[0].energy, 0);
            assert_eq!(charged.pilots[0].points, 2);
        }
    }
}

#[test]
fn optimal_bots_preserve_value_and_break_ties() {
    for (seed, bot, tie) in [(0, OPTIMAL, 2), (2, OPTIMAL + 1, 1), (16, OPTIMAL + 2, 0)] {
        let mut g = Skirmish::generate(seed, bot);
        let start = g;
        let mut actions = vec![];
        while !g.is_over() {
            let i = g.reference_action().unwrap();
            if g.to_play() == 1 {
                // Under standard rules the second pilot is always losing
                // against optimal play, so every action ties on game value.
                let ordinary = Skirmish { bot: tie, ..g };
                assert_eq!(Some(i), ordinary.reference_action());
            }
            g.step(i);
            actions.push(i);
        }
        assert_eq!(g.reference_action(), None);
        assert_eq!(result(&g).0, [1.0, 0.0]);
        let (trace, _) = solver::analyze_trace_with_cost(start, &actions).unwrap();
        assert!(trace.iter().all(|d| d.before == d.after));
    }
    let mut g = arena(0, 24);
    g.bot = OPTIMAL;
    g.ply = LIMIT - 1;
    let action = g.reference_action().unwrap();
    g.step(action);
    assert_eq!(result(&g).0, [0.5, 0.5]);
}

#[test]
fn a_mirror_sweep_can_still_miss_a_winning_reply() {
    // Seed 9701 swept every evaluation mirror. Against the optimal reply
    // defender on board 10000, it tried to race a pilot already ahead.
    let actions = [4, 1, 6, 2, 1, 3, 3, 1, 4, 0, 1, 0, 4, 6, 4, 6];
    let mut g = Skirmish::generate(10000, OPTIMAL + 1);
    let (trace, _) = solver::analyze_choices(g, &actions, true).unwrap();
    assert!(trace[..12].iter().all(|d| d.before == d.after));
    for (i, action) in actions.into_iter().enumerate() {
        if g.to_play() == 1 {
            assert_eq!(g.reference_action(), Some(action));
        }
        if i == 12 {
            assert_eq!(g.pilots.map(|p| p.points), [1, 2]);
            assert_eq!(g.pilots.map(|p| p.hp), [4, 2]);
            assert_eq!(g.moves()[action], Move::Brace);
            assert_eq!(g.moves()[1], Move::Step(12));
            assert_eq!(g.moves()[3], Move::Strike);
            assert_eq!(trace[i].optimal.as_deref(), Some([1, 3].as_slice()));
            assert_eq!((trace[i].before, trace[i].after), (1.0, 0.0));
        }
        g.step(action);
    }
    assert_eq!(g.pilots.map(|p| p.points), [3, 4]);
    assert_eq!(result(&g).0, [0.0, 1.0]);
}
