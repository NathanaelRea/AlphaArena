from std.math import isfinite
from std.sys import argv
from alphaarena.data import Frame, Entities, Json
from alphaarena.model import Net, checkpoint_shape
from alphaarena.model.checkpoint import remove_temp, temp_checkpoint


def close(a: Float32, b: Float32, tolerance: Float32 = 0.00001) raises:
    if not isfinite(a) or not isfinite(b) or abs(a - b) > tolerance:
        raise Error(String(a, " differs from ", b))


def objective(mut net: Net, f: Frame) raises -> Float32:
    var p = net.predict(f)
    var logits = p[0].copy()
    return 0.7 * logits[0] - 0.4 * logits[1] + 0.3 * p[1]


def check_gradients(mut net: Net, f: Frame) raises:
    """Backward of `objective` against central finite differences at three elements of every
    parameter. The value normalization statistics are constants of the head, not weights."""
    net.backward(f, [Float32(0.7), -0.4], 0.3)
    var epsilon: Float32 = 0.001
    for i in range(len(net.params)):
        if net.params[i].name == "value_norm":
            continue
        var size = len(net.params[i].value)
        for j in [0, size // 2, size - 1]:
            var original = net.params[i].value[j]
            net.params[i].value[j] = original + epsilon
            net.refresh()
            var plus = objective(net, f)
            net.params[i].value[j] = original - epsilon
            net.refresh()
            var minus = objective(net, f)
            net.params[i].value[j] = original
            net.refresh()
            try:
                close((plus - minus) / (2 * epsilon), net.grads[i][j], 0.0004)
            except e:
                raise Error(String(net.params[i].name, "[", j, "]: ", e))


def test_gpu_workspace(schema: Json) raises:
    var config = Json.parse(
        '{"model":{"d_model":64,"n_heads":4,"n_layers":2,"head_hidden":128}}'
    )
    var cpu = Net(schema, config, "cpu")
    var gpu = Net(schema, config, "gpu")
    for count in [2, 33, 1, 13, 2]:
        var frame = Frame()
        var entities = Entities()
        for i in range(count):
            entities.ids.append(i % 2)
            entities.fields.append(Float32(i + 1))
            entities.fields.append(Float32(i % 2))
            entities.fields.append(Float32(i - 1))
            entities.fields.append(Float32(i % 2))
        frame.entities.append(entities^)
        for i in range(count):
            frame.action_type.append(i % 2)
            frame.action_id.append(i % 2)
            frame.action_slots.append(i if i % 2 == 0 else -1)
            frame.action_fields.append(Float32(i))
        var cpu_pred = cpu.predict(frame)
        var gpu_pred = gpu.predict(frame)
        var cpu_logits = cpu_pred[0].copy()
        var gpu_logits = gpu_pred[0].copy()
        var gradient = List[Float32]()
        for i in range(count):
            close(cpu_logits[i], gpu_logits[i])
            gradient.append(Float32(2 * (i % 2) - 1) / Float32(count))
        close(cpu_pred[1], gpu_pred[1])
        cpu.backward(frame, gradient, 0.125)
        gpu.backward(frame, gradient, 0.125)
        for i in range(len(cpu.grads)):
            for j in range(len(cpu.grads[i])):
                close(cpu.grads[i][j], gpu.grads[i][j], 0.00002)
        var cpu_norm = cpu.update(0.001, 1)
        var gpu_norm = gpu.update(0.001, 1)
        close(Float32(cpu_norm), Float32(gpu_norm), 0.00002)


def main() raises:
    var schema = Json.parse(
        '{"game":"test","name_lists":{"unit":["one","two"]},"entity_types":[{"name":"unit","names":"unit","fields":[{"name":"hp","kind":"float"},{"name":"color","kind":"cat","size":2},{"name":"friend","kind":"ref","target":"unit"},{"name":"hidden","kind":"bool","privileged":true}]}],"action_types":[{"name":"go","names":"unit","slots":[{"name":"target","target":"unit"}]},{"name":"stop"}],"action_fields":[{"name":"cost","kind":"float"}]}'
    )
    var cfg = Json.parse(
        '{"model":{"d_model":8,"n_heads":2,"n_layers":1,"ff_mult":2,"head_hidden":8,"cat_dim":4,"name_dim":5}}'
    )
    var net = Net(schema, cfg)
    var f = Frame()
    var e = Entities()
    e.ids = [0, 1]
    e.fields = [Float32(2), 1, 1, 1, 3, 0, 0, 0]
    f.entities.append(e^)
    f.action_id = [0, 0]
    f.action_type = [0, 1]
    f.action_slots = [1, -1]
    f.action_fields = [Float32(3), 1]

    var baseline = net.predict(f)
    var private_only = f.copy()
    private_only.entities[0].fields[3] = 0
    var changed = net.predict(private_only)
    var original_logits = baseline[0].copy()
    var changed_logits = changed[0].copy()
    for i in range(len(original_logits)):
        close(original_logits[i], changed_logits[i], 0)
    if baseline[1] == changed[1]:
        raise Error("Privileged fields did not affect value")

    check_gradients(net, f)
    # PopArt: renormalizing the value head keeps every prediction of the weights and of their
    # moving average, and gradients still match finite differences of the denormalized value.
    var shadow = Net(schema, cfg)
    for i in range(len(net.params)):
        shadow.params[i].value = net.ema[i].copy()
    shadow.refresh()
    var unscaled = net.predict(f)
    var shadow_before = shadow.predict(f)
    net.renormalize_value(0.3, 2.5)
    for i in range(len(net.params)):
        shadow.params[i].value = net.ema[i].copy()
    shadow.refresh()
    var after = net.predict(f)
    var shadow_after = shadow.predict(f)
    close(unscaled[1], after[1], 0.00001)
    close(shadow_before[1], shadow_after[1], 0.00001)
    var stats = net.value_stats()
    if abs(stats[0] - 0.3) > 1e-6 or abs(stats[1] - 2.5) > 1e-6 or stats[2] != 1:
        raise Error("value normalization statistics were not stored")
    net.zero_grad()
    check_gradients(net, f)

    var path = temp_checkpoint("/tmp/alphaarena-model-test.aa")
    net.save(path, Json(12))
    var loaded = Net(schema, cfg)
    var metadata = loaded.load(path, True)
    if metadata.i() != 12:
        raise Error("Checkpoint metadata did not round trip")
    close(objective(net, f), objective(loaded, f), 0)

    # A checkpoint carries its shape: a network for it can be built from a config of another
    # size, as model players do.
    var shaped = temp_checkpoint("/tmp/alphaarena-shape-test.aa")
    var saved = Json.obj()
    saved.set("config", cfg)
    net.save(shaped, saved)
    var other = Json.parse(
        '{"model":{"d_model":16,"n_heads":4,"n_layers":2,"ff_mult":4,"head_hidden":32,"cat_dim":8,"name_dim":3}}'
    )
    var rebuilt = Net(schema, checkpoint_shape(shaped, other))
    _ = rebuilt.load(shaped, False)
    close(objective(net, f), objective(rebuilt, f), 0)
    remove_temp(shaped)

    var grown = schema.copy()
    var attrs = grown["action_fields"]
    attrs.push(Json.parse('{"name":"bonus","kind":"float"}'))
    grown.set("action_fields", attrs)
    var expanded = Net(grown, cfg)
    _ = expanded.load(path, False)
    var rich = f.copy()
    rich.action_fields = [Float32(3), 123, 1, 456]
    close(objective(net, f), objective(expanded, rich), 0)

    var before = objective(net, f)
    if net.update(0.001, 1.0) <= 0:
        raise Error("Adam did not receive a gradient")
    net.update_ema(0.9)
    if objective(net, f) >= before:
        raise Error("Adam did not decrease the differentiable objective")
    remove_temp(path)
    if len(argv()) > 1 and argv()[1] == "--gpu":
        test_gpu_workspace(schema)
    print("Native model checks passed")
