//! The rules alone: move counts against published perft tables, special moves, draw material, FEN
//! and SAN.

use aa_chess::board::{BLACK, Board, WHITE};

fn perft(board: &Board, depth: u32) -> u64 {
    let moves = board.legal_moves();
    if depth == 1 {
        return moves.len() as u64;
    }
    moves
        .into_iter()
        .map(|m| {
            let mut next = *board;
            next.play(m);
            perft(&next, depth - 1)
        })
        .sum()
}

fn play(board: &mut Board, line: &str) {
    for san in line.split_whitespace() {
        let m = board.parse_san(san).unwrap();
        board.play(m);
    }
}

/// The standard perft positions (chessprogramming.org "Perft Results"): they exercise castling through
/// and out of check, en passant pins, promotions and discovered checks.
#[test]
fn move_counts_match_the_perft_tables() {
    let cases: [(&str, &[u64]); 6] = [
        ("rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1", &[20, 400, 8902, 197_281, 4_865_609]),
        ("r3k2r/p1ppqpb1/bn2pnp1/3PN3/1p2P3/2N2Q1p/PPPBBPPP/R3K2R w KQkq - 0 1", &[48, 2039, 97_862, 4_085_603]),
        ("8/2p5/3p4/KP5r/1R3p1k/8/4P1P1/8 w - - 0 1", &[14, 191, 2812, 43_238, 674_624]),
        ("r3k2r/Pppp1ppp/1b3nbN/nP6/BBP1P3/q4N2/Pp1P2PP/R2Q1RK1 w kq - 0 1", &[6, 264, 9467, 422_333]),
        ("rnbq1k1r/pp1Pbppp/2p5/8/2B5/8/PPP1NnPP/RNBQK2R w KQ - 1 8", &[44, 1486, 62_379, 2_103_487]),
        ("r4rk1/1pp1qppp/p1np1n2/2b1p1B1/2B1P1b1/P1NP1N2/1PP1QPPP/R4RK1 w - - 0 10", &[46, 2079, 89_890, 3_894_594]),
    ];
    for (fen, counts) in cases {
        let board = Board::from_fen(fen).unwrap();
        for (depth, &count) in counts.iter().enumerate() {
            assert_eq!(perft(&board, depth as u32 + 1), count, "{fen} at depth {}", depth + 1);
        }
    }
}

#[test]
fn fen_round_trips_and_the_start_is_the_start() {
    let start = "rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1";
    assert_eq!(Board::start().fen(), start);
    assert_eq!(Board::from_fen(start).unwrap(), Board::start());
    for fen in [
        "r3k2r/p1ppqpb1/bn2pnp1/3PN3/1p2P3/2N2Q1p/PPPBBPPP/R3K2R w KQkq - 0 1",
        "rnbq1k1r/pp1Pbppp/2p5/8/2B5/8/PPP1NnPP/RNBQK2R w KQ - 1 8",
        "8/2p5/3p4/KP5r/1R3p1k/8/4P1P1/8 b - - 3 40",
    ] {
        assert_eq!(Board::from_fen(fen).unwrap().fen(), fen);
    }
    // An EPD has no counters; castling rights need the king and rook in place.
    let board = Board::from_fen("4k3/8/8/8/8/8/8/4K2R w KQkq -").unwrap();
    assert_eq!(board.fen(), "4k3/8/8/8/8/8/8/4K2R w K - 0 1");
    for bad in ["", "8/8/8/8/8/8/8/8 w - - 0 1", "rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR x KQkq - 0 1"] {
        assert!(Board::from_fen(bad).is_err(), "{bad:?}");
    }
    // White to move while Black is in check is not a position.
    assert!(Board::from_fen("4k3/8/8/8/8/8/8/4R1K1 w - - 0 1").is_err());
}

#[test]
fn en_passant_is_written_only_when_it_is_legal() {
    let mut board = Board::start();
    play(&mut board, "e4");
    // The pawn advanced two squares, but no black pawn can take it.
    assert_eq!(board.fen(), "rnbqkbnr/pppppppp/8/8/4P3/8/PPPP1PPP/RNBQKBNR b KQkq - 0 1");
    play(&mut board, "a6 e5 d5");
    assert_eq!(board.fen(), "rnbqkbnr/1pp1pppp/p7/3pP3/8/8/PPPP1PPP/RNBQKBNR w KQkq d6 0 3");
    let capture = board.parse_san("exd6").unwrap();
    assert!(board.is_en_passant(capture) && board.is_capture(capture));
    board.play(capture);
    assert_eq!(board.fen(), "rnbqkbnr/1pp1pppp/p2P4/8/8/8/PPPP1PPP/RNBQKBNR b KQkq - 0 3");
    // Pinned along the rank: the capture would uncover the king, so it is not offered.
    let pinned = Board::from_fen("8/8/8/8/k2Pp2R/8/8/4K3 b - d3 0 1").unwrap();
    assert_eq!(pinned.legal_en_passant(), None);
    assert!(pinned.parse_san("exd3").is_err());
}

#[test]
fn castling_moves_both_pieces_and_spends_the_rights() {
    let mut board = Board::from_fen("r3k2r/8/8/8/8/8/8/R3K2R w KQkq - 0 1").unwrap();
    play(&mut board, "O-O");
    assert_eq!(board.fen(), "r3k2r/8/8/8/8/8/8/R4RK1 b kq - 1 1");
    play(&mut board, "O-O-O");
    assert_eq!(board.fen(), "2kr3r/8/8/8/8/8/8/R4RK1 w - - 2 2");
    // A rook that is captured takes its right with it; a king may not castle through an attack.
    let mut board = Board::from_fen("r3k2r/8/8/8/8/8/8/R3K2R w KQkq - 0 1").unwrap();
    play(&mut board, "Rxh8+");
    assert_eq!(board.fen(), "r3k2R/8/8/8/8/8/8/R3K3 b Qq - 0 1");
    let through = Board::from_fen("4k3/8/8/8/8/8/5r2/R3K2R w KQ - 0 1").unwrap();
    assert!(through.parse_san("O-O").is_err());
    assert!(through.parse_san("O-O-O").is_ok());
}

#[test]
fn promotions_and_disambiguation_parse() {
    let board = Board::from_fen("3r2k1/4P3/8/8/8/8/4K3/R6R w - - 0 1").unwrap();
    assert_eq!(board.parse_san("exd8=N").unwrap().uci(), "e7d8n");
    assert_eq!(board.parse_san("e8=Q+").unwrap().uci(), "e7e8q");
    assert_eq!(board.parse_san("Rad1").unwrap().uci(), "a1d1");
    assert_eq!(board.parse_san("Rhd1").unwrap().uci(), "h1d1");
    assert!(board.parse_san("Rd1").is_err(), "two rooks reach d1");
    assert!(board.parse_san("e8").is_err(), "a promotion names its piece");
}

#[test]
fn attackers_and_checks() {
    let mut board = Board::start();
    play(&mut board, "f3 e5 g4");
    let mate = board.parse_san("Qh4#").unwrap();
    assert!(board.gives_check(mate));
    board.play(mate);
    assert!(board.in_check() && board.legal_moves().is_empty());
    // Only the queen attacks e1 (square 4), and nothing attacks her on h4 (square 31).
    assert_eq!(board.attackers(BLACK, 4).count_ones(), 1);
    assert_eq!(board.attackers(WHITE, 31).count_ones(), 0);
    // The king, the queen, the f1 bishop and the g1 knight all defend e2 (square 12).
    assert_eq!(board.attackers(WHITE, 12).count_ones(), 4);
}

#[test]
fn draw_material_follows_the_engine_match_rule() {
    let insufficient = |fen: &str| Board::from_fen(fen).unwrap().insufficient_material();
    assert!(insufficient("4k3/8/8/8/8/8/8/4K3 w - - 0 1"), "bare kings");
    assert!(insufficient("4k3/8/8/8/8/8/8/3NK3 w - - 0 1"), "king and knight");
    assert!(insufficient("4k3/8/8/8/8/8/8/3BK3 w - - 0 1"), "king and bishop");
    assert!(insufficient("2b1k3/8/8/8/8/8/8/3BK3 w - - 0 1"), "bishops on one colour");
    assert!(!insufficient("3bk3/8/8/8/8/8/8/3BK3 w - - 0 1"), "bishops on both colours");
    assert!(!insufficient("4k3/8/8/8/8/8/8/2NNK3 w - - 0 1"), "two knights can mate with help");
    assert!(!insufficient("3nk3/8/8/8/8/8/8/3NK3 w - - 0 1"), "knight against knight can mate with help");
    assert!(!insufficient("4k3/8/8/8/8/8/4P3/4K3 w - - 0 1"), "a pawn");
    assert!(!insufficient("4k3/8/8/8/8/8/8/3RK3 w - - 0 1"), "a rook");
}

#[test]
fn keys_ignore_how_a_position_was_reached() {
    let (mut a, mut b) = (Board::start(), Board::start());
    play(&mut a, "Nf3 Nf6 Nc3 Nc6");
    play(&mut b, "Nc3 Nc6 Nf3 Nf6");
    assert_eq!(a.key(), b.key());
    assert_ne!(a.key(), Board::start().key());
    // The same pieces with the other side to move, or without a castling right, are other positions.
    play(&mut a, "Rg1 Rg8 Rh1 Rh8");
    assert_ne!(a.key(), b.key());
    assert_eq!(a.epd().split(' ').nth(2), Some("Qq"));
}
