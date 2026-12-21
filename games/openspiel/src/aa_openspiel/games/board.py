"""Othello and checkers: perfect information, nothing privileged. Squares are entities and a move
points at them, so one network plays both colours: ownership is relative to the acting seat."""

from __future__ import annotations

from .base import GameSpec, action


class Othello(GameSpec):
    openspiel_name = "othello"
    has_reference = True
    can_resample = True
    PASS = 64
    CORNERS = (0, 7, 56, 63)

    def schema_parts(self):
        discs = {"kind": "scale", "scale": 64}
        return {
            "name_lists": {},
            "entity_types": [
                {"name": "table", "capacity": 1, "fields": [
                    {"name": "seat", "kind": "cat", "size": 2, "description": "0 = black, moves first"},
                    {"name": "my_discs", "kind": "float", "norm": discs},
                    {"name": "opponent_discs", "kind": "float", "norm": discs}]},
                {"name": "square", "capacity": 64, "fields": [
                    {"name": "row", "kind": "cat", "size": 8},
                    {"name": "col", "kind": "cat", "size": 8},
                    {"name": "owner", "kind": "cat", "size": 3, "description": "0 empty, 1 acting seat, 2 opponent"}]},
            ],
            "action_fields": [],
            "action_types": [{"name": "place", "slots": [{"name": "square", "target": "square"}]},
                             {"name": "pass", "slots": []}],
            "max_actions": 64,
        }

    @staticmethod
    def board(state) -> list[int]:
        """Owner of each square, row-major: -1 empty, else the player (black `x` is player 0)."""
        rows = str(state).split("\n")[2:10]
        return [{"-": -1, "x": 0, "o": 1}[c] for row in rows for c in row.split()[1:9]]

    def encode(self, state, player):
        board = self.board(state)
        owner = [0 if b < 0 else 1 if b == player else 2 for b in board]
        entities = {
            "table": {"ids": [0], "fields": [[float(player), float(owner.count(1)), float(owner.count(2))]]},
            "square": {"ids": [0] * 64, "fields": [[float(i // 8), float(i % 8), float(o)] for i, o in enumerate(owner)]},
        }
        legal = state.legal_actions()
        return entities, [action("pass") if a == self.PASS else action("place", slots=(a,)) for a in legal], legal

    def reference(self, state, rng):
        """One ply: take a corner, else leave the opponent the fewest moves (ties at random)."""
        best, choice = None, []
        for a in state.legal_actions():
            child = state.child(a)
            score = (a in self.CORNERS, 0 if child.is_terminal() else -len(child.legal_actions()))
            if best is None or score > best:
                best, choice = score, [a]
            elif score == best:
                choice.append(a)
        return rng.choice(choice)

    def resample(self, state, player, rng):
        return state.clone()  # nothing is hidden


class Checkers(GameSpec):
    openspiel_name = "checkers"
    has_reference = True
    can_resample = True
    # Dark squares in the acting seat's own orientation: rank 0 is its back row.
    SQUARES = [(r, c) for r in range(8) for c in range(8) if (r + c) % 2 == 0]
    INDEX = {rc: i for i, rc in enumerate(SQUARES)}
    QUIET_LIMIT = 40  # OpenSpiel draws a game after this many moves without a capture
    PIECES = {".": None, "o": (0, 0), "8": (0, 1), "+": (1, 0), "*": (1, 1)}  # char -> (player, king)

    def __init__(self, params=None):
        super().__init__(params)
        self._start = self.game.new_initial_state()

    def schema_parts(self):
        count = {"kind": "scale", "scale": 12}
        return {
            "name_lists": {},
            "entity_types": [
                {"name": "table", "capacity": 1, "fields": [
                    {"name": "seat", "kind": "cat", "size": 2, "description": "0 moves first"},
                    {"name": "my_men", "kind": "float", "norm": count},
                    {"name": "my_kings", "kind": "float", "norm": count},
                    {"name": "opponent_men", "kind": "float", "norm": count},
                    {"name": "opponent_kings", "kind": "float", "norm": count},
                    {"name": "moves", "kind": "float", "norm": {"kind": "scale", "scale": 100},
                     "description": "moves played so far by both seats"},
                    {"name": "quiet", "kind": "float", "norm": {"kind": "scale", "scale": self.QUIET_LIMIT},
                     "description": "moves since the last capture; the game is drawn at 40"}]},
                {"name": "square", "capacity": 32, "fields": [
                    {"name": "rank", "kind": "cat", "size": 8, "description": "0 = the acting seat's back row"},
                    {"name": "file", "kind": "cat", "size": 8},
                    {"name": "piece", "kind": "cat", "size": 5,
                     "description": "0 empty, 1 own man, 2 own king, 3 opponent man, 4 opponent king"}]},
            ],
            "action_fields": [],
            "action_types": [{"name": "move", "slots": [{"name": "from", "target": "square"},
                                                         {"name": "to", "target": "square"}]}],
            "max_actions": 64,
        }

    @staticmethod
    def own(player: int, rank: int, col: int) -> tuple[int, int]:
        """Absolute (rank, column) -> the same square as `player` sees it (seat 1 turns the board)."""
        return (rank, col) if player == 0 else (7 - rank, 7 - col)

    def quiet(self, state) -> int:
        """Moves since the last capture. A capture is a jump: its squares are two files apart."""
        count = 0
        for a in reversed(state.history()):
            text = self._start.action_to_string(0, a)  # decoding an action does not depend on the state
            if abs(ord(text[0]) - ord(text[2])) == 2:
                break
            count += 1
        return count

    def encode(self, state, player):
        lines = str(state).split("\n")
        pieces = [0] * 32
        counts = [0, 0, 0, 0]
        for r in range(8):
            row = lines[7 - r][1:9]  # the top line is rank 8
            for c in range(8):
                piece = self.PIECES[row[c]]
                if piece is not None:
                    kind = (0 if piece[0] == player else 2) + piece[1]
                    counts[kind] += 1
                    pieces[self.INDEX[self.own(player, r, c)]] = kind + 1
        entities = {
            "table": {"ids": [0], "fields": [[float(player), *map(float, counts), float(state.move_number()),
                                              float(self.quiet(state))]]},
            "square": {"ids": [0] * 32,
                       "fields": [[float(r), float(c), float(p)] for (r, c), p in zip(self.SQUARES, pieces)]},
        }
        legal, actions = state.legal_actions(), []
        for a in legal:
            text = state.action_to_string(player, a)  # such as "a3b4": from, to
            ends = [self.INDEX[self.own(player, int(text[i + 1]) - 1, ord(text[i]) - 97)] for i in (0, 2)]
            actions.append(action("move", slots=tuple(ends)))
        return entities, actions, legal

    @staticmethod
    def material(state, player: int) -> int:
        """Men plus twice the kings, `player`'s minus the opponent's."""
        board = "".join(line[1:9] for line in str(state).split("\n")[:8])
        balance = board.count("o") + 2 * board.count("8") - board.count("+") - 2 * board.count("*")
        return balance if player == 0 else -balance

    def lookahead(self, state, player: int, depth: int) -> float:
        if state.is_terminal():
            return 100.0 * state.returns()[player]
        if depth == 0:
            return float(self.material(state, player))
        values = [self.lookahead(state.child(a), player, depth - 1) for a in state.legal_actions()]
        return max(values) if state.current_player() == player else min(values)

    def reference(self, state, rng):
        """Two plies of minimax on material (a king counts double), ties at random."""
        player, best, choice = state.current_player(), None, []
        for a in state.legal_actions():
            score = self.lookahead(state.child(a), player, 1)
            if best is None or score > best:
                best, choice = score, [a]
            elif score == best:
                choice.append(a)
        return rng.choice(choice)

    def resample(self, state, player, rng):
        return state.clone()
