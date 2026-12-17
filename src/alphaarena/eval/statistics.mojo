from std.math import sqrt


def wilson(wins: Int, games: Int, z: Float64 = 1.96) -> Tuple[Float64, Float64]:
    if games <= 0:
        return (0.0, 1.0)
    var n = Float64(games)
    var p = Float64(wins) / n
    var zz = z * z
    var d = 1.0 + zz / n
    var c = (p + zz / (2.0 * n)) / d
    var h = z * sqrt(p * (1.0 - p) / n + zz / (4.0 * n * n)) / d
    return (max(0.0, c - h), min(1.0, c + h))


@fieldwise_init
struct Samples(Copyable, Movable):
    var count: Int
    var mean: Float64
    var m2: Float64

    def __init__(out self):
        self.count = 0
        self.mean = 0.0
        self.m2 = 0.0

    def add(mut self, x: Float64):
        self.count += 1
        var delta = x - self.mean
        self.mean += delta / Float64(self.count)
        self.m2 += delta * (x - self.mean)

    def standard_error(self) -> Float64:
        if self.count < 2:
            return Float64(1.0) / Float64(0.0)
        return sqrt(self.m2 / (Float64(self.count) * Float64(self.count - 1)))

    def interval(self, z: Float64 = 1.96) -> Tuple[Float64, Float64]:
        var h = z * self.standard_error()
        return (max(0.0, self.mean - h), min(1.0, self.mean + h))
