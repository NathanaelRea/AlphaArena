"""PPO reward and exploration options (#13): win-only and sparse rewards, potential shaping,
cut bootstrapping, entropy schedules and recipe manifests, on toy fixtures."""
from std.math import isfinite, sqrt
from alphaarena.data import Frame, Entities, Json
from alphaarena.config import defaults, override_config
from alphaarena.features import recipe_manifest
from alphaarena.train.actor import Worker
from alphaarena.train.learner import prepare, entropy_coef_at, normalize_values
from alphaarena.model import Net
from alphaarena.train.rollout import Step, Batch, Trajectory, Reward, gae


def close(
    actual: Float64, expected: Float64, label: String, tolerance: Float64 = 1e-9
) raises:
    if not isfinite(actual) or abs(actual - expected) > tolerance:
        raise Error(String(label, " expected ", expected, " got ", actual))


def item(value: Float64 = 0) -> Step:
    return Step(Frame(), 0, 0, value, 0, 0, 0, 0)


def frame_hp(hp: Float32) -> Frame:
    var frame = Frame()
    var player = Entities()
    player.ids = [0]
    player.fields = [hp]
    frame.entities.append(player^)
    return frame^


def schema() raises -> Json:
    return Json.parse(
        '{"entity_types":[{"name":"player","fields":[{"name":"hp","kind":"float"}]}],"outcome":{"scalars":[{"name":"cards"}]}}'
    )


def test_win_only_and_sparse() raises:
    var cfg = Json.parse(
        '{"reward":{"win":1,"loss":-1,"win_only":true,"shaping":[]}}'
    )
    var reward = Reward(schema(), cfg)
    close(reward.outcome(0.75), -1, "partial score is a loss when win_only")
    close(reward.outcome(1), 1, "full score is a win")
    var shared = Reward(schema(), Json.parse('{"reward":{"win":1,"loss":-1}}'))
    close(shared.outcome(0.75), 0.5, "default keeps the shared score")
    var traj = Trajectory(0, 1, 7, Json())
    traj.scalars = [Float32(30)]
    traj.score = 1
    traj.steps = [item(), item(), item(), item()]
    reward.apply(traj, 1)
    for i in range(3):
        close(traj.steps[i].reward, 0, "sparse reward before the end")
    close(traj.steps[3].reward, 1, "sparse terminal win")


def test_potential_alias() raises:
    var delta = Reward(
        schema(),
        Json.parse(
            '{"reward":{"win":0,"loss":0,"shaping":[{"field":"player.hp","weight":0.1}]}}'
        ),
    )
    var potential = Reward(
        schema(),
        Json.parse(
            '{"reward":{"win":0,"loss":0,"shaping":[{"field":"player.hp","weight":0.1,"kind":"potential"}]}}'
        ),
    )
    var a = Trajectory(0, 1, 1, Json())
    a.scalars = [Float32(0)]
    a.steps = [item(), item(), item()]
    a.steps[0].frame = frame_hp(5)
    a.steps[1].frame = frame_hp(3)
    a.steps[2].frame = frame_hp(4)
    var b = a.copy()
    delta.apply(a, 0.9)
    potential.apply(b, 0.9)
    var total = Float64(0)
    for i in range(3):
        close(a.steps[i].reward, b.steps[i].reward, "potential == delta")
        total += 0.9 ** Float64(i) * b.steps[i].reward
    close(total, -0.5, "potential shaping telescopes to -Phi(s0)")


def test_cut_bootstrap() raises:
    var reward = Reward(
        schema(),
        Json.parse(
            '{"reward":{"win":1,"loss":0,"shaping":[{"field":"player.hp","weight":0.1},{"scalar":"cards","weight":1}]}}'
        ),
    )
    var traj = Trajectory(0, 1, 3, Json())
    traj.scalars = [Float32(0)]
    traj.score = 1
    traj.truncated = True
    traj.bootstrap = 0.7
    traj.steps = [item(), item(), item()]
    traj.steps[0].frame = frame_hp(2)
    traj.steps[1].frame = frame_hp(2)
    traj.steps[2].frame = frame_hp(6)
    reward.apply(traj, 0.9)
    # No outcome for a cut game; the last potential is assumed unchanged.
    close(traj.steps[2].reward, 0.1 * (0.9 * 6 - 6), "cut game has no outcome")
    close(traj.steps[1].reward, 0.1 * (0.9 * 6 - 2), "shaping before the cut")
    var batch = Batch()
    batch.trajectories.append(traj^)
    batch.steps = 3
    batch.trajectories[0].steps[0].frame = frame_hp(0)
    batch.trajectories[0].steps[1].frame = frame_hp(0)
    batch.trajectories[0].steps[2].frame = frame_hp(0)
    var tc = Json.parse(
        '{"gamma":0.9,"gae_lambda":1.0,"segment_steps":0,"max_staleness":2}'
    )
    var stats = Json.obj()
    _ = prepare(batch, reward, 0, tc, stats)
    ref steps = batch.trajectories[0].steps
    close(steps[2].target, 0.9 * 0.7, "last target bootstraps")
    close(steps[0].target, 0.9**3 * 0.7, "bootstrap discounts back")
    close(stats["bootstrapped_trajectories"].f(), 1, "bootstrap counted")
    close(stats["episode_steps_mean"].f(), 3, "episode length")


def test_segment_cut() raises:
    var steps = List[Step]()
    for v in [Float64(0.1), 0.2, 0.3, 0.4]:
        steps.append(item(v))
    steps[3].reward = 1
    gae(steps, 1, 1, 2)
    # A segment boundary after step 1 resets the trace but keeps V(s2) for TD.
    close(
        steps[1].advantage, 0.3 - 0.2, "segment cut bootstraps from next value"
    )
    close(steps[0].advantage, 0.2 - 0.1 + 0.1, "trace inside segment")
    close(steps[3].advantage, 1 - 0.4, "terminal step")


def test_entropy_schedules() raises:
    var tc = Json.parse(
        '{"entropy_coef":0.02,"entropy_coef_final":0.005,"entropy_decay_start":10,"entropy_decay_end":20,"entropy_schedule":"linear"}'
    )
    close(entropy_coef_at(tc, 10), 0.02, "before decay")
    close(entropy_coef_at(tc, 15), 0.0125, "linear midpoint")
    close(entropy_coef_at(tc, 25), 0.005, "after decay")
    tc.set("entropy_schedule", Json("cosine"))
    close(entropy_coef_at(tc, 15), 0.0125, "cosine midpoint", 1e-12)
    close(
        entropy_coef_at(tc, 12),
        0.005 + 0.015 * 0.5 * (1 + 0.8090169943749475),
        "cosine early",
        1e-12,
    )
    tc.set("entropy_schedule", Json("exponential"))
    close(
        entropy_coef_at(tc, 15), sqrt(0.02 * 0.005), "geometric midpoint", 1e-12
    )
    for bad in [
        String("train.entropy_schedule=step"),
        String("train.truncation=keep"),
        String("history.length=0"),
    ]:
        var failed = False
        try:
            _ = override_config(defaults(), [bad])
        except:
            failed = True
        if not failed:
            raise Error("expected config error for " + bad)
    var failed = False
    try:
        _ = override_config(
            defaults(),
            [
                "train.entropy_schedule=exponential",
                "train.entropy_coef_final=0",
                "train.entropy_decay_end=5",
            ],
        )
    except:
        failed = True
    if not failed:
        raise Error("exponential schedule to zero must be rejected")


def test_value_norm() raises:
    """Value normalization (`train.value_norm`): the first batch sets the value statistics, later
    batches move them 10% of the way, and the standard deviation never falls below 0.05."""
    var net = Net(
        Json.parse(
            '{"game":"test","name_lists":{},"entity_types":[{"name":"player","fields":[{"name":"hp","kind":"float"}]}],"action_types":[{"name":"go"}],"action_fields":[]}'
        ),
        Json.parse(
            '{"model":{"d_model":8,"n_heads":2,"n_layers":1,"head_hidden":8,"cat_dim":4}}'
        ),
    )
    var batch = Batch()
    var traj = Trajectory(0, 1, 0, Json.obj())
    for target in [Float64(0), 1, 1, 0]:
        var step = item()
        step.target = target
        traj.steps.append(step^)
    batch.trajectories.append(traj^)
    var indices: List[Tuple[Int, Int]] = [(0, 0), (0, 1), (0, 2), (0, 3)]
    var stats = Json.obj()
    var std = normalize_values(net, batch, indices, stats)
    close(net.value_stats()[0], 0.5, "first mean", 1e-6)
    close(std, 0.5, "first std", 1e-6)
    for i in range(4):
        batch.trajectories[0].steps[i].target = 2
    std = normalize_values(net, batch, indices, stats)
    close(net.value_stats()[0], 0.65, "second mean", 1e-6)
    # second moment 0.9 * (0.25 + 0.25) + 0.1 * 4 = 0.85, minus 0.65 squared
    close(std, sqrt(0.85 - 0.65 * 0.65), "second std", 1e-6)
    close(net.value_stats()[2], 2, "update count", 0)
    for i in range(4):
        batch.trajectories[0].steps[i].target = 0.65
    for _ in range(200):
        std = normalize_values(net, batch, indices, stats)
    close(std, 0.05, "std floor", 1e-6)


def test_recipe_manifest() raises:
    var control = defaults()
    var arm = override_config(
        control, ["train.gamma=1.0", "reward.win_only=true"]
    )
    var manifest = recipe_manifest(arm, control)
    if len(manifest["changed"]) != 2:
        raise Error("expected two changed knobs: " + manifest["changed"].dump())
    if not manifest["unchanged"].contains("train.gae_lambda"):
        raise Error("unchanged controls must be listed")
    if not manifest["knobs"]["train.gamma"]["changed"].b():
        raise Error("gamma change not flagged")


def collect(truncation: String) raises -> Batch:
    var cfg = override_config(
        defaults(),
        [
            "simulator.module=toy",
            "train.envs_per_actor=4",
            "train.max_game_steps=2",
            "train.truncation=" + truncation,
            "model.d_model=16",
            "model.n_heads=2",
            "model.n_layers=1",
            "model.head_hidden=16",
            "history.enabled=true",
        ],
    )
    var worker = Worker(cfg)
    var path = String("target/tests/ppo_recipes_", truncation, ".aa")
    var meta = Json.obj()
    meta.set("version", Json(0))
    worker.policy.save(path, meta)
    var job = Json.parse(
        '{"version":0,"snapshot":"","start":1000,"target":24,"stride":1}'
    )
    job.set("weights", Json(path))
    return worker.collect(job)


def test_toy_truncation() raises:
    var kept = collect("bootstrap")
    if kept.bootstrapped == 0 or kept.truncated != 0 or kept.discarded != 0:
        raise Error("bootstrap mode must keep cut toy games")
    var cut = 0
    for t in kept.trajectories:
        if t.truncated:
            cut += 1
            if len(t.steps) == 0 or not isfinite(t.bootstrap):
                raise Error("cut trajectory needs steps and a finite value")
            if len(t.steps[0].frame.entities) != 4:
                raise Error("history entity missing from toy training frame")
    if cut == 0:
        raise Error("no truncated trajectories kept")
    # With every toy game cut after two decisions, discard mode keeps nothing and stops.
    var stopped = False
    try:
        _ = collect("discard")
    except e:
        stopped = "too many discarded games" in String(e)
    if not stopped:
        raise Error("discard mode must drop cut toy games")


def main() raises:
    test_win_only_and_sparse()
    test_potential_alias()
    test_cut_bootstrap()
    test_segment_cut()
    test_entropy_schedules()
    test_value_norm()
    test_recipe_manifest()
    test_toy_truncation()
    print("PPO recipe option checks passed")
