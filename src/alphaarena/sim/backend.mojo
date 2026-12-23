from std.ffi import OwnedDLHandle
from alphaarena.data import Frame, Entities, Json, Outcome
from alphaarena.frames import bytes_text, max_slots

# C ABI opaque pointers are passed as address-sized integers.


struct NativeLibrary(Movable):
    var lib: OwnedDLHandle
    var sim: Int

    def __init__(out self, path: String) raises:
        self.lib = OwnedDLHandle(path)
        self.sim = Int(0)

    def __deinit__(deinit self):
        if self.sim != 0:
            try:
                self.lib.get_function("aa_free")(self.sim)
            except:
                pass

    def schema_json(self) raises -> String:
        var call = self.lib.get_function[Int64]("aa_schema")
        var size = call(Int(0), Int64(0))
        if size <= 0:
            raise Error("aa_schema failed")
        var data = List[UInt8](length=Int(size), fill=0)
        if call(data.unsafe_ptr(), size) != size:
            raise Error("aa_schema changed its response size")
        return bytes_text(data)

    def validate_exports(self, schema: Json) raises:
        for name in [
            "aa_schema",
            "aa_new",
            "aa_free",
            "aa_reset_many",
            "aa_step_many",
            "aa_encode_into",
            "aa_encode_frames",
            "aa_last_error",
        ]:
            _ = self.lib.get_function(name)
        var capabilities = schema["capabilities"]
        if capabilities.contains("snapshot_restore"):
            for name in [
                "aa_snapshot_many",
                "aa_restore_many",
                "aa_release_many",
            ]:
                _ = self.lib.get_function(name)
        if capabilities.contains("reference_bot"):
            _ = self.lib.get_function("aa_reference_actions")
        if capabilities.contains("json_frames"):
            _ = self.lib.get_function("aa_encode_json")
        if capabilities.contains("describe"):
            _ = self.lib.get_function("aa_describe")
        # Planning capabilities (protocol section 5.4): only declared ones must be exported.
        if capabilities.contains("sample_hidden"):
            _ = self.lib.get_function("aa_sample_many")
        if capabilities.contains("state_key"):
            _ = self.lib.get_function("aa_state_keys")
        if capabilities.contains("observation_key"):
            _ = self.lib.get_function("aa_observation_keys")
        if capabilities.contains("terminal_proof"):
            _ = self.lib.get_function("aa_proof_many")
        if capabilities.contains("heuristic_value"):
            _ = self.lib.get_function("aa_heuristic_values")

    def open(mut self, n_envs: Int, options: Json) raises:
        var text = options.dump() if options.kind() == "object" else String(
            "{}"
        )
        var cstring = text.as_c_string_span()
        self.sim = self.lib.get_function[Int]("aa_new")(
            Int32(n_envs), cstring.ptr()
        )
        if self.sim == 0:
            raise Error("aa_new failed")

    def checked(self, code: Int32, name: String) raises:
        if code != 0:
            raise Error(
                String(name, " failed: ", self.text_call("aa_last_error", -1))
            )

    def reset(self, env: Int, seed: Int, settings: Json) raises:
        var id = Int32(env)
        var rng = UInt64(seed)
        var text = settings.dump() if settings.kind() == "object" else String(
            "{}"
        )
        var cstring = text.as_c_string_span()
        var code = self.lib.get_function[Int32]("aa_reset_many")(
            self.sim, Int32(1), Pointer(to=id), Pointer(to=rng), cstring.ptr()
        )
        self.checked(code, "aa_reset_many")

    def step(
        self, env: Int, action: Int, players: Int, scalar_count: Int
    ) raises -> Outcome:
        var id = Int32(env)
        var act = Int32(action)
        var done = UInt8(0)
        var status = Int8(0)
        var outcome = Outcome()
        outcome.scores = List[Float32](length=players, fill=0)
        outcome.scalars = List[Float32](length=players * scalar_count, fill=0)
        var code = self.lib.get_function[Int32]("aa_step_many")(
            self.sim,
            Int32(1),
            Pointer(to=id),
            Pointer(to=act),
            Pointer(to=done),
            Pointer(to=status),
            outcome.scores.unsafe_ptr(),
            outcome.scalars.unsafe_ptr(),
        )
        self.checked(code, "aa_step_many")
        outcome.status = Int(status)
        outcome.done = done != 0 or status == -1
        if status == -1:
            outcome.error = self.text_call("aa_last_error", env)
        return outcome^

    def array_call(self, name: String, env: Int) raises -> List[UInt8]:
        var id = Int32(env)
        var call = self.lib.get_function[Int64](name)
        var size = call(self.sim, Int32(1), Pointer(to=id), Int(0), Int64(0))
        if size < 0:
            raise Error(
                String(name, " failed: ", self.text_call("aa_last_error", -1))
            )
        var data = List[UInt8](length=Int(size), fill=0)
        if (
            call(self.sim, Int32(1), Pointer(to=id), data.unsafe_ptr(), size)
            != size
        ):
            raise Error(String(name, " changed its response size"))
        return data^

    def text_call(self, name: String, env: Int) raises -> String:
        var call = self.lib.get_function[Int64](name)
        var size = call(self.sim, Int32(env), Int(0), Int64(0))
        if size < 0:
            raise Error(String(name, " failed"))
        if size == 0:
            return ""
        var data = List[UInt8](length=Int(size), fill=0)
        if call(self.sim, Int32(env), data.unsafe_ptr(), size) != size:
            raise Error(String(name, " changed its response size"))
        return bytes_text(data)

    def reference(self, env: Int) raises -> Int:
        var id = Int32(env)
        var action = Int32(0)
        self.checked(
            self.lib.get_function[Int32]("aa_reference_actions")(
                self.sim, Int32(1), Pointer(to=id), Pointer(to=action)
            ),
            "aa_reference_actions",
        )
        return Int(action)

    def snapshot(self, env: Int) raises -> Int:
        var id = Int32(env)
        var handle = UInt64(0)
        self.checked(
            self.lib.get_function[Int32]("aa_snapshot_many")(
                self.sim, Int32(1), Pointer(to=id), Pointer(to=handle)
            ),
            "aa_snapshot_many",
        )
        return Int(handle)

    def restore(self, env: Int, handle: Int) raises:
        var id = Int32(env)
        var value = UInt64(handle)
        self.checked(
            self.lib.get_function[Int32]("aa_restore_many")(
                self.sim, Int32(1), Pointer(to=id), Pointer(to=value)
            ),
            "aa_restore_many",
        )

    def release(self, handle: Int) raises:
        var value = UInt64(handle)
        self.checked(
            self.lib.get_function[Int32]("aa_release_many")(
                self.sim, Int32(1), Pointer(to=value)
            ),
            "aa_release_many",
        )

    def sample(self, env: Int, seed: Int) raises -> Bool:
        var id = Int32(env)
        var value = UInt64(seed)
        var sampled = UInt8(0)
        self.checked(
            self.lib.get_function[Int32]("aa_sample_many")(
                self.sim,
                Int32(1),
                Pointer(to=id),
                Pointer(to=value),
                Pointer(to=sampled),
            ),
            "aa_sample_many",
        )
        return sampled != 0

    def key(self, name: String, env: Int) raises -> UInt64:
        var id = Int32(env)
        var value = UInt64(0)
        self.checked(
            self.lib.get_function[Int32](name)(
                self.sim, Int32(1), Pointer(to=id), Pointer(to=value)
            ),
            name,
        )
        return value

    def proof(self, env: Int, players: Int) raises -> List[Float32]:
        """Proven per-seat scores, or an empty list when the result is unknown."""
        var id = Int32(env)
        var proven = UInt8(0)
        var scores = List[Float32](length=players, fill=0)
        self.checked(
            self.lib.get_function[Int32]("aa_proof_many")(
                self.sim,
                Int32(1),
                Pointer(to=id),
                Pointer(to=proven),
                scores.unsafe_ptr(),
            ),
            "aa_proof_many",
        )
        if proven == 0:
            return List[Float32]()
        return scores^

    def heuristic(self, env: Int, players: Int) raises -> List[Float32]:
        var id = Int32(env)
        var values = List[Float32](length=players, fill=0)
        self.checked(
            self.lib.get_function[Int32]("aa_heuristic_values")(
                self.sim, Int32(1), Pointer(to=id), values.unsafe_ptr()
            ),
            "aa_heuristic_values",
        )
        return values^

    def reset_many(
        self, ids: List[Int32], seeds: List[UInt64], settings: Json
    ) raises:
        var text = settings.dump() if settings.kind() == "object" else String(
            "{}"
        )
        var cstring = text.as_c_string_span()
        self.checked(
            self.lib.get_function[Int32]("aa_reset_many")(
                self.sim,
                Int32(len(ids)),
                ids.unsafe_ptr(),
                seeds.unsafe_ptr(),
                cstring.ptr(),
            ),
            "aa_reset_many",
        )

    def step_many(
        self, ids: List[Int32], actions: List[Int32], mut output: BatchOutcomes
    ) raises:
        self.checked(
            self.lib.get_function[Int32]("aa_step_many")(
                self.sim,
                Int32(len(ids)),
                ids.unsafe_ptr(),
                actions.unsafe_ptr(),
                output.done.unsafe_ptr(),
                output.status.unsafe_ptr(),
                output.scores.unsafe_ptr(),
                output.scalars.unsafe_ptr(),
            ),
            "aa_step_many",
        )

    def reference_many(self, ids: List[Int32], mut actions: List[Int32]) raises:
        self.checked(
            self.lib.get_function[Int32]("aa_reference_actions")(
                self.sim,
                Int32(len(ids)),
                ids.unsafe_ptr(),
                actions.unsafe_ptr(),
            ),
            "aa_reference_actions",
        )

    def observe_many(self, ids: List[Int32], mut buffers: FrameBuffers) raises:
        # Both C structs contain pointer fields only, in this order.
        var entities = List[Int](capacity=3 * len(buffers.entity_capacity))
        for i in range(len(buffers.entity_capacity)):
            entities.append(Int(buffers.entity_counts[i].unsafe_ptr()))
            entities.append(Int(buffers.entity_ids[i].unsafe_ptr()))
            entities.append(Int(buffers.entity_fields[i].unsafe_ptr()))
        var pointers: List[Int] = [
            Int(buffers.to_play.unsafe_ptr()),
            Int(entities.unsafe_ptr()),
            Int(buffers.action_count.unsafe_ptr()),
            Int(buffers.action_types.unsafe_ptr()),
            Int(buffers.action_ids.unsafe_ptr()),
            Int(buffers.action_slots.unsafe_ptr()),
            Int(buffers.action_fields.unsafe_ptr()),
        ]
        self.checked(
            self.lib.get_function[Int32]("aa_encode_into")(
                self.sim,
                Int32(len(ids)),
                ids.unsafe_ptr(),
                pointers.unsafe_ptr(),
            ),
            "aa_encode_into",
        )
        _ = entities^


struct BatchOutcomes(Movable):
    var done: List[UInt8]
    var status: List[Int8]
    var scores: List[Float32]
    var scalars: List[Float32]
    var players: Int
    var scalar_width: Int

    def __init__(out self, schema: Json, capacity: Int):
        self.players = schema.path("players.max").i(1)
        self.scalar_width = self.players * len(schema.path("outcome.scalars"))
        self.done = List[UInt8](length=capacity, fill=0)
        self.status = List[Int8](length=capacity, fill=0)
        self.scores = List[Float32](length=capacity * self.players, fill=0)
        self.scalars = List[Float32](
            length=capacity * self.scalar_width, fill=0
        )


struct FrameBuffers(Movable):
    var entity_capacity: List[Int]
    var entity_width: List[Int]
    var entity_counts: List[List[Int32]]
    var entity_ids: List[List[Int32]]
    var entity_fields: List[List[Float32]]
    var to_play: List[Int32]
    var action_count: List[Int32]
    var action_types: List[Int32]
    var action_ids: List[Int32]
    var action_slots: List[Int32]
    var action_fields: List[Float32]
    var max_actions: Int
    var slot_width: Int
    var field_width: Int

    def __init__(out self, schema: Json, rows: Int):
        self.entity_capacity = []
        self.entity_width = []
        self.entity_counts = []
        self.entity_ids = []
        self.entity_fields = []
        var types = schema["entity_types"]
        for i in range(len(types)):
            var capacity = types[i]["capacity"].i()
            var width = len(types[i]["fields"])
            self.entity_capacity.append(capacity)
            self.entity_width.append(width)
            self.entity_counts.append(List[Int32](length=rows, fill=0))
            self.entity_ids.append(List[Int32](length=rows * capacity, fill=0))
            self.entity_fields.append(
                List[Float32](length=rows * capacity * width, fill=0)
            )
        self.max_actions = schema["max_actions"].i()
        self.slot_width = max_slots(schema)
        self.field_width = len(schema["action_fields"])
        self.to_play = List[Int32](length=rows, fill=0)
        self.action_count = List[Int32](length=rows, fill=0)
        self.action_types = List[Int32](length=rows * self.max_actions, fill=0)
        self.action_ids = List[Int32](length=rows * self.max_actions, fill=0)
        self.action_slots = List[Int32](
            length=rows * self.max_actions * self.slot_width, fill=0
        )
        self.action_fields = List[Float32](
            length=rows * self.max_actions * self.field_width, fill=0
        )

    def frame(self, row: Int) raises -> Frame:
        var frame = Frame()
        frame.to_play = Int(self.to_play[row])
        for i in range(len(self.entity_capacity)):
            var capacity = self.entity_capacity[i]
            var width = self.entity_width[i]
            var active = Int(self.entity_counts[i][row])
            if active < 0 or active > capacity:
                raise Error("aa_encode_into returned invalid entity count")
            var entity = Entities()
            var start = row * capacity
            entity.ids = List[Int](capacity=active)
            for j in range(active):
                entity.ids.append(Int(self.entity_ids[i][start + j]))
            entity.fields = List[Float32](
                self.entity_fields[i][start * width : (start + active) * width]
            )
            frame.entities.append(entity^)
        var count = Int(self.action_count[row])
        if count < 0 or count > self.max_actions:
            raise Error("aa_encode_into returned invalid action count")
        var base = row * self.max_actions
        frame.action_type = List[Int](capacity=count)
        frame.action_id = List[Int](capacity=count)
        frame.action_slots = List[Int](capacity=count * self.slot_width)
        for i in range(count):
            frame.action_type.append(Int(self.action_types[base + i]))
            frame.action_id.append(Int(self.action_ids[base + i]))
        for i in range(count * self.slot_width):
            frame.action_slots.append(
                Int(self.action_slots[base * self.slot_width + i])
            )
        frame.action_fields = List[Float32](
            self.action_fields[
                base * self.field_width : (base + count) * self.field_width
            ]
        )
        return frame^
