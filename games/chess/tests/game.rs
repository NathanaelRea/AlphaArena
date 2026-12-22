//! The simulator through `aa_sim::Sim`: openings, frames, results, snapshots, bots and the server.

mod common;

use std::collections::HashSet;
use std::io::{Read, Write};
use std::process::{Command, Stdio};

use aa_chess::board::{Board, Move, WHITE};
use aa_chess::game::{A_MOVE, T_BOARD, T_PIECE};
use aa_chess::{Chess, Config, openings};
use aa_sim::sim::EnvState;
use common::{K, game, play, reference, sim, step, try_step};

fn config(book: usize, random_plies: u32) -> Config {
    Config { book, random_plies, ..Config::default() }
}

// ---- openings ------------------------------------------------------------------------------------

#[test]
fn book_lines_are_legal_and_distinct() {
    for book in [openings::TRAIN, openings::HELDOUT] {
        let finals: HashSet<String> =
            openings::BOOKS[book].iter().map(|(_, line)| openings::line_board(line).epd()).collect();
        assert_eq!(finals.len(), openings::BOOKS[book].len());
    }
    assert_eq!((openings::BOOKS[openings::TRAIN].len(), openings::BOOKS[openings::HELDOUT].len()), (24, 18));
}

/// No held-out start is a training start or lies on a training line, and the reverse. Positions are
/// compared without move counters, so transpositions count.
#[test]
fn heldout_shares_no_position_with_train() {
    let positions = |book: usize, whole_line: bool| -> HashSet<String> {
        let lines = openings::BOOKS[book].iter();
        lines
            .flat_map(|(_, line)| {
                let boards = openings::line_boards(line);
                let skip = if whole_line { 0 } else { boards.len() - 1 };
                boards.into_iter().skip(skip).map(|(_, board)| board.epd()).collect::<Vec<_>>()
            })
            .collect()
    };
    assert!(positions(openings::HELDOUT, false).is_disjoint(&positions(openings::TRAIN, true)));
    assert!(positions(openings::TRAIN, false).is_disjoint(&positions(openings::HELDOUT, true)));
}

#[test]
fn seed_pairs_share_an_opening() {
    for (book, plies) in [(openings::HELDOUT, 0), (openings::HELDOUT, 4), (openings::TRAIN, 2)] {
        let mut fens = HashSet::new();
        for pair in 0..40 {
            let (a, b) = (Chess::new(2 * pair, config(book, plies)), Chess::new(2 * pair + 1, config(book, plies)));
            assert_eq!(a.board.fen(), b.board.fen());
            assert_eq!(a.history, b.history);
            fens.insert(a.board.fen());
        }
        // AlphaArena evaluates seat seed % 2 and seat 0 is White: one colour each.
        let lines = openings::BOOKS[book].len();
        assert!(if plies > 0 { fens.len() > lines } else { fens.len() == lines }, "{} positions", fens.len());
    }
    let n = openings::BOOKS[openings::HELDOUT].len() as u64;
    let indices: Vec<usize> =
        [0, 1, 2, 2 * n, 2 * n + 1].iter().map(|&s| openings::opening_index(openings::HELDOUT, s)).collect();
    assert_eq!(indices, [0, 0, 1, 0, 0]);
}

// ---- frames --------------------------------------------------------------------------------------

/// Every frame of a game, read back: the actions are exactly the legal moves, slots point at the
/// right pieces and the hints say what the rules say.
#[test]
fn frames_match_the_board() {
    let mut sim = sim(1);
    for seed in 0..6u64 {
        sim.reset_many(&[0], &[seed], r#"{"opening": "train", "random_plies": 3, "max_plies": 80}"#).unwrap();
        while sim.state(0).unwrap() == EnvState::Running {
            let g = game(&sim, 0);
            let (board, f) = (g.board, sim.frame(0).unwrap());
            let white = board.turn == WHITE;
            assert_eq!(f.to_play(), board.turn);
            assert_eq!(f.row(T_BOARD, 0)[0], white as u8 as f32);
            assert_eq!(f.count(T_PIECE), board.occupied().count_ones() as usize);
            let legal: HashSet<Move> = board.legal_moves().into_iter().collect();
            assert_eq!(f.n_actions(), legal.len());
            let flip = if white { 0 } else { 56 };
            let mut seen = HashSet::new();
            for (a, &numbered) in g.moves.iter().enumerate() {
                assert_eq!(f.action_type(a), A_MOVE);
                let (slots, fields) = (f.action_slots(a), f.action_fields(a));
                let mover = f.row(T_PIECE, slots[0] as usize);
                assert_eq!(mover[0], 1.0, "the moving piece is the seat's own");
                let from = (mover[2] as u8 * 8 + mover[1] as u8) ^ flip;
                let to = (fields[1] as u8 * 8 + fields[0] as u8) ^ flip;
                let m = Move { from, to, promotion: fields[2] as u8 };
                assert!(legal.contains(&m), "{} is not legal in {}", m.uci(), board.fen());
                assert_eq!(m, numbered, "actions are numbered as the game numbers its moves");
                assert_eq!(board.is_capture(m), slots[1] >= 0);
                if slots[1] >= 0 {
                    assert_eq!(f.row(T_PIECE, slots[1] as usize)[0], 0.0, "a captured piece is the opponent's");
                }
                assert_eq!(fields[3] == 1.0, board.gives_check(m));
                assert_eq!(fields[4] == 1.0, board.is_attacked(1 - board.turn, to as usize));
                seen.insert(m);
            }
            assert_eq!(seen.len(), f.n_actions());
            let action = if g.ply.is_multiple_of(3) { g.random_action() } else { g.greedy_action() };
            step(&mut sim, 0, action as i32);
        }
    }
}

#[test]
fn black_sees_a_mirrored_board() {
    let mut sim = sim(2);
    sim.reset_many(&[0, 1], &[0, 0], "{}").unwrap();
    play(&mut sim, 1, "e2e4");
    let (white, black) = (sim.frame(0).unwrap(), sim.frame(1).unwrap());
    assert_eq!((white.to_play(), black.to_play()), (0, 1));
    assert_eq!((white.row(T_BOARD, 0)[0], black.row(T_BOARD, 0)[0]), (1.0, 0.0));
    // Each seat finds its own pieces on its first two ranks.
    for f in [white, black] {
        let own_ranks: HashSet<u32> =
            (0..32).map(|i| f.row(T_PIECE, i)).filter(|row| row[0] == 1.0).map(|row| row[2] as u32).collect();
        assert_eq!(own_ranks, HashSet::from([0, 1]));
    }
}

#[test]
fn en_passant_points_at_the_captured_pawn() {
    let mut sim = sim(1);
    sim.reset_many(&[0], &[0], "{}").unwrap();
    play(&mut sim, 0, "e2e4 a7a6 e4e5 d7d5");
    let (g, f) = (game(&sim, 0), sim.frame(0).unwrap());
    assert_eq!(f.row(T_BOARD, 0)[10], 4.0, "d-file + 1");
    let capture = g.action_of("e5d6").unwrap();
    let pawn = f.row(T_PIECE, f.action_slots(capture)[1] as usize);
    assert_eq!(&pawn[..3], [0.0, 3.0, 4.0], "the black pawn on d5, not the empty d6");
}

#[test]
fn repetition_field_counts_earlier_occurrences() {
    let mut sim = sim(1);
    sim.reset_many(&[0], &[0], "{}").unwrap();
    assert_eq!(sim.frame(0).unwrap().row(T_BOARD, 0)[4], 0.0);
    play(&mut sim, 0, "g1f3 g8f6 f3g1 f6g8");
    assert_eq!(sim.frame(0).unwrap().row(T_BOARD, 0)[4], 1.0);
}

// ---- results -------------------------------------------------------------------------------------

#[test]
fn games_end_by_mate_repetition_and_the_ply_cap() {
    let mut sim = sim(1);
    sim.reset_many(&[0], &[0], "{}").unwrap();
    let mate = play(&mut sim, 0, "f2f3 e7e5 g2g4 d8h4");
    assert!(mate.done);
    assert_eq!(mate.scores, [0.0, 1.0]);
    for seat in 0..2 {
        assert_eq!(&mate.scalars[seat * K..seat * K + 4], [4.0, 1.0, 0.0, 0.0], "plies, checkmate, draw, capped");
    }
    assert_eq!(game(&sim, 0).end.unwrap().reason(), "checkmate");
    assert!(sim.frame(0).unwrap().is_empty());
    assert_eq!(sim.encode_frames(&[0]).unwrap().len(), 4 + 28, "a finished game has the empty frame");

    sim.reset_many(&[0], &[0], "{}").unwrap();
    let repeated = play(&mut sim, 0, "g1f3 g8f6 f3g1 f6g8 g1f3 g8f6 f3g1 f6g8");
    assert!(repeated.done);
    assert_eq!(repeated.scores, [0.5, 0.5]);
    assert_eq!(game(&sim, 0).end.unwrap().reason(), "threefold repetition");
    assert_eq!((repeated.scalar(0, "draw"), repeated.scalar(0, "capped")), (1.0, 0.0));

    sim.reset_many(&[0], &[0], r#"{"max_plies": 2}"#).unwrap();
    let capped = play(&mut sim, 0, "g1f3 g8f6");
    assert!(capped.done);
    assert_eq!(capped.scores, [0.5, 0.5]);
    assert_eq!((capped.scalar(1, "draw"), capped.scalar(1, "capped")), (1.0, 1.0));
}

#[test]
fn the_other_endings_are_scored() {
    // The rules of each ending, on boards set up for it.
    let mut g = Chess::new(0, Config::default());
    let mut set = |fen: &str, uci: &str| {
        g.board = Board::from_fen(fen).unwrap();
        g.keys = vec![g.board.key()];
        g.end = None;
        g.moves = g.board.legal_moves();
        let action = g.action_of(uci).unwrap();
        g.step(action);
        (g.end.unwrap().reason(), g.result().unwrap())
    };
    assert_eq!(set("7k/5Q2/8/8/8/8/8/K7 w - - 0 1", "f7g6"), ("stalemate", [0.5, 0.5]));
    assert_eq!(set("7k/8/8/8/8/8/1r6/K7 w - - 0 1", "a1b2"), ("insufficient material", [0.5, 0.5]));
    assert_eq!(set("7k/8/8/8/8/8/R7/K7 w - - 99 80", "a2a3"), ("fifty-move rule", [0.5, 0.5]));
    assert_eq!(set("7k/5K2/8/8/8/8/8/6R1 w - - 0 1", "g1h1"), ("checkmate", [1.0, 0.0]));
}

#[test]
fn same_seed_same_game_and_snapshots_resume_it() {
    let mut sim = sim(3);
    for seed in [3u64, 4] {
        let settings = r#"{"opening": "heldout", "random_plies": 2, "max_plies": 80}"#;
        sim.reset_many(&[0, 1], &[seed, seed], settings).unwrap();
        let (mut handle, mut rest) = ([0u64], Vec::new());
        let last = loop {
            assert_eq!(sim.encode_frames(&[0]).unwrap(), sim.encode_frames(&[1]).unwrap());
            let (mut keys, mut observed) = ([0u64; 2], [0u64; 2]);
            sim.state_keys(&[0, 1], &mut keys).unwrap();
            sim.observation_keys(&[0, 1], &mut observed).unwrap();
            assert!(keys[0] == keys[1] && keys[0] != 0 && keys == observed, "nothing is hidden");
            let g = game(&sim, 0);
            if g.ply == 10 {
                sim.snapshot_many(&[0], &mut handle).unwrap();
            }
            let action = if g.ply.is_multiple_of(3) { g.random_action() } else { g.greedy_action() } as i32;
            if g.ply >= 10 {
                rest.push(action);
            }
            let (a, b) = (step(&mut sim, 0, action), step(&mut sim, 1, action));
            assert_eq!((a.done, a.scores, a.scalars), (b.done, b.scores, b.scalars));
            if a.done {
                break a;
            }
        };
        // The snapshot, restored into another env, plays out to the same end.
        sim.restore_many(&[2], &handle).unwrap();
        let replay = rest.iter().map(|&action| step(&mut sim, 2, action)).last().unwrap();
        assert_eq!((replay.done, replay.scores, replay.scalars), (true, last.scores, last.scalars));
        sim.release_many(&handle).unwrap();
        assert!(sim.restore_many(&[2], &handle).is_err(), "a released handle is unknown");
    }
}

// ---- bots and planning ---------------------------------------------------------------------------

#[test]
fn the_greedy_bot_beats_random_play() {
    let mut total = 0.0;
    for seed in 0..12u64 {
        let mut g = Chess::new(seed, config(openings::HELDOUT, 0));
        let hero = (seed % 2) as usize;
        while g.end.is_none() {
            let action = if g.to_play() == hero { g.greedy_action() } else { g.random_action() };
            g.step(action);
        }
        total += g.result().unwrap()[hero];
    }
    assert!(total / 12.0 > 0.8, "greedy scored {total} of 12");
}

#[test]
fn reference_random_moves_are_a_function_of_the_seed() {
    let picks = |seed: u64| -> Vec<i32> {
        let mut sim = sim(1);
        sim.reset_many(&[0], &[seed], r#"{"reference_random_pct": 100}"#).unwrap();
        (0..20)
            .map(|_| {
                let action = reference(&mut sim, 0);
                step(&mut sim, 0, action);
                action
            })
            .collect()
    };
    assert_eq!(picks(11), picks(11));
    assert_ne!(picks(11), picks(12));
    // At 50 % the bot plays some random moves and some of its own.
    let mut g = Chess::new(5, config(openings::TRAIN, 0));
    let mut random = 0;
    for _ in 0..40 {
        random += g.blunders(50) as u32;
        g.step(g.random_action());
    }
    assert!((8..=32).contains(&random), "{random} of 40 moves were random");
}

#[test]
fn heuristic_follows_material_and_sampling_changes_nothing() {
    let mut sim = sim(1);
    sim.reset_many(&[0], &[0], "{}").unwrap();
    let mut values = [0f32; 2];
    sim.heuristic_values(&[0], &mut values).unwrap();
    assert_eq!(values, [0.5, 0.5]);
    play(&mut sim, 0, "e2e4 d7d5 e4d5");
    sim.heuristic_values(&[0], &mut values).unwrap();
    assert!(values[0] > 0.5 && (values[0] + values[1] - 1.0).abs() < 1e-6, "{values:?}");

    let before = sim.encode_frames(&[0]).unwrap();
    let mut sampled = [0u8];
    sim.sample_many(&[0], &[123], &mut sampled).unwrap();
    assert_eq!(sampled[0], 1);
    assert_eq!(sim.encode_frames(&[0]).unwrap(), before);
    assert!(sim.proof_many(&[0], &mut [0u8], &mut [0f32; 2]).is_err(), "terminal_proof is not declared");
}

// ---- misuse --------------------------------------------------------------------------------------

#[test]
fn settings_are_checked() {
    let mut sim = sim(2);
    for bad in [
        r#"{"opening":"nope"}"#,
        r#"{"max_plies":1}"#,
        r#"{"unknown":1}"#,
        r#"{"players":3}"#,
        r#"{"random_plies":true}"#,
    ] {
        assert!(sim.reset_many(&[0], &[1], bad).is_err(), "{bad}");
    }
    sim.reset_many(&[0], &[1], r#"{"opening":"heldout","random_plies":16,"max_plies":1000}"#).unwrap();
    assert!(aa_sim::Sim::<Chess>::new(1, r#"{"stockfish":"/usr/bin/stockfish"}"#).is_err(), "not a simulator option");
}

#[test]
fn errors_end_one_game_only() {
    let mut sim = sim(2);
    sim.reset_many(&[0, 1], &[5, 5], "{}").unwrap();
    let bad = try_step(&mut sim, 0, 999);
    assert_eq!((bad.done, bad.status, bad.scores), (true, -1, [0.0, 0.0]));
    assert!(sim.last_error(0).unwrap().unwrap().contains("invalid action"));
    assert!(sim.frame(0).unwrap().is_empty());
    assert_eq!(sim.last_error(1).unwrap(), None);
    assert_eq!(sim.frame(1).unwrap().n_actions(), 20);
    assert_eq!(try_step(&mut sim, 0, 0).status, -1, "stepping a finished game is also contained");
    assert_eq!(reference(&mut sim, 0), -1);
    assert!(sim.step_many(&[2], &[0], &mut [0], &mut [0], &mut [0.0; 2], &mut [0.0; 2 * K]).is_err());
    sim.reset_many(&[0], &[5], "{}").unwrap();
    assert_eq!(sim.last_error(0).unwrap(), None);
}

// ---- the server ----------------------------------------------------------------------------------

/// One request over the pipe: `u32 length, u32 opcode, payload`; the reply is `u32 length, u32 status,
/// payload` (docs/protocol.md section 6).
fn call(stdin: &mut impl Write, stdout: &mut impl Read, opcode: u32, payload: &[u8]) -> Result<Vec<u8>, String> {
    let mut message = Vec::from((4 + payload.len() as u32).to_le_bytes());
    message.extend(opcode.to_le_bytes());
    message.extend(payload);
    stdin.write_all(&message).unwrap();
    stdin.flush().unwrap();
    let mut head = [0u8; 8];
    stdout.read_exact(&mut head).unwrap();
    let mut body = vec![0u8; u32::from_le_bytes(head[..4].try_into().unwrap()) as usize - 4];
    stdout.read_exact(&mut body).unwrap();
    if head[4..] == [0; 4] { Ok(body) } else { Err(String::from_utf8_lossy(&body).into()) }
}

fn words(values: &[i32]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_le_bytes()).collect()
}

#[test]
fn a_game_over_the_pipe() {
    let mut server = Command::new(env!("CARGO_BIN_EXE_chess-server"))
        .arg("--stdio")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let (mut tx, mut rx) = (server.stdin.take().unwrap(), server.stdout.take().unwrap());
    let mut call = |opcode: u32, payload: &[u8]| call(&mut tx, &mut rx, opcode, payload);

    let schema: serde_json::Value = serde_json::from_slice(&call(1, &[]).unwrap()).unwrap();
    assert_eq!((schema["game"].as_str(), schema["max_actions"].as_u64()), (Some("chess"), Some(256)));
    call(2, &[&1u32.to_le_bytes()[..], b"{}"].concat()).unwrap();
    // Seeds 4 and 5 are one opening pair.
    let reset = [&2u32.to_le_bytes()[..], &4u64.to_le_bytes(), &5u64.to_le_bytes(), &words(&[0, 1])].concat();
    assert!(call(3, &[&reset[..], br#"{"opening":"heldout","max_plies":40}"#].concat()).is_err(), "NEW made one env");
    call(2, &[&2u32.to_le_bytes()[..], b"{}"].concat()).unwrap();
    call(3, &[&reset[..], br#"{"opening":"heldout","max_plies":40}"#].concat()).unwrap();
    let both = words(&[2, 0, 1]);
    let frames = call(5, &both).unwrap();
    let length = u32::from_le_bytes(frames[8..12].try_into().unwrap()) as usize;
    assert_eq!(frames[4..4 + length], frames[4 + length..], "a pair starts from one position");
    assert!(String::from_utf8(call(12, &words(&[0])).unwrap()).unwrap().contains("opening: Sicilian Alapin"));
    let keys = call(16, &both).unwrap();
    assert_eq!(keys, call(17, &both).unwrap());
    assert_eq!(keys[4..12], keys[12..20]);
    assert!(call(18, &both).unwrap_err().contains("terminal_proof"));
    let mut plies = 0;
    loop {
        let action = call(10, &words(&[1, 0])).unwrap();
        let reply = call(6, &[&words(&[1, 0])[..], &action].concat()).unwrap();
        let (done, status) = (reply[0], i32::from_le_bytes(reply[4..8].try_into().unwrap()));
        assert_eq!(status, 0);
        plies += 1;
        if done == 1 {
            let scores: Vec<f32> = reply[8..16].chunks(4).map(|c| f32::from_le_bytes(c.try_into().unwrap())).collect();
            assert_eq!(scores[0] + scores[1], 1.0);
            assert_eq!(reply.len(), 16 + 4 * 2 * K + 4 + 28, "the step, then the empty frame");
            break;
        }
    }
    assert!(plies <= 40);
    assert!(call(99, &[]).unwrap_err().contains("opcode"));
    assert_eq!(call(14, &[]).unwrap(), b"");
    assert!(server.wait().unwrap().success());
}
