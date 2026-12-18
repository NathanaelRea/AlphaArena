"""Native bounded per-seat public history (#14).

Each seat keeps its own last `history.length` decisions: the public key of the observation it acted
on and a fingerprint of the action it took. A public key hashes every non-privileged value of the
raw simulator frame (to_play, entity ids and public fields, and the legal actions), so two frames
that differ only in privileged (hidden) values have the same key. The model sees the window as the
extra entity type `aa_history` and, per legal action, `aa_repeats`: how often this seat took that
same action from the same public key within the window. A `GameHistory` is a plain value: reset it
at every game reset and copy it alongside a simulator snapshot to restore it.
"""
from std.memory import bitcast
from alphaarena.data import Json, Frame, Entities

comptime HISTORY_GROUP = "public_history"
comptime HISTORY_ENTITY = "aa_history"
comptime REPEAT_FIELD = "aa_repeats"
comptime MAX_LENGTH = 64
comptime _FNV_OFFSET: UInt64 = 0xCBF29CE484222325
comptime _FNV_PRIME: UInt64 = 0x100000001B3


def history_on(cfg: Json) -> Bool:
    """History inputs are on unless `public_history` is in hints.disable_groups.
    """
    return cfg.path("history.enabled").b() and not cfg.path(
        "hints.disable_groups"
    ).contains(HISTORY_GROUP)


@always_inline
def _mix(h: UInt64, value: UInt64) -> UInt64:
    var x = h
    for shift in range(0, 64, 8):
        x ^= (value >> UInt64(shift)) & 0xFF
        x *= _FNV_PRIME
    return x


@always_inline
def _mix_float(h: UInt64, value: Float32) -> UInt64:
    # +0 and -0 compare equal, so give them one key.
    var v = value if value != 0 else Float32(0)
    return _mix(h, UInt64(bitcast[DType.uint32](v)))


struct HistorySpec(Copyable, Movable):
    """The raw simulator layout and the history options for one config."""

    var enabled: Bool
    var length: Int
    var repeats: Bool
    var widths: List[Int]
    var public: List[List[Bool]]
    var action_width: Int
    var action_types: Int

    def __init__(out self, cfg: Json, schema: Json) raises:
        """`schema` is the raw simulator schema (before hints and history)."""
        self.enabled = history_on(cfg)
        self.length = cfg.path("history.length").i(8)
        self.repeats = cfg.path("history.repeat_field").b(True)
        if self.length < 1 or self.length > MAX_LENGTH:
            raise Error(
                String("history.length must be in [1, ", MAX_LENGTH, "]")
            )
        self.widths = []
        self.public = []
        var types = schema["entity_types"]
        for i in range(len(types)):
            if types[i]["name"].s() == HISTORY_ENTITY:
                raise Error(HISTORY_ENTITY + " is a reserved entity name")
            var fields = types[i]["fields"]
            var mask = List[Bool]()
            for j in range(len(fields)):
                mask.append(not fields[j]["privileged"].b())
            self.widths.append(len(fields))
            self.public.append(mask^)
        self.action_width = len(schema["action_fields"])
        for i in range(self.action_width):
            if schema["action_fields"][i]["name"].s() == REPEAT_FIELD:
                raise Error(REPEAT_FIELD + " is a reserved action field name")
        self.action_types = len(schema["action_types"])

    def apply_schema(self, schema: Json) -> Json:
        """Append the history entity type and the repeat action field."""
        if not self.enabled:
            return schema.copy()
        var out = schema.copy()
        var fields = Json.array()
        fields.push(
            _field(
                "age", "float", "decisions ago, 1 = this seat's last decision"
            )
        )
        var kind = _field("action_type", "cat", "type of the action taken")
        kind.set("size", Json(max(1, self.action_types)))
        fields.push(kind)
        fields.push(
            _field(
                "same_key",
                "bool",
                "taken from the observation the seat sees now",
            )
        )
        fields.push(
            _field(
                "revisit", "bool", "its observation was already in the window"
            )
        )
        var age_norm = Json.obj()
        age_norm.set("kind", Json("scale"))
        age_norm.set("scale", Json(Float64(self.length)))
        fields.put(0, _with_norm(fields[0], age_norm))
        var entity = Json.obj()
        entity.set("name", Json(HISTORY_ENTITY))
        entity.set("capacity", Json(self.length))
        entity.set("fields", fields)
        entity.set("hint_group", Json(HISTORY_GROUP))
        var types = out["entity_types"]
        types.push(entity)
        out.set("entity_types", types)
        if self.repeats:
            var af = out["action_fields"]
            if af.kind() != "array":
                af = Json.array()
            af.push(
                _field(
                    REPEAT_FIELD,
                    "float",
                    (
                        "times this seat took this action from this observation"
                        " in the window"
                    ),
                )
            )
            out.set("action_fields", af)
        return out^

    def public_key(self, frame: Frame) -> UInt64:
        """Hash of the public part of the raw frame; extra entities and action columns are ignored.
        """
        var h = _mix(_FNV_OFFSET, UInt64(frame.to_play))
        for t in range(min(len(self.widths), len(frame.entities))):
            ref e = frame.entities[t]
            var width = self.widths[t]
            h = _mix(h, UInt64(len(e.ids)) | (UInt64(t) << 32))
            for row in range(len(e.ids)):
                h = _mix(h, UInt64(e.ids[row]))
                for col in range(width):
                    if self.public[t][col]:
                        h = _mix_float(h, e.fields[row * width + col])
        var moves = self.move_keys(frame)
        h = _mix(h, UInt64(len(moves)))
        for m in moves:
            h = _mix(h, m)
        return h

    def move_keys(self, frame: Frame) -> List[UInt64]:
        """One fingerprint per legal action from its type, id, slots and base action fields.
        """
        var n = len(frame.action_type)
        var keys = List[UInt64](capacity=n)
        var slots = len(frame.action_slots) // n if n else 0
        var width = len(frame.action_fields) // n if n else 0
        var base = min(width, self.action_width)
        for a in range(n):
            var h = _mix(_FNV_OFFSET, UInt64(frame.action_type[a]))
            h = _mix(h, UInt64(frame.action_id[a]))
            for s in range(slots):
                h = _mix(h, UInt64(frame.action_slots[a * slots + s] + 1))
            for c in range(base):
                h = _mix_float(h, frame.action_fields[a * width + c])
            keys.append(h)
        return keys^


def _field(name: String, kind: String, description: String) -> Json:
    var f = Json.obj()
    f.set("name", Json(name))
    f.set("kind", Json(kind))
    f.set("hint_group", Json(HISTORY_GROUP))
    f.set("description", Json(description))
    return f^


def _with_norm(field: Json, norm: Json) -> Json:
    var f = field.copy()
    f.set("norm", norm)
    return f^


@fieldwise_init
struct SeatLog(Copyable, Movable):
    """Oldest first, at most `length` entries."""

    var keys: List[UInt64]
    var moves: List[UInt64]
    var types: List[Int]
    var revisits: List[Bool]


struct GameHistory(Copyable, Movable):
    """Per-seat history of one game. Copy it to snapshot, assign the copy back to restore.
    """

    var length: Int
    var seats: List[SeatLog]

    def __init__(out self, length: Int = 8, players: Int = 1):
        self.length = length
        self.seats = []
        self.reset(players)

    def reset(mut self, players: Int):
        self.seats = []
        for _ in range(max(1, players)):
            self.seats.append(SeatLog([], [], [], []))

    def entries(self, seat: Int) -> Int:
        return len(self.seats[seat].keys) if 0 <= seat < len(self.seats) else 0

    def record(mut self, spec: HistorySpec, frame: Frame, action: Int):
        """Record that `frame.to_play` took legal action index `action` in `frame`.
        """
        var seat = frame.to_play
        if not spec.enabled or action < 0 or action >= len(frame.action_type):
            return
        while seat >= len(self.seats):
            self.seats.append(SeatLog([], [], [], []))
        var key = spec.public_key(frame)
        var moves = spec.move_keys(frame)
        ref log = self.seats[seat]
        var revisit = key in log.keys
        log.keys.append(key)
        log.moves.append(moves[action])
        log.types.append(frame.action_type[action])
        log.revisits.append(revisit)
        while len(log.keys) > self.length:
            _ = log.keys.pop(0)
            _ = log.moves.pop(0)
            _ = log.types.pop(0)
            _ = log.revisits.pop(0)

    def augment(self, spec: HistorySpec, mut frame: Frame):
        """Append the acting seat's window (newest first) and the repeat column.

        Call after any lookahead hints so the history columns come last, as in `apply_schema`.
        """
        if not spec.enabled:
            return
        var seat = frame.to_play
        var key = spec.public_key(frame)
        var entity = Entities()
        var count = self.entries(seat)
        for i in range(count - 1, -1, -1):
            ref log = self.seats[seat]
            entity.ids.append(0)
            entity.fields.append(Float32(count - i))
            entity.fields.append(Float32(log.types[i]))
            entity.fields.append(
                Float32(1) if log.keys[i] == key else Float32(0)
            )
            entity.fields.append(Float32(1) if log.revisits[i] else Float32(0))
        frame.entities.append(entity^)
        if not spec.repeats:
            return
        var n = len(frame.action_type)
        if n == 0:
            return
        var moves = spec.move_keys(frame)
        var width = len(frame.action_fields) // n
        var out = List[Float32](capacity=n * (width + 1))
        for a in range(n):
            for c in range(width):
                out.append(frame.action_fields[a * width + c])
            var repeats = 0
            for i in range(count):
                ref log = self.seats[seat]
                if log.keys[i] == key and log.moves[i] == moves[a]:
                    repeats += 1
            out.append(Float32(repeats))
        frame.action_fields = out^


struct HistoryTracker(Movable):
    """Histories per environment, reset whenever the simulator starts a new game there.

    `generation` is `Sim.generation(env)`, which changes on every reset.
    """

    var spec: HistorySpec
    var games: Dict[Int, GameHistory]
    var generations: Dict[Int, Int]

    def __init__(out self, cfg: Json, schema: Json) raises:
        self.spec = HistorySpec(cfg, schema)
        self.games = Dict[Int, GameHistory]()
        self.generations = Dict[Int, Int]()

    def enabled(self) -> Bool:
        return self.spec.enabled

    def sync(mut self, env: Int, generation: Int, players: Int) raises:
        if self.generations.get(env, -1) != generation:
            self.generations[env] = generation
            self.games[env] = GameHistory(self.spec.length, players)

    def augment(mut self, env: Int, mut frame: Frame) raises:
        if self.spec.enabled and env in self.games:
            self.games[env].augment(self.spec, frame)

    def record(mut self, env: Int, frame: Frame, action: Int) raises:
        if self.spec.enabled and env in self.games:
            self.games[env].record(self.spec, frame, action)

    def snapshot(self, env: Int) raises -> GameHistory:
        return self.games[env].copy() if env in self.games else GameHistory(
            self.spec.length
        )

    def restore(mut self, env: Int, history: GameHistory):
        self.games[env] = history.copy()
