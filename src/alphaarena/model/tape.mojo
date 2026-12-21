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
comptime op_cpu_linear = 17


comptime op_norm_rows = 18
comptime op_attention_rows = 19
comptime op_mean_rows = 20


def _strip[
    S: Int, co: Origin[mut=True]
](
    c: Pointer[Float32, co],
    ldc: Int,
    a: Pointer[Float32, _],
    a_row: Int,
    a_col: Int,
    b: Pointer[Float32, _],
    ldb: Int,
    m: Int,
    j: Int,
    k: Int,
):
    """Columns j .. j + S of `gemm_acc`, four rows at a time, so each load of B serves four rows.
    """
    comptime V = SIMD[DType.float32, S]
    var i = 0
    while i + 4 <= m:
        var c0 = c.unsafe_load[width=S](i * ldc + j)
        var c1 = c.unsafe_load[width=S]((i + 1) * ldc + j)
        var c2 = c.unsafe_load[width=S]((i + 2) * ldc + j)
        var c3 = c.unsafe_load[width=S]((i + 3) * ldc + j)
        var a0 = i * a_row
        for p in range(k):
            var bv = b.unsafe_load[width=S](p * ldb + j)
            var ap = a0 + p * a_col
            c0 = V(a[unsafe_offset=ap]).fma(bv, c0)
            c1 = V(a[unsafe_offset=ap + a_row]).fma(bv, c1)
            c2 = V(a[unsafe_offset=ap + 2 * a_row]).fma(bv, c2)
            c3 = V(a[unsafe_offset=ap + 3 * a_row]).fma(bv, c3)
        c.unsafe_store(i * ldc + j, c0)
        c.unsafe_store((i + 1) * ldc + j, c1)
        c.unsafe_store((i + 2) * ldc + j, c2)
        c.unsafe_store((i + 3) * ldc + j, c3)
        i += 4
    while i < m:
        var c0 = c.unsafe_load[width=S](i * ldc + j)
        for p in range(k):
            c0 = V(a[unsafe_offset=i * a_row + p * a_col]).fma(
                b.unsafe_load[width=S](p * ldb + j), c0
            )
        c.unsafe_store(i * ldc + j, c0)
        i += 1


def gemm_acc[
    co: Origin[mut=True]
](
    c: Pointer[Float32, co],
    ldc: Int,
    a: Pointer[Float32, _],
    a_row: Int,
    a_col: Int,
    b: Pointer[Float32, _],
    ldb: Int,
    m: Int,
    n: Int,
    k: Int,
):
    """C[i, j] += sum over p of A[i, p] * B[p, j], for i < m, j < n, p < k.

    A is read at `a[i * a_row + p * a_col]`, so it can be transposed; B and C are row-major with
    row strides `ldb` and `ldc`. Columns go in strips of 4, 1, 1/2 and 1/4 SIMD vectors, then
    one at a time.
    """
    var j = 0
    while j + 4 * lanes <= n:
        _strip[4 * lanes](c, ldc, a, a_row, a_col, b, ldb, m, j, k)
        j += 4 * lanes
    while j + lanes <= n:
        _strip[lanes](c, ldc, a, a_row, a_col, b, ldb, m, j, k)
        j += lanes
    if lanes > 8:
        if j + 8 <= n:
            _strip[8](c, ldc, a, a_row, a_col, b, ldb, m, j, k)
            j += 8
    if lanes > 4:
        if j + 4 <= n:
            _strip[4](c, ldc, a, a_row, a_col, b, ldb, m, j, k)
            j += 4
    while j < n:
        for i in range(m):
            var total = c[unsafe_offset=i * ldc + j]
            for p in range(k):
                total += (
                    a[unsafe_offset=i * a_row + p * a_col]
                    * b[unsafe_offset=p * ldb + j]
                )
            c[unsafe_offset=i * ldc + j] = total
        j += 1


def add_into[
    o: Origin[mut=True]
](dst: Pointer[Float32, o], src: Pointer[Float32, _], n: Int, scale: Float32 = 1):
    """dst[i] += scale * src[i]."""
    var i = 0
    while i + lanes <= n:
        dst.unsafe_store(
            i,
            dst.unsafe_load[width=lanes](i)
            + scale * src.unsafe_load[width=lanes](i),
        )
        i += lanes
    while i < n:
        dst[unsafe_offset=i] += scale * src[unsafe_offset=i]
        i += 1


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
    """A named weight vector and its Adam moments. Gradients live outside, in a
    `List[Vec]` of the same layout, so several threads can each fill their own."""

    var name: String
    var value: Vec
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
            return self.dense_rows(params, xs, w, bias)
        var cols = len(self.nodes[xs[0]].value)
        var rows = len(params[w].value) // cols
        var x = self.pack(xs)
        var b = zeros(rows) if bias < 0 else params[bias].value.copy()
        var y = gpu.value().dense(self.nodes[x].value, params[w].value, b, cols)
        var output = self.push(y^, op_gpu_linear, x, w, bias, Float32(cols))
        for i in range(len(xs)):
            result.append(self.slice(output, i * rows, rows))
        return result^

    def dense_rows(
        mut self, params: List[Parameter], xs: List[Int], w: Int, bias: Int
    ) -> List[Int]:
        """`dense` for every node in `xs`, as one matrix product on the CPU."""
        var cols = len(self.nodes[xs[0]].value)
        var rows = len(params[w].value) // cols
        var none = Optional[GpuWorkspace](None)
        var output: Int
        try:
            output = self.linear_rows(none, params, self.pack(xs), w, bias, cols)
        except:
            output = -1  # unreachable: the CPU path does not raise
        var result = List[Int]()
        for i in range(len(xs)):
            result.append(self.slice(output, i * rows, rows))
        return result^

    def linear_rows(
        mut self,
        mut gpu: Optional[GpuWorkspace],
        params: List[Parameter],
        x: Int,
        w: Int,
        bias: Int,
        cols: Int,
    ) raises -> Int:
        """Y = X W^T + b for a node holding an n x cols matrix (row-major); returns n x rows.

        On the CPU the weight is transposed once per call so the product runs as `gemm_acc`
        with each weight row loaded once per block of four inputs.
        """
        var rows = len(params[w].value) // cols
        var n = len(self.nodes[x].value) // cols
        if gpu:
            var b = zeros(rows) if bias < 0 else params[bias].value.copy()
            var y = gpu.value().dense(self.nodes[x].value, params[w].value, b, cols)
            return self.push(y^, op_gpu_linear, x, w, bias, Float32(cols))
        var transposed = zeros(rows * cols)
        var source = params[w].value.unsafe_ptr()
        var wt = transposed.unsafe_ptr()
        for r in range(rows):
            for k in range(cols):
                wt[unsafe_offset=k * rows + r] = source[unsafe_offset=r * cols + k]
        var y = zeros(n * rows)
        if bias >= 0:
            var bp = params[bias].value.unsafe_ptr()
            var yp = y.unsafe_ptr()
            for i in range(n):
                for r in range(rows):
                    yp[unsafe_offset=i * rows + r] = bp[unsafe_offset=r]
        gemm_acc(
            y.unsafe_ptr(),
            rows,
            self.nodes[x].value.unsafe_ptr(),
            cols,
            1,
            wt,
            rows,
            n,
            rows,
            cols,
        )
        return self.push(y^, op_cpu_linear, x, w, bias, Float32(cols))

    def norm_rows(
        mut self, params: List[Parameter], a: Int, w: Int, b: Int, width: Int
    ) -> Int:
        """Layer normalization of every `width`-wide row of node `a`, then the affine `w`, `b`.

        The node before the output holds the normalized rows followed by each row's inverse
        standard deviation, for the backward pass.
        """
        var total = len(self.nodes[a].value)
        var n = total // width
        var aux = zeros(total + n)
        var output = zeros(total)
        var x = self.nodes[a].value.unsafe_ptr()
        var h = aux.unsafe_ptr()
        var y = output.unsafe_ptr()
        var wp = params[w].value.unsafe_ptr()
        var bp = params[b].value.unsafe_ptr()
        for r in range(n):
            var base = r * width
            var mean: Float32 = 0
            for i in range(width):
                mean += x[unsafe_offset=base + i]
            mean /= Float32(width)
            var variance: Float32 = 0
            for i in range(width):
                var centered = x[unsafe_offset=base + i] - mean
                h[unsafe_offset=base + i] = centered
                variance += centered * centered
            var inv = 1 / sqrt(variance / Float32(width) + 0.00001)
            h[unsafe_offset=total + r] = inv
            for i in range(width):
                var normalized = h[unsafe_offset=base + i] * inv
                h[unsafe_offset=base + i] = normalized
                y[unsafe_offset=base + i] = (
                    normalized * wp[unsafe_offset=i] + bp[unsafe_offset=i]
                )
        _ = self.push(aux^)
        return self.push(output^, op_norm_rows, a, w, b, Float32(width))

    def attention_rows(mut self, qkv: Int, d: Int, heads: Int) -> Int:
        """Multi-head self-attention over the n rows of `qkv` (each row: query, key, value of
        width `d`, heads side by side). Returns the n x d context. The node before the output
        holds the attention probabilities, head by head."""
        var stride = 3 * d
        var n = len(self.nodes[qkv].value) // stride
        var width = d // heads
        var scale = 1 / sqrt(Float32(width))
        var probs = zeros(heads * n * n)
        var output = zeros(n * d)
        var kt = zeros(width * n)
        var src = self.nodes[qkv].value.unsafe_ptr()
        var pp = probs.unsafe_ptr()
        var kp = kt.unsafe_ptr()
        for h in range(heads):
            for j in range(n):
                for p in range(width):
                    kp[unsafe_offset=p * n + j] = src[
                        unsafe_offset=j * stride + d + h * width + p
                    ]
            var block = pp.unsafe_offset(h * n * n)
            gemm_acc(
                block, n, src.unsafe_offset(h * width), stride, 1, kp, n, n, n, width
            )
            for i in range(n):
                var row = block.unsafe_offset(i * n)
                var peak = scale * row[unsafe_offset=0]
                for j in range(1, n):
                    peak = max(peak, scale * row[unsafe_offset=j])
                var denom: Float32 = 0
                for j in range(n):
                    var e = exp(scale * row[unsafe_offset=j] - peak)
                    row[unsafe_offset=j] = e
                    denom += e
                var inv = 1 / denom
                for j in range(n):
                    row[unsafe_offset=j] *= inv
            gemm_acc(
                output.unsafe_ptr().unsafe_offset(h * width),
                d,
                block,
                n,
                1,
                src.unsafe_offset(2 * d + h * width),
                stride,
                n,
                width,
                n,
            )
        _ = self.push(probs^)
        return self.push(output^, op_attention_rows, qkv, d, heads, scale=scale)

    def mean_rows(mut self, a: Int, width: Int) -> Int:
        """The mean of the `width`-wide rows of node `a`."""
        var n = len(self.nodes[a].value) // width
        var output = zeros(width)
        var x = self.nodes[a].value.unsafe_ptr()
        var y = output.unsafe_ptr()
        for r in range(n):
            add_into(y, x.unsafe_offset(r * width), width)
        var inv = 1 / Float32(max(1, n))
        for i in range(width):
            y[unsafe_offset=i] *= inv
        return self.push(output^, op_mean_rows, a, scale=Float32(width))

    def gelu(mut self, a: Int) -> Int:
        var n = len(self.nodes[a].value)
        var output = zeros(n)
        var x = self.nodes[a].value.unsafe_ptr()
        var y = output.unsafe_ptr()
        var i = 0
        while i + lanes <= n:
            var v = x.unsafe_load[width=lanes](i)
            y.unsafe_store(i, v * 0.5 * (1 + erf(v * 0.7071067811865475)))
            i += lanes
        while i < n:
            var v = x[unsafe_offset=i]
            y[unsafe_offset=i] = v * 0.5 * (1 + erf(v * 0.7071067811865475))
            i += 1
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
        params: List[Parameter],
        mut grads: List[Vec],
        mut gpu: Optional[GpuWorkspace],
    ) raises:
        """Accumulate parameter gradients into `grads` (one vector per parameter)."""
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
                    grads[b][i] += dw[i]
                if c >= 0:
                    for i in range(n):
                        grads[c][i % rows] += self.nodes[k].grad[i]
                continue
            if op == op_cpu_linear:
                var cols = Int(s)
                var rows = len(params[b].value) // cols
                var count = n // rows
                var dy = self.nodes[k].grad.unsafe_ptr().unsafe_mut_cast[False]()
                var dx = self.nodes[a].grad.unsafe_ptr().unsafe_origin_cast[
                    MutAnyOrigin
                ]()
                var x = self.nodes[a].value.unsafe_ptr().unsafe_mut_cast[False]()
                # dX = dY W: count x rows times rows x cols.
                gemm_acc(
                    dx,
                    cols,
                    dy,
                    rows,
                    1,
                    params[b].value.unsafe_ptr(),
                    cols,
                    count,
                    cols,
                    rows,
                )
                # dW += dY^T X: rows x count times count x cols.
                gemm_acc(
                    grads[b].unsafe_ptr(),
                    cols,
                    dy,
                    1,
                    rows,
                    x,
                    cols,
                    rows,
                    cols,
                    count,
                )
                if c >= 0:
                    for i in range(n):
                        grads[c][i % rows] += dy[unsafe_offset=i]
                continue
            if op == op_norm_rows:
                var width = Int(s)
                var rows = n // width
                ref aux = self.nodes[k - 1].value
                var h = aux.unsafe_ptr()
                var dy = self.nodes[k].grad.unsafe_ptr()
                var dx = self.nodes[a].grad.unsafe_ptr().unsafe_origin_cast[
                    MutAnyOrigin
                ]()
                var wp = params[b].value.unsafe_ptr()
                var gw = grads[b].unsafe_ptr()
                var gb = grads[c].unsafe_ptr()
                for r in range(rows):
                    var base = r * width
                    var inv = h[unsafe_offset=n + r]
                    var total: Float32 = 0
                    var product: Float32 = 0
                    for i in range(width):
                        var g = dy[unsafe_offset=base + i]
                        var xh = h[unsafe_offset=base + i]
                        gw[unsafe_offset=i] += g * xh
                        gb[unsafe_offset=i] += g
                        var gh = g * wp[unsafe_offset=i]
                        total += gh
                        product += gh * xh
                    for i in range(width):
                        var gh = dy[unsafe_offset=base + i] * wp[unsafe_offset=i]
                        var xh = h[unsafe_offset=base + i]
                        dx[unsafe_offset=base + i] += inv * (
                            gh - (total + xh * product) / Float32(width)
                        )
                continue
            if op == op_attention_rows:
                var d = b
                var heads = c
                var stride = 3 * d
                var rows = n // d
                var width = d // heads
                var src = self.nodes[a].value.unsafe_ptr().unsafe_mut_cast[
                    False
                ]()
                var dq = self.nodes[a].grad.unsafe_ptr().unsafe_origin_cast[
                    MutAnyOrigin
                ]()
                var probs = self.nodes[k - 1].value.unsafe_ptr().unsafe_mut_cast[
                    False
                ]()
                var dy = self.nodes[k].grad.unsafe_ptr().unsafe_mut_cast[False]()
                var vt = zeros(width * rows)
                var dp = zeros(rows * rows)
                var vp = vt.unsafe_ptr()
                var gp = dp.unsafe_ptr()
                for h in range(heads):
                    var block = probs.unsafe_offset(h * rows * rows)
                    for j in range(rows):
                        for p in range(width):
                            vp[unsafe_offset=p * rows + j] = src[
                                unsafe_offset=j * stride + 2 * d + h * width + p
                            ]
                    for i in range(rows * rows):
                        gp[unsafe_offset=i] = 0
                    # dP = dO V^T
                    gemm_acc(
                        gp, rows, dy.unsafe_offset(h * width), d, 1, vp, rows,
                        rows, rows, width,
                    )
                    # dV += P^T dO
                    gemm_acc(
                        dq.unsafe_offset(2 * d + h * width),
                        stride,
                        block,
                        1,
                        rows,
                        dy.unsafe_offset(h * width),
                        d,
                        rows,
                        width,
                        rows,
                    )
                    # dS = P (dP - rowsum(P dP)) * scale
                    for i in range(rows):
                        var center: Float32 = 0
                        for j in range(rows):
                            center += (
                                block[unsafe_offset=i * rows + j]
                                * gp[unsafe_offset=i * rows + j]
                            )
                        for j in range(rows):
                            gp[unsafe_offset=i * rows + j] = (
                                block[unsafe_offset=i * rows + j]
                                * (gp[unsafe_offset=i * rows + j] - center)
                                * s
                            )
                    # dQ += dS K
                    gemm_acc(
                        dq.unsafe_offset(h * width),
                        stride,
                        gp,
                        rows,
                        1,
                        src.unsafe_offset(d + h * width),
                        stride,
                        rows,
                        width,
                        rows,
                    )
                    # dK += dS^T Q
                    gemm_acc(
                        dq.unsafe_offset(d + h * width),
                        stride,
                        gp,
                        1,
                        rows,
                        src.unsafe_offset(h * width),
                        stride,
                        rows,
                        width,
                        rows,
                    )
                continue
            if op == op_mean_rows:
                var width = Int(s)
                var rows = len(self.nodes[a].value) // width
                var inv = 1 / Float32(max(1, rows))
                var dy = self.nodes[k].grad.unsafe_ptr().unsafe_mut_cast[False]()
                var dx = self.nodes[a].grad.unsafe_ptr().unsafe_origin_cast[
                    MutAnyOrigin
                ]()
                for r in range(rows):
                    add_into(dx.unsafe_offset(r * width), dy, width, inv)
                continue
            if op == op_activation:
                var x = self.nodes[a].value.unsafe_ptr().unsafe_mut_cast[False]()
                var dx = self.nodes[a].grad.unsafe_ptr().unsafe_origin_cast[
                    MutAnyOrigin
                ]()
                var dy = self.nodes[k].grad.unsafe_ptr().unsafe_mut_cast[False]()
                var i = 0
                while i + lanes <= n:
                    var v = x.unsafe_load[width=lanes](i)
                    var slope = 0.5 * (1 + erf(v * 0.7071067811865475)) + v * exp(
                        -0.5 * v * v
                    ) * 0.3989422804014327
                    dx.unsafe_store(
                        i,
                        dx.unsafe_load[width=lanes](i)
                        + dy.unsafe_load[width=lanes](i) * slope,
                    )
                    i += lanes
                while i < n:
                    var v = x[unsafe_offset=i]
                    dx[unsafe_offset=i] += dy[unsafe_offset=i] * (
                        0.5 * (1 + erf(v * 0.7071067811865475))
                        + v * exp(-0.5 * v * v) * 0.3989422804014327
                    )
                    i += 1
                continue
            if op == op_add:
                var dy = self.nodes[k].grad.unsafe_ptr().unsafe_mut_cast[False]()
                add_into(
                    self.nodes[a].grad.unsafe_ptr().unsafe_origin_cast[
                        MutAnyOrigin
                    ](),
                    dy,
                    n,
                )
                add_into(
                    self.nodes[b].grad.unsafe_ptr().unsafe_origin_cast[
                        MutAnyOrigin
                    ](),
                    dy,
                    n,
                )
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
                    grads[a][i] += g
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
                        grads[c][i] += g
                    var cols = len(self.nodes[a].value)
                    var dx = self.nodes[a].grad.unsafe_ptr()
                    var dw = grads[b].unsafe_ptr().unsafe_offset(i * cols)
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
                    grads[b][i] += g * self.nodes[a].value[i]
                    grads[c][i] += g
