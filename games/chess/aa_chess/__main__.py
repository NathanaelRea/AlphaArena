"""Command line of the chess adapter.

    python -m aa_chess --stdio                       Protocol v1 server on stdin/stdout
    python -m aa_chess --socket PATH [--once]        Protocol v1 server on a Unix socket
    python -m aa_chess openings --book heldout       list a book, or the opening of each seed
    python -m aa_chess evaluate --book heldout       fixed-budget Stockfish evaluation of positions
    python -m aa_chess match --a stockfish:1000 --b greedy   bot against bot over opening pairs
"""

from __future__ import annotations

import argparse
import json
import sys

import chess

from .game import Game
from .openings import BOOK_NAMES, BOOKS, line_board, opening_index
from .schema import parse_settings


def emit(row: dict) -> None:
    print(json.dumps(row), flush=True)


def openings(args) -> int:
    if args.seeds is None:
        for index, (name, line) in enumerate(BOOKS[args.book]):
            emit({"index": index, "name": name, "moves": line, "fen": line_board(line).fen()})
        return 0
    settings = parse_settings(json.dumps({"opening": args.book, "random_plies": args.random_plies}))
    start, count = args.seeds
    for seed in range(start, start + count):
        game = Game(seed, settings)
        emit({
            "seed": seed, "pair": seed // 2, "opening_index": opening_index(args.book, seed),
            "opening": game.opening, "evaluated_seat": seed % 2,
            "evaluated_colour": "white" if seed % 2 == 0 else "black", "fen": game.board.fen(),
        })
    return 0


def evaluate(args) -> int:
    from .engine import Stockfish, find_stockfish

    positions = [(None, fen) for fen in args.fen]
    if args.epd:
        with open(args.epd) as handle:
            positions += [(None, line.strip()) for line in handle if line.strip() and not line.startswith("#")]
    if args.book:
        positions += [(name, line_board(line).fen()) for name, line in BOOKS[args.book]]
    if not positions:
        print("evaluate: give --fen, --epd or --book", file=sys.stderr)
        return 2
    engine = Stockfish(find_stockfish(args.stockfish), args.hash_mb)
    try:
        for name, text in positions:
            board = chess.Board()
            board.set_epd(text) if len(text.split()) < 6 else board.set_fen(text)
            row = {"fen": board.fen(), "engine": engine.name, "budget_nodes": args.nodes,
                   "side_to_move": "white" if board.turn else "black"}
            if name:
                row["name"] = name
            if board.is_game_over():
                row["result"] = board.result()
            else:
                row.update(engine.analyse(board, args.nodes))  # cp, wdl, expected_score: for the side to move
                row["white_cp"] = row["cp"] if board.turn else -row["cp"]
            emit(row)
    finally:
        engine.close()
    return 0


def parse_bot(spec: str) -> dict:
    """greedy | random | stockfish:NODES, each optionally followed by :PCT random moves."""
    parts = spec.split(":")
    kind = parts[0]
    if kind not in ("greedy", "random", "stockfish"):
        raise SystemExit(f"unknown bot {spec}: use greedy[:PCT], random or stockfish:NODES[:PCT]")
    numbers = [int(part) for part in parts[1:]]
    nodes = numbers.pop(0) if kind == "stockfish" and numbers else 1000
    return {"reference": kind, "reference_nodes": nodes, "reference_random_pct": numbers[0] if numbers else 0}


def match(args) -> int:
    from .sim import bot_action

    bots = [parse_bot(args.a), parse_bot(args.b)]
    engine = []

    def stockfish():
        if not engine:
            from .engine import Stockfish, find_stockfish

            engine.append(Stockfish(find_stockfish(args.stockfish), args.hash_mb))
        return engine[0]

    settings = parse_settings(json.dumps(
        {"opening": args.book, "random_plies": args.random_plies, "max_plies": args.max_plies}
    ))
    total, wins, draws, plies, pair_scores = 0.0, 0, 0, 0, []
    try:
        for seed in range(args.seed_start, args.seed_start + 2 * args.pairs):
            game = Game(seed, settings)
            seat_a = seed % 2  # the same seat AlphaArena evaluates
            while game.result is None:
                game.step(bot_action(game, bots[0] if game.to_play == seat_a else bots[1], stockfish))
            score = game.result[seat_a]
            total += score
            wins += score == 1.0
            draws += score == 0.5
            plies += game.ply
            if seed % 2 == 0:
                pair_scores.append(score)
            else:
                pair_scores[-1] += score
            if args.verbose:
                emit({"seed": seed, "opening": game.opening, "a_colour": "white" if seat_a == 0 else "black",
                      "score_a": score, "plies": game.ply, "end": game.reason})
    finally:
        if engine:
            engine[0].close()
    games = 2 * args.pairs
    emit({
        "a": args.a, "b": args.b, "book": args.book, "games": games, "pairs": args.pairs,
        "score_a": total / games, "wins_a": wins, "draws": draws, "losses_a": games - wins - draws,
        "mean_plies": plies / games,
        "pairs_won_a": sum(s > 1 for s in pair_scores), "pairs_lost_a": sum(s < 1 for s in pair_scores),
    })
    return 0


def main(argv: list) -> int:
    if argv[:1] == ["--stdio"] and len(argv) == 1:
        from .server import serve_stdio

        serve_stdio()
        return 0
    if argv[:1] == ["--socket"] and len(argv) in (2, 3) and argv[2:] in ([], ["--once"]):
        from .server import serve_socket

        serve_socket(argv[1], len(argv) == 3)
        return 0
    parser = argparse.ArgumentParser(prog="aa_chess", description=__doc__,
                                     formatter_class=argparse.RawDescriptionHelpFormatter)
    commands = parser.add_subparsers(dest="command", required=True)

    sub = commands.add_parser("openings", help="list a book, or the opening and colour of each seed")
    sub.add_argument("--book", choices=BOOK_NAMES, default="heldout")
    sub.add_argument("--seeds", nargs=2, type=int, metavar=("START", "COUNT"))
    sub.add_argument("--random-plies", type=int, default=0)
    sub.set_defaults(run=openings)

    for name, run in (("evaluate", evaluate), ("match", match)):
        sub = commands.add_parser(name)
        sub.add_argument("--stockfish", default="", help="path of the binary (default: see docs/chess.md)")
        sub.add_argument("--hash-mb", type=int, default=16)
        sub.set_defaults(run=run)
        if name == "evaluate":
            sub.add_argument("--nodes", type=int, default=100000, help="node budget per position")
            sub.add_argument("--fen", action="append", default=[])
            sub.add_argument("--epd", help="file with one FEN or EPD per line")
            sub.add_argument("--book", choices=BOOK_NAMES)
        else:
            sub.add_argument("--a", required=True, help="greedy[:PCT] | random | stockfish:NODES[:PCT]")
            sub.add_argument("--b", required=True)
            sub.add_argument("--book", choices=BOOK_NAMES, default="heldout")
            sub.add_argument("--pairs", type=int, default=18, help="opening pairs (two games each)")
            sub.add_argument("--seed-start", type=int, default=0, help="an even seed")
            sub.add_argument("--random-plies", type=int, default=0)
            sub.add_argument("--max-plies", type=int, default=300)
            sub.add_argument("--verbose", action="store_true", help="one JSON line per game")
    args = parser.parse_args(argv)
    if args.command == "match" and args.seed_start % 2:
        parser.error("--seed-start must be even so that pairs share an opening")
    return args.run(args)


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
