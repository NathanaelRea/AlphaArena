from alphaarena.data import Json
from alphaarena.frames import (
    encode_frame,
    decode_frame,
    frame_from_json,
    validate_frame,
)
from alphaarena.sim import Sim
from std.testing import assert_equal, assert_true


def roundtrip(
    mut sim: Sim, env: Int, done: Bool, players: Int
) raises -> List[UInt8]:
    var frame = sim.frame(env)
    validate_frame(sim.schema, frame, done, players)
    var binary = List[UInt8]()
    encode_frame(sim.schema, frame, binary)
    var offset = 0
    var decoded = decode_frame(sim.schema, binary, offset)
    assert_equal(offset, len(binary))
    var output = List[UInt8]()
    encode_frame(sim.schema, decoded, output)
    assert_true(binary == output)
    var json_frame = frame_from_json(sim.schema, sim.encode_json(env))
    output.clear()
    encode_frame(sim.schema, json_frame, output)
    assert_true(binary == output)
    return binary^


def game(module: String, settings: Json, players: Int) raises:
    var cfg = Json.obj()
    var simulator = Json.obj()
    simulator.set("kind", Json(String("mojo")))
    simulator.set("module", Json(module))
    cfg.set("simulator", simulator)
    var sim = Sim(cfg, 2)
    sim.reset(0, 123, settings)
    var first = roundtrip(sim, 0, False, players)
    var snapshot = sim.snapshot(0)
    sim.restore(1, snapshot)
    sim.release(snapshot)
    assert_true(first == roundtrip(sim, 1, False, players))
    for _ in range(100):
        var choice = sim.reference(0)
        assert_equal(choice, sim.reference(1))
        var one = sim.step(0, choice)
        var two = sim.step(1, choice)
        assert_equal(one.done, two.done)
        assert_true(one.scores == two.scores and one.scalars == two.scalars)
        assert_true(
            roundtrip(sim, 0, one.done, players)
            == roundtrip(sim, 1, two.done, players)
        )
        if one.done:
            var result = sim.step(1, -1)
            assert_equal(result.status, -1)
            assert_true(result.done and result.error != "")
            return
    raise Error("Reference game never finished")


def main() raises:
    game("toy", Json.obj(), 1)
    game("toy_mp", Json.parse('{"players":2}'), 2)
    game("toy_mp", Json.parse('{"players":4}'), 4)
