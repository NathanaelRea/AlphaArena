from alphaarena.data import Json
from alphaarena.frames import encode_frame
from alphaarena.sim import Sim
from alphaarena.sim.batch import Batch
from alphaarena.sim.server import serve
from std.sys import argv
from std.testing import assert_equal, assert_true


def same_frame(mut native: Sim, mut remote: Sim, env: Int) raises:
    var expected = List[UInt8]()
    var actual = List[UInt8]()
    encode_frame(native.schema, native.frame(env), expected)
    encode_frame(remote.schema, remote.frame(env), actual)
    assert_true(expected == actual)


def compare(mut native: Sim, mut remote: Sim) raises:
    assert_equal(native.schema.dump(), remote.schema.dump())
    native.reset(0, 123, Json.obj())
    remote.reset(0, 123, Json.obj())
    same_frame(native, remote, 0)
    var native_handle = native.snapshot(0)
    var remote_handle = remote.snapshot(0)
    native.restore(1, native_handle)
    remote.restore(1, remote_handle)
    native.release(native_handle)
    remote.release(remote_handle)
    for _ in range(500):
        same_frame(native, remote, 1)
        var action = native.reference(1)
        assert_equal(remote.reference(1), action)
        var local_result = native.step(1, action)
        var remote_result = remote.step(1, action)
        assert_equal(local_result.done, remote_result.done)
        assert_equal(local_result.status, remote_result.status)
        assert_true(
            local_result.scores == remote_result.scores
            and local_result.scalars == remote_result.scalars
        )
        if local_result.done:
            same_frame(native, remote, 1)
            var invalid = remote.step(0, -1)
            assert_true(
                invalid.done and invalid.status == -1 and invalid.error != ""
            )
            return
    raise Error("Reference game did not finish")


def compare_batch(cfg: Json) raises:
    var scalar = Sim(cfg, 96)
    var parallel_cfg = cfg.copy()
    var simulator = cfg["simulator"]
    simulator.set("options", Json.parse('{"threads":2}'))
    parallel_cfg.set("simulator", simulator)
    var vector = Sim(parallel_cfg, 96)
    var batch = Batch(vector, 96)
    var seeds = List[UInt64]()
    for row in range(len(batch.ids)):
        var env = len(batch.ids) - 1 - row
        batch.ids[row] = Int32(env)
        seeds.append(UInt64(env + 99))
        scalar.reset(env, env + 99, Json.obj())
    batch.reset(vector, batch.ids, seeds, Json.obj())
    for turn in range(6):
        batch.observe(vector)
        batch.reference(vector)
        for row in range(len(batch.ids)):
            var env = Int(batch.ids[row])
            var expected_bytes = List[UInt8]()
            var actual_bytes = List[UInt8]()
            encode_frame(scalar.schema, scalar.frame(env), expected_bytes)
            encode_frame(vector.schema, batch.frame(row), actual_bytes)
            assert_true(expected_bytes == actual_bytes)
            assert_equal(scalar.reference(env), Int(batch.actions[row]))
        batch.step(vector)
        for row in range(len(batch.ids)):
            var env = Int(batch.ids[row])
            var expected = scalar.step(env, Int(batch.actions[row]))
            assert_equal(expected.done, batch.outcomes.done[row] != 0)
            assert_equal(expected.status, Int(batch.outcomes.status[row]))
            for seat in range(len(expected.scores)):
                assert_equal(
                    expected.scores[seat],
                    batch.outcomes.scores[row * len(expected.scores) + seat],
                )
            for field in range(len(expected.scalars)):
                assert_equal(
                    expected.scalars[field],
                    batch.outcomes.scalars[row * len(expected.scalars) + field],
                )
            if expected.done:
                scalar.reset(env, env + turn + 201, Json.obj())
                batch.reset(
                    vector, [Int32(env)], [UInt64(env + turn + 201)], Json.obj()
                )


def main() raises:
    var toy_cfg = Json.parse('{"simulator":{"kind":"mojo","module":"toy"}}')
    if len(argv()) == 2 and String(argv()[1]) == "--serve":
        serve(toy_cfg, "", True, False)
        return
    if len(argv()) == 3 and String(argv()[1]) == "--serve-socket":
        serve(toy_cfg, String(argv()[2]), False, True)
        return
    var native_cfg = Json.parse(
        '{"simulator":{"kind":"capi","library":"target/release/libaa_deckbuilder.so"}}'
    )
    compare_batch(native_cfg)
    var native = Sim(native_cfg, 2)
    var pipe = Sim(
        Json.parse(
            '{"simulator":{"kind":"pipe","command":["target/release/deckbuilder-server","--stdio"]}}'
        ),
        2,
    )
    compare(native, pipe)
    var socket = Sim(
        Json.parse(
            '{"simulator":{"kind":"socket","command":["target/release/deckbuilder-server","--socket","{socket}"]}}'
        ),
        2,
    )
    compare(native, socket)
    var toy = Sim(toy_cfg, 2)
    var pipe_cfg = Json.obj()
    var sim_cfg = Json.obj()
    var command = Json.array()
    command.push(Json(String(argv()[0])))
    command.push(Json(String("--serve")))
    sim_cfg.set("kind", Json(String("pipe")))
    sim_cfg.set("command", command)
    pipe_cfg.set("simulator", sim_cfg)
    var toy_pipe = Sim(pipe_cfg, 2)
    compare(toy, toy_pipe)
    var socket_cfg = Json.obj()
    command = Json.array()
    command.push(Json(String(argv()[0])))
    command.push(Json(String("--serve-socket")))
    command.push(Json(String("{socket}")))
    sim_cfg.set("kind", Json(String("socket")))
    sim_cfg.set("command", command)
    socket_cfg.set("simulator", sim_cfg)
    var toy_socket = Sim(socket_cfg, 2)
    compare(toy, toy_socket)
