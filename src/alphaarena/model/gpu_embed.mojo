"""Batched token and action embeddings. The host supplies a sparse list of
(weight row, coefficient) pairs per token. Categories share a small table
of projected vectors. Backpropagation gathers the uses of each parameter
in token order and reduces them in fixed-size segments without atomics.
"""
from max.gpu import block_idx, thread_idx, block_dim
from max.gpu.host import DeviceContext, DeviceBuffer
from std.memory import bitcast

comptime FBuf = DeviceBuffer[DType.float32]
comptime FP = Pointer[Float32, ImmutAnyOrigin]
comptime FM = Pointer[Float32, MutAnyOrigin]
comptime SEG = 64
comptime BLOCK = 128


@always_inline
def index() -> Int32:
    return Int32(block_idx.x * block_dim.x + thread_idx.x)


@always_inline
def get(p: FP, offset: Int32) -> Int32:
    return bitcast[DType.int32](p[unsafe_offset=offset])


@always_inline
def put(p: FM, offset: Int, value: Int):
    p[unsafe_offset=offset] = bitcast[DType.float32](Int32(value))


def grid(n: Int) -> Int:
    return (n + BLOCK - 1) // BLOCK


def k_project[CAT: Int](proj: FM, x: FP, w: FP, nc: Int32, d: Int32):
    var i = index()
    if i >= nc * d:
        return
    var p = get(x, 2 * (i // d))
    var mat = get(x, 2 * (i // d) + 1)
    var a = w.unsafe_load[width=CAT](p)
    var b = w.unsafe_load[width=CAT](mat + i % d * Int32(CAT))
    proj[unsafe_offset=i] = (a * b).reduce_add()


def k_project_gen(proj: FM, x: FP, w: FP, nc: Int32, d: Int32, cat: Int32):
    var i = index()
    if i >= nc * d:
        return
    var p = get(x, 2 * (i // d))
    var mat = get(x, 2 * (i // d) + 1) + i % d * cat
    var sum: Float32 = 0
    for k in range(cat):
        sum += w[unsafe_offset=p + k] * w[unsafe_offset=mat + k]
    proj[unsafe_offset=i] = sum


# Compute adjacent channels together. One thread can reuse the sparse
# row, coefficient and parameter addresses without changing reduction order.
def k_embed[V: Int](
    tokens: FM,
    actions: FM,
    original: FM,
    save: Int32,
    x: FP,
    proj: FP,
    w: FP,
    d: Int32,
    nt: Int32,
    nr: Int32,
    base: Int32,
    token_stride: Int32,
    action_stride: Int32,
):
    var i = index() * Int32(V)
    if i >= nr * d:
        return
    var row = i // d
    var at = (
        base + row * token_stride if row
        < nt else base + nt * token_stride + (row - nt) * action_stride
    )
    var count = get(x, at)
    var c = i % d
    var total = SIMD[DType.float32, V](0)
    for k in range(count):
        var p = get(x, at + 1 + 2 * k)
        var value = x[unsafe_offset=at + 2 + 2 * k]
        if p >= 0:
            total += value * w.unsafe_load[width=V](p + c)
        else:
            total += proj.unsafe_load[width=V]((-1 - p) * d + c)
    if i < nt * d:
        tokens.unsafe_store(i, total)
        if save != 0:
            original.unsafe_store(i, total)
    else:
        actions.unsafe_store(i - nt * d, total)


def k_parts[V: Int](
    part: FM,
    x: FP,
    dt: FP,
    da: FP,
    d: Int32,
    nt: Int32,
    token_stride: Int32,
    action_stride: Int32,
    base: Int32,
    segments: Int32,
    ns: Int32,
):
    var i = index() * Int32(V)
    if i >= ns * d:
        return
    var desc = segments + (i // d) * 2
    var begin = get(x, desc)
    var end = get(x, desc + 1)
    var c = i % d
    var act_base = base + nt * token_stride
    var sum = SIMD[DType.float32, V](0)
    for j in range(begin, end):
        var edge = get(x, j)
        var a = x[unsafe_offset=edge + 1]
        if edge < act_base:
            var row = (edge - base) // token_stride
            sum += a * dt.unsafe_load[width=V](row * d + c)
        else:
            var arow = (edge - act_base) // action_stride
            sum += a * da.unsafe_load[width=V](arow * d + c)
    part.unsafe_store(i, sum)


def k_combine(
    grads: FM, proj: FM, x: FP, part: FP, d: Int32, groups: Int32, ng: Int32
):
    var i = index()
    if i >= ng * d:
        return
    var desc = groups + (i // d) * 3
    var p = get(x, desc)
    var begin = get(x, desc + 1)
    var end = get(x, desc + 2)
    var c = i % d
    var sum: Float32 = 0
    for j in range(begin, end):
        sum += part[unsafe_offset=j * d + c]
    if p >= 0:
        grads[unsafe_offset=p + c] += sum
    else:
        proj[unsafe_offset=(-1 - p) * d + c] = sum


def k_category_grad(
    grads: FM, proj: FP, x: FP, w: FP, nc: Int32, d: Int32, cat: Int32
):
    var i = index()
    if i >= nc * cat:
        return
    var row = i // cat
    var dim = i % cat
    var p = get(x, 2 * row)
    var mat = get(x, 2 * row + 1)
    var sum: Float32 = 0
    for t in range(d):
        sum += proj[unsafe_offset=row * d + t] * w[unsafe_offset=mat + t * cat + dim]
    grads[unsafe_offset=p + dim] += sum


def k_projection_grad(
    grads: FM, proj: FP, x: FP, w: FP, nc: Int32, np: Int32, d: Int32, cat: Int32
):
    var i = index()
    var size = d * cat
    if i >= np * size:
        return
    var desc = 2 * nc + 2 * (i // size)
    var start = get(x, desc)
    var end = get(x, desc + 1)
    var mat = get(x, 2 * start + 1)
    var j = i % size
    var sum: Float32 = 0
    for t in range(start, end):
        var p = get(x, 2 * t)
        sum += proj[unsafe_offset=t * d + j // cat] * w[unsafe_offset=p + j % cat]
    grads[unsafe_offset=mat + j] += sum


def project_categories(
    ctx: DeviceContext, temp: FBuf, x: FBuf, w: FBuf, nc: Int, d: Int, cw: Int
) raises:
    """Project each category once. The first nc pairs in x give the
    embedding and projection offsets in w, encoded as Int32."""
    if nc:
        var launched = False
        comptime for CAT in [4, 8, 16, 32]:
            if cw == CAT:
                ctx.enqueue_function[k_project[CAT]](
                    temp,
                    x,
                    w,
                    Int32(nc),
                    Int32(d),
                    grid_dim=grid(nc * d),
                    block_dim=BLOCK,
                )
                launched = True
        if not launched:
            ctx.enqueue_function[k_project_gen](
                temp,
                x,
                w,
                Int32(nc),
                Int32(d),
                Int32(cw),
                grid_dim=grid(nc * d),
                block_dim=BLOCK,
            )


def category_grads(
    ctx: DeviceContext,
    grads: FBuf,
    temp: FBuf,
    x: FBuf,
    w: FBuf,
    nc: Int,
    np: Int,
    d: Int,
    cw: Int,
) raises:
    """Backpropagate the projected rows in temp. After the nc offset pairs
    in x, each projection has a [start, end) range of category rows."""
    if nc:
        ctx.enqueue_function[k_category_grad](
            grads,
            temp,
            x,
            w,
            Int32(nc),
            Int32(d),
            Int32(cw),
            grid_dim=grid(nc * cw),
            block_dim=BLOCK,
        )
        ctx.enqueue_function[k_projection_grad](
            grads,
            temp,
            x,
            w,
            Int32(nc),
            Int32(np),
            Int32(d),
            Int32(cw),
            grid_dim=grid(np * d * cw),
            block_dim=BLOCK,
        )


struct Embeddings(Movable):
    var stride: Int
    var token_stride: Int
    var action_stride: Int
    var cat_width: Int
    var params: List[Int]
    var targets: List[Int]
    var cats: List[Int]
    var projections: List[Int]
    var edges: List[List[Int32]]
    var touched: List[Int]
    var is_touched: List[Bool]
    var chunk_edges: List[List[List[Int32]]]
    var record: Bool
    var segments: Int
    var groups: Int
    var used: Int
    var ns: Int
    var ng: Int

    def __init__(out self):
        self.stride = 0
        self.token_stride = 0
        self.action_stride = 0
        self.cat_width = 0
        self.params = []
        self.targets = []
        self.cats = []
        self.projections = []
        self.edges = []
        self.touched = []
        self.is_touched = []
        self.chunk_edges = []
        self.record = False
        self.segments = 0
        self.groups = 0
        self.used = 0
        self.ns = 0
        self.ng = 0

    def configure(mut self, offsets: List[Int], cat_width: Int = 16):
        self.token_stride = 3
        self.action_stride = 5
        self.stride = 5
        self.cat_width = cat_width
        self.targets = List[Int](length=len(offsets), fill=-1)
        self.is_touched = List[Bool](length=len(offsets), fill=False)
        for _ in range(len(offsets)):
            self.edges.append(List[Int32]())

    def include_param(mut self, p: Int, offset: Int):
        if self.targets[p] == -1:
            self.params.append(p)
            self.targets[p] = offset

    def category(
        mut self, projection: Int, rows: List[Int], offsets: List[Int]
    ):
        if self.targets[projection] != -1 or not len(rows):
            return
        self.include_param(projection, offsets[projection])
        self.projections.append(len(self.cats) // 2)
        for row in rows:
            self.include_param(row, offsets[row])
            self.targets[row] = -2 - len(self.cats) // 2
            self.cats.append(offsets[row])
            self.cats.append(offsets[projection])
        self.projections.append(len(self.cats) // 2)

    def base(self) -> Int:
        return len(self.cats) + len(self.projections)

    def max_edges(self, nt: Int, na: Int) -> Int:
        return nt * (self.token_stride // 2) + na * (self.action_stride // 2)

    def max_segments(self, nt: Int, na: Int) -> Int:
        var edges = self.max_edges(nt, na)
        return min(edges, len(self.params)) + edges // SEG

    def size(self, nt: Int, na: Int) -> Int:
        if self.stride == 0:
            return 0
        return (
            self.base()
            + nt * self.token_stride
            + na * self.action_stride
            + self.max_edges(nt, na)
            + 5 * self.max_segments(nt, na)
        )

    def scratch(self, nt: Int, na: Int, d: Int) -> Int:
        return (self.max_segments(nt, na) + len(self.cats) // 2) * d

    def begin(mut self, x: FM, record: Bool):
        self.record = record
        for i in range(len(self.cats)):
            put(x, i, self.cats[i])
        for i in range(len(self.projections)):
            put(x, len(self.cats) + i, self.projections[i])
        if record:
            for p in self.touched:
                self.edges[p].clear()
                self.is_touched[p] = False
            self.touched.clear()

    def begin_parallel(mut self, x: FM, record: Bool, workers: Int):
        self.record = record
        for i in range(len(self.cats)):
            put(x, i, self.cats[i])
        for i in range(len(self.projections)):
            put(x, len(self.cats) + i, self.projections[i])
        if not record:
            return
        while len(self.chunk_edges) < workers:
            var per_param = List[List[Int32]]()
            for _ in range(len(self.targets)):
                per_param.append(List[Int32]())
            self.chunk_edges.append(per_param^)
        for w in range(workers):
            for p in self.params:
                self.chunk_edges[w][p].clear()

    @always_inline
    def term(mut self, x: FM, at: Int, mut count: Int, p: Int, v: Float32):
        var edge = at + 1 + 2 * count
        var target = self.targets[p]
        put(x, edge, target if target >= 0 else target + 1)
        x[unsafe_offset=edge + 1] = v
        if self.record:
            if not self.is_touched[p]:
                self.is_touched[p] = True
                self.touched.append(p)
            self.edges[p].append(Int32(edge))
        count += 1

    @always_inline
    def term_norecord(self, x: FM, at: Int, mut count: Int, p: Int, v: Float32):
        var edge = at + 1 + 2 * count
        var target = self.targets[p]
        put(x, edge, target if target >= 0 else target + 1)
        x[unsafe_offset=edge + 1] = v
        count += 1

    @always_inline
    def term_into(
        self,
        x: FM,
        at: Int,
        mut count: Int,
        p: Int,
        v: Float32,
        mut local_edges: List[List[Int32]],
    ):
        var edge = at + 1 + 2 * count
        var target = self.targets[p]
        put(x, edge, target if target >= 0 else target + 1)
        x[unsafe_offset=edge + 1] = v
        local_edges[p].append(Int32(edge))
        count += 1

    def finish(mut self, x: FM, nt: Int, na: Int):
        var cursor = self.base() + nt * self.token_stride + na * self.action_stride
        self.used = cursor
        if not self.record:
            return
        var total_edges = 0
        var total_segs = 0
        for p in self.touched:
            var n = len(self.edges[p])
            if n > 0:
                total_edges += n
                total_segs += (n + SEG - 1) // SEG
        self.segments = cursor + total_edges
        self.groups = self.segments + 2 * total_segs
        self.ns = 0
        self.ng = 0
        for p in self.touched:
            ref items = self.edges[p]
            if len(items) == 0:
                continue
            var start = self.ns
            for j in range(0, len(items), SEG):
                put(x, self.segments + 2 * self.ns, cursor + j)
                put(
                    x,
                    self.segments + 2 * self.ns + 1,
                    cursor + min(j + SEG, len(items)),
                )
                self.ns += 1
            for j in range(len(items)):
                put(x, cursor + j, Int(items[j]))
            cursor += len(items)
            var target = self.targets[p]
            put(
                x,
                self.groups + 3 * self.ng,
                target if target >= 0 else target + 1,
            )
            put(x, self.groups + 3 * self.ng + 1, start)
            put(x, self.groups + 3 * self.ng + 2, self.ns)
            self.ng += 1
        self.used = self.groups + 3 * self.ng

    def finish_parallel(mut self, x: FM, nt: Int, na: Int, workers: Int):
        var cursor = self.base() + nt * self.token_stride + na * self.action_stride
        self.used = cursor
        if not self.record:
            return
        var total_edges = 0
        var total_segs = 0
        for p in self.params:
            var n = 0
            for w in range(workers):
                n += len(self.chunk_edges[w][p])
            if n > 0:
                total_edges += n
                total_segs += (n + SEG - 1) // SEG
        self.segments = cursor + total_edges
        self.groups = self.segments + 2 * total_segs
        self.ns = 0
        self.ng = 0
        for p in self.params:
            var n = 0
            for w in range(workers):
                n += len(self.chunk_edges[w][p])
            if n == 0:
                continue
            var start = self.ns
            for j in range(0, n, SEG):
                put(x, self.segments + 2 * self.ns, cursor + j)
                put(
                    x,
                    self.segments + 2 * self.ns + 1,
                    cursor + min(j + SEG, n),
                )
                self.ns += 1
            for w in range(workers):
                ref items = self.chunk_edges[w][p]
                for j in range(len(items)):
                    put(x, cursor + j, Int(items[j]))
                cursor += len(items)
            var target = self.targets[p]
            put(
                x,
                self.groups + 3 * self.ng,
                target if target >= 0 else target + 1,
            )
            put(x, self.groups + 3 * self.ng + 1, start)
            put(x, self.groups + 3 * self.ng + 2, self.ns)
            self.ng += 1
        self.used = self.groups + 3 * self.ng

    def forward(
        self,
        ctx: DeviceContext,
        dt: FBuf,
        da: FBuf,
        original: FBuf,
        save: Bool,
        x: FBuf,
        temp: FBuf,
        w: FBuf,
        d: Int,
        nt: Int,
        na: Int,
    ) raises:
        var nc = len(self.cats) // 2
        project_categories(ctx, temp, x, w, nc, d, self.cat_width)
        comptime for V in [8, 1]:
            if V == (8 if d % 8 == 0 else 1):
                ctx.enqueue_function[k_embed[V]](
                    dt,
                    da,
                    original,
                    Int32(save),
                    x,
                    temp,
                    w,
                    Int32(d),
                    Int32(nt),
                    Int32(nt + na),
                    Int32(self.base()),
                    Int32(self.token_stride),
                    Int32(self.action_stride),
                    grid_dim=grid((nt + na) * d // V),
                    block_dim=BLOCK,
                )

    def backward(
        self,
        ctx: DeviceContext,
        grads: FBuf,
        dt: FBuf,
        da: FBuf,
        x: FBuf,
        temp: FBuf,
        w: FBuf,
        d: Int,
        nt: Int,
    ) raises:
        var nc = len(self.cats) // 2
        var np = len(self.projections) // 2
        var part = temp.create_sub_buffer[DType.float32](nc * d, self.ns * d)
        comptime for V in [8, 1]:
            if V == (8 if d % 8 == 0 else 1):
                ctx.enqueue_function[k_parts[V]](
                    part,
                    x,
                    dt,
                    da,
                    Int32(d),
                    Int32(nt),
                    Int32(self.token_stride),
                    Int32(self.action_stride),
                    Int32(self.base()),
                    Int32(self.segments),
                    Int32(self.ns),
                    grid_dim=grid(self.ns * d // V),
                    block_dim=BLOCK,
                )
        if nc:
            var table = temp.create_sub_buffer[DType.float32](0, nc * d)
            table.enqueue_fill(0)
        ctx.enqueue_function[k_combine](
            grads,
            temp,
            x,
            part,
            Int32(d),
            Int32(self.groups),
            Int32(self.ng),
            grid_dim=grid(self.ng * d),
            block_dim=BLOCK,
        )
        category_grads(ctx, grads, temp, x, w, nc, np, d, self.cat_width)
