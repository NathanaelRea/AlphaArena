"""Opponent mixtures, curriculum stages, the opponent pool (provenance, resume) and the panel and league proxies."""
from std.testing import assert_equal, assert_true
from alphaarena.config import load_config
from alphaarena.curriculum import mix_at, uses_kind, checkpoint_key
from alphaarena.data import Json, Rng, now, exists, mkdir, write_text, read_text
from alphaarena.sim import Sim
from alphaarena.eval.panel import panel_exploitability, panel_forgetting
from alphaarena.eval.league import (
    expand_players,
    worst_pairing,
    run_forgetting,
    opponent_mixtures,
)
from alphaarena.train.actor import (
    assign_seats,
    Table,
    CURRENT,
    SNAPSHOT,
    REFERENCE,
    RANDOM,
    FROZEN,
)
from alphaarena.train.pool import Pool, frozen_label, pool_slot
from alphaarena.train.rollout import Batch, Trajectory


def close(
    actual: Float64,
    expected: Float64,
    label: String,
    tolerance: Float64 = 1e-9,
) raises:
    if abs(actual - expected) > tolerance:
        raise Error(String(label, " expected ", expected, " got ", actual))


def rejected(overrides: List[String], message: String) raises:
    try:
        _ = load_config("configs/toy_mp.toml", overrides)
    except e:
        assert_true(message in String(e), String(e))
        return
    raise Error("accepted " + overrides[0])


def test_curriculum() raises:
    var cfg = load_config(
        "configs/toy_mp.toml",
        [
            'selfplay.curriculum=[{"from":2,"current":0,"snapshot":0,"reference":1,"settings":{"players":2}},{"from":10,"ramp":4,"current":1,"reference":0,"random":1}]'
        ],
    )
    var sp = cfg["selfplay"]
    var base = mix_at(sp, 1)
    assert_equal(base["stage"].i(), -1)
    close(base["mix"]["current"].f(), 0.5, "base current")
    close(base["mix"]["snapshot"].f(), 0.25, "base snapshot")
    assert_equal(len(base["settings"]), 0)
    var first = mix_at(sp, 9)
    assert_equal(first["stage"].i(), 0)
    close(first["mix"]["reference"].f(), 1, "stage reference")
    close(first["mix"]["current"].f(), 0, "stage current")
    assert_equal(first["settings"]["players"].i(), 2)
    # A ramp moves linearly from the previous stage. A weight left out keeps the base value.
    var ramp = mix_at(sp, 11)
    close(ramp["mix"]["current"].f(), 0.25, "ramp current")
    close(ramp["mix"]["reference"].f(), 0.75, "ramp reference")
    close(ramp["mix"]["random"].f(), 0.25, "ramp random")
    close(ramp["mix"]["snapshot"].f(), 0.0625, "ramp snapshot")
    var done = mix_at(sp, 40)
    close(done["mix"]["snapshot"].f(), 0.25, "inherited snapshot")
    close(done["mix"]["random"].f(), 1, "final random")
    assert_equal(len(done["settings"]), 0)
    assert_true(uses_kind(sp, "random"))
    assert_true(not uses_kind(sp, "frozen"))
    assert_equal(checkpoint_key("runs/a/checkpoints/latest.aa"), "runs/a")
    assert_equal(checkpoint_key("runs/a/"), "runs/a")
    rejected(["selfplay.frozen=1"], "needs selfplay.frozen_paths")
    rejected(["selfplay.random=-1"], "nonnegative")
    rejected(["selfplay.snapshot_sampling=best"], "snapshot_sampling")
    rejected(['selfplay.curriculum=[{"from":3},{"from":3}]'], "increasing from")
    rejected(
        ['selfplay.curriculum=[{"from":0,"bots":1}]'], "unknown config key"
    )
    rejected(
        [
            'selfplay.curriculum=[{"from":0,"current":0,"snapshot":0,"reference":0}]'
        ],
        "positive sum",
    )
    # The evaluation panel is held out from the frozen training opponents.
    rejected(
        [
            'selfplay.frozen_paths=["runs/a/"]',
            'eval.opponents=["random","runs/a/checkpoints/latest.aa"]',
        ],
        "eval.opponents must not contain",
    )


def test_seats() raises:
    var mix = Json.parse(
        '{"current":1,"snapshot":1,"reference":1,"random":1,"frozen":2}'
    )
    var rng = Rng(7)
    var counts = List[Int](length=5, fill=0)
    for _ in range(4000):
        var seats = assign_seats(4, mix, rng, FROZEN)
        var current = 0
        for kind in seats:
            counts[kind] += 1
            current += Int(kind == CURRENT)
        assert_true(current >= 1, "one seat is always the current policy")
    # Other seats: current 1, reference 1, random 1, and snapshot + frozen = 3 on the job's frozen opponent.
    assert_equal(counts[SNAPSHOT], 0)
    close(Float64(counts[FROZEN]) / 12000.0, 0.5, "frozen share", 0.02)
    close(Float64(counts[RANDOM]) / 12000.0, 1.0 / 6.0, "random share", 0.02)
    close(
        Float64(counts[REFERENCE]) / 12000.0, 1.0 / 6.0, "reference share", 0.02
    )
    for _ in range(200):
        for kind in assign_seats(3, mix, rng, -1):
            assert_true(kind != SNAPSHOT and kind != FROZEN, "no checkpoint")
    var cfg = load_config("configs/toy_mp.toml", [])
    var job = Json.parse(
        '{"snapshot":"x.aa","opponent":{"kind":4,"slot":2,"id":"frozen:a"},"mix":{"current":1,"snapshot":0,"reference":0,"random":0,"frozen":1},"settings":{"players":2}}'
    )
    var table = Table(cfg, job)
    assert_equal(table.past, FROZEN)
    assert_equal(pool_slot(table.tag | (1 << FROZEN)), 2)
    assert_equal(table.settings["players"].i(), 2)
    # A job from an older learner: the config's weights and a snapshot without a slot.
    var old = Table(cfg, Json.parse('{"snapshot":"x.aa"}'))
    assert_equal(old.past, SNAPSHOT)
    assert_equal(pool_slot(old.tag | 3), -1)
    close(old.mix["reference"].f(), 0.25, "config mix")
    assert_equal(Table(cfg, Json.parse('{"snapshot":""}')).past, -1)


def met(slot: Int, kind: Int, seat: Int, score: Float64) -> Trajectory:
    var t = Trajectory(seat, 2, 0, Json.obj())
    t.score = score
    t.opponents = (1 << kind) | ((slot + 1) << 8)
    return t^


def test_pool() raises:
    var root = String("/tmp/alphaarena-selfplay-test-", Int(now() * 1000000))
    var first = root + "/a"
    var frozen = root + "/other/checkpoints/v000007.aa"
    mkdir(first + "/checkpoints")
    mkdir(root + "/other/checkpoints")
    write_text(first + "/checkpoints/latest.aa", "weights")
    write_text(frozen, "frozen")
    var cfg = load_config(
        "configs/toy_mp.toml",
        [
            "selfplay.pool_size=2",
            "selfplay.snapshot_every=2",
            "selfplay.frozen=0.5",
            String('selfplay.frozen_paths=["', frozen, '"]'),
            "selfplay.snapshot_sampling=hard",
            "selfplay.snapshot_power=4",
        ],
    )
    var schema = Sim(cfg, 1).schema.copy()
    var pool = Pool(cfg, schema, first, "", Json.obj())
    assert_equal(frozen_label(frozen), "other-v000007")
    assert_equal(frozen_label("runs/b/"), "b-latest")
    assert_equal(len(pool.members), 1)
    assert_equal(read_text(first + "/pool/frozen/other-v000007.aa"), "frozen")
    assert_true(pool.capture(0, 0))
    assert_true(not pool.capture(1, 10), "between snapshots")
    assert_true(not pool.capture(0, 0), "already captured")
    assert_true(pool.capture(2, 20))
    for v in [0, 2]:
        write_text(
            pool.members[pool.find(String("v00000", v), "snapshot")][
                "file"
            ].s(),
            String("v", v),
        )
    assert_equal(pool.list_versions().dump(), "[0,2]")
    # Results against members 0 (frozen, the policy wins) and 2 (snapshot v2, the policy loses).
    var batch = Batch()
    for i in range(40):
        batch.trajectories.append(met(0, FROZEN, i % 2, 1.0))
        batch.trajectories.append(met(2, SNAPSHOT, i % 2, 0.0))
    batch.trajectories.append(met(-1, REFERENCE, 0, 1.0))
    var stats = Json.obj()
    pool.observe(batch, stats)
    assert_equal(stats["score_by_seat"]["seat 0 of 2"]["n"].i(), 41)
    assert_equal(stats["score_by_seat"]["seat 1 of 2"]["n"].i(), 40)
    assert_equal(stats["score_by_member"]["frozen:other-v000007"]["n"].i(), 40)
    close(stats["score_by_member"]["snapshot:v000002"]["score"].f(), 0, "lost")
    close(stats["forgetting"].f(), 0, "no forgetting yet")
    # Hard sampling: the snapshot weight goes to the member the policy has not beaten.
    var mix = Json.parse('{"snapshot":1,"frozen":0}')
    var hard = 0
    for choice in pool.assign(3, 200, mix):
        assert_equal(choice["kind"].i(), SNAPSHOT)
        hard += Int(choice["id"].s() == "snapshot:v000002")
    assert_true(hard > 180, String("hard sampling chose ", hard, " of 200"))
    mix = Json.parse('{"snapshot":0,"frozen":1}')
    var only = pool.assign(3, 4, mix)
    assert_equal(len(only), 4)
    assert_equal(only[0]["id"].s(), "frozen:other-v000007")
    assert_equal(only[0]["slot"].i(), 0)
    assert_equal(only[0]["path"].s(), first + "/pool/frozen/other-v000007.aa")
    assert_equal(
        len(pool.assign(3, 4, Json.parse('{"snapshot":0,"frozen":0}'))), 0
    )
    # The policy then starts losing to the frozen member: forgetting is the fall from its peak edge.
    batch = Batch()
    for i in range(128):
        batch.trajectories.append(met(0, FROZEN, i % 2, 0.0))
    pool.observe(batch, stats)
    # 168 games into a 128-game average, most of the early wins have faded.
    var fall = stats["forgetting"].f()
    assert_true(fall > 0.7 and fall < 1.0, String("forgetting ", fall))
    pool.write_index()
    var index = Json.parse(read_text(first + "/pool/index.json"))
    assert_equal(len(index["members"]), 3)
    var row = index["members"][0]
    assert_equal(row["kind"].s(), "frozen")
    assert_equal(row["source"].s(), frozen)
    assert_equal(row["games"].i(), 168)
    close(row["peak"].f(), 0.5, "peak edge")
    close(row["edge"].f(), row["score"].f() - 0.5, "edge")
    close(row["forgetting"].f(), fall, "member forgetting")
    assert_equal(index["members"][2]["version"].i(), 2)
    assert_equal(index["members"][2]["env_steps"].i(), 20)
    assert_equal(index["members"][2]["origin"].s(), first)
    # Resume into another run directory: files are linked, results and provenance carried over.
    var metadata = Json.obj()
    metadata.set("pool", pool.list_versions())
    metadata.set("pool_members", pool.rows())
    var second = root + "/b"
    # The frozen source changing later must not change the member.
    write_text(frozen + ".new", "changed")
    var resumed = Pool(
        cfg, schema, second, first + "/checkpoints/latest.aa", metadata
    )
    assert_equal(len(resumed.members), 3)
    assert_equal(read_text(second + "/pool/v000002.aa"), "v2")
    var kept = resumed.members[resumed.find("v000002", "snapshot")].copy()
    assert_equal(kept["games"].i(), 40)
    assert_equal(kept["origin"].s(), first)
    assert_equal(kept["source"].s(), first + "/pool/v000002.aa")
    assert_equal(kept["file"].s(), second + "/pool/v000002.aa")
    var ice = resumed.members[resumed.find("other-v000007", "frozen")].copy()
    assert_equal(ice["games"].i(), 168)
    assert_equal(read_text(ice["file"].s()), "frozen")
    # A third snapshot evicts the oldest and its file, never the frozen member.
    # A job in flight over that capture (train.overlap) was assigned the slots of before it.
    var assigned = List[Json]()
    for i in range(len(resumed.members)):
        var choice = Json.obj()
        choice.set("slot", Json(i))
        choice.set(
            "id",
            Json(
                resumed.members[i]["kind"].s()
                + ":"
                + resumed.members[i]["id"].s()
            ),
        )
        assigned.append(choice^)
    # Restoring the pool keeps every slot in its original order, including
    # the frozen member that was present before the first snapshot.
    assert_equal(assigned[0]["id"].s(), "frozen:other-v000007")
    assert_equal(assigned[1]["id"].s(), "snapshot:v000000")
    assert_equal(assigned[2]["id"].s(), "snapshot:v000002")
    var flight = Batch()
    flight.trajectories.append(met(1, SNAPSHOT, 0, 1.0))
    flight.trajectories.append(met(2, SNAPSHOT, 1, 1.0))
    flight.trajectories.append(met(0, FROZEN, 0, 1.0))
    flight.trajectories.append(met(-1, RANDOM, 0, 1.0))
    assert_true(resumed.capture(4, 40))
    resumed.rebase(flight, assigned)
    # The evicted member keeps its kind, the remaining snapshot moves
    # down one slot and the frozen member stays in place.
    assert_equal(pool_slot(flight.trajectories[0].opponents), -1)
    assert_equal(flight.trajectories[0].opponents, 1 << SNAPSHOT)
    assert_equal(
        pool_slot(flight.trajectories[1].opponents),
        resumed.find("v000002", "snapshot"),
    )
    assert_equal(
        pool_slot(flight.trajectories[2].opponents),
        resumed.find("other-v000007", "frozen"),
    )
    assert_equal(flight.trajectories[2].opponents & 255, 1 << FROZEN)
    assert_equal(flight.trajectories[3].opponents, 1 << RANDOM)
    var before = resumed.members[resumed.find("v000002", "snapshot")][
        "games"
    ].i()
    var seen = Json.obj()
    resumed.observe(flight, seen)
    assert_equal(
        resumed.members[resumed.find("v000002", "snapshot")]["games"].i(),
        before + 1,
    )
    assert_equal(
        resumed.members[resumed.find("v000004", "snapshot")]["games"].i(), 0
    )
    assert_equal(len(seen["score_by_member"]), 2)
    assert_equal(resumed.list_versions().dump(), "[2,4]")
    assert_true(not exists(second + "/pool/v000000.aa"))
    assert_true(
        exists(first + "/pool/v000000.aa"), "the source run keeps its pool"
    )
    assert_true(resumed.find("other-v000007", "frozen") >= 0)
    # A checkpoint from before members were recorded still restores its versions.
    var legacy = Json.obj()
    legacy.set("pool", pool.list_versions())
    var plain = Pool(
        cfg, schema, first, first + "/checkpoints/latest.aa", legacy
    )
    assert_equal(plain.list_versions().dump(), "[0,2]")
    assert_equal(plain.members[0]["games"].i(), 0)
    # League players from a pool directory.
    var expanded = expand_players([first + "/pool", "random"], 0)
    assert_equal(len(expanded[0]), 3)
    assert_equal(expanded[1][1], "a/pool/v2")
    assert_equal(expanded[0][1], first + "/pool/v000002.aa")


def test_panel() raises:
    var per = Json.parse(
        '{"reference":{"score":0.2,"fair_share":0.3333333333333333,"by_seat":{"seat 0 of 3":{"score":0.5},"seat 1 of 3":{"score":0.1},"seat 2 of 3":{"score":0.0}}},"random":{"score":0.6,"fair_share":0.3333333333333333,"by_seat":{"seat 0 of 3":{"score":0.6}}}}'
    )
    var worst = panel_exploitability(per)
    assert_equal(worst["opponent"].s(), "reference")
    close(worst["gap"].f(), 1.0 / 3.0 - 0.2, "panel gap")
    assert_equal(worst["seat"].s(), "reference seat 2 of 3")
    close(worst["seat_gap"].f(), 1.0 / 3.0, "seat gap")
    var earlier = List[Json]()
    earlier.append(
        Json.parse(
            '{"version":5,"by_opponent":{"reference":{"score":0.45},"random":{"score":0.5}}}'
        )
    )
    earlier.append(
        Json.parse('{"version":10,"by_opponent":{"reference":{"score":0.3}}}')
    )
    var forgot = panel_forgetting(earlier, per)
    close(forgot["max"].f(), 0.25, "panel forgetting")
    assert_equal(forgot["by_opponent"]["reference"]["best_version"].i(), 5)
    close(forgot["by_opponent"]["random"]["drop"].f(), 0, "no drop")
    assert_equal(len(panel_exploitability(Json.obj())), 0)


def test_league() raises:
    # Players: run/v1, run/v9, reference. v9 beats v1 but lost what v1 knew against the reference bot.
    var labels: List[String] = ["run/v1", "run/v9", "reference"]
    var descriptions = List[Json]()
    descriptions.append(
        Json.parse(
            '{"player":"model","version":1,"spec":"run/checkpoints/v000001.aa"}'
        )
    )
    descriptions.append(
        Json.parse(
            '{"player":"model","version":9,"spec":"run/checkpoints/v000009.aa"}'
        )
    )
    descriptions.append(Json.parse('{"player":"reference","spec":"reference"}'))
    var counts: List[Int] = [0, 10, 10, 10, 0, 10, 10, 10, 0]
    var points: List[Float64] = [0.0, 2.0, 6.0, 8.0, 0.0, 1.0, 4.0, 9.0, 0.0]
    var worst = worst_pairing(points, counts, labels, 1)
    assert_equal(worst["worst_opponent"].s(), "reference")
    close(worst["score"].f(), 0.1, "worst pairing")
    var forgot = run_forgetting(points, counts, labels, descriptions)
    assert_equal(len(forgot), 1)
    assert_equal(forgot[0]["latest"].s(), "run/v9")
    assert_equal(forgot[0]["earlier"].s(), "run/v1")
    assert_equal(forgot[0]["opponent"].s(), "reference")
    close(forgot[0]["drop"].f(), 0.5, "league forgetting")
    var mixtures = opponent_mixtures(points, counts, labels, descriptions, 1.0)
    assert_equal(len(mixtures), 2)
    assert_equal(mixtures[1]["candidate"].s(), "run/v9")
    var opponents = mixtures[1]["opponents"]
    # v9 scores 0.8 against v1 and 0.1 against the reference bot: weights 0.2 and 0.9.
    close(opponents[0]["weight"].f(), 0.2 / 1.1, "mixture v1")
    close(opponents[1]["weight"].f(), 0.9 / 1.1, "mixture reference")
    assert_equal(opponents[1]["spec"].s(), "reference")
    var flat = opponent_mixtures(points, counts, labels, descriptions, 0.0)
    close(flat[0]["opponents"][0]["weight"].f(), 0.5, "uniform mixture")


def main() raises:
    test_curriculum()
    test_seats()
    test_pool()
    test_panel()
    test_league()
    print("selfplay tests passed")
