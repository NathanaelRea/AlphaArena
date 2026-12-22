"""What a batched GPU path could reach: a dense layer and a transformer layer's forward pass
over a whole minibatch, standalone (no network, no tape).

    uv run aa gpu-ceiling
    target/release/gpu-ceiling [DEVICE_INDEX]

For each shape (frames x tokens x d_model, 4 heads, ff_mult 2, the shipped configs' layer) it
prints one JSON line with median milliseconds over 9 runs:

  empty_ms     one trivial kernel and a synchronize: the fixed cost of one device round trip
  dense_ms     one d x d projection of every token, the weights already on the device, with the
               input uploaded and the output downloaded (a batched version of today's offload)
  dense_dev_ms the same without the transfers (the data stays on the device)
  layer_ms     a transformer layer's forward pass (qkv projection, attention scores, softmax,
               context, output projection, feed-forward with GELU) with one upload of the tokens,
               one download and one synchronize
  layer_dev_ms the same without the transfers
  sync_ms      the layer with a synchronize after each of its 7 kernels
  dense_tiled_dev_ms, layer_tiled_ms
               dense_dev_ms and layer_ms with the projections computed in 4 x 4 register tiles

The plain kernels compute one output element per thread (unrolled four ways); the tiled ones
compute 16, so each load feeds four products. Neither uses shared memory. Layer normalization and
the residual additions are left out (they are a few percent of a layer's arithmetic). Treat the
numbers as what a straightforward port reaches, not as the card's limit. `checksum` and
`tiled_checksum` are the sums of the layer's output from the two kernels and should agree to
rounding.
"""
from std.sys import argv, has_accelerator
from std.math import exp, sqrt
from max.gpu import block_idx, block_dim, thread_idx
from max.gpu.host import DeviceContext, DeviceBuffer, HostBuffer
from alphaarena.data import now
from alphaarena.model.gpu import limit_device_memory


def empty_kernel(dst: Pointer[Float32, MutAnyOrigin]):
    var index = Int32(block_idx.x * block_dim.x + thread_idx.x)
    if index == 0:
        dst[unsafe_offset=0] = 1


def dense4(
    dst: Pointer[Float32, MutAnyOrigin],
    x: Pointer[Float32, ImmutAnyOrigin],
    w: Pointer[Float32, ImmutAnyOrigin],
    rows: Int32,
    cols: Int32,
    count: Int32,
    gelu: Int32,
):
    """dst[item, row] = sum over col of x[item, col] * w[row, col], optionally through GELU
    (the sigmoid approximation). `cols` is a multiple of 4."""
    var index = Int32(block_idx.x * block_dim.x + thread_idx.x)
    if index >= count * rows:
        return
    var item = index // rows
    var row = index % rows
    var a: Float32 = 0
    var b: Float32 = 0
    var c: Float32 = 0
    var d: Float32 = 0
    var xo = item * cols
    var wo = row * cols
    var col = Int32(0)
    while col < cols:
        a += x[unsafe_offset=xo + col] * w[unsafe_offset=wo + col]
        b += x[unsafe_offset=xo + col + 1] * w[unsafe_offset=wo + col + 1]
        c += x[unsafe_offset=xo + col + 2] * w[unsafe_offset=wo + col + 2]
        d += x[unsafe_offset=xo + col + 3] * w[unsafe_offset=wo + col + 3]
        col += 4
    var total = (a + b) + (c + d)
    if gelu != 0:
        total = total / (1 + exp(Float32(-1.702) * total))
    dst[unsafe_offset=index] = total


def dense_tile(
    dst: Pointer[Float32, MutAnyOrigin],
    x: Pointer[Float32, ImmutAnyOrigin],
    w: Pointer[Float32, ImmutAnyOrigin],
    rows: Int32,
    cols: Int32,
    count: Int32,
    gelu: Int32,
):
    """`dense4` with each thread computing a 4 x 4 tile of outputs (4 items by 4 rows), so every
    loaded input and weight feeds four products. `rows` and `count` are multiples of 4."""
    var index = Int32(block_idx.x * block_dim.x + thread_idx.x)
    var across = rows // 4
    if index >= (count // 4) * across:
        return
    var item = (index // across) * 4
    var row = (index % across) * 4
    var xo = item * cols
    var wo = row * cols
    var a00: Float32 = 0
    var a01: Float32 = 0
    var a02: Float32 = 0
    var a03: Float32 = 0
    var a10: Float32 = 0
    var a11: Float32 = 0
    var a12: Float32 = 0
    var a13: Float32 = 0
    var a20: Float32 = 0
    var a21: Float32 = 0
    var a22: Float32 = 0
    var a23: Float32 = 0
    var a30: Float32 = 0
    var a31: Float32 = 0
    var a32: Float32 = 0
    var a33: Float32 = 0
    var col = Int32(0)
    while col < cols:
        var x0 = x[unsafe_offset=xo + 0 * cols + col]
        var x1 = x[unsafe_offset=xo + 1 * cols + col]
        var x2 = x[unsafe_offset=xo + 2 * cols + col]
        var x3 = x[unsafe_offset=xo + 3 * cols + col]
        var w0 = w[unsafe_offset=wo + 0 * cols + col]
        var w1 = w[unsafe_offset=wo + 1 * cols + col]
        var w2 = w[unsafe_offset=wo + 2 * cols + col]
        var w3 = w[unsafe_offset=wo + 3 * cols + col]
        a00 += x0 * w0
        a01 += x0 * w1
        a02 += x0 * w2
        a03 += x0 * w3
        a10 += x1 * w0
        a11 += x1 * w1
        a12 += x1 * w2
        a13 += x1 * w3
        a20 += x2 * w0
        a21 += x2 * w1
        a22 += x2 * w2
        a23 += x2 * w3
        a30 += x3 * w0
        a31 += x3 * w1
        a32 += x3 * w2
        a33 += x3 * w3
        col += 1
    if gelu != 0:
        a00 = a00 / (1 + exp(Float32(-1.702) * a00))
        a01 = a01 / (1 + exp(Float32(-1.702) * a01))
        a02 = a02 / (1 + exp(Float32(-1.702) * a02))
        a03 = a03 / (1 + exp(Float32(-1.702) * a03))
        a10 = a10 / (1 + exp(Float32(-1.702) * a10))
        a11 = a11 / (1 + exp(Float32(-1.702) * a11))
        a12 = a12 / (1 + exp(Float32(-1.702) * a12))
        a13 = a13 / (1 + exp(Float32(-1.702) * a13))
        a20 = a20 / (1 + exp(Float32(-1.702) * a20))
        a21 = a21 / (1 + exp(Float32(-1.702) * a21))
        a22 = a22 / (1 + exp(Float32(-1.702) * a22))
        a23 = a23 / (1 + exp(Float32(-1.702) * a23))
        a30 = a30 / (1 + exp(Float32(-1.702) * a30))
        a31 = a31 / (1 + exp(Float32(-1.702) * a31))
        a32 = a32 / (1 + exp(Float32(-1.702) * a32))
        a33 = a33 / (1 + exp(Float32(-1.702) * a33))
    dst[unsafe_offset=(item + 0) * rows + row + 0] = a00
    dst[unsafe_offset=(item + 0) * rows + row + 1] = a01
    dst[unsafe_offset=(item + 0) * rows + row + 2] = a02
    dst[unsafe_offset=(item + 0) * rows + row + 3] = a03
    dst[unsafe_offset=(item + 1) * rows + row + 0] = a10
    dst[unsafe_offset=(item + 1) * rows + row + 1] = a11
    dst[unsafe_offset=(item + 1) * rows + row + 2] = a12
    dst[unsafe_offset=(item + 1) * rows + row + 3] = a13
    dst[unsafe_offset=(item + 2) * rows + row + 0] = a20
    dst[unsafe_offset=(item + 2) * rows + row + 1] = a21
    dst[unsafe_offset=(item + 2) * rows + row + 2] = a22
    dst[unsafe_offset=(item + 2) * rows + row + 3] = a23
    dst[unsafe_offset=(item + 3) * rows + row + 0] = a30
    dst[unsafe_offset=(item + 3) * rows + row + 1] = a31
    dst[unsafe_offset=(item + 3) * rows + row + 2] = a32
    dst[unsafe_offset=(item + 3) * rows + row + 3] = a33


def scores_kernel(
    dst: Pointer[Float32, MutAnyOrigin],
    qkv: Pointer[Float32, ImmutAnyOrigin],
    frames: Int32,
    tokens: Int32,
    heads: Int32,
    width: Int32,
    scale: Float32,
):
    """dst[frame, head, i, j] = q[frame, i, head] . k[frame, j, head] * scale, with `qkv` holding
    the query, key and value of each token side by side (3 * heads * width floats a token)."""
    var index = Int32(block_idx.x * block_dim.x + thread_idx.x)
    if index >= frames * heads * tokens * tokens:
        return
    var j = index % tokens
    var i = (index // tokens) % tokens
    var head = (index // (tokens * tokens)) % heads
    var frame = index // (tokens * tokens * heads)
    var d = heads * width
    var q = (frame * tokens + i) * 3 * d + head * width
    var k = (frame * tokens + j) * 3 * d + d + head * width
    var a: Float32 = 0
    var b: Float32 = 0
    var c = Int32(0)
    while c < width:
        a += qkv[unsafe_offset=q + c] * qkv[unsafe_offset=k + c]
        b += qkv[unsafe_offset=q + c + 1] * qkv[unsafe_offset=k + c + 1]
        c += 2
    dst[unsafe_offset=index] = (a + b) * scale


def softmax_kernel(
    scores: Pointer[Float32, MutAnyOrigin], rows: Int32, tokens: Int32
):
    """Each row of `tokens` scores becomes its softmax, in place."""
    var row = Int32(block_idx.x * block_dim.x + thread_idx.x)
    if row >= rows:
        return
    var at = row * tokens
    var top = scores[unsafe_offset=at]
    var j = Int32(1)
    while j < tokens:
        var s = scores[unsafe_offset=at + j]
        if s > top:
            top = s
        j += 1
    var total: Float32 = 0
    j = 0
    while j < tokens:
        var e = exp(scores[unsafe_offset=at + j] - top)
        scores[unsafe_offset=at + j] = e
        total += e
        j += 1
    j = 0
    while j < tokens:
        scores[unsafe_offset=at + j] = scores[unsafe_offset=at + j] / total
        j += 1


def context_kernel(
    dst: Pointer[Float32, MutAnyOrigin],
    probs: Pointer[Float32, ImmutAnyOrigin],
    qkv: Pointer[Float32, ImmutAnyOrigin],
    frames: Int32,
    tokens: Int32,
    heads: Int32,
    width: Int32,
):
    """dst[frame, i, head, c] = sum over j of probs[frame, head, i, j] * v[frame, j, head, c]."""
    var index = Int32(block_idx.x * block_dim.x + thread_idx.x)
    var d = heads * width
    if index >= frames * tokens * d:
        return
    var c = index % width
    var head = (index // width) % heads
    var i = (index // d) % tokens
    var frame = index // (d * tokens)
    var p = ((frame * heads + head) * tokens + i) * tokens
    var v = frame * tokens * 3 * d + 2 * d + head * width + c
    var a: Float32 = 0
    var b: Float32 = 0
    var j = Int32(0)
    while j + 1 < tokens:
        a += probs[unsafe_offset=p + j] * qkv[unsafe_offset=v + j * 3 * d]
        b += (
            probs[unsafe_offset=p + j + 1]
            * qkv[unsafe_offset=v + (j + 1) * 3 * d]
        )
        j += 2
    if j < tokens:
        a += probs[unsafe_offset=p + j] * qkv[unsafe_offset=v + j * 3 * d]
    dst[unsafe_offset=index] = a + b


def median(values: List[Float64]) -> Float64:
    var sorted = values.copy()
    for i in range(1, len(sorted)):
        var j = i
        while j > 0 and sorted[j - 1] > sorted[j]:
            var temp = sorted[j]
            sorted[j] = sorted[j - 1]
            sorted[j - 1] = temp
            j -= 1
    return sorted[len(sorted) // 2]


comptime BLOCK = 256


def grid(n: Int) -> Int:
    return (n + BLOCK - 1) // BLOCK


struct Bench(Movable):
    var ctx: DeviceContext
    var frames: Int
    var tokens: Int
    var d: Int
    var heads: Int
    var host_x: HostBuffer[DType.float32]
    var host_y: HostBuffer[DType.float32]
    var x: DeviceBuffer[DType.float32]
    var qkv: DeviceBuffer[DType.float32]
    var scores: DeviceBuffer[DType.float32]
    var context: DeviceBuffer[DType.float32]
    var mixed: DeviceBuffer[DType.float32]
    var hidden: DeviceBuffer[DType.float32]
    var y: DeviceBuffer[DType.float32]
    var w_qkv: DeviceBuffer[DType.float32]
    var w_out: DeviceBuffer[DType.float32]
    var w_ff1: DeviceBuffer[DType.float32]
    var w_ff2: DeviceBuffer[DType.float32]

    def __init__(
        out self, var ctx: DeviceContext, frames: Int, tokens: Int, d: Int
    ) raises:
        self.frames = frames
        self.tokens = tokens
        self.d = d
        self.heads = 4
        var n = frames * tokens
        self.host_x = ctx.enqueue_create_host_buffer[DType.float32](n * d)
        self.host_y = ctx.enqueue_create_host_buffer[DType.float32](n * d)
        self.x = ctx.enqueue_create_buffer[DType.float32](n * d)
        self.qkv = ctx.enqueue_create_buffer[DType.float32](n * 3 * d)
        self.scores = ctx.enqueue_create_buffer[DType.float32](
            frames * 4 * tokens * tokens
        )
        self.context = ctx.enqueue_create_buffer[DType.float32](n * d)
        self.mixed = ctx.enqueue_create_buffer[DType.float32](n * d)
        self.hidden = ctx.enqueue_create_buffer[DType.float32](n * 2 * d)
        self.y = ctx.enqueue_create_buffer[DType.float32](n * d)
        self.w_qkv = ctx.enqueue_create_buffer[DType.float32](3 * d * d)
        self.w_out = ctx.enqueue_create_buffer[DType.float32](d * d)
        self.w_ff1 = ctx.enqueue_create_buffer[DType.float32](2 * d * d)
        self.w_ff2 = ctx.enqueue_create_buffer[DType.float32](2 * d * d)
        # Small pseudo-random inputs and weights, uploaded once.
        var state = UInt32(12345)
        var p = self.host_x.unsafe_ptr()
        for i in range(n * d):
            state = state * 1664525 + 1013904223
            p[unsafe_offset=i] = (
                Float32(Int(state >> 8) % 2001 - 1000) * Float32(0.001)
            )
        var scale = Float32(1) / sqrt(Float32(d))
        var staging = ctx.enqueue_create_host_buffer[DType.float32](3 * d * d)
        var s = staging.unsafe_ptr()
        for i in range(3 * d * d):
            state = state * 1664525 + 1013904223
            s[unsafe_offset=i] = (
                Float32(Int(state >> 8) % 2001 - 1000) * Float32(0.001) * scale
            )
        ctx.enqueue_copy(self.w_qkv, staging)
        ctx.enqueue_copy(
            self.w_out, staging.create_sub_buffer[DType.float32](0, d * d)
        )
        ctx.enqueue_copy(
            self.w_ff1, staging.create_sub_buffer[DType.float32](0, 2 * d * d)
        )
        ctx.enqueue_copy(
            self.w_ff2, staging.create_sub_buffer[DType.float32](d * d, 2 * d * d)
        )
        ctx.enqueue_copy(self.x, self.host_x)
        ctx.synchronize()
        self.ctx = ctx^

    def empty(self) raises:
        self.ctx.enqueue_function[empty_kernel](self.y, grid_dim=1, block_dim=BLOCK)
        self.ctx.synchronize()

    def project(
        self,
        dst: DeviceBuffer[DType.float32],
        x: DeviceBuffer[DType.float32],
        w: DeviceBuffer[DType.float32],
        rows: Int,
        cols: Int,
        gelu: Int,
        tiled: Bool,
    ) raises:
        var n = self.frames * self.tokens
        if tiled:
            self.ctx.enqueue_function[dense_tile](
                dst,
                x,
                w,
                Int32(rows),
                Int32(cols),
                Int32(n),
                Int32(gelu),
                grid_dim=grid(n * rows // 16),
                block_dim=BLOCK,
            )
        else:
            self.ctx.enqueue_function[dense4](
                dst,
                x,
                w,
                Int32(rows),
                Int32(cols),
                Int32(n),
                Int32(gelu),
                grid_dim=grid(n * rows),
                block_dim=BLOCK,
            )

    def dense(self, transfer: Bool, tiled: Bool) raises:
        if transfer:
            self.ctx.enqueue_copy(self.x, self.host_x)
        self.project(self.y, self.x, self.w_out, self.d, self.d, 0, tiled)
        if transfer:
            self.ctx.enqueue_copy(self.host_y, self.y)
        self.ctx.synchronize()

    def layer(self, transfer: Bool, each: Bool, tiled: Bool) raises:
        var n = self.frames * self.tokens
        var d = self.d
        var width = d // self.heads
        var rows = self.frames * self.heads * self.tokens
        if transfer:
            self.ctx.enqueue_copy(self.x, self.host_x)
        self.project(self.qkv, self.x, self.w_qkv, 3 * d, d, 0, tiled)
        if each:
            self.ctx.synchronize()
        self.ctx.enqueue_function[scores_kernel](
            self.scores,
            self.qkv,
            Int32(self.frames),
            Int32(self.tokens),
            Int32(self.heads),
            Int32(width),
            Float32(1) / sqrt(Float32(width)),
            grid_dim=grid(rows * self.tokens),
            block_dim=BLOCK,
        )
        if each:
            self.ctx.synchronize()
        self.ctx.enqueue_function[softmax_kernel](
            self.scores,
            Int32(rows),
            Int32(self.tokens),
            grid_dim=grid(rows),
            block_dim=BLOCK,
        )
        if each:
            self.ctx.synchronize()
        self.ctx.enqueue_function[context_kernel](
            self.context,
            self.scores,
            self.qkv,
            Int32(self.frames),
            Int32(self.tokens),
            Int32(self.heads),
            Int32(width),
            grid_dim=grid(n * d),
            block_dim=BLOCK,
        )
        if each:
            self.ctx.synchronize()
        self.project(self.mixed, self.context, self.w_out, d, d, 0, tiled)
        if each:
            self.ctx.synchronize()
        self.project(self.hidden, self.mixed, self.w_ff1, 2 * d, d, 1, tiled)
        if each:
            self.ctx.synchronize()
        self.project(self.y, self.hidden, self.w_ff2, d, 2 * d, 0, tiled)
        if transfer:
            self.ctx.enqueue_copy(self.host_y, self.y)
        self.ctx.synchronize()

    def checksum(self) -> Float64:
        var total = Float64(0)
        var p = self.host_y.unsafe_ptr()
        for i in range(self.frames * self.tokens * self.d):
            total += Float64(p[unsafe_offset=i])
        return total


def timed(bench: Bench, what: Int) raises -> Float64:
    comptime runs = 9
    var seconds = List[Float64]()
    for run in range(runs + 2):
        var start = now()
        if what == 0:
            bench.empty()
        elif what == 1:
            bench.dense(True, False)
        elif what == 2:
            bench.dense(False, False)
        elif what == 3:
            bench.layer(True, False, False)
        elif what == 4:
            bench.layer(False, False, False)
        elif what == 5:
            bench.layer(True, True, False)
        elif what == 6:
            bench.dense(False, True)
        else:
            bench.layer(True, False, True)
        if run >= 2:
            seconds.append(now() - start)
    return median(seconds) * 1000


def main() raises:
    comptime if has_accelerator():
        # The runtime reserves its whole cap when the device opens; 4 GiB covers every shape.
        limit_device_memory(4096, False)
        var args = argv()
        var index = Int(String(args[1])) if len(args) > 1 else 0
        var sizes: List[Int] = [64, 128, 256, 512]
        var lengths: List[Int] = [16, 64, 160]
        var batches: List[Int] = [1, 16, 64, 256, 1024, 4096]
        for d in sizes:
            for tokens in lengths:
                for frames in batches:
                    # Device memory is shared with the desktop. The buffers hold 9 x frames x
                    # tokens x d floats plus the scores; with the qkv rows and the scores each under
                    # 130M floats that is at most about 2.1 GB on the device and 0.4 GB pinned.
                    if (
                        frames * tokens * 3 * d > 130000000
                        or frames * 4 * tokens * tokens > 130000000
                    ):
                        continue
                    var bench = Bench(DeviceContext(index), frames, tokens, d)
                    var empty = timed(bench, 0)
                    var dense = timed(bench, 1)
                    var dense_dev = timed(bench, 2)
                    var layer = timed(bench, 3)
                    var sum = bench.checksum()
                    var layer_dev = timed(bench, 4)
                    var sync = timed(bench, 5)
                    var dense_tiled = timed(bench, 6)
                    var layer_tiled = timed(bench, 7)
                    var tiled_sum = bench.checksum()
                    print(
                        String(
                            '{"d_model":', d, ',"tokens":', tokens, ',"frames":',
                            frames, ',"empty_ms":', empty, ',"dense_ms":', dense,
                            ',"dense_dev_ms":', dense_dev, ',"layer_ms":', layer,
                            ',"layer_dev_ms":', layer_dev, ',"sync_ms":', sync,
                            ',"dense_tiled_dev_ms":', dense_tiled,
                            ',"layer_tiled_ms":', layer_tiled,
                            ',"checksum":', sum, ',"tiled_checksum":', tiled_sum, "}",
                        )
                    )
    else:
        print("gpu-ceiling needs a build with a GPU")
