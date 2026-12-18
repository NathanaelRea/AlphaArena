from std.testing import assert_equal, assert_true
from alphaarena.config import load_config
from alphaarena.data import Json
from alphaarena.eval.compare import compare
from alphaarena.eval.play import (
    Player,
    play_one,
    play_many,
    seed_split,
    seeds_arg,
    summarize,
)
from alphaarena.eval.sprt import sprt
from alphaarena.loop.plateau import analyze
from alphaarena.sim import Sim


def main() raises:
    var ones = List[Float64](length=100, fill=1.0)
    var zeros = List[Float64](length=100, fill=0.0)
    assert_equal(sprt(ones, zeros, 0.03).verdict, "H1")
    assert_equal(sprt(zeros, ones, 0.03).verdict, "H0")
    assert_equal(sprt(ones, ones, 0.03).verdict, "undecided")
    assert_equal(seed_split("test"), "test")
    var cfg = load_config(
        "configs/toy_mp.toml", ["sprt.batch=2", "sprt.max_games=4"]
    )
    var seeds = seeds_arg(cfg, "4")
    var sim = Sim(cfg, 1)
    var player = Player("random", sim.schema, cfg)
    var opponent = Optional[Player](Player("reference", sim.schema, cfg))
    var rows = List[Json]()
    for seed in seeds:
        rows.append(
            play_one(
                sim,
                player,
                opponent,
                seed,
                cfg.path("settings.eval"),
                -1,
                100,
                record_actions=True,
            )
        )
    assert_equal(rows[1]["seat"].i(), 1)
    assert_equal(rows[2]["players"].i(), 3)
    assert_true(len(rows[0]["actions"]) > 0)
    assert_equal(summarize(rows)["games"].i(), 4)
    var latency = player.latency()
    assert_equal(latency["latency_batch"].i(), 1)
    assert_true(latency["latency_samples"].i() > 0)
    assert_true(latency["latency_ms"].f() >= 0.0)
    assert_true(latency["p95_ms"].f() >= 0.0)
    assert_equal(player.parameters().kind(), "null")
    assert_equal(
        Player("random", sim.schema, cfg).latency()["latency_ms"].kind(),
        "null",
    )
    assert_true(summarize(rows)["scalars"].has("points"))
    assert_true(summarize(rows)["mean_steps"].f() > 0.0)
    var concurrent = Sim(cfg, 3)
    var concurrent_rows = play_many(
        concurrent,
        player,
        opponent,
        seeds,
        cfg.path("settings.eval"),
        -1,
        100,
        record_actions=True,
    )
    assert_equal(len(concurrent_rows), len(rows))
    for i in range(len(rows)):
        assert_equal(concurrent_rows[i].dump(), rows[i].dump())
    var summary = compare(
        cfg,
        "random",
        cfg,
        "random",
        seeds,
        cfg.path("settings.eval"),
        "reference",
        -1,
        "",
        100,
    )
    assert_equal(summary["verdict"].s(), "undecided")
    assert_equal(summary.path("result.n").i(), 4)
    var records = List[Json]()
    records.append(
        Json.parse(
            '{"version":10,"score":0.4,"games":100,"score_ci95":[0.399,0.401]}'
        )
    )
    records.append(
        Json.parse(
            '{"version":20,"score":0.4,"games":100,"score_ci95":[0.399,0.401]}'
        )
    )
    assert_equal(analyze(records, 0.01, 10)["status"].s(), "plateau")
