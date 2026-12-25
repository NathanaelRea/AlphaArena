"""Direct device checks for the RDNA 4 forward, input-gradient and weight-gradient tiles."""
from std.sys import has_accelerator
from std.math import isfinite
from alphaarena.model.bf16 import fused_grad, pack_weights
from alphaarena.model.gpu import (
    DeviceContext,
    linear,
    k_norm_warp,
    weight_grad,
    segment_floats,
    limit_device_memory,
    bf16_supported,
)
from alphaarena.model import (
    Net,
    parity,
    parity_frames,
    PARITY_SCHEMA,
    frame_pointer,
    FramePointer,
)
from alphaarena.data import Json


def near(got: Float32, want: Float32) raises:
    if not isfinite(got) or abs(got - want) > 0.0002 + 0.00001 * abs(want):
        raise Error(String("BF16 result ", got, " expected ", want))


def check(ctx: DeviceContext, m: Int, n: Int, k: Int) raises:
    # Test Y = X @ W + bias + residual and dW = X.T @ dY. Nonuniform
    # values catch lane swaps, partial tiles and accidental FP32 fallback.
    var x = ctx.enqueue_create_buffer[DType.float32](m * k)
    var w = ctx.enqueue_create_buffer[DType.float32](k * n)
    var dy = ctx.enqueue_create_buffer[DType.float32](m * n)
    var y = ctx.enqueue_create_buffer[DType.float32](m * n)
    var dw = ctx.enqueue_create_buffer[DType.float32](k * n)
    var partial = ctx.enqueue_create_buffer[DType.float32](
        segment_floats(m, k * n)
    )
    var hx = ctx.enqueue_create_host_buffer[DType.float32](m * k)
    var hw = ctx.enqueue_create_host_buffer[DType.float32](k * n)
    var hy = ctx.enqueue_create_host_buffer[DType.float32](m * n)
    var hdy = ctx.enqueue_create_host_buffer[DType.float32](m * n)
    var hdw = ctx.enqueue_create_host_buffer[DType.float32](k * n)
    for i in range(m * k):
        hx.unsafe_ptr()[unsafe_offset=i] = (
            Float32((i * 31 + 1) % 127 - 63) / 127
        )
    for i in range(k * n):
        hw.unsafe_ptr()[unsafe_offset=i] = Float32((i * 5 + 11) % 89 - 48) / 93
    for i in range(m * n):
        hdy.unsafe_ptr()[unsafe_offset=i] = Float32((i * 7 + 5) % 97 - 47) / 113
    ctx.enqueue_copy(x, hx)
    ctx.enqueue_copy(w, hw)
    ctx.enqueue_copy(dy, hdy)
    dw.enqueue_fill(0.125)
    linear(ctx, y, x, w, w, dy, n, k, m, 3, True)
    if k % 64 == 0 and n % 64 == 0:
        var both = ctx.enqueue_create_buffer[DType.float32](k * n)
        pack_weights(ctx, both, w, k, n)
        var wt = both.create_sub_buffer[DType.float32](k * n // 2, k * n // 2)
        var packed = ctx.enqueue_create_buffer[DType.float32](m * n)
        var hp = ctx.enqueue_create_host_buffer[DType.float32](m * n)
        linear(ctx, packed, x, wt, w, dy, n, k, m, 3, True, True)
        ctx.enqueue_copy(hp, packed)
        ctx.enqueue_copy(hy, y)
        ctx.synchronize()
        for i in range(m * n):
            if (
                hp.unsafe_ptr()[unsafe_offset=i]
                != hy.unsafe_ptr()[unsafe_offset=i]
            ):
                raise Error("Packed tiles changed the BF16 product")
    if k % 128 == 0 and n % 128 == 0:
        var bias_parts = ctx.enqueue_create_buffer[DType.float32](
            ((m + 63) // 64) * max(n, k)
        )
        var db = ctx.enqueue_create_buffer[DType.float32](k)
        var hdb = ctx.enqueue_create_host_buffer[DType.float32](k)
        db.enqueue_fill(0.25)
        for _ in range(2):
            fused_grad(ctx, dw, db, partial, bias_parts, x, dy, k, n, m)
        ctx.enqueue_copy(hdb, db)
        ctx.synchronize()
        for i in range(k):
            var acc: Float32 = 0
            for h in range(m):
                acc += hx.unsafe_ptr()[unsafe_offset=h * k + i]
            near(hdb.unsafe_ptr()[unsafe_offset=i], 0.25 + 2 * acc)
        if m > 32:
            # Model the FF1 -> FF2 path and compare both consumers of the
            # post-GELU activation to the original FP32 tape, element for element.
            var act = ctx.enqueue_create_buffer[DType.float32](m * n)
            var pre = ctx.enqueue_create_buffer[DType.float32](m * n)
            var result = ctx.enqueue_create_buffer[DType.float32](m * k)
            var hout = ctx.enqueue_create_host_buffer[DType.float32](m * k)
            var ref_out = ctx.enqueue_create_host_buffer[DType.float32](m * k)
            var ref_dw = ctx.enqueue_create_host_buffer[DType.float32](k * n)
            var tiles = ctx.enqueue_create_buffer[DType.float32](k * n)
            pack_weights(ctx, tiles, w, k, n)
            var wt = tiles.create_sub_buffer[DType.float32](k * n // 2, k * n // 2)
            var grad = ctx.enqueue_create_buffer[DType.float32](k * n)
            var h = ctx.enqueue_create_buffer[DType.float32](m * k)
            var db1 = ctx.enqueue_create_buffer[DType.float32](n)
            db1.enqueue_fill(0)
            var ref_dw1 = ctx.enqueue_create_host_buffer[DType.float32](k * n)
            var hdw1 = ctx.enqueue_create_host_buffer[DType.float32](k * n)
            for narrow in [False, True]:
                # Compare the full norm -> FF1 -> FF2 chain to the FP32
                # tapes. Non-specialized normalization widths keep FP32.
                var bf16_norm = narrow and (k == 128 or k == 256 or k == 512)
                if k == 128 or k == 256 or k == 512:
                    comptime for E in [4, 8, 16]:
                        comptime for N in [False, True]:
                            if k == E * 32 and bf16_norm == N:
                                ctx.enqueue_function[k_norm_warp[E, False, N]](
                                    h, h, h, x, w, w, Int32(m),
                                    grid_dim=(m + 3) // 4, block_dim=128,
                                )
                else:
                    ctx.enqueue_copy(h, x)
                # FF1 keeps its pre-activation on training passes only.
                var mode = 4 if m <= 128 else 5
                linear(
                    ctx, act, h, wt, w, pre, n, k, m, mode, True, True,
                    narrow, bf16_norm,
                )
                linear(ctx, result, act, tiles, w, x, k, n, m, 3, True, True, narrow)
                grad.enqueue_fill(0)
                fused_grad(
                    ctx, grad, db, partial, bias_parts, x, act, k, n, m, narrow
                )
                if narrow:
                    ctx.enqueue_copy(hout, result)
                    ctx.enqueue_copy(hdw, grad)
                else:
                    ctx.enqueue_copy(ref_out, result)
                    ctx.enqueue_copy(ref_dw, grad)
                grad.enqueue_fill(0)
                fused_grad(
                    ctx, grad, db1, partial, bias_parts, dy, h, n, k, m, bf16_norm
                )
                if narrow:
                    ctx.enqueue_copy(hdw1, grad)
                else:
                    ctx.enqueue_copy(ref_dw1, grad)
            ctx.synchronize()
            for i in range(m * k):
                if (
                    hout.unsafe_ptr()[unsafe_offset=i]
                    != ref_out.unsafe_ptr()[unsafe_offset=i]
                ):
                    raise Error("BF16 activation changed FF2 output")
            for i in range(k * n):
                if (
                    hdw.unsafe_ptr()[unsafe_offset=i]
                    != ref_dw.unsafe_ptr()[unsafe_offset=i]
                ):
                    raise Error("BF16 activation changed FF2 weight gradient")
                if (
                    hdw1.unsafe_ptr()[unsafe_offset=i]
                    != ref_dw1.unsafe_ptr()[unsafe_offset=i]
                ):
                    raise Error("BF16 normalization changed FF1 weight gradient")
    else:
        for _ in range(2):
            weight_grad(ctx, dw, partial, x, dy, k, n, m, True)
    ctx.enqueue_copy(hy, y)
    ctx.enqueue_copy(hdw, dw)
    ctx.synchronize()
    for i in range(m):
        for j in range(n):
            var acc: Float32 = 0
            for h in range(k):
                acc += Float32(
                    BFloat16(hx.unsafe_ptr()[unsafe_offset=i * k + h])
                ) * Float32(BFloat16(hw.unsafe_ptr()[unsafe_offset=h * n + j]))
            near(
                hy.unsafe_ptr()[unsafe_offset=i * n + j],
                acc
                + hw.unsafe_ptr()[unsafe_offset=j]
                + hdy.unsafe_ptr()[unsafe_offset=i * n + j],
            )
    for i in range(k):
        for j in range(n):
            var acc: Float32 = 0
            for h in range(m):
                acc += Float32(
                    BFloat16(hx.unsafe_ptr()[unsafe_offset=h * k + i])
                ) * Float32(BFloat16(hdy.unsafe_ptr()[unsafe_offset=h * n + j]))
            near(hdw.unsafe_ptr()[unsafe_offset=i * n + j], 0.125 + 2 * acc)


def main() raises:
    comptime if has_accelerator() and bf16_supported():
        limit_device_memory(1024)
        var ctx = DeviceContext(0)
        check(ctx, 1, 32, 32)
        check(ctx, 129, 96, 64)
        check(ctx, 2051, 32, 64)
        check(ctx, 1, 128, 128)
        check(ctx, 63, 128, 256)
        check(ctx, 129, 256, 128)
        check(ctx, 443, 128, 128)
        # Every specialized weight-gradient stride, including short last
        # tiles in either half of the final 32-row segment.
        check(ctx, 3085, 256, 256)
        check(ctx, 131, 256, 768)
        check(ctx, 153, 1024, 256)
        check(ctx, 129, 256, 1024)
        check(ctx, 127, 512, 256)
        check(ctx, 33, 128, 512)
        var schema = Json.parse(PARITY_SCHEMA)
        for shape in [(64, 4), (20, 4), (128, 4), (256, 4), (128, 1)]:
            var d = shape[0]
            var cfg = Json.parse(
                String(
                    '{"model":{"bf16":true,"d_model":',
                    d,
                    ',"n_heads":',
                    shape[1],
                    ',"n_layers":2,"head_hidden":64}}',
                )
            )
            var cpu = Net(schema, cfg, "cpu")
            var gpu = Net(schema, cfg, "gpu")
            if not gpu.gpu.value().bf16:
                raise Error("model.bf16 was not applied")
            var frames = parity_frames([13, 1, 37, 9, 4, 1, 2, 3, 5, 6, 7, 8])
            var result = parity(cpu, gpu, frames, 3)
            print(
                "model width",
                d,
                "max errors",
                result.output_error,
                result.gradient_error,
            )
            var tol = 0.00002 if d == 20 else 0.02
            if (
                not isfinite(result.output_error)
                or not isfinite(result.gradient_error)
                or result.output_error > tol
                or result.gradient_error > tol
                or not result.repeatable
            ):
                raise Error("mixed-precision network parity failed")
            if d == 64:
                # Adam must update both cached orientations. Compare a device
                # step with a fresh packing from the downloaded master weights.
                gpu.zero_device_grads()
                if (
                    not gpu.begin_device_optimizer()
                    or gpu.update(0.001, 1) <= 0
                ):
                    raise Error("BF16 device optimizer did not step")
                gpu.end_device_optimizer()
                var inputs: List[FramePointer] = [
                    frame_pointer(frames[0]),
                    frame_pointer(frames[1]),
                ]
                var actual = gpu.forward_batch(inputs, False, 1)
                gpu.refresh()
                var expected = gpu.forward_batch(inputs, False, 1)
                for i in range(len(inputs)):
                    if (
                        actual.logits[i] != expected.logits[i]
                        or actual.values[i] != expected.values[i]
                    ):
                        raise Error("stale packed matrix after Adam")
        print("BF16 device checks passed")
    else:
        print("BF16 device checks require gfx1200 or gfx1201")
