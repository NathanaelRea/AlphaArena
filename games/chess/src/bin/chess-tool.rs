//! Chess tools that need no AlphaArena process. Each prints one JSON object per line.
//!
//! ```text
//! chess-tool openings [--book heldout] [--seeds START COUNT] [--random-plies N]
//!     list a book, or the opening and colour of each seed
//! chess-tool evaluate [--nodes N] [--fen FEN]... [--epd FILE] [--book BOOK]
//!     fixed-budget Stockfish evaluation of positions
//! chess-tool match --a SPEC --b SPEC [--book heldout] [--pairs 18] [--seed-start 0]
//!                  [--random-plies 0] [--max-plies 300] [--verbose]
//!     bot against bot over opening pairs; SPEC is greedy[:PCT], random or stockfish:NODES[:PCT]
//! ```
//!
//! `evaluate` and `match` also take `--stockfish PATH` and `--hash-mb N` (default: docs/chess.md).

use std::collections::HashMap;
use std::process::ExitCode;

use aa_chess::board::{Board, WHITE};
use aa_chess::{Bot, BotKind, Chess, Config, engine, openings};
use serde_json::{Value, json};

const USAGE: &str = "usage: chess-tool openings|evaluate|match [options] (see docs/chess.md)";

/// `--name value...` options: how many values each takes, and what was given.
struct Options {
    values: HashMap<String, Vec<String>>,
}

impl Options {
    fn parse(args: &[String], arity: &[(&str, usize)]) -> Result<Options, String> {
        let mut values: HashMap<String, Vec<String>> = HashMap::new();
        let mut i = 0;
        while i < args.len() {
            let name = args[i].as_str();
            let &(_, n) =
                arity.iter().find(|(known, _)| *known == name).ok_or_else(|| format!("unknown option {name}"))?;
            let given = args.get(i + 1..i + 1 + n).ok_or_else(|| format!("{name} needs {n} value(s)"))?;
            values.entry(name.into()).or_default().extend(given.iter().cloned());
            if n == 0 {
                values.entry(name.into()).or_default().push(String::new());
            }
            i += 1 + n;
        }
        Ok(Options { values })
    }

    fn all(&self, name: &str) -> &[String] {
        self.values.get(name).map_or(&[], Vec::as_slice)
    }

    fn text(&self, name: &str) -> Option<&str> {
        self.all(name).last().map(String::as_str)
    }

    fn number(&self, name: &str, default: u64) -> Result<u64, String> {
        self.text(name)
            .map_or(Ok(default), |v| v.parse().map_err(|_| format!("{name} needs a whole number, got {v:?}")))
    }

    fn book(&self, default: Option<usize>) -> Result<Option<usize>, String> {
        match self.text("--book") {
            None => Ok(default),
            Some(name) => openings::BOOK_NAMES
                .iter()
                .position(|&known| known == name)
                .map(Some)
                .ok_or_else(|| format!("--book is one of {:?}, got {name:?}", openings::BOOK_NAMES)),
        }
    }

    fn engine(&self) -> Result<(), String> {
        let hash = self.text("--hash-mb").map(|_| self.number("--hash-mb", 16)).transpose()?;
        engine::configure(self.text("--stockfish").map(Into::into), hash.map(|mb| mb as u32));
        Ok(())
    }
}

fn emit(row: Value) {
    println!("{row}");
}

fn colour(white: bool) -> &'static str {
    if white { "white" } else { "black" }
}

fn openings(args: &[String]) -> Result<(), String> {
    let o = Options::parse(args, &[("--book", 1), ("--seeds", 2), ("--random-plies", 1)])?;
    let book = o.book(Some(openings::HELDOUT))?.unwrap();
    let Some([start, count]) = o.values.get("--seeds").map(|v| [v[0].as_str(), v[1].as_str()]) else {
        for (index, (name, line)) in openings::BOOKS[book].iter().enumerate() {
            emit(json!({"index": index, "name": name, "moves": line, "fen": openings::line_board(line).fen()}));
        }
        return Ok(());
    };
    let seeds = |v: &str| v.parse::<u64>().map_err(|_| format!("--seeds needs two whole numbers, got {v:?}"));
    let (start, count) = (seeds(start)?, seeds(count)?);
    let config = Config { book, random_plies: o.number("--random-plies", 0)?.min(16) as u32, ..Config::default() };
    for seed in start..start + count {
        let game = Chess::new(seed, config);
        emit(json!({
            "seed": seed,
            "pair": seed / 2,
            "opening_index": openings::opening_index(book, seed),
            "opening": game.opening(),
            "evaluated_seat": seed % 2,
            "evaluated_colour": colour(seed % 2 == 0),
            "fen": game.board.fen(),
        }));
    }
    Ok(())
}

fn evaluate(args: &[String]) -> Result<(), String> {
    let arity = [("--stockfish", 1), ("--hash-mb", 1), ("--nodes", 1), ("--fen", 1), ("--epd", 1), ("--book", 1)];
    let o = Options::parse(args, &arity)?;
    o.engine()?;
    let nodes = o.number("--nodes", 100_000)? as u32;
    let mut positions: Vec<(Option<&str>, Board)> = Vec::new();
    for fen in o.all("--fen") {
        positions.push((None, Board::from_fen(fen)?));
    }
    if let Some(path) = o.text("--epd") {
        let text = std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
        for line in text.lines().map(str::trim).filter(|line| !line.is_empty() && !line.starts_with('#')) {
            positions.push((None, Board::from_fen(line)?));
        }
    }
    if let Some(book) = o.book(None)? {
        positions.extend(openings::BOOKS[book].iter().map(|(name, line)| (Some(*name), openings::line_board(line))));
    }
    if positions.is_empty() {
        return Err("evaluate: give --fen, --epd or --book".into());
    }
    for (name, board) in positions {
        let white = board.turn == WHITE;
        let mut row = json!({"fen": board.fen(), "budget_nodes": nodes, "side_to_move": colour(white)});
        if let Some(name) = name {
            row["name"] = json!(name);
        }
        if board.legal_moves().is_empty() {
            row["result"] = json!(match (board.in_check(), white) {
                (false, _) => "1/2-1/2",
                (true, true) => "0-1",
                (true, false) => "1-0",
            });
        } else if board.insufficient_material() {
            row["result"] = json!("1/2-1/2");
        } else {
            // cp, wdl and expected_score are for the side to move.
            let (a, engine) =
                engine::with(|e| Ok((e.analyse(&engine::position(Some(&board), &[]), nodes)?, e.name.clone())))?;
            row["engine"] = json!(engine);
            row["cp"] = json!(a.cp);
            row["mate"] = json!(a.mate);
            row["expected_score"] = json!(a.expected_score());
            row["wdl"] = json!(a.wdl);
            row["best_move"] = json!(a.pv.first());
            row["pv"] = json!(a.pv);
            row["depth"] = json!(a.depth);
            row["nodes"] = json!(a.nodes);
            row["white_cp"] = json!(if white { a.cp } else { -a.cp });
        }
        emit(row);
    }
    Ok(())
}

/// `greedy | random | stockfish:NODES`, each optionally followed by `:PCT` random moves.
fn parse_bot(spec: &str) -> Result<Bot, String> {
    let bad = || format!("unknown bot {spec}: use greedy[:PCT], random or stockfish:NODES[:PCT]");
    let mut parts = spec.split(':');
    let kind = match parts.next() {
        Some("greedy") => BotKind::Greedy,
        Some("random") => BotKind::Random,
        Some("stockfish") => BotKind::Stockfish,
        _ => return Err(bad()),
    };
    let mut numbers = parts.map(|part| part.parse::<u32>().map_err(|_| bad())).collect::<Result<Vec<u32>, String>>()?;
    let nodes = if kind == BotKind::Stockfish && !numbers.is_empty() { numbers.remove(0) } else { 1000 };
    Ok(Bot { kind, nodes, random_pct: numbers.first().copied().unwrap_or(0) })
}

fn play_match(args: &[String]) -> Result<(), String> {
    let arity = [
        ("--stockfish", 1),
        ("--hash-mb", 1),
        ("--a", 1),
        ("--b", 1),
        ("--book", 1),
        ("--pairs", 1),
        ("--seed-start", 1),
        ("--random-plies", 1),
        ("--max-plies", 1),
        ("--verbose", 0),
    ];
    let o = Options::parse(args, &arity)?;
    o.engine()?;
    let (a, b) = (o.text("--a").ok_or("match needs --a")?, o.text("--b").ok_or("match needs --b")?);
    let bots = [parse_bot(a)?, parse_bot(b)?];
    let book = o.book(Some(openings::HELDOUT))?.unwrap();
    let (pairs, start) = (o.number("--pairs", 18)?, o.number("--seed-start", 0)?);
    if start % 2 == 1 {
        return Err("--seed-start must be even so that pairs share an opening".into());
    }
    let config = Config {
        book,
        random_plies: o.number("--random-plies", 0)?.min(16) as u32,
        max_plies: o.number("--max-plies", 300)?.clamp(2, 1000) as u32,
        ..Config::default()
    };
    let verbose = !o.all("--verbose").is_empty();
    let (mut total, mut wins, mut draws, mut plies) = (0.0, 0, 0, 0);
    let mut pair_scores: Vec<f32> = Vec::new();
    for seed in start..start + 2 * pairs {
        let mut game = Chess::new(seed, config);
        let seat_a = (seed % 2) as usize; // the same seat AlphaArena evaluates
        while game.end.is_none() {
            let action = game.bot_action(bots[(game.to_play() != seat_a) as usize]);
            game.step(action);
        }
        let score = game.result().unwrap()[seat_a];
        total += score as f64;
        wins += (score == 1.0) as u64;
        draws += (score == 0.5) as u64;
        plies += game.ply as u64;
        if seed % 2 == 0 {
            pair_scores.push(score);
        } else {
            *pair_scores.last_mut().unwrap() += score;
        }
        if verbose {
            emit(json!({
                "seed": seed,
                "opening": game.opening(),
                "a_colour": colour(seat_a == 0),
                "score_a": score,
                "plies": game.ply,
                "end": game.end.unwrap().reason(),
            }));
        }
    }
    let games = 2 * pairs;
    emit(json!({
        "a": a,
        "b": b,
        "book": openings::BOOK_NAMES[book],
        "games": games,
        "pairs": pairs,
        "score_a": total / games.max(1) as f64,
        "wins_a": wins,
        "draws": draws,
        "losses_a": games - wins - draws,
        "mean_plies": plies as f64 / games.max(1) as f64,
        "pairs_won_a": pair_scores.iter().filter(|&&s| s > 1.0).count(),
        "pairs_lost_a": pair_scores.iter().filter(|&&s| s < 1.0).count(),
    }));
    Ok(())
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    // A bot that fails (no Stockfish binary, say) panics inside the game; report it as an error.
    std::panic::set_hook(Box::new(|info| {
        let message = info.payload().downcast_ref::<String>().cloned();
        let message = message.or_else(|| info.payload().downcast_ref::<&str>().map(|s| s.to_string()));
        eprintln!("chess-tool: {}", message.unwrap_or_else(|| "unexpected error".into()));
    }));
    let result = match args.first().map(String::as_str) {
        Some("openings") => openings(&args[1..]),
        Some("evaluate") => evaluate(&args[1..]),
        Some("match") => play_match(&args[1..]),
        _ => Err(USAGE.into()),
    };
    engine::close();
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("chess-tool: {message}");
            ExitCode::from(2)
        }
    }
}
