"""An AlphaArena simulator (docs/protocol.md section 5) over one OpenSpiel game.

The adapter owns everything a game spec does not: env slots, seeded chance, scores and outcome
scalars, snapshots, error containment, the planning calls and the `probe` setting.
"""

from __future__ import annotations

import json
import random

from .frames import Layout, empty_frame, key64
from .games.base import GameSpec

CAPABILITIES = ["deterministic_seed", "snapshot_restore", "json_frames", "describe", "state_key", "observation_key"]
BOT_STREAM = 0x9E3779B97F4A7C15  # the reference bot's random stream is separate from the game's chance


class CallError(Exception):
    """Misuse of a call (unknown env id, bad setting): an error response, not a game error."""


class Env:
    __slots__ = ("state", "rng", "bot_rng", "error", "probe", "frame", "legal")

    def __init__(self):
        self.state = None      # None: never reset
        self.rng = None        # chance events
        self.bot_rng = None
        self.error = ""
        self.probe = -1        # index of the probed information set, or -1 for a real game
        self.frame = None      # cached current frame and the OpenSpiel action of each frame action
        self.legal = []

    def copy(self) -> "Env":
        other = Env()
        other.state = self.state.clone() if self.state is not None else None
        other.rng, other.bot_rng = _copy_rng(self.rng), _copy_rng(self.bot_rng)
        other.error, other.probe = self.error, self.probe
        return other

    def over(self) -> bool:
        return self.state is None or self.error != "" or self.state.is_terminal()


def _copy_rng(rng):
    if rng is None:
        return None
    copy = random.Random()
    copy.setstate(rng.getstate())
    return copy


class Sim:
    def __init__(self, spec: GameSpec, n_envs: int = 1, options: dict | None = None):
        if n_envs < 1:
            raise CallError("n_envs must be positive")
        self.spec = spec
        spec.options = dict(options or {})
        self.game = spec.game
        self.players = spec.n_players
        self.schema = self._schema()
        self.schema_json = json.dumps(self.schema, separators=(",", ":"))
        self.layout = Layout(self.schema)
        self.scalars = [s["name"] for s in self.schema["outcome"]["scalars"]]
        self.envs = [Env() for _ in range(n_envs)]
        self.snapshots: dict[int, Env] = {}
        self.next_handle = 1
        self.call_error = ""

    # ---- schema -------------------------------------------------------------------------------

    def _schema(self) -> dict:
        spec, parts = self.spec, self.spec.schema_parts()
        capabilities = list(CAPABILITIES)
        if spec.has_reference:
            capabilities.append("reference_bot")
        if spec.can_resample:
            capabilities.append("sample_hidden")
        scalars = [{"name": "return"}]
        settings = []
        if spec.has_infosets:
            scalars += [{"name": "probe_infoset"}, {"name": "probe_action"}]
            settings.append({"name": "probe", "kind": "int", "min": 0, "max": 1, "default": 0})
        schema = {
            "protocol_version": 1,
            "game": spec.name,
            "game_version": spec.version,
            "capabilities": capabilities,
            **parts,
            "outcome": {"scalars": scalars},
            "settings": settings,
        }
        if self.players > 1:
            schema["players"] = {"min": self.players, "max": self.players}
        return schema

    # ---- helpers ------------------------------------------------------------------------------

    def env(self, env_id: int) -> Env:
        if not 0 <= env_id < len(self.envs):
            raise CallError(f"unknown env id {env_id}")
        return self.envs[env_id]

    def _fail(self, env: Env, message: str) -> None:
        env.error, env.frame, env.legal = message, None, []

    def _chance(self, env: Env) -> None:
        """Plays chance events with the env's own random stream until a player is to move."""
        state = env.state
        while state.is_chance_node():
            outcomes = state.chance_outcomes()
            state.apply_action(env.rng.choices([a for a, _ in outcomes], weights=[p for _, p in outcomes])[0])

    def _encode(self, env: Env) -> None:
        """Fills the frame cache; a frame that breaks the schema ends the game with an error."""
        if env.frame is not None:
            return
        if env.over():
            env.frame, env.legal = empty_frame(), []
            return
        try:
            player = env.state.current_player()
            entities, actions, legal = self.spec.encode(env.state, player)
            for a in actions:
                a["slots"] += [-1] * (self.layout.n_slots - len(a["slots"]))
            frame = {"to_play": player, "entities": entities, "actions": actions}
            if not actions or len(actions) != len(legal):
                raise ValueError("a running game needs one frame action per legal action")
            self.layout.check(frame)
            env.frame, env.legal = frame, legal
        except Exception as e:  # noqa: BLE001 - game errors must not cross the boundary
            self._fail(env, f"encode failed: {e}")
            env.frame = empty_frame()

    def frame(self, env_id: int) -> dict:
        env = self.env(env_id)
        self._encode(env)
        return env.frame

    def scores(self, returns: list[float]) -> list[float]:
        """Protocol scores from OpenSpiel returns: the seats with the highest return share 1.
        Alone, a seat wins with a positive return (a blackjack push scores 0)."""
        if self.players == 1:
            return [1.0 if returns[0] > 0 else 0.0]
        best = max(returns)
        winners = [r == best for r in returns]
        return [1.0 / sum(winners) if w else 0.0 for w in winners]

    # ---- calls --------------------------------------------------------------------------------

    def reset_many(self, env_ids, seeds, settings: dict | None = None) -> None:
        settings = dict(settings or {})
        probe = 0
        for name, value in settings.items():
            if name == "probe" and self.spec.has_infosets:
                if value not in (0, 1):
                    raise CallError("probe must be 0 or 1")
                probe = value
            elif name == "players" and value == self.players:
                pass
            else:
                raise CallError(f"unknown setting {name}")
        envs = [self.env(i) for i in env_ids]
        for env, seed in zip(envs, seeds):
            env.rng = random.Random(seed)
            env.bot_rng = random.Random(seed ^ BOT_STREAM)
            env.error, env.frame, env.legal, env.probe = "", None, [], -1
            try:
                if probe:
                    env.probe, env.state = self.probe_state(seed)
                else:
                    env.state = self.game.new_initial_state()
                    self._chance(env)
            except Exception as e:  # noqa: BLE001
                env.state = self.game.new_initial_state()
                self._fail(env, f"reset failed: {e}")

    def probe_state(self, seed: int):
        """Probe games (`probe = 1`) start at one information set and end after one action. Seed
        `s` asks seat `s % players` about its information set number `(s // players) % count`."""
        seat = seed % self.players
        keys = self.spec.infoset_keys(seat)
        index = (seed // self.players) % len(keys)
        return index, self.spec.infosets()[keys[index]][0][0].clone()

    def step_many(self, env_ids, actions):
        """Returns done, status, scores[n][P], scalars[n][P][K]."""
        n, p, k = len(env_ids), self.players, len(self.scalars)
        done, status = [0] * n, [0] * n
        scores = [[0.0] * p for _ in range(n)]
        scalars = [[[0.0] * k for _ in range(p)] for _ in range(n)]
        envs = [self.env(i) for i in env_ids]
        for i, (env, choice) in enumerate(zip(envs, actions)):
            try:
                if env.state is None:
                    raise ValueError("step before reset")
                if env.over():
                    raise ValueError("step on a finished game")
                self._encode(env)
                if env.error:
                    raise ValueError(env.error)
                if not 0 <= choice < len(env.legal):
                    raise ValueError(f"invalid action index {choice}: {len(env.legal)} legal actions")
                picked, seat = env.legal[choice], env.state.current_player()
                env.frame = None
                if env.probe >= 0:
                    env.state = None  # a probe game is over after its one decision
                    done[i] = 1
                    scores[i] = [1.0 / p] * p
                    scalars[i][seat][1:3] = [float(env.probe), float(picked)]
                    continue
                env.state.apply_action(picked)
                self._chance(env)
                if env.state.is_terminal():
                    returns = env.state.returns()
                    done[i] = 1
                    scores[i] = self.scores(returns)
                    for s in range(p):
                        scalars[i][s][0] = float(returns[s])
            except Exception as e:  # noqa: BLE001
                self._fail(env, str(e))
                done[i], status[i] = 1, -1
        return done, status, scores, scalars

    def encode_frames(self, env_ids) -> bytes:
        return self.layout.batch([self.frame(i) for i in env_ids])

    def encode_json(self, env_ids) -> str:
        return json.dumps([self.frame(i) for i in env_ids], separators=(",", ":"))

    def last_error(self, env_id: int) -> str:
        return self.call_error if env_id == -1 else self.env(env_id).error

    def describe(self, env_id: int) -> str:
        env = self.env(env_id)
        if env.state is None:
            return "no game"
        text = self.spec.describe(env.state)
        return f"{text}\nerror: {env.error}" if env.error else text

    def snapshot_many(self, env_ids) -> list[int]:
        handles = []
        for env in [self.env(i) for i in env_ids]:
            self.snapshots[self.next_handle] = env.copy()
            handles.append(self.next_handle)
            self.next_handle += 1
        return handles

    def restore_many(self, env_ids, handles) -> None:
        if any(h not in self.snapshots for h in handles):
            raise CallError("unknown snapshot handle")
        for i in env_ids:
            self.env(i)
        for i, h in zip(env_ids, handles):
            self.envs[i] = self.snapshots[h].copy()

    def release_many(self, handles) -> None:
        for h in handles:
            self.snapshots.pop(h, None)

    def reference_actions(self, env_ids) -> list[int]:
        self._need(self.spec.has_reference, "reference_bot")
        out = []
        for env in [self.env(i) for i in env_ids]:
            self._encode(env)
            if env.over():
                out.append(-1)
            elif env.probe >= 0:
                out.append(0)
            else:
                out.append(env.legal.index(self.spec.reference(env.state, env.bot_rng)))
        return out

    def sample_many(self, env_ids, seeds) -> list[int]:
        """Replaces what the seat to play cannot see (section 5.4). The new world and all later
        chance depend on that seat's knowledge and the seed only."""
        self._need(self.spec.can_resample, "sample_hidden")
        out = []
        for env, seed in zip([self.env(i) for i in env_ids], seeds):
            self._encode(env)
            if env.over() or env.probe >= 0:
                out.append(0)
                continue
            before = self.layout.public_bytes(env.frame)
            player = env.state.current_player()
            try:
                world = self.spec.resample(env.state, player, random.Random(seed))
            except Exception:  # noqa: BLE001 - declining leaves the env as it was
                world = None
            if world is None:
                out.append(0)
                continue
            trial = Env()
            trial.state, trial.rng, trial.bot_rng = world, random.Random(seed ^ 1), random.Random(seed ^ BOT_STREAM)
            self._encode(trial)
            if trial.error or self.layout.public_bytes(trial.frame) != before:
                out.append(0)  # the sampled world would show the seat a different frame
                continue
            env.state, env.rng, env.bot_rng, env.frame, env.legal = world, trial.rng, trial.bot_rng, trial.frame, trial.legal
            out.append(1)
        return out

    def state_keys(self, env_ids) -> list[int]:
        out = []
        for env in [self.env(i) for i in env_ids]:
            out.append(0 if env.over() else key64(f"{env.probe}|{env.state.history_str()}".encode()))
        return out

    def observation_keys(self, env_ids) -> list[int]:
        """A key of the policy-visible frame. The hand-written encoders keep the whole information
        state in the frame, so the frame is what the seat knows."""
        out = []
        for env in [self.env(i) for i in env_ids]:
            self._encode(env)
            out.append(0 if env.over() else key64(self.layout.public_bytes(env.frame)))
        return out

    def _need(self, have: bool, capability: str) -> None:
        if not have:
            raise CallError(f"capability {capability} is not declared")
