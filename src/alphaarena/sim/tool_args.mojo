"""Shared command line and table formatting for the native game tools."""
from std.sys import argv, exit
from alphaarena.config import load_config
from alphaarena.data import Json


struct Cli(Movable):
    var keys: List[String]
    var values: List[List[String]]

    def __init__(out self, usage: String, allowed: List[String]) raises:
        self.keys = []
        self.values = []
        var args = argv()
        for i in range(1, len(args)):
            var arg = String(args[i])
            if arg == "-h" or arg == "--help":
                print(usage)
                exit(0)
            if arg.startswith("--"):
                if arg not in allowed:
                    fail(usage, String("unknown option ", arg))
                self.keys.append(arg)
                self.values.append(List[String]())
            elif len(self.keys):
                self.values[len(self.values) - 1].append(arg)
            else:
                fail(usage, String("unexpected argument ", arg))

    def config(self, config: String) raises -> Json:
        var overrides = self.all("--set")
        if self.has("--threads"):
            var threads = self.int("--threads", 0)
            if threads < 1 or threads > 256:
                raise Error("--threads must be between 1 and 256")
            overrides.append(String("simulator.options.threads=", threads))
        var cfg = load_config(self.get("--config", config), overrides)
        if (
            cfg.path("simulator.kind").s() == "mojo"
            and self.int("--threads", 1) != 1
        ):
            raise Error("--threads greater than one needs a Rust simulator")
        return cfg^

    def has(self, key: String) -> Bool:
        return key in self.keys

    def all(self, key: String) -> List[String]:
        var out = List[String]()
        for i in range(len(self.keys)):
            if self.keys[i] == key:
                for value in self.values[i]:
                    out.append(value)
        return out^

    def get(self, key: String, fallback: String) -> String:
        var values = self.all(key)
        return values[len(values) - 1] if len(values) else fallback

    def int(self, key: String, fallback: Int) raises -> Int:
        return Int(self.get(key, String(fallback)))

    def ints(self, key: String, fallback: List[Int]) raises -> List[Int]:
        var values = self.all(key)
        if not len(values):
            return fallback.copy()
        var out = List[Int]()
        for value in values:
            out.append(Int(value))
        return out^


def fail(usage: String, message: String):
    print(usage)
    print(String("error: ", message))
    exit(2)


def fixed(x: Float64, digits: Int) -> String:
    var scale = 1
    for _ in range(digits):
        scale *= 10
    var n = Int(abs(x) * Float64(scale) + 0.5)
    var text = String(n // scale)
    if digits > 0:
        var frac = String(n % scale)
        while frac.byte_length() < digits:
            frac = "0" + frac
        text += "." + frac
    return ("-" + text) if x < 0 and n != 0 else text


def pad(text: String, width: Int, left: Bool = False) -> String:
    var fill = String()
    for _ in range(width - text.byte_length()):
        fill += " "
    return text + fill if left else fill + text
