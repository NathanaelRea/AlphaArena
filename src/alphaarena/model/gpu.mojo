from max.gpu import block_idx, block_dim, thread_idx
from max.gpu.host import DeviceContext, DeviceBuffer, HostBuffer
from std.sys import simd_width_of


# Inputs and outputs are batch-major. Weights are output-major.
def dense_kernel(
    dst: Pointer[Float32, MutAnyOrigin],
    x: Pointer[Float32, ImmutAnyOrigin],
    w: Pointer[Float32, ImmutAnyOrigin],
    bias: Pointer[Float32, ImmutAnyOrigin],
    rows: Int32,
    cols: Int32,
    batch: Int32,
):
    var index = Int32(block_idx.x * block_dim.x + thread_idx.x)
    if index >= batch * rows:
        return
    var item = index // rows
    var row = index % rows
    var total = bias[unsafe_offset=row]
    for col in range(cols):
        total += (
            x[unsafe_offset=item * cols + col]
            * w[unsafe_offset=row * cols + col]
        )
    dst[unsafe_offset=index] = total


def dense_input_gradient(
    dst: Pointer[Float32, MutAnyOrigin],
    dy: Pointer[Float32, ImmutAnyOrigin],
    w: Pointer[Float32, ImmutAnyOrigin],
    rows: Int32,
    cols: Int32,
    batch: Int32,
):
    var index = Int32(block_idx.x * block_dim.x + thread_idx.x)
    if index >= batch * cols:
        return
    var item = index // cols
    var col = index % cols
    var total: Float32 = 0
    for row in range(rows):
        total += (
            dy[unsafe_offset=item * rows + row]
            * w[unsafe_offset=row * cols + col]
        )
    dst[unsafe_offset=index] = total


def dense_weight_gradient(
    dst: Pointer[Float32, MutAnyOrigin],
    dy: Pointer[Float32, ImmutAnyOrigin],
    x: Pointer[Float32, ImmutAnyOrigin],
    rows: Int32,
    cols: Int32,
    batch: Int32,
):
    var index = Int32(block_idx.x * block_dim.x + thread_idx.x)
    if index >= rows * cols:
        return
    var row = index // cols
    var col = index % cols
    var total: Float32 = 0
    for item in range(batch):
        total += (
            dy[unsafe_offset=item * rows + row]
            * x[unsafe_offset=item * cols + col]
        )
    dst[unsafe_offset=index] = total


# One reusable pinned host buffer and one device buffer per model. A projection
# stages its inputs in a contiguous range and downloads its outputs in one copy.
# Round every region to a cache line so sub-buffer pointers stay aligned.
def aligned(n: Int) -> Int:
    return (n + 15) // 16 * 16


def staging_copy[
    dst_origin: Origin[mut=True]
](dst: Pointer[Float32, dst_origin], src: Pointer[Float32, _], n: Int):
    comptime width = simd_width_of[DType.float32]()
    var prefix = n // width * width
    for i in range(0, prefix, width):
        dst.unsafe_store(i, src.unsafe_load[width=width](i))
    for i in range(prefix, n):
        dst[unsafe_offset=i] = src[unsafe_offset=i]


struct GpuWorkspace(Movable):
    var ctx: DeviceContext
    var device: Optional[DeviceBuffer[DType.float32]]
    var host: Optional[HostBuffer[DType.float32]]
    var capacity: Int

    def __init__(out self, var ctx: DeviceContext):
        self.ctx = ctx^
        self.device = None
        self.host = None
        self.capacity = 0

    def reserve(mut self, size: Int) raises:
        if size > self.capacity:
            var grown = max(size, 2 * self.capacity)
            var host = self.ctx.enqueue_create_host_buffer[DType.float32](grown)
            var device = self.ctx.enqueue_create_buffer[DType.float32](grown)
            self.host = host^
            self.device = device^
            self.capacity = grown

    def stage(self, data: List[Float32], offset: Int) raises:
        var target = self.host.value().unsafe_ptr().unsafe_offset(offset)
        staging_copy(target, data.unsafe_ptr(), len(data))

    def collect(self, offset: Int, size: Int) raises -> List[Float32]:
        var data = List[Float32](length=size, fill=0)
        var source = self.host.value().unsafe_ptr().unsafe_offset(offset)
        staging_copy(data.unsafe_ptr(), source, size)
        return data^

    def buffer(
        self, offset: Int, size: Int
    ) raises -> DeviceBuffer[DType.float32]:
        return self.device.value().create_sub_buffer[DType.float32](
            offset, size
        )

    def upload(self, size: Int) raises:
        var src = self.host.value().create_sub_buffer[DType.float32](0, size)
        self.ctx.enqueue_copy(self.buffer(0, size), src)

    def download(self, offset: Int, size: Int) raises:
        var dst = self.host.value().create_sub_buffer[DType.float32](
            offset, size
        )
        self.ctx.enqueue_copy(dst, self.buffer(offset, size))
        self.ctx.synchronize()

    def dense(
        mut self,
        x: List[Float32],
        w: List[Float32],
        b: List[Float32],
        cols: Int,
    ) raises -> List[Float32]:
        var rows = len(b)
        var batch = len(x) // cols
        var n = batch * rows
        var at_w = aligned(len(x))
        var at_b = at_w + aligned(len(w))
        var at_y = at_b + aligned(rows)
        self.reserve(at_y + n)
        self.stage(x, 0)
        self.stage(w, at_w)
        self.stage(b, at_b)
        self.upload(at_b + rows)
        var gx = self.buffer(0, len(x))
        var gw = self.buffer(at_w, len(w))
        var gb = self.buffer(at_b, rows)
        var gy = self.buffer(at_y, n)
        self.ctx.enqueue_function[dense_kernel](
            gy,
            gx,
            gw,
            gb,
            Int32(rows),
            Int32(cols),
            Int32(batch),
            grid_dim=(n + 127) // 128,
            block_dim=128,
        )
        self.download(at_y, n)
        return self.collect(at_y, n)

    def backward(
        mut self,
        dy: List[Float32],
        x: List[Float32],
        w: List[Float32],
        rows: Int,
        cols: Int,
    ) raises -> Tuple[List[Float32], List[Float32]]:
        var batch = len(x) // cols
        var nx = len(x)
        var nw = len(w)
        var at_w = aligned(nx)
        var at_dy = at_w + aligned(nw)
        var at_dx = at_dy + aligned(len(dy))
        var at_dw = at_dx + aligned(nx)
        self.reserve(at_dw + nw)
        self.stage(x, 0)
        self.stage(w, at_w)
        self.stage(dy, at_dy)
        self.upload(at_dy + len(dy))
        var gx = self.buffer(0, nx)
        var gw = self.buffer(at_w, nw)
        var gy = self.buffer(at_dy, len(dy))
        var dx = self.buffer(at_dx, nx)
        var dw = self.buffer(at_dw, nw)
        self.ctx.enqueue_function[dense_input_gradient](
            dx,
            gy,
            gw,
            Int32(rows),
            Int32(cols),
            Int32(batch),
            grid_dim=(nx + 127) // 128,
            block_dim=128,
        )
        self.ctx.enqueue_function[dense_weight_gradient](
            dw,
            gy,
            gx,
            Int32(rows),
            Int32(cols),
            Int32(batch),
            grid_dim=(nw + 127) // 128,
            block_dim=128,
        )
        self.download(at_dx, at_dw + nw - at_dx)
        return (self.collect(at_dx, nx), self.collect(at_dw, nw))
