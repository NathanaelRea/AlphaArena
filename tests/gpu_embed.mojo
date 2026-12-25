"""Batched embeddings, categorical projections and privileged gate pooling."""
from std.sys import has_accelerator
from std.math import isfinite
from alphaarena.data import Json
from alphaarena.model import PARITY_SCHEMA, Net, parity, parity_frames
from alphaarena.model.gpu import limit_device_memory, bf16_supported


def check(
    schema: Json,
    gpu_value: Bool,
    mixed: Bool,
    active: Bool,
    cat: Int = 16,
    group: Bool = False,
    width: Int = 64,
) raises:
    var plain = Json.parse(
        String(
            '{"model":{"d_model":',
            width,
            ',"n_heads":4,"n_layers":2,"ff_mult":2,"head_hidden":64,"cat_dim":',
            cat,
            "}}",
        )
    )
    if group:
        var settings = plain["model"]
        settings.set("token_group", Json("unit.hp"))
        plain.set("model", settings)
    var cfg = plain.copy()
    var model = cfg["model"]
    model.set("gpu_embeddings", Json(True))
    model.set("gpu_value", Json(gpu_value))
    model.set("bf16", Json(mixed))
    model.set("pool_value", Json(True))
    cfg.set("model", model)
    var cpu = Net(schema, plain, "cpu")
    var gpu = Net(schema, cfg, "gpu")
    if (gpu.gpu.value().embedding.stride > 0) != active:
        raise Error("unexpected embedding dispatch")
    var batches: List[List[Int]] = [[0, 7, 14], [129, 1, 37, 63, 4, 0, 12]]
    for counts in batches:
        var frames = parity_frames(counts)
        if group:
            for i in range(len(frames)):
                ref units = frames[i].entities[0]
                for j in range(len(units.ids)):
                    # Several disjoint sets, interspersed with ungrouped rows.
                    units.fields[j * 5] = Float32(j % 4)
        var result = parity(cpu, gpu, frames, 2)
        if group and gpu.gpu.value().trunk_rows >= gpu.gpu.value().tokens:
            raise Error("Expected a shorter transformer sequence")
        print(
            "embed",
            active,
            "value",
            gpu_value,
            "bf16",
            mixed,
            "errors",
            result.output_error,
            result.gradient_error,
        )
        var tol: Float64 = 0.015 if mixed else 0.00004
        if (
            not isfinite(result.output_error)
            or not isfinite(result.gradient_error)
            or result.output_error > tol
            or result.gradient_error > tol
            or not result.repeatable
        ):
            raise Error("GPU embedding mismatch")


def main() raises:
    # The numeric schema keeps the two private columns while replacing the
    # reference to an unprojected CPU token with a normalized scalar.
    var schema = Json.parse(
        String(PARITY_SCHEMA).replace(
            '"ally","kind":"ref","target":"unit"', '"ally","kind":"float"'
        )
    )
    var cfg = Json.parse(
        '{"model":{"d_model":32,"n_heads":2,"n_layers":1,"head_hidden":32}}'
    )
    var fast = Json.parse(
        '{"model":{"d_model":32,"n_heads":2,"n_layers":1,"head_hidden":32,"pool_value":true}}'
    )
    var frames = parity_frames([1, 2, 4, 11, 35])
    var cpu = Net(schema, cfg, "cpu")
    var pooled = Net(schema, fast, "cpu")
    for frame in frames:
        var a = cpu.forward_cpu(frame, True)
        var b = pooled.forward_cpu(frame, True)
        if (
            not isfinite(b.outputs()[1])
            or abs(a.outputs()[1] - b.outputs()[1]) > 0.00001
        ):
            raise Error("pooled value differs")
        var g = List[Float32](length=len(frame.action_id), fill=0.001)
        cpu.propagate(a^, g, 0.1)
        pooled.propagate(b^, g, 0.1)
    for p in range(len(cpu.grads)):
        for j in range(len(cpu.grads[p])):
            if (
                not isfinite(pooled.grads[p][j])
                or abs(cpu.grads[p][j] - pooled.grads[p][j]) > 0.00002
            ):
                raise Error("pooled gradient differs")
    var grouped_cfg = fast.copy()
    var options = grouped_cfg["model"]
    options.set("token_group", Json("unit.hp"))
    grouped_cfg.set("model", options)
    var grouped = Net(schema, grouped_cfg, "cpu")
    var units = parity_frames([6])
    for i in range(6):
        units[0].entities[0].fields[i * 5] = Float32([2, 0, 2, 6, 6, 0][i])
    var ids = List[Int]()
    if grouped.token_groups(units[0], ids, 3) != 5 or ids != [
        3,
        4,
        3,
        5,
        5,
        6,
        7,
    ]:
        raise Error("Bad per-frame token grouping")
    var logits = grouped.predict(units[0])
    for i in range(6):
        units[0].entities[0].fields[i * 5] = Float32([1, 0, 1, 2, 2, 0][i])
    if grouped.predict(units[0]) != logits:
        raise Error("Arbitrary group numbers have changed the prediction")
    for bad in [-1.0, 1.25, 7.0]:
        units[0].entities[0].fields[0] = Float32(bad)
        try:
            _ = grouped.predict(units[0])
        except:
            continue
        raise Error("Accepted bad token group")
    for key in [
        "unit.hidden",
        "unit.ally",
        "unit.friend",
        "unit.missing",
        "actions.cost",
    ]:
        options.set("token_group", Json(key))
        grouped_cfg.set("model", options)
        try:
            _ = Net(schema, grouped_cfg, "cpu")
        except:
            continue
        raise Error("Unsafe token grouping: " + key)
    print("Pooled critic and token grouping checks passed")
    comptime if has_accelerator():
        limit_device_memory(1024)
        check(schema, False, False, True)
        check(schema, True, False, True, width=20)
        check(schema, True, False, True, group=True, width=20)
        check(schema, True, False, True)
        check(schema, True, False, True, 8)
        check(schema, True, False, True, 4)
        check(Json.parse(PARITY_SCHEMA), True, False, False)
        check(schema, True, False, True, 16, True)
        check(schema, False, False, True, 4, True)
        comptime if bf16_supported():
            check(schema, True, True, True, 16, True)
            check(schema, True, True, True)
        print("Embedding device checks passed")
