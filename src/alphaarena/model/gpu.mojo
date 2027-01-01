"""The batched GPU engine: the transformer trunk and the policy head for many frames at once.

The input embeddings and value head can run on either device (model/__init__.mojo).
The trunk runs here on whole batches. Tokens of all frames are packed into one matrix,
attention is restricted to each frame's own rows by per-token offsets, and the weights stay on
the device between updates.

Every reduction runs in a fixed order (fixed accumulators per thread, fixed segments summed in
order), with no atomics, so a run with the same batches gives the same bits every time.

Matrix products keep a tile of outputs in registers and prefetch the next
inputs. Short projections use smaller output tiles to fill the device.
Long reductions use independent accumulators and fixed segments combined
by a second kernel.
"""
from max.gpu import block_idx, block_dim, thread_idx
from max.gpu.primitives.warp import shuffle_xor
from max.gpu.host import DeviceContext, DeviceBuffer, HostBuffer
from std.math import exp, sqrt, erf
from std.os import getenv, setenv
from std.sys import simd_width_of
from std.time import perf_counter_ns
from .gpu_embed import Embeddings
from .bf16 import (
    launch as launch_bf16,
    launch_lds as launch_bf16_lds,
    supported as bf16_supported,
    pack_weights,
    fused_grad,
    slots_gemm,
    slots_wgrad,
)

comptime FP = Pointer[Float32, ImmutAnyOrigin]
comptime FM = Pointer[Float32, MutAnyOrigin]
comptime IP = Pointer[Int32, ImmutAnyOrigin]
comptime FBuf = DeviceBuffer[DType.float32]
comptime IBuf = DeviceBuffer[DType.int32]
comptime BLOCK = 64
# A 4x4 tile needs 32,768 threads at this many outputs. Larger
# projections can increase register reuse while retaining parallelism.
comptime SMALL_PROJECTION = 524288
comptime PART_FLOATS = 4194304
"""The room a weight gradient's per-segment sums may take before its segments grow."""
comptime SUM_SEG = 64
"""Rows per segment of a column sum."""


@always_inline
def gid() -> Int32:
    return Int32(block_idx.x * block_dim.x + thread_idx.x)


def tile(n: Int) -> Int:
    """The widest register tile (8, 4 or 1) that divides `n`."""
    if n % 8 == 0:
        return 8
    if n % 4 == 0:
        return 4
    return 1


# ---- Kernels. Matrices are row-major. `wt` is a weight stored input-major (cols x rows). ----


def k_linear[
    TR: Int, TC: Int, TM: Int = 4
](
    y: FM,
    x: FP,
    wt: FP,
    bias: FP,
    res: FP,
    rows: Int32,
    cols: Int32,
    batch: Int32,
    mode: Int32,
):
    """Project TM batch rows onto TR outputs per thread, adding bias
    unless mode is 1 and a residual only for mode 3. Prefetch the
    next TC features while accumulating the current tile in column order.
    """
    comptime V = SIMD[DType.float32, TR]
    comptime T = SIMD[DType.float32, TC]
    var index = gid()
    var rg = rows // Int32(TR)
    var first = index // rg * Int32(TM)
    if first >= batch:
        return
    var row = (index % rg) * Int32(TR)
    var acc = Array[V, TM](fill=V(0))
    var base = Array[Int, TM](fill=0)
    comptime for i in range(TM):
        base[i] = Int(min(batch - 1, first + Int32(i)) * cols)
    var a = Array[T, TM](fill=T(0))
    var b = Array[V, TC](fill=V(0))
    var offset = Int(row)
    if cols > 0:
        comptime for i in range(TM):
            a[i] = x.unsafe_load[width=TC](base[i])
        comptime for j in range(TC):
            b[j] = wt.unsafe_load[width=TR](offset + j * Int(rows))
        var col = Int32(TC)
        while col < cols:
            var next_a = Array[T, TM](fill=T(0))
            var next_b = Array[V, TC](fill=V(0))
            comptime for i in range(TM):
                next_a[i] = x.unsafe_load[width=TC](base[i] + Int(col))
            offset += TC * Int(rows)
            comptime for j in range(TC):
                next_b[j] = wt.unsafe_load[width=TR](offset + j * Int(rows))
            comptime for j in range(TC):
                comptime for i in range(TM):
                    acc[i] += a[i][j] * b[j]
            a = next_a^
            b = next_b^
            col += Int32(TC)
        comptime for j in range(TC):
            comptime for i in range(TM):
                acc[i] += a[i][j] * b[j]
    var add = V(0)
    if mode != 1:
        add = bias.unsafe_load[width=TR](row)
    comptime for i in range(TM):
        var r = first + Int32(i)
        if r < batch:
            var at = r * rows + row
            var v = acc[i]
            if mode != 1:
                v += add
            if mode == 3:
                v += res.unsafe_load[width=TR](at)
            y.unsafe_store(at, v)


def k_wgrad_seg[
    TR: Int, TC: Int
](part: FM, dy: FP, x: FP, rows: Int32, cols: Int32, batch: Int32, seg: Int32):
    """part[s, r, c] = sum over the rows n of segment s (`seg` rows) of dy[n, r] * x[n, c].
    """
    comptime V = SIMD[DType.float32, TC]
    var index = gid()
    var cg = cols // Int32(TC)
    var rg = rows // Int32(TR)
    var segs = (batch + seg - 1) // seg
    if index >= rg * cg * segs:
        return
    var s = index // (rg * cg)
    var rem = index % (rg * cg)
    var row = (rem // cg) * Int32(TR)
    var col = (rem % cg) * Int32(TC)
    var acc = Array[V, TR](fill=V(0))
    # Issue independent loads together, preserving every segment boundary
    # and each output's sequential accumulation, including a partial segment.
    comptime UNROLL = 8 if TR * TC <= 16 else 4
    var start = s * seg
    var end = min(batch, start + seg)
    var ay = Int(start * rows + row)
    var ax = Int(start * cols + col)
    while start + Int32(UNROLL) <= end:
        comptime for j in range(UNROLL):
            var dv = dy.unsafe_load[width=TR](ay + j * Int(rows))
            var xv = x.unsafe_load[width=TC](ax + j * Int(cols))
            comptime for t in range(TR):
                acc[t] += dv[t] * xv
        start += Int32(UNROLL)
        ay += UNROLL * Int(rows)
        ax += UNROLL * Int(cols)
    for n in range(start, end):
        var xv = x.unsafe_load[width=TC](n * cols + col)
        var dv = dy.unsafe_load[width=TR](n * rows + row)
        comptime for t in range(TR):
            acc[t] += dv[t] * xv
    comptime for t in range(TR):
        part.unsafe_store(
            s * rows * cols + (row + Int32(t)) * cols + col, acc[t]
        )


def k_reduce(dst: FM, part: FP, size: Int32, segs: Int32):
    """dst[e] += the sum over segments s of part[s, e], with four accumulators (s mod 4)
    added as (0 + 1) + (2 + 3)."""
    var e = gid()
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
    dst[unsafe_offset=e] += (a0 + a1) + (a2 + a3)


def k_reduce_pair(
    dw: FM, db: FM, pw: FP, pb: FP, size: Int32, segs: Int32
):
    """Reduce norm weight and bias in parallel across four 8-lane groups.
    Group g sums segments g, g + 4, ... in order. The two shuffles preserve
    the existing (sum0 + sum1) + (sum2 + sum3) reduction.
    """
    var index = gid()
    var e = (index // 32) * 8 + index % 8
    var group = (index % 32) // 8
    var w: Float32 = 0
    var b: Float32 = 0
    if e < size:
        var s = group
        while s + 12 < segs:
            comptime for i in range(4):
                var off = (s + Int32(i * 4)) * size + e
                w += pw[unsafe_offset=off]
                b += pb[unsafe_offset=off]
            s += 16
        while s < segs:
            w += pw[unsafe_offset=s * size + e]
            b += pb[unsafe_offset=s * size + e]
            s += 4
    w += shuffle_xor(w, 8)
    b += shuffle_xor(b, 8)
    w += shuffle_xor(w, 16)
    b += shuffle_xor(b, 16)
    if group == 0 and e < size:
        dw[unsafe_offset=e] += w
        db[unsafe_offset=e] += b


@always_inline
def warp_sum32(var v: Float32) -> Float32:
    v += shuffle_xor(v, 16)
    v += shuffle_xor(v, 8)
    v += shuffle_xor(v, 4)
    v += shuffle_xor(v, 2)
    v += shuffle_xor(v, 1)
    return v


def k_norm_warp[
    E: Int, STORE_TAPE: Bool, BF16_NORM: Bool = False
](
    y: FM,
    hat: FM,
    inv: FM,
    x: FP,
    w: FP,
    b: FP,
    count: Int32,
):
    """Single-pass warp-parallel LayerNorm forward: one 32-lane warp per row of 32*E floats."""
    comptime VW = 4 if E % 4 == 0 else (2 if E % 2 == 0 else 1)
    comptime STEPS = E // VW
    comptime V = SIMD[DType.float32, VW]
    var tid = Int32(thread_idx.x)
    var r = Int32(block_idx.x) * 4 + (tid // 32)
    if r >= count:
        return
    var lane = tid % 32
    var base = r * Int32(32 * E)
    var xs = Array[V, STEPS](fill=V(0))
    var total: Float32 = 0
    comptime for step in range(STEPS):
        var col = Int32(step * 32 * VW) + lane * Int32(VW)
        var v = x.unsafe_load[width=VW](base + col)
        xs[step] = v
        total += v.reduce_add()
    var m = warp_sum32(total) / Float32(32 * E)
    var sq: Float32 = 0
    comptime for step in range(STEPS):
        var c = xs[step] - m
        xs[step] = c
        sq += (c * c).reduce_add()
    var iv = 1 / sqrt(warp_sum32(sq) / Float32(32 * E) + Float32(0.00001))
    comptime if STORE_TAPE:
        if lane == 0:
            inv[unsafe_offset=r] = iv
    comptime for step in range(STEPS):
        var col = Int32(step * 32 * VW) + lane * Int32(VW)
        var h = xs[step] * iv
        comptime if STORE_TAPE:
            hat.unsafe_store(base + col, h)
        var v = h * w.unsafe_load[width=VW](col) + b.unsafe_load[width=VW](col)
        comptime if BF16_NORM:
            y.unsafe_bitcast[BFloat16]().unsafe_store(
                base + col, v.cast[DType.bfloat16]()
            )
        else:
            y.unsafe_store(base + col, v)


def k_norm_bwd_warp[
    E: Int
](
    dx: FM,
    dy: FP,
    hat: FP,
    inv: FP,
    w: FP,
    base_buf: FP,
    count: Int32,
    use_base: Int32,
):
    """Single-pass warp-parallel LayerNorm backward: one 32-lane warp per row of 32*E floats."""
    comptime VW = 4 if E % 4 == 0 else (2 if E % 2 == 0 else 1)
    comptime STEPS = E // VW
    comptime V = SIMD[DType.float32, VW]
    var tid = Int32(thread_idx.x)
    var r = Int32(block_idx.x) * 4 + (tid // 32)
    if r >= count:
        return
    var lane = tid % 32
    var base = r * Int32(32 * E)
    var hs = Array[V, STEPS](fill=V(0))
    var ghs = Array[V, STEPS](fill=V(0))
    var total: Float32 = 0
    var product: Float32 = 0
    comptime for step in range(STEPS):
        var col = Int32(step * 32 * VW) + lane * Int32(VW)
        var h = hat.unsafe_load[width=VW](base + col)
        var gh = dy.unsafe_load[width=VW](base + col) * w.unsafe_load[
            width=VW
        ](col)
        hs[step] = h
        ghs[step] = gh
        total += gh.reduce_add()
        product += (gh * h).reduce_add()
    var mg = warp_sum32(total) / Float32(32 * E)
    var mp = warp_sum32(product) / Float32(32 * E)
    var iv = inv[unsafe_offset=r]
    comptime for step in range(STEPS):
        var col = Int32(step * 32 * VW) + lane * Int32(VW)
        var g = iv * (ghs[step] - mg - hs[step] * mp)
        if use_base != 0:
            g += base_buf.unsafe_load[width=VW](base + col)
        dx.unsafe_store(base + col, g)


def k_norm_fused[
    TW: Int
](
    y: FM,
    hat: FM,
    inv: FM,
    x: FP,
    w: FP,
    b: FP,
    width: Int32,
    count: Int32,
):
    """Fused LayerNorm forward: one thread per row computes stats and writes hat and y."""
    comptime V = SIMD[DType.float32, TW]
    var r = gid()
    if r >= count:
        return
    var base = r * width
    var acc = V(0)
    var i: Int32 = 0
    while i < width:
        acc += x.unsafe_load[width=TW](base + i)
        i += Int32(TW)
    var m = acc.reduce_add() / Float32(width)
    acc = V(0)
    i = 0
    while i < width:
        var c = x.unsafe_load[width=TW](base + i) - m
        acc += c * c
        i += Int32(TW)
    var iv = 1 / sqrt(acc.reduce_add() / Float32(width) + 0.00001)
    inv[unsafe_offset=r] = iv
    i = 0
    while i < width:
        var h = (x.unsafe_load[width=TW](base + i) - m) * iv
        hat.unsafe_store(base + i, h)
        y.unsafe_store(
            base + i,
            h * w.unsafe_load[width=TW](i) + b.unsafe_load[width=TW](i),
        )
        i += Int32(TW)


def k_norm_bwd_fused[
    TW: Int
](
    dx: FM,
    dy: FP,
    hat: FP,
    inv: FP,
    w: FP,
    base_buf: FP,
    width: Int32,
    count: Int32,
    use_base: Int32,
):
    """Fused LayerNorm backward for dx: one thread per row computes stats and applies them."""
    comptime V = SIMD[DType.float32, TW]
    var r = gid()
    if r >= count:
        return
    var base = r * width
    var total = V(0)
    var product = V(0)
    var i: Int32 = 0
    while i < width:
        var gh = dy.unsafe_load[width=TW](base + i) * w.unsafe_load[width=TW](i)
        total += gh
        product += gh * hat.unsafe_load[width=TW](base + i)
        i += Int32(TW)
    var mg = total.reduce_add() / Float32(width)
    var mp = product.reduce_add() / Float32(width)
    var iv = inv[unsafe_offset=r]
    i = 0
    while i < width:
        var h = hat.unsafe_load[width=TW](base + i)
        var gh = dy.unsafe_load[width=TW](base + i) * w.unsafe_load[width=TW](i)
        var g = iv * (gh - mg - h * mp)
        if use_base != 0:
            g += base_buf.unsafe_load[width=TW](base + i)
        dx.unsafe_store(base + i, g)
        i += Int32(TW)


def k_colsum_seg[TW: Int](part: FM, dy: FP, rows: Int32, batch: Int32):
    """part[s, r] = sum over the rows n of segment s (SUM_SEG rows) of dy[n, r].
    """
    comptime V = SIMD[DType.float32, TW]
    var index = gid()
    var seg = Int32(SUM_SEG)
    var rg = rows // Int32(TW)
    var segs = (batch + seg - 1) // seg
    if index >= segs * rg:
        return
    var s = index // rg
    var row = (index % rg) * Int32(TW)
    var acc = V(0)
    for n in range(s * seg, min(batch, (s + 1) * seg)):
        acc += dy.unsafe_load[width=TW](n * rows + row)
    part.unsafe_store(s * rows + row, acc)


def k_row_stats[TW: Int](mean: FM, inv: FM, x: FP, width: Int32, count: Int32):
    """Per row of x: its mean and 1 / sqrt(variance + 1e-5)."""
    comptime V = SIMD[DType.float32, TW]
    var r = gid()
    if r >= count:
        return
    var base = r * width
    var acc = V(0)
    var i: Int32 = 0
    while i < width:
        acc += x.unsafe_load[width=TW](base + i)
        i += Int32(TW)
    var m = acc.reduce_add() / Float32(width)
    acc = V(0)
    i = 0
    while i < width:
        var c = x.unsafe_load[width=TW](base + i) - m
        acc += c * c
        i += Int32(TW)
    mean[unsafe_offset=r] = m
    inv[unsafe_offset=r] = 1 / sqrt(acc.reduce_add() / Float32(width) + 0.00001)


def k_norm_apply(
    y: FM,
    hat: FM,
    mean: FP,
    inv: FP,
    x: FP,
    w: FP,
    b: FP,
    width: Int32,
    count: Int32,
):
    """Layer normalization given `k_row_stats`: hat is the normalized row, y = hat * w + b.
    """
    var e = gid()
    if e >= count * width:
        return
    var r = e // width
    var i = e % width
    var h = (x[unsafe_offset=e] - mean[unsafe_offset=r]) * inv[unsafe_offset=r]
    hat[unsafe_offset=e] = h
    y[unsafe_offset=e] = h * w[unsafe_offset=i] + b[unsafe_offset=i]


def k_norm_bwd_stats[
    TW: Int
](mg: FM, mp: FM, dy: FP, hat: FP, w: FP, width: Int32, count: Int32):
    """Per row: the means of dy * w and of dy * w * hat."""
    comptime V = SIMD[DType.float32, TW]
    var r = gid()
    if r >= count:
        return
    var base = r * width
    var total = V(0)
    var product = V(0)
    var i: Int32 = 0
    while i < width:
        var gh = dy.unsafe_load[width=TW](base + i) * w.unsafe_load[width=TW](i)
        total += gh
        product += gh * hat.unsafe_load[width=TW](base + i)
        i += Int32(TW)
    mg[unsafe_offset=r] = total.reduce_add() / Float32(width)
    mp[unsafe_offset=r] = product.reduce_add() / Float32(width)


def k_norm_bwd_apply(
    dx: FM,
    dy: FP,
    hat: FP,
    inv: FP,
    w: FP,
    mg: FP,
    mp: FP,
    base: FP,
    width: Int32,
    count: Int32,
    use_base: Int32,
):
    """dx = (base if use_base) + the gradient of a layer normalization's input given dy.
    """
    var e = gid()
    if e >= count * width:
        return
    var r = e // width
    var i = e % width
    var gh = dy[unsafe_offset=e] * w[unsafe_offset=i]
    var g = inv[unsafe_offset=r] * (
        gh - mg[unsafe_offset=r] - hat[unsafe_offset=e] * mp[unsafe_offset=r]
    )
    if use_base != 0:
        g += base[unsafe_offset=e]
    dx[unsafe_offset=e] = g


def k_normgrad_seg[
    TW: Int
](pw: FM, pb: FM, dy: FP, hat: FP, width: Int32, count: Int32):
    """Per segment (SUM_SEG rows): pw[s, i] = sum of dy * hat, pb[s, i] = sum of dy.
    """
    comptime V = SIMD[DType.float32, TW]
    var index = gid()
    var seg = Int32(SUM_SEG)
    var cg = width // Int32(TW)
    var segs = (count + seg - 1) // seg
    if index >= segs * cg:
        return
    var s = index // cg
    var i = (index % cg) * Int32(TW)
    var gw = V(0)
    var gb = V(0)
    # Keep multiple row loads in flight without reassociating the sums.
    var r = s * seg
    var end = min(r + seg, count)
    while r + 8 <= end:
        comptime for k in range(8):
            var off = (r + Int32(k)) * width + i
            var g = dy.unsafe_load[width=TW](off)
            gw += g * hat.unsafe_load[width=TW](off)
            gb += g
        r += 8
    while r < end:
        var g = dy.unsafe_load[width=TW](r * width + i)
        gw += g * hat.unsafe_load[width=TW](r * width + i)
        gb += g
        r += 1
    pw.unsafe_store(s * width + i, gw)
    pb.unsafe_store(s * width + i, gb)


# Attention. A frame with n tokens keeps, per head, an n x np matrix of scores (np is n
# rounded up to a multiple of 8) at tprob[token] + (head * n + row) * np. The kernels' time
# goes to sweeping these matrices, so they sweep them as few times as they can: the scores are
# stored raw, with each row's largest score and the reciprocal of its sum of exponentials
# (`stat`, two floats per token and head). Backward turns scores into probabilities
# in place while computing dS, so the product for dV can reuse them.
#
# Keys and values are first packed head by head with the token index last ("transposed"), so
# that eight neighbouring tokens load as one vector: at tkt[token] + (head * width + p) * np +
# local.


def k_attn_pack(
    kt: FM,
    qkv: FP,
    tstart: IP,
    tcount: IP,
    tkt: IP,
    d: Int32,
    heads: Int32,
    tokens: Int32,
    part: Int32,
):
    """Transpose part 1 (keys) or 2 (values) of qkv, frame by frame."""
    var index = gid()
    if index >= tokens * d:
        return
    var j = index // d
    var c = index % d
    var n = tcount[unsafe_offset=j]
    var np = (n + 7) // 8 * 8
    var local = j - tstart[unsafe_offset=j]
    kt[unsafe_offset=tkt[unsafe_offset=j] + c * np + local] = qkv[
        unsafe_offset=j * 3 * d + part * d + c
    ]


def k_attn_scores[
    TP: Int
](
    s: FM,
    tmax: FM,
    a: FP,
    bt: FP,
    grow: IP,
    tstart: IP,
    tcount: IP,
    tprob: IP,
    tkt: IP,
    d: Int32,
    heads: Int32,
    groups: Int32,
    tiles: Int32,
):
    """s[i, j] = sum over p of a[i, head, p] * bt[head, p, j], for the tokens i and j of one
    frame: the queries in `a` (3 d floats per token) times the packed keys. A thread computes
    four rows i (a group) by eight columns j, and writes the largest of each row's eight
    scores to tmax (an eighth the size of s)."""
    comptime V = SIMD[DType.float32, 8]
    var index = gid()
    if index >= groups * heads * tiles:
        return
    var t = index % tiles
    var gh = index // tiles
    var h = gh % heads
    var i0 = grow[unsafe_offset=gh // heads]
    var n = tcount[unsafe_offset=i0]
    if t * 8 >= n:
        return
    var np = (n + 7) // 8 * 8
    var width = d // heads
    var first = tstart[unsafe_offset=i0]
    var last = first + n - 1
    var i1 = min(i0 + 1, last)
    var i2 = min(i0 + 2, last)
    var i3 = min(i0 + 3, last)
    var at = tkt[unsafe_offset=i0] + h * width * np + t * 8
    var off = h * width
    var acc = Array[V, 4](fill=V(0))
    var p: Int32 = 0
    while p < width:
        var a0 = a.unsafe_load[width=TP](i0 * 3 * d + off + p)
        var a1 = a.unsafe_load[width=TP](i1 * 3 * d + off + p)
        var a2 = a.unsafe_load[width=TP](i2 * 3 * d + off + p)
        var a3 = a.unsafe_load[width=TP](i3 * 3 * d + off + p)
        comptime for k in range(TP):
            var bv = bt.unsafe_load[width=8](at + (p + Int32(k)) * np)
            acc[0] += a0[k] * bv
            acc[1] += a1[k] * bv
            acc[2] += a2[k] * bv
            acc[3] += a3[k] * bv
        p += Int32(TP)
    var row = tprob[unsafe_offset=i0] + (h * n + i0 - first) * np + t * 8
    comptime for r in range(4):
        if i0 + Int32(r) <= last:
            var top = acc[r][0]
            comptime for k in range(1, 8):
                if t * 8 + Int32(k) < n:
                    top = max(top, acc[r][k])
            s.unsafe_store(row + Int32(r) * np, acc[r])
            tmax[unsafe_offset=(row + Int32(r) * np) // 8] = top


def k_attn_largest(
    stat: FM,
    tmax: FP,
    tstart: IP,
    tcount: IP,
    tprob: IP,
    heads: Int32,
    tokens: Int32,
):
    """stat[token, head][0] = the largest score of the row, from the tiles' largest.
    """
    var index = gid()
    if index >= tokens * heads:
        return
    var i = index // heads
    var h = index % heads
    var n = tcount[unsafe_offset=i]
    var np = (n + 7) // 8 * 8
    var base = (
        tprob[unsafe_offset=i] + (h * n + i - tstart[unsafe_offset=i]) * np
    ) // 8
    var top = tmax[unsafe_offset=base]
    for t in range(Int32(1), np // 8):
        top = max(top, tmax[unsafe_offset=base + t])
    stat[unsafe_offset=2 * index] = top


def k_attn_context[
    TP: Int
](
    dst: FM,
    stat: FM,
    s: FP,
    qkv: FP,
    grow: IP,
    tstart: IP,
    tcount: IP,
    tprob: IP,
    d: Int32,
    heads: Int32,
    groups: Int32,
    scale: Float32,
):
    """dst[i, head, p] = sum over j of softmax(scale * s[i])[j] * value[j, head, p], and
    stat[i, head][1] = 1 / the sum over j of exp(scale * (s[i, j] - stat[i, head][0])). A
    thread computes four rows i by TP columns p."""
    comptime V = SIMD[DType.float32, TP]
    var index = gid()
    var width = d // heads
    var pg = width // Int32(TP)
    if index >= groups * heads * pg:
        return
    var p = (index % pg) * Int32(TP)
    var gh = index // pg
    var h = gh % heads
    var i0 = grow[unsafe_offset=gh // heads]
    var n = tcount[unsafe_offset=i0]
    var np = (n + 7) // 8 * 8
    var first = tstart[unsafe_offset=i0]
    var last = first + n - 1
    var base = tprob[unsafe_offset=i0] + h * n * np
    var rows = Array[Int32, 4](fill=i0)
    comptime for r in range(1, 4):
        rows[r] = min(i0 + Int32(r), last)
    var top = Array[Float32, 4](fill=0)
    comptime for r in range(4):
        top[r] = stat[unsafe_offset=2 * (rows[r] * heads + h)]
    var at = first * 3 * d + 2 * d + h * width + p
    var acc = Array[V, 4](fill=V(0))
    var total = Array[Float32, 4](fill=0)
    var j: Int32 = 0
    while j < n:
        var e = Array[SIMD[DType.float32, 8], 4](fill=SIMD[DType.float32, 8](0))
        comptime for r in range(4):
            e[r] = exp(
                scale
                * (
                    s.unsafe_load[width=8](base + (rows[r] - first) * np + j)
                    - top[r]
                )
            )
        comptime for k in range(8):
            if j + Int32(k) < n:
                var v = qkv.unsafe_load[width=TP](at + (j + Int32(k)) * 3 * d)
                comptime for r in range(4):
                    acc[r] += e[r][k] * v
                    total[r] += e[r][k]
        j += 8
    comptime for r in range(4):
        if i0 + Int32(r) <= last:
            var inv = 1 / total[r]
            dst.unsafe_store((i0 + Int32(r)) * d + h * width + p, acc[r] * inv)
            if p == 0:
                stat[unsafe_offset=2 * ((i0 + Int32(r)) * heads + h) + 1] = inv


def k_attn_center[
    TW: Int
](center: FM, dc: FP, context: FP, d: Int32, heads: Int32, tokens: Int32):
    """center[token, head] = dc . context over the head's columns. It equals the sum over j of
    p[i, j] * dp[i, j], which the softmax's backward pass subtracts, without a sweep of the
    matrices."""
    comptime V = SIMD[DType.float32, TW]
    var index = gid()
    if index >= tokens * heads:
        return
    var width = d // heads
    var at = (index // heads) * d + (index % heads) * width
    var acc = V(0)
    var p: Int32 = 0
    while p < width:
        acc += dc.unsafe_load[width=TW](at + p) * context.unsafe_load[width=TW](
            at + p
        )
        p += Int32(TW)
    center[unsafe_offset=index] = acc.reduce_add()


def k_attn_dscores[
    TP: Int
](
    ds: FM,
    s: FM,
    stat: FP,
    center: FP,
    a: FP,
    bt: FP,
    grow: IP,
    tstart: IP,
    tcount: IP,
    tprob: IP,
    tkt: IP,
    d: Int32,
    heads: Int32,
    groups: Int32,
    tiles: Int32,
    scale: Float32,
):
    """The gradient of the scores: ds[i, j] = p[i, j] * (dp[i, j] - center[i]) * scale, where
    dp[i, j] = sum over p of a[i, head, p] * bt[head, p, j] is the gradient of the
    probabilities (`a` the context's gradient, d floats per token; `bt` the packed values).
    A thread computes four rows i by eight columns j."""
    comptime V = SIMD[DType.float32, 8]
    var index = gid()
    if index >= groups * heads * tiles:
        return
    var t = index % tiles
    var gh = index // tiles
    var h = gh % heads
    var i0 = grow[unsafe_offset=gh // heads]
    var n = tcount[unsafe_offset=i0]
    if t * 8 >= n:
        return
    var np = (n + 7) // 8 * 8
    var width = d // heads
    var first = tstart[unsafe_offset=i0]
    var last = first + n - 1
    var i1 = min(i0 + 1, last)
    var i2 = min(i0 + 2, last)
    var i3 = min(i0 + 3, last)
    var at = tkt[unsafe_offset=i0] + h * width * np + t * 8
    var off = h * width
    var acc = Array[V, 4](fill=V(0))
    var p: Int32 = 0
    while p < width:
        var a0 = a.unsafe_load[width=TP](i0 * d + off + p)
        var a1 = a.unsafe_load[width=TP](i1 * d + off + p)
        var a2 = a.unsafe_load[width=TP](i2 * d + off + p)
        var a3 = a.unsafe_load[width=TP](i3 * d + off + p)
        comptime for k in range(TP):
            var bv = bt.unsafe_load[width=8](at + (p + Int32(k)) * np)
            acc[0] += a0[k] * bv
            acc[1] += a1[k] * bv
            acc[2] += a2[k] * bv
            acc[3] += a3[k] * bv
        p += Int32(TP)
    var row = tprob[unsafe_offset=i0] + (h * n + i0 - first) * np + t * 8
    comptime for r in range(4):
        if i0 + Int32(r) <= last:
            var which = (i0 + Int32(r)) * heads + h
            var st = stat.unsafe_load[width=2](2 * which)
            var at_row = row + Int32(r) * np
            var prob = (
                exp(scale * (s.unsafe_load[width=8](at_row) - st[0])) * st[1]
            )
            # This thread owns the entire tile. dV is the only remaining reader.
            s.unsafe_store(at_row, prob)
            ds.unsafe_store(
                at_row, prob * (acc[r] - center[unsafe_offset=which]) * scale
            )


def k_attn_rows[
    TP: Int
](
    dst: FM,
    m: FP,
    src: FP,
    grow: IP,
    tstart: IP,
    tcount: IP,
    tprob: IP,
    d: Int32,
    heads: Int32,
    groups: Int32,
    dst_stride: Int32,
    src_offset: Int32,
):
    """dst[i, head, p] = sum over j of m[i, j] * src[j, src_offset + head, p]: the scores-shaped
    matrix m times per-token vectors of qkv layout (3 d per token). A thread computes four
    rows i by TP columns p."""
    comptime V = SIMD[DType.float32, TP]
    var index = gid()
    var width = d // heads
    var pg = width // Int32(TP)
    if index >= groups * heads * pg:
        return
    var p = (index % pg) * Int32(TP)
    var gh = index // pg
    var h = gh % heads
    var i0 = grow[unsafe_offset=gh // heads]
    var n = tcount[unsafe_offset=i0]
    var np = (n + 7) // 8 * 8
    var first = tstart[unsafe_offset=i0]
    var last = first + n - 1
    var base = tprob[unsafe_offset=i0] + h * n * np
    var r0 = base + (i0 - first) * np
    var r1 = base + (min(i0 + 1, last) - first) * np
    var r2 = base + (min(i0 + 2, last) - first) * np
    var r3 = base + (min(i0 + 3, last) - first) * np
    var at = first * 3 * d + src_offset + h * width + p
    var t0 = V(0)
    var t1 = V(0)
    var t2 = V(0)
    var t3 = V(0)
    # The rows of m are read eight columns at a time (they are padded to a multiple of eight);
    # the columns past the frame's last token are skipped.
    var j: Int32 = 0
    while j < n:
        var m0 = m.unsafe_load[width=8](r0 + j)
        var m1 = m.unsafe_load[width=8](r1 + j)
        var m2 = m.unsafe_load[width=8](r2 + j)
        var m3 = m.unsafe_load[width=8](r3 + j)
        comptime for k in range(8):
            if j + Int32(k) < n:
                var v = src.unsafe_load[width=TP](at + (j + Int32(k)) * 3 * d)
                t0 += m0[k] * v
                t1 += m1[k] * v
                t2 += m2[k] * v
                t3 += m3[k] * v
        j += 8
    var o = i0 * dst_stride + h * width + p
    dst.unsafe_store(o, t0)
    if i0 + 1 <= last:
        dst.unsafe_store(o + dst_stride, t1)
    if i0 + 2 <= last:
        dst.unsafe_store(o + 2 * dst_stride, t2)
    if i0 + 3 <= last:
        dst.unsafe_store(o + 3 * dst_stride, t3)


def k_attn_cols[
    TP: Int
](
    dst: FM,
    m: FP,
    src: FP,
    grow: IP,
    tstart: IP,
    tcount: IP,
    tprob: IP,
    d: Int32,
    heads: Int32,
    groups: Int32,
    dst_offset: Int32,
    src_stride: Int32,
):
    """dst[j, dst_offset + head, p] = sum over i of m[i, j] * src[i, head, p]: the transpose
    of the scores-shaped matrix m times per-token vectors (`src_stride` floats per token),
    into qkv layout. A thread computes four columns j by TP columns p."""
    comptime V = SIMD[DType.float32, TP]
    var index = gid()
    var width = d // heads
    var pg = width // Int32(TP)
    if index >= groups * heads * pg:
        return
    var p = (index % pg) * Int32(TP)
    var gh = index // pg
    var h = gh % heads
    var j0 = grow[unsafe_offset=gh // heads]
    var n = tcount[unsafe_offset=j0]
    var np = (n + 7) // 8 * 8
    var first = tstart[unsafe_offset=j0]
    var last = first + n - 1
    var column = tprob[unsafe_offset=j0] + h * n * np + j0 - first
    var at = first * src_stride + h * width + p
    var t0 = V(0)
    var t1 = V(0)
    var t2 = V(0)
    var t3 = V(0)
    for i in range(n):
        var v = src.unsafe_load[width=TP](at + i * src_stride)
        var c = m.unsafe_load[width=4](column + i * np)
        t0 += c[0] * v
        t1 += c[1] * v
        t2 += c[2] * v
        t3 += c[3] * v
    var o = j0 * 3 * d + dst_offset + h * width + p
    dst.unsafe_store(o, t0)
    if j0 + 1 <= last:
        dst.unsafe_store(o + 3 * d, t1)
    if j0 + 2 <= last:
        dst.unsafe_store(o + 6 * d, t2)
    if j0 + 3 <= last:
        dst.unsafe_store(o + 9 * d, t3)


@always_inline
def subwarp_sum8(var v: Float32) -> Float32:
    v += shuffle_xor(v, 4)
    v += shuffle_xor(v, 2)
    v += shuffle_xor(v, 1)
    return v


def k_attn_warp_fwd[
    W: Int, STORE_PROBS: Bool
](
    dst: FM,
    probs: FM,
    qkv: FP,
    grow: IP,
    tstart: IP,
    tcount: IP,
    tprob: IP,
    d: Int32,
    heads: Int32,
    groups: Int32,
    scale: Float32,
):
    """Online FlashAttention forward for any sequence length: 8 lanes per (2 tokens, head),
    reusing K and V loads across 2 tokens of the same frame with single-exp online softmax."""
    comptime E = W // 8
    comptime VW = 4 if E % 4 == 0 else 2
    comptime STEPS = E // VW
    comptime V = SIMD[DType.float32, VW]
    var tid = Int32(thread_idx.x)
    var slot = Int32(block_idx.x) * 16 + (tid // 8)
    var total_slots = groups * 2 * heads
    if slot >= total_slots:
        return
    var lane = tid % 8
    var h = slot % heads
    var gh = slot // heads
    var g = gh // 2
    var half = gh & 1
    var i0 = grow[unsafe_offset=g] + half * 2
    var base_row = grow[unsafe_offset=g]
    var first = tstart[unsafe_offset=base_row]
    var n = tcount[unsafe_offset=base_row]
    var last = first + n - 1
    if i0 > last:
        return
    var has1 = i0 + 1 <= last
    var i1 = i0 + 1 if has1 else i0
    var h_off = h * Int32(W)
    var q0_base = i0 * 3 * d + h_off
    var q1_base = i1 * 3 * d + h_off
    var k_off = d + h_off
    var v_off = 2 * d + h_off
    var q0 = Array[V, STEPS](fill=V(0))
    var q1 = Array[V, STEPS](fill=V(0))
    comptime for step in range(STEPS):
        var col = Int32(step * 8 * VW) + lane * Int32(VW)
        q0[step] = qkv.unsafe_load[width=VW](q0_base + col)
        q1[step] = qkv.unsafe_load[width=VW](q1_base + col)
    var out0 = Array[V, STEPS](fill=V(0))
    var out1 = Array[V, STEPS](fill=V(0))
    var m0: Float32 = 0
    var l0: Float32 = 0
    var m1: Float32 = 0
    var l1: Float32 = 0
    var s0_a: Float32 = 0
    var s0_b: Float32 = 0
    var s1_a: Float32 = 0
    var s1_b: Float32 = 0
    var prow0: Int32 = 0
    var np: Int32 = 0
    comptime if STORE_PROBS:
        np = (n + 7) // 8 * 8
        prow0 = tprob[unsafe_offset=base_row] + (h * n + (i0 - first)) * np
    for j in range(n):
        var row_j = (first + j) * 3 * d
        var dot0: Float32 = 0
        var dot1: Float32 = 0
        comptime for step in range(STEPS):
            var col = Int32(step * 8 * VW) + lane * Int32(VW)
            var kv = qkv.unsafe_load[width=VW](row_j + k_off + col)
            dot0 += (q0[step] * kv).reduce_add()
            dot1 += (q1[step] * kv).reduce_add()
        var s0 = subwarp_sum8(dot0) * scale
        var s1 = subwarp_sum8(dot1) * scale
        comptime if STORE_PROBS:
            if n <= 16:
                if j == lane:
                    s0_a = s0
                    s1_a = s1
                elif j == lane + 8:
                    s0_b = s0
                    s1_b = s1
            elif (j & 7) == lane:
                probs[unsafe_offset=prow0 + j] = s0
                if has1:
                    probs[unsafe_offset=prow0 + np + j] = s1
        var vv = Array[V, STEPS](fill=V(0))
        comptime for step in range(STEPS):
            var col = Int32(step * 8 * VW) + lane * Int32(VW)
            vv[step] = qkv.unsafe_load[width=VW](row_j + v_off + col)
        if j == 0:
            m0 = s0
            l0 = Float32(1)
            m1 = s1
            l1 = Float32(1)
            comptime for step in range(STEPS):
                out0[step] = vv[step]
                out1[step] = vv[step]
        else:
            var up0 = s0 > m0
            var e0 = exp(m0 - s0 if up0 else s0 - m0)
            var a0 = e0 if up0 else Float32(1)
            var w0 = Float32(1) if up0 else e0
            m0 = s0 if up0 else m0
            l0 = l0 * a0 + w0
            var up1 = s1 > m1
            var e1 = exp(m1 - s1 if up1 else s1 - m1)
            var a1 = e1 if up1 else Float32(1)
            var w1 = Float32(1) if up1 else e1
            m1 = s1 if up1 else m1
            l1 = l1 * a1 + w1
            comptime for step in range(STEPS):
                out0[step] = out0[step] * a0 + w0 * vv[step]
                out1[step] = out1[step] * a1 + w1 * vv[step]
    var inv_l0 = Float32(1) / l0
    var dst0_base = i0 * d + h_off
    comptime for step in range(STEPS):
        var col = Int32(step * 8 * VW) + lane * Int32(VW)
        dst.unsafe_store(dst0_base + col, out0[step] * inv_l0)
    var inv_l1 = Float32(1) / l1 if has1 else Float32(0)
    if has1:
        var dst1_base = i1 * d + h_off
        comptime for step in range(STEPS):
            var col = Int32(step * 8 * VW) + lane * Int32(VW)
            dst.unsafe_store(dst1_base + col, out1[step] * inv_l1)
    comptime if STORE_PROBS:
        if n <= 16:
            if lane < n:
                probs[unsafe_offset=prow0 + lane] = exp(s0_a - m0) * inv_l0
                if has1:
                    probs[unsafe_offset=prow0 + np + lane] = (
                        exp(s1_a - m1) * inv_l1
                    )
            if lane + 8 < n:
                probs[unsafe_offset=prow0 + lane + 8] = exp(s0_b - m0) * inv_l0
                if has1:
                    probs[unsafe_offset=prow0 + np + lane + 8] = (
                        exp(s1_b - m1) * inv_l1
                    )
        else:
            var j = lane
            while j < n:
                probs[unsafe_offset=prow0 + j] = (
                    exp(probs[unsafe_offset=prow0 + j] - m0) * inv_l0
                )
                if has1:
                    probs[unsafe_offset=prow0 + np + j] = (
                        exp(probs[unsafe_offset=prow0 + np + j] - m1) * inv_l1
                    )
                j += 8


def k_attn_warp_bwd_dq[
    W: Int
](
    dqkv: FM,
    ds: FM,
    probs: FP,
    dc: FP,
    ctx_buf: FP,
    qkv: FP,
    grow: IP,
    tstart: IP,
    tcount: IP,
    tprob: IP,
    d: Int32,
    heads: Int32,
    groups: Int32,
    scale: Float32,
):
    """Fused center + dS + dQ for any sequence length: 8 lanes per (2 tokens, head),
    reusing V and K loads across 2 tokens of the same frame."""
    comptime E = W // 8
    comptime VW = 4 if E % 4 == 0 else 2
    comptime STEPS = E // VW
    comptime V = SIMD[DType.float32, VW]
    var tid = Int32(thread_idx.x)
    var slot = Int32(block_idx.x) * 16 + (tid // 8)
    if slot >= groups * 2 * heads:
        return
    var lane = tid % 8
    # Pair neighboring queries from the same head in adjacent 8-lane groups.
    var h = (slot // 2) % heads
    var g = (slot // 2) // heads
    var half = slot & 1
    var base_row = grow[unsafe_offset=g]
    var i0 = base_row + half * 2
    var first = tstart[unsafe_offset=base_row]
    var n = tcount[unsafe_offset=base_row]
    var last = first + n - 1
    if i0 > last:
        return
    var has1 = i0 + 1 <= last
    var i1 = i0 + 1 if has1 else i0
    var np = (n + 7) // 8 * 8
    var prow0 = tprob[unsafe_offset=base_row] + (h * n + (i0 - first)) * np
    var h_off = h * Int32(W)
    var dc0_base = i0 * d + h_off
    var dc1_base = i1 * d + h_off
    var k_off = d + h_off
    var v_off = 2 * d + h_off
    var dci0 = Array[V, STEPS](fill=V(0))
    var dci1 = Array[V, STEPS](fill=V(0))
    var c0_dot: Float32 = 0
    var c1_dot: Float32 = 0
    var prow1 = prow0 + (np if has1 else Int32(0))
    comptime for step in range(STEPS):
        var col = Int32(step * 8 * VW) + lane * Int32(VW)
        var g0 = dc.unsafe_load[width=VW](dc0_base + col)
        dci0[step] = g0
        c0_dot += (g0 * ctx_buf.unsafe_load[width=VW](dc0_base + col)).reduce_add()
        var g1 = dc.unsafe_load[width=VW](dc1_base + col)
        dci1[step] = g1
        c1_dot += (g1 * ctx_buf.unsafe_load[width=VW](dc1_base + col)).reduce_add()
    var center0 = subwarp_sum8(c0_dot)
    var center1 = subwarp_sum8(c1_dot)
    var dq0 = Array[V, STEPS](fill=V(0))
    var dq1 = Array[V, STEPS](fill=V(0))
    var keys = Array[V, STEPS](fill=V(0))
    var vals = Array[V, STEPS](fill=V(0))
    comptime for step in range(STEPS):
        var col = Int32(step * 8 * VW) + lane * Int32(VW)
        keys[step] = qkv.unsafe_load[width=VW](first * 3 * d + k_off + col)
        vals[step] = qkv.unsafe_load[width=VW](first * 3 * d + v_off + col)
    for j in range(n):
        # Fetch j + 1 while computing j. The last iteration repeats the
        # final row so a short frame never reads its neighbor's data.
        var next_k = Array[V, STEPS](fill=V(0))
        var next_v = Array[V, STEPS](fill=V(0))
        var row = (first + min(j + 1, n - 1)) * 3 * d
        comptime for step in range(STEPS):
            var col = Int32(step * 8 * VW) + lane * Int32(VW)
            next_k[step] = qkv.unsafe_load[width=VW](row + k_off + col)
            next_v[step] = qkv.unsafe_load[width=VW](row + v_off + col)
        var dp0: Float32 = 0
        var dp1: Float32 = 0
        comptime for step in range(STEPS):
            var vv = vals[step]
            dp0 += (dci0[step] * vv).reduce_add()
            dp1 += (dci1[step] * vv).reduce_add()
        var ds0 = probs[unsafe_offset=prow0 + j] * (subwarp_sum8(dp0) - center0) * scale
        var ds1 = probs[unsafe_offset=prow1 + j] * (subwarp_sum8(dp1) - center1) * scale
        if (j & 7) == lane:
            ds[unsafe_offset=prow0 + j] = ds0
            if has1:
                ds[unsafe_offset=prow0 + np + j] = ds1
        comptime for step in range(STEPS):
            var kv = keys[step]
            dq0[step] += ds0 * kv
            dq1[step] += ds1 * kv
        keys = next_k^
        vals = next_v^
    var dq0_base = i0 * 3 * d + h_off
    comptime for step in range(STEPS):
        var col = Int32(step * 8 * VW) + lane * Int32(VW)
        dqkv.unsafe_store(dq0_base + col, dq0[step])
    if has1:
        var dq1_base = i1 * 3 * d + h_off
        comptime for step in range(STEPS):
            var col = Int32(step * 8 * VW) + lane * Int32(VW)
            dqkv.unsafe_store(dq1_base + col, dq1[step])


def k_attn_warp_bwd_dkv[
    W: Int
](
    dqkv: FM,
    ds: FP,
    probs: FP,
    dc: FP,
    qkv: FP,
    grow: IP,
    tstart: IP,
    tcount: IP,
    tprob: IP,
    d: Int32,
    heads: Int32,
    groups: Int32,
):
    """Each 16-lane group owns four adjacent keys in a head. Four scores lie
    in the same vector even at the right edge, since rows are padded to eight."""
    comptime VW = W // 16
    comptime V = SIMD[DType.float32, VW]
    var tid = Int32(thread_idx.x)
    var slot = Int32(block_idx.x) * 8 + (tid // 16)
    if slot >= groups * heads:
        return
    var lane = tid % 16
    var h = slot % heads
    var j0 = grow[unsafe_offset=slot // heads]
    var first = tstart[unsafe_offset=j0]
    var n = tcount[unsafe_offset=j0]
    var np = (n + 7) // 8 * 8
    var off = tprob[unsafe_offset=j0] + h * n * np + (j0 - first)
    var col = h * Int32(W) + lane * Int32(VW)
    var q_row = first * 3 * d + col
    var dc_row = first * d + col
    var dk = Array[V, 4](fill=V(0))
    var dv = Array[V, 4](fill=V(0))
    for i in range(n):
        var a = ds.unsafe_load[width=4](off)
        var b = probs.unsafe_load[width=4](off)
        var qv = qkv.unsafe_load[width=VW](q_row)
        var dcv = dc.unsafe_load[width=VW](dc_row)
        comptime for k in range(4):
            dk[k] += a[k] * qv
            dv[k] += b[k] * dcv
        off += np
        q_row += 3 * d
        dc_row += d
    comptime for k in range(4):
        if j0 + Int32(k) < first + n:
            var at = (j0 + Int32(k)) * 3 * d + d + col
            dqkv.unsafe_store(at, dk[k])
            dqkv.unsafe_store(at + d, dv[k])

def k_attn_small_fwd[
    TP: Int, STORE_PROBS: Bool
](
    dst: FM,
    probs: FM,
    qkv: FP,
    tstart: IP,
    tcount: IP,
    tprob: IP,
    d: Int32,
    heads: Int32,
    tokens: Int32,
    scale: Float32,
):
    """Fused attention forward for short frames (n <= 16): one thread per (token, head)
    computes scores, softmax and context in registers without packing keys."""
    comptime V = SIMD[DType.float32, TP]
    var index = gid()
    if index >= tokens * heads:
        return
    var i = index // heads
    var h = index % heads
    var width = d // heads
    var first = tstart[unsafe_offset=i]
    var n = tcount[unsafe_offset=i]
    var h_off = h * width
    var q_base = i * 3 * d + h_off
    var k_off = d + h_off
    var v_off = 2 * d + h_off
    var s = Array[Float32, 16](fill=0)
    var top: Float32 = 0
    for j in range(n):
        var kj = (first + j) * 3 * d + k_off
        var acc = V(0)
        var p: Int32 = 0
        while p < width:
            acc += qkv.unsafe_load[width=TP](q_base + p) * qkv.unsafe_load[
                width=TP
            ](kj + p)
            p += Int32(TP)
        var dot = acc.reduce_add()
        s[Int(j)] = dot
        if j == 0 or dot > top:
            top = dot
    var total: Float32 = 0
    for j in range(n):
        var e = exp(scale * (s[Int(j)] - top))
        s[Int(j)] = e
        total += e
    var inv = 1 / total
    for j in range(n):
        s[Int(j)] *= inv
    comptime if STORE_PROBS:
        var np = (n + 7) // 8 * 8
        var prow = tprob[unsafe_offset=i] + (h * n + (i - first)) * np
        for j in range(n):
            probs[unsafe_offset=prow + j] = s[Int(j)]
    var p: Int32 = 0
    while p < width:
        var out = V(0)
        for j in range(n):
            out += s[Int(j)] * qkv.unsafe_load[width=TP](
                (first + j) * 3 * d + v_off + p
            )
        dst.unsafe_store(i * d + h_off + p, out)
        p += Int32(TP)


def k_attn_tiny_bwd[
    TP: Int
](
    dqkv: FM,
    probs: FP,
    dc: FP,
    ctx_buf: FP,
    qkv: FP,
    fstart: IP,
    fcount: IP,
    tprob: IP,
    d: Int32,
    heads: Int32,
    frames: Int32,
    scale: Float32,
):
    """Single-kernel attention backward for frames with n <= 4 tokens: one thread per
    (frame, head) computes dS, dQ, dK and dV in registers."""
    comptime V = SIMD[DType.float32, TP]
    var index = gid()
    if index >= frames * heads:
        return
    var f = index // heads
    var h = index % heads
    var first = fstart[unsafe_offset=f]
    var n = fcount[unsafe_offset=f]
    var np = (n + 7) // 8 * 8
    var pbase = tprob[unsafe_offset=first] + h * n * np
    var width = d // heads
    var h_off = h * width
    var p_mat = Array[Float32, 16](fill=0)
    var ds_mat = Array[Float32, 16](fill=0)
    for i in range(n):
        var row_i = first + i
        var dc_i = row_i * d + h_off
        var c_acc = V(0)
        var p: Int32 = 0
        while p < width:
            c_acc += dc.unsafe_load[width=TP](dc_i + p) * ctx_buf.unsafe_load[
                width=TP
            ](dc_i + p)
            p += Int32(TP)
        var center = c_acc.reduce_add()
        for j in range(n):
            var pj = probs[unsafe_offset=pbase + i * np + j]
            p_mat[Int(i * 4 + j)] = pj
            var vj = (first + j) * 3 * d + 2 * d + h_off
            var dp_acc = V(0)
            p = 0
            while p < width:
                dp_acc += dc.unsafe_load[width=TP](dc_i + p) * qkv.unsafe_load[
                    width=TP
                ](vj + p)
                p += Int32(TP)
            ds_mat[Int(i * 4 + j)] = pj * (dp_acc.reduce_add() - center) * scale
    var p: Int32 = 0
    while p < width:
        for i in range(n):
            var dq = V(0)
            for j in range(n):
                dq += ds_mat[Int(i * 4 + j)] * qkv.unsafe_load[width=TP](
                    (first + j) * 3 * d + d + h_off + p
                )
            dqkv.unsafe_store((first + i) * 3 * d + h_off + p, dq)
        for j in range(n):
            var dk = V(0)
            var dv = V(0)
            for i in range(n):
                dk += ds_mat[Int(i * 4 + j)] * qkv.unsafe_load[width=TP](
                    (first + i) * 3 * d + h_off + p
                )
                dv += p_mat[Int(i * 4 + j)] * dc.unsafe_load[width=TP](
                    (first + i) * d + h_off + p
                )
            dqkv.unsafe_store((first + j) * 3 * d + d + h_off + p, dk)
            dqkv.unsafe_store((first + j) * 3 * d + 2 * d + h_off + p, dv)
        p += Int32(TP)


def k_attn_small_bwd_dq[
    TP: Int
](
    dqkv: FM,
    ds: FM,
    probs: FP,
    dc: FP,
    ctx_buf: FP,
    qkv: FP,
    tstart: IP,
    tcount: IP,
    tprob: IP,
    d: Int32,
    heads: Int32,
    tokens: Int32,
    scale: Float32,
):
    """Fused dS + dQ for frames with n <= 16 tokens: one thread per (token, head)."""
    comptime V = SIMD[DType.float32, TP]
    var index = gid()
    if index >= tokens * heads:
        return
    var i = index // heads
    var h = index % heads
    var first = tstart[unsafe_offset=i]
    var n = tcount[unsafe_offset=i]
    var np = (n + 7) // 8 * 8
    var prow = tprob[unsafe_offset=i] + (h * n + (i - first)) * np
    var width = d // heads
    var h_off = h * width
    var dc_i = i * d + h_off
    var c_acc = V(0)
    var p: Int32 = 0
    while p < width:
        c_acc += dc.unsafe_load[width=TP](dc_i + p) * ctx_buf.unsafe_load[
            width=TP
        ](dc_i + p)
        p += Int32(TP)
    var center = c_acc.reduce_add()
    var ds_row = Array[Float32, 16](fill=0)
    for j in range(n):
        var vj = (first + j) * 3 * d + 2 * d + h_off
        var dp_acc = V(0)
        p = 0
        while p < width:
            dp_acc += dc.unsafe_load[width=TP](dc_i + p) * qkv.unsafe_load[
                width=TP
            ](vj + p)
            p += Int32(TP)
        var v = (
            probs[unsafe_offset=prow + j]
            * (dp_acc.reduce_add() - center)
            * scale
        )
        ds_row[Int(j)] = v
        ds[unsafe_offset=prow + j] = v
    p = 0
    while p < width:
        var dq = V(0)
        for j in range(n):
            dq += ds_row[Int(j)] * qkv.unsafe_load[width=TP](
                (first + j) * 3 * d + d + h_off + p
            )
        dqkv.unsafe_store(i * 3 * d + h_off + p, dq)
        p += Int32(TP)


def k_attn_small_bwd_dkv[
    TP: Int
](
    dqkv: FM,
    ds: FP,
    probs: FP,
    dc: FP,
    qkv: FP,
    tstart: IP,
    tcount: IP,
    tprob: IP,
    d: Int32,
    heads: Int32,
    tokens: Int32,
):
    """Fused dK + dV for frames with n <= 16 tokens: one thread per (token, head)."""
    comptime V = SIMD[DType.float32, TP]
    var index = gid()
    if index >= tokens * heads:
        return
    var j = index // heads
    var h = index % heads
    var first = tstart[unsafe_offset=j]
    var n = tcount[unsafe_offset=j]
    var np = (n + 7) // 8 * 8
    var col = tprob[unsafe_offset=j] + h * n * np + (j - first)
    var width = d // heads
    var h_off = h * width
    var ds_col = Array[Float32, 16](fill=0)
    var p_col = Array[Float32, 16](fill=0)
    for i in range(n):
        ds_col[Int(i)] = ds[unsafe_offset=col + i * np]
        p_col[Int(i)] = probs[unsafe_offset=col + i * np]
    var p: Int32 = 0
    while p < width:
        var dk = V(0)
        var dv = V(0)
        for i in range(n):
            dk += ds_col[Int(i)] * qkv.unsafe_load[width=TP](
                (first + i) * 3 * d + h_off + p
            )
            dv += p_col[Int(i)] * dc.unsafe_load[width=TP](
                (first + i) * d + h_off + p
            )
        dqkv.unsafe_store(j * 3 * d + d + h_off + p, dk)
        dqkv.unsafe_store(j * 3 * d + 2 * d + h_off + p, dv)
        p += Int32(TP)


def k_gelu(a: FM, z: FP, count: Int32):
    var i = gid()
    if i < count:
        var v = z[unsafe_offset=i]
        a[unsafe_offset=i] = v * 0.5 * (1 + erf(v * 0.7071067811865475))


def k_gelu_bwd(dz: FM, da: FP, z: FP, count: Int32):
    var i = gid()
    if i < count:
        var v = z[unsafe_offset=i]
        dz[unsafe_offset=i] = da[unsafe_offset=i] * (
            0.5 * (1 + erf(v * 0.7071067811865475))
            + v * exp(-0.5 * v * v) * 0.3989422804014327
        )


def k_seg_sum[
    TW: Int
](
    dst: FM,
    x: FP,
    start: IP,
    count: IP,
    width: Int32,
    frames: Int32,
    stride: Int32,
    offset: Int32,
    mean: Int32,
    accumulate: Int32,
):
    """dst[f, c] (+)= the sum (or mean) of x[i, offset + c] over the rows i of frame f.
    """
    comptime V = SIMD[DType.float32, TW]
    var index = gid()
    var cg = width // Int32(TW)
    if index >= frames * cg:
        return
    var f = index // cg
    var c = (index % cg) * Int32(TW)
    var n = count[unsafe_offset=f]
    var first = start[unsafe_offset=f]
    var acc = V(0)
    for i in range(n):
        acc += x.unsafe_load[width=TW]((first + i) * stride + offset + c)
    if mean != 0:
        acc *= 1 / Float32(max(n, 1))
    if accumulate != 0:
        acc += dst.unsafe_load[width=TW](f * width + c)
    dst.unsafe_store(f * width + c, acc)


def k_reduce_rows[
    MEAN: Bool, TW: Int
](
    y: FM,
    x: FP,
    begin: IP,
    members: IP,
    d: Int32,
    rows: Int32,
    dp: FP,
    tframe: IP,
    tcount: IP,
):
    """Mean for the trunk inputs. In backward, sum the expansion gradients
    and add the mean-pooling gradient while the grouped row is in registers.
    """
    var i = gid() * Int32(TW)
    if i >= rows * d:
        return
    var row = i // d
    var start = begin[unsafe_offset=row]
    var stop = begin[unsafe_offset=row + 1]
    var value = SIMD[DType.float32, TW](0)
    for j in range(start, stop):
        value += x.unsafe_load[width=TW](members[unsafe_offset=j] * d + i % d)
    comptime if MEAN:
        value *= 1 / Float32(stop - start)
    else:
        var scale = 1 / Float32(tcount[unsafe_offset=row])
        var at = tframe[unsafe_offset=row] * d + i % d
        value += dp.unsafe_load[width=TW](at) * scale
    y.unsafe_store(i, value)


def k_expand_rows[
    MEAN_GRAD: Bool, TW: Int
](
    y: FM,
    x: FP,
    begin: IP,
    mapping: IP,
    d: Int32,
    tokens: Int32,
    linked: FM,
    save: Int32,
):
    var i = gid() * Int32(TW)
    if i >= tokens * d:
        return
    var row = mapping[unsafe_offset=i // d]
    var value = x.unsafe_load[width=TW](row * d + i % d)
    comptime if MEAN_GRAD:
        value *= 1 / Float32(
            begin[unsafe_offset=row + 1] - begin[unsafe_offset=row]
        )
    y.unsafe_store(i, value)
    comptime if MEAN_GRAD:
        if save != 0:
            linked.unsafe_store(i, value)


def k_pool_bwd(
    dx: FM, dp: FP, tframe: IP, tcount: IP, width: Int32, tokens: Int32
):
    """dx[i, c] += dp[frame of i, c] / the frame's token count."""
    var index = gid()
    if index >= tokens * width:
        return
    var i = index // width
    var c = index % width
    var scale = 1 / Float32(tcount[unsafe_offset=i])
    dx[unsafe_offset=index] += (
        dp[unsafe_offset=tframe[unsafe_offset=i] * width + c] * scale
    )


def k_concat(
    dst: FM, act: FP, pooled: FP, aframe: IP, d: Int32, actions: Int32
):
    """dst[a] = the action's row followed by its frame's pooled row."""
    var index = gid()
    if index >= actions * 2 * d:
        return
    var a = index // (2 * d)
    var c = index % (2 * d)
    if c < d:
        dst[unsafe_offset=index] = act[unsafe_offset=a * d + c]
    else:
        dst[unsafe_offset=index] = pooled[
            unsafe_offset=aframe[unsafe_offset=a] * d + c - d
        ]


def k_split(dst: FM, x: FP, d: Int32, actions: Int32):
    """dst[a, c] = x[a, c] for the first d of x's 2 d columns."""
    var index = gid()
    if index >= actions * d:
        return
    var a = index // d
    var c = index % d
    dst[unsafe_offset=index] = x[unsafe_offset=a * 2 * d + c]


def k_copy(dst: FM, x: FP, count: Int32):
    var i = gid()
    if i < count:
        dst[unsafe_offset=i] = x[unsafe_offset=i]


def k_gather(dst: FM, x: FP, rows: IP, width: Int32, count: Int32):
    """dst[j] = x[rows[j]]."""
    var index = gid()
    if index >= count * width:
        return
    var j = index // width
    dst[unsafe_offset=index] = x[
        unsafe_offset=rows[unsafe_offset=j] * width + index % width
    ]


def k_scatter_unique(dst: FM, t: FP, target: IP, width: Int32, count: Int32):
    """Each slot or reference field has at most one entry per owning row."""
    var index = gid()
    if index < count * width:
        var row = target[unsafe_offset=index // width]
        dst[unsafe_offset=row * width + index % width] += t[unsafe_offset=index]


def k_scatter(
    dst: FM,
    t: FP,
    ptr: IP,
    perm: IP,
    target: IP,
    width: Int32,
    unique: Int32,
):
    """dst[target[u], c] += the sum of t[perm[k], c] for k in ptr[u] .. ptr[u + 1], in order.
    The targets are distinct, so no two threads write the same element."""
    var index = gid()
    if index >= unique * width:
        return
    var u = index // width
    var c = index % width
    var acc: Float32 = 0
    for k in range(ptr[unsafe_offset=u], ptr[unsafe_offset=u + 1]):
        acc += t[unsafe_offset=perm[unsafe_offset=k] * width + c]
    dst[unsafe_offset=target[unsafe_offset=u] * width + c] += acc


def k_scatter_vec[
    TW: Int, IDENTITY_TARGET: Bool
](
    dst: FM,
    t: FP,
    ptr: IP,
    perm: IP,
    target: IP,
    width: Int32,
    unique: Int32,
):
    """Vectorized deterministic CSR scatter across batched slot pairs."""
    comptime V = SIMD[DType.float32, TW]
    var index = gid()
    var cg = width // Int32(TW)
    if index >= unique * cg:
        return
    var u = index // cg
    var c = (index % cg) * Int32(TW)
    var start = ptr[unsafe_offset=u]
    var stop = ptr[unsafe_offset=u + 1]
    if start == stop:
        return
    var acc = V(0)
    for k in range(start, stop):
        acc += t.unsafe_load[width=TW](perm[unsafe_offset=k] * width + c)
    var row = u if IDENTITY_TARGET else target[unsafe_offset=u]
    var off = row * width + c
    dst.unsafe_store(off, dst.unsafe_load[width=TW](off) + acc)


# ---- Launch helpers: pick the register tile that fits the shape. ----


def segment(batch: Int, size: Int) -> Int:
    """Rows per segment of the gradient of a weight of `size` elements over `batch` rows: 64,
    doubling up to 512 while the per-segment sums would take more than PART_FLOATS. Short
    segments keep every thread's loop short and the device full on small batches.
    """
    var seg = 64
    while seg < 512 and (batch + seg - 1) // seg * size > PART_FLOATS:
        seg *= 2
    return seg


def segment_floats(batch: Int, size: Int) -> Int:
    """Room for the per-segment sums of that gradient over `batch` rows or fewer, in floats.
    """
    var shortest = (batch + 63) // 64 * size
    if shortest <= PART_FLOATS:
        return shortest
    return max(PART_FLOATS, (batch + 511) // 512 * size)


def grid(n: Int) -> Int:
    return (n + BLOCK - 1) // BLOCK


def linear(
    ctx: DeviceContext,
    y: FBuf,
    x: FBuf,
    wt: FBuf,
    bias: FBuf,
    res: FBuf,
    rows: Int,
    cols: Int,
    batch: Int,
    mode: Int,
    bf16: Bool = False,
    packed: Bool = False,
    bf16_act: Bool = False,
    bf16_norm: Bool = False,
) raises:
    if batch == 0:
        return
    if bf16_act and (
        not packed or batch <= 32 or rows % 32 or cols % 64 or mode < 3 or mode > 5
    ):
        raise Error("BF16 activations require packed LDS feed-forward projections")
    if bf16_norm and (
        not packed or batch <= 32 or rows % 128 or cols % 128
        or (mode != 0 and not (bf16_act and (mode == 4 or mode == 5)))
    ):
        raise Error("BF16 normalized inputs require packed QKV or FF1 projections")
    if packed:
        if cols % 64 == 0 and batch > 32:
            if (
                rows % 128 == 0
                and ((batch + 63) // 64) * (rows // 128) >= 96
            ):
                launch_bf16_lds[64, 128, 2, 4](
                    ctx, y, x, wt, bias, res, batch, rows, cols, mode, bf16_act, bf16_norm
                )
                return
            if rows % 64 == 0 and ((batch + 63) // 64) * (rows // 64) >= 64:
                launch_bf16_lds[64, 64, 2, 2](
                    ctx, y, x, wt, bias, res, batch, rows, cols, mode, bf16_act, bf16_norm
                )
                return
            if rows % 32 == 0:
                launch_bf16_lds[32, 32, 2, 2](
                    ctx, y, x, wt, bias, res, batch, rows, cols, mode, bf16_act, bf16_norm
                )
                return
        # Tiny batches (<= 32) fall back to wave-level packed WMMA.
        launch_bf16[1, 1, False, True](
            ctx, y, x, wt, bias, res, batch, rows, cols, mode, cols
        )
        return
    if bf16 and rows % 32 == 0 and cols % 32 == 0:
        # Use smaller tiles to give short actor batches enough parallel work.
        if batch >= 2048:
            launch_bf16[4, 2, False](
                ctx, y, x, wt, bias, res, batch, rows, cols, mode, cols
            )
        else:
            launch_bf16[2, 2, False](
                ctx, y, x, wt, bias, res, batch, rows, cols, mode, cols
            )
        return
    var tr = tile(rows)
    var tc = tile(cols)
    var tm = 4
    # Narrow output tiles give short projections more independent threads.
    # On large projections, reuse the same inputs across a larger tile.
    if tr == 8 and tc == 8:
        if batch * rows <= SMALL_PROJECTION:
            tr = 4
            if cols % 16 == 0:
                tc = 16
        elif batch * rows >= 2 * SMALL_PROJECTION:
            tm = 8
            tc = 4
    comptime for shape in [
        (1, 1, 4), (1, 4, 4), (1, 8, 4),
        (4, 1, 4), (4, 4, 4), (4, 8, 4), (4, 16, 4),
        (8, 1, 4), (8, 4, 4), (8, 8, 4), (8, 4, 8),
    ]:
        comptime TR = shape[0]
        comptime TC = shape[1]
        comptime TM = shape[2]
        if tr == TR and tc == TC and tm == TM:
            ctx.enqueue_function[k_linear[TR, TC, TM]](
                y,
                x,
                wt,
                bias,
                res,
                Int32(rows),
                Int32(cols),
                Int32(batch),
                Int32(mode),
                grid_dim=grid(((batch + TM - 1) // TM) * (rows // TR)),
                block_dim=BLOCK,
            )
            return
    raise Error("invalid FP32 projection tile")


def weight_grad(
    ctx: DeviceContext,
    dw: FBuf,
    part: FBuf,
    dy: FBuf,
    x: FBuf,
    rows: Int,
    cols: Int,
    batch: Int,
    bf16: Bool = False,
) raises:
    """dw[r, c] += sum over n of dy[n, r] * x[n, c]."""
    if batch == 0:
        return
    var tr = tile(rows)
    var tc = tile(cols)
    var seg = segment(batch, rows * cols)
    var mixed = bf16 and rows % 32 == 0 and cols % 32 == 0
    if mixed:
        seg = max(seg, 128)
    var segs = (batch + seg - 1) // seg
    if mixed:
        if rows % 64 == 0:
            launch_bf16[4, 2, True](
                ctx, part, dy, x, x, x, rows, cols, batch, 1, seg
            )
        else:
            launch_bf16[2, 2, True](
                ctx, part, dy, x, x, x, rows, cols, batch, 1, seg
            )
    else:
        if tr == 8 and tc == 8:
            tc = 4
            if rows * cols * segs <= SMALL_PROJECTION:
                tr = 4
        comptime for TR in [1, 4, 8]:
            comptime for TC in [1, 4, 8]:
                if tr == TR and tc == TC:
                    ctx.enqueue_function[k_wgrad_seg[TR, TC]](
                        part,
                        dy,
                        x,
                        Int32(rows),
                        Int32(cols),
                        Int32(batch),
                        Int32(seg),
                        grid_dim=grid((rows // TR) * (cols // TC) * segs),
                        block_dim=BLOCK,
                    )
    ctx.enqueue_function[k_reduce](
        dw,
        part,
        Int32(rows * cols),
        Int32(segs),
        grid_dim=grid(rows * cols),
        block_dim=BLOCK,
    )


def bias_grad(
    ctx: DeviceContext, db: FBuf, part: FBuf, dy: FBuf, rows: Int, batch: Int
) raises:
    """db[r] += sum over n of dy[n, r]."""
    if batch == 0:
        return
    var segs = (batch + SUM_SEG - 1) // SUM_SEG
    var tw = tile(rows)
    comptime for TW in [1, 4, 8]:
        if tw == TW:
            ctx.enqueue_function[k_colsum_seg[TW]](
                part,
                dy,
                Int32(rows),
                Int32(batch),
                grid_dim=grid(segs * (rows // TW)),
                block_dim=BLOCK,
            )
    ctx.enqueue_function[k_reduce](
        db, part, Int32(rows), Int32(segs), grid_dim=grid(rows), block_dim=BLOCK
    )


@fieldwise_init
struct GpuPlan(Copyable, Movable):
    """The parameters the engine runs, by index into `Net.params`."""

    var d: Int
    var heads: Int
    var hidden: Int
    var layers: List[List[Int]]
    """Per layer: norm1 w, b; qkv w, b; out w, b; norm2 w, b; ff1 w, b; ff2 w, b."""
    var norm_w: Int
    var norm_b: Int
    var hidden_w: Int
    var hidden_b: Int
    var output_w: Int
    var output_b: Int
    var slots: List[Int]
    """The weight of each (action type, slot) projection, in a fixed order."""
    var links: List[Int]
    """The weights of the reference fields' projections, two per public reference field in
    schema order: target to source, then source to target."""
    var sizes: List[Int]
    """The length of every parameter of the network."""
    var value: List[Int]
    """The value head's parameters when it runs on the device (`gpu_value.mojo`), else none.
    """


struct GpuLayout(Movable):
    """The shape of one batch: per frame its token and action counts, and per projection that
    connects rows (first the plan's slots, then its links) the pairs it connects, as rows of
    the packed batch. A slot adds a projection of token `source` to action `target`; a link
    adds a projection of token `source` to token `target`."""

    var tokens: List[Int]
    var rows: List[Int]
    """Rows per frame in the transformer, after optional input grouping."""
    var mapping: List[Int]
    """Original token to transformer row, empty for the identity."""
    var actions: List[Int]
    var targets: List[List[Int]]
    var sources: List[List[Int]]

    def __init__(out self, sets: Int):
        self.tokens = []
        self.rows = []
        self.mapping = []
        self.actions = []
        self.targets = []
        self.sources = []
        for _ in range(sets):
            self.targets.append(List[Int]())
            self.sources.append(List[Int]())


comptime DEVICE_LIMIT = "MODULAR_DEVICE_CONTEXT_MEMORY_MANAGER_SIZE"
comptime HOST_LIMIT = "MODULAR_DEVICE_CONTEXT_HOST_MEMORY_MANAGER_SIZE"
comptime DEFAULT_MEMORY_MB = 1024


def limit_device_memory(megabytes: Int, replace: Bool = True):
    """Cap the GPU memory this process reserves: `megabytes` on the device and a quarter of
    that in pinned host memory. Call it before the process opens a device.

    The runtime's memory manager reserves its whole cap as soon as a device is opened, and by
    default the cap is nearly all of the device's memory, for every process. Each engine then
    carves its batches out of fixed arenas inside the cap (see `GpuEngine.reserve`), so a
    process never grows past it. With `replace` false a cap already set is kept.
    """
    var size = max(megabytes, 64) * 1048576
    _ = setenv(DEVICE_LIMIT, String(size), replace)
    _ = setenv(HOST_LIMIT, String(max(size // 4, 67108864)), replace)


def device_memory_limit() -> Int:
    """The process's device memory cap in bytes (`limit_device_memory`)."""
    var text = getenv(DEVICE_LIMIT)
    var size: Int
    try:
        size = Int(text)
    except error:
        size = 0
    return size if size > 0 else DEFAULT_MEMORY_MB * 1048576


# Device float buffers, by slot.
comptime F_A = 0
comptime F_B = 1
comptime F_C = 2
comptime F_HATF = 3
comptime F_INVF = 4
comptime F_ROWS = 5
comptime F_POOLED = 6
comptime F_ACT = 7
comptime F_XCAT = 8
comptime F_ZH = 9
comptime F_AH = 10
comptime F_LOGITS = 11
comptime F_G = 12
comptime F_GR = 13
comptime F_T1 = 14
comptime F_T2 = 15
comptime F_DH = 16
comptime F_DC = 17
comptime F_DQKV = 18
comptime F_DS = 19
comptime F_PART = 20
comptime F_PART2 = 21
comptime F_DLOG = 22
comptime F_DAH = 23
comptime F_DZH = 24
comptime F_DXCAT = 25
comptime F_DACT = 26
comptime F_T = 27
comptime F_DPOOLED = 28
comptime F_DROWS = 29
comptime F_KT = 30
comptime F_MEAN = 31
comptime F_S1 = 32
comptime F_S2 = 33
comptime F_XG = 34
comptime F_DYG = 35
comptime F_X0 = 36
comptime F_DX0 = 37
comptime F_TMAX = 38
comptime F_CENTER = 39
comptime F_FEATURES = 40
comptime F_SCRATCH = 41
comptime F_LOSS = 42
comptime F_LAYER = 43
comptime L_HAT1 = 0
comptime L_INV1 = 1
comptime L_H1 = 2
comptime L_QKV = 3
comptime L_PROBS = 4
comptime L_CTX = 5
comptime L_HAT2 = 6
comptime L_INV2 = 7
comptime L_H2 = 8
comptime L_Z = 9
comptime L_ACT = 10
comptime L_STAT = 11
comptime L_COUNT = 12

# Index arrays of a batch (`GpuEngine.int_at`) and the parts of a slot projection's arrays.
comptime I_TSTART = 0
comptime I_TCOUNT = 1
comptime I_TPROB = 2
comptime I_TFRAME = 3
comptime I_FSTART = 4
comptime I_FCOUNT = 5
comptime I_ASTART = 6
comptime I_ACOUNT = 7
comptime I_AFRAME = 8
comptime I_TKT = 9
comptime I_GROW = 10
comptime I_MAPPING = 11
comptime I_MEMBERS = 12
comptime I_BEGIN = 13
# One set per slot or public reference field. In the forward direction the
# receiving row (target) owns the field and is unique. Only sources may repeat.
# The reverse projection uses the same indices with source and target swapped.
comptime S_TARGET = 0
comptime S_SOURCE = 1
comptime S_BY_SOURCE = 2
comptime S_SOURCE_PTR = 3
comptime S_SOURCE_ROW = 4
comptime S_PARTS = 5


def aligned(n: Int) -> Int:
    return (n + 15) // 16 * 16


comptime STAGES = [
    "fwd upload",
    "fwd norm",
    "fwd linear",
    "fwd attention",
    "fwd gelu",
    "fwd pool+policy",
    "fwd download",
    "bwd upload",
    "bwd policy",
    "bwd dense",
    "bwd gelu",
    "bwd norm",
    "bwd attention",
    "bwd download",
    "fwd references",
    "bwd references",
]

comptime PHASES = [
    "layout",
    "embedding preparation",
    "device forward",
    "host value/output",
    "value backward staging",
    "device backward",
    "host embedding backward",
]

# Pinned host float buffers, by slot.
comptime H_X0 = 0
comptime H_ACT = 1
comptime H_ROWS = 2
comptime H_POOLED = 3
comptime H_LOGITS = 4
comptime H_DROWS = 5
comptime H_DPOOLED = 6
comptime H_DLOG = 7
comptime H_FEATURES = 8
comptime H_LOSS = 9
comptime H_COUNT = 10


def host_copy[
    o: Origin[mut=True]
](dst: Pointer[Float32, o], src: Pointer[Float32, _], n: Int):
    comptime width = simd_width_of[DType.float32]()
    var i = 0
    while i + width <= n:
        dst.unsafe_store(i, src.unsafe_load[width=width](i))
        i += width
    while i < n:
        dst[unsafe_offset=i] = src[unsafe_offset=i]
        i += 1


struct GpuEngine(Movable):
    var ctx: DeviceContext
    var plan: GpuPlan
    var offsets: List[Int]
    """Where each parameter starts in the parameter, transpose and gradient arenas."""
    var total: Int
    var dirty: Bool
    """The device weights are older than the network's."""
    var capacity: Int
    """Floats in the device arena every batch is carved from. A batch that needs more must be
    split (`fits`). Two engines fit one process's memory cap."""
    var arena: List[FBuf]
    """The device arena, the pinned host arena (an eighth as large) and the index arenas (a
    sixteenth), allocated once, at the first batch."""
    var host_arena: List[HostBuffer[DType.float32]]
    var weights: FBuf
    var transposes: FBuf
    var grads: FBuf
    var host_weights: HostBuffer[DType.float32]
    var host_transposes: HostBuffer[DType.float32]
    var host_grads: HostBuffer[DType.float32]
    var fbuf: List[FBuf]
    """The current batch's device buffers (F_*): slices of the arena."""
    var host_at: List[Int]
    """Where the current batch's host buffers (H_*) start in the host arena."""
    var ints: List[IBuf]
    var host_ints: List[HostBuffer[DType.int32]]
    # The current batch.
    var frames: Int
    var tokens: Int
    var trunk_rows: Int
    var actions: Int
    var probs: Int
    var groups: Int
    """Runs of up to four neighbouring tokens of one frame (I_GROW holds each one's first)."""
    var tiles: Int
    """Eight-token tiles across the widest frame."""
    var max_rows: Int
    """Largest transformer row count in the current batch."""
    var token_at: List[Int]
    """First token row of each frame, and the total."""
    var action_at: List[Int]
    """First action row of each frame, and the total."""
    var int_at: List[Int]
    """Where each index array (I_*) starts in `ints`."""
    var set_at: List[Int]
    """Per set of pairs (slots, then links): where its index arrays start in `ints`."""
    var set_pairs: List[Int]
    var set_sources: List[Int]
    """Number of distinct source rows in each set."""
    var slot_pairs: Int
    var slot_mtiles: Int
    var slot_active: Int
    var slot_tok_unique: Int
    var slot_src_at: Int
    var slot_tgt_at: Int
    var slot_act_ptr_at: Int
    var slot_act_pair_at: Int
    var slot_tok_row_at: Int
    var slot_tok_ptr_at: Int
    var slot_tok_pair_at: Int
    var slot_tile_meta_at: Int
    var slot_active_meta_at: Int
    var final: Int
    """The buffer slot holding the trunk's output before the last normalization."""
    var seconds: List[Float64]
    """Time spent so far, by phase (PHASES), for benchmarks."""
    var bf16: Bool
    var tile_cols: List[Int]
    """Input width for trunk matrices with a packed BF16 transpose, zero for other parameters."""
    var embedding: Embeddings
    var host_value: Bool
    """The value head runs on the CPU: `forward` downloads the final tokens and pooled rows and
    waits, and `backward` uploads their gradients. When false `GpuValue` reads and writes them
    on the device (F_ROWS, F_POOLED, F_DROWS, F_DPOOLED) and waits itself."""
    var trace: Bool
    """Synchronize after every group of kernels and time it into `detail` (STAGES). Slower."""
    var detail: List[Float64]
    var last: Int

    def __init__(out self, var ctx: DeviceContext, plan: GpuPlan) raises:
        self.ctx = ctx^
        self.plan = plan.copy()
        self.offsets = []
        var total = 0
        for size in plan.sizes:
            self.offsets.append(total)
            total += (size + 15) // 16 * 16
        self.total = max(total, 16)
        self.dirty = True
        self.capacity = device_memory_limit() // 10
        self.arena = []
        self.host_arena = []
        self.weights = self.ctx.enqueue_create_buffer[DType.float32](self.total)
        self.transposes = self.ctx.enqueue_create_buffer[DType.float32](
            self.total
        )
        self.grads = self.ctx.enqueue_create_buffer[DType.float32](self.total)
        self.host_weights = self.ctx.enqueue_create_host_buffer[DType.float32](
            self.total
        )
        self.host_transposes = self.ctx.enqueue_create_host_buffer[
            DType.float32
        ](self.total)
        self.host_grads = self.ctx.enqueue_create_host_buffer[DType.float32](
            self.total
        )
        self.fbuf = []
        self.host_at = []
        self.ints = []
        self.host_ints = []
        self.frames = 0
        self.tokens = 0
        self.trunk_rows = 0
        self.actions = 0
        self.probs = 0
        self.groups = 0
        self.tiles = 0
        self.max_rows = 0
        self.token_at = []
        self.action_at = []
        self.int_at = []
        self.set_at = []
        self.set_pairs = []
        self.set_sources = []
        self.slot_pairs = 0
        self.slot_mtiles = 0
        self.slot_active = 0
        self.slot_tok_unique = 0
        self.slot_src_at = 0
        self.slot_tgt_at = 0
        self.slot_act_ptr_at = 0
        self.slot_act_pair_at = 0
        self.slot_tok_row_at = 0
        self.slot_tok_ptr_at = 0
        self.slot_tok_pair_at = 0
        self.slot_tile_meta_at = 0
        self.slot_active_meta_at = 0
        self.final = F_A
        self.seconds = List[Float64](length=7, fill=0)
        self.bf16 = False
        self.tile_cols = List[Int](length=len(plan.sizes), fill=0)
        if plan.d % 64 == 0:
            for layer in plan.layers:
                for i in [2, 4, 8]:
                    self.tile_cols[layer[i]] = plan.d
                var ff = plan.sizes[layer[10]] // plan.d
                if ff % 64 == 0:
                    self.tile_cols[layer[10]] = ff
            if plan.hidden % 64 == 0 and (2 * plan.d) % 64 == 0:
                self.tile_cols[plan.hidden_w] = 2 * plan.d
            for p in plan.slots:
                self.tile_cols[p] = plan.d
            for p in plan.links:
                self.tile_cols[p] = plan.d
            if len(plan.value) >= 8:
                self.tile_cols[plan.value[0]] = plan.d
                self.tile_cols[plan.value[2]] = plan.d
                var vh = plan.sizes[plan.value[4]] // (2 * plan.d)
                if vh % 64 == 0 and (2 * plan.d) % 64 == 0:
                    self.tile_cols[plan.value[4]] = 2 * plan.d
        self.embedding = Embeddings()
        self.host_value = True
        self.trace = False
        self.detail = List[Float64](length=16, fill=0)
        self.last = 0
        self.grads.enqueue_fill(Float32(0))

    def mark(mut self, stage: Int) raises:
        """With `trace`, charge the time since the last mark to `stage`."""
        if self.trace:
            self.ctx.synchronize()
            var t = Int(perf_counter_ns())
            if stage >= 0:
                self.detail[stage] += Float64(t - self.last) / 1e9
            self.last = t

    def share(mut self, engines: Int):
        """Size the arenas for a process that runs `engines` engines (two unless told): together
        they take four fifths of the process's memory cap. Call it before the first batch.
        """
        if len(self.arena) == 0:
            self.capacity = device_memory_limit() // (5 * max(engines, 1))

    def reserve(mut self) raises:
        """Allocate the arenas, once."""
        if len(self.arena):
            return
        self.arena.append(
            self.ctx.enqueue_create_buffer[DType.float32](self.capacity)
        )
        self.host_arena.append(
            self.ctx.enqueue_create_host_buffer[DType.float32](
                self.capacity // 8
            )
        )
        self.ints.append(
            self.ctx.enqueue_create_buffer[DType.int32](self.capacity // 16)
        )
        self.host_ints.append(
            self.ctx.enqueue_create_host_buffer[DType.int32](
                self.capacity // 16
            )
        )

    def sizes(
        self,
        frames: Int,
        tokens: Int,
        actions: Int,
        probs: Int,
        rows: Int,
        store_tape: Bool,
        slot_pairs: Int = 0,
    ) -> List[Int]:
        """The length of every device buffer (F_*) for a batch of this shape."""
        var d = self.plan.d
        var hidden = self.plan.hidden
        # During inference the next layer needs only the residual
        # stream. All layers can reuse the same scratch space on this queue.
        var layers = len(self.plan.layers)
        if not store_tape:
            layers = min(layers, 1)
        var ff = self.plan.sizes[self.plan.layers[0][9]] if layers else d
        var head_w = d // self.plan.heads
        var warp_attn = (
            head_w == 16 or head_w == 32 or head_w == 64 or head_w == 128
        )
        # Widths through 256 have a fused fallback. Above that, only
        # 512 has a warp specialization in both normalization passes.
        var needs_stats = d > 256 and d != 512
        var nd = tokens * d
        var rd = rows * d
        var out = List[Int](length=F_LAYER + L_COUNT * layers, fill=0)
        out[F_A] = nd
        out[F_ROWS] = nd
        for slot in [F_B, F_C, F_HATF]:
            out[slot] = rd
        var linked = tokens if len(self.plan.links) else 0
        out[F_FEATURES] = self.embedding.size(tokens, actions)
        out[F_SCRATCH] = self.embedding.scratch(tokens, actions, d)
        out[F_X0] = linked * d
        out[F_INVF] = rows
        out[F_MEAN] = rows if needs_stats else 0
        out[F_KT] = 0 if warp_attn else (rows + 7 * frames) * d
        out[F_POOLED] = frames * d
        out[F_TMAX] = 0 if warp_attn else probs // 8
        out[F_ACT] = actions * d
        out[F_T] = max(max(actions, linked), slot_pairs) * d
        out[F_XG] = max(actions, linked) * d
        out[F_XCAT] = 2 * actions * d
        out[F_ZH] = actions * hidden
        out[F_AH] = actions * hidden
        out[F_LOGITS] = actions
        # Only the transformer keeps a full activation tape per layer.
        # Slot and link projections above still index the original rows.
        for l in range(layers):
            var base = F_LAYER + l * L_COUNT
            for slot in [L_HAT1, L_H1, L_CTX, L_HAT2, L_H2]:
                out[base + slot] = rd
            out[base + L_INV1] = rows
            out[base + L_INV2] = rows
            out[base + L_QKV] = 3 * rd
            # The warp kernel only writes probabilities for backward.
            out[base + L_PROBS] = probs if store_tape or not warp_attn else 0
            out[base + L_STAT] = 0 if warp_attn else 2 * rows * self.plan.heads
            out[base + L_Z] = rows * ff
            out[base + L_ACT] = rows * ff
        if not store_tape:
            return out^

        out[F_DH] = nd
        out[F_DROWS] = nd
        for slot in [F_G, F_GR, F_DC]:
            out[slot] = rd
        out[F_LOSS] = (
            10 * frames if self.embedding.stride and not self.host_value else 0
        )
        out[F_DX0] = linked * d
        out[F_S1] = rows if needs_stats else 0
        out[F_S2] = rows if needs_stats else 0
        out[F_DPOOLED] = frames * d
        out[F_T1] = rows * ff
        out[F_T2] = 0
        out[F_DQKV] = 3 * rd
        out[F_DS] = probs
        out[F_CENTER] = 0 if warp_attn else rows * self.plan.heads
        out[F_DACT] = actions * d
        out[F_DYG] = max(actions, linked) * d
        out[F_DXCAT] = 2 * actions * d
        out[F_DAH] = actions * hidden
        out[F_DZH] = actions * hidden
        out[F_DLOG] = actions
        var row_sums = (rows + SUM_SEG - 1) // SUM_SEG
        var action_sums = (actions + SUM_SEG - 1) // SUM_SEG
        var part = row_sums * d
        for size in [3 * d * d, ff * d]:
            part = max(part, segment_floats(rows, size))
        part = max(part, segment_floats(max(rows, max(actions, linked)), d * d))
        for size in [hidden * 2 * d, hidden]:
            part = max(part, segment_floats(actions, size))
        out[F_PART] = part
        out[F_PART2] = max(row_sums * max(3 * d, ff), action_sums * hidden)
        return out^

    def host_sizes(
        self, frames: Int, tokens: Int, actions: Int, policy_only: Bool
    ) -> List[Int]:
        """The length of every host buffer (H_*) for a batch of this shape."""
        var d = self.plan.d
        var out = List[Int](length=H_COUNT, fill=0)
        if not self.embedding.stride:
            out[H_X0] = tokens * d
            out[H_ACT] = actions * d
        if self.host_value and not policy_only:
            out[H_ROWS] = tokens * d
            out[H_DROWS] = tokens * d
            out[H_POOLED] = frames * d
            out[H_DPOOLED] = frames * d
        out[H_LOGITS] = actions
        out[H_FEATURES] = self.embedding.size(tokens, actions)
        if policy_only:
            return out^
        out[H_DLOG] = actions
        out[H_LOSS] = (
            10 * frames if self.embedding.stride and not self.host_value else 0
        )
        return out^

    def use_batched_slots(self) -> Bool:
        return self.bf16 and len(self.plan.slots) > 1 and self.plan.d % 64 == 0

    def fits(
        self,
        frames: Int,
        tokens: Int,
        actions: Int,
        probs: Int,
        pairs: Int,
        rows: Int,
        policy_only: Bool,
        record: Bool,
    ) -> Bool:
        """Whether a batch of this shape, with at most `pairs` slot and link pairs, fits the
        arenas. `probs` is the sum of `score_floats` over its frames."""
        var max_slot_pairs = (
            min(pairs, actions * len(self.plan.slots))
            if self.use_batched_slots()
            else 0
        )
        var floats = 0
        var store_tape = record and not policy_only
        for size in self.sizes(
            frames, tokens, actions, probs, rows, store_tape, max_slot_pairs
        ):
            floats += aligned(size)
        var host = 0
        for size in self.host_sizes(frames, tokens, actions, policy_only):
            host += aligned(size)
        var pair_ints = (
            7 * pairs
            + aligned(actions + 1)
            + 6 * len(self.plan.slots)
            + 160
            + S_PARTS * 16 * (len(self.plan.links) // 2)
        ) if self.use_batched_slots() else (
            S_PARTS * pairs
            + S_PARTS * 16 * (len(self.plan.slots) + len(self.plan.links) // 2)
        )
        var ints = (
            6 * aligned(tokens)
            + (2 * aligned(tokens) + aligned(rows + 1) if rows < tokens else 0)
            + 5 * aligned(frames)
            + aligned(actions)
            + pair_ints
        )
        return (
            floats <= self.capacity
            and host <= self.capacity // 8
            and ints <= self.capacity // 16
        )

    def score_floats(self, tokens: Int) -> Int:
        """The attention scores of one layer for a frame of `tokens` tokens: per head a
        row per token, each padded to a multiple of eight."""
        return self.plan.heads * tokens * ((tokens + 7) // 8 * 8)

    def host(self, slot: Int) -> FM:
        """The pinned host buffer `slot` of the current batch: the caller fills H_X0, H_ACT (and
        for the backward pass H_DROWS, H_DPOOLED, H_DLOG) and reads the others.
        """
        return (
            self.host_arena[0]
            .unsafe_ptr()
            .unsafe_mut_cast[True]()
            .unsafe_origin_cast[MutAnyOrigin]()
            .unsafe_offset(self.host_at[slot])
        )

    def weight(self, p: Int) raises -> FBuf:
        return self.weights.create_sub_buffer[DType.float32](
            self.offsets[p], self.plan.sizes[p]
        )

    def transposed(self, p: Int) raises -> FBuf:
        return self.transposes.create_sub_buffer[DType.float32](
            self.offsets[p], self.plan.sizes[p]
        )

    def grad(self, p: Int) raises -> FBuf:
        return self.grads.create_sub_buffer[DType.float32](
            self.offsets[p], self.plan.sizes[p]
        )

    def index(self, section: Int, size: Int) raises -> IBuf:
        """The index array `section` (I_*) of the current batch."""
        return self.ints[0].create_sub_buffer[DType.int32](
            self.int_at[section], max(size, 1)
        )

    def set_section(self, s: Int, part: Int) -> Int:
        """Where part S_* of set `s`'s index arrays starts in `ints`."""
        return self.set_at[s] + part * aligned(self.set_pairs[s] + 1)

    def set_index(self, s: Int, part: Int, size: Int) raises -> IBuf:
        return self.ints[0].create_sub_buffer[DType.int32](
            self.set_section(s, part), max(size, 1)
        )

    def upload(self, host: Int, device: Int, size: Int) raises:
        if size > 0:
            self.ctx.enqueue_copy(
                self.fbuf[device].create_sub_buffer[DType.float32](0, size),
                self.host_arena[0].create_sub_buffer[DType.float32](
                    self.host_at[host], size
                ),
            )

    def download(self, device: Int, host: Int, size: Int) raises:
        if size > 0:
            self.ctx.enqueue_copy(
                self.host_arena[0].create_sub_buffer[DType.float32](
                    self.host_at[host], size
                ),
                self.fbuf[device].create_sub_buffer[DType.float32](0, size),
            )

    def owned(self) -> List[Int]:
        """The parameters whose gradients the engine computes."""
        var out = List[Int]()
        for layer in self.plan.layers:
            for p in layer:
                out.append(p)
        for p in [
            self.plan.norm_w,
            self.plan.norm_b,
            self.plan.hidden_w,
            self.plan.hidden_b,
            self.plan.output_w,
            self.plan.output_b,
        ]:
            out.append(p)
        for p in self.plan.slots:
            out.append(p)
        for p in self.plan.links:
            out.append(p)
        for p in self.embedding.params:
            out.append(p)
        for p in self.plan.value:
            out.append(p)
        return out^

    def stage_weight(
        mut self, p: Int, value: List[Float32], transposed: List[Float32]
    ):
        """Stage parameter `p` (and its transpose, for a linear weight) for `commit_weights`.
        """
        host_copy(
            self.host_weights.unsafe_ptr().unsafe_offset(self.offsets[p]),
            value.unsafe_ptr(),
            len(value),
        )
        if len(transposed) == len(value) and not self.packed(p):
            host_copy(
                self.host_transposes.unsafe_ptr().unsafe_offset(
                    self.offsets[p]
                ),
                transposed.unsafe_ptr(),
                len(value),
            )

    def packed(self, p: Int) -> Bool:
        return self.bf16 and self.tile_cols[p] > 0

    def pack_matrix(self, p: Int) raises:
        var cols = self.tile_cols[p]
        pack_weights(
            self.ctx,
            self.transposed(p),
            self.weight(p),
            self.plan.sizes[p] // cols,
            cols,
        )

    def backward_weight(self, p: Int) raises -> FBuf:
        if not self.packed(p):
            return self.weight(p)
        var half = self.plan.sizes[p] // 2
        return self.transposes.create_sub_buffer[DType.float32](
            self.offsets[p] + half, half
        )

    def commit_weights(mut self) raises:
        """Copy the staged weights to the device."""
        self.ctx.enqueue_copy(self.weights, self.host_weights)
        self.ctx.enqueue_copy(self.transposes, self.host_transposes)
        if self.bf16:
            for p in range(len(self.tile_cols)):
                if self.packed(p):
                    self.pack_matrix(p)
        self.dirty = False

    def zero_grads(self) raises:
        self.grads.enqueue_fill(Float32(0))

    def add_grads(self, mut grads: List[List[Float32]]) raises:
        """Add the device's accumulated gradients to `grads` (laid out like `Net.grads`).
        """
        self.ctx.enqueue_copy(self.host_grads, self.grads)
        self.ctx.synchronize()
        var g = self.host_grads.unsafe_ptr()
        for p in self.owned():
            var dst = grads[p].unsafe_ptr()
            var src = g.unsafe_offset(self.offsets[p])
            for i in range(len(grads[p])):
                dst[unsafe_offset=i] += src[unsafe_offset=i]

    def begin(
        mut self, layout: GpuLayout, policy_only: Bool, record: Bool
    ) raises -> Int:
        """Lay out a batch: size the buffers and return the number of indices to upload. The caller then fills
        H_X0 (each frame's input tokens at `token_at`) and H_ACT (action rows at `action_at`).
        """
        var d = self.plan.d
        var heads = self.plan.heads
        var frames = len(layout.tokens)
        self.frames = frames
        self.token_at = []
        self.action_at = []
        var tokens = 0
        var actions = 0
        var probs = 0
        for f in range(frames):
            self.token_at.append(tokens)
            self.action_at.append(actions)
            tokens += layout.tokens[f]
            actions += layout.actions[f]
            probs += self.score_floats(layout.rows[f])
        self.token_at.append(tokens)
        self.action_at.append(actions)
        self.tokens = tokens
        self.actions = actions
        self.probs = probs
        # Index arrays, each starting on a 16-entry boundary: four per token, four per frame,
        # one per action, then per slot projection its pairs and their grouping by token.
        var count = 0
        self.int_at = []
        var runs = 0
        self.trunk_rows = 0
        for n in layout.rows:
            self.trunk_rows += n
            runs += (n + 3) // 4
        self.groups = runs
        for size in [
            tokens,
            tokens,
            tokens,
            tokens,
            frames,
            frames,
            frames,
            frames,
            actions,
            tokens,
            runs,
        ]:
            self.int_at.append(count)
            count += aligned(size)
        if self.trunk_rows < tokens:
            for size in [tokens, tokens, self.trunk_rows + 1]:
                self.int_at.append(count)
                count += aligned(size)
        var n_slots = len(self.plan.slots)
        var batched_slots = self.use_batched_slots()
        self.slot_pairs = 0
        self.slot_mtiles = 0
        self.slot_active = 0
        self.slot_tok_unique = 0
        self.set_at = []
        self.set_pairs = []
        self.set_sources = []
        for s in range(len(layout.sources)):
            var pairs = len(layout.sources[s])
            self.set_pairs.append(pairs)
            if batched_slots and s < n_slots:
                self.set_at.append(0)
                if pairs > 0:
                    self.slot_pairs += pairs
                    self.slot_mtiles += (pairs + 15) // 16
                    self.slot_active += 1
            else:
                self.set_at.append(count)
                count += S_PARTS * aligned(pairs + 1)
        if batched_slots and self.slot_pairs > 0:
            self.slot_src_at = count
            count += aligned(self.slot_pairs)
            self.slot_tgt_at = count
            count += aligned(self.slot_pairs)
            self.slot_act_ptr_at = count
            count += aligned(actions + 1)
            self.slot_act_pair_at = count
            count += aligned(self.slot_pairs)
            self.slot_tok_row_at = count
            count += aligned(self.slot_pairs)
            self.slot_tok_ptr_at = count
            count += aligned(self.slot_pairs + 1)
            self.slot_tok_pair_at = count
            count += aligned(self.slot_pairs)
            self.slot_tile_meta_at = count
            count += aligned(3 * self.slot_mtiles)
            self.slot_active_meta_at = count
            count += aligned(3 * self.slot_active)
        self.reserve()
        # Carve the batch's buffers out of the arenas.
        var store_tape = record and not policy_only
        var sizes = self.sizes(
            frames,
            tokens,
            actions,
            probs,
            self.trunk_rows,
            store_tape,
            self.slot_pairs if batched_slots else 0,
        )
        var host_sizes = self.host_sizes(frames, tokens, actions, policy_only)
        var at = 0
        for size in sizes:
            at += aligned(size)
        var host = 0
        for size in host_sizes:
            host += aligned(size)
        if (
            at > self.capacity
            or host > self.capacity // 8
            or count > self.capacity // 16
        ):
            raise Error(
                String(
                    "A batch of ",
                    frames,
                    " frames (",
                    tokens,
                    (
                        " tokens) does not fit the device memory; raise"
                        " train.device_memory_mb or"
                        " train.actor_device_memory_mb"
                    ),
                )
            )
        self.fbuf = []
        at = 0
        for size in sizes:
            self.fbuf.append(
                self.arena[0].create_sub_buffer[DType.float32](
                    at, max(size, 16)
                )
            )
            at += aligned(size)
        self.host_at = []
        host = 0
        for size in host_sizes:
            self.host_at.append(host)
            host += aligned(size)
        var ip = self.host_ints[0].unsafe_ptr()
        if self.trunk_rows < tokens:
            # Invert the token map in input order for deterministic sums.
            var bounds = List[Int](length=self.trunk_rows + 1, fill=0)
            for i in range(tokens):
                var row = layout.mapping[i]
                ip[unsafe_offset=self.int_at[I_MAPPING] + i] = Int32(row)
                bounds[row + 1] += 1
            for i in range(self.trunk_rows):
                bounds[i + 1] += bounds[i]
            for i in range(self.trunk_rows + 1):
                ip[unsafe_offset=self.int_at[I_BEGIN] + i] = Int32(bounds[i])
            for i in range(tokens):
                var row = layout.mapping[i]
                ip[unsafe_offset=self.int_at[I_MEMBERS] + bounds[row]] = Int32(
                    i
                )
                bounds[row] += 1
        var first = 0
        var prob_at = 0
        var packed_at = 0
        var run = 0
        self.tiles = 0
        self.max_rows = 0
        for f in range(frames):
            var n = layout.rows[f]
            if n > self.max_rows:
                self.max_rows = n
            var padded = (n + 7) // 8 * 8
            for i in range(n):
                ip[unsafe_offset=self.int_at[I_TSTART] + first + i] = Int32(
                    first
                )
                ip[unsafe_offset=self.int_at[I_TCOUNT] + first + i] = Int32(n)
                ip[unsafe_offset=self.int_at[I_TPROB] + first + i] = Int32(
                    prob_at
                )
                ip[unsafe_offset=self.int_at[I_TFRAME] + first + i] = Int32(f)
                ip[unsafe_offset=self.int_at[I_TKT] + first + i] = Int32(
                    packed_at
                )
            for i in range(0, n, 4):
                ip[unsafe_offset=self.int_at[I_GROW] + run] = Int32(first + i)
                run += 1
            prob_at += heads * n * padded
            packed_at += d * padded
            self.tiles = max(self.tiles, padded // 8)
            ip[unsafe_offset=self.int_at[I_FSTART] + f] = Int32(first)
            ip[unsafe_offset=self.int_at[I_FCOUNT] + f] = Int32(n)
            first += n
            ip[unsafe_offset=self.int_at[I_ASTART] + f] = Int32(
                self.action_at[f]
            )
            ip[unsafe_offset=self.int_at[I_ACOUNT] + f] = Int32(
                layout.actions[f]
            )
            for a in range(layout.actions[f]):
                ip[
                    unsafe_offset=self.int_at[I_AFRAME] + self.action_at[f] + a
                ] = Int32(f)
        var group_of = List[Int](length=max(tokens, actions) + 1, fill=-1)
        if batched_slots and self.slot_pairs > 0:
            var cur = 0
            var mt_idx = 0
            var act_idx = 0
            for s in range(n_slots):
                var pairs = self.set_pairs[s]
                self.set_sources.append(0)
                if pairs == 0:
                    continue
                var w_off = Int32(self.offsets[self.plan.slots[s]])
                ip[unsafe_offset=self.slot_active_meta_at + 3 * act_idx] = w_off
                ip[unsafe_offset=self.slot_active_meta_at + 3 * act_idx + 1] = Int32(cur)
                ip[unsafe_offset=self.slot_active_meta_at + 3 * act_idx + 2] = Int32(pairs)
                act_idx += 1
                for mt in range(0, pairs, 16):
                    ip[unsafe_offset=self.slot_tile_meta_at + 3 * mt_idx] = w_off
                    ip[unsafe_offset=self.slot_tile_meta_at + 3 * mt_idx + 1] = Int32(cur + mt)
                    ip[unsafe_offset=self.slot_tile_meta_at + 3 * mt_idx + 2] = Int32(
                        min(16, pairs - mt)
                    )
                    mt_idx += 1
                for j in range(pairs):
                    ip[unsafe_offset=self.slot_src_at + cur + j] = Int32(
                        layout.sources[s][j]
                    )
                    ip[unsafe_offset=self.slot_tgt_at + cur + j] = Int32(
                        layout.targets[s][j]
                    )
                cur += pairs
            var act_bounds = List[Int](length=actions + 1, fill=0)
            for p in range(self.slot_pairs):
                var a = Int(ip[unsafe_offset=self.slot_tgt_at + p])
                act_bounds[a + 1] += 1
            for a in range(actions):
                act_bounds[a + 1] += act_bounds[a]
            for a in range(actions + 1):
                ip[unsafe_offset=self.slot_act_ptr_at + a] = Int32(act_bounds[a])
            for p in range(self.slot_pairs):
                var a = Int(ip[unsafe_offset=self.slot_tgt_at + p])
                ip[unsafe_offset=self.slot_act_pair_at + act_bounds[a]] = Int32(p)
                act_bounds[a] += 1
            if store_tape:
                var tok_bounds = List[Int](capacity=self.slot_pairs + 1)
                tok_bounds.append(0)
                for p in range(self.slot_pairs):
                    var r = Int(ip[unsafe_offset=self.slot_src_at + p])
                    if group_of[r] < 0:
                        group_of[r] = len(tok_bounds) - 1
                        ip[unsafe_offset=self.slot_tok_row_at + group_of[r]] = Int32(r)
                        tok_bounds.append(0)
                    tok_bounds[group_of[r] + 1] += 1
                var unique = len(tok_bounds) - 1
                self.slot_tok_unique = unique
                for u in range(unique):
                    tok_bounds[u + 1] += tok_bounds[u]
                for u in range(unique + 1):
                    ip[unsafe_offset=self.slot_tok_ptr_at + u] = Int32(tok_bounds[u])
                for p in range(self.slot_pairs):
                    var r = Int(ip[unsafe_offset=self.slot_src_at + p])
                    var g = group_of[r]
                    ip[unsafe_offset=self.slot_tok_pair_at + tok_bounds[g]] = Int32(p)
                    tok_bounds[g] += 1
                for p in range(self.slot_pairs):
                    group_of[Int(ip[unsafe_offset=self.slot_src_at + p])] = -1
        elif batched_slots:
            for _ in range(n_slots):
                self.set_sources.append(0)
        var start_set = n_slots if batched_slots else 0
        for s in range(start_set, len(layout.sources)):
            var pairs = self.set_pairs[s]
            var target = self.set_section(s, S_TARGET)
            var source = self.set_section(s, S_SOURCE)
            for j in range(pairs):
                ip[unsafe_offset=target + j] = Int32(layout.targets[s][j])
                ip[unsafe_offset=source + j] = Int32(layout.sources[s][j])
            # Stable grouping lets backward (and the reverse projection) add
            # contributions in pair order, without atomics.
            ref rows = layout.sources[s]
            var perm = self.set_section(s, S_BY_SOURCE)
            var ptr = self.set_section(s, S_SOURCE_PTR)
            var row = self.set_section(s, S_SOURCE_ROW)
            var bounds = List[Int](capacity=pairs + 1)
            bounds.append(0)
            for r in rows:
                if group_of[r] < 0:
                    group_of[r] = len(bounds) - 1
                    ip[unsafe_offset=row + group_of[r]] = Int32(r)
                    bounds.append(0)
                bounds[group_of[r] + 1] += 1
            var unique = len(bounds) - 1
            self.set_sources.append(unique)
            for u in range(unique):
                bounds[u + 1] += bounds[u]
            for u in range(unique + 1):
                ip[unsafe_offset=ptr + u] = Int32(bounds[u])
            for j in range(pairs):
                var g = group_of[rows[j]]
                ip[unsafe_offset=perm + bounds[g]] = Int32(j)
                bounds[g] += 1
            for r in rows:
                group_of[r] = -1
        return count

    def upload_indices(self, count: Int) raises:
        if count > 0:
            self.ctx.enqueue_copy(
                self.ints[0].create_sub_buffer[DType.int32](0, count),
                self.host_ints[0].create_sub_buffer[DType.int32](0, count),
            )

    def norm(
        self,
        y: Int,
        hat: Int,
        inv: Int,
        x: Int,
        w: Int,
        b: Int,
        store_tape: Bool = True,
        bf16_norm: Bool = False,
    ) raises:
        var d = self.plan.d
        var n = self.trunk_rows
        if n == 0:
            return
        if d % 32 == 0 and d <= 512:
            comptime for E in [1, 2, 4, 8, 16]:
                if d == 32 * E:
                    comptime for T in [True, False]:
                        comptime for N in [False, True]:
                            if store_tape == T and bf16_norm == N:
                                self.ctx.enqueue_function[k_norm_warp[E, T, N]](
                                    self.fbuf[y],
                                    self.fbuf[hat],
                                    self.fbuf[inv],
                                    self.fbuf[x],
                                    self.weight(w),
                                    self.weight(b),
                                    Int32(n),
                                    grid_dim=(n + 3) // 4,
                                    block_dim=128,
                                )
                                return
        var tw = tile(d)
        if d <= 256:
            comptime for TW in [1, 4, 8]:
                if tw == TW:
                    self.ctx.enqueue_function[k_norm_fused[TW]](
                        self.fbuf[y],
                        self.fbuf[hat],
                        self.fbuf[inv],
                        self.fbuf[x],
                        self.weight(w),
                        self.weight(b),
                        Int32(d),
                        Int32(n),
                        grid_dim=grid(n),
                        block_dim=BLOCK,
                    )
            return
        comptime for TW in [1, 4, 8]:
            if tw == TW:
                self.ctx.enqueue_function[k_row_stats[TW]](
                    self.fbuf[F_MEAN],
                    self.fbuf[inv],
                    self.fbuf[x],
                    Int32(d),
                    Int32(self.trunk_rows),
                    grid_dim=grid(self.trunk_rows),
                    block_dim=BLOCK,
                )
        self.ctx.enqueue_function[k_norm_apply](
            self.fbuf[y],
            self.fbuf[hat],
            self.fbuf[F_MEAN],
            self.fbuf[inv],
            self.fbuf[x],
            self.weight(w),
            self.weight(b),
            Int32(d),
            Int32(self.trunk_rows),
            grid_dim=grid(self.trunk_rows * d),
            block_dim=BLOCK,
        )

    def norm_backward(
        self,
        dx: Int,
        dy: Int,
        hat: Int,
        inv: Int,
        w: Int,
        b: Int,
        base: Int,
        use_base: Bool,
    ) raises:
        """Gradients of a normalization's weight and bias, then of its input into `dx`.
        """
        var d = self.plan.d
        var tw = tile(d)
        var segs = (self.trunk_rows + SUM_SEG - 1) // SUM_SEG
        comptime for TW in [1, 4, 8]:
            if tw == TW:
                self.ctx.enqueue_function[k_normgrad_seg[TW]](
                    self.fbuf[F_PART],
                    self.fbuf[F_PART2],
                    self.fbuf[dy],
                    self.fbuf[hat],
                    Int32(d),
                    Int32(self.trunk_rows),
                    grid_dim=grid(segs * (d // TW)),
                    block_dim=BLOCK,
                )
        self.ctx.enqueue_function[k_reduce_pair](
            self.grad(w),
            self.grad(b),
            self.fbuf[F_PART],
            self.fbuf[F_PART2],
            Int32(d),
            Int32(segs),
            grid_dim=grid(((d + 7) // 8) * 32),
            block_dim=BLOCK,
        )
        if d % 32 == 0 and d <= 512:
            comptime for E in [1, 2, 4, 8, 16]:
                if d == 32 * E:
                    self.ctx.enqueue_function[k_norm_bwd_warp[E]](
                        self.fbuf[dx],
                        self.fbuf[dy],
                        self.fbuf[hat],
                        self.fbuf[inv],
                        self.weight(w),
                        self.fbuf[base],
                        Int32(self.trunk_rows),
                        Int32(use_base),
                        grid_dim=(self.trunk_rows + 3) // 4,
                        block_dim=128,
                    )
                    return
        if d <= 256:
            comptime for TW in [1, 4, 8]:
                if tw == TW:
                    self.ctx.enqueue_function[k_norm_bwd_fused[TW]](
                        self.fbuf[dx],
                        self.fbuf[dy],
                        self.fbuf[hat],
                        self.fbuf[inv],
                        self.weight(w),
                        self.fbuf[base],
                        Int32(d),
                        Int32(self.trunk_rows),
                        Int32(use_base),
                        grid_dim=grid(self.trunk_rows),
                        block_dim=BLOCK,
                    )
            return
        comptime for TW in [1, 4, 8]:
            if tw == TW:
                self.ctx.enqueue_function[k_norm_bwd_stats[TW]](
                    self.fbuf[F_S1],
                    self.fbuf[F_S2],
                    self.fbuf[dy],
                    self.fbuf[hat],
                    self.weight(w),
                    Int32(d),
                    Int32(self.trunk_rows),
                    grid_dim=grid(self.trunk_rows),
                    block_dim=BLOCK,
                )
        self.ctx.enqueue_function[k_norm_bwd_apply](
            self.fbuf[dx],
            self.fbuf[dy],
            self.fbuf[hat],
            self.fbuf[inv],
            self.weight(w),
            self.fbuf[F_S1],
            self.fbuf[F_S2],
            self.fbuf[base],
            Int32(d),
            Int32(self.trunk_rows),
            Int32(use_base),
            grid_dim=grid(self.trunk_rows * d),
            block_dim=BLOCK,
        )

    def pack(self, qkv: Int, part: Int) raises:
        """F_KT = the keys (part 1) or values (part 2) of `qkv`, token index last.
        """
        self.ctx.enqueue_function[k_attn_pack](
            self.fbuf[F_KT],
            self.fbuf[qkv],
            self.index(I_TSTART, self.trunk_rows),
            self.index(I_TCOUNT, self.trunk_rows),
            self.index(I_TKT, self.trunk_rows),
            Int32(self.plan.d),
            Int32(self.plan.heads),
            Int32(self.trunk_rows),
            Int32(part),
            grid_dim=grid(self.trunk_rows * self.plan.d),
            block_dim=BLOCK,
        )

    def scores(self, s: Int, stat: Int, qkv: Int) raises:
        """s = the raw attention scores of `qkv`'s queries against the keys packed in F_KT,
        and stat = each row's largest."""
        var n = self.trunk_rows
        var heads = self.plan.heads
        var tp = tile(self.plan.d // heads)
        comptime for TP in [1, 4, 8]:
            if tp == TP:
                self.ctx.enqueue_function[k_attn_scores[TP]](
                    self.fbuf[s],
                    self.fbuf[F_TMAX],
                    self.fbuf[qkv],
                    self.fbuf[F_KT],
                    self.index(I_GROW, self.groups),
                    self.index(I_TSTART, n),
                    self.index(I_TCOUNT, n),
                    self.index(I_TPROB, n),
                    self.index(I_TKT, n),
                    Int32(self.plan.d),
                    Int32(heads),
                    Int32(self.groups),
                    Int32(self.tiles),
                    grid_dim=grid(self.groups * heads * self.tiles),
                    block_dim=BLOCK,
                )
        self.ctx.enqueue_function[k_attn_largest](
            self.fbuf[stat],
            self.fbuf[F_TMAX],
            self.index(I_TSTART, n),
            self.index(I_TCOUNT, n),
            self.index(I_TPROB, n),
            Int32(heads),
            Int32(n),
            grid_dim=grid(n * heads),
            block_dim=BLOCK,
        )

    def context(
        self, dst: Int, stat: Int, s: Int, qkv: Int, scale: Float32
    ) raises:
        """dst = softmax(scale * s) times `qkv`'s values, and stat = each row's reciprocal sum.
        """
        var n = self.trunk_rows
        var heads = self.plan.heads
        var width = self.plan.d // heads
        var tp = tile(width)
        comptime for TP in [1, 4, 8]:
            if tp == TP:
                self.ctx.enqueue_function[k_attn_context[TP]](
                    self.fbuf[dst],
                    self.fbuf[stat],
                    self.fbuf[s],
                    self.fbuf[qkv],
                    self.index(I_GROW, self.groups),
                    self.index(I_TSTART, n),
                    self.index(I_TCOUNT, n),
                    self.index(I_TPROB, n),
                    Int32(self.plan.d),
                    Int32(heads),
                    Int32(self.groups),
                    scale,
                    grid_dim=grid(self.groups * heads * (width // TP)),
                    block_dim=BLOCK,
                )

    def score_grads(
        self, ds: Int, s: Int, stat: Int, dc: Int, context: Int, scale: Float32
    ) raises:
        """ds = the gradient of the raw scores `s`, given the context's gradient `dc` and the
        values packed in F_KT."""
        var n = self.trunk_rows
        var heads = self.plan.heads
        var width = self.plan.d // heads
        var tp = tile(width)
        comptime for TP in [1, 4, 8]:
            if tp == TP:
                self.ctx.enqueue_function[k_attn_center[TP]](
                    self.fbuf[F_CENTER],
                    self.fbuf[dc],
                    self.fbuf[context],
                    Int32(self.plan.d),
                    Int32(heads),
                    Int32(n),
                    grid_dim=grid(n * heads),
                    block_dim=BLOCK,
                )
                self.ctx.enqueue_function[k_attn_dscores[TP]](
                    self.fbuf[ds],
                    self.fbuf[s],
                    self.fbuf[stat],
                    self.fbuf[F_CENTER],
                    self.fbuf[dc],
                    self.fbuf[F_KT],
                    self.index(I_GROW, self.groups),
                    self.index(I_TSTART, n),
                    self.index(I_TCOUNT, n),
                    self.index(I_TPROB, n),
                    self.index(I_TKT, n),
                    Int32(self.plan.d),
                    Int32(heads),
                    Int32(self.groups),
                    Int32(self.tiles),
                    scale,
                    grid_dim=grid(self.groups * heads * self.tiles),
                    block_dim=BLOCK,
                )

    def score_rows(
        self, dst: Int, m: Int, src: Int, dst_stride: Int, src_offset: Int
    ) raises:
        """dst[i] = sum over j of m[i, j] * src[j] (`k_attn_rows`)."""
        var width = self.plan.d // self.plan.heads
        var tp = tile(width)
        comptime for TP in [1, 4, 8]:
            if tp == TP:
                self.ctx.enqueue_function[k_attn_rows[TP]](
                    self.fbuf[dst],
                    self.fbuf[m],
                    self.fbuf[src],
                    self.index(I_GROW, self.groups),
                    self.index(I_TSTART, self.trunk_rows),
                    self.index(I_TCOUNT, self.trunk_rows),
                    self.index(I_TPROB, self.trunk_rows),
                    Int32(self.plan.d),
                    Int32(self.plan.heads),
                    Int32(self.groups),
                    Int32(dst_stride),
                    Int32(src_offset),
                    grid_dim=grid(
                        self.groups * self.plan.heads * (width // TP)
                    ),
                    block_dim=BLOCK,
                )

    def score_columns(
        self,
        dst: Int,
        m: Int,
        src: Int,
        dst_offset: Int,
        src_stride: Int,
    ) raises:
        """dst[j] = sum over i of m[i, j] * src[i] (`k_attn_cols`)."""
        var width = self.plan.d // self.plan.heads
        var tp = tile(width)
        comptime for TP in [1, 4, 8]:
            if tp == TP:
                self.ctx.enqueue_function[k_attn_cols[TP]](
                    self.fbuf[dst],
                    self.fbuf[m],
                    self.fbuf[src],
                    self.index(I_GROW, self.groups),
                    self.index(I_TSTART, self.trunk_rows),
                    self.index(I_TCOUNT, self.trunk_rows),
                    self.index(I_TPROB, self.trunk_rows),
                    Int32(self.plan.d),
                    Int32(self.plan.heads),
                    Int32(self.groups),
                    Int32(dst_offset),
                    Int32(src_stride),
                    grid_dim=grid(
                        self.groups * self.plan.heads * (width // TP)
                    ),
                    block_dim=BLOCK,
                )

    def set_weight(self, s: Int, reverse: Bool) -> Int:
        var slots = len(self.plan.slots)
        return (
            self.plan.slots[s] if s
            < slots else self.plan.links[2 * (s - slots) + Int(reverse)]
        )

    def scatter(self, dst: Int, s: Int, by_target: Bool) raises:
        """dst[row] += the rows of F_T (one per pair of set `s`) that share the source row, or
        the target row."""
        var unique = self.set_sources[s]
        var pairs = self.set_pairs[s]
        if by_target or unique == pairs:
            self.ctx.enqueue_function[k_scatter_unique](
                self.fbuf[dst],
                self.fbuf[F_T],
                self.set_index(s, S_TARGET if by_target else S_SOURCE, pairs),
                Int32(self.plan.d),
                Int32(pairs),
                grid_dim=grid(pairs * self.plan.d),
                block_dim=BLOCK,
            )
            return
        self.ctx.enqueue_function[k_scatter](
            self.fbuf[dst],
            self.fbuf[F_T],
            self.set_index(s, S_SOURCE_PTR, unique + 1),
            self.set_index(s, S_BY_SOURCE, self.set_pairs[s]),
            self.set_index(s, S_SOURCE_ROW, unique),
            Int32(self.plan.d),
            Int32(unique),
            grid_dim=grid(unique * self.plan.d),
            block_dim=BLOCK,
        )

    def pairs_forward(
        self, s: Int, src: Int, dst: Int, reverse: Bool = False
    ) raises:
        """dst[target] += src[source] W^T for every pair of set `s`."""
        var pairs = self.set_pairs[s]
        var d = self.plan.d
        if pairs == 0:
            return
        var w = self.set_weight(s, reverse)
        self.gather(
            F_XG,
            src,
            self.set_index(s, S_TARGET if reverse else S_SOURCE, pairs),
            pairs,
        )
        linear(
            self.ctx,
            self.fbuf[F_T],
            self.fbuf[F_XG],
            self.transposed(w),
            self.fbuf[F_T],
            self.fbuf[F_T],
            d,
            d,
            pairs,
            1,
            self.bf16,
            self.packed(w),
        )
        self.scatter(dst, s, not reverse)

    def pairs_backward(
        self, s: Int, d_dst: Int, d_src: Int, src: Int, reverse: Bool = False
    ) raises:
        """The backward pass of `pairs_forward`: the weight's gradient, and d_src[source] +=
        d_dst[target] W."""
        var pairs = self.set_pairs[s]
        var d = self.plan.d
        if pairs == 0:
            return
        var w = self.set_weight(s, reverse)
        self.gather(
            F_DYG,
            d_dst,
            self.set_index(s, S_SOURCE if reverse else S_TARGET, pairs),
            pairs,
        )
        self.gather(
            F_XG,
            src,
            self.set_index(s, S_TARGET if reverse else S_SOURCE, pairs),
            pairs,
        )
        linear(
            self.ctx,
            self.fbuf[F_T],
            self.fbuf[F_DYG],
            self.backward_weight(w),
            self.fbuf[F_T],
            self.fbuf[F_T],
            d,
            d,
            pairs,
            1,
            self.bf16,
            self.packed(w),
        )
        self.scatter(d_src, s, reverse)
        weight_grad(
            self.ctx,
            self.grad(w),
            self.fbuf[F_PART],
            self.fbuf[F_DYG],
            self.fbuf[F_XG],
            d,
            d,
            pairs,
            self.bf16,
        )

    def gather(self, dst: Int, x: Int, rows: IBuf, count: Int) raises:
        self.ctx.enqueue_function[k_gather](
            self.fbuf[dst],
            self.fbuf[x],
            rows,
            Int32(self.plan.d),
            Int32(count),
            grid_dim=grid(count * self.plan.d),
            block_dim=BLOCK,
        )

    def bf16_norm(self) -> Bool:
        # For these warp-normalized widths, QKV and FF1 (ff_mult * d) use
        # packed matrix kernels and fused weight gradients. Both consumers
        # round the affine output to BF16. Keep the normalized values used
        # for the LayerNorm backward pass and all reductions in FP32.
        var d = self.plan.d
        return self.bf16 and self.trunk_rows > 32 and (
            d == 128 or d == 256 or d == 512
        )

    def bf16_activation(self, w1: Int, w2: Int, batch: Int) -> Bool:
        # Both consumers of the post-GELU tape (FF2 and its weight gradient)
        # round it to BF16. Store this result once when both can read it.
        # Keep the original arena reservation so device batch splits stay fixed.
        return (
            batch > 32 and self.packed(w1) and self.packed(w2)
            and self.tile_cols[w1] % 128 == 0 and self.tile_cols[w2] % 128 == 0
        )

    def dense_backward(
        self,
        dx: Int,
        dy: Int,
        x: Int,
        w: Int,
        b: Int,
        rows: Int,
        cols: Int,
        batch: Int,
        gelu_z: Int = -1,
        bf16_act: Bool = False,
    ) raises:
        """Gradients of the layer y = x W^T + b: its weight and bias, then its input into `dx`.
        When `gelu_z >= 0` and `w` is packed BF16, fuses GELU backward with pre-activation `gelu_z`."""
        if self.bf16 and batch > 0 and rows % 128 == 0 and cols % 128 == 0:
            fused_grad(
                self.ctx,
                self.grad(w),
                self.grad(b),
                self.fbuf[F_PART],
                self.fbuf[F_PART2],
                self.fbuf[dy],
                self.fbuf[x],
                rows,
                cols,
                batch,
                bf16_act,
            )
        else:
            if bf16_act:
                raise Error("BF16 activations require fused weight gradients")
            weight_grad(
                self.ctx,
                self.grad(w),
                self.fbuf[F_PART],
                self.fbuf[dy],
                self.fbuf[x],
                rows,
                cols,
                batch,
                self.bf16,
            )
            bias_grad(
                self.ctx,
                self.grad(b),
                self.fbuf[F_PART2],
                self.fbuf[dy],
                rows,
                batch,
            )
        var fuse = gelu_z >= 0 and self.packed(w)
        linear(
            self.ctx,
            self.fbuf[dx],
            self.fbuf[dy],
            self.backward_weight(w),
            self.fbuf[dy],
            self.fbuf[gelu_z if fuse else dy],
            cols,
            rows,
            batch,
            6 if fuse else 1,
            self.bf16,
            self.packed(w),
        )

    def reduce_rows[MEAN: Bool](self, dst: Int, src: Int) raises:
        var d = self.plan.d
        var n = self.trunk_rows
        comptime for TW in [1, 4, 8]:
            if tile(d) == TW:
                self.ctx.enqueue_function[k_reduce_rows[MEAN, TW]](
                    self.fbuf[dst],
                    self.fbuf[src],
                    self.index(I_BEGIN, n + 1),
                    self.index(I_MEMBERS, self.tokens),
                    Int32(d),
                    Int32(n),
                    self.fbuf[src if MEAN else F_DPOOLED],
                    self.index(I_TFRAME, n),
                    self.index(I_TCOUNT, n),
                    grid_dim=grid(n * (d // TW)),
                    block_dim=BLOCK,
                )

    def expand_rows[MEAN_GRAD: Bool](self, dst: Int, src: Int) raises:
        var d = self.plan.d
        comptime for TW in [1, 4, 8]:
            if tile(d) == TW:
                self.ctx.enqueue_function[k_expand_rows[MEAN_GRAD, TW]](
                    self.fbuf[dst],
                    self.fbuf[src],
                    self.index(I_BEGIN, self.trunk_rows + 1),
                    self.index(I_MAPPING, self.tokens),
                    Int32(d),
                    Int32(self.tokens),
                    self.fbuf[F_DX0 if MEAN_GRAD else dst],
                    Int32(len(self.plan.links) > 0),
                    grid_dim=grid(self.tokens * (d // TW)),
                    block_dim=BLOCK,
                )

    def forward(
        mut self,
        device_loss: Bool = False,
        policy_only: Bool = False,
        record: Bool = True,
    ) raises:
        """Run the trunk and the policy head on the batch in H_X0 and H_ACT. Afterwards H_ROWS
        holds every final token, H_POOLED each frame's pooled row and H_LOGITS every action's
        logit."""
        var d = self.plan.d
        var heads = self.plan.heads
        var hidden = self.plan.hidden
        var n = self.tokens
        var frames = self.frames
        var actions = self.actions
        var store_tape = record and not policy_only
        var scale = 1 / sqrt(Float32(d // heads))
        self.mark(-1)
        if self.embedding.stride:
            self.upload(H_FEATURES, F_FEATURES, self.embedding.used)
            self.embedding.forward(
                self.ctx,
                self.fbuf[F_A],
                self.fbuf[F_ACT],
                self.fbuf[F_X0],
                len(self.plan.links) > 0,
                self.fbuf[F_FEATURES],
                self.fbuf[F_SCRATCH],
                self.weights,
                d,
                n,
                actions,
            )
        else:
            self.upload(H_X0, F_A, n * d)
            self.upload(H_ACT, F_ACT, actions * d)
        self.mark(0)
        var slots = len(self.plan.slots)
        if len(self.plan.links):
            # Device embeddings already wrote a separate copy for all link
            # projections before their messages start accumulating in F_A.
            if not self.embedding.stride:
                self.ctx.enqueue_function[k_copy](
                    self.fbuf[F_X0],
                    self.fbuf[F_A],
                    Int32(n * d),
                    grid_dim=grid(n * d),
                    block_dim=BLOCK,
                )
            for k in range(len(self.plan.links)):
                self.pairs_forward(slots + k // 2, F_X0, F_A, k % 2 == 1)
            self.mark(14)
        var cur = F_A
        var res = F_B
        var nxt = F_C
        n = self.trunk_rows
        if n < self.tokens:
            self.reduce_rows[True](F_C, F_A)
            cur = F_C
            nxt = F_A
        for l in range(len(self.plan.layers)):
            var p = self.plan.layers[l].copy()
            var base = F_LAYER + (l * L_COUNT if store_tape else 0)
            var ff = self.plan.sizes[p[9]]
            self.norm(
                base + L_H1,
                base + L_HAT1,
                base + L_INV1,
                cur,
                p[0],
                p[1],
                store_tape,
                self.bf16_norm(),
            )
            self.mark(1)
            linear(
                self.ctx,
                self.fbuf[base + L_QKV],
                self.fbuf[base + L_H1],
                self.transposed(p[2]),
                self.weight(p[3]),
                self.fbuf[cur],
                3 * d,
                d,
                n,
                0,
                self.bf16,
                self.packed(p[2]),
                bf16_norm=self.bf16_norm(),
            )
            self.mark(2)
            var head_w = d // heads
            var warp_attn = head_w == 16 or head_w == 32 or head_w == 64 or head_w == 128
            if warp_attn and n > 0:
                comptime for W in [16, 32, 64, 128]:
                    if head_w == W:
                        if not store_tape:
                            self.ctx.enqueue_function[
                                k_attn_warp_fwd[W, False]
                            ](
                                self.fbuf[base + L_CTX],
                                self.fbuf[base + L_PROBS],
                                self.fbuf[base + L_QKV],
                                self.index(I_GROW, self.groups),
                                self.index(I_TSTART, n),
                                self.index(I_TCOUNT, n),
                                self.index(I_TPROB, n),
                                Int32(d),
                                Int32(heads),
                                Int32(self.groups),
                                scale,
                                grid_dim=(self.groups * 2 * heads + 15) // 16,
                                block_dim=128,
                            )
                        else:
                            self.ctx.enqueue_function[
                                k_attn_warp_fwd[W, True]
                            ](
                                self.fbuf[base + L_CTX],
                                self.fbuf[base + L_PROBS],
                                self.fbuf[base + L_QKV],
                                self.index(I_GROW, self.groups),
                                self.index(I_TSTART, n),
                                self.index(I_TCOUNT, n),
                                self.index(I_TPROB, n),
                                Int32(d),
                                Int32(heads),
                                Int32(self.groups),
                                scale,
                                grid_dim=(self.groups * 2 * heads + 15) // 16,
                                block_dim=128,
                            )
            elif self.max_rows <= 16:
                var tp = tile(d // heads)
                comptime for TP in [1, 4, 8]:
                    if tp == TP:
                        if not store_tape:
                            self.ctx.enqueue_function[
                                k_attn_small_fwd[TP, False]
                            ](
                                self.fbuf[base + L_CTX],
                                self.fbuf[base + L_PROBS],
                                self.fbuf[base + L_QKV],
                                self.index(I_TSTART, n),
                                self.index(I_TCOUNT, n),
                                self.index(I_TPROB, n),
                                Int32(d),
                                Int32(heads),
                                Int32(n),
                                scale,
                                grid_dim=grid(n * heads),
                                block_dim=BLOCK,
                            )
                        else:
                            self.ctx.enqueue_function[
                                k_attn_small_fwd[TP, True]
                            ](
                                self.fbuf[base + L_CTX],
                                self.fbuf[base + L_PROBS],
                                self.fbuf[base + L_QKV],
                                self.index(I_TSTART, n),
                                self.index(I_TCOUNT, n),
                                self.index(I_TPROB, n),
                                Int32(d),
                                Int32(heads),
                                Int32(n),
                                scale,
                                grid_dim=grid(n * heads),
                                block_dim=BLOCK,
                            )
            else:
                self.pack(base + L_QKV, 1)
                self.scores(base + L_PROBS, base + L_STAT, base + L_QKV)
                self.context(
                    base + L_CTX,
                    base + L_STAT,
                    base + L_PROBS,
                    base + L_QKV,
                    scale,
                )
            self.mark(3)
            linear(
                self.ctx,
                self.fbuf[res],
                self.fbuf[base + L_CTX],
                self.transposed(p[4]),
                self.weight(p[5]),
                self.fbuf[cur],
                d,
                d,
                n,
                3,
                self.bf16,
                self.packed(p[4]),
            )
            self.mark(2)
            self.norm(
                base + L_H2,
                base + L_HAT2,
                base + L_INV2,
                res,
                p[6],
                p[7],
                store_tape,
                self.bf16_norm(),
            )
            self.mark(1)
            var fuse_gelu = self.packed(p[8])
            var bf16_act = self.bf16_activation(p[8], p[10], n)
            linear(
                self.ctx,
                self.fbuf[base + L_ACT if fuse_gelu else base + L_Z],
                self.fbuf[base + L_H2],
                self.transposed(p[8]),
                self.weight(p[9]),
                self.fbuf[base + L_Z],
                ff,
                d,
                n,
                (5 if store_tape else 4) if fuse_gelu else 0,
                self.bf16,
                fuse_gelu,
                bf16_act,
                self.bf16_norm(),
            )
            self.mark(2)
            if not fuse_gelu:
                self.ctx.enqueue_function[k_gelu](
                    self.fbuf[base + L_ACT],
                    self.fbuf[base + L_Z],
                    Int32(n * ff),
                    grid_dim=grid(n * ff),
                    block_dim=BLOCK,
                )
            self.mark(4)
            linear(
                self.ctx,
                self.fbuf[nxt],
                self.fbuf[base + L_ACT],
                self.transposed(p[10]),
                self.weight(p[11]),
                self.fbuf[res],
                d,
                ff,
                n,
                3,
                self.bf16,
                self.packed(p[10]),
                bf16_act,
            )
            self.mark(2)
            var spare = cur
            cur = nxt
            nxt = spare
        self.final = cur
        var normalized = F_B if n < self.tokens else F_ROWS
        self.norm(
            normalized,
            F_HATF,
            F_INVF,
            cur,
            self.plan.norm_w,
            self.plan.norm_b,
            store_tape,
        )
        if n < self.tokens:
            self.expand_rows[False](F_ROWS, normalized)
        var td = tile(d)
        comptime for TW in [1, 4, 8]:
            if td == TW:
                self.ctx.enqueue_function[k_seg_sum[TW]](
                    self.fbuf[F_POOLED],
                    self.fbuf[normalized],
                    self.index(I_FSTART, frames),
                    self.index(I_FCOUNT, frames),
                    Int32(d),
                    Int32(frames),
                    Int32(d),
                    Int32(0),
                    Int32(1),
                    Int32(0),
                    grid_dim=grid(frames * (d // TW)),
                    block_dim=BLOCK,
                )
        if actions > 0:
            if self.use_batched_slots():
                if self.slot_pairs > 0:
                    slots_gemm(
                        self.ctx,
                        self.fbuf[F_T],
                        self.fbuf[F_ROWS],
                        self.transposes,
                        self.ints[0].create_sub_buffer[DType.int32](
                            self.slot_src_at, self.slot_pairs
                        ),
                        self.ints[0].create_sub_buffer[DType.int32](
                            self.slot_tile_meta_at, 3 * self.slot_mtiles
                        ),
                        d,
                        self.slot_mtiles,
                        False,
                    )
                    comptime for TW in [1, 4, 8]:
                        if td == TW:
                            self.ctx.enqueue_function[k_scatter_vec[TW, True]](
                                self.fbuf[F_ACT],
                                self.fbuf[F_T],
                                self.ints[0].create_sub_buffer[DType.int32](
                                    self.slot_act_ptr_at, actions + 1
                                ),
                                self.ints[0].create_sub_buffer[DType.int32](
                                    self.slot_act_pair_at, self.slot_pairs
                                ),
                                self.ints[0].create_sub_buffer[DType.int32](
                                    self.slot_act_ptr_at, 1
                                ),
                                Int32(d),
                                Int32(actions),
                                grid_dim=grid(actions * (d // TW)),
                                block_dim=BLOCK,
                            )
            else:
                for s in range(len(self.plan.slots)):
                    self.pairs_forward(s, F_ROWS, F_ACT)
            self.ctx.enqueue_function[k_concat](
                self.fbuf[F_XCAT],
                self.fbuf[F_ACT],
                self.fbuf[F_POOLED],
                self.index(I_AFRAME, actions),
                Int32(d),
                Int32(actions),
                grid_dim=grid(actions * 2 * d),
                block_dim=BLOCK,
            )
            var fuse_pol = self.packed(self.plan.hidden_w)
            linear(
                self.ctx,
                self.fbuf[F_AH if fuse_pol else F_ZH],
                self.fbuf[F_XCAT],
                self.transposed(self.plan.hidden_w),
                self.weight(self.plan.hidden_b),
                self.fbuf[F_ZH],
                hidden,
                2 * d,
                actions,
                (5 if store_tape else 4) if fuse_pol else 0,
                self.bf16,
                fuse_pol,
            )
            if not fuse_pol:
                self.ctx.enqueue_function[k_gelu](
                    self.fbuf[F_AH],
                    self.fbuf[F_ZH],
                    Int32(actions * hidden),
                    grid_dim=grid(actions * hidden),
                    block_dim=BLOCK,
                )
            linear(
                self.ctx,
                self.fbuf[F_LOGITS],
                self.fbuf[F_AH],
                self.transposed(self.plan.output_w),
                self.weight(self.plan.output_b),
                self.fbuf[F_AH],
                1,
                hidden,
                actions,
                0,
                self.bf16,
            )
            self.mark(5)
            if not device_loss:
                self.download(F_LOGITS, H_LOGITS, actions)
        self.mark(5)
        if policy_only:
            self.ctx.synchronize()
        elif self.host_value:
            self.download(F_ROWS, H_ROWS, self.tokens * d)
            self.download(F_POOLED, H_POOLED, frames * d)
            self.ctx.synchronize()
        self.mark(6)

    def backward(mut self, device_loss: Bool = False) raises:
        """The backward pass of the last `forward`, given the gradients of its three outputs in
        H_DROWS, H_DPOOLED and H_DLOG. Weight gradients are added to the device's accumulators;
        afterwards H_X0 holds the gradient of the input tokens and H_ACT that of the action
        rows."""
        self.enqueue_backward(device_loss)
        self.ctx.synchronize()

    def enqueue_backward(mut self, device_loss: Bool) raises:
        """Queue backpropagation. Only a fully device-resident loss can reuse
        the host staging buffers before the backward pass finishes."""
        var d = self.plan.d
        var heads = self.plan.heads
        var hidden = self.plan.hidden
        var n = self.tokens
        var frames = self.frames
        var actions = self.actions
        var td = tile(d)
        var scale = 1 / sqrt(Float32(d // heads))
        self.mark(-1)
        if self.host_value:
            self.upload(H_DROWS, F_DROWS, n * d)
            self.upload(H_DPOOLED, F_DPOOLED, frames * d)
        self.mark(7)
        if actions > 0:
            if not device_loss:
                self.upload(H_DLOG, F_DLOG, actions)
            self.dense_backward(
                F_DAH,
                F_DLOG,
                F_AH,
                self.plan.output_w,
                self.plan.output_b,
                1,
                hidden,
                actions,
            )
            self.ctx.enqueue_function[k_gelu_bwd](
                self.fbuf[F_DZH],
                self.fbuf[F_DAH],
                self.fbuf[F_ZH],
                Int32(actions * hidden),
                grid_dim=grid(actions * hidden),
                block_dim=BLOCK,
            )
            self.dense_backward(
                F_DXCAT,
                F_DZH,
                F_XCAT,
                self.plan.hidden_w,
                self.plan.hidden_b,
                hidden,
                2 * d,
                actions,
            )
            self.ctx.enqueue_function[k_split](
                self.fbuf[F_DACT],
                self.fbuf[F_DXCAT],
                Int32(d),
                Int32(actions),
                grid_dim=grid(actions * d),
                block_dim=BLOCK,
            )
            comptime for TW in [1, 4, 8]:
                if td == TW:
                    self.ctx.enqueue_function[k_seg_sum[TW]](
                        self.fbuf[F_DPOOLED],
                        self.fbuf[F_DXCAT],
                        self.index(I_ASTART, frames),
                        self.index(I_ACOUNT, frames),
                        Int32(d),
                        Int32(frames),
                        Int32(2 * d),
                        Int32(d),
                        Int32(0),
                        Int32(1),
                        grid_dim=grid(frames * (d // TW)),
                        block_dim=BLOCK,
                    )
            if not self.embedding.stride:
                self.download(F_DACT, H_ACT, actions * d)
            if self.use_batched_slots():
                if self.slot_pairs > 0:
                    slots_gemm(
                        self.ctx,
                        self.fbuf[F_T],
                        self.fbuf[F_DACT],
                        self.transposes,
                        self.ints[0].create_sub_buffer[DType.int32](
                            self.slot_tgt_at, self.slot_pairs
                        ),
                        self.ints[0].create_sub_buffer[DType.int32](
                            self.slot_tile_meta_at, 3 * self.slot_mtiles
                        ),
                        d,
                        self.slot_mtiles,
                        True,
                    )
                    if self.slot_tok_unique > 0:
                        comptime for TW in [1, 4, 8]:
                            if td == TW:
                                self.ctx.enqueue_function[
                                    k_scatter_vec[TW, False]
                                ](
                                    self.fbuf[F_DROWS],
                                    self.fbuf[F_T],
                                    self.ints[0].create_sub_buffer[DType.int32](
                                        self.slot_tok_ptr_at,
                                        self.slot_tok_unique + 1,
                                    ),
                                    self.ints[0].create_sub_buffer[DType.int32](
                                        self.slot_tok_pair_at, self.slot_pairs
                                    ),
                                    self.ints[0].create_sub_buffer[DType.int32](
                                        self.slot_tok_row_at,
                                        self.slot_tok_unique,
                                    ),
                                    Int32(d),
                                    Int32(self.slot_tok_unique),
                                    grid_dim=grid(
                                        self.slot_tok_unique * (d // TW)
                                    ),
                                    block_dim=BLOCK,
                                )
                    slots_wgrad(
                        self.ctx,
                        self.grads,
                        self.fbuf[F_DACT],
                        self.fbuf[F_ROWS],
                        self.ints[0].create_sub_buffer[DType.int32](
                            self.slot_tgt_at, self.slot_pairs
                        ),
                        self.ints[0].create_sub_buffer[DType.int32](
                            self.slot_src_at, self.slot_pairs
                        ),
                        self.ints[0].create_sub_buffer[DType.int32](
                            self.slot_active_meta_at, 3 * self.slot_active
                        ),
                        d,
                        self.slot_active,
                    )
            else:
                for s in range(len(self.plan.slots)):
                    self.pairs_backward(s, F_DACT, F_DROWS, F_ROWS)
        self.mark(8)
        n = self.trunk_rows
        var drows = F_DROWS
        if n < self.tokens:
            self.reduce_rows[False](F_DH, F_DROWS)
            drows = F_DH
        else:
            self.ctx.enqueue_function[k_pool_bwd](
                self.fbuf[drows],
                self.fbuf[F_DPOOLED],
                self.index(I_TFRAME, n),
                self.index(I_TCOUNT, n),
                Int32(d),
                Int32(n),
                grid_dim=grid(n * d),
                block_dim=BLOCK,
            )
        self.norm_backward(
            F_G,
            drows,
            F_HATF,
            F_INVF,
            self.plan.norm_w,
            self.plan.norm_b,
            F_DROWS,
            False,
        )
        self.mark(11)
        for l in reversed(range(len(self.plan.layers))):
            var p = self.plan.layers[l].copy()
            var base = F_LAYER + l * L_COUNT
            var ff = self.plan.sizes[p[9]]
            # Feed-forward block: x = res + ff2(gelu(ff1(norm2(res)))).
            var fuse_gelu_bwd = self.packed(p[10])
            self.dense_backward(
                F_T1,
                F_G,
                base + L_ACT,
                p[10],
                p[11],
                d,
                ff,
                n,
                base + L_Z if fuse_gelu_bwd else -1,
                self.bf16_activation(p[8], p[10], n),
            )
            self.mark(9)
            if not fuse_gelu_bwd:
                self.ctx.enqueue_function[k_gelu_bwd](
                    self.fbuf[F_T1],
                    self.fbuf[F_T1],
                    self.fbuf[base + L_Z],
                    Int32(n * ff),
                    grid_dim=grid(n * ff),
                    block_dim=BLOCK,
                )
            self.mark(10)
            self.dense_backward(
                F_DH, F_T1, base + L_H2, p[8], p[9], ff, d, n,
                bf16_act=self.bf16_norm(),
            )
            self.mark(9)
            self.norm_backward(
                F_GR, F_DH, base + L_HAT2, base + L_INV2, p[6], p[7], F_G, True
            )
            # Attention block: res = x + out(attention(qkv(norm1(x)))).
            self.mark(11)
            self.dense_backward(F_DC, F_GR, base + L_CTX, p[4], p[5], d, d, n)
            self.mark(9)
            var head_w = d // heads
            var warp_attn = head_w == 16 or head_w == 32 or head_w == 64 or head_w == 128
            if warp_attn and n > 0:
                comptime for W in [16, 32, 64, 128]:
                    if head_w == W:
                        self.ctx.enqueue_function[k_attn_warp_bwd_dq[W]](
                            self.fbuf[F_DQKV],
                            self.fbuf[F_DS],
                            self.fbuf[base + L_PROBS],
                            self.fbuf[F_DC],
                            self.fbuf[base + L_CTX],
                            self.fbuf[base + L_QKV],
                            self.index(I_GROW, self.groups),
                            self.index(I_TSTART, n),
                            self.index(I_TCOUNT, n),
                            self.index(I_TPROB, n),
                            Int32(d),
                            Int32(heads),
                            Int32(self.groups),
                            scale,
                            grid_dim=(self.groups * 2 * heads + 15) // 16,
                            block_dim=128,
                        )
                        self.ctx.enqueue_function[k_attn_warp_bwd_dkv[W]](
                            self.fbuf[F_DQKV],
                            self.fbuf[F_DS],
                            self.fbuf[base + L_PROBS],
                            self.fbuf[F_DC],
                            self.fbuf[base + L_QKV],
                            self.index(I_GROW, self.groups),
                            self.index(I_TSTART, n),
                            self.index(I_TCOUNT, n),
                            self.index(I_TPROB, n),
                            Int32(d),
                            Int32(heads),
                            Int32(self.groups),
                            grid_dim=(self.groups * heads + 7) // 8,
                            block_dim=128,
                        )
            elif self.max_rows <= 4:
                var tp = tile(d // heads)
                comptime for TP in [1, 4, 8]:
                    if tp == TP:
                        self.ctx.enqueue_function[k_attn_tiny_bwd[TP]](
                            self.fbuf[F_DQKV],
                            self.fbuf[base + L_PROBS],
                            self.fbuf[F_DC],
                            self.fbuf[base + L_CTX],
                            self.fbuf[base + L_QKV],
                            self.index(I_FSTART, frames),
                            self.index(I_FCOUNT, frames),
                            self.index(I_TPROB, n),
                            Int32(d),
                            Int32(heads),
                            Int32(frames),
                            scale,
                            grid_dim=grid(frames * heads),
                            block_dim=BLOCK,
                        )
            elif self.max_rows <= 16:
                var tp = tile(d // heads)
                comptime for TP in [1, 4, 8]:
                    if tp == TP:
                        self.ctx.enqueue_function[k_attn_small_bwd_dq[TP]](
                            self.fbuf[F_DQKV],
                            self.fbuf[F_DS],
                            self.fbuf[base + L_PROBS],
                            self.fbuf[F_DC],
                            self.fbuf[base + L_CTX],
                            self.fbuf[base + L_QKV],
                            self.index(I_TSTART, n),
                            self.index(I_TCOUNT, n),
                            self.index(I_TPROB, n),
                            Int32(d),
                            Int32(heads),
                            Int32(n),
                            scale,
                            grid_dim=grid(n * heads),
                            block_dim=BLOCK,
                        )
                        self.ctx.enqueue_function[k_attn_small_bwd_dkv[TP]](
                            self.fbuf[F_DQKV],
                            self.fbuf[F_DS],
                            self.fbuf[base + L_PROBS],
                            self.fbuf[F_DC],
                            self.fbuf[base + L_QKV],
                            self.index(I_TSTART, n),
                            self.index(I_TCOUNT, n),
                            self.index(I_TPROB, n),
                            Int32(d),
                            Int32(heads),
                            Int32(n),
                            grid_dim=grid(n * heads),
                            block_dim=BLOCK,
                        )
            else:
                self.pack(base + L_QKV, 2)
                self.score_grads(
                    F_DS,
                    base + L_PROBS,
                    base + L_STAT,
                    F_DC,
                    base + L_CTX,
                    scale,
                )
                self.score_rows(F_DQKV, F_DS, base + L_QKV, 3 * d, d)
                self.score_columns(F_DQKV, F_DS, base + L_QKV, d, 3 * d)
                self.score_columns(F_DQKV, base + L_PROBS, F_DC, 2 * d, d)
            self.mark(12)
            self.dense_backward(
                F_DH, F_DQKV, base + L_H1, p[2], p[3], 3 * d, d, n,
                bf16_act=self.bf16_norm(),
            )
            self.mark(9)
            self.norm_backward(
                F_G, F_DH, base + L_HAT1, base + L_INV1, p[0], p[1], F_GR, True
            )
        self.mark(11)
        var input_grad = F_G
        if n < self.tokens:
            self.expand_rows[True](F_DH, F_G)
            input_grad = F_DH
            n = self.tokens
        if len(self.plan.links):
            var slots = len(self.plan.slots)
            # Group expansion can initialize both buffers in the same pass.
            if self.trunk_rows == self.tokens:
                self.ctx.enqueue_function[k_copy](
                    self.fbuf[F_DX0],
                    self.fbuf[input_grad],
                    Int32(n * d),
                    grid_dim=grid(n * d),
                    block_dim=BLOCK,
                )
            for k in range(len(self.plan.links)):
                self.pairs_backward(
                    slots + k // 2, input_grad, F_DX0, F_X0, k % 2 == 1
                )
            self.mark(15)
        var dx = F_DX0 if len(self.plan.links) else input_grad
        if self.embedding.stride:
            self.embedding.backward(
                self.ctx,
                self.grads,
                self.fbuf[dx],
                self.fbuf[F_DACT],
                self.fbuf[F_FEATURES],
                self.fbuf[F_SCRATCH],
                self.weights,
                d,
                n,
            )
        else:
            self.download(dx, H_X0, n * d)
        self.mark(13)
