"""Opening books: a training book and a held-out book that share no position.

A game's opening is chosen by `seed // 2`, so seeds `2k` and `2k + 1` start from the same position.
AlphaArena evaluates seat `seed % 2`, and seat 0 is always White: the two seeds of a pair give the
evaluated player the same opening once as White and once as Black (an **opening pair**).
"""

from __future__ import annotations

import chess

BOOK_NAMES = ["startpos", "train", "heldout"]

TRAIN = [
    ("Ruy Lopez, Morphy Defence", "e4 e5 Nf3 Nc6 Bb5 a6 Ba4 Nf6"),
    ("Giuoco Piano", "e4 e5 Nf3 Nc6 Bc4 Bc5 c3 Nf6"),
    ("Sicilian Najdorf", "e4 c5 Nf3 d6 d4 cxd4 Nxd4 Nf6 Nc3 a6"),
    ("Sicilian Dragon", "e4 c5 Nf3 d6 d4 cxd4 Nxd4 Nf6 Nc3 g6"),
    ("French Winawer", "e4 e6 d4 d5 Nc3 Bb4"),
    ("French Advance", "e4 e6 d4 d5 e5 c5"),
    ("Caro-Kann Classical", "e4 c6 d4 d5 Nc3 dxe4 Nxe4 Bf5"),
    ("Queen's Gambit Declined", "d4 d5 c4 e6 Nc3 Nf6 Bg5 Be7"),
    ("Slav Defence", "d4 d5 c4 c6 Nf3 Nf6 Nc3 dxc4"),
    ("King's Indian Defence", "d4 Nf6 c4 g6 Nc3 Bg7 e4 d6"),
    ("Nimzo-Indian Defence", "d4 Nf6 c4 e6 Nc3 Bb4"),
    ("Queen's Indian Defence", "d4 Nf6 c4 e6 Nf3 b6"),
    ("English, Symmetrical", "c4 c5 Nc3 Nc6 g3 g6"),
    ("English, Four Knights", "c4 e5 Nc3 Nf6 Nf3 Nc6"),
    ("Scotch Game", "e4 e5 Nf3 Nc6 d4 exd4 Nxd4 Nf6"),
    ("Petrov Defence", "e4 e5 Nf3 Nf6 Nxe5 d6 Nf3 Nxe4"),
    ("Pirc Defence", "e4 d6 d4 Nf6 Nc3 g6"),
    ("Scandinavian Defence", "e4 d5 exd5 Qxd5 Nc3 Qa5"),
    ("Dutch Leningrad", "d4 f5 g3 Nf6 Bg2 g6"),
    ("Gruenfeld Defence", "d4 Nf6 c4 g6 Nc3 d5"),
    ("Catalan Opening", "d4 Nf6 c4 e6 g3 d5"),
    ("London System", "d4 d5 Bf4 Nf6 e3 e6"),
    ("Reti Opening", "Nf3 d5 c4 e6 g3 Nf6"),
    ("Queen's Gambit Accepted", "d4 d5 c4 dxc4 Nf3 Nf6 e3 e6"),
]

HELDOUT = [
    ("Sicilian Sveshnikov", "e4 c5 Nf3 Nc6 d4 cxd4 Nxd4 Nf6 Nc3 e5"),
    ("Sicilian Taimanov", "e4 c5 Nf3 e6 d4 cxd4 Nxd4 Nc6"),
    ("Sicilian Alapin", "e4 c5 c3 Nf6 e5 Nd5"),
    ("Ruy Lopez, Berlin Defence", "e4 e5 Nf3 Nc6 Bb5 Nf6 O-O Nxe4"),
    ("Two Knights, Modern", "e4 e5 Nf3 Nc6 Bc4 Nf6 d3 Be7"),
    ("King's Gambit Accepted", "e4 e5 f4 exf4 Nf3 g5"),
    ("Vienna Gambit", "e4 e5 Nc3 Nf6 f4 d5"),
    ("French Tarrasch", "e4 e6 d4 d5 Nd2 Nf6"),
    ("Caro-Kann Advance", "e4 c6 d4 d5 e5 Bf5"),
    ("Alekhine Defence", "e4 Nf6 e5 Nd5 d4 d6"),
    ("Modern Benoni", "d4 Nf6 c4 c5 d5 e6 Nc3 exd5 cxd5 d6"),
    ("Semi-Slav Defence", "d4 d5 c4 c6 Nf3 Nf6 Nc3 e6"),
    ("Benko Gambit", "d4 Nf6 c4 c5 d5 b5"),
    ("Bogo-Indian Defence", "d4 Nf6 c4 e6 Nf3 Bb4+"),
    ("English, Reversed Dragon", "c4 Nf6 Nc3 e5 g3 d5"),
    ("Bird Opening", "f4 d5 Nf3 Nf6 e3 g6"),
    ("Nimzo-Larsen Attack", "b3 e5 Bb2 Nc6 e3 Nf6"),
    ("Trompowsky Attack", "d4 Nf6 Bg5 e6 e4 h6"),
]

BOOKS = {"startpos": [("Starting position", "")], "train": TRAIN, "heldout": HELDOUT}


def line_board(san_line: str) -> chess.Board:
    """The board after a line of SAN moves from the starting position (illegal moves raise)."""
    board = chess.Board()
    for san in san_line.split():
        board.push_san(san)
    return board


_PARSED: dict[str, list[list[chess.Move]]] = {}


def book_moves(book: str) -> list[list[chess.Move]]:
    if book not in _PARSED:
        _PARSED[book] = [list(line_board(line).move_stack) for _, line in BOOKS[book]]
    return _PARSED[book]


def opening_index(book: str, seed: int) -> int:
    return (seed // 2) % len(BOOKS[book])


def position_key(board: chess.Board) -> str:
    """Position identity without move counters (pieces, side to move, castling, en passant)."""
    return board.epd()


def line_keys(san_line: str) -> list[str]:
    """Keys of every position on a line, the starting position excluded."""
    board = chess.Board()
    keys = []
    for san in san_line.split():
        board.push_san(san)
        keys.append(position_key(board))
    return keys
