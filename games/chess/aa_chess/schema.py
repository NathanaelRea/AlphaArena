"""The Protocol v1 schema of the chess adapter (docs/protocol.md section 2)."""

from __future__ import annotations

import json

from .openings import BOOK_NAMES

GAME_VERSION = "1.0"
PIECES = ["pawn", "knight", "bishop", "rook", "queen", "king"]
PROMOTIONS = ["none", "knight", "bishop", "rook", "queen"]
REFERENCES = ["greedy", "stockfish"]
MAX_ACTIONS = 256  # no legal chess position has more than 218 moves
PLAYERS = 2
SCALARS = ["plies", "checkmate", "draw", "capped", "acpl", "analysed_moves"]

BOARD_FIELDS = [
    {"name": "is_white", "kind": "bool", "description": "the seat to play has the white pieces"},
    {"name": "ply", "kind": "float", "norm": {"kind": "scale", "scale": 100},
     "description": "plies played since the opening position"},
    {"name": "plies_left", "kind": "float", "norm": {"kind": "scale", "scale": 100},
     "description": "plies until the game is adjudicated a draw (setting max_plies)"},
    {"name": "halfmove_clock", "kind": "float", "norm": {"kind": "scale", "scale": 100},
     "description": "plies since the last capture or pawn move; the game is drawn at 100"},
    {"name": "repetitions", "kind": "cat", "size": 3,
     "description": "earlier occurrences of this position; the game is drawn at the third occurrence"},
    {"name": "in_check", "kind": "bool"},
    {"name": "own_castle_k", "kind": "bool", "description": "the seat to play may still castle kingside"},
    {"name": "own_castle_q", "kind": "bool"},
    {"name": "opp_castle_k", "kind": "bool"},
    {"name": "opp_castle_q", "kind": "bool"},
    {"name": "ep_file", "kind": "cat", "size": 9,
     "description": "0 = no en passant capture is legal, else 1 + file of the capture square"},
    {"name": "material", "kind": "float", "norm": {"kind": "scale", "scale": 10}, "hint_group": "material",
     "description": "own minus opponent material in pawns (1, 3, 3, 5, 9)"},
]

PIECE_FIELDS = [
    {"name": "own", "kind": "bool", "description": "belongs to the seat to play"},
    {"name": "file", "kind": "cat", "size": 8, "description": "0 = a-file"},
    {"name": "rank", "kind": "cat", "size": 8, "description": "0 = the back rank of the seat to play"},
    {"name": "attackers", "kind": "float", "norm": "none", "hint_group": "attacks",
     "description": "pieces of the other colour that attack this piece's square"},
    {"name": "defenders", "kind": "float", "norm": "none", "hint_group": "attacks",
     "description": "pieces of the same colour that defend this piece's square"},
    {"name": "mobility", "kind": "float", "norm": {"kind": "scale", "scale": 10}, "hint_group": "attacks",
     "description": "legal moves of this piece (0 for the opponent's pieces)"},
]

ACTION_FIELDS = [
    {"name": "to_file", "kind": "cat", "size": 8},
    {"name": "to_rank", "kind": "cat", "size": 8, "description": "0 = the back rank of the seat to play"},
    {"name": "promotion", "kind": "cat", "names": "promotion"},
    {"name": "gives_check", "kind": "bool", "hint_group": "previews"},
    {"name": "to_attacked", "kind": "bool", "hint_group": "previews",
     "description": "the destination square is attacked by the opponent before the move"},
]

SETTINGS = [
    {"name": "opening", "kind": "cat", "values": BOOK_NAMES, "default": "startpos"},
    {"name": "random_plies", "kind": "int", "min": 0, "max": 16, "default": 0},
    {"name": "max_plies", "kind": "int", "min": 2, "max": 1000, "default": 300},
    {"name": "reference", "kind": "cat", "values": REFERENCES, "default": "greedy"},
    {"name": "reference_nodes", "kind": "int", "min": 1, "max": 100000000, "default": 1000},
    {"name": "reference_random_pct", "kind": "int", "min": 0, "max": 100, "default": 0},
    {"name": "analysis_nodes", "kind": "int", "min": 0, "max": 100000000, "default": 0},
]

SCHEMA = {
    "protocol_version": 1,
    "game": "chess",
    "game_version": GAME_VERSION,
    "capabilities": [
        "deterministic_seed", "snapshot_restore", "reference_bot", "json_frames", "describe",
        "sample_hidden", "state_key", "observation_key", "heuristic_value",
    ],
    "name_lists": {"piece": PIECES, "promotion": PROMOTIONS},
    "players": {"min": PLAYERS, "max": PLAYERS},
    "settings": SETTINGS,
    "entity_types": [
        {"name": "board", "capacity": 1, "fields": BOARD_FIELDS},
        {"name": "piece", "capacity": 32, "names": "piece", "fields": PIECE_FIELDS},
    ],
    "action_fields": ACTION_FIELDS,
    "action_types": [
        {"name": "move", "slots": [
            {"name": "piece", "target": "piece"},
            {"name": "captured", "target": "piece", "optional": True},
        ]},
    ],
    "max_actions": MAX_ACTIONS,
    "outcome": {"scalars": [{"name": name} for name in SCALARS]},
}

SCHEMA_JSON = json.dumps(SCHEMA, separators=(",", ":"))
SETTING_BY_NAME = {setting["name"]: setting for setting in SETTINGS}


def parse_settings(text: str) -> dict:
    """Checked setting values with defaults filled in. Raises ValueError (a call error) on misuse."""
    given = json.loads(text) if text.strip() else {}
    if not isinstance(given, dict):
        raise ValueError("settings must be a JSON object")
    values = {}
    for name, value in given.items():
        if name == "players":
            if value != PLAYERS:
                raise ValueError("chess has exactly 2 players")
            continue
        spec = SETTING_BY_NAME.get(name)
        if spec is None:
            raise ValueError(f"unknown setting {name}")
        if spec["kind"] == "cat":
            if value not in spec["values"]:
                raise ValueError(f"setting {name} must be one of {spec['values']}")
        elif isinstance(value, bool) or not isinstance(value, int) or not spec["min"] <= value <= spec["max"]:
            raise ValueError(f"setting {name} must be an integer in [{spec['min']}, {spec['max']}]")
        values[name] = value
    for spec in SETTINGS:
        values.setdefault(spec["name"], spec["default"])
    return values
