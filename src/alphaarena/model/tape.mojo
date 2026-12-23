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
comptime op_gather = 14
comptime op_cpu_linear = 17
comptime op_norm_rows = 18
comptime op_attention_rows = 19
comptime op_mean_rows = 20
comptime op_gather_params = 21
comptime op_matmul = 22
comptime op_gather_rows = 23
comptime op_scatter_rows = 24
comptime op_concat_rows = 25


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
    row strides `ldb` and `ldc`. Use up to four SIMD vectors per strip. Two vectors keep
    eight independent accumulators live for common attention heads of width 32.
    """
    var j = 0
    while j + 4 * lanes <= n:
        # Bound the working set of the B strip reused by each group of four rows.
        var p = 0
        while p < k:
            var size = min(k - p, 64)
            _strip[4 * lanes](
                c,
                ldc,
                a.unsafe_offset(p * a_col),
                a_row,
                a_col,
                b.unsafe_offset(p * ldb),
                ldb,
                m,
                j,
                size,
            )
            p += size
        j += 4 * lanes
    if j + 2 * lanes <= n:
        _strip[2 * lanes](c, ldc, a, a_row, a_col, b, ldb, m, j, k)
        j += 2 * lanes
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
    var rest = n - j
    if rest > 0 and m >= 4:
        # The last one to three columns: copied into four-wide, zero-padded blocks of B and C.
        var bt = List[Float32](length=4 * k, fill=0)
        var ct = List[Float32](length=4 * m, fill=0)
        var bp = bt.unsafe_ptr()
        var cp = ct.unsafe_ptr()
        for p in range(k):
            for q in range(rest):
                bp[unsafe_offset=4 * p + q] = b[unsafe_offset=p * ldb + j + q]
        for i in range(m):
            for q in range(rest):
                cp[unsafe_offset=4 * i + q] = c[unsafe_offset=i * ldc + j + q]
        _strip[4](cp, 4, a, a_row, a_col, bp, 4, m, 0, k)
        for i in range(m):
            for q in range(rest):
                c[unsafe_offset=i * ldc + j + q] = cp[unsafe_offset=4 * i + q]
        return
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


def copy_into[
    o: Origin[mut=True]
](dst: Pointer[Float32, o], src: Pointer[Float32, _], n: Int):
    """dst[i] = src[i]."""
    var i = 0
    while i + lanes <= n:
        dst.unsafe_store(i, src.unsafe_load[width=lanes](i))
        i += lanes
    while i < n:
        dst[unsafe_offset=i] = src[unsafe_offset=i]
        i += 1


def transpose(w: Vec, rows: Int, cols: Int) -> Vec:
    """The cols x rows transpose of the row-major rows x cols matrix `w`."""
    var result = zeros(rows * cols)
    var source = w.unsafe_ptr()
    var target = result.unsafe_ptr()
    for r in range(rows):
        for k in range(cols):
            target[unsafe_offset=k * rows + r] = source[unsafe_offset=r * cols + k]
    return result^


def softmax_row[o: Origin[mut=True]](row: Pointer[Float32, o], n: Int, scale: Float32):
    """row[j] = softmax(scale * row)[j] over n entries, in place."""
    comptime V = SIMD[DType.float32, lanes]
    var peak = V(row[unsafe_offset=0])
    var j = 0
    while j + lanes <= n:
        peak = max(peak, row.unsafe_load[width=lanes](j))
        j += lanes
    var top = peak.reduce_max()
    while j < n:
        top = max(top, row[unsafe_offset=j])
        j += 1
    var shift = scale * top
    var sums = V(0)
    j = 0
    while j + lanes <= n:
        var e = exp(scale * row.unsafe_load[width=lanes](j) - shift)
        row.unsafe_store(j, e)
        sums += e
        j += lanes
    var total = sums.reduce_add()
    while j < n:
        var e = exp(scale * row[unsafe_offset=j] - shift)
        row[unsafe_offset=j] = e
        total += e
        j += 1
    var inv = 1 / total
    j = 0
    while j + lanes <= n:
        row.unsafe_store(j, row.unsafe_load[width=lanes](j) * inv)
        j += lanes
    while j < n:
        row[unsafe_offset=j] *= inv
        j += 1


def dot(a: Pointer[Float32, _], b: Pointer[Float32, _], n: Int) -> Float32:
    """Sum of a[i] * b[i] for i < n."""
    var sums = SIMD[DType.float32, lanes](0)
    var i = 0
    while i + lanes <= n:
        sums = a.unsafe_load[width=lanes](i).fma(b.unsafe_load[width=lanes](i), sums)
        i += lanes
    var total = sums.reduce_add()
    while i < n:
        total += a[unsafe_offset=i] * b[unsafe_offset=i]
        i += 1
    return total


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


struct Tape(Copyable, Movable):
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

    def save_aux(mut self, var data: Vec):
        """Backward reads these intermediates at k - 1, but never differentiates them.
        """
        if self.training:
            self.nodes.append(Node(data^, Vec(), op_constant, -1, -1, -1, 1))

    def weight(
        mut self, params: List[Parameter], p: Int, scale: Float32 = 1
    ) -> Int:
        """A parameter, optionally scaled by a constant numeric input. Keep
        the product separate from the following sum to preserve rounding.
        """
        if scale == 1:
            return self.push(params[p].value.copy(), op_parameter, p)
        var output = zeros(len(params[p].value))
        add_into(
            output.unsafe_ptr(),
            params[p].value.unsafe_ptr(),
            len(output),
            scale,
        )
        return self.push(output^, op_parameter, p, scale=scale)

    def plus(mut self, a: Int, b: Int) -> Int:
        var output = self.nodes[a].value.copy()
        add_into(output.unsafe_ptr(), self.nodes[b].value.unsafe_ptr(), len(output))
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
        var output = Vec(
            capacity=len(self.nodes[a].value) + len(self.nodes[b].value)
        )
        output.extend(self.nodes[a].value[:])
        output.extend(self.nodes[b].value[:])
        return self.push(output^, op_join, a, b)

    def slice(mut self, a: Int, start: Int, n: Int) -> Int:
        var output = Vec(self.nodes[a].value[start : start + n])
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

    def linear_rows(
        mut self,
        params: List[Parameter],
        x: Int,
        w: Int,
        bias: Int,
        cols: Int,
        transposed: Vec,
    ) -> Int:
        """Y = X W^T + b for a node holding an n x cols matrix (row-major); returns n x rows.

        `transposed` is W^T (cols x rows), so the CPU product runs as `gemm_acc` with each weight
        row loaded once per block of four inputs. If it is empty, W is transposed here.
        """
        var rows = len(params[w].value) // cols
        var n = len(self.nodes[x].value) // cols
        var y = zeros(n * rows)
        if bias >= 0:
            var bp = params[bias].value.unsafe_ptr()
            var yp = y.unsafe_ptr()
            for i in range(n):
                copy_into(yp.unsafe_offset(i * rows), bp, rows)
        if len(transposed) == rows * cols:
            gemm_acc(
                y.unsafe_ptr(),
                rows,
                self.nodes[x].value.unsafe_ptr(),
                cols,
                1,
                transposed.unsafe_ptr(),
                rows,
                n,
                rows,
                cols,
            )
        else:
            var local = transpose(params[w].value, rows, cols)
            gemm_acc(
                y.unsafe_ptr(),
                rows,
                self.nodes[x].value.unsafe_ptr(),
                cols,
                1,
                local.unsafe_ptr(),
                rows,
                n,
                rows,
                cols,
            )
        return self.push(y^, op_cpu_linear, x, w, bias, Float32(cols))

    def gather_params(mut self, params: List[Parameter], ids: List[Int]) -> Int:
        """The parameters `ids` (all of one width) stacked as the rows of one node."""
        var offset = len(self.indices)
        var width = len(params[ids[0]].value) if len(ids) else 0
        var output = zeros(len(ids) * width)
        var y = output.unsafe_ptr()
        for j in range(len(ids)):
            self.indices.append(ids[j])
            copy_into(y.unsafe_offset(j * width), params[ids[j]].value.unsafe_ptr(), width)
        return self.push(
            output^, op_gather_params, offset, len(ids), scale=Float32(width)
        )

    def matmul(mut self, a: Int, b: Int, inner: Int) -> Int:
        """A B for node `a` (m x inner) and node `b` (inner x n), both row-major."""
        var m = len(self.nodes[a].value) // inner
        var n = len(self.nodes[b].value) // inner
        var output = zeros(m * n)
        gemm_acc(
            output.unsafe_ptr(),
            n,
            self.nodes[a].value.unsafe_ptr().unsafe_mut_cast[False](),
            inner,
            1,
            self.nodes[b].value.unsafe_ptr().unsafe_mut_cast[False](),
            n,
            m,
            n,
            inner,
        )
        return self.push(output^, op_matmul, a, b, inner)

    def gather_rows(mut self, a: Int, rows: List[Int], width: Int) -> Int:
        """Rows `rows[j]` of node `a` (rows `width` wide), stacked in that order."""
        var offset = len(self.indices)
        var output = zeros(len(rows) * width)
        var x = self.nodes[a].value.unsafe_ptr()
        var y = output.unsafe_ptr()
        for j in range(len(rows)):
            self.indices.append(rows[j])
            copy_into(y.unsafe_offset(j * width), x.unsafe_offset(rows[j] * width), width)
        return self.push(
            output^, op_gather_rows, a, offset, len(rows), Float32(width)
        )

    def scatter_rows(mut self, a: Int, m: Int, rows: List[Int], width: Int) -> Int:
        """Node `a` with row j of node `m` added to its row `rows[j]` (rows `width` wide)."""
        var offset = len(self.indices)
        var output = self.nodes[a].value.copy()
        var y = output.unsafe_ptr()
        var x = self.nodes[m].value.unsafe_ptr()
        for j in range(len(rows)):
            self.indices.append(rows[j])
            add_into(y.unsafe_offset(rows[j] * width), x.unsafe_offset(j * width), width)
        return self.push(output^, op_scatter_rows, a, m, offset, Float32(width))

    def concat_rows(mut self, a: Int, b: Int, width: Int) -> Int:
        """Every `width`-wide row of node `a` followed by all of node `b`."""
        var n = len(self.nodes[a].value) // width
        var extra = len(self.nodes[b].value)
        var stride = width + extra
        var output = zeros(n * stride)
        var x = self.nodes[a].value.unsafe_ptr()
        var tail = self.nodes[b].value.unsafe_ptr()
        var y = output.unsafe_ptr()
        for i in range(n):
            copy_into(y.unsafe_offset(i * stride), x.unsafe_offset(i * width), width)
            copy_into(y.unsafe_offset(i * stride + width), tail, extra)
        return self.push(output^, op_concat_rows, a, b, scale=Float32(width))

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
        comptime V = SIMD[DType.float32, lanes]
        for r in range(n):
            var base = r * width
            var row = x.unsafe_offset(base)
            var hr = h.unsafe_offset(base)
            var yr = y.unsafe_offset(base)
            var sums = V(0)
            var i = 0
            while i + lanes <= width:
                sums += row.unsafe_load[width=lanes](i)
                i += lanes
            var mean = sums.reduce_add()
            while i < width:
                mean += row[unsafe_offset=i]
                i += 1
            mean /= Float32(width)
            var squares = V(0)
            i = 0
            while i + lanes <= width:
                var centered = row.unsafe_load[width=lanes](i) - mean
                hr.unsafe_store(i, centered)
                squares = centered.fma(centered, squares)
                i += lanes
            var variance = squares.reduce_add()
            while i < width:
                var centered = row[unsafe_offset=i] - mean
                hr[unsafe_offset=i] = centered
                variance += centered * centered
                i += 1
            var inv = 1 / sqrt(variance / Float32(width) + 0.00001)
            h[unsafe_offset=total + r] = inv
            i = 0
            while i + lanes <= width:
                var normalized = hr.unsafe_load[width=lanes](i) * inv
                hr.unsafe_store(i, normalized)
                yr.unsafe_store(
                    i,
                    normalized.fma(
                        wp.unsafe_load[width=lanes](i),
                        bp.unsafe_load[width=lanes](i),
                    ),
                )
                i += lanes
            while i < width:
                var normalized = hr[unsafe_offset=i] * inv
                hr[unsafe_offset=i] = normalized
                yr[unsafe_offset=i] = (
                    normalized * wp[unsafe_offset=i] + bp[unsafe_offset=i]
                )
                i += 1
        self.save_aux(aux^)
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
                softmax_row(block.unsafe_offset(i * n), n, scale)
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
        self.save_aux(probs^)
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

    def pack(mut self, nodes: List[Int]) -> Int:
        var offset = len(self.indices)
        var size = 0
        for node in nodes:
            size += len(self.nodes[node].value)
        var output = Vec(capacity=size)
        for node in nodes:
            self.indices.append(node)
            output.extend(self.nodes[node].value[:])
        return self.push(output^, op_gather, offset, len(nodes))

    def backward(mut self, params: List[Parameter], mut grads: List[Vec]):
        """Accumulate parameter gradients into `grads` (one vector per parameter)."""
        self.backward_range(params, grads, len(self.nodes) - 1, 0)

    def backward_range(
        mut self,
        params: List[Parameter],
        mut grads: List[Vec],
        last: Int,
        first: Int,
    ):
        """The backward pass over nodes `last` down to `first` only. Gradients still flow into
        earlier nodes, so a later call can continue from `first - 1`."""
        for k in reversed(range(first, last + 1)):
            var op = self.nodes[k].op
            var a = self.nodes[k].a
            var b = self.nodes[k].b
            var c = self.nodes[k].c
            var s = self.nodes[k].scale
            var n = len(self.nodes[k].value)
            if op == op_constant:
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
                    var db = grads[c].unsafe_ptr()
                    for i in range(count):
                        add_into(db, dy.unsafe_offset(i * rows), rows)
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
                comptime V = SIMD[DType.float32, lanes]
                for r in range(rows):
                    var base = r * width
                    var inv = h[unsafe_offset=n + r]
                    var dyr = dy.unsafe_offset(base)
                    var hr = h.unsafe_offset(base)
                    var dxr = dx.unsafe_offset(base)
                    var totals = V(0)
                    var products = V(0)
                    var i = 0
                    while i + lanes <= width:
                        var g = dyr.unsafe_load[width=lanes](i)
                        var xh = hr.unsafe_load[width=lanes](i)
                        gw.unsafe_store(i, g.fma(xh, gw.unsafe_load[width=lanes](i)))
                        gb.unsafe_store(i, gb.unsafe_load[width=lanes](i) + g)
                        var gh = g * wp.unsafe_load[width=lanes](i)
                        totals += gh
                        products = gh.fma(xh, products)
                        i += lanes
                    var total = totals.reduce_add()
                    var product = products.reduce_add()
                    while i < width:
                        var g = dyr[unsafe_offset=i]
                        var xh = hr[unsafe_offset=i]
                        gw[unsafe_offset=i] += g * xh
                        gb[unsafe_offset=i] += g
                        var gh = g * wp[unsafe_offset=i]
                        total += gh
                        product += gh * xh
                        i += 1
                    var mean_g = total / Float32(width)
                    var mean_p = product / Float32(width)
                    i = 0
                    while i + lanes <= width:
                        var gh = dyr.unsafe_load[width=lanes](i) * wp.unsafe_load[width=lanes](i)
                        var xh = hr.unsafe_load[width=lanes](i)
                        dxr.unsafe_store(
                            i,
                            dxr.unsafe_load[width=lanes](i)
                            + inv * (gh - mean_g - xh * mean_p),
                        )
                        i += lanes
                    while i < width:
                        var gh = dyr[unsafe_offset=i] * wp[unsafe_offset=i]
                        var xh = hr[unsafe_offset=i]
                        dxr[unsafe_offset=i] += inv * (gh - mean_g - xh * mean_p)
                        i += 1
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
                        var p_row = block.unsafe_offset(i * rows)
                        var g_row = gp.unsafe_offset(i * rows)
                        var center = dot(p_row, g_row, rows)
                        var j = 0
                        while j + lanes <= rows:
                            g_row.unsafe_store(
                                j,
                                p_row.unsafe_load[width=lanes](j)
                                * (g_row.unsafe_load[width=lanes](j) - center)
                                * s,
                            )
                            j += lanes
                        while j < rows:
                            g_row[unsafe_offset=j] = (
                                p_row[unsafe_offset=j]
                                * (g_row[unsafe_offset=j] - center)
                                * s
                            )
                            j += 1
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
            if op == op_gather_params:
                var width = Int(s)
                var dy = self.nodes[k].grad.unsafe_ptr().unsafe_mut_cast[False]()
                for j in range(b):
                    add_into(
                        grads[self.indices[a + j]].unsafe_ptr(),
                        dy.unsafe_offset(j * width),
                        width,
                    )
                continue
            if op == op_matmul:
                var inner = c
                var rows = len(self.nodes[a].value) // inner
                var cols = len(self.nodes[b].value) // inner
                var dy = self.nodes[k].grad.unsafe_ptr().unsafe_mut_cast[False]()
                if self.nodes[a].op != op_constant:
                    # dA += dC B^T: rows x cols times cols x inner.
                    var bt = transpose(self.nodes[b].value, inner, cols)
                    gemm_acc(
                        self.nodes[a].grad.unsafe_ptr().unsafe_origin_cast[
                            MutAnyOrigin
                        ](),
                        inner,
                        dy,
                        cols,
                        1,
                        bt.unsafe_ptr(),
                        inner,
                        rows,
                        inner,
                        cols,
                    )
                # dB += A^T dC: inner x rows times rows x cols.
                gemm_acc(
                    self.nodes[b].grad.unsafe_ptr().unsafe_origin_cast[
                        MutAnyOrigin
                    ](),
                    cols,
                    self.nodes[a].value.unsafe_ptr().unsafe_mut_cast[False](),
                    1,
                    inner,
                    dy,
                    cols,
                    inner,
                    cols,
                    rows,
                )
                continue
            if op == op_gather_rows:
                var width = Int(s)
                var dy = self.nodes[k].grad.unsafe_ptr().unsafe_mut_cast[False]()
                var dx = self.nodes[a].grad.unsafe_ptr().unsafe_origin_cast[
                    MutAnyOrigin
                ]()
                for j in range(c):
                    add_into(
                        dx.unsafe_offset(self.indices[b + j] * width),
                        dy.unsafe_offset(j * width),
                        width,
                    )
                continue
            if op == op_scatter_rows:
                var width = Int(s)
                var dy = self.nodes[k].grad.unsafe_ptr().unsafe_mut_cast[False]()
                add_into(
                    self.nodes[a].grad.unsafe_ptr().unsafe_origin_cast[
                        MutAnyOrigin
                    ](),
                    dy,
                    n,
                )
                var dm = self.nodes[b].grad.unsafe_ptr().unsafe_origin_cast[
                    MutAnyOrigin
                ]()
                for j in range(len(self.nodes[b].value) // width):
                    add_into(
                        dm.unsafe_offset(j * width),
                        dy.unsafe_offset(self.indices[c + j] * width),
                        width,
                    )
                continue
            if op == op_concat_rows:
                var width = Int(s)
                var extra = len(self.nodes[b].value)
                var stride = width + extra
                var dy = self.nodes[k].grad.unsafe_ptr().unsafe_mut_cast[False]()
                var da = self.nodes[a].grad.unsafe_ptr().unsafe_origin_cast[
                    MutAnyOrigin
                ]()
                var db = self.nodes[b].grad.unsafe_ptr().unsafe_origin_cast[
                    MutAnyOrigin
                ]()
                for i in range(n // max(1, stride)):
                    add_into(da.unsafe_offset(i * width), dy.unsafe_offset(i * stride), width)
                    add_into(db, dy.unsafe_offset(i * stride + width), extra)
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
                var dy = (
                    self.nodes[k].grad.unsafe_ptr().unsafe_mut_cast[False]()
                )
                for j in range(b):
                    var item = self.indices[a + j]
                    var size = len(self.nodes[item].value)
                    add_into(
                        self.nodes[item]
                        .grad.unsafe_ptr()
                        .unsafe_origin_cast[MutAnyOrigin](),
                        dy.unsafe_offset(offset),
                        size,
                    )
                    offset += size
                continue
            if op == op_parameter:
                var dy = (
                    self.nodes[k].grad.unsafe_ptr().unsafe_mut_cast[False]()
                )
                add_into(grads[a].unsafe_ptr(), dy, n, s)
                continue
            if op == op_scale or op == op_select:
                var dy = self.nodes[k].grad.unsafe_ptr().unsafe_mut_cast[False]()
                var dx = self.nodes[a].grad.unsafe_ptr().unsafe_origin_cast[
                    MutAnyOrigin
                ]()
                add_into(dx.unsafe_offset(b if op == op_select else 0), dy, n, s)
                continue
            for i in range(n):
                var g = self.nodes[k].grad[i]
                if op == op_multiply:
                    self.nodes[a].grad[i] += g * self.nodes[b].value[i]
                    self.nodes[b].grad[i] += g * self.nodes[a].value[i]
                elif op == op_join:
                    var split = len(self.nodes[a].value)
                    if i < split:
                        self.nodes[a].grad[i] += g
                    else:
                        self.nodes[b].grad[i - split] += g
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
