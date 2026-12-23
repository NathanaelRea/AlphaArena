from std.collections import Dict
from alphaarena.schema import validate_schema
from std.memory import bitcast
from .transport import Stream, open_pipe, open_socket, append_bytes, id_payload
from alphaarena.data import Frame, Json, Outcome, now
from alphaarena.frames import (
    decode_frame,
    decode_frames,
    empty_frame,
    word,
    put_word,
    long_word,
    put_long,
    text_bytes,
    bytes_text,
    frame_to_json,
    frame_from_json,
)
from .backend import NativeLibrary, FrameBuffers, BatchOutcomes
from .toy import Duel, schema_json as duel_schema
from .toy_mp import Market, schema_json as market_schema


struct Sim(Movable):
    var schema: Json
    var raw_schema: String
    var timing: Bool
    var backend_seconds: Float64
    var n_envs: Int
    var kind: String
    var backend: String
    var fault: String
    var json_frames: Bool
    var remote: Optional[Stream]
    var native: Optional[NativeLibrary]
    var duels: Dict[Int, Duel]
    var markets: Dict[Int, Market]
    var duel_snapshots: Dict[Int, Duel]
    var market_snapshots: Dict[Int, Market]
    var errors: Dict[Int, String]
    var next_handle: Int
    var reset_count: UInt64
    var snapshot_errors: Dict[Int, String]
    var resets: Dict[Int, Int]
    var frame_rows: Optional[FrameBuffers]
    var outcome_rows: Optional[BatchOutcomes]
    """Native call buffers, reused by single-frame and grouped observations."""

    def __init__(out self, cfg: Json, n_envs: Int) raises:
        if n_envs <= 0 or n_envs > Int(Int32.MAX):
            raise Error("Simulator needs a positive int32 environment count")
        var sim_cfg = cfg["simulator"]
        var kind = sim_cfg["kind"].s()
        var module = sim_cfg["module"].s()
        var options = sim_cfg["options"]
        self.n_envs = n_envs
        self.timing = False
        self.backend_seconds = 0
        self.kind = kind
        self.backend = kind + (
            "+json" if sim_cfg["frames"].s() == "json" else ""
        )
        self.fault = options["fault"].s()
        self.json_frames = sim_cfg["frames"].s() == "json"
        self.native = None
        self.remote = None
        self.duels = Dict[Int, Duel]()
        self.markets = Dict[Int, Market]()
        self.duel_snapshots = Dict[Int, Duel]()
        self.market_snapshots = Dict[Int, Market]()
        self.errors = Dict[Int, String]()
        self.next_handle = 1
        self.reset_count = 0
        self.snapshot_errors = Dict[Int, String]()
        self.resets = Dict[Int, Int]()
        self.frame_rows = None
        self.outcome_rows = None
        if kind == "capi":
            var native = NativeLibrary(sim_cfg["library"].s())
            self.raw_schema = native.schema_json()
            self.schema = Json.parse(self.raw_schema)
            native.validate_exports(self.schema)
            native.open(n_envs, options)
            self.native = native^
        elif kind == "pipe" or kind == "socket":
            var stream = open_pipe(
                sim_cfg["command"], config_path=cfg["_config_path"].s()
            ) if kind == "pipe" else open_socket(
                sim_cfg, cfg["_config_path"].s()
            )
            self.raw_schema = bytes_text(stream.call(1, []))
            self.schema = Json.parse(self.raw_schema)
            var payload = List[UInt8]()
            put_word(payload, UInt32(n_envs))
            append_bytes(
                payload,
                text_bytes(
                    options.dump() if options.kind()
                    == "object" else String("{}")
                ),
            )
            _ = stream.call(2, payload)
            self.remote = stream^
        elif kind == "mojo":
            if module == "toy" or module == "alphaarena.sim.toy":
                self.kind = "toy"
                self.raw_schema = duel_schema()
                self.schema = Json.parse(self.raw_schema)
            elif module == "toy_mp" or module == "alphaarena.sim.toy_mp":
                self.kind = "toy_mp"
                self.raw_schema = market_schema()
                self.schema = Json.parse(self.raw_schema)
            else:
                raise Error(String("Unknown Mojo simulator ", module))
            for key in options.keys():
                if key != "capabilities" and key != "fault":
                    raise Error(String("Unknown toy simulator option ", key))
            if self.fault != "" and self.fault not in [
                "nondeterministic",
                "json_mismatch",
                "snapshot",
                "invalid_frame",
                "no_sample",
            ]:
                if self.kind != "toy_mp" or self.fault not in [
                    "to_play",
                    "final_to_play",
                    "scores",
                ]:
                    raise Error(
                        String("Unknown toy simulator fault ", self.fault)
                    )
            if options.has("capabilities"):
                self.schema.set("capabilities", options["capabilities"])
                self.raw_schema = self.schema.dump()
        else:
            raise Error(String("Unknown simulator kind ", kind))
        validate_schema(self.schema)
        if self.json_frames:
            self.need("json_frames")

    def has(self, capability: String) -> Bool:
        var capabilities = self.schema["capabilities"]
        for i in range(len(capabilities)):
            if capabilities[i].s() == capability:
                return True
        return False

    def need(self, capability: String) raises:
        if not self.has(capability):
            raise Error(String("Simulator lacks capability ", capability))

    def check_env(self, env: Int) raises:
        if env < 0 or env >= self.n_envs:
            raise Error(String("Environment ID out of range: ", env))

    def start_call(self) -> Float64:
        return now() if self.timing else 0.0

    def record_call(mut self, start: Float64):
        if self.timing:
            self.backend_seconds += now() - start

    def generation(self, env: Int) -> Int:
        """Changes on every reset of `env`, so per-game state can follow game boundaries."""
        return self.resets.get(env, 0)

    def reset(mut self, env: Int, seed: Int, settings: Json) raises:
        self.check_env(env)
        self.resets[env] = self.resets.get(env, 0) + 1
        if self.kind == "capi":
            var start = self.start_call()
            self.native.value().reset(env, seed, settings)
            self.record_call(start)
            return
        if self.remote:
            var payload = List[UInt8]()
            put_word(payload, 1)
            put_long(payload, UInt64(seed))
            put_word(payload, UInt32(env))
            append_bytes(
                payload,
                text_bytes(
                    settings.dump() if settings.kind()
                    == "object" else String("{}")
                ),
            )
            var start = self.start_call()
            _ = self.remote.value().call(3, payload)
            self.record_call(start)
            return
        var key = String("difficulty" if self.kind == "toy" else "players")
        for name in settings.keys():
            if name != key:
                raise Error(String("Unknown game setting ", name))
        var value = settings[key]
        if value.kind() != "null" and value.kind() != "int":
            raise Error(String(key, " must be an integer"))
        var actual_seed = UInt64(seed)
        if self.fault == "nondeterministic":
            self.reset_count += 1
            actual_seed ^= self.reset_count
        var start = self.start_call()
        if self.kind == "toy":
            var difficulty = value.i(0)
            if difficulty < 0 or difficulty > 2:
                raise Error("Difficulty must be in [0, 2]")
            self.duels[env] = Duel(actual_seed, difficulty)
        else:
            var players = value.i(3)
            if players < 2 or players > 4:
                raise Error("Players must be in [2, 4]")
            self.markets[env] = Market(actual_seed, players)
        self.errors[env] = ""
        self.record_call(start)

    def frame(mut self, env: Int) raises -> Frame:
        if self.json_frames:
            return frame_from_json(self.schema, self.encode_json(env))
        return self.observe(env)

    def observe(mut self, env: Int) raises -> Frame:
        self.check_env(env)
        if self.native:
            var start = self.start_call()
            if not self.frame_rows:
                self.frame_rows = FrameBuffers(self.schema, 1)
            self.native.value().observe_many(
                [Int32(env)], self.frame_rows.value()
            )
            var frame = self.frame_rows.value().frame(0)
            self.record_call(start)
            return frame^
        return self.binary_frame(env)

    def encode_json(mut self, env: Int) raises -> Json:
        self.check_env(env)
        self.need("json_frames")
        if self.native:
            var start = self.start_call()
            var payload = self.native.value().array_call("aa_encode_json", env)
            self.record_call(start)
            var frames = Json.parse(bytes_text(payload))
            if len(frames) != 1:
                raise Error("Expected one JSON frame")
            return frames[0]
        if self.remote:
            var start = self.start_call()
            var payload = self.remote.value().call(13, id_payload(env))
            self.record_call(start)
            var frames = Json.parse(bytes_text(payload))
            if len(frames) != 1:
                raise Error("Expected one JSON frame")
            return frames[0]
        var frame = self.binary_frame(env)
        if (
            self.fault == "json_mismatch"
            and len(frame.entities) > 0
            and len(frame.entities[0].fields) > 0
        ):
            frame.entities[0].fields[0] += 1
        return frame_to_json(self.schema, frame)

    def binary_frame(mut self, env: Int) raises -> Frame:
        self.check_env(env)
        if self.kind == "capi" or self.remote:
            var start = self.start_call()
            var data = (
                self.remote.value()
                .call(
                    5, id_payload(env)
                ) if self.remote else self.native.value()
                .array_call("aa_encode_frames", env)
            )
            self.record_call(start)
            var offset = 0
            if word(data, offset) != 1:
                raise Error("Expected one frame")
            var frame = decode_frame(self.schema, data, offset)
            if offset != len(data):
                raise Error("Trailing bytes in frame batch")
            return frame^
        if self.kind == "toy" and env in self.duels:
            var start = self.start_call()
            var frame = self.duels[env].frame(self.fault)
            self.record_call(start)
            return frame^
        if self.kind == "toy_mp" and env in self.markets:
            var start = self.start_call()
            var frame = self.markets[env].frame(self.fault)
            self.record_call(start)
            return frame^
        return empty_frame(self.schema)

    def step(mut self, env: Int, var action: Int) raises -> Outcome:
        self.check_env(env)
        if action < Int(Int32.MIN) or action > Int(Int32.MAX):
            action = -1
        var players = self.schema.path("players.max").i(1)
        var scalar_count = len(self.schema.path("outcome.scalars"))
        if self.kind == "capi":
            var start = self.start_call()
            var outcome = self.native.value().step(
                env, action, players, scalar_count
            )
            self.record_call(start)
            return outcome^
        if self.remote:
            var payload = id_payload(env)
            put_word(payload, UInt32(action))
            var start = self.start_call()
            var data = self.remote.value().call(4, payload)
            self.record_call(start)
            var offset = 0
            var outcome = Outcome()
            outcome.done = word(data, offset) != 0
            outcome.status = Int(Int32(word(data, offset)))
            for _ in range(players):
                outcome.scores.append(
                    bitcast[DType.float32](word(data, offset))
                )
            for _ in range(players * scalar_count):
                outcome.scalars.append(
                    bitcast[DType.float32](word(data, offset))
                )
            if offset != len(data):
                raise Error("Trailing bytes in simulator step")
            if outcome.status == -1:
                outcome.done = True
                outcome.error = self.last_error(env)
            return outcome^
        var count = self.toy_action_count(env)
        if action < 0 or action >= count:
            var outcome = Outcome()
            outcome.done = True
            outcome.status = -1
            outcome.scores = List[Float32](length=players, fill=0)
            outcome.scalars = List[Float32](
                length=players * scalar_count, fill=0
            )
            if env not in self.duels and env not in self.markets:
                outcome.error = "step before reset"
            elif count == 0:
                outcome.error = "step on a finished game"
            else:
                outcome.error = String(
                    "invalid action ", action, " (", count, " legal)"
                )
            if env in self.duels:
                self.duels[env].done = True
                self.duels[env].actions.clear()
            if env in self.markets:
                self.markets[env].done = True
                self.markets[env].actions.clear()
            self.errors[env] = outcome.error.copy()
            return outcome^
        var start = self.start_call()
        var outcome: Outcome
        if self.kind == "toy":
            self.duels[env].apply(action)
            outcome = self.duels[env].outcome()
        else:
            self.markets[env].apply(action)
            outcome = self.markets[env].outcome(self.fault)
        self.record_call(start)
        return outcome^

    # ---- grouped calls ---------------------------------------------------------------------------
    # One simulator call for many environments. Each gives what the one-environment call gives for
    # every environment in turn: a shared library or an out-of-process simulator gets one batched
    # request, and the Mojo toys and JSON frames go one environment at a time.

    def check_envs(self, ids: List[Int]) raises:
        """A grouped call names each environment at most once."""
        var seen = List[Bool](length=self.n_envs, fill=False)
        for env in ids:
            self.check_env(env)
            if seen[env]:
                raise Error(
                    String("Environment ID repeated in one call: ", env)
                )
            seen[env] = True

    def native_ids(self, ids: List[Int]) -> List[Int32]:
        var result = List[Int32](capacity=len(ids))
        for env in ids:
            result.append(Int32(env))
        return result^

    def reset_many(
        mut self, ids: List[Int], seeds: List[Int], settings: Json
    ) raises:
        """`reset` for `ids[i]` with `seeds[i]`, all with the same settings."""
        if len(ids) != len(seeds):
            raise Error("Reset IDs and seeds must match")
        self.check_envs(ids)
        if len(ids) == 0:
            return
        if not self.native and not self.remote:
            for i in range(len(ids)):
                self.reset(ids[i], seeds[i], settings)
            return
        for env in ids:
            self.resets[env] = self.resets.get(env, 0) + 1
        if self.native:
            var values = List[UInt64](capacity=len(seeds))
            for seed in seeds:
                values.append(UInt64(seed))
            var start = self.start_call()
            self.native.value().reset_many(
                self.native_ids(ids), values, settings
            )
            self.record_call(start)
            return
        var payload = List[UInt8]()
        put_word(payload, UInt32(len(ids)))
        for seed in seeds:
            put_long(payload, UInt64(seed))
        for env in ids:
            put_word(payload, UInt32(env))
        append_bytes(
            payload,
            text_bytes(
                settings.dump() if settings.kind() == "object" else String("{}")
            ),
        )
        var start = self.start_call()
        _ = self.remote.value().call(3, payload)
        self.record_call(start)

    def frames(mut self, ids: List[Int]) raises -> List[Frame]:
        """`frame` for every environment in `ids`, in that order."""
        self.check_envs(ids)
        var result = List[Frame](capacity=len(ids))
        if len(ids) == 0:
            return result^
        if self.json_frames or (not self.native and not self.remote):
            for env in ids:
                result.append(self.frame(env))
            return result^
        if self.native:
            if not self.frame_rows or len(
                self.frame_rows.value().to_play
            ) < len(ids):
                self.frame_rows = FrameBuffers(self.schema, len(ids))
            var start = self.start_call()
            self.native.value().observe_many(
                self.native_ids(ids), self.frame_rows.value()
            )
            self.record_call(start)
            for row in range(len(ids)):
                result.append(self.frame_rows.value().frame(row))
            return result^
        var payload = List[UInt8]()
        put_word(payload, UInt32(len(ids)))
        for env in ids:
            put_word(payload, UInt32(env))
        var start = self.start_call()
        var data = self.remote.value().call(5, payload)
        self.record_call(start)
        return decode_frames(self.schema, data, len(ids))

    def step_many(
        mut self, ids: List[Int], actions: List[Int]
    ) raises -> List[Outcome]:
        """`step` for `ids[i]` with `actions[i]`. A game that fails ends with status -1 and its
        message, and the other games still step."""
        if len(ids) != len(actions):
            raise Error("Step IDs and actions must match")
        self.check_envs(ids)
        var outcomes = List[Outcome]()
        var n = len(ids)
        if n == 0:
            return outcomes^
        if not self.native and not self.remote:
            for i in range(n):
                outcomes.append(self.step(ids[i], actions[i]))
            return outcomes^
        var players = self.schema.path("players.max").i(1)
        var width = players * len(self.schema.path("outcome.scalars"))
        var chosen = List[Int32](capacity=n)
        for action in actions:
            if action < Int(Int32.MIN) or action > Int(Int32.MAX):
                chosen.append(Int32(-1))
            else:
                chosen.append(Int32(action))
        if self.native:
            if not self.outcome_rows:
                self.outcome_rows = BatchOutcomes(self.schema, self.n_envs)
            var start = self.start_call()
            self.native.value().step_many(
                self.native_ids(ids), chosen, self.outcome_rows.value()
            )
            self.record_call(start)
            ref rows = self.outcome_rows.value()
            for i in range(n):
                var outcome = Outcome()
                outcome.status = Int(rows.status[i])
                outcome.done = rows.done[i] != 0 or outcome.status == -1
                for k in range(players):
                    outcome.scores.append(rows.scores[i * players + k])
                for k in range(width):
                    outcome.scalars.append(rows.scalars[i * width + k])
                outcomes.append(outcome^)
        else:
            var payload = List[UInt8]()
            put_word(payload, UInt32(n))
            for env in ids:
                put_word(payload, UInt32(env))
            for action in chosen:
                put_word(payload, UInt32(action))
            var start = self.start_call()
            var data = self.remote.value().call(4, payload)
            self.record_call(start)
            if len(data) != 4 * n * (2 + players + width):
                raise Error("Simulator step response has the wrong size")
            var offset = 0
            for _ in range(n):
                var outcome = Outcome()
                outcome.done = word(data, offset) != 0
                outcomes.append(outcome^)
            for i in range(n):
                outcomes[i].status = Int(Int32(word(data, offset)))
            for i in range(n):
                for _ in range(players):
                    outcomes[i].scores.append(
                        bitcast[DType.float32](word(data, offset))
                    )
            for i in range(n):
                for _ in range(width):
                    outcomes[i].scalars.append(
                        bitcast[DType.float32](word(data, offset))
                    )
        for i in range(n):
            if outcomes[i].status == -1:
                outcomes[i].done = True
                outcomes[i].error = self.last_error(ids[i])
        return outcomes^

    def toy_action_count(self, env: Int) raises -> Int:
        if self.kind == "toy" and env in self.duels:
            return len(self.duels[env].actions)
        if self.kind == "toy_mp" and env in self.markets:
            return len(self.markets[env].actions)
        return 0

    def reference(mut self, env: Int) raises -> Int:
        self.check_env(env)
        self.need("reference_bot")
        if self.kind == "capi":
            return self.native.value().reference(env)
        if self.remote:
            var data = self.remote.value().call(10, id_payload(env))
            var offset = 0
            return Int(Int32(word(data, offset)))
        if self.toy_action_count(env) == 0:
            return 0
        if self.kind == "toy":
            return self.duels[env].reference()
        return self.markets[env].reference()

    def references(mut self, ids: List[Int]) raises -> List[Int]:
        """Reference actions for a round, in the same order as the requested IDs.
        """
        self.check_envs(ids)
        var result = List[Int](capacity=len(ids))
        if not len(ids):
            return result^
        self.need("reference_bot")
        if self.native:
            var actions = List[Int32](length=len(ids), fill=0)
            self.native.value().reference_many(self.native_ids(ids), actions)
            for action in actions:
                result.append(Int(action))
        elif self.remote:
            var payload = List[UInt8]()
            put_word(payload, UInt32(len(ids)))
            for env in ids:
                put_word(payload, UInt32(env))
            var data = self.remote.value().call(10, payload)
            if len(data) != 4 * len(ids):
                raise Error("Simulator reference response has the wrong size")
            var offset = 0
            for _ in ids:
                result.append(Int(Int32(word(data, offset))))
        else:
            for env in ids:
                result.append(self.reference(env))
        return result^

    def describe(mut self, env: Int) raises -> String:
        self.check_env(env)
        self.need("describe")
        if self.kind == "capi":
            return self.native.value().text_call("aa_describe", env)
        if self.remote:
            return self.remote_text(12, env)
        if env not in self.duels and env not in self.markets:
            return "(not started)"
        var error = self.errors.get(env, "")
        if error != "":
            return String("error: ", error)
        if self.kind == "toy":
            return self.duels[env].describe()
        return self.markets[env].describe()

    def remote_text(self, opcode: Int, env: Int) raises -> String:
        var payload = List[UInt8]()
        put_word(payload, UInt32(env))
        return bytes_text(self.remote.value().call(opcode, payload))

    def last_error(mut self, env: Int) raises -> String:
        if self.kind == "capi":
            return self.native.value().text_call("aa_last_error", env)
        if self.remote:
            return self.remote_text(11, env)
        self.check_env(env)
        return self.errors.get(env, "")

    def snapshot(mut self, env: Int) raises -> Int:
        self.check_env(env)
        self.need("snapshot_restore")
        if self.kind == "capi":
            return self.native.value().snapshot(env)
        if self.remote:
            var data = self.remote.value().call(7, id_payload(env))
            var offset = 0
            if word(data, offset) != 1:
                raise Error("Expected one simulator snapshot")
            return Int(long_word(data, offset))
        var handle = self.next_handle
        self.next_handle += 1
        self.snapshot_errors[handle] = self.errors.get(env, "")
        if self.kind == "toy":
            self.duel_snapshots[handle] = self.duels[env].copy()
        else:
            self.market_snapshots[handle] = self.markets[env].copy()
        return handle

    def restore(mut self, env: Int, handle: Int) raises:
        self.check_env(env)
        self.need("snapshot_restore")
        if self.kind == "capi":
            self.native.value().restore(env, handle)
            return
        if self.remote:
            var payload = List[UInt8]()
            put_word(payload, 1)
            put_long(payload, UInt64(handle))
            put_word(payload, UInt32(env))
            _ = self.remote.value().call(8, payload)
            return
        if self.kind == "toy":
            var game = self.duel_snapshots[handle].copy()
            if self.fault == "snapshot" and env in self.duels:
                game.rng = self.duels[env].rng
            self.duels[env] = game^
        else:
            var game = self.market_snapshots[handle].copy()
            if self.fault == "snapshot" and env in self.markets:
                game.rng = self.markets[env].rng
            self.markets[env] = game^
        self.errors[env] = self.snapshot_errors[handle].copy()

    def release(mut self, handle: Int) raises:
        self.need("snapshot_restore")
        if self.kind == "capi":
            self.native.value().release(handle)
        elif self.remote:
            var payload = List[UInt8]()
            put_word(payload, 1)
            put_long(payload, UInt64(handle))
            _ = self.remote.value().call(9, payload)
        elif self.kind == "toy":
            _ = self.duel_snapshots.pop(handle)
            _ = self.snapshot_errors.pop(handle)
        else:
            _ = self.market_snapshots.pop(handle)
            _ = self.snapshot_errors.pop(handle)

    # ---- planning capabilities (docs/protocol.md section 5.4) ------------------------------------
    # Each raises when the schema does not declare the capability: an older simulator is never asked.

    def sample(mut self, env: Int, seed: Int) raises -> Bool:
        """Replace the game in `env` with a world its acting seat cannot tell from it, drawn with
        `seed`. False means the simulator declined and `env` is untouched: the caller has no sampled
        world and must not go on as if it had one."""
        self.check_env(env)
        self.need("sample_hidden")
        if self.kind == "capi":
            return self.native.value().sample(env, seed)
        if self.remote:
            var payload = List[UInt8]()
            put_word(payload, 1)
            put_long(payload, UInt64(seed))
            put_word(payload, UInt32(env))
            var data = self.remote.value().call(15, payload)
            var offset = 0
            return word(data, offset) != 0
        # Fault `no_sample`: a simulator that declines every sample (it must change nothing).
        if self.toy_action_count(env) == 0 or self.fault == "no_sample":
            return False
        if self.kind == "toy":
            self.duels[env].resample(UInt64(seed))
            return True
        return self.markets[env].resample(UInt64(seed))

    def planning_key(mut self, env: Int, observation: Bool) raises -> UInt64:
        self.check_env(env)
        self.need("observation_key" if observation else "state_key")
        if self.kind == "capi":
            return self.native.value().key(
                "aa_observation_keys" if observation else "aa_state_keys", env
            )
        if self.remote:
            var data = self.remote.value().call(
                17 if observation else 16, id_payload(env)
            )
            var offset = 0
            if word(data, offset) != 1:
                raise Error("Expected one simulator key")
            return long_word(data, offset)
        if self.toy_action_count(env) == 0:
            return 0
        if self.kind == "toy":
            return self.duels[env].key(observation)
        return self.markets[env].key(observation)

    def state_key(mut self, env: Int) raises -> UInt64:
        """A hash of the full state of `env`, hidden parts included (0 when it is not running)."""
        return self.planning_key(env, False)

    def observation_key(mut self, env: Int) raises -> UInt64:
        """A hash of what the acting seat of `env` knows (0 when it is not running)."""
        return self.planning_key(env, True)

    def proof(mut self, env: Int) raises -> List[Float32]:
        """Per-seat final scores when they are already certain from what the acting seat knows,
        otherwise an empty list: unknown, which is not a loss."""
        self.check_env(env)
        self.need("terminal_proof")
        var players = self.schema.path("players.max").i(1)
        if self.kind == "capi":
            return self.native.value().proof(env, players)
        if self.remote:
            var data = self.remote.value().call(18, id_payload(env))
            var offset = 0
            var scores = List[Float32]()
            if word(data, offset) == 0:
                return scores^
            for _ in range(players):
                scores.append(bitcast[DType.float32](word(data, offset)))
            return scores^
        if self.kind == "toy" and self.toy_action_count(env) > 0:
            return self.duels[env].proof()
        return List[Float32]()

    def heuristic(mut self, env: Int) raises -> List[Float32]:
        """Each seat's estimated final score in [0, 1], from what the acting seat knows."""
        self.check_env(env)
        self.need("heuristic_value")
        var players = self.schema.path("players.max").i(1)
        if self.kind == "capi":
            return self.native.value().heuristic(env, players)
        if self.remote:
            var data = self.remote.value().call(19, id_payload(env))
            var offset = 0
            var values = List[Float32]()
            for _ in range(players):
                values.append(bitcast[DType.float32](word(data, offset)))
            return values^
        if self.toy_action_count(env) == 0:
            return List[Float32](length=players, fill=0)
        if self.kind == "toy":
            return self.duels[env].heuristic()
        return self.markets[env].heuristic()


struct Reset(Movable):
    """The games of one round that start with the same settings, for one grouped reset.
    """

    var settings: Json
    var text: String
    var ids: List[Int]
    var seeds: List[Int]

    def __init__(out self, settings: Json, text: String):
        self.settings = settings.copy()
        self.text = text.copy()
        self.ids = []
        self.seeds = []


struct Resets(Movable):
    """Collect environments that can share a reset call within one round."""

    var groups: List[Reset]

    def __init__(out self):
        self.groups = []

    def add(mut self, env: Int, seed: Int, settings: Json):
        var text = settings.dump()
        var group = 0
        while group < len(self.groups) and self.groups[group].text != text:
            group += 1
        if group == len(self.groups):
            self.groups.append(Reset(settings, text))
        self.groups[group].ids.append(env)
        self.groups[group].seeds.append(seed)

    def apply(mut self, mut sim: Sim) raises:
        for i in range(len(self.groups)):
            ref group = self.groups[i]
            sim.reset_many(group.ids, group.seeds, group.settings)
        self.groups.clear()
