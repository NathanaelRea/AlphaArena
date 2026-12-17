from .gpu import GpuWorkspace
from std.math import exp, sqrt, erf
from std.sys import simd_width_of

comptime Vec = List[Float32]
comptime lanes = simd_width_of[DType.float32]()
comptime op_constant = 0
comptime op_parameter = 1
comptime op_add = 2
comptime op_scale = 3
comptime op_multiply = 4
comptime op_join = 5
comptime op_select = 6
comptime op_linear = 7
comptime op_activation = 8
comptime op_normalize = 9
comptime op_norm_affine = 10
comptime op_gather = 14
comptime op_attention = 15
comptime op_gpu_linear = 16


def row_dot(a: Vec, a_offset: Int, b: Vec, b_offset: Int, n: Int) -> Float32:
    var av = a.unsafe_ptr()
    var bv = b.unsafe_ptr()
    var block = n // lanes * lanes
    var sums = SIMD[DType.float32, lanes](0)
    for j in range(0, block, lanes):
        sums += av.unsafe_load[width=lanes](a_offset + j) * bv.unsafe_load[
            width=lanes
        ](b_offset + j)
    var total = sums.reduce_add()
    for j in range(block, n):
        total += av[unsafe_offset=a_offset + j] * bv[unsafe_offset=b_offset + j]
    return total


def zeros(n: Int) -> Vec:
    return List[Float32](length=n, fill=0)


@fieldwise_init
struct Parameter(Copyable, Movable):
    var name: String
    var value: Vec
    var grad: Vec
    var first: Vec
    var second: Vec


@fieldwise_init
struct Node(Copyable, Movable):
    var value: Vec
    var grad: Vec
    var op: Int
    var a: Int
    var b: Int
    var c: Int
    var scale: Float32


struct Tape(Movable):
    var nodes: List[Node]
    var training: Bool
    var dropout: Bool
    var indices: List[Int]

    def __init__(out self, training: Bool, dropout: Bool = False):
        self.nodes = []
        self.indices = []
        self.training = training
        self.dropout = dropout

    def push(
        mut self,
        var value: Vec,
        op: Int = op_constant,
        a: Int = -1,
        b: Int = -1,
        c: Int = -1,
        scale: Float32 = 1,
    ) -> Int:
        var g = zeros(len(value)) if self.training else Vec()
        self.nodes.append(Node(value^, g^, op, a, b, c, scale))
        return len(self.nodes) - 1

    def weight(mut self, params: List[Parameter], p: Int) -> Int:
        return self.push(params[p].value.copy(), op_parameter, p)

    def plus(mut self, a: Int, b: Int) -> Int:
        var output = zeros(len(self.nodes[a].value))
        for i in range(len(output)):
            output[i] = self.nodes[a].value[i] + self.nodes[b].value[i]
        return self.push(output^, op_add, a, b)

    def scaled(mut self, a: Int, scale: Float32) -> Int:
        var output = zeros(len(self.nodes[a].value))
        for i in range(len(output)):
            output[i] = self.nodes[a].value[i] * scale
        return self.push(output^, op_scale, a, scale=scale)

    def times(mut self, a: Int, b: Int) -> Int:
        var output = zeros(len(self.nodes[a].value))
        for i in range(len(output)):
            output[i] = self.nodes[a].value[i] * self.nodes[b].value[i]
        return self.push(output^, op_multiply, a, b)

    def concat(mut self, a: Int, b: Int) -> Int:
        var output = self.nodes[a].value.copy()
        for i in range(len(self.nodes[b].value)):
            output.append(self.nodes[b].value[i])
        return self.push(output^, op_join, a, b)

    def slice(mut self, a: Int, start: Int, n: Int) -> Int:
        var output = zeros(n)
        for i in range(n):
            output[i] = self.nodes[a].value[start + i]
        return self.push(output^, op_select, a, start)

    def dense(
        mut self, params: List[Parameter], x: Int, w: Int, bias: Int = -1
    ) -> Int:
        var cols = len(self.nodes[x].value)
        var rows = len(params[w].value) // cols
        var output = zeros(rows)
        for i in range(rows):
            var offset: Float32 = 0 if bias < 0 else params[bias].value[i]
            output[i] = offset + row_dot(
                params[w].value, i * cols, self.nodes[x].value, 0, cols
            )
        return self.push(output^, op_linear, x, w, bias)

    def dense_batch(
        mut self,
        mut gpu: Optional[GpuWorkspace],
        params: List[Parameter],
        xs: List[Int],
        w: Int,
        bias: Int,
    ) raises -> List[Int]:
        var result = List[Int]()
        if len(xs) == 0:
            return result^
        if not gpu:
            for i in range(len(xs)):
                result.append(self.dense(params, xs[i], w, bias))
            return result^
        var cols = len(self.nodes[xs[0]].value)
        var rows = len(params[w].value) // cols
        var x = self.pack(xs)
        var b = zeros(rows) if bias < 0 else params[bias].value.copy()
        var y = gpu.value().dense(self.nodes[x].value, params[w].value, b, cols)
        var output = self.push(y^, op_gpu_linear, x, w, bias, Float32(cols))
        for i in range(len(xs)):
            result.append(self.slice(output, i * rows, rows))
        return result^

    def gelu(mut self, a: Int) -> Int:
        var output = zeros(len(self.nodes[a].value))
        for i in range(len(output)):
            var x = self.nodes[a].value[i]
            output[i] = x * 0.5 * (1 + erf(x * 0.7071067811865475))
        return self.push(output^, op_activation, a)

    def norm(mut self, params: List[Parameter], a: Int, w: Int, b: Int) -> Int:
        var n = len(self.nodes[a].value)
        var mean: Float32 = 0
        for i in range(n):
            mean += self.nodes[a].value[i]
        mean /= Float32(n)
        var normalized = zeros(n)
        var variance: Float32 = 0
        for i in range(n):
            normalized[i] = self.nodes[a].value[i] - mean
            variance += normalized[i] * normalized[i]
        var inv = 1 / sqrt(variance / Float32(n) + 0.00001)
        for i in range(n):
            normalized[i] *= inv
        var u = self.push(normalized^, op_normalize, a, scale=inv)
        var output = zeros(n)
        for i in range(n):
            output[i] = (
                self.nodes[u].value[i] * params[w].value[i] + params[b].value[i]
            )
        return self.push(output^, op_norm_affine, u, w, b)

    def pack(mut self, nodes: List[Int]) -> Int:
        var offset = len(self.indices)
        var output = Vec()
        for j in range(len(nodes)):
            self.indices.append(nodes[j])
            for i in range(len(self.nodes[nodes[j]].value)):
                output.append(self.nodes[nodes[j]].value[i])
        return self.push(output^, op_gather, offset, len(nodes))

    def attend(mut self, q: Int, k: Int, v: Int) -> Int:
        var width = len(self.nodes[q].value)
        var n = len(self.nodes[k].value) // width
        var scale = 1 / sqrt(Float32(width))
        var scores = zeros(n)
        for j in range(n):
            scores[j] = scale * row_dot(
                self.nodes[q].value, 0, self.nodes[k].value, j * width, width
            )
        var maximum = scores[0]
        for j in range(1, n):
            maximum = max(maximum, scores[j])
        var denom: Float32 = 0
        for j in range(n):
            scores[j] = exp(scores[j] - maximum)
            denom += scores[j]
        var output = zeros(width)
        for j in range(n):
            scores[j] /= denom
            for i in range(width):
                output[i] += scores[j] * self.nodes[v].value[j * width + i]
        _ = self.push(scores^)
        return self.push(output^, op_attention, q, k, v, scale=scale)

    def backward(
        mut self,
        mut params: List[Parameter],
        mut gpu: Optional[GpuWorkspace],
    ) raises:
        for k in reversed(range(len(self.nodes))):
            var op = self.nodes[k].op
            var a = self.nodes[k].a
            var b = self.nodes[k].b
            var c = self.nodes[k].c
            var s = self.nodes[k].scale
            var n = len(self.nodes[k].value)
            if op == op_constant:
                continue
            if op == op_gpu_linear:
                var cols = Int(s)
                var rows = len(params[b].value) // cols
                var pair = gpu.value().backward(
                    self.nodes[k].grad,
                    self.nodes[a].value,
                    params[b].value,
                    rows,
                    cols,
                )
                var dx = pair[0].copy()
                var dw = pair[1].copy()
                for i in range(len(dx)):
                    self.nodes[a].grad[i] += dx[i]
                for i in range(len(dw)):
                    params[b].grad[i] += dw[i]
                if c >= 0:
                    for i in range(n):
                        params[c].grad[i % rows] += self.nodes[k].grad[i]
                continue
            if op == op_gather:
                var offset = 0
                for j in range(b):
                    var item = self.indices[a + j]
                    for i in range(len(self.nodes[item].value)):
                        self.nodes[item].grad[i] += self.nodes[k].grad[
                            offset + i
                        ]
                    offset += len(self.nodes[item].value)
                continue
            if op == op_attention:
                var count = len(self.nodes[k - 1].value)
                var center: Float32 = 0
                for i in range(n):
                    center += self.nodes[k].value[i] * self.nodes[k].grad[i]
                for j in range(count):
                    var probability = self.nodes[k - 1].value[j]
                    var dp: Float32 = 0
                    for i in range(n):
                        dp += (
                            self.nodes[c].value[j * n + i]
                            * self.nodes[k].grad[i]
                        )
                        self.nodes[c].grad[j * n + i] += (
                            probability * self.nodes[k].grad[i]
                        )
                    var ds = probability * (dp - center) * s
                    for i in range(n):
                        self.nodes[a].grad[i] += (
                            ds * self.nodes[b].value[j * n + i]
                        )
                        self.nodes[b].grad[j * n + i] += (
                            ds * self.nodes[a].value[i]
                        )
                continue
            if op == op_normalize:
                var sum: Float32 = 0
                var sum_product: Float32 = 0
                for i in range(n):
                    sum += self.nodes[k].grad[i]
                    sum_product += (
                        self.nodes[k].grad[i] * self.nodes[k].value[i]
                    )
                for i in range(n):
                    var g = self.nodes[k].grad[i]
                    var x = self.nodes[k].value[i]
                    self.nodes[a].grad[i] += s * (
                        g - (sum + x * sum_product) / Float32(n)
                    )
                continue
            for i in range(n):
                var g = self.nodes[k].grad[i]
                if op == op_parameter:
                    params[a].grad[i] += g
                elif op == op_add:
                    self.nodes[a].grad[i] += g
                    self.nodes[b].grad[i] += g
                elif op == op_scale:
                    self.nodes[a].grad[i] += g * s
                elif op == op_multiply:
                    self.nodes[a].grad[i] += g * self.nodes[b].value[i]
                    self.nodes[b].grad[i] += g * self.nodes[a].value[i]
                elif op == op_join:
                    var split = len(self.nodes[a].value)
                    if i < split:
                        self.nodes[a].grad[i] += g
                    else:
                        self.nodes[b].grad[i - split] += g
                elif op == op_select:
                    self.nodes[a].grad[b + i] += g
                elif op == op_linear:
                    if c >= 0:
                        params[c].grad[i] += g
                    var cols = len(self.nodes[a].value)
                    var dx = self.nodes[a].grad.unsafe_ptr()
                    var dw = params[b].grad.unsafe_ptr().unsafe_offset(i * cols)
                    var w = params[b].value.unsafe_ptr().unsafe_offset(i * cols)
                    var x = self.nodes[a].value.unsafe_ptr()
                    var block = cols // lanes * lanes
                    for j in range(0, block, lanes):
                        dx.unsafe_store(
                            j,
                            dx.unsafe_load[width=lanes](j)
                            + g * w.unsafe_load[width=lanes](j),
                        )
                        dw.unsafe_store(
                            j,
                            dw.unsafe_load[width=lanes](j)
                            + g * x.unsafe_load[width=lanes](j),
                        )
                    for j in range(block, cols):
                        dx[unsafe_offset=j] += g * w[unsafe_offset=j]
                        dw[unsafe_offset=j] += g * x[unsafe_offset=j]
                elif op == op_activation:
                    var x = self.nodes[a].value[i]
                    self.nodes[a].grad[i] += g * (
                        0.5 * (1 + erf(x * 0.7071067811865475))
                        + x * exp(-0.5 * x * x) * 0.3989422804014327
                    )
                elif op == op_norm_affine:
                    self.nodes[a].grad[i] += g * params[b].value[i]
                    params[b].grad[i] += g * self.nodes[a].value[i]
                    params[c].grad[i] += g
