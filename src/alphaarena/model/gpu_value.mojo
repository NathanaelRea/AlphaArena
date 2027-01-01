"""The value head on the device (model.gpu_value), for whole batches of `GpuEngine`.

Without it the CPU runs every frame's value head on a tape: the engine downloads every final
token and pooled row and uploads their gradients. Here the head reads the engine's final tokens
and pooled rows where they are and writes their gradients where the engine's backward pass
expects them; only each frame's value comes back, and only its gradient goes up.

For numeric and categorical fields the privileged input can be pooled before the gate.
A categorical field contributes one column per label. Its coefficient is the indicator for
that label and its weight is the projected category embedding. With
c[i, k] the k-th coefficient of entity i (1 for the type's bias, then its normalized privileged
fields), x[k] the matching weight (the type's private bias, then each field's projection), n the
entities of i's type in the frame, G and b the gate:

    sum over i of (sum over k of c[i, k] x[k]) * (1 + b + G token[i]) / n
        = sum over k of x[k] * (G (sum over i of c[i, k] token[i] / n) + (1 + b) sum over i of c[i, k] / n)

so a frame costs one gate row per coefficient column (a "group") rather than one per entity.
The CPU uploads c / n per token; everything else is on the device.

Like the engine, every sum runs in a fixed order with no atomics.
"""
from max.gpu.host import HostBuffer
from std.math import log, round
from .gpu_embed import project_categories, category_grads, put
from alphaarena.data import Frame
from .bf16 import fused_grad
from .gpu import (
    GpuEngine,
    FP,
    FM,
    IP,
    FBuf,
    IBuf,
    BLOCK,
    SUM_SEG,
    F_ROWS,
    F_POOLED,
    F_DROWS,
    F_DPOOLED,
    gid,
    tile,
    grid,
    aligned,
    linear,
    weight_grad,
    bias_grad,
    segment_floats,
    k_gelu,
    k_gelu_bwd,
    k_reduce,
)

# Each additional label costs a gate row per frame and a coefficient
# per token. Limit dense expansion for schemas with large vocabularies.
comptime MAX_VALUE_CATEGORIES = 64


# ---- Kernels. A group is (frame, coefficient column): g = frame * columns + column. ----


def k_value_sums[
    TW: Int
](
    sums: FM,
    mass: FM,
    rows: FP,
    coef: FP,
    gstart: IP,
    gcount: IP,
    kcol: IP,
    d: Int32,
    kw: Int32,
    k: Int32,
    groups: Int32,
):
    """sums[g] = the sum over the tokens i of group g of coef[i, column of g] * rows[i], and
    mass[g] = the sum of those coefficients."""
    comptime V = SIMD[DType.float32, TW]
    var index = gid()
    var cg = d // Int32(TW)
    if index >= groups * cg:
        return
    var g = index // cg
    var c = (index % cg) * Int32(TW)
    var first = gstart[unsafe_offset=g]
    var column = kcol[unsafe_offset=g % k]
    var acc = V(0)
    var total: Float32 = 0
    for i in range(gcount[unsafe_offset=g]):
        var w = coef[unsafe_offset=(first + i) * kw + column]
        acc += w * rows.unsafe_load[width=TW]((first + i) * d + c)
        total += w
    sums.unsafe_store(g * d + c, acc)
    if c == 0:
        mass[unsafe_offset=g] = total


def k_value_priv[
    TW: Int
](
    priv: FM,
    pre: FP,
    mass: FP,
    weights: FP,
    projected: FP,
    gate: FP,
    xoff: IP,
    d: Int32,
    k: Int32,
    frames: Int32,
):
    """Sum x[j] * (pre[g] + mass[g] * (1 + gate)) over the frame's groups.
    A negative xoff encodes -1 minus the offset into the projected table.
    """
    comptime V = SIMD[DType.float32, TW]
    var index = gid()
    var cg = d // Int32(TW)
    if index >= frames * cg:
        return
    var f = index // cg
    var c = (index % cg) * Int32(TW)
    var open = 1 + gate.unsafe_load[width=TW](c)
    var acc = V(0)
    for j in range(k):
        var g = f * k + j
        var off = xoff[unsafe_offset=j]
        var x = (
            weights.unsafe_load[width=TW](off + c) if off >= 0
            else projected.unsafe_load[width=TW](-1 - off + c)
        )
        acc += x * (
            pre.unsafe_load[width=TW](g * d + c) + mass[unsafe_offset=g] * open
        )
    priv.unsafe_store(f * d + c, acc)


def k_value_concat(dst: FM, pooled: FP, q: FP, d: Int32, frames: Int32):
    """dst[f] = the frame's pooled row followed by its privileged row."""
    var index = gid()
    if index >= frames * 2 * d:
        return
    var f = index // (2 * d)
    var c = index % (2 * d)
    if c < d:
        dst[unsafe_offset=index] = pooled[unsafe_offset=f * d + c]
    else:
        dst[unsafe_offset=index] = q[unsafe_offset=f * d + c - d]


def k_value_concat_bias(dst: FM, pooled: FP, bias: FP, d: Int32, frames: Int32):
    """When there are no privileged fields, V_PRIV = 0 so q = out_b for every frame."""
    var index = gid()
    if index >= frames * 2 * d:
        return
    var f = index // (2 * d)
    var c = index % (2 * d)
    if c < d:
        dst[unsafe_offset=index] = pooled[unsafe_offset=f * d + c]
    else:
        dst[unsafe_offset=index] = bias[unsafe_offset=c - d]


def k_value_split(dpooled: FM, dq: FM, dx: FP, d: Int32, frames: Int32):
    """The backward pass of `k_value_concat`. Both halves are written, not added.
    """
    var index = gid()
    if index >= frames * 2 * d:
        return
    var f = index // (2 * d)
    var c = index % (2 * d)
    if c < d:
        dpooled[unsafe_offset=f * d + c] = dx[unsafe_offset=index]
    else:
        dq[unsafe_offset=f * d + c - d] = dx[unsafe_offset=index]


def k_value_dgate(
    dg: FM, dpriv: FP, weights: FP, projected: FP, xoff: IP, d: Int32, k: Int32, groups: Int32
):
    """Multiply the frame gradient by the same vector as in k_value_priv."""
    var index = gid()
    if index >= groups * d:
        return
    var g = index // d
    var c = index % d
    var off = xoff[unsafe_offset=g % k]
    var x = (
        weights[unsafe_offset=off + c] if off >= 0
        else projected[unsafe_offset=-1 - off + c]
    )
    dg[unsafe_offset=index] = dpriv[unsafe_offset=(g // k) * d + c] * x


def k_value_xgrad_seg[
    TW: Int
](
    part: FM,
    dpriv: FP,
    pre: FP,
    mass: FP,
    gate: FP,
    d: Int32,
    k: Int32,
    frames: Int32,
):
    """part[s, j] = the sum over the frames f of segment s (SUM_SEG frames) of dpriv[f] *
    (pre[g] + mass[g] * (1 + gate)) for g = (f, j): the gradient of column j's weight.
    """
    comptime V = SIMD[DType.float32, TW]
    var index = gid()
    var seg = Int32(SUM_SEG)
    var cg = d // Int32(TW)
    var segs = (frames + seg - 1) // seg
    if index >= segs * k * cg:
        return
    var s = index // (k * cg)
    var rem = index % (k * cg)
    var j = rem // cg
    var c = (rem % cg) * Int32(TW)
    var open = 1 + gate.unsafe_load[width=TW](c)
    var acc = V(0)
    for f in range(s * seg, min(frames, (s + 1) * seg)):
        var g = f * k + j
        acc += dpriv.unsafe_load[width=TW](f * d + c) * (
            pre.unsafe_load[width=TW](g * d + c) + mass[unsafe_offset=g] * open
        )
    part.unsafe_store((s * k + j) * d + c, acc)


def k_value_xgrad_reduce(
    grads: FM, projected: FM, part: FP, xoff: IP, d: Int32, k: Int32, segs: Int32
):
    """Reduce segments in `k_reduce` order into parameter or projected-row gradients.
    """
    var e = gid()
    var size = k * d
    if e >= size:
        return
    var a0: Float32 = 0
    var a1: Float32 = 0
    var a2: Float32 = 0
    var a3: Float32 = 0
    var s: Int32 = 0
    while s + 4 <= segs:
        a0 += part[unsafe_offset=s * size + e]
        a1 += part[unsafe_offset=(s + 1) * size + e]
        a2 += part[unsafe_offset=(s + 2) * size + e]
        a3 += part[unsafe_offset=(s + 3) * size + e]
        s += 4
    if s < segs:
        a0 += part[unsafe_offset=s * size + e]
    if s + 1 < segs:
        a1 += part[unsafe_offset=(s + 1) * size + e]
    if s + 2 < segs:
        a2 += part[unsafe_offset=(s + 2) * size + e]
    var off = xoff[unsafe_offset=e // d]
    var grad = (a0 + a1) + (a2 + a3)
    if off >= 0:
        grads[unsafe_offset=off + e % d] += grad
    else:
        # dgate has already read the projected table. Each row belongs
        # to one column, so its gradient can overwrite it without atomics.
        projected[unsafe_offset=-1 - off + e % d] = grad


def k_value_bgrad_seg[
    TW: Int
](part: FM, dg: FP, mass: FP, d: Int32, groups: Int32):
    """part[s] = the sum over the groups g of segment s (SUM_SEG groups) of mass[g] * dg[g]:
    the gate bias's gradient."""
    comptime V = SIMD[DType.float32, TW]
    var index = gid()
    var seg = Int32(SUM_SEG)
    var cg = d // Int32(TW)
    var segs = (groups + seg - 1) // seg
    if index >= segs * cg:
        return
    var s = index // cg
    var c = (index % cg) * Int32(TW)
    var acc = V(0)
    for g in range(s * seg, min(groups, (s + 1) * seg)):
        acc += mass[unsafe_offset=g] * dg.unsafe_load[width=TW](g * d + c)
    part.unsafe_store(s * d + c, acc)


def k_value_rows[
    TW: Int
](
    drows: FM,
    ds: FP,
    coef: FP,
    tbase: IP,
    tn: IP,
    d: Int32,
    kw: Int32,
    tokens: Int32,
):
    """drows[i] = the sum over token i's columns j of coef[i, j] * ds[tbase[i] + j]; zero for a
    token with no columns. Every row is written."""
    comptime V = SIMD[DType.float32, TW]
    var index = gid()
    var cg = d // Int32(TW)
    if index >= tokens * cg:
        return
    var i = index // cg
    var c = (index % cg) * Int32(TW)
    var base = tbase[unsafe_offset=i]
    var acc = V(0)
    for j in range(tn[unsafe_offset=i]):
        acc += coef[unsafe_offset=i * kw + j] * ds.unsafe_load[width=TW](
            (base + j) * d + c
        )
    drows.unsafe_store(i * d + c, acc)


@fieldwise_init
struct ValueField(Copyable, Movable):
    """One privileged field. Numeric fields have a single weight vector.
    Categorical fields have a projection matrix and one parameter per label."""

    var column: Int
    var scaled: Bool
    var logarithm: Bool
    var scale: Float32
    var weight: Int
    var rows: List[Int]


@fieldwise_init
struct ValueType(Copyable, Movable):
    """One type's bias column followed by one column per numeric field
    and per category label. `first` indexes the bias across all types."""

    var entity: Int
    var width: Int
    var bias: Int
    var fields: List[ValueField]
    var first: Int
    var columns: Int


@fieldwise_init
struct ValuePlan(Copyable, Movable):
    """What the device value head runs, by index into `Net.params`. `on` is false when the
    head stays on the CPU (model.gpu_value off, or a schema this head does not cover).
    """

    var on: Bool
    var types: List[ValueType]
    var cat_width: Int
    var gate_w: Int
    var gate_b: Int
    var out_w: Int
    var out_b: Int
    var hidden_w: Int
    var hidden_b: Int
    var output_w: Int
    var output_b: Int

    def params(self) -> List[Int]:
        """The parameters whose gradients the head computes on the device (none when off).
        """
        var out = List[Int]()
        if not self.on:
            return out^
        for p in [
            self.gate_w,
            self.gate_b,
            self.out_w,
            self.out_b,
            self.hidden_w,
            self.hidden_b,
            self.output_w,
            self.output_b,
        ]:
            out.append(p)
        for ty in self.types:
            out.append(ty.bias)
            for field in ty.fields:
                out.append(field.weight)
                out.extend(field.rows[:])
        return out^


# Device float buffers, by slot.
comptime V_COEF = 0
comptime V_S = 1
comptime V_PRE = 2
comptime V_MASS = 3
comptime V_PRIV = 4
comptime V_Q = 5
comptime V_XCAT = 6
comptime V_ZH = 7
comptime V_AH = 8
comptime V_OUT = 9
comptime V_DOUT = 10
comptime V_DAH = 11
comptime V_DZH = 12
comptime V_DXCAT = 13
comptime V_DQ = 14
comptime V_DPRIV = 15
comptime V_DG = 16
comptime V_DS = 17
comptime V_PART = 18
comptime V_PART2 = 19
comptime V_COUNT = 20
# Pinned host float buffers and index arrays.
comptime VH_COEF = 0
comptime VH_OUT = 1
comptime VH_DOUT = 2
comptime VH_COUNT = 3
comptime VI_XOFF = 0
comptime VI_KCOL = 1
comptime VI_GSTART = 2
comptime VI_GCOUNT = 3
comptime VI_TBASE = 4
comptime VI_TN = 5
comptime VI_COUNT = 6

comptime VALUE_SHARE = 16
"""The head's device arena is this fraction of the engine's (its host and index arenas a
quarter of that), on top of it: with two engines sharing four fifths of the process's memory
cap, their heads take another twentieth."""


struct GpuValue(Movable):
    var plan: ValuePlan
    var d: Int
    var hidden: Int
    var k: Int
    """Coefficient columns over all types: the groups of one frame."""
    var nc: Int
    """Number of projected category rows."""
    var np: Int
    """Number of private categorical projection matrices."""
    var kw: Int
    """Coefficients stored per token: the most columns of any one type."""
    var capacity: Int
    """Floats in the device arena, fixed when it is allocated at the first batch."""
    var arena: List[FBuf]
    var host_arena: List[HostBuffer[DType.float32]]
    var ints: List[IBuf]
    var host_ints: List[HostBuffer[DType.int32]]
    # The current batch.
    var frames: Int
    var tokens: Int
    var fbuf: List[FBuf]
    var host_at: List[Int]
    var int_at: List[Int]
    var int_size: List[Int]

    def __init__(out self, plan: ValuePlan, d: Int, hidden: Int):
        self.plan = plan.copy()
        self.d = d
        self.hidden = hidden
        self.k = 0
        self.kw = 0
        self.nc = 0
        self.np = 0
        for ty in plan.types:
            self.k += ty.columns
            self.kw = max(self.kw, ty.columns)
            for field in ty.fields:
                if len(field.rows):
                    self.nc += len(field.rows)
                    self.np += 1
        self.capacity = 0
        self.arena = []
        self.host_arena = []
        self.ints = []
        self.host_ints = []
        self.frames = 0
        self.tokens = 0
        self.fbuf = []
        self.host_at = []
        self.int_at = []
        self.int_size = []

    def on(self) -> Bool:
        return self.plan.on

    def input_size(self, tokens: Int) -> Int:
        # Upload the category offsets with the coefficients in one copy.
        return tokens * self.kw + 2 * (self.nc + self.np)

    def category_meta(self) raises -> FBuf:
        return self.fbuf[V_COEF].create_sub_buffer[DType.float32](
            self.tokens * self.kw, 2 * (self.nc + self.np)
        )

    def projected(self) raises -> FBuf:
        # Use the unused end of the coefficient buffer for the device-only
        # table. For numeric-only plans the extra argument is never read.
        if not self.nc:
            return self.fbuf[V_COEF].create_sub_buffer[DType.float32](0, 16)
        return self.fbuf[V_COEF].create_sub_buffer[DType.float32](
            aligned(self.input_size(self.tokens)), self.nc * self.d
        )

    def sizes(self, frames: Int, tokens: Int) -> List[Int]:
        """The length of every device buffer (V_*) for a batch of this shape."""
        var d = self.d
        var hidden = self.hidden
        var groups = frames * self.k
        var out = List[Int](length=V_COUNT, fill=0)
        out[V_COEF] = aligned(self.input_size(tokens)) + self.nc * d
        for slot in [V_S, V_PRE, V_DG, V_DS]:
            out[slot] = groups * d
        out[V_MASS] = groups
        for slot in [V_PRIV, V_Q, V_DQ, V_DPRIV]:
            out[slot] = frames * d
        out[V_XCAT] = 2 * frames * d
        out[V_DXCAT] = 2 * frames * d
        for slot in [V_ZH, V_AH, V_DAH, V_DZH]:
            out[slot] = frames * hidden
        out[V_OUT] = frames
        out[V_DOUT] = frames
        var sums = (frames + SUM_SEG - 1) // SUM_SEG
        var part = sums * self.k * d
        for size in [hidden, hidden * 2 * d, d * d]:
            part = max(part, segment_floats(frames, size))
        part = max(part, segment_floats(groups, d * d))
        out[V_PART] = part
        out[V_PART2] = max(
            sums * max(hidden, d), (groups + SUM_SEG - 1) // SUM_SEG * d
        )
        for slot in range(V_COUNT):
            out[slot] = max(out[slot], 16)
        return out^

    def host_sizes(self, frames: Int, tokens: Int) -> List[Int]:
        return [max(self.input_size(tokens), 16), max(frames, 16), max(frames, 16)]

    def int_sizes(self, frames: Int, tokens: Int) -> List[Int]:
        var groups = max(frames * self.k, 16)
        var columns = max(self.k, 16)
        return [
            columns,
            columns,
            groups,
            groups,
            max(tokens, 16),
            max(tokens, 16),
        ]

    def fits(self, engine_capacity: Int, frames: Int, tokens: Int) -> Bool:
        """Whether a batch of this shape fits the head's arenas, for an engine whose arena
        holds `engine_capacity` floats. Always true when the head is on the CPU.
        """
        if not self.plan.on:
            return True
        var capacity = (
            self.capacity if len(self.arena)
            > 0 else engine_capacity // VALUE_SHARE
        )
        var floats = 0
        for size in self.sizes(frames, tokens):
            floats += aligned(size)
        var host = 0
        for size in self.host_sizes(frames, tokens):
            host += aligned(size)
        var ints = 0
        for size in self.int_sizes(frames, tokens):
            ints += aligned(size)
        return (
            floats <= capacity
            and host <= capacity // 4
            and ints <= capacity // 4
        )

    def reserve(mut self, engine: GpuEngine) raises:
        """Allocate the arenas, once."""
        if len(self.arena):
            return
        self.capacity = max(engine.capacity // VALUE_SHARE, 64)
        self.arena.append(
            engine.ctx.enqueue_create_buffer[DType.float32](self.capacity)
        )
        self.host_arena.append(
            engine.ctx.enqueue_create_host_buffer[DType.float32](
                self.capacity // 4
            )
        )
        self.ints.append(
            engine.ctx.enqueue_create_buffer[DType.int32](self.capacity // 4)
        )
        self.host_ints.append(
            engine.ctx.enqueue_create_host_buffer[DType.int32](
                self.capacity // 4
            )
        )

    def host(self, slot: Int) -> FM:
        """The pinned host buffer `slot` (VH_*) of the current batch."""
        return (
            self.host_arena[0]
            .unsafe_ptr()
            .unsafe_mut_cast[True]()
            .unsafe_origin_cast[MutAnyOrigin]()
            .unsafe_offset(self.host_at[slot])
        )

    def values(self) -> FM:
        """Each frame's value-head output, after `forward`."""
        return self.host(VH_OUT)

    def value_grads(self) -> FM:
        """Where the caller writes the gradient of each frame's value-head output before
        `backward`."""
        return self.host(VH_DOUT)

    def index(self, section: Int) raises -> IBuf:
        return self.ints[0].create_sub_buffer[DType.int32](
            self.int_at[section], self.int_size[section]
        )

    def begin(
        mut self,
        engine: GpuEngine,
        frames: List[Pointer[Frame, ImmutAnyOrigin]],
    ) raises -> Int:
        """Lay out the batch `engine.begin` just laid out: size the buffers and return
        the number of indices to upload. The caller then fills each frame's coefficients (`fill`). It raises
        for a frame whose privileged entity types do not have the schema's fields.
        """
        var count = len(frames)
        var tokens = engine.tokens
        self.reserve(engine)
        if not self.fits(engine.capacity, count, tokens):
            raise Error(
                String(
                    "A batch of ",
                    count,
                    " frames (",
                    tokens,
                    (
                        " tokens) does not fit the value head's device memory;"
                        " raise train.device_memory_mb or"
                        " train.actor_device_memory_mb"
                    ),
                )
            )
        self.frames = count
        self.tokens = tokens
        self.fbuf = []
        var at = 0
        for size in self.sizes(count, tokens):
            self.fbuf.append(
                self.arena[0].create_sub_buffer[DType.float32](at, size)
            )
            at += aligned(size)
        self.host_at = []
        at = 0
        for size in self.host_sizes(count, tokens):
            self.host_at.append(at)
            at += aligned(size)
        self.int_at = []
        self.int_size = self.int_sizes(count, tokens)
        at = 0
        for size in self.int_size:
            self.int_at.append(at)
            at += aligned(size)
        var k = self.k
        if k == 0:
            return 0
        var ip = self.host_ints[0].unsafe_ptr()
        var meta = self.host(VH_COEF).unsafe_offset(tokens * self.kw)
        var cat = 0
        var proj = 2 * self.nc
        for ty in self.plan.types:
            var xoff = self.int_at[VI_XOFF] + ty.first
            ip[unsafe_offset=xoff] = Int32(engine.offsets[ty.bias])
            for j in range(ty.columns):
                ip[unsafe_offset=self.int_at[VI_KCOL] + ty.first + j] = Int32(j)
            var col = 1
            for field in ty.fields:
                var w = engine.offsets[field.weight]
                if not len(field.rows):
                    ip[unsafe_offset=xoff + col] = Int32(w)
                    col += 1
                    continue
                put(meta, proj, cat)
                for row in field.rows:
                    put(meta, 2 * cat, engine.offsets[row])
                    put(meta, 2 * cat + 1, w)
                    # Negative offsets select the private projection table.
                    ip[unsafe_offset=xoff + col] = Int32(-1 - cat * self.d)
                    cat += 1
                    col += 1
                put(meta, proj + 1, cat)
                proj += 2
        for i in range(tokens):
            ip[unsafe_offset=self.int_at[VI_TBASE] + i] = 0
            ip[unsafe_offset=self.int_at[VI_TN] + i] = 0
        for f in range(count):
            ref frame = frames[f][]
            var starts = List[Int]()
            var total = engine.token_at[f]
            for e in frame.entities:
                starts.append(total)
                total += len(e.ids)
            for ty in self.plan.types:
                var n = len(frame.entities[ty.entity].ids)
                if len(frame.entities[ty.entity].fields) != n * ty.width:
                    raise Error("Frame entity fields do not match model schema")
                var first = starts[ty.entity]
                var columns = ty.columns
                for j in range(columns):
                    var g = f * k + ty.first + j
                    ip[unsafe_offset=self.int_at[VI_GSTART] + g] = Int32(first)
                    ip[unsafe_offset=self.int_at[VI_GCOUNT] + g] = Int32(n)
                for i in range(n):
                    ip[unsafe_offset=self.int_at[VI_TBASE] + first + i] = Int32(
                        f * k + ty.first
                    )
                    ip[unsafe_offset=self.int_at[VI_TN] + first + i] = Int32(
                        columns
                    )
        return at

    def upload_indices(self, engine: GpuEngine, at: Int) raises:
        engine.ctx.enqueue_copy(
            self.ints[0].create_sub_buffer[DType.int32](0, at),
            self.host_ints[0].create_sub_buffer[DType.int32](0, at),
        )

    def fill(self, frame: Frame, first: Int):
        """Write the coefficients of `frame`, whose first token is row `first` of the batch:
        per entity of a privileged type, 1 / n then each normalized field / n. Frames write
        disjoint rows, so threads can fill them at once."""
        if self.k == 0:
            return
        var coef = self.host(VH_COEF)
        var row = first
        var at = 0
        for ty in range(len(frame.entities)):
            ref e = frame.entities[ty]
            var n = len(e.ids)
            if at < len(self.plan.types) and self.plan.types[at].entity == ty:
                ref owner = self.plan.types[at]
                at += 1
                var share = 1 / Float32(max(n, 1))
                for i in range(n):
                    var base = (row + i) * self.kw
                    coef[unsafe_offset=base] = share
                    var col = base + 1
                    for field in owner.fields:
                        var v = e.fields[i * owner.width + field.column]
                        var labels = len(field.rows)
                        if labels:
                            var id = min(max(0, Int(round(v))), labels - 1)
                            for j in range(labels):
                                coef[unsafe_offset=col + j] = (
                                    share if j == id else Float32(0)
                                )
                            col += labels
                            continue
                        if field.scaled:
                            v /= field.scale
                        if field.logarithm:
                            var sign: Float32 = -1 if v < 0 else 1
                            v = sign * log(1 + abs(v))
                        coef[unsafe_offset=col] = v * share
                        col += 1
            row += n

    def forward(
        self,
        mut engine: GpuEngine,
        device_loss: Bool = False,
        record: Bool = True,
    ) raises:
        """The value head of the batch `engine.forward` just ran, from its final tokens and
        pooled rows on the device. Afterwards `values` holds each frame's output. It waits
        for the device, so the engine's own outputs are ready too."""
        var d = self.d
        var hidden = self.hidden
        var frames = self.frames
        var tokens = self.tokens
        var k = self.k
        var groups = frames * k
        var td = tile(d)
        if frames == 0:
            engine.ctx.synchronize()
            return
        if groups > 0:
            engine.ctx.enqueue_copy(
                self.fbuf[V_COEF].create_sub_buffer[DType.float32](
                    0, self.input_size(tokens)
                ),
                self.host_arena[0].create_sub_buffer[DType.float32](
                    self.host_at[VH_COEF], self.input_size(tokens)
                ),
            )
            var projected = self.projected()
            if self.nc:
                project_categories(
                    engine.ctx, projected, self.category_meta(), engine.weights,
                    self.nc, d, self.plan.cat_width,
                )
            comptime for TW in [1, 4, 8]:
                if td == TW:
                    engine.ctx.enqueue_function[k_value_sums[TW]](
                        self.fbuf[V_S],
                        self.fbuf[V_MASS],
                        engine.fbuf[F_ROWS],
                        self.fbuf[V_COEF],
                        self.index(VI_GSTART),
                        self.index(VI_GCOUNT),
                        self.index(VI_KCOL),
                        Int32(d),
                        Int32(self.kw),
                        Int32(k),
                        Int32(groups),
                        grid_dim=grid(groups * (d // TW)),
                        block_dim=BLOCK,
                    )
            linear(
                engine.ctx,
                self.fbuf[V_PRE],
                self.fbuf[V_S],
                engine.transposed(self.plan.gate_w),
                self.fbuf[V_S],
                self.fbuf[V_S],
                d,
                d,
                groups,
                1,
                engine.bf16,
                engine.packed(self.plan.gate_w),
            )
            comptime for TW in [1, 4, 8]:
                if td == TW:
                    engine.ctx.enqueue_function[k_value_priv[TW]](
                        self.fbuf[V_PRIV],
                        self.fbuf[V_PRE],
                        self.fbuf[V_MASS],
                        engine.weights,
                        projected,
                        engine.weight(self.plan.gate_b),
                        self.index(VI_XOFF),
                        Int32(d),
                        Int32(k),
                        Int32(frames),
                        grid_dim=grid(frames * (d // TW)),
                        block_dim=BLOCK,
                    )
            linear(
                engine.ctx,
                self.fbuf[V_Q],
                self.fbuf[V_PRIV],
                engine.transposed(self.plan.out_w),
                engine.weight(self.plan.out_b),
                self.fbuf[V_PRIV],
                d,
                d,
                frames,
                0,
                engine.bf16,
                engine.packed(self.plan.out_w),
            )
            engine.ctx.enqueue_function[k_value_concat](
                self.fbuf[V_XCAT],
                engine.fbuf[F_POOLED],
                self.fbuf[V_Q],
                Int32(d),
                Int32(frames),
                grid_dim=grid(frames * 2 * d),
                block_dim=BLOCK,
            )
        else:
            engine.ctx.enqueue_function[k_value_concat_bias](
                self.fbuf[V_XCAT],
                engine.fbuf[F_POOLED],
                engine.weight(self.plan.out_b),
                Int32(d),
                Int32(frames),
                grid_dim=grid(frames * 2 * d),
                block_dim=BLOCK,
            )
        var fuse_val = engine.packed(self.plan.hidden_w)
        linear(
            engine.ctx,
            self.fbuf[V_AH if fuse_val else V_ZH],
            self.fbuf[V_XCAT],
            engine.transposed(self.plan.hidden_w),
            engine.weight(self.plan.hidden_b),
            self.fbuf[V_ZH],
            hidden,
            2 * d,
            frames,
            (5 if record else 4) if fuse_val else 0,
            engine.bf16,
            fuse_val,
        )
        if not fuse_val:
            engine.ctx.enqueue_function[k_gelu](
                self.fbuf[V_AH],
                self.fbuf[V_ZH],
                Int32(frames * hidden),
                grid_dim=grid(frames * hidden),
                block_dim=BLOCK,
            )
        linear(
            engine.ctx,
            self.fbuf[V_OUT],
            self.fbuf[V_AH],
            engine.transposed(self.plan.output_w),
            engine.weight(self.plan.output_b),
            self.fbuf[V_AH],
            1,
            hidden,
            frames,
            0,
        )
        engine.mark(5)
        if device_loss:
            return
        engine.ctx.enqueue_copy(
            self.host_arena[0].create_sub_buffer[DType.float32](
                self.host_at[VH_OUT], frames
            ),
            self.fbuf[V_OUT].create_sub_buffer[DType.float32](0, frames),
        )
        engine.ctx.synchronize()
        engine.mark(6)

    def dense_backward(
        self,
        engine: GpuEngine,
        dx: Int,
        dy: Int,
        x: Int,
        w: Int,
        b: Int,
        rows: Int,
        cols: Int,
    ) raises:
        """Gradients of the layer y = x W^T + b over the frames: its weight and bias, then its
        input into `dx`."""
        if (
            engine.bf16
            and self.frames > 0
            and rows % 128 == 0
            and cols % 128 == 0
        ):
            fused_grad(
                engine.ctx,
                engine.grad(w),
                engine.grad(b),
                self.fbuf[V_PART],
                self.fbuf[V_PART2],
                self.fbuf[dy],
                self.fbuf[x],
                rows,
                cols,
                self.frames,
            )
        else:
            weight_grad(
                engine.ctx,
                engine.grad(w),
                self.fbuf[V_PART],
                self.fbuf[dy],
                self.fbuf[x],
                rows,
                cols,
                self.frames,
                engine.bf16,
            )
            bias_grad(
                engine.ctx,
                engine.grad(b),
                self.fbuf[V_PART2],
                self.fbuf[dy],
                rows,
                self.frames,
            )
        linear(
            engine.ctx,
            self.fbuf[dx],
            self.fbuf[dy],
            engine.backward_weight(w),
            self.fbuf[dy],
            self.fbuf[dy],
            cols,
            rows,
            self.frames,
            1,
            engine.bf16,
            engine.packed(w),
        )

    def backward(self, mut engine: GpuEngine, device_loss: Bool = False) raises:
        """The backward pass of the last `forward`, given `value_grads`. The head's weight
        gradients are added to the engine's accumulators, and the engine's F_DROWS and
        F_DPOOLED are written (not added to) with the gradients of every final token and
        pooled row, where `engine.backward` then reads them. Nothing waits for the device.
        """
        var d = self.d
        var hidden = self.hidden
        var frames = self.frames
        var tokens = self.tokens
        var k = self.k
        var groups = frames * k
        var td = tile(d)
        if frames == 0:
            return
        engine.mark(-1)
        if not device_loss:
            engine.ctx.enqueue_copy(
                self.fbuf[V_DOUT].create_sub_buffer[DType.float32](0, frames),
                self.host_arena[0].create_sub_buffer[DType.float32](
                    self.host_at[VH_DOUT], frames
                ),
            )
        self.dense_backward(
            engine,
            V_DAH,
            V_DOUT,
            V_AH,
            self.plan.output_w,
            self.plan.output_b,
            1,
            hidden,
        )
        engine.ctx.enqueue_function[k_gelu_bwd](
            self.fbuf[V_DZH],
            self.fbuf[V_DAH],
            self.fbuf[V_ZH],
            Int32(frames * hidden),
            grid_dim=grid(frames * hidden),
            block_dim=BLOCK,
        )
        self.dense_backward(
            engine,
            V_DXCAT,
            V_DZH,
            V_XCAT,
            self.plan.hidden_w,
            self.plan.hidden_b,
            hidden,
            2 * d,
        )
        engine.ctx.enqueue_function[k_value_split](
            engine.fbuf[F_DPOOLED],
            self.fbuf[V_DQ],
            self.fbuf[V_DXCAT],
            Int32(d),
            Int32(frames),
            grid_dim=grid(frames * 2 * d),
            block_dim=BLOCK,
        )
        if groups > 0:
            self.dense_backward(
                engine,
                V_DPRIV,
                V_DQ,
                V_PRIV,
                self.plan.out_w,
                self.plan.out_b,
                d,
                d,
            )
            var segs = (frames + SUM_SEG - 1) // SUM_SEG
            var group_segs = (groups + SUM_SEG - 1) // SUM_SEG
            var projected = self.projected()
            engine.ctx.enqueue_function[k_value_dgate](
                self.fbuf[V_DG],
                self.fbuf[V_DPRIV],
                engine.weights,
                projected,
                self.index(VI_XOFF),
                Int32(d),
                Int32(k),
                Int32(groups),
                grid_dim=grid(groups * d),
                block_dim=BLOCK,
            )
            comptime for TW in [1, 4, 8]:
                if td == TW:
                    engine.ctx.enqueue_function[k_value_xgrad_seg[TW]](
                        self.fbuf[V_PART],
                        self.fbuf[V_DPRIV],
                        self.fbuf[V_PRE],
                        self.fbuf[V_MASS],
                        engine.weight(self.plan.gate_b),
                        Int32(d),
                        Int32(k),
                        Int32(frames),
                        grid_dim=grid(segs * k * (d // TW)),
                        block_dim=BLOCK,
                    )
            engine.ctx.enqueue_function[k_value_xgrad_reduce](
                engine.grads,
                projected,
                self.fbuf[V_PART],
                self.index(VI_XOFF),
                Int32(d),
                Int32(k),
                Int32(segs),
                grid_dim=grid(k * d),
                block_dim=BLOCK,
            )
            if self.nc:
                category_grads(
                    engine.ctx, engine.grads, projected, self.category_meta(),
                    engine.weights, self.nc, self.np, d, self.plan.cat_width,
                )
            comptime for TW in [1, 4, 8]:
                if td == TW:
                    engine.ctx.enqueue_function[k_value_bgrad_seg[TW]](
                        self.fbuf[V_PART2],
                        self.fbuf[V_DG],
                        self.fbuf[V_MASS],
                        Int32(d),
                        Int32(groups),
                        grid_dim=grid(group_segs * (d // TW)),
                        block_dim=BLOCK,
                    )
            engine.ctx.enqueue_function[k_reduce](
                engine.grad(self.plan.gate_b),
                self.fbuf[V_PART2],
                Int32(d),
                Int32(group_segs),
                grid_dim=grid(d),
                block_dim=BLOCK,
            )
            weight_grad(
                engine.ctx,
                engine.grad(self.plan.gate_w),
                self.fbuf[V_PART],
                self.fbuf[V_DG],
                self.fbuf[V_S],
                d,
                d,
                groups,
                engine.bf16,
            )
            linear(
                engine.ctx,
                self.fbuf[V_DS],
                self.fbuf[V_DG],
                engine.backward_weight(self.plan.gate_w),
                self.fbuf[V_DG],
                self.fbuf[V_DG],
                d,
                d,
                groups,
                1,
                engine.bf16,
                engine.packed(self.plan.gate_w),
            )
            comptime for TW in [1, 4, 8]:
                if td == TW:
                    engine.ctx.enqueue_function[k_value_rows[TW]](
                        engine.fbuf[F_DROWS],
                        self.fbuf[V_DS],
                        self.fbuf[V_COEF],
                        self.index(VI_TBASE),
                        self.index(VI_TN),
                        Int32(d),
                        Int32(self.kw),
                        Int32(tokens),
                        grid_dim=grid(tokens * (d // TW)),
                        block_dim=BLOCK,
                    )
        else:
            # With no privileged fields, V_PRIV = 0 so d(out_w) = 0 and F_DROWS = 0.
            bias_grad(
                engine.ctx,
                engine.grad(self.plan.out_b),
                self.fbuf[V_PART2],
                self.fbuf[V_DQ],
                d,
                frames,
            )
            engine.fbuf[F_DROWS].create_sub_buffer[DType.float32](
                0, tokens * d
            ).enqueue_fill(Float32(0))
        engine.mark(8)
