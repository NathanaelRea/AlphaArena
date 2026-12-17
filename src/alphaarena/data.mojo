"""Values shared at the simulator, policy and trajectory boundaries."""
from std.ffi import external_call
from std.os.path import exists as path_exists


struct Json(Copyable, Movable, Sized):
    """Owning copy-on-write view into a serde_json document."""

    var _handle: Int

    def __init__(out self, *, handle: Int):
        self._handle = handle

    def __init__(out self, *, copy: Self):
        self._handle = external_call["aa_json_copy", Int](copy._handle)

    def __deinit__(deinit self):
        external_call["aa_json_free", NoneType](self._handle)

    def __init__(out self):
        self._handle = external_call["aa_json_new", Int](
            Int32(0), 0, Float64(0)
        )

    def __init__(out self, value: Int):
        self._handle = external_call["aa_json_new", Int](
            Int32(3), value, Float64(0)
        )

    def __init__(out self, value: Float64):
        self._handle = external_call["aa_json_new", Int](Int32(4), 0, value)

    def __init__(out self, value: Bool):
        self._handle = external_call["aa_json_new", Int](
            Int32(5), Int(value), Float64(0)
        )

    def __init__(out self, value: String):
        var ok = Int32(0)
        self._handle = external_call["aa_json_read", Int](
            value.unsafe_ptr(), value.byte_length(), Int32(0), Pointer(to=ok)
        )

    @staticmethod
    def obj() -> Self:
        return Self(
            handle=external_call["aa_json_new", Int](Int32(1), 0, Float64(0))
        )

    @staticmethod
    def array() -> Self:
        return Self(
            handle=external_call["aa_json_new", Int](Int32(2), 0, Float64(0))
        )

    @staticmethod
    def parse(text: String, *, toml: Bool = False) raises -> Self:
        var ok = Int32(0)
        var doc = Self(
            handle=external_call["aa_json_read", Int](
                text.unsafe_ptr(),
                text.byte_length(),
                Int32(2 if toml else 1),
                Pointer(to=ok),
            )
        )
        if ok == 0:
            raise Error(doc.s())
        return doc^

    def __getitem__(self, key: String) -> Self:
        return Self(
            handle=external_call["aa_json_get", Int](
                self._handle, key.unsafe_ptr(), key.byte_length()
            )
        )

    def __getitem__(self, index: Int) -> Self:
        return Self(
            handle=external_call["aa_json_at", Int](self._handle, index)
        )

    def path(self, dotted: String) -> Self:
        var node = self.copy()
        for part in dotted.split("."):
            node = node[String(part)]
        return node^

    def __len__(self) -> Int:
        return external_call["aa_json_len", Int](self._handle)

    def has(self, key: String) -> Bool:
        return (
            external_call["aa_json_has", Int32](
                self._handle, key.unsafe_ptr(), key.byte_length()
            )
            != 0
        )

    def keys(self) -> List[String]:
        var keys = Self(handle=external_call["aa_json_keys", Int](self._handle))
        var names = List[String]()
        for i in range(len(keys)):
            names.append(keys[i].s())
        return names^

    def kind(self) -> String:
        var k = external_call["aa_json_kind", Int32](self._handle)
        if k == 1:
            return "object"
        if k == 2:
            return "array"
        if k == 3:
            return "int"
        if k == 4:
            return "float"
        if k == 5:
            return "bool"
        if k == 6:
            return "string"
        return "null"

    def _text(self, mode: Int32) -> String:
        var n = 0
        var p = external_call["aa_json_text", Pointer[UInt8, MutAnyOrigin]](
            self._handle, mode, Pointer(to=n)
        )
        var text = String(unsafe_from_utf8=Span(unsafe_ptr=p, length=n))
        external_call["aa_buffer_free", NoneType](p, n)
        return text^

    def dump(self) -> String:
        return self._text(0)

    def sha256(self) -> String:
        return self._text(2)

    def s(self, fallback: String = "") -> String:
        if external_call["aa_json_kind", Int32](self._handle) == 6:
            return self._text(1)
        return fallback.copy()

    def i(self, fallback: Int = 0) -> Int:
        return external_call["aa_json_i", Int](self._handle, fallback)

    def f(self, fallback: Float64 = 0) -> Float64:
        return external_call["aa_json_f", Float64](self._handle, fallback)

    def b(self, fallback: Bool = False) -> Bool:
        return (
            external_call["aa_json_b", Int32](self._handle, Int32(fallback))
            != 0
        )

    def set(mut self, key: String, value: Self):
        external_call["aa_json_set", NoneType](
            self._handle, key.unsafe_ptr(), key.byte_length(), value._handle
        )

    def put(mut self, index: Int, value: Self):
        external_call["aa_json_put", NoneType](
            self._handle, index, value._handle
        )

    def push(mut self, value: Self):
        self.put(len(self), value)

    def contains(self, value: String) -> Bool:
        for i in range(len(self)):
            if self[i].s() == value:
                return True
        return False


struct Entities(Copyable, Movable):
    var ids: List[Int]
    var fields: List[Float32]

    def __init__(out self):
        self.ids = []
        self.fields = []


struct Frame(Copyable, Movable):
    var to_play: Int
    var entities: List[Entities]
    var action_type: List[Int]
    var action_id: List[Int]
    var action_slots: List[Int]
    var action_fields: List[Float32]

    def __init__(out self):
        self.to_play = 0
        self.entities = []
        self.action_type = []
        self.action_id = []
        self.action_slots = []
        self.action_fields = []


struct Outcome(Copyable, Movable):
    var done: Bool
    var status: Int
    var scores: List[Float32]
    var scalars: List[Float32]
    var error: String

    def __init__(out self):
        self.done = False
        self.status = 0
        self.scores = []
        self.scalars = []
        self.error = ""


struct Rng(Copyable, Movable):
    """SplitMix64 with a separate stream per seeded worker or game."""

    var state: UInt64

    def __init__(out self, seed: Int):
        self.state = UInt64(seed)

    def next(mut self) -> UInt64:
        self.state += 0x9E3779B97F4A7C15
        var z = self.state
        z = (z ^ (z >> 30)) * 0xBF58476D1CE4E5B9
        z = (z ^ (z >> 27)) * 0x94D049BB133111EB
        return z ^ (z >> 31)

    def rand(mut self, n: Int) -> Int:
        return Int(self.next() % UInt64(n))

    def uniform(mut self) -> Float64:
        return Float64(self.next() >> 11) * (1.0 / 9007199254740992.0)


struct Args(Copyable, Movable):
    var pos: List[String]
    var keys: List[String]
    var values: List[String]

    def __init__(out self):
        self.pos = []
        self.keys = []
        self.values = []

    def add(mut self, key: String, value: String):
        self.keys.append(key.copy())
        self.values.append(value.copy())

    def get(self, key: String, fallback: String = "") -> String:
        for i in range(len(self.keys) - 1, -1, -1):
            if self.keys[i] == key:
                return self.values[i].copy()
        return fallback.copy()

    def has(self, key: String) -> Bool:
        return key in self.keys

    def all(self, key: String) -> List[String]:
        var result = List[String]()
        for i in range(len(self.keys)):
            if self.keys[i] == key:
                result.append(self.values[i].copy())
        return result^


def now() -> Float64:
    var tv = Array[Int, 2](fill=0)
    _ = external_call["gettimeofday", Int32](Pointer(to=tv), 0)
    return Float64(tv[0]) + Float64(tv[1]) * 1e-6


def mkdir(path: String) raises:
    if path and not external_call["aa_mkdir", Int32](
        path.unsafe_ptr(), path.byte_length()
    ):
        raise Error("cannot create directory " + path)


def exists(path: String) -> Bool:
    return path_exists(path)


def read_text(path: String) raises -> String:
    with open(path, "r") as f:
        return f.read()


def write_text(path: String, text: String) raises:
    with open(path, "w") as f:
        f.write(text)


def append_text(path: String, text: String) raises:
    with open(path, "a") as f:
        f.write(text)
