"""RDNA 4 mixed-precision matrix products for the transformer."""
from max.gpu import block_idx, thread_idx
from max.gpu.host import DeviceContext, DeviceBuffer
from std.sys.info import default_accelerator, is_amd_gpu, has_accelerator
from std.sys.intrinsics import llvm_intrinsic
from max.gpu.sync import barrier
from std.math import erf, exp
from std.memory import AddressSpace, bitcast, stack_allocation

comptime F = SIMD[DType.float32, 8]
comptime H = SIMD[DType.int16, 8]
comptime Input = Pointer[Float32, ImmutAnyOrigin]
comptime Output = Pointer[Float32, MutAnyOrigin]
comptime Buffer = DeviceBuffer[DType.float32]


def supported() -> Bool:
    comptime if has_accelerator():
        return (
            default_accelerator().is_amd_gpu["gfx1201"]()
            or default_accelerator().is_amd_gpu["gfx1200"]()
        )
    else:
        return False


@always_inline
def pack[dtype: DType](x: SIMD[dtype, 8]) -> H:
    # The cast is a no-op for activations already stored as BF16.
    return bitcast[DType.int16](x.cast[DType.bfloat16]())


@always_inline
def mma(a: H, b: H, c: F) -> F:
    comptime if is_amd_gpu["gfx1201"]() or is_amd_gpu["gfx1200"]():
        return llvm_intrinsic[
            "llvm.amdgcn.wmma.f32.16x16x16.bf16.v8f32.v8i16", F
        ](a, b, c)
    else:
        return c


def k_pack_weights(out_tiles: Output, w: Input, rows: Int32, cols: Int32):
    """Cache W and W transpose as [output tile, input tile, lane, 8] in the
    space of one FP32 transpose. Each lane can read its whole fragment at once.
    The FP32 master weights stay intact for Adam and checkpoints.
    """
    var i = Int32(block_idx.x) * 128 + Int32(thread_idx.x)
    var tile = i // 32
    var lo = i % 16
    var hi = i % 32 // 16 * 8
    var r = tile // (cols // 16) * 16
    var c = tile % (cols // 16) * 16
    var dst = out_tiles.unsafe_bitcast[Int16]()
    dst.unsafe_store(
        i * 8, pack(w.unsafe_load[width=8]((r + lo) * cols + c + hi))
    )
    var t = F(0)
    comptime for h in range(8):
        t[h] = w[unsafe_offset=(r + hi + Int32(h)) * cols + c + lo]
    var tile_t = c // 16 * (rows // 16) + r // 16
    dst.unsafe_store(rows * cols + tile_t * 256 + i % 32 * 8, pack(t))


def pack_weights(
    ctx: DeviceContext, dst: Buffer, w: Buffer, rows: Int, cols: Int
) raises:
    if rows % 64 != 0 or cols % 64 != 0:
        raise Error("packed BF16 weights require complete 64-wide tiles")
    ctx.enqueue_function[k_pack_weights](
        dst,
        w,
        Int32(rows),
        Int32(cols),
        grid_dim=rows * cols // 1024,
        block_dim=128,
    )


def k_pack_weights_batch(
    out_arena: Output,
    w_arena: Input,
    meta: Pointer[Int32, ImmutAnyOrigin],
    n_mats: Int32,
    total_threads: Int32,
):
    """Pack multiple 64-aligned BF16 matrices in one launch.
    meta[4 * m .. 4 * m + 4] = [offset, rows, cols, thread_prefix_end]."""
    var gi = Int32(block_idx.x) * 128 + Int32(thread_idx.x)
    if gi >= total_threads:
        return
    var lo_m: Int32 = 0
    var hi_m = n_mats - 1
    while lo_m < hi_m:
        var mid = (lo_m + hi_m) // 2
        if gi < meta[unsafe_offset=4 * mid + 3]:
            hi_m = mid
        else:
            lo_m = mid + 1
    var start = meta[unsafe_offset=4 * (lo_m - 1) + 3] if lo_m > 0 else Int32(0)
    var off = meta[unsafe_offset=4 * lo_m]
    var rows = meta[unsafe_offset=4 * lo_m + 1]
    var cols = meta[unsafe_offset=4 * lo_m + 2]
    var i = gi - start
    var tile = i // 32
    var lo = i % 16
    var hi = i % 32 // 16 * 8
    var r = tile // (cols // 16) * 16
    var c = tile % (cols // 16) * 16
    var w = w_arena.unsafe_offset(off)
    var dst = out_arena.unsafe_offset(off).unsafe_bitcast[Int16]()
    dst.unsafe_store(
        i * 8, pack(w.unsafe_load[width=8]((r + lo) * cols + c + hi))
    )
    var t = F(0)
    comptime for h in range(8):
        t[h] = w[unsafe_offset=(r + hi + Int32(h)) * cols + c + lo]
    var tile_t = c // 16 * (rows // 16) + r // 16
    dst.unsafe_store(rows * cols + tile_t * 256 + i % 32 * 8, pack(t))


def pack_weights_batch(
    ctx: DeviceContext,
    out_arena: Buffer,
    w_arena: Buffer,
    meta: DeviceBuffer[DType.int32],
    n_mats: Int,
    total_threads: Int,
) raises:
    if n_mats == 0 or total_threads == 0:
        return
    ctx.enqueue_function[k_pack_weights_batch](
        out_arena,
        w_arena,
        meta,
        Int32(n_mats),
        Int32(total_threads),
        grid_dim=(total_threads + 127) // 128,
        block_dim=128,
    )


@always_inline
def inner[
    TM: Int, TN: Int, DW: Bool, TAIL: Bool, PACKED: Bool
](
    mut acc: Array[F, TM * TN],
    a: Input,
    b: Input,
    m: Int32,
    n: Int32,
    k: Int32,
    lo: Int32,
    hi: Int32,
    r0: Int32,
    c0: Int32,
    off: Int32,
    end: Int32,
):
    # Only the last weight-gradient tile can have a partial K dimension.
    # Keep masks out of the hot loop, and zero-pad that final fragment.
    var av = Array[H, TM](fill=H(0))
    var bv = Array[H, TN](fill=H(0))
    comptime for i in range(TM):
        var ri = r0 + Int32(16 * i) + lo
        comptime if DW:
            var u = F(0)
            comptime for h in range(8):
                var z = off + hi + Int32(h)
                if not TAIL or z < end:
                    u[h] = a[unsafe_offset=z * m + ri]
            av[i] = pack(u)
        else:
            av[i] = pack(a.unsafe_load[width=8](min(m - 1, ri) * k + off + hi))
    comptime for j in range(TN):
        var cj = c0 + Int32(16 * j) + lo
        comptime if PACKED:
            # Each lane reads its eight cached BF16 values in one load.
            var idx = (cj // 16 * k + off) * 16 + hi * 16 + lo * 8
            bv[j] = b.unsafe_bitcast[Int16]().unsafe_load[width=8](idx)
        else:
            var v = F(0)
            comptime for h in range(8):
                var z = off + hi + Int32(h)
                if not TAIL or z < end:
                    v[h] = b[unsafe_offset=z * n + cj]
            bv[j] = pack(v)
    comptime for i in range(TM):
        comptime for j in range(TN):
            acc[i * TN + j] = mma(av[i], bv[j], acc[i * TN + j])


def product[
    TM: Int, TN: Int, DW: Bool, PACKED: Bool = False, EPILOGUE: Int = 0
](
    y: Output,
    a: Input,
    b: Input,
    bias: Input,
    res: Output,
    m: Int32,
    n: Int32,
    k: Int32,
    mode: Int32,
    seg: Int32,
):
    # One 32-lane wave computes TM x TN tiles. Each group of sixteen lanes
    # supplies eight consecutive inner elements for its row of A and column
    # of B. Each lane owns eight consecutive rows of a single output column.
    var wave = Int32(block_idx.x) * 4 + Int32(thread_idx.x) // 32
    var lane = Int32(thread_idx.x) % 32
    var lo = lane % 16
    var hi = lane // 16 * 8
    var grid_n = n // Int32(16 * TN)
    var grid_m = (m + Int32(16 * TM - 1)) // Int32(16 * TM)
    if wave >= grid_n * grid_m * ((k + seg - 1) // seg):
        return
    var r0 = wave // grid_n % grid_m * Int32(16 * TM)
    var c0 = wave % grid_n * Int32(16 * TN)
    var s: Int32 = 0
    comptime if DW:
        s = wave // (grid_m * grid_n)
    var off = s * seg
    var end = min(k, off + seg)
    var acc = Array[F, TM * TN](fill=F(0))
    while off < end:
        if DW and off + 16 > end:
            inner[TM, TN, DW, True, PACKED](
                acc, a, b, m, n, k, lo, hi, r0, c0, off, end
            )
        else:
            inner[TM, TN, DW, False, PACKED](
                acc, a, b, m, n, k, lo, hi, r0, c0, off, end
            )
        off += 16
    comptime for j in range(TN):
        var col = c0 + Int32(16 * j) + lo
        var base: Float32 = 0
        comptime if not DW and EPILOGUE != 3:
            if mode != 1:
                base = bias[unsafe_offset=col]
        comptime for i in range(TM):
            comptime for h in range(8):
                var row = r0 + Int32(16 * i + h) + hi
                var id = row * n + col
                var x = acc[i * TN + j][h]
                comptime if DW:
                    y[unsafe_offset=s * m * n + id] = x
                elif EPILOGUE == 1:
                    if row < m:
                        var val = x + base
                        y[unsafe_offset=id] = (
                            val
                            * Float32(0.5)
                            * (
                                Float32(1)
                                + erf(val * Float32(0.7071067811865475))
                            )
                        )
                elif EPILOGUE == 2:
                    if row < m:
                        var val = x + base
                        res[unsafe_offset=id] = val
                        y[unsafe_offset=id] = (
                            val
                            * Float32(0.5)
                            * (
                                Float32(1)
                                + erf(val * Float32(0.7071067811865475))
                            )
                        )
                elif EPILOGUE == 3:
                    if row < m:
                        var v = res[unsafe_offset=id]
                        y[unsafe_offset=id] = x * (
                            Float32(0.5)
                            * (
                                Float32(1)
                                + erf(v * Float32(0.7071067811865475))
                            )
                            + v
                            * exp(Float32(-0.5) * v * v)
                            * Float32(0.3989422804014327)
                        )
                else:
                    if row < m:
                        var val = x + base
                        if mode == 3:
                            val += res[unsafe_offset=id]
                        y[unsafe_offset=id] = val


def launch[
    TM: Int, TN: Int, DW: Bool, PACKED: Bool = False
](
    ctx: DeviceContext,
    y: Buffer,
    a: Buffer,
    b: Buffer,
    bias: Buffer,
    res: Buffer,
    m: Int,
    n: Int,
    k: Int,
    mode: Int,
    seg: Int,
) raises:
    # This launcher is private to the aligned paths selected by gpu.mojo.
    comptime assert TM > 0 and TN > 0
    comptime assert not (DW and PACKED)
    comptime if not supported():
        raise Error("BF16 matrix kernels require gfx1200 or gfx1201")
    if (
        m <= 0
        or n <= 0
        or k <= 0
        or seg <= 0
        or n % (16 * TN)
        or (m % (16 * TM) != 0 if DW else k % 16 != 0 or seg != k)
    ):
        raise Error("invalid BF16 matrix tile dimensions")
    var waves = (
        ((m + 16 * TM - 1) // (16 * TM))
        * (n // (16 * TN))
        * ((k + seg - 1) // seg)
    )
    comptime if PACKED and not DW:
        if mode == 4:
            ctx.enqueue_function[product[TM, TN, False, True, 1]](
                y,
                a,
                b,
                bias,
                res,
                Int32(m),
                Int32(n),
                Int32(k),
                Int32(mode),
                Int32(seg),
                grid_dim=(waves + 3) // 4,
                block_dim=128,
            )
            return
        elif mode == 5:
            ctx.enqueue_function[product[TM, TN, False, True, 2]](
                y,
                a,
                b,
                bias,
                res,
                Int32(m),
                Int32(n),
                Int32(k),
                Int32(mode),
                Int32(seg),
                grid_dim=(waves + 3) // 4,
                block_dim=128,
            )
            return
        elif mode == 6:
            ctx.enqueue_function[product[TM, TN, False, True, 3]](
                y,
                a,
                b,
                bias,
                res,
                Int32(m),
                Int32(n),
                Int32(k),
                Int32(mode),
                Int32(seg),
                grid_dim=(waves + 3) // 4,
                block_dim=128,
            )
            return
    ctx.enqueue_function[product[TM, TN, DW, PACKED, 0]](
        y,
        a,
        b,
        bias,
        res,
        Int32(m),
        Int32(n),
        Int32(k),
        Int32(mode),
        Int32(seg),
        grid_dim=(waves + 3) // 4,
        block_dim=128,
    )


def k_gemm_lds[
    BM: Int, BN: Int, WM: Int, WN: Int, EPILOGUE: Int = 0, BF16_ACT: Bool = False
](
    y: Output,
    a: Input,
    b: Input,
    bias: Input,
    res: Output,
    m: Int32,
    n: Int32,
    k: Int32,
    mode: Int32,
):
    """LDS-tiled BF16 WMMA GEMM for packed weights (BK=32, zero LDS bank conflicts).
    Executes k=0,16,32,... in the exact same order as `product` for bit-identical outputs."""
    # FF1 writes the post-GELU activation. FF2 reads it as its left operand.
    comptime A_TYPE = DType.bfloat16 if BF16_ACT and EPILOGUE == 0 else DType.float32
    comptime A_VEC = SIMD[A_TYPE, 8]
    var lhs = a.unsafe_bitcast[Scalar[A_TYPE]]()
    comptime N_WAVES = WM * WN
    comptime THREADS = N_WAVES * 32
    comptime TM = (BM // WM) // 16
    comptime TN = (BN // WN) // 16
    comptime BK_G = 32
    comptime A_STRIDE = 40
    comptime BN_TILES = BN // 16
    comptime B_TILES = BN_TILES * 2
    comptime B_ITERS = B_TILES // N_WAVES
    comptime A_ROWS_PER_ITER = THREADS // 4
    comptime A_ITERS = BM // A_ROWS_PER_ITER

    var tid = Int32(thread_idx.x)
    var wave = tid // 32
    var lane = tid % 32
    var lo = lane % 16
    var hi = (lane // 16) * 8
    var wr = (wave // Int32(WN)) * Int32(16 * TM)
    var wc = (wave % Int32(WN)) * Int32(16 * TN)
    var wc_tile = wc // 16

    var grid_n = n // Int32(BN)
    var bid = Int32(block_idx.x)
    var bm = bid // grid_n
    var bn = bid % grid_n
    var r0 = bm * Int32(BM)
    var c0 = bn * Int32(BN)
    var c0_tile = c0 // 16
    var k_tiles = k // 16

    var lds_a = stack_allocation[
        BM * A_STRIDE, Int16, alignment=16, address_space=AddressSpace.SHARED
    ]()
    var lds_b = stack_allocation[
        B_TILES * 256, Int16, alignment=16, address_space=AddressSpace.SHARED
    ]()

    var a_row0 = tid // 4
    var a_col = (tid % 4) * 8
    var b_i16 = b.unsafe_bitcast[Int16]()
    var a_base = Array[Int32, A_ITERS](fill=0)
    comptime for ai in range(A_ITERS):
        var lr = a_row0 + Int32(ai * A_ROWS_PER_ITER)
        a_base[ai] = min(m - 1, r0 + lr) * k + a_col
    var b_base = Array[Int32, B_ITERS](fill=0)
    comptime for bi in range(B_ITERS):
        var t_id = Int32(bi * N_WAVES) + wave
        var kt = t_id // Int32(BN_TILES)
        var nt = t_id % Int32(BN_TILES)
        b_base[bi] = ((c0_tile + nt) * k_tiles + kt) * 256 + lane * 8

    # Prologue: load tile 0 into LDS.
    comptime for ai in range(A_ITERS):
        var lr = a_row0 + Int32(ai * A_ROWS_PER_ITER)
        lds_a.unsafe_store(
            lr * Int32(A_STRIDE) + a_col,
            pack(lhs.unsafe_load[width=8](a_base[ai])),
        )
    comptime for bi in range(B_ITERS):
        var t_id = Int32(bi * N_WAVES) + wave
        lds_b.unsafe_store(
            t_id * 256 + lane * 8,
            b_i16.unsafe_load[width=8](b_base[bi]),
        )
    barrier()

    var acc = Array[F, TM * TN](fill=F(0))
    var off: Int32 = Int32(BK_G)
    while off < k:
        # Software-pipelined prefetch of next K=32 tile into registers (overlaps with WMMAs).
        var a_raw = Array[A_VEC, A_ITERS](fill=A_VEC(0))
        var b_next = Array[H, B_ITERS](fill=H(0))
        comptime for ai in range(A_ITERS):
            a_raw[ai] = lhs.unsafe_load[width=8](a_base[ai] + off)
        var b_step = off * 16
        comptime for bi in range(B_ITERS):
            b_next[bi] = b_i16.unsafe_load[width=8](b_base[bi] + b_step)

        comptime for kt in range(2):
            var av = Array[H, TM](fill=H(0))
            var bv = Array[H, TN](fill=H(0))
            comptime for i in range(TM):
                av[i] = lds_a.unsafe_load[width=8](
                    (wr + Int32(16 * i) + lo) * Int32(A_STRIDE)
                    + Int32(kt * 16)
                    + hi
                )
            comptime for j in range(TN):
                bv[j] = lds_b.unsafe_load[width=8](
                    (Int32(kt * BN_TILES) + wc_tile + Int32(j)) * 256
                    + lane * 8
                )
            comptime for i in range(TM):
                comptime for j in range(TN):
                    acc[i * TN + j] = mma(av[i], bv[j], acc[i * TN + j])
        barrier()
        comptime for ai in range(A_ITERS):
            var lr = a_row0 + Int32(ai * A_ROWS_PER_ITER)
            lds_a.unsafe_store(lr * Int32(A_STRIDE) + a_col, pack(a_raw[ai]))
        comptime for bi in range(B_ITERS):
            var t_id = Int32(bi * N_WAVES) + wave
            lds_b.unsafe_store(t_id * 256 + lane * 8, b_next[bi])
        barrier()
        off += Int32(BK_G)

    # Epilogue compute for the final tile (k - 32).
    comptime for kt in range(2):
        var av = Array[H, TM](fill=H(0))
        var bv = Array[H, TN](fill=H(0))
        comptime for i in range(TM):
            av[i] = lds_a.unsafe_load[width=8](
                (wr + Int32(16 * i) + lo) * Int32(A_STRIDE)
                + Int32(kt * 16)
                + hi
            )
        comptime for j in range(TN):
            bv[j] = lds_b.unsafe_load[width=8](
                (Int32(kt * BN_TILES) + wc_tile + Int32(j)) * 256 + lane * 8
            )
        comptime for i in range(TM):
            comptime for j in range(TN):
                acc[i * TN + j] = mma(av[i], bv[j], acc[i * TN + j])

    comptime for j in range(TN):
        var col = c0 + wc + Int32(16 * j) + lo
        var base: Float32 = 0
        comptime if EPILOGUE != 3:
            if mode != 1:
                base = bias[unsafe_offset=col]
        comptime for i in range(TM):
            comptime for h in range(8):
                var row = r0 + wr + Int32(16 * i + h) + hi
                if row < m:
                    var id = row * n + col
                    var x = acc[i * TN + j][h]
                    comptime if EPILOGUE == 1 or EPILOGUE == 2:
                        var val = x + base
                        comptime if EPILOGUE == 2:
                            res[unsafe_offset=id] = val
                        var act = (
                            val
                            * Float32(0.5)
                            * (
                                Float32(1)
                                + erf(val * Float32(0.7071067811865475))
                            )
                        )
                        comptime if BF16_ACT:
                            y.unsafe_bitcast[BFloat16]()[unsafe_offset=id] = BFloat16(act)
                        else:
                            y[unsafe_offset=id] = act
                    elif EPILOGUE == 3:
                        var v = res[unsafe_offset=id]
                        y[unsafe_offset=id] = x * (
                            Float32(0.5)
                            * (
                                Float32(1)
                                + erf(v * Float32(0.7071067811865475))
                            )
                            + v
                            * exp(Float32(-0.5) * v * v)
                            * Float32(0.3989422804014327)
                        )
                    else:
                        var val = x + base
                        if mode == 3:
                            val += res[unsafe_offset=id]
                        y[unsafe_offset=id] = val


def launch_lds[
    BM: Int, BN: Int, WM: Int, WN: Int
](
    ctx: DeviceContext,
    y: Buffer,
    a: Buffer,
    b: Buffer,
    bias: Buffer,
    res: Buffer,
    m: Int,
    n: Int,
    k: Int,
    mode: Int,
    bf16_act: Bool = False,
) raises:
    comptime if not supported():
        raise Error("BF16 matrix kernels require gfx1200 or gfx1201")
    if m <= 0 or n <= 0 or k <= 0 or n % BN != 0 or k % 32 != 0:
        raise Error("invalid LDS BF16 GEMM dimensions")
    var blocks = ((m + BM - 1) // BM) * (n // BN)
    comptime threads = WM * WN * 32
    # Mode 4/5 produces GELU (with optional FP32 tape), mode 6 is its
    # derivative, and mode 3 consumes the activation with a residual.
    var epilogue = mode - 3 if 4 <= mode <= 6 else 0
    comptime for variant in [
        (0, False), (1, False), (2, False), (3, False),
        (0, True), (1, True), (2, True),
    ]:
        comptime E = variant[0]
        comptime A = variant[1]
        if epilogue == E and bf16_act == A:
            ctx.enqueue_function[k_gemm_lds[BM, BN, WM, WN, E, A]](
                y, a, b, bias, res, Int32(m), Int32(n), Int32(k), Int32(mode),
                grid_dim=blocks, block_dim=threads,
            )
            return
    raise Error("invalid BF16 activation mode")


# Weight and bias gradients for wide projections. A block of eight waves
# shares the two inputs through LDS. Each input is converted once per tile.
comptime BM = 128
comptime BN = 128
comptime BK = 32
comptime LDS_STRIDE = BK + 8
comptime F4 = SIMD[DType.float32, 4]


@always_inline
def step_lds[
    TAIL: Bool, BF16_ACT: Bool, o: Origin[mut=True]
](
    mut acc: Array[F, 8],
    mut bacc: F,
    lds_a: Pointer[Int16, o, address_space=AddressSpace.SHARED],
    lds_b: Pointer[Int16, o, address_space=AddressSpace.SHARED],
    dy: Input,
    x: Input,
    rows: Int32,
    cols: Int32,
    r0: Int32,
    c0: Int32,
    bn: Int32,
    c_loc: Int32,
    k_half: Int32,
    wr: Int32,
    wc: Int32,
    lo: Int32,
    hi: Int32,
    off: Int32,
    end: Int32,
):
    # Cooperative 256-thread load of [BK=32, BM=128] of dy and [BK=32, BN=128] of x.
    # Each wave has c_loc consecutive across 32 lanes -> 32 * 4B = 128B full coalesced cachelines.
    # Each thread loads 16 consecutive K elements for one column -> no register transpose needed.
    var ga = r0 + c_loc
    var gb = c0 + c_loc
    var u0 = F(0)
    var u1 = F(0)
    comptime X_TYPE = DType.bfloat16 if BF16_ACT else DType.float32
    var src = x.unsafe_bitcast[Scalar[X_TYPE]]()
    var v0 = SIMD[X_TYPE, 8](0)
    var v1 = SIMD[X_TYPE, 8](0)
    var z0 = off + k_half
    # Base each column once. The specialized strides fold into immediate
    # load offsets instead of rebuilding a 64-bit address for every scalar.
    var ay = Int(z0 * rows + ga)
    var bx = Int(z0 * cols + gb)
    comptime for h in range(8):
        if not TAIL or z0 + Int32(h) < end:
            u0[h] = dy[unsafe_offset=ay + h * Int(rows)]
            v0[h] = src[unsafe_offset=bx + h * Int(cols)]
        if not TAIL or z0 + Int32(h + 8) < end:
            u1[h] = dy[unsafe_offset=ay + (h + 8) * Int(rows)]
            v1[h] = src[unsafe_offset=bx + (h + 8) * Int(cols)]
    if bn == 0:
        bacc += u0 + u1
    var lds_off = c_loc * Int32(LDS_STRIDE) + k_half
    lds_a.unsafe_store(lds_off, pack(u0))
    lds_a.unsafe_store(lds_off + 8, pack(u1))
    lds_b.unsafe_store(lds_off, pack(v0))
    lds_b.unsafe_store(lds_off + 8, pack(v1))
    barrier()
    # Two K=16 WMMA steps per BK=32 tile; 8 waves compute 2x4 grid of 64x32 tiles (TM=4, TN=2).
    comptime for ks in range(0, 32, 16):
        var av = Array[H, 4](fill=H(0))
        var bv = Array[H, 2](fill=H(0))
        comptime for i in range(4):
            av[i] = lds_a.unsafe_load[width=8](
                (wr + Int32(16 * i) + lo) * Int32(LDS_STRIDE) + Int32(ks) + hi
            )
        comptime for j in range(2):
            bv[j] = lds_b.unsafe_load[width=8](
                (wc + Int32(16 * j) + lo) * Int32(LDS_STRIDE) + Int32(ks) + hi
            )
        comptime for i in range(4):
            comptime for j in range(2):
                acc[i * 2 + j] = mma(av[i], bv[j], acc[i * 2 + j])
    barrier()


def k_wgrad_lds[R: Int, C: Int, BF16_ACT: Bool](
    part: Output,
    part_b: Output,
    dy: Input,
    x: Input,
    runtime_rows: Int32,
    runtime_cols: Int32,
    batch: Int32,
    seg: Int32,
):
    """Part[s, r, c] = sum_{z in seg s} dy[z, r] * x[z, c], and
    part_b[s, r] = sum_{z in seg s} dy[z, r] in FP32 without extra global reads.
    Requires rows % 128 == 0 and cols % 128 == 0. Launch with block_dim = 256.
    """
    var rows = Int32(R) if R else runtime_rows
    var cols = Int32(C) if C else runtime_cols
    var tid = Int32(thread_idx.x)
    var wave = tid // 32
    var lane = tid % 32
    var lo = lane % 16
    var hi = (lane // 16) * 8
    var wr = (wave // 4) * 64
    var wc = (wave % 4) * 32
    var c_loc = tid % 128
    var k_half = (tid // 128) * 16

    var grid_m = rows // Int32(BM)
    var grid_n = cols // Int32(BN)
    var bid = Int32(block_idx.x)
    var s = bid // (grid_m * grid_n)
    var rem = bid % (grid_m * grid_n)
    # Keep the larger input tensor's spatial reuse innermost so sibling blocks hit L2 together.
    var bm: Int32
    var bn: Int32
    if rows >= cols:
        bm = rem // grid_n
        bn = rem % grid_n
    else:
        bn = rem // grid_m
        bm = rem % grid_m
    var r0 = bm * Int32(BM)
    var c0 = bn * Int32(BN)

    var lds_a = stack_allocation[
        BM * LDS_STRIDE, Int16, alignment=16, address_space=AddressSpace.SHARED
    ]()
    var lds_b = stack_allocation[
        BN * LDS_STRIDE, Int16, alignment=16, address_space=AddressSpace.SHARED
    ]()

    var acc = Array[F, 8](fill=F(0))
    var bacc = F(0)
    var off = s * seg
    var end = min(batch, off + seg)
    # Hot loop has zero tail predicates; single partial BK<32 tail is hoisted outside.
    while off + Int32(BK) <= end:
        step_lds[False, BF16_ACT](
            acc,
            bacc,
            lds_a,
            lds_b,
            dy,
            x,
            rows,
            cols,
            r0,
            c0,
            bn,
            c_loc,
            k_half,
            wr,
            wc,
            lo,
            hi,
            off,
            end,
        )
        off += Int32(BK)
    if off < end:
        step_lds[True, BF16_ACT](
            acc,
            bacc,
            lds_a,
            lds_b,
            dy,
            x,
            rows,
            cols,
            r0,
            c0,
            bn,
            c_loc,
            k_half,
            wr,
            wc,
            lo,
            hi,
            off,
            end,
        )

    var base = Int(s * rows * cols + (r0 + wr + hi) * cols + c0 + wc + lo)
    comptime for j in range(2):
        comptime for i in range(4):
            comptime for h in range(8):
                var at = base + (16 * i + h) * Int(cols) + 16 * j
                part[unsafe_offset=at] = acc[i * 2 + j][h]

    if bn == 0:
        # Reuse lds_a (already barrier-synced at end of last step) to combine k_half=0 and 16.
        var btmp = lds_a.unsafe_bitcast[Float32]()
        var total = bacc.reduce_add()
        if k_half != 0:
            btmp[unsafe_offset=c_loc] = total
        barrier()
        if k_half == 0:
            part_b[unsafe_offset=s * rows + r0 + c_loc] = (
                total + btmp[unsafe_offset=c_loc]
            )


def k_reduce_vec4(dst: Output, part: Input, size: Int32, segs: Int32):
    """Vectorized (width=4) deterministic segment sum matching k_reduce's (0+1)+(2+3) order.
    """
    var e = (Int32(block_idx.x) * 64 + Int32(thread_idx.x)) * 4
    if e >= size:
        return
    var a0 = F4(0)
    var a1 = F4(0)
    var a2 = F4(0)
    var a3 = F4(0)
    var s: Int32 = 0
    while s + 4 <= segs:
        a0 += part.unsafe_load[width=4](s * size + e)
        a1 += part.unsafe_load[width=4]((s + 1) * size + e)
        a2 += part.unsafe_load[width=4]((s + 2) * size + e)
        a3 += part.unsafe_load[width=4]((s + 3) * size + e)
        s += 4
    if s < segs:
        a0 += part.unsafe_load[width=4](s * size + e)
    if s + 1 < segs:
        a1 += part.unsafe_load[width=4]((s + 1) * size + e)
    if s + 2 < segs:
        a2 += part.unsafe_load[width=4]((s + 2) * size + e)
    var cur = dst.unsafe_load[width=4](e)
    dst.unsafe_store(e, cur + ((a0 + a1) + (a2 + a3)))


def wgrad_seg(batch: Int, rows: Int, cols: Int) -> Int:
    """Aim for 128 workgroups, without exceeding the existing scratch
    budget. At most ceil(batch/64) partials, and at most 255 tiles in
    total unless a single full matrix is already larger than that.
    """
    var target_wgs = 128
    var spatial = (rows // BM) * (cols // BN)
    var max_segs = max(1, (batch + 63) // 64)
    var segs = min(max_segs, max(1, (target_wgs + spatial - 1) // spatial))
    var seg = ((batch + segs - 1) // segs + 31) // 32 * 32
    return max(seg, BK)


def fused_grad(
    ctx: DeviceContext,
    dw: Buffer,
    db: Buffer,
    part: Buffer,
    part_b: Buffer,
    dy: Buffer,
    x: Buffer,
    rows: Int,
    cols: Int,
    batch: Int,
    bf16_act: Bool = False,
) raises:
    """Accumulate BF16 matrix gradients and FP32 bias gradients together."""
    if batch <= 0 or rows <= 0 or cols <= 0 or rows % BM or cols % BN:
        raise Error("BF16 fused gradients require complete 128-wide tiles")
    var seg = wgrad_seg(batch, rows, cols)
    var segs = (batch + seg - 1) // seg
    if len(part) < segs * rows * cols or len(part_b) < segs * rows:
        raise Error("Insufficient scratch for fused BF16 gradients")
    var wgs = (rows // BM) * (cols // BN) * segs
    # Common width-256 attention, feed-forward and head projections.
    # Each activation type has a fallback for other complete tile shapes.
    var launched = False
    comptime for shape in [
        (256, 256, False), (768, 256, False), (1024, 256, False),
        (256, 1024, False), (256, 512, False), (0, 0, False),
        (256, 1024, True), (0, 0, True),
    ]:
        comptime R = shape[0]
        comptime C = shape[1]
        comptime A = shape[2]
        if not launched and bf16_act == A and (R == 0 or (rows == R and cols == C)):
            ctx.enqueue_function[k_wgrad_lds[R, C, A]](
                part,
                part_b,
                dy,
                x,
                Int32(rows),
                Int32(cols),
                Int32(batch),
                Int32(seg),
                grid_dim=wgs,
                block_dim=256,
            )
            launched = True
    ctx.enqueue_function[k_reduce_vec4](
        dw,
        part,
        Int32(rows * cols),
        Int32(segs),
        grid_dim=(rows * cols + 255) // 256,
        block_dim=64,
    )
    ctx.enqueue_function[k_reduce_vec4](
        db,
        part_b,
        Int32(rows),
        Int32(segs),
        grid_dim=(rows + 255) // 256,
        block_dim=64,
    )


def k_slots_gemm[
    TN: Int, BACKWARD: Bool
](
    y: Output,
    x: Input,
    w_arena: Input,
    row_idx: Pointer[Int32, ImmutAnyOrigin],
    tile_meta: Pointer[Int32, ImmutAnyOrigin],
    d: Int32,
    n_mtiles: Int32,
):
    """Batched fused gather + packed BF16 GEMM across all active action slots.
    tile_meta[3 * t .. 3 * t + 3] = [w_off, pair_start, pair_count]."""
    var wave = Int32(block_idx.x) * 4 + Int32(thread_idx.x) // 32
    var lane = Int32(thread_idx.x) % 32
    var lo = lane % 16
    var hi = (lane // 16) * 8
    var grid_n = d // Int32(16 * TN)
    if wave >= n_mtiles * grid_n:
        return
    var mt = wave // grid_n
    var c0 = (wave % grid_n) * Int32(16 * TN)
    var w_off = tile_meta[unsafe_offset=3 * mt]
    var p_start = tile_meta[unsafe_offset=3 * mt + 1]
    var p_count = tile_meta[unsafe_offset=3 * mt + 2]
    var src_row = row_idx[unsafe_offset=p_start + min(lo, p_count - 1)]
    var b_off = w_off + (d * d // 2 if BACKWARD else Int32(0))
    var b_base = w_arena.unsafe_offset(b_off).unsafe_bitcast[Int16]()
    var acc = Array[F, TN](fill=F(0))
    var off: Int32 = 0
    while off < d:
        var av = pack(x.unsafe_load[width=8](src_row * d + off + hi))
        comptime for j in range(TN):
            var cj = c0 + Int32(16 * j) + lo
            var idx = (cj // 16 * d + off) * 16 + hi * 16 + lo * 8
            var bv = b_base.unsafe_load[width=8](idx)
            acc[j] = mma(av, bv, acc[j])
        off += 16
    comptime for j in range(TN):
        var col = c0 + Int32(16 * j) + lo
        comptime for h in range(8):
            var row = hi + Int32(h)
            if row < p_count:
                y[unsafe_offset=(p_start + row) * d + col] = acc[j][h]


def slots_gemm(
    ctx: DeviceContext,
    y: Buffer,
    x: Buffer,
    w_arena: Buffer,
    row_idx: DeviceBuffer[DType.int32],
    tile_meta: DeviceBuffer[DType.int32],
    d: Int,
    n_mtiles: Int,
    backward: Bool,
) raises:
    if n_mtiles <= 0:
        return
    var tn = 1 if n_mtiles <= 48 else (2 if n_mtiles <= 128 else 4)
    comptime for TN in [1, 2, 4]:
        if tn == TN:
            var waves = n_mtiles * (d // (16 * TN))
            if backward:
                ctx.enqueue_function[k_slots_gemm[TN, True]](
                    y,
                    x,
                    w_arena,
                    row_idx,
                    tile_meta,
                    Int32(d),
                    Int32(n_mtiles),
                    grid_dim=(waves + 3) // 4,
                    block_dim=128,
                )
            else:
                ctx.enqueue_function[k_slots_gemm[TN, False]](
                    y,
                    x,
                    w_arena,
                    row_idx,
                    tile_meta,
                    Int32(d),
                    Int32(n_mtiles),
                    grid_dim=(waves + 3) // 4,
                    block_dim=128,
                )


def k_slots_wgrad_lds(
    grads: Output,
    dy: Input,
    x: Input,
    tgt: Pointer[Int32, ImmutAnyOrigin],
    src: Pointer[Int32, ImmutAnyOrigin],
    active_meta: Pointer[Int32, ImmutAnyOrigin],
    d: Int32,
):
    """Batched LDS-tiled (64x64x16) fused-gather weight gradient across all active slots.
    active_meta[3 * k .. 3 * k + 3] = [w_off, pair_start, pair_count].
    Directly accumulates into grads[w_off] with no atomics and no segment reduction."""
    comptime SB = 64
    comptime S_STRIDE = 24
    var tid = Int32(thread_idx.x)
    var wave = tid // 32
    var lane = tid % 32
    var lo = lane % 16
    var hi = (lane // 16) * 8
    var wr = (wave // 2) * 32
    var wc = (wave % 2) * 32
    var c_loc = tid % 64
    var k_half = (tid // 64) * 8

    var tiles_1d = d // Int32(SB)
    var tiles_mat = tiles_1d * tiles_1d
    var bid = Int32(block_idx.x)
    var slot_k = bid // tiles_mat
    var rem = bid % tiles_mat
    var r0 = (rem // tiles_1d) * Int32(SB)
    var c0 = (rem % tiles_1d) * Int32(SB)
    var w_off = active_meta[unsafe_offset=3 * slot_k]
    var p_start = active_meta[unsafe_offset=3 * slot_k + 1]
    var p_end = p_start + active_meta[unsafe_offset=3 * slot_k + 2]

    var lds_a = stack_allocation[
        SB * S_STRIDE, Int16, alignment=16, address_space=AddressSpace.SHARED
    ]()
    var lds_b = stack_allocation[
        SB * S_STRIDE, Int16, alignment=16, address_space=AddressSpace.SHARED
    ]()

    var acc = Array[F, 4](fill=F(0))
    var ga = r0 + c_loc
    var gb = c0 + c_loc
    var lds_off = c_loc * Int32(S_STRIDE) + k_half
    var off = p_start
    while off < p_end:
        var u = F(0)
        var v = F(0)
        var z0 = off + k_half
        if z0 + 8 <= p_end:
            comptime for h in range(8):
                var p = z0 + Int32(h)
                u[h] = dy[unsafe_offset=tgt[unsafe_offset=p] * d + ga]
                v[h] = x[unsafe_offset=src[unsafe_offset=p] * d + gb]
        else:
            comptime for h in range(8):
                var p = z0 + Int32(h)
                if p < p_end:
                    u[h] = dy[unsafe_offset=tgt[unsafe_offset=p] * d + ga]
                    v[h] = x[unsafe_offset=src[unsafe_offset=p] * d + gb]
        lds_a.unsafe_store(lds_off, pack(u))
        lds_b.unsafe_store(lds_off, pack(v))
        barrier()
        var av = Array[H, 2](fill=H(0))
        var bv = Array[H, 2](fill=H(0))
        comptime for i in range(2):
            av[i] = lds_a.unsafe_load[width=8](
                (wr + Int32(16 * i) + lo) * Int32(S_STRIDE) + hi
            )
        comptime for j in range(2):
            bv[j] = lds_b.unsafe_load[width=8](
                (wc + Int32(16 * j) + lo) * Int32(S_STRIDE) + hi
            )
        comptime for i in range(2):
            comptime for j in range(2):
                acc[i * 2 + j] = mma(av[i], bv[j], acc[i * 2 + j])
        barrier()
        off += 16

    comptime for j in range(2):
        var col = c0 + wc + Int32(16 * j) + lo
        comptime for i in range(2):
            comptime for h in range(8):
                var row = r0 + wr + Int32(16 * i + h) + hi
                grads[unsafe_offset=w_off + row * d + col] += acc[i * 2 + j][h]


def slots_wgrad(
    ctx: DeviceContext,
    grads: Buffer,
    dy: Buffer,
    x: Buffer,
    tgt: DeviceBuffer[DType.int32],
    src: DeviceBuffer[DType.int32],
    active_meta: DeviceBuffer[DType.int32],
    d: Int,
    n_active: Int,
) raises:
    if n_active <= 0:
        return
    var tiles_1d = d // 64
    ctx.enqueue_function[k_slots_wgrad_lds](
        grads,
        dy,
        x,
        tgt,
        src,
        active_meta,
        Int32(d),
        grid_dim=n_active * tiles_1d * tiles_1d,
        block_dim=128,
    )
