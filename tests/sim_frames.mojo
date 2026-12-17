from alphaarena.data import Json
from alphaarena.frames import decode_frame, encode_frame, word
from alphaarena.sim import Sim
from std.testing import assert_equal, assert_true


def rejects(schema: Json, data: List[UInt8]) raises:
    var rejected = False
    try:
        var offset = 0
        _ = decode_frame(schema, data, offset)
    except:
        rejected = True
    assert_true(rejected)


def golden(module: String, settings: Json, expected: List[Int]) raises:
    var cfg = Json.parse(
        String('{"simulator":{"kind":"mojo","module":"', module, '"}}')
    )
    var sim = Sim(cfg, 1)
    sim.reset(0, 123, settings)
    var frame = sim.frame(0)
    var encoded = List[UInt8]()
    encode_frame(sim.schema, frame, encoded)
    assert_equal(len(encoded), len(expected) * 4)
    var offset = 0
    for value in expected:
        assert_equal(Int(Int32(word(encoded, offset))), value)
    var truncated = List[UInt8]()
    for byte in encoded:
        rejects(sim.schema, truncated)
        truncated.append(byte)
    var corrupted = encoded.copy()
    corrupted[0] = 0
    rejects(sim.schema, corrupted)
    corrupted = encoded.copy()
    corrupted[8] = 0
    rejects(sim.schema, corrupted)
    corrupted = encoded.copy()
    corrupted[12] = 255
    rejects(sim.schema, corrupted)
    corrupted = encoded.copy()
    corrupted[20] = 255
    rejects(sim.schema, corrupted)


def main() raises:
    # Protocol words from the original games at seed 123 with fixed settings.
    golden(
        "toy",
        Json.parse('{"difficulty":1}'),
        [
            826687809,
            308,
            3,
            8,
            0,
            1,
            4,
            2,
            0,
            1106247680,
            0,
            1077936128,
            1065353216,
            1065353216,
            1091567616,
            2,
            0,
            1,
            0,
            1073741824,
            1091567616,
            1065353216,
            1082130432,
            1065353216,
            1084227584,
            1065353216,
            1082130432,
            1,
            0,
            1100480512,
            1077936128,
            -1082130432,
            1092616192,
            1097859072,
            1086324736,
            -1082130432,
            1082130432,
            1,
            1,
            1,
            1,
            1,
            1,
            1,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            1,
            1,
            0,
            1,
            1,
            2,
            -1,
            3,
            0,
            3,
            1,
            -1,
            -1,
            1091567616,
            1091567616,
            1082130432,
            1082130432,
            0,
            1082130432,
            1082130432,
            0,
        ],
    )
    golden(
        "toy_mp",
        Json.parse('{"players":3}'),
        [
            826687809,
            432,
            4,
            11,
            0,
            1,
            3,
            2,
            0,
            0,
            1065353216,
            1088421888,
            1077936128,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            1082130432,
            1065353216,
            1088421888,
            0,
            1065353216,
            1077936128,
            0,
            1065353216,
            0,
            1073741824,
            0,
            1090519040,
            0,
            0,
            1073741824,
            0,
            1073741824,
            0,
            1073741824,
            0,
            1090519040,
            0,
            0,
            0,
            1073741824,
            0,
            1,
            1065353216,
            1065353216,
            0,
            1077936128,
            1091567616,
            1065353216,
            0,
            0,
            1,
            1,
            1,
            1,
            1,
            1,
            1,
            1,
            2,
            0,
            0,
            1,
            1,
            2,
            2,
            0,
            0,
            2,
            2,
            0,
            0,
            -1,
            1,
            -1,
            0,
            1,
            0,
            2,
            0,
            1,
            0,
            2,
            1,
            1,
            1,
            2,
            1,
            1,
            1,
            2,
            -1,
            -1,
            1065353216,
            1091567616,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
        ],
    )
