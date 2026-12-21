"""Catanatron games behind AlphaArena's simulator calls (docs/protocol.md section 5).

The rules, the board and the bots are Catanatron's own; this module only
- seats the game by turn order (seat `s` is `state.colors[s]`) and reports whose decision it is,
- turns the library's legal actions into a fixed, sorted action list and adds a bounded menu of
  trade offers (the library accepts any offer, which is not a finite action list),
- encodes each decision from the acting seat's point of view, with everything that seat cannot see
  either left out or marked privileged,
- snapshots the game together with its random stream, and
- asks a Catanatron bot for the acting seat's move without letting it touch the game's random stream.
"""

import json
import random
import struct
from importlib.metadata import version

from catanatron.game import Game
from catanatron.models.enums import DEVELOPMENT_CARDS, RESOURCES, Action, ActionPrompt, ActionType
from catanatron.models.map import BASE_MAP_TEMPLATE, MINI_MAP_TEMPLATE, TOURNAMENT_MAP, CatanMap
from catanatron.models.player import Color, Player, RandomPlayer
from catanatron.players.minimax import AlphaBetaPlayer
from catanatron.players.search import VictoryPointPlayer
from catanatron.players.value import ValueFunctionPlayer
from catanatron.players.weighted_random import WeightedRandomPlayer
from catanatron.state_functions import player_can_play_dev

from . import schema as S

LIBRARY_VERSION = version("catanatron")
SCHEMA_JSON = S.schema_json(LIBRARY_VERSION)

P = S.MAX_PLAYERS
K = len(S.SCALARS)
G = len(S.ACTION_FIELDS)
FIELD_COUNTS = [len(t["fields"]) for t in S.ENTITY_TYPES]
ENTITY_NAMES = [t["name"] for t in S.ENTITY_TYPES]
ACTION_NAMES = [t["name"] for t in S.ACTION_TYPES]
MAGIC = 0x31464141
EMPTY_FRAME = struct.pack("<5I%dI" % len(FIELD_COUNTS), MAGIC, 4 * (5 + len(FIELD_COUNTS)), len(FIELD_COUNTS), 0, 0,
                          *([0] * len(FIELD_COUNTS)))

COLORS = [Color.RED, Color.BLUE, Color.ORANGE, Color.WHITE]
RES_INDEX = {r: i for i, r in enumerate(RESOURCES)}
PROMPT_INDEX = {p: S.PROMPT_NAMES.index(p.value.lower()) for p in ActionPrompt}
PIPS = {2: 1, 3: 2, 4: 3, 5: 4, 6: 5, 8: 5, 9: 4, 10: 3, 11: 2, 12: 1}
BUILDING = {"SETTLEMENT": 1, "CITY": 2}
A = S.ACTION_INDEX
SIMPLE = {
    ActionType.ROLL: A["roll"],
    ActionType.END_TURN: A["end_turn"],
    ActionType.BUY_DEVELOPMENT_CARD: A["buy_development_card"],
    ActionType.PLAY_KNIGHT_CARD: A["play_knight"],
    ActionType.PLAY_ROAD_BUILDING: A["play_road_building"],
    ActionType.ACCEPT_TRADE: A["accept_trade"],
    ActionType.REJECT_TRADE: A["reject_trade"],
    ActionType.CANCEL_TRADE: A["cancel_trade"],
}
# The offers a seat may make on its turn: (cards given, cards asked) of two different resources.
OFFER_SIZES = [(1, 1), (2, 1), (1, 2)]

BOTS = {
    "random": RandomPlayer,
    "weighted": WeightedRandomPlayer,
    "victory_point": VictoryPointPlayer,
    "value": ValueFunctionPlayer,
    "alphabeta": AlphaBetaPlayer,
}
MASK64 = (1 << 64) - 1


class CallError(Exception):
    """Misuse of a call (unknown env id, bad setting): answered with an error response."""


def parse_options(text):
    try:
        options = json.loads(text) if text.strip() else {}
    except ValueError as error:
        raise CallError(f"options are not JSON: {error}")
    if not isinstance(options, dict):
        raise CallError("options must be a JSON object")
    unknown = sorted(set(options) - {"bot", "alphabeta_depth"})
    if unknown:
        raise CallError(f"unknown option {unknown[0]!r} (known: bot, alphabeta_depth)")
    bot = options.get("bot", "value")
    if bot not in BOTS:
        raise CallError(f"option bot must be one of {', '.join(BOTS)}")
    depth = options.get("alphabeta_depth", 2)
    if not isinstance(depth, int) or isinstance(depth, bool) or not 1 <= depth <= 4:
        raise CallError("option alphabeta_depth must be an integer from 1 to 4")
    return bot, depth


def parse_settings(text):
    try:
        given = json.loads(text) if text.strip() else {}
    except ValueError as error:
        raise CallError(f"settings are not JSON: {error}")
    if not isinstance(given, dict):
        raise CallError("settings must be a JSON object")
    declared = {s["name"]: s for s in S.SETTINGS}
    for name in given:
        if name not in declared:
            raise CallError(f"unknown setting {name!r}")
    settings = {}
    for name, spec in declared.items():
        value = given.get(name, spec["default"])
        if spec["kind"] == "cat":
            if value not in spec["values"]:
                raise CallError(f"setting {name} must be one of {', '.join(spec['values'])}")
        else:
            if isinstance(value, float) and value.is_integer():
                value = int(value)
            if not isinstance(value, int) or isinstance(value, bool) or not spec["min"] <= value <= spec["max"]:
                raise CallError(f"setting {name} must be an integer from {spec['min']} to {spec['max']}")
        settings[name] = value
    return settings


class Layout:
    """The fixed part of one game's board: entity order and the rows that never change."""

    def __init__(self, catan_map):
        tiles = sorted(catan_map.land_tiles.items(), key=lambda item: item[1].id)
        self.tile_coords = [coord for coord, _ in tiles]
        self.tile_index = {coord: i for i, coord in enumerate(self.tile_coords)}
        self.tile_ids = [0 if tile.resource is None else 1 + RES_INDEX[tile.resource] for _, tile in tiles]
        self.tile_rows = [(float(tile.number or 0), float(PIPS.get(tile.number, 0))) for _, tile in tiles]
        by_tile_id = {tile.id: i for i, (_, tile) in enumerate(tiles)}

        self.nodes = sorted(catan_map.land_nodes)
        self.node_index = {node: i for i, node in enumerate(self.nodes)}
        port = {}
        for resource, nodes in catan_map.port_nodes.items():
            for node in nodes:
                port[node] = 1 if resource is None else 2 + RES_INDEX[resource]
        self.node_rows = []
        for node in self.nodes:
            around = sorted(by_tile_id[tile.id] for tile in catan_map.adjacent_tiles[node])
            pips = sum(self.tile_rows[i][1] for i in around)
            refs = (around + [-1, -1, -1])[:3]
            self.node_rows.append((float(port.get(node, 0)), pips, float(refs[0]), float(refs[1]), float(refs[2])))

        self.edges = sorted({tuple(sorted(edge)) for _, tile in tiles for edge in tile.edges.values()})
        self.edge_index = {edge: i for i, edge in enumerate(self.edges)}
        self.edge_rows = [(float(self.node_index[a]), float(self.node_index[b])) for a, b in self.edges]


class Saved:
    """Everything a snapshot holds. `game` owns a private copy of the random stream."""

    __slots__ = ("game", "layout", "settings", "seed", "offers_used", "last_roll", "done", "error")


def own_random(game):
    """Copies of a Catanatron game share one random stream; this gives `game` its own."""
    stream = random.Random()
    stream.setstate(game.random.getstate())
    game.random = stream
    game.state.random = stream
    return game


class Env:
    def __init__(self):
        self.game = None
        self.layout = None
        self.settings = None
        self.seed = 0
        self.offers_used = 0
        self.last_roll = 0
        self.done = True
        self.error = ""
        self.actions = []      # (library action, type, slot 0, slot 1, give count, get count)
        self.library = {}      # library action -> index in self.actions

    # ---- lifecycle -------------------------------------------------------------------------------------------

    def reset(self, seed, settings):
        self.seed = seed
        self.settings = settings
        self.offers_used = 0
        self.last_roll = 0
        self.error = ""
        self.done = False
        self.actions = []
        self.library = {}
        try:
            # The board gets a stream of its own so that the map depends on the seed only.
            board_stream = random.Random(seed ^ 0x9E3779B97F4A7C15)
            if settings["map"] == "tournament":
                catan_map = TOURNAMENT_MAP
            else:
                template = MINI_MAP_TEMPLATE if settings["map"] == "mini" else BASE_MAP_TEMPLATE
                catan_map = CatanMap.from_template(template, rng=board_stream)
            players = [Player(color) for color in COLORS[: settings["players"]]]
            self.game = Game(players, seed=seed, vps_to_win=settings["vps_to_win"], catan_map=catan_map)
            self.layout = Layout(catan_map)
            self.refresh()
        except Exception as error:  # a rules failure ends this game only
            self.fail(f"reset: {error!r}")

    def fail(self, message):
        self.error = message
        self.done = True
        self.actions = []
        self.library = {}

    def save(self):
        saved = Saved()
        saved.game = own_random(self.game.copy()) if self.game is not None else None
        saved.layout, saved.settings, saved.seed = self.layout, self.settings, self.seed
        saved.offers_used, saved.last_roll = self.offers_used, self.last_roll
        saved.done, saved.error = self.done, self.error
        return saved

    def load(self, saved):
        self.game = own_random(saved.game.copy()) if saved.game is not None else None
        self.layout, self.settings, self.seed = saved.layout, saved.settings, saved.seed
        self.offers_used, self.last_roll = saved.offers_used, saved.last_roll
        self.done, self.error = saved.done, saved.error
        self.actions = []
        self.library = {}
        if not self.done:
            self.refresh()

    # ---- actions ---------------------------------------------------------------------------------------------

    def seat_of(self, color):
        return self.game.state.color_to_index[color]

    def rel(self, seat):
        state = self.game.state
        return (seat - state.current_player_index) % len(state.colors)

    def encode_action(self, action):
        """(type, slot 0, slot 1, give count, get count) of a library action, for the acting seat."""
        kind, value = action.action_type, action.value
        simple = SIMPLE.get(kind)
        if simple is not None:
            return (simple, -1, -1, 0, 0)
        layout = self.layout
        if kind == ActionType.BUILD_ROAD:
            return (A["build_road"], layout.edge_index[tuple(sorted(value))], -1, 0, 0)
        if kind == ActionType.BUILD_SETTLEMENT:
            return (A["build_settlement"], layout.node_index[value], -1, 0, 0)
        if kind == ActionType.BUILD_CITY:
            return (A["build_city"], layout.node_index[value], -1, 0, 0)
        if kind == ActionType.DISCARD_RESOURCE:
            return (A["discard"], RES_INDEX[value], -1, 0, 0)
        if kind == ActionType.MOVE_ROBBER:
            coordinate, victim = value
            return (A["move_robber"], layout.tile_index[coordinate],
                    -1 if victim is None else self.rel(self.seat_of(victim)), 0, 0)
        if kind == ActionType.MARITIME_TRADE:
            paid = sum(1 for card in value[:-1] if card is not None)
            return (A["maritime_trade"], RES_INDEX[value[0]], RES_INDEX[value[-1]], paid, 1)
        if kind == ActionType.PLAY_MONOPOLY:
            return (A["play_monopoly"], RES_INDEX[value], -1, 0, 0)
        if kind == ActionType.PLAY_YEAR_OF_PLENTY:
            cards = sorted(RES_INDEX[card] for card in value)
            return (A["play_year_of_plenty"], cards[0], cards[1] if len(cards) > 1 else -1, 0, 0)
        if kind == ActionType.CONFIRM_TRADE:
            return (A["confirm_trade"], self.rel(self.seat_of(value[10])), -1, 0, 0)
        raise ValueError(f"unexpected library action {action}")

    def offers(self):
        """The trade offers the acting seat may make now, chosen from public information and its own hand."""
        state = self.game.state
        seat = state.current_player_index
        if (
            state.current_prompt != ActionPrompt.PLAY_TURN
            or state.is_road_building
            or self.offers_used >= self.settings["trade_offers"]
            or not state.player_state[f"P{seat}_HAS_ROLLED"]
        ):
            return []
        hand = [state.player_state[f"P{seat}_{r}_IN_HAND"] for r in RESOURCES]
        # Hand sizes are public: an offer nobody holds enough cards for cannot be accepted.
        largest = max(
            sum(state.player_state[f"P{other}_{r}_IN_HAND"] for r in RESOURCES)
            for other in range(len(state.colors)) if other != seat
        )
        color = state.colors[seat]
        out = []
        for give in range(5):
            for get in range(5):
                if give == get:
                    continue
                for give_n, get_n in OFFER_SIZES:
                    if hand[give] < give_n or largest < get_n:
                        continue
                    value = [0] * 10
                    value[give] = give_n
                    value[5 + get] = get_n
                    out.append((Action(color, ActionType.OFFER_TRADE, tuple(value)), A["offer_trade"], give, get,
                                give_n, get_n))
        return out

    def refresh(self):
        """Rebuilds the action list for the current decision point (sorted, so it does not depend on set order)."""
        game = self.game
        rows = sorted(((self.encode_action(action), action) for action in game.playable_actions),
                      key=lambda row: row[0])
        # Catanatron's bots read this list; give them the same order every time.
        game.playable_actions = [action for _, action in rows]
        self.actions = [(action, *code) for code, action in rows]
        self.library = {action: i for i, (action, *_) in enumerate(self.actions)}
        self.actions.extend(self.offers())
        if not self.actions:
            raise ValueError("no legal action")
        if len(self.actions) > S.MAX_ACTIONS:
            raise ValueError(f"{len(self.actions)} legal actions exceed max_actions {S.MAX_ACTIONS}")

    def skip_forced_answers(self):
        """Answers a trade offer for seats that have no choice.

        Catanatron asks every seat after the first one asked, the proposer included, and a seat that
        cannot pay may only reject. Neither is a decision, so neither becomes a decision point. Nothing
        is revealed: a rejection looks the same whether the seat could not or would not trade.
        """
        game = self.game
        state = game.state
        while state.current_prompt == ActionPrompt.DECIDE_TRADE:
            own_offer = state.current_player_index == state.current_turn_index
            if not own_offer and len(game.playable_actions) > 1:
                return
            game.execute(next(a for a in game.playable_actions if a.action_type == ActionType.REJECT_TRADE))

    def step(self, index):
        """Applies action `index`; returns (done, status, scores, scalars)."""
        zeros = ([0.0] * P, [0.0] * (P * K))
        if self.done:
            if not self.error:
                self.error = "step on a finished game"
            return 1, -1, *zeros
        if not 0 <= index < len(self.actions):
            self.fail(f"invalid action index {index} ({len(self.actions)} legal actions)")
            return 1, -1, *zeros
        try:
            game = self.game
            state = game.state
            action = self.actions[index][0]
            record = game.execute(action)
            kind = action.action_type
            if kind == ActionType.OFFER_TRADE:
                self.offers_used += 1
            elif kind == ActionType.ROLL:
                self.last_roll = sum(record.result)
            elif kind == ActionType.END_TURN:
                self.offers_used = 0
                self.last_roll = 0
            self.skip_forced_answers()
            winner = game.winning_color()
            truncated = winner is None and state.num_turns >= self.settings["turn_limit"]
            if winner is None and not truncated:
                self.refresh()
                return 0, 0, *zeros
            self.done = True
            self.actions = []
            self.library = {}
            scores, scalars = [0.0] * P, [0.0] * (P * K)
            for seat in range(len(state.colors)):
                scalars[seat * K] = float(state.player_state[f"P{seat}_ACTUAL_VICTORY_POINTS"])
                scalars[seat * K + 1] = float(state.num_turns)
                scalars[seat * K + 2] = float(truncated)
            if winner is not None:
                scores[self.seat_of(winner)] = 1.0
            return 1, 0, scores, scalars
        except Exception as error:  # a rules failure ends this game only
            self.fail(f"step: {error!r}")
            return 1, -1, *zeros

    def reference(self, bot):
        """The index of the action Catanatron's `bot` picks for the acting seat, -1 for a finished game."""
        if self.done:
            return -1
        game = self.game
        state = game.state
        if len(game.playable_actions) == 1:
            return self.library[game.playable_actions[0]]
        # The bot draws from a stream of its own, so asking never changes the game's dice.
        real = game.random
        private = random.Random((self.seed * 0x100000001B3 + len(state.action_records)) & MASK64)
        game.random = state.random = private
        try:
            player = bot(state.colors[state.current_player_index])
            choice = player.decide(game, game.playable_actions)
        finally:
            game.random = state.random = real
        return self.library.get(choice, 0)

    # ---- frames ----------------------------------------------------------------------------------------------

    def frame(self):
        """(to_play, [(ids, rows) per entity type], actions) or None for a finished game."""
        if self.done:
            return None
        game = self.game
        state = game.state
        board = state.board
        layout = self.layout
        ps = state.player_state
        n = len(state.colors)
        me = state.current_player_index
        turn = state.current_turn_index
        trade = state.current_trade
        own = f"P{me}_"
        my_color = state.colors[me]

        game_row = (
            float(n),
            float(game.vps_to_win),
            float(state.num_turns),
            float(PROMPT_INDEX[state.current_prompt]),
            float(me == turn),
            float(bool(ps[f"P{turn}_HAS_ROLLED"])),
            float(self.last_roll),
            float(state.free_roads_available),
            float(max(0, self.settings["trade_offers"] - self.offers_used)),
            float(len(state.development_listdeck)),
            float(state.is_resolving_trade),
        )

        seat_rows = []
        for rel in range(n):
            seat = (me + rel) % n
            key = f"P{seat}_"
            hand = [ps[key + r + "_IN_HAND"] for r in RESOURCES]
            devs = [ps[key + d + "_IN_HAND"] for d in DEVELOPMENT_CARDS]
            seat_rows.append((
                float(rel),
                float(ps[key + "VICTORY_POINTS"]),
                float(sum(hand)),
                float(sum(devs)),
                float(ps[key + "PLAYED_KNIGHT"]),
                float(ps[key + "PLAYED_YEAR_OF_PLENTY"]),
                float(ps[key + "PLAYED_MONOPOLY"]),
                float(ps[key + "PLAYED_ROAD_BUILDING"]),
                float(ps[key + "ROADS_AVAILABLE"]),
                float(ps[key + "SETTLEMENTS_AVAILABLE"]),
                float(ps[key + "CITIES_AVAILABLE"]),
                float(ps[key + "LONGEST_ROAD_LENGTH"]),
                float(bool(ps[key + "HAS_ROAD"])),
                float(bool(ps[key + "HAS_ARMY"])),
                float(seat == turn),
                float(bool(state.acceptees[seat])),
                float(state.discard_counts[seat]),
                float(ps[key + "ACTUAL_VICTORY_POINTS"]),
                *map(float, hand),
                *map(float, devs),
            ))

        ports = board.get_player_port_resources(my_color)
        base_rate = 3 if None in ports else 4
        resource_rows = [
            (
                float(ps[own + r + "_IN_HAND"]),
                float(state.resource_freqdeck[i]),
                float(2 if r in ports else base_rate),
                float(trade[i]),
                float(trade[5 + i]),
            )
            for i, r in enumerate(RESOURCES)
        ]
        devcard_rows = [
            (
                float(ps[own + d + "_IN_HAND"]),
                float(d != "VICTORY_POINT" and bool(player_can_play_dev(state, my_color, d))),
                float(ps.get(own + "PLAYED_" + d, 0)),
            )
            for d in DEVELOPMENT_CARDS
        ]

        robber = layout.tile_index[board.robber_coordinate]
        tile_rows = [(number, pips, float(i == robber)) for i, (number, pips) in enumerate(layout.tile_rows)]

        owner = {color: 1.0 + (seat - me) % n for seat, color in enumerate(state.colors)}
        buildings = board.buildings
        node_rows = []
        for node, (port, pips, a, b, c) in zip(layout.nodes, layout.node_rows):
            building = buildings.get(node)
            if building is None:
                node_rows.append((0.0, 0.0, port, pips, a, b, c))
            else:
                node_rows.append((owner[building[0]], float(BUILDING[building[1]]), port, pips, a, b, c))
        roads = board.roads
        edge_rows = [(owner[roads[edge]] if edge in roads else 0.0, a, b)
                     for edge, (a, b) in zip(layout.edges, layout.edge_rows)]

        entities = [
            ([0], [game_row]),
            ([0] * n, seat_rows),
            ([0, 1, 2, 3, 4], resource_rows),
            ([0, 1, 2, 3, 4], devcard_rows),
            (layout.tile_ids, tile_rows),
            ([0] * len(node_rows), node_rows),
            ([0] * len(edge_rows), edge_rows),
        ]
        return me, entities, self.actions

    def frame_bytes(self):
        frame = self.frame()
        if frame is None:
            return EMPTY_FRAME
        to_play, entities, actions = frame
        parts = []
        for ids, rows in entities:
            parts.append(struct.pack("<%di" % len(ids), *ids))
            flat = [value for row in rows for value in row]
            parts.append(struct.pack("<%df" % len(flat), *flat))
        count = len(actions)
        parts.append(struct.pack("<%di" % count, *[a[1] for a in actions]))
        parts.append(bytes(4 * count))  # action ids: no action type has a name list
        parts.append(struct.pack("<%di" % (2 * count), *[slot for a in actions for slot in (a[2], a[3])]))
        parts.append(struct.pack("<%df" % (2 * count), *[float(v) for a in actions for v in (a[4], a[5])]))
        body = b"".join(parts)
        header = struct.pack("<5I%dI" % len(entities), MAGIC, 4 * (5 + len(entities)) + len(body), len(entities),
                             count, to_play, *[len(ids) for ids, _ in entities])
        return header + body

    def frame_json(self):
        frame = self.frame()
        if frame is None:
            return {"to_play": 0, "entities": {}, "actions": []}
        to_play, entities, actions = frame
        return {
            "to_play": to_play,
            "entities": {
                name: {"ids": list(ids), "fields": [list(row) for row in rows]}
                for name, (ids, rows) in zip(ENTITY_NAMES, entities)
            },
            "actions": [
                {"type": ACTION_NAMES[a[1]], "id": 0, "slots": [a[2], a[3]], "fields": [float(a[4]), float(a[5])]}
                for a in actions
            ],
        }

    # ---- text ------------------------------------------------------------------------------------------------

    def action_text(self, entry):
        _, kind, a, b, give_n, get_n = entry
        name = ACTION_NAMES[kind]
        layout = self.layout
        res = S.RESOURCE_NAMES
        if name in ("build_settlement", "build_city"):
            return f"{name} at node {layout.nodes[a]}"
        if name == "build_road":
            return f"build_road on edge {layout.edges[a][0]}-{layout.edges[a][1]}"
        if name in ("play_monopoly", "discard"):
            return f"{name} {res[a]}"
        if name == "play_year_of_plenty":
            return f"play_year_of_plenty {res[a]}" + (f" + {res[b]}" if b >= 0 else "")
        if name == "move_robber":
            return f"move_robber to tile {a}" + (f", steal from the seat {b} after you" if b >= 0 else "")
        if name in ("maritime_trade", "offer_trade"):
            return f"{name}: give {give_n} {res[a]} for {get_n} {res[b]}"
        if name == "confirm_trade":
            return f"confirm_trade with the seat {a} after you"
        return name

    def describe(self):
        if self.game is None:
            return "No game: this env has not been reset."
        state = self.game.state
        ps = state.player_state
        n = len(state.colors)
        me = state.current_player_index
        lines = []
        if self.error:
            lines.append(f"Ended with an error: {self.error}")
        elif self.done:
            winner = self.game.winning_color()
            lines.append("Game over: " + (f"seat {self.seat_of(winner)} won." if winner else "turn limit, no winner."))
        else:
            lines.append(
                f"Turn {state.num_turns}, seat {me} to decide ({state.current_prompt.value.lower()}); "
                f"seat {state.current_turn_index}'s turn, last roll {self.last_roll or '-'}."
            )
        robber = self.layout.tile_index[state.board.robber_coordinate]
        tiles = [
            f"{i}:{S.TERRAIN_NAMES[t]}{int(number) or ''}{'*' if i == robber else ''}"
            for i, (t, (number, _)) in enumerate(zip(self.layout.tile_ids, self.layout.tile_rows))
        ]
        lines.append("Tiles (* robber): " + " ".join(tiles))
        lines.append("Bank: " + ", ".join(f"{name} {count}" for name, count in
                                          zip(S.RESOURCE_NAMES, state.resource_freqdeck))
                     + f"; development cards {len(state.development_listdeck)}")
        for seat, color in enumerate(state.colors):
            key = f"P{seat}_"
            built = state.buildings_by_color[color]
            cards = sum(ps[key + r + "_IN_HAND"] for r in RESOURCES)
            devs = sum(ps[key + d + "_IN_HAND"] for d in DEVELOPMENT_CARDS)
            awards = "".join(text for flag, text in ((ps[key + "HAS_ROAD"], ", longest road"),
                                                     (ps[key + "HAS_ARMY"], ", largest army")) if flag)
            lines.append(
                f"Seat {seat} ({color.value.lower()}): {ps[key + 'VICTORY_POINTS']} public points, {cards} cards, "
                f"{devs} development cards, {ps[key + 'PLAYED_KNIGHT']} knights{awards}; settlements "
                f"{sorted(built['SETTLEMENT'])}, cities {sorted(built['CITY'])}, {len(built['ROAD'])} roads"
            )
        if state.is_resolving_trade:
            trade = state.current_trade
            gives = ", ".join(f"{trade[i]} {S.RESOURCE_NAMES[i]}" for i in range(5) if trade[i])
            asks = ", ".join(f"{trade[5 + i]} {S.RESOURCE_NAMES[i]}" for i in range(5) if trade[5 + i])
            accepted = [seat for seat in range(n) if state.acceptees[seat]]
            lines.append(f"Open offer from seat {state.current_turn_index}: gives {gives} for {asks}; "
                         f"accepted by {accepted or 'nobody yet'}")

        def hand(seat):
            key = f"P{seat}_"
            cards = ", ".join(f"{name} {ps[key + r + '_IN_HAND']}" for name, r in zip(S.RESOURCE_NAMES, RESOURCES))
            devs = ", ".join(f"{name} {ps[key + d + '_IN_HAND']}" for name, d in
                             zip(S.DEVCARD_NAMES, DEVELOPMENT_CARDS) if ps[key + d + "_IN_HAND"])
            return cards + (f"; {devs}" if devs else "")

        if not self.done:
            lines.append(f"Seat {me}'s own cards: {hand(me)}")
            lines.append("Legal actions:")
            lines.extend(f"  {i}: {self.action_text(entry)}" for i, entry in enumerate(self.actions))
        others = [seat for seat in range(n) if self.done or seat != me]
        lines.append("Hidden from the seat to decide: " + " | ".join(f"seat {seat}: {hand(seat)}" for seat in others))
        return "\n".join(lines)


class Sim:
    """One simulator instance: `n_envs` games, addressed by env id."""

    def __init__(self, n_envs, options_text="{}"):
        if not 1 <= n_envs <= 65536:
            raise CallError("n_envs must be from 1 to 65536")
        self.bot_name, depth = parse_options(options_text)
        bot_class = BOTS[self.bot_name]
        if bot_class is AlphaBetaPlayer:
            params = AlphaBetaPlayer.Params(depth=depth)
            self.bot = lambda color: AlphaBetaPlayer(color, params)
        else:
            self.bot = bot_class
        self.envs = [Env() for _ in range(n_envs)]
        self.snapshots = {}
        self.next_handle = 1

    def env(self, env_id):
        if not 0 <= env_id < len(self.envs):
            raise CallError(f"unknown env id {env_id}")
        return self.envs[env_id]

    def reset_many(self, env_ids, seeds, settings_text):
        settings = parse_settings(settings_text)
        envs = [self.env(i) for i in env_ids]
        for env, seed in zip(envs, seeds):
            env.reset(seed, settings)

    def step_many(self, env_ids, actions):
        envs = [self.env(i) for i in env_ids]
        return [env.step(action) for env, action in zip(envs, actions)]

    def encode_frames(self, env_ids):
        envs = [self.env(i) for i in env_ids]
        return struct.pack("<I", len(envs)) + b"".join(env.frame_bytes() for env in envs)

    def encode_json(self, env_ids):
        return json.dumps([self.env(i).frame_json() for i in env_ids], separators=(",", ":"))

    def snapshot_many(self, env_ids):
        handles = []
        for env in [self.env(i) for i in env_ids]:
            self.snapshots[self.next_handle] = env.save()
            handles.append(self.next_handle)
            self.next_handle += 1
        return handles

    def restore_many(self, env_ids, handles):
        envs = [self.env(i) for i in env_ids]
        for handle in handles:
            if handle not in self.snapshots:
                raise CallError(f"unknown snapshot handle {handle}")
        for env, handle in zip(envs, handles):
            env.load(self.snapshots[handle])

    def release_many(self, handles):
        for handle in handles:
            if self.snapshots.pop(handle, None) is None:
                raise CallError(f"unknown snapshot handle {handle}")

    def reference_actions(self, env_ids):
        out = []
        for env in [self.env(i) for i in env_ids]:
            try:
                out.append(env.reference(self.bot))
            except Exception as error:  # a bot failure ends this game only
                env.fail(f"reference bot: {error!r}")
                out.append(-1)
        return out

    def last_error(self, env_id):
        return self.env(env_id).error

    def describe(self, env_id):
        return self.env(env_id).describe()
