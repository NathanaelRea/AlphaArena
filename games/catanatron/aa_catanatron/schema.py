"""The AlphaArena schema of the Catanatron adapter (docs/protocol.md section 2).

Everything a frame holds is declared here once; `sim.py` builds its rows in the same order and the
tests check the two against each other.
"""

import json

MAX_PLAYERS = 4
MAX_ACTIONS = 256

RESOURCE_NAMES = ["wood", "brick", "sheep", "wheat", "ore"]
DEVCARD_NAMES = ["knight", "year_of_plenty", "monopoly", "road_building", "victory_point"]
TERRAIN_NAMES = ["desert"] + RESOURCE_NAMES
PROMPT_NAMES = [
    "build_initial_settlement",
    "build_initial_road",
    "play_turn",
    "discard",
    "move_robber",
    "decide_trade",
    "decide_acceptees",
]
MAP_NAMES = ["base", "mini", "tournament"]
BOT_NAMES = ["random", "weighted", "victory_point", "value", "alphabeta"]


def _f(name, scale=None, description=None, **extra):
    field = {"name": name, "kind": "float", "norm": {"kind": "scale", "scale": scale} if scale else "none"}
    if description:
        field["description"] = description
    field.update(extra)
    return field


def _b(name, description=None):
    field = {"name": name, "kind": "bool"}
    if description:
        field["description"] = description
    return field


def _c(name, size=None, names=None, description=None):
    field = {"name": name, "kind": "cat"}
    if names:
        field["names"] = names
    else:
        field["size"] = size
    if description:
        field["description"] = description
    return field


def _r(name, target, description=None):
    field = {"name": name, "kind": "ref", "target": target}
    if description:
        field["description"] = description
    return field


def _hidden(field):
    field["privileged"] = True
    return field


_OWNER = "0 = nobody, 1 = the acting seat, 2 = the next seat in turn order, ..."

ENTITY_TYPES = [
    {
        "name": "game",
        "capacity": 1,
        "fields": [
            _f("players", description="seats in this game (setting)"),
            _f("vps_to_win", 10, "victory points that win the game (setting)"),
            _f("turn", 100, "turns started so far, setup turns included"),
            _c("prompt", names="prompt", description="what the acting seat is asked to decide"),
            _b("my_turn", "the acting seat is the seat whose turn it is"),
            _b("rolled", "the seat whose turn it is has rolled"),
            _f("last_roll", 12, "sum of this turn's dice, 0 before the roll"),
            _f("free_roads", description="roads left to place from a road-building card"),
            _f("offers_left", description="trade offers the seat whose turn it is may still make this turn"),
            _f("dev_deck", 25, "development cards left in the deck"),
            _b("trade_open", "a trade offer is being answered"),
        ],
    },
    {
        "name": "seat",
        "capacity": MAX_PLAYERS,
        "fields": [
            _c("rel", MAX_PLAYERS, description="0 = the acting seat, 1 = next in turn order, ..."),
            _f("points", 10, "public victory points (hidden victory-point cards excluded)"),
            _f("cards", 10, "resource cards in hand (the count is public)"),
            _f("dev_cards", 5, "development cards in hand (the count is public)"),
            _f("knights", 5, "knights played"),
            _f("played_year_of_plenty"),
            _f("played_monopoly"),
            _f("played_road_building"),
            _f("roads_left", 15),
            _f("settlements_left", 5),
            _f("cities_left", 4),
            _f("longest_road", 10, "length of the seat's longest road"),
            _b("has_road", "holds the longest-road award"),
            _b("has_army", "holds the largest-army award"),
            _b("turn", "it is this seat's turn"),
            _b("accepted", "accepted the open trade offer"),
            _f("to_discard", 10, "cards this seat still has to discard"),
            _hidden(_f("actual_points", 10, "victory points including hidden victory-point cards")),
            *[_hidden(_f("hand_" + r, 10)) for r in RESOURCE_NAMES],
            *[_hidden(_f("dev_" + d)) for d in DEVCARD_NAMES],
        ],
    },
    {
        "name": "resource",
        "capacity": 5,
        "names": "resource",
        "fields": [
            _f("held", 10, "cards of this resource the acting seat holds"),
            _f("bank", 19, "cards of this resource in the bank"),
            _f("rate", 4, "cards of it the acting seat pays the bank for one other card"),
            _f("trade_give", description="cards of it the open trade offer gives to whoever accepts"),
            _f("trade_ask", description="cards of it the open trade offer asks for"),
        ],
    },
    {
        "name": "devcard",
        "capacity": 5,
        "names": "devcard",
        "fields": [
            _f("held", description="cards of this kind the acting seat holds"),
            _b("playable", "the acting seat may play one now"),
            _f("played", description="cards of this kind the acting seat has played"),
        ],
    },
    {
        "name": "tile",
        "capacity": 19,
        "names": "terrain",
        "fields": [
            _f("number", 12, "dice sum that makes it produce, 0 for the desert"),
            _f("pips", 5, "ways out of 36 to roll that number"),
            _b("robber"),
        ],
    },
    {
        "name": "node",
        "capacity": 54,
        "fields": [
            _c("owner", MAX_PLAYERS + 1, description=_OWNER),
            _c("building", 3, description="0 none, 1 settlement, 2 city"),
            _c("port", 7, description="0 none, 1 any resource 3:1, 2..6 wood, brick, sheep, wheat, ore 2:1"),
            _f("pips", 15, "sum of the pips of the tiles around it", hint_group="production"),
            _r("tile_a", "tile"),
            _r("tile_b", "tile"),
            _r("tile_c", "tile"),
        ],
    },
    {
        "name": "edge",
        "capacity": 72,
        "fields": [_c("owner", MAX_PLAYERS + 1, description=_OWNER), _r("node_a", "node"), _r("node_b", "node")],
    },
]


def _slot(name, target, optional=False):
    slot = {"name": name, "target": target}
    if optional:
        slot["optional"] = True
    return slot


ACTION_TYPES = [
    {"name": "roll", "slots": []},
    {"name": "end_turn", "slots": []},
    {"name": "build_settlement", "slots": [_slot("node", "node")]},
    {"name": "build_city", "slots": [_slot("node", "node")]},
    {"name": "build_road", "slots": [_slot("edge", "edge")]},
    {"name": "buy_development_card", "slots": []},
    {"name": "play_knight", "slots": []},
    {"name": "play_road_building", "slots": []},
    {"name": "play_monopoly", "slots": [_slot("resource", "resource")]},
    {"name": "play_year_of_plenty", "slots": [_slot("first", "resource"), _slot("second", "resource", True)]},
    {"name": "move_robber", "slots": [_slot("tile", "tile"), _slot("victim", "seat", True)]},
    {"name": "discard", "slots": [_slot("resource", "resource")]},
    {"name": "maritime_trade", "slots": [_slot("give", "resource"), _slot("get", "resource")]},
    {"name": "offer_trade", "slots": [_slot("give", "resource"), _slot("get", "resource")]},
    {"name": "accept_trade", "slots": []},
    {"name": "reject_trade", "slots": []},
    {"name": "confirm_trade", "slots": [_slot("partner", "seat")]},
    {"name": "cancel_trade", "slots": []},
]
ACTION_INDEX = {t["name"]: i for i, t in enumerate(ACTION_TYPES)}
MAX_SLOTS = 2

ACTION_FIELDS = [
    _f("give_count", description="cards given by a bank trade or a trade offer"),
    _f("get_count", description="cards received by a bank trade or a trade offer"),
]

SCALARS = ["points", "turns", "truncated"]

SETTINGS = [
    {"name": "players", "kind": "int", "min": 2, "max": MAX_PLAYERS, "default": 4},
    {"name": "vps_to_win", "kind": "int", "min": 3, "max": 10, "default": 10},
    {"name": "map", "kind": "cat", "values": MAP_NAMES, "default": "base"},
    {"name": "trade_offers", "kind": "int", "min": 0, "max": 4, "default": 2},
    {"name": "turn_limit", "kind": "int", "min": 20, "max": 1000, "default": 1000},
]

CAPABILITIES = ["deterministic_seed", "snapshot_restore", "reference_bot", "json_frames", "describe"]


def build_schema(library_version):
    return {
        "protocol_version": 1,
        "game": "catanatron",
        "game_version": library_version,
        "capabilities": CAPABILITIES,
        "name_lists": {
            "resource": RESOURCE_NAMES,
            "devcard": DEVCARD_NAMES,
            "terrain": TERRAIN_NAMES,
            "prompt": PROMPT_NAMES,
        },
        "entity_types": ENTITY_TYPES,
        "action_fields": ACTION_FIELDS,
        "action_types": ACTION_TYPES,
        "max_actions": MAX_ACTIONS,
        "outcome": {"scalars": [{"name": name} for name in SCALARS]},
        "settings": SETTINGS,
        "players": {"min": 2, "max": MAX_PLAYERS},
    }


def schema_json(library_version):
    return json.dumps(build_schema(library_version), separators=(",", ":"))
