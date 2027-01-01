"""Adam and the weight average on the device (`train.gpu_optimizer`).

The device engine computes the gradients of the transformer, the policy head and the slot and
link projections (`GpuEngine.owned`). With this optimizer those parameters, their gradients, their
Adam moments and their moving average stay on the device for a whole PPO update: a minibatch
step downloads only the per-segment sums of the squared gradients, for the global norm. The
parameters the CPU runs (embeddings, value head) keep their optimizer on the host
(`Net.update_device`). `Net.begin_device_optimizer` and `Net.end_device_optimizer` move the
state across, so the host copy is current between updates.
"""
from std.math import sqrt
from .gpu import (
    GpuEngine,
    FBuf,
    IBuf,
    FP,
    FM,
    IP,
    BLOCK,
    gid,
    grid,
    host_copy,
    device_memory_limit,
)
from .bf16 import pack_weights_batch
from .tape import Vec, Parameter

comptime NORM_SEG = 256
"""Gradients per partial sum of the global norm."""

# What `GpuOptimizer.stage` and `GpuOptimizer.unstage` move.
comptime O_VALUE = 0
comptime O_FIRST = 1
comptime O_SECOND = 2
comptime O_EMA = 3
comptime O_GRAD = 4


def k_sumsq(part: FM, g: FP, total: Int32):
    """part[s] = the sum of g[i]^2 over segment s, with four accumulators (i mod 4) added as
    (0 + 1) + (2 + 3). `total` is a multiple of four."""
    var s = gid()
    var at = s * Int32(NORM_SEG)
    if at >= total:
        return
    var end = min(at + Int32(NORM_SEG), total)
    var a0: Float32 = 0
    var a1: Float32 = 0
    var a2: Float32 = 0
    var a3: Float32 = 0
    while at + 4 <= end:
        var g0 = g[unsafe_offset=at]
        var g1 = g[unsafe_offset=at + 1]
        var g2 = g[unsafe_offset=at + 2]
        var g3 = g[unsafe_offset=at + 3]
        a0 += g0 * g0
        a1 += g1 * g1
        a2 += g2 * g2
        a3 += g3 * g3
        at += 4
    part[unsafe_offset=s] = (a0 + a1) + (a2 + a3)


def k_adam(
    w: FM,
    m: FM,
    v: FM,
    g: FM,
    count: Int32,
    scale: Float32,
    lr: Float32,
    c1: Float32,
    c2: Float32,
):
    """One Adam step of every element, as `Net.update` does it, and g = 0."""
    var i = gid()
    if i >= count:
        return
    var grad = scale * g[unsafe_offset=i]
    var first = Float32(0.9) * m[unsafe_offset=i] + Float32(0.1) * grad
    var second = (
        Float32(0.999) * v[unsafe_offset=i] + Float32(0.001) * grad * grad
    )
    m[unsafe_offset=i] = first
    v[unsafe_offset=i] = second
    w[unsafe_offset=i] -= (
        lr * (first / c1) / (sqrt(second / c2) + Float32(0.00001))
    )
    g[unsafe_offset=i] = 0


def k_ema(e: FM, w: FP, count: Int32, decay: Float32):
    var i = gid()
    if i < count:
        e[unsafe_offset=i] = (
            decay * e[unsafe_offset=i] + (1 - decay) * w[unsafe_offset=i]
        )


def k_transpose(wt: FM, w: FP, rows: Int32, cols: Int32):
    """wt = the cols x rows transpose of the row-major rows x cols matrix w."""
    var i = gid()
    if i < rows * cols:
        var r = i // cols
        var c = i % cols
        wt[unsafe_offset=c * rows + r] = w[unsafe_offset=i]


def k_transpose_batch(
    wt_arena: FM, w_arena: FP, meta: IP, n_mats: Int32, total: Int32
):
    """Transpose multiple row-major matrices in one launch.
    meta[4 * m .. 4 * m + 4] = [offset, rows, cols, element_prefix_end]."""
    var gi = gid()
    if gi >= total:
        return
    var lo: Int32 = 0
    var hi = n_mats - 1
    while lo < hi:
        var mid = (lo + hi) // 2
        if gi < meta[unsafe_offset=4 * mid + 3]:
            hi = mid
        else:
            lo = mid + 1
    var start = meta[unsafe_offset=4 * (lo - 1) + 3] if lo > 0 else Int32(0)
    var off = meta[unsafe_offset=4 * lo]
    var rows = meta[unsafe_offset=4 * lo + 1]
    var cols = meta[unsafe_offset=4 * lo + 2]
    var i = gi - start
    var r = i // cols
    var c = i % cols
    wt_arena[unsafe_offset=off + c * rows + r] = w_arena[unsafe_offset=off + i]


def optimizer_floats(total: Int) -> Int:
    """Device floats the optimizer adds to an engine of `total` parameter floats.
    """
    return 3 * total + (total + NORM_SEG - 1) // NORM_SEG


struct GpuOptimizer(Movable):
    """The device half of the optimizer of one `GpuEngine`. Every buffer is laid out like the
    engine's parameter arena; only the parameters the engine owns are ever nonzero in them.
    """

    var first: FBuf
    var second: FBuf
    var ema: FBuf
    var partial: FBuf
    var segments: Int
    var owned: List[Bool]
    """Per parameter: the device holds its optimizer state."""
    var linear: List[Int]
    """The owned linear weights (they keep a transpose on the device)."""
    var trans_meta: IBuf
    var trans_count: Int
    var trans_total: Int
    var pack_meta: IBuf
    var pack_count: Int
    var pack_threads: Int

    def __init__(
        out self, engine: GpuEngine, widths: List[Int], reserved: Int = 0
    ) raises:
        """`reserved` is the device memory, in bytes, that others take beside the engine.
        """
        var total = engine.total
        # The engine's arenas (reserved at its first batch) and its three parameter arenas
        # already count against the process's cap; the optimizer must fit in what is left.
        var used = (
            4 * (engine.capacity + engine.capacity // 16 + 3 * total)
            + reserved
            + 4 * optimizer_floats(total)
        )
        var limit = device_memory_limit()
        if used > limit:
            raise Error(
                String(
                    "train.gpu_optimizer needs ",
                    (used - limit + 1048575) // 1048576,
                    " MB more device memory: raise train.device_memory_mb",
                )
            )
        self.segments = (total + NORM_SEG - 1) // NORM_SEG
        self.first = engine.ctx.enqueue_create_buffer[DType.float32](total)
        self.second = engine.ctx.enqueue_create_buffer[DType.float32](total)
        self.ema = engine.ctx.enqueue_create_buffer[DType.float32](total)
        self.partial = engine.ctx.enqueue_create_buffer[DType.float32](
            self.segments
        )
        self.owned = List[Bool](length=len(engine.plan.sizes), fill=False)
        self.linear = []
        for p in engine.owned():
            if not self.owned[p] and widths[p] > 0:
                self.linear.append(p)
            self.owned[p] = True
        var t_entries = List[Int32]()
        var t_total = 0
        var p_entries = List[Int32]()
        var p_threads = 0
        for p in self.linear:
            var size = engine.plan.sizes[p]
            var cols = widths[p]
            var rows = size // cols
            if engine.packed(p):
                p_threads += size // 8
                p_entries.append(Int32(engine.offsets[p]))
                p_entries.append(Int32(rows))
                p_entries.append(Int32(cols))
                p_entries.append(Int32(p_threads))
            else:
                t_total += size
                t_entries.append(Int32(engine.offsets[p]))
                t_entries.append(Int32(rows))
                t_entries.append(Int32(cols))
                t_entries.append(Int32(t_total))
        self.trans_count = len(t_entries) // 4
        self.trans_total = t_total
        self.pack_count = len(p_entries) // 4
        self.pack_threads = p_threads
        self.trans_meta = engine.ctx.enqueue_create_buffer[DType.int32](
            max(len(t_entries), 4)
        )
        if len(t_entries):
            engine.ctx.enqueue_copy(self.trans_meta, t_entries.unsafe_ptr())
        self.pack_meta = engine.ctx.enqueue_create_buffer[DType.int32](
            max(len(p_entries), 4)
        )
        if len(p_entries):
            engine.ctx.enqueue_copy(self.pack_meta, p_entries.unsafe_ptr())
        if len(t_entries) or len(p_entries):
            engine.ctx.synchronize()

    def stage(
        self,
        engine: GpuEngine,
        params: List[Parameter],
        vectors: List[Vec],
        what: Int,
        slot: Int,
    ):
        """Fill pinned host buffer `slot` (0 weights, 1 transposes, 2 gradients) with part
        `what` of every owned parameter, and zeros elsewhere. `vectors` is the moving average
        or the gradients when `what` asks for them."""
        var dst = engine.host_weights.unsafe_ptr() if slot == 0 else (
            engine.host_transposes.unsafe_ptr() if slot
            == 1 else engine.host_grads.unsafe_ptr()
        )
        var cursor = 0
        for p in range(len(self.owned)):
            var off = engine.offsets[p]
            while cursor < off:
                dst[unsafe_offset=cursor] = 0
                cursor += 1
            var size = engine.plan.sizes[p]
            var at = dst.unsafe_offset(off)
            if not self.owned[p]:
                for i in range(size):
                    at[unsafe_offset=i] = 0
            elif what == O_VALUE:
                host_copy(at, params[p].value.unsafe_ptr(), size)
            elif what == O_FIRST:
                host_copy(at, params[p].first.unsafe_ptr(), size)
            elif what == O_SECOND:
                host_copy(at, params[p].second.unsafe_ptr(), size)
            else:
                host_copy(at, vectors[p].unsafe_ptr(), size)
            cursor = off + size
        while cursor < engine.total:
            dst[unsafe_offset=cursor] = 0
            cursor += 1

    def upload(
        self, engine: GpuEngine, params: List[Parameter], ema: List[Vec]
    ) raises:
        """Copy the owned parameters' moments and moving average to the device. The device
        weights must be current and no copy from the pinned buffers may be pending.
        """
        self.stage(engine, params, ema, O_FIRST, 0)
        self.stage(engine, params, ema, O_SECOND, 1)
        self.stage(engine, params, ema, O_EMA, 2)
        engine.ctx.enqueue_copy(self.first, engine.host_weights)
        engine.ctx.enqueue_copy(self.second, engine.host_transposes)
        engine.ctx.enqueue_copy(self.ema, engine.host_grads)
        engine.ctx.synchronize()

    def unstage(
        self,
        engine: GpuEngine,
        mut params: List[Parameter],
        mut vectors: List[Vec],
        what: Int,
        slot: Int,
    ):
        var src = engine.host_weights.unsafe_ptr() if slot == 0 else (
            engine.host_transposes.unsafe_ptr() if slot
            == 1 else engine.host_grads.unsafe_ptr()
        )
        for p in range(len(self.owned)):
            if not self.owned[p]:
                continue
            var size = engine.plan.sizes[p]
            var at = src.unsafe_offset(engine.offsets[p])
            if what == O_VALUE:
                host_copy(params[p].value.unsafe_ptr(), at, size)
            elif what == O_FIRST:
                host_copy(params[p].first.unsafe_ptr(), at, size)
            elif what == O_SECOND:
                host_copy(params[p].second.unsafe_ptr(), at, size)
            else:
                host_copy(vectors[p].unsafe_ptr(), at, size)

    def download(
        self, engine: GpuEngine, mut params: List[Parameter], mut ema: List[Vec]
    ) raises:
        """Copy the owned parameters, their moments and their moving average to the host.
        """
        engine.ctx.enqueue_copy(engine.host_weights, engine.weights)
        engine.ctx.enqueue_copy(engine.host_transposes, self.first)
        engine.ctx.enqueue_copy(engine.host_grads, self.second)
        engine.ctx.synchronize()
        self.unstage(engine, params, ema, O_VALUE, 0)
        self.unstage(engine, params, ema, O_FIRST, 1)
        self.unstage(engine, params, ema, O_SECOND, 2)
        engine.ctx.enqueue_copy(engine.host_grads, self.ema)
        engine.ctx.synchronize()
        self.unstage(engine, params, ema, O_EMA, 2)

    def merge(self, engine: GpuEngine, mut grads: List[Vec]) raises:
        """Move host gradients of owned parameters (none in a device minibatch) to the device:
        the device's gradients become their sum with `grads`, whose owned entries become 0.
        """
        engine.add_grads(grads)
        var params = List[Parameter]()
        self.stage(engine, params, grads, O_GRAD, 2)
        engine.ctx.enqueue_copy(engine.grads, engine.host_grads)
        engine.ctx.synchronize()
        for p in range(len(self.owned)):
            if self.owned[p]:
                for j in range(len(grads[p])):
                    grads[p][j] = 0

    def norm_squared(self, engine: GpuEngine) raises -> Float64:
        """The sum of the device gradients' squares: Float32 sums of NORM_SEG gradients on the
        device, added in order in Float64 on the host. The same gradients give the same bits.
        """
        engine.ctx.enqueue_function[k_sumsq](
            self.partial,
            engine.grads,
            Int32(engine.total),
            grid_dim=grid(self.segments),
            block_dim=BLOCK,
        )
        engine.ctx.enqueue_copy(
            engine.host_grads.create_sub_buffer[DType.float32](
                0, self.segments
            ),
            self.partial,
        )
        engine.ctx.synchronize()
        var part = engine.host_grads.unsafe_ptr()
        var sum: Float64 = 0
        for s in range(self.segments):
            sum += Float64(part[unsafe_offset=s])
        return sum

    def step(
        self,
        engine: GpuEngine,
        widths: List[Int],
        scale: Float32,
        lr: Float32,
        c1: Float32,
        c2: Float32,
    ) raises:
        """Adam on the device gradients scaled by `scale`, then the transposes of the linear
        weights. Leaves the device gradients zero."""
        engine.ctx.enqueue_function[k_adam](
            engine.weights,
            self.first,
            self.second,
            engine.grads,
            Int32(engine.total),
            scale,
            lr,
            c1,
            c2,
            grid_dim=grid(engine.total),
            block_dim=BLOCK,
        )
        if self.trans_count > 0:
            engine.ctx.enqueue_function[k_transpose_batch](
                engine.transposes,
                engine.weights,
                self.trans_meta,
                Int32(self.trans_count),
                Int32(self.trans_total),
                grid_dim=grid(self.trans_total),
                block_dim=BLOCK,
            )
        if self.pack_count > 0:
            pack_weights_batch(
                engine.ctx,
                engine.transposes,
                engine.weights,
                self.pack_meta,
                self.pack_count,
                self.pack_threads,
            )

    def average(self, engine: GpuEngine, decay: Float32) raises:
        engine.ctx.enqueue_function[k_ema](
            self.ema,
            engine.weights,
            Int32(engine.total),
            decay,
            grid_dim=grid(engine.total),
            block_dim=BLOCK,
        )
