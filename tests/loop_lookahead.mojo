from std.testing import assert_equal, assert_true
from alphaarena.config import load_config, override_config
from alphaarena.data import Json
from alphaarena.frames import frame_to_json
from alphaarena.loop.report import continuation_end, make_continuation
from alphaarena.sim import Sim


def main() raises:
    var cfg = load_config(
        "configs/toy.toml",
        ["hints.lookahead.policy=first", "hints.lookahead.max_steps=0"],
    )
    var sim = Sim(cfg, 1)
    var settings = cfg.path("settings.eval")
    sim.reset(0, 0, settings)
    var frame = sim.frame(0)
    var snapshot = sim.snapshot(0)
    var shallow = make_continuation(cfg, sim.schema)
    assert_true(shallow[0].__bool__())
    var shallow_result = continuation_end(sim, shallow[0].value(), frame, 0)
    assert_true(shallow_result[0].__bool__())
    var shallow_end = frame_to_json(
        sim.schema, shallow_result[0].value()
    ).dump()

    var deeper_cfg = override_config(
        cfg, ["hints.lookahead.max_steps=1", "hints.lookahead.stop_after=[]"]
    )
    var deeper = make_continuation(deeper_cfg, sim.schema)
    sim.restore(0, snapshot)
    var deeper_result = continuation_end(sim, deeper[0].value(), frame, 0)
    assert_true(deeper_result[0].__bool__() or deeper_result[1].__bool__())
    if deeper_result[0]:
        assert_true(
            frame_to_json(sim.schema, deeper_result[0].value()).dump()
            != shallow_end
        )

    var stop_cfg = override_config(
        deeper_cfg, ['hints.lookahead.stop_after=["end_turn"]']
    )
    var stopper = make_continuation(stop_cfg, sim.schema)
    var end_turn = -1
    for i in range(len(frame.action_type)):
        if frame.action_type[i] == 0:
            end_turn = i
    assert_true(end_turn >= 0)
    sim.restore(0, snapshot)
    var stopped = continuation_end(sim, stopper[0].value(), frame, end_turn)
    sim.restore(0, snapshot)
    _ = sim.step(0, end_turn)
    assert_equal(
        frame_to_json(sim.schema, stopped[0].value()).dump(),
        frame_to_json(sim.schema, sim.frame(0)).dump(),
    )
    sim.release(snapshot)

    var fallback_cfg = override_config(
        cfg,
        [
            "hints.lookahead.policy=action_types",
            "hints.lookahead.action_types=[]",
            "hints.lookahead.max_steps=1",
        ],
    )
    var fallback = make_continuation(fallback_cfg, sim.schema)
    assert_true(fallback[1]["fallback"].b())
    assert_equal(fallback[1].path("continuation.policy").s(), "first")

    var multi_cfg = load_config(
        "configs/toy_mp.toml", ["hints.lookahead.others=stop"]
    )
    var multi = Sim(multi_cfg, 1)
    multi.reset(0, 0, multi_cfg.path("settings.eval"))
    var market_frame = multi.frame(0)
    var pass_action = -1
    for i in range(len(market_frame.action_type)):
        if market_frame.action_type[i] == 2:
            pass_action = i
    assert_true(pass_action >= 0)
    var no_opponent_steps = make_continuation(multi_cfg, multi.schema)
    var seat_passed = continuation_end(
        multi, no_opponent_steps[0].value(), market_frame, pass_action
    )
    assert_true(not seat_passed[0] and not seat_passed[1])
