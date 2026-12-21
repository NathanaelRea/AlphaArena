"""One chess game: rules from python-chess, frames from the seat to play's perspective.

Seat 0 is White, seat 1 is Black. Frames are mirrored for Black (ranks flipped, files kept), so the
seat to play always moves "up" the board and kingside stays kingside.

Draws are automatic, as in engine matches: stalemate, insufficient material, the third occurrence of
a position, 100 plies without a capture or pawn move, and the `max_plies` cap (reported as `capped`).
"""

from __future__ import annotations

import hashlib
import math
import struct
from collections import Counter

import chess
import chess.polyglot

from .openings import BOOKS, book_moves, opening_index
from .schema import SCALARS

MAGIC = 0x31464141
EMPTY_FRAME = struct.pack("<7I", MAGIC, 28, 2, 0, 0, 0, 0)
EMPTY_JSON = {"to_play": 0, "entities": {}, "actions": []}
VALUE = {chess.PAWN: 1, chess.KNIGHT: 3, chess.BISHOP: 3, chess.ROOK: 5, chess.QUEEN: 9, chess.KING: 0}
CP_LIMIT = 1000  # analysis scores are clamped to +-10 pawns; mates count as the limit
MASK = (1 << 64) - 1


def mix(*values: int) -> int:
    """A 64-bit hash of integers (splitmix64 steps), stable across Python versions and runs."""
    x = 0x9E3779B97F4A7C15
    for value in values:
        x = (x ^ (value & MASK)) * 0xBF58476D1CE4E5B9 & MASK
        x = (x ^ (x >> 27)) * 0x94D049BB133111EB & MASK
        x ^= x >> 31
    return x


class Game:
    __slots__ = (
        "seed", "settings", "board", "keys", "ply", "max_plies", "moves", "result", "reason",
        "loss", "analysed", "eval_cp", "opening", "_view", "_binary",
    )

    def __init__(self, seed: int, settings: dict):
        self.seed = seed
        self.settings = settings
        self.max_plies = settings["max_plies"]
        book = settings["opening"]
        index = opening_index(book, seed)
        self.opening = BOOKS[book][index][0]
        board = chess.Board()
        self.keys = [chess.polyglot.zobrist_hash(board)]
        for move in book_moves(book)[index]:
            board.push(move)
            self.keys.append(chess.polyglot.zobrist_hash(board))
        # Extra random plies depend on seed // 2 only, so both games of an opening pair share them.
        for i in range(settings["random_plies"]):
            legal = sorted(board.legal_moves, key=lambda m: m.uci())
            board.push(legal[mix(seed // 2, i, 0x0BE1) % len(legal)])
            if board.is_game_over():
                board.pop()
                break
            self.keys.append(chess.polyglot.zobrist_hash(board))
        self.board = board
        self.ply = 0
        self.result = None  # None while running, else (white score, black score)
        self.reason = ""
        self.loss = [0.0, 0.0]
        self.analysed = [0, 0]
        self.eval_cp = None
        self._set_moves(list(board.legal_moves))

    def copy(self) -> "Game":
        other = object.__new__(Game)
        for name in Game.__slots__:
            setattr(other, name, getattr(self, name))
        other.board = self.board.copy()
        other.keys = list(self.keys)
        other.loss = list(self.loss)
        other.analysed = list(self.analysed)
        return other

    # ---- rules ------------------------------------------------------------------------------------

    def _set_moves(self, legal: list) -> None:
        flip = 0 if self.board.turn else 56
        legal.sort(key=lambda m: (m.from_square ^ flip, m.to_square ^ flip, m.promotion or 0))
        self.moves = legal
        self._view = None
        self._binary = None

    @property
    def to_play(self) -> int:
        return 0 if self.board.turn else 1

    def repetitions(self) -> int:
        """Occurrences of the current position, itself included."""
        window = self.keys[-(self.board.halfmove_clock + 1):]
        return window.count(self.keys[-1])

    def step(self, action: int, evaluate=None) -> None:
        """Play legal move `action`. `evaluate(board)` gives centipawns for the side to move, for
        the centipawn-loss scalars (setting analysis_nodes)."""
        board = self.board
        mover = self.to_play
        if evaluate is not None and self.eval_cp is None:
            self.eval_cp = evaluate(board)
        board.push(self.moves[action])
        self.ply += 1
        self.keys.append(chess.polyglot.zobrist_hash(board))
        legal = list(board.legal_moves)
        if not legal:
            if board.is_check():
                self.result = (1.0, 0.0) if mover == 0 else (0.0, 1.0)
                self.reason = "checkmate"
            else:
                self.result, self.reason = (0.5, 0.5), "stalemate"
        elif board.is_insufficient_material():
            self.result, self.reason = (0.5, 0.5), "insufficient material"
        elif board.halfmove_clock >= 100:
            self.result, self.reason = (0.5, 0.5), "fifty-move rule"
        elif self.repetitions() >= 3:
            self.result, self.reason = (0.5, 0.5), "threefold repetition"
        elif self.ply >= self.max_plies:
            self.result, self.reason = (0.5, 0.5), "ply cap"
        if evaluate is not None:
            if self.reason == "checkmate":
                after = -CP_LIMIT
            elif self.result is not None and self.reason != "ply cap":
                after = 0
            else:
                after = evaluate(board)
            self.loss[mover] += max(0, self.eval_cp + after)  # before - (-after), from the mover's side
            self.analysed[mover] += 1
            self.eval_cp = after
        self._set_moves(legal if self.result is None else [])

    def scalars(self) -> list:
        """Outcome scalars for both seats, seat-major, in schema order."""
        out = []
        for seat in range(2):
            moves = self.analysed[seat]
            out += [
                float(self.ply),
                float(self.reason == "checkmate"),
                float(self.result == (0.5, 0.5)),
                float(self.reason == "ply cap"),
                self.loss[seat] / moves if moves else 0.0,
                float(moves),
            ]
        assert len(out) == 2 * len(SCALARS)
        return out

    # ---- frames -----------------------------------------------------------------------------------

    def view(self):
        """(board fields, piece ids, piece rows, action slots, action rows) for the seat to play."""
        if self._view is not None:
            return self._view
        board = self.board
        turn = board.turn
        flip = 0 if turn else 56
        pieces = sorted((sq ^ flip, sq, piece) for sq, piece in board.piece_map().items())
        index = {sq: i for i, (_, sq, _) in enumerate(pieces)}
        mobility = Counter(move.from_square for move in self.moves)
        ids, rows, material = [], [], 0
        for rel, sq, piece in pieces:
            own = piece.color == turn
            material += VALUE[piece.piece_type] if own else -VALUE[piece.piece_type]
            ids.append(piece.piece_type - 1)
            rows.append([
                float(own), float(rel & 7), float(rel >> 3),
                float(chess.popcount(board.attackers_mask(not piece.color, sq))),
                float(chess.popcount(board.attackers_mask(piece.color, sq))),
                float(mobility.get(sq, 0)),
            ])
        ep = chess.square_file(board.ep_square) + 1 if board.has_legal_en_passant() else 0
        fields = [
            float(turn), float(self.ply), float(self.max_plies - self.ply), float(board.halfmove_clock),
            float(self.repetitions() - 1), float(board.is_check()),
            float(board.has_kingside_castling_rights(turn)), float(board.has_queenside_castling_rights(turn)),
            float(board.has_kingside_castling_rights(not turn)),
            float(board.has_queenside_castling_rights(not turn)),
            float(ep), float(material),
        ]
        slots, action_rows, attacked = [], [], {}
        for move in self.moves:
            to = move.to_square
            if board.is_en_passant(move):
                captured = index[chess.square(chess.square_file(to), chess.square_rank(move.from_square))]
            else:
                captured = index.get(to, -1)
            if to not in attacked:
                attacked[to] = float(board.is_attacked_by(not turn, to))
            rel = to ^ flip
            slots.append((index[move.from_square], captured))
            action_rows.append([
                float(rel & 7), float(rel >> 3), float(move.promotion - 1 if move.promotion else 0),
                float(board.gives_check(move)), attacked[to],
            ])
        self._view = (fields, ids, rows, slots, action_rows)
        return self._view

    def binary(self) -> bytes:
        if self.result is not None:
            return EMPTY_FRAME
        if self._binary is None:
            fields, ids, rows, slots, action_rows = self.view()
            p, a = len(ids), len(slots)
            body = b"".join([
                struct.pack("<i12f", 0, *fields),
                struct.pack(f"<{p}i", *ids),
                struct.pack(f"<{6 * p}f", *[x for row in rows for x in row]),
                bytes(8 * a),  # action_type and action_id are all 0
                struct.pack(f"<{2 * a}i", *[x for pair in slots for x in pair]),
                struct.pack(f"<{5 * a}f", *[x for row in action_rows for x in row]),
            ])
            self._binary = struct.pack("<7I", MAGIC, 28 + len(body), 2, a, self.to_play, 1, p) + body
        return self._binary

    def json(self) -> dict:
        if self.result is not None:
            return EMPTY_JSON
        fields, ids, rows, slots, action_rows = self.view()
        return {
            "to_play": self.to_play,
            "entities": {"board": {"ids": [0], "fields": [fields]}, "piece": {"ids": ids, "fields": rows}},
            "actions": [
                {"type": "move", "id": 0, "slots": list(pair), "fields": row}
                for pair, row in zip(slots, action_rows)
            ],
        }

    def describe(self) -> str:
        board = self.board
        status = self.reason or ("White" if board.turn else "Black") + " to move"
        last = board.peek().uci() if board.move_stack else "-"
        return (
            f"{board}\n{board.fen()}\nopening: {self.opening}; ply {self.ply}/{self.max_plies}; "
            f"last move {last}; {status}"
        )

    # ---- planning capabilities --------------------------------------------------------------------

    def key(self) -> int:
        """Key of the full state. Chess hides nothing, so this is also the observation key."""
        if self.result is not None:
            return 0
        window = self.keys[-(self.board.halfmove_clock + 1):]
        digest = hashlib.blake2b(digest_size=8)
        digest.update(struct.pack(
            f"<{len(window)}Q6q", *window, self.board.halfmove_clock, self.ply, self.max_plies,
            self.settings["analysis_nodes"], round(self.loss[0]), round(self.loss[1]),
        ))
        return int.from_bytes(digest.digest(), "little") or 1

    def heuristic(self) -> tuple:
        """Each seat's estimated score from material alone (no search)."""
        if self.result is not None:
            return (0.0, 0.0)
        diff = sum(
            VALUE[piece.piece_type] * (1 if piece.color else -1) for piece in self.board.piece_map().values()
        )
        white = 1.0 / (1.0 + math.exp(-0.5 * diff))
        return (white, 1.0 - white)

    # ---- built-in reference bots ------------------------------------------------------------------

    def random_action(self, salt: int = 0) -> int:
        return mix(self.seed, self.ply, self.keys[-1], salt, 0x5EED) % len(self.moves)

    def blunders(self, percent: int) -> bool:
        """Whether a bot that plays `percent` % random moves (setting reference_random_pct) does so here."""
        return mix(self.seed, self.ply, self.keys[-1], 0xB1) % 100 < percent

    def greedy_action(self) -> int:
        """One-ply bot: mate if possible, else win material, avoid attacked squares, prefer checks.
        Ties break by a hash of the seed, so different seeds give different games."""
        board = self.board
        best, best_score = 0, -math.inf
        for i, move in enumerate(self.moves):
            moved = move.promotion or board.piece_type_at(move.from_square)
            score = 0.0
            if board.is_en_passant(move):
                score += 10
            elif board.piece_type_at(move.to_square):
                score += 10 * VALUE[board.piece_type_at(move.to_square)]
            if move.promotion:
                score += 10 * (VALUE[move.promotion] - 1)
            if board.is_attacked_by(not board.turn, move.to_square):
                score -= 10 * VALUE[moved]
            if board.gives_check(move):
                score += 1
                board.push(move)
                if board.is_checkmate():
                    score += 10000
                board.pop()
            score += mix(self.seed, self.ply, i, 0x71E) / 2.0**64
            if score > best_score:
                best, best_score = i, score
        return best
