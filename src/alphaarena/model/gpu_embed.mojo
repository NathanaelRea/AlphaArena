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
comptime CAT = 16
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


def k_project(proj: FM, x: FP, w: FP, nc: Int32, d: Int32):
    var i = index()
    if i >= nc * d:
        return
    var p = get(x, 2 * (i // d))
    var mat = get(x, 2 * (i // d) + 1)
    var a = w.unsafe_load[width=CAT](p)
    var b = w.unsafe_load[width=CAT](mat + i % d * Int32(CAT))
    proj[unsafe_offset=i] = (a * b).reduce_add()


def k_embed(
    tokens: FM,
    actions: FM,
    x: FP,
    proj: FP,
    w: FP,
    d: Int32,
    nt: Int32,
    nr: Int32,
    base: Int32,
    stride: Int32,
):
    var i = index()
    if i >= nr * d:
        return
    var at = base + i // d * stride
    var count = get(x, at)
    var c = i % d
    var total: Float32 = 0
    for k in range(count):
        var p = get(x, at + 1 + 2 * k)
        var value = x[unsafe_offset=at + 2 + 2 * k]
        if p >= 0:
            total += value * w[unsafe_offset=p + c]
        else:
            total += proj[unsafe_offset=(-1 - p) * d + c]
    if i < nt * d:
        tokens[unsafe_offset=i] = total
    else:
        actions[unsafe_offset=i - nt * d] = total


def k_parts(
    part: FM,
    x: FP,
    dt: FP,
    da: FP,
    d: Int32,
    nt: Int32,
    stride: Int32,
    base: Int32,
    segments: Int32,
    ns: Int32,
):
    var i = index()
    if i >= ns * d:
        return
    var desc = segments + (i // d) * 2
    var begin = get(x, desc)
    var end = get(x, desc + 1)
    var c = i % d
    var sum: Float32 = 0
    for j in range(begin, end):
        var edge = get(x, j)
        var row = (edge - base) // stride
        var a = x[unsafe_offset=edge + 1]
        if row < nt:
            sum += a * dt[unsafe_offset=row * d + c]
        else:
            sum += a * da[unsafe_offset=(row - nt) * d + c]
    part[unsafe_offset=i] = sum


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


def k_category_grad(grads: FM, proj: FP, x: FP, w: FP, nc: Int32, d: Int32):
    var i = index()
    if i >= nc * Int32(CAT):
        return
    var row = i // Int32(CAT)
    var dim = i % Int32(CAT)
    var p = get(x, 2 * row)
    var mat = get(x, 2 * row + 1)
    var sum: Float32 = 0
    for t in range(d):
        sum += (
            proj[unsafe_offset=row * d + t]
            * w[unsafe_offset=mat + t * Int32(CAT) + dim]
        )
    grads[unsafe_offset=p + dim] += sum


def k_projection_grad(
    grads: FM, proj: FP, x: FP, w: FP, nc: Int32, np: Int32, d: Int32
):
    var i = index()
    var size = d * Int32(CAT)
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
        sum += (
            proj[unsafe_offset=t * d + j // Int32(CAT)]
            * w[unsafe_offset=p + j % Int32(CAT)]
        )
    grads[unsafe_offset=mat + j] += sum


struct Embeddings(Movable):
    var stride: Int
    var params: List[Int]
    var targets: List[Int]
    var cats: List[Int]
    var projections: List[Int]
    var edges: List[List[Int32]]
    var record: Bool
    var segments: Int
    var groups: Int
    var used: Int
    var ns: Int
    var ng: Int

    def __init__(out self):
        self.stride = 0
        self.params = []
        self.targets = []
        self.cats = []
        self.projections = []
        self.edges = []
        self.record = False
        self.segments = 0
        self.groups = 0
        self.used = 0
        self.ns = 0
        self.ng = 0

    def configure(mut self, offsets: List[Int]):
        self.stride = 5
        self.targets = List[Int](length=len(offsets), fill=-1)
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

    def max_segments(self, nr: Int) -> Int:
        return (
            min(nr * (self.stride // 2), len(self.params))
            + nr * (self.stride // 2) // SEG
        )

    def size(self, nr: Int) -> Int:
        if self.stride == 0:
            return 0
        return (
            self.base()
            + nr * (self.stride + self.stride // 2)
            + 5 * self.max_segments(nr)
        )

    def scratch(self, nr: Int, d: Int) -> Int:
        return (self.max_segments(nr) + len(self.cats) // 2) * d

    def begin(mut self, x: FM, record: Bool):
        self.record = record
        for i in range(len(self.cats)):
            put(x, i, self.cats[i])
        for i in range(len(self.projections)):
            put(x, len(self.cats) + i, self.projections[i])
        if record:
            for p in self.params:
                self.edges[p].clear()

    @always_inline
    def term(mut self, x: FM, at: Int, mut count: Int, p: Int, v: Float32):
        var edge = at + 1 + 2 * count
        var target = self.targets[p]
        put(x, edge, target if target >= 0 else target + 1)
        x[unsafe_offset=edge + 1] = v
        if self.record:
            self.edges[p].append(Int32(edge))
        count += 1

    def finish(mut self, x: FM, nr: Int):
        var cursor = self.base() + self.stride * nr
        self.used = cursor
        if not self.record:
            return
        self.segments = cursor + nr * (self.stride // 2)
        self.groups = self.segments + 2 * self.max_segments(nr)
        self.ns = 0
        self.ng = 0
        for p in self.params:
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

    def forward(
        self,
        ctx: DeviceContext,
        dt: FBuf,
        da: FBuf,
        x: FBuf,
        temp: FBuf,
        w: FBuf,
        d: Int,
        nt: Int,
        na: Int,
    ) raises:
        var nc = len(self.cats) // 2
        if nc:
            ctx.enqueue_function[k_project](
                temp,
                x,
                w,
                Int32(nc),
                Int32(d),
                grid_dim=grid(nc * d),
                block_dim=BLOCK,
            )
        ctx.enqueue_function[k_embed](
            dt,
            da,
            x,
            temp,
            w,
            Int32(d),
            Int32(nt),
            Int32(nt + na),
            Int32(self.base()),
            Int32(self.stride),
            grid_dim=grid((nt + na) * d),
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
        ctx.enqueue_function[k_parts](
            part,
            x,
            dt,
            da,
            Int32(d),
            Int32(nt),
            Int32(self.stride),
            Int32(self.base()),
            Int32(self.segments),
            Int32(self.ns),
            grid_dim=grid(self.ns * d),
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
        if nc:
            ctx.enqueue_function[k_category_grad](
                grads,
                temp,
                x,
                w,
                Int32(nc),
                Int32(d),
                grid_dim=grid(nc * CAT),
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
                grid_dim=grid(np * d * CAT),
                block_dim=BLOCK,
            )
