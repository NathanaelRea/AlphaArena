"""A simulator instance: env slots, snapshots, per-game error containment, reference bots."""

from __future__ import annotations

import json

from .game import Game
from .schema import parse_settings

OPTIONS = {"stockfish": str, "stockfish_hash_mb": int}


def bot_action(game: Game, bot: dict, stockfish) -> int:
    """The action of a reference bot. `bot` holds reference ("greedy", "stockfish" or, for the match
    tool, "random"), reference_nodes and reference_random_pct; `stockfish()` returns the engine."""
    if bot["reference"] == "random" or game.blunders(bot["reference_random_pct"]):
        return game.random_action()
    if bot["reference"] == "greedy":
        return game.greedy_action()
    return game.moves.index(stockfish().best_move(game.board, bot["reference_nodes"]))


class Sim:
    def __init__(self, n_envs: int, options_json: str = "{}"):
        options = json.loads(options_json) if options_json.strip() else {}
        if not isinstance(options, dict):
            raise ValueError("simulator options must be a JSON object")
        for name, value in options.items():
            if name not in OPTIONS:
                raise ValueError(f"unknown simulator option {name} (known: {sorted(OPTIONS)})")
            if not isinstance(value, OPTIONS[name]) or isinstance(value, bool):
                raise ValueError(f"simulator option {name} must be {OPTIONS[name].__name__}")
        if n_envs <= 0:
            raise ValueError("n_envs must be positive")
        self.options = options
        self.games: list = [None] * n_envs
        self.errors = [""] * n_envs
        self.snapshots: dict = {}
        self.next_handle = 1
        self.engine = None
        self._engine_path = None
        self._settings_cache: dict = {}

    def close(self) -> None:
        if self.engine is not None:
            self.engine.close()
            self.engine = None

    # ---- helpers ----------------------------------------------------------------------------------

    def _check(self, env_ids) -> None:
        for env in env_ids:
            if not 0 <= env < len(self.games):
                raise ValueError(f"unknown env id {env}")

    def _game(self, env: int):
        game = self.games[env]
        return game if game is not None and game.result is None else None

    def _stockfish(self):
        if self.engine is None:
            from .engine import Stockfish, find_stockfish

            path = self._engine_path or find_stockfish(self.options.get("stockfish", ""))
            self.engine = Stockfish(path, self.options.get("stockfish_hash_mb", 16))
        return self.engine

    def _fail(self, env: int, message: str) -> None:
        self.games[env] = None
        self.errors[env] = message

    # ---- protocol calls ---------------------------------------------------------------------------

    def reset_many(self, env_ids, seeds, settings_json: str) -> None:
        self._check(env_ids)
        settings = self._settings_cache.get(settings_json)
        if settings is None:
            settings = parse_settings(settings_json)
            if settings["reference"] == "stockfish" or settings["analysis_nodes"] > 0:
                if self._engine_path is None:
                    from .engine import find_stockfish

                    self._engine_path = find_stockfish(self.options.get("stockfish", ""))
            self._settings_cache[settings_json] = settings
        for env, seed in zip(env_ids, seeds):
            self.errors[env] = ""
            self.games[env] = Game(seed, settings)

    def step_many(self, env_ids, actions):
        """Returns (done, status, scores, scalars) as flat lists."""
        self._check(env_ids)
        done, status, scores, scalars = [], [], [], []
        for env, action in zip(env_ids, actions):
            game = self._game(env)
            try:
                if game is None:
                    raise ValueError("step on an env without a running game")
                if not 0 <= action < len(game.moves):
                    raise ValueError(f"invalid action {action}: the frame has {len(game.moves)} actions")
                nodes = game.settings["analysis_nodes"]
                evaluate = (lambda board, n=nodes: self._stockfish().centipawns(board, n)) if nodes else None
                game.step(action, evaluate)
            except Exception as error:  # a game-level failure ends this game only (protocol P7)
                self._fail(env, f"{type(error).__name__}: {error}")
                done.append(1)
                status.append(-1)
                scores += [0.0, 0.0]
                scalars += [0.0] * 12
                continue
            status.append(0)
            if game.result is None:
                done.append(0)
                scores += [0.0, 0.0]
                scalars += [0.0] * 12
            else:
                done.append(1)
                scores += game.result
                scalars += game.scalars()
        return done, status, scores, scalars

    def encode_frames(self, env_ids) -> bytes:
        self._check(env_ids)
        from .game import EMPTY_FRAME

        frames = [len(env_ids).to_bytes(4, "little")]
        for env in env_ids:
            game = self._game(env)
            frames.append(game.binary() if game else EMPTY_FRAME)
        return b"".join(frames)

    def encode_json(self, env_ids) -> str:
        self._check(env_ids)
        from .game import EMPTY_JSON

        frames = []
        for env in env_ids:
            game = self._game(env)
            frames.append(game.json() if game else EMPTY_JSON)
        return json.dumps(frames, separators=(",", ":"))

    def last_error(self, env: int) -> str:
        if env == -1:
            return ""
        self._check([env])
        return self.errors[env]

    def describe(self, env: int) -> str:
        self._check([env])
        game = self.games[env]
        if game is None:
            return f"no game ({self.errors[env] or 'not reset'})"
        return game.describe()

    def snapshot_many(self, env_ids) -> list:
        self._check(env_ids)
        handles = []
        for env in env_ids:
            game = self.games[env]
            self.snapshots[self.next_handle] = (game.copy() if game else None, self.errors[env])
            handles.append(self.next_handle)
            self.next_handle += 1
        return handles

    def restore_many(self, env_ids, handles) -> None:
        self._check(env_ids)
        for handle in handles:
            if handle not in self.snapshots:
                raise ValueError(f"unknown snapshot handle {handle}")
        for env, handle in zip(env_ids, handles):
            game, error = self.snapshots[handle]
            self.games[env] = game.copy() if game else None
            self.errors[env] = error

    def release_many(self, handles) -> None:
        for handle in handles:
            if self.snapshots.pop(handle, None) is None:
                raise ValueError(f"unknown snapshot handle {handle}")

    def reference_actions(self, env_ids) -> list:
        self._check(env_ids)
        actions = []
        for env in env_ids:
            game = self._game(env)
            if game is None:
                actions.append(-1)
            else:
                actions.append(bot_action(game, game.settings, self._stockfish))
        return actions

    def sample_many(self, env_ids, seeds) -> list:
        """Chess hides nothing from the seat to play: the only world it considers possible is the
        real one, so sampling leaves a running game as it is."""
        self._check(env_ids)
        return [1 if self._game(env) else 0 for env in env_ids]

    def keys(self, env_ids) -> list:
        self._check(env_ids)
        return [game.key() if (game := self._game(env)) else 0 for env in env_ids]

    def heuristic_values(self, env_ids) -> list:
        self._check(env_ids)
        values = []
        for env in env_ids:
            game = self._game(env)
            values += game.heuristic() if game else (0.0, 0.0)
        return values
