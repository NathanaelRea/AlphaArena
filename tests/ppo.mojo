from std.math import exp, log, isfinite
from alphaarena.data import Frame, Entities, Json, Rng
from alphaarena.model import Net
from alphaarena.train.learner import (
    objective,
    prepare,
    entropy_coef_at,
    update,
    Loss,
)
from alphaarena.train.rollout import (
    Step,
    Batch,
    Trajectory,
    Reward,
    gae,
    log_probs,
    sample,
)


def close(
    actual: Float64, expected: Float64, label: String, tolerance: Float64 = 1e-8
) raises:
    if not isfinite(actual) or abs(actual - expected) > tolerance:
        raise Error(String(label, " expected ", expected, " got ", actual))


def item(value: Float64 = 0, reward: Float64 = 0, version: Int = 0) -> Step:
    return Step(Frame(), 0, 0, value, version, reward, 0, 0)


def total(loss: Loss) -> Float64:
    return (loss.policy + 0.43 * loss.value - 0.19 * loss.entropy) / 3


def test_objective() raises:
    var logits: List[Float32] = [Float32(0.7), -0.4, 0.2]
    var lp = log_probs(logits)
    var step = item()
    step.target = -0.3
    for advantage in [Float64(-0.8), 0.8]:
        for ratio in [Float64(0.5), 0.9, 1.1, 1.8]:
            step.advantage = advantage
            step.logp = lp[0] - log(ratio)
            var loss = objective(step, logits, 0.21, 0.2, 0.19, 0.43, 3)
            var clipped = min(1.2, max(0.8, ratio))
            close(
                loss.policy,
                -min(ratio * advantage, clipped * advantage),
                "clipped surrogate",
            )
            close(loss.clipped, Float64(ratio != clipped), "clip indicator")
            close(loss.kl, ratio - 1 - log(ratio), "approximate KL")
            for i in range(len(logits)):
                var hi = logits.copy()
                var lo = logits.copy()
                hi[i] += 0.001
                lo[i] -= 0.001
                var p = total(objective(step, hi, 0.21, 0.2, 0.19, 0.43, 3))
                var m = total(objective(step, lo, 0.21, 0.2, 0.19, 0.43, 3))
                close(
                    Float64(loss.d_logits[i]),
                    (p - m) / Float64(hi[i] - lo[i]),
                    "logit gradient",
                    1e-6,
                )
            var vp = total(objective(step, logits, 0.211, 0.2, 0.19, 0.43, 3))
            var vm = total(objective(step, logits, 0.209, 0.2, 0.19, 0.43, 3))
            close(Float64(loss.d_value), (vp - vm) / 0.002, "value gradient")
    step.advantage = 0
    step.logp = -1000
    var huge = objective(step, logits, 0.21, 0.2, 0, 0.43, 3)
    close(huge.policy, 0, "zero advantage with overflowing ratio")
    for g in huge.d_logits:
        close(Float64(g), 0, "zero-advantage gradient")


def test_distribution() raises:
    var lp = log_probs([Float32(-3e30), -3e30])
    close(lp[0], -log(Float64(2)), "extreme equal logit")
    close(lp[1], lp[0], "equal probabilities")
    var rng = Rng(27)
    var count = 0
    for _ in range(4000):
        count += sample(lp, rng)
    close(Float64(count) / 4000, 0.5, "sampling at large common offset", 0.035)
    var singleton = log_probs([Float32(1e20)])
    close(singleton[0], 0, "singleton log probability")


def test_gae() raises:
    var original = List[Step]()
    for i in range(5):
        original.append(
            item(0.11 * Float64(i) - 0.31, 0.15 - Float64(i % 3) * 0.29)
        )
    var empty = List[Step]()
    gae(empty, 0.9, 0.8, 2, 1)
    for gamma in [Float64(0), 1, 0.83]:
        for lam in [Float64(0), 1, 0.61]:
            for segment in [0, 2, 3]:
                var steps = original.copy()
                gae(steps, gamma, lam, segment, -0.47)
                for start in range(len(steps)):
                    var end = len(steps)
                    if segment > 0:
                        end = min(end, (start // segment + 1) * segment)
                    var estimate: Float64 = 0
                    var reward: Float64 = 0
                    var discount: Float64 = 1
                    var weight: Float64 = 1
                    for j in range(start, end):
                        reward += discount * steps[j].reward
                        discount *= gamma
                        var next_value = (
                            steps[j + 1].value if j + 1 < len(steps) else -0.47
                        )
                        var partial = reward + discount * next_value
                        estimate += (
                            weight * partial * (1 if j + 1 == end else 1 - lam)
                        )
                        weight *= lam
                    close(
                        steps[start].target, estimate, "explicit lambda return"
                    )
                    close(
                        steps[start].advantage,
                        estimate - steps[start].value,
                        "explicit advantage",
                    )


def frame_with_hp(player_hp: Float32, enemy_hp: List[Float32]) -> Frame:
    var f = Frame()
    var player = Entities()
    player.ids = [0]
    player.fields = [player_hp]
    var enemy = Entities()
    for i in range(len(enemy_hp)):
        enemy.ids.append(i)
    enemy.fields = enemy_hp.copy()
    f.entities.append(player^)
    f.entities.append(enemy^)
    return f^


def test_elapsed() raises:
    var reward = Reward(
        Json.parse('{"action_fields":[{"name":"seconds","kind":"float"}]}'),
        Json.parse('{"train":{"duration_field":"seconds"},"reward":{"win":1}}'),
    )
    var traj = Trajectory(0, 1, 42, Json())
    traj.score = 1
    traj.steps = [item(), item(), item()]
    traj.steps[0].action = 1
    traj.steps[0].frame.action_id = [0, 0]
    traj.steps[1].frame.action_id = [0]
    traj.steps[2].frame.action_id = [0]
    traj.steps[0].frame.action_fields = [Float32(5), 99, 2, 99]
    traj.steps[1].frame.action_fields = [Float32(0)]
    traj.steps[2].frame.action_fields = [Float32(1)]
    var discounts = reward.discounts(traj, 0.5)
    reward.apply(traj, 0.5, discounts)
    gae(traj.steps, 0.5, 1, 0, 0, discounts)
    close(traj.steps[0].target, 0.125, "three elapsed units")
    close(traj.steps[1].target, 0.5, "instant action")
    close(traj.steps[2].target, 0.5, "terminal delay")


def test_reward() raises:
    var schema = Json.parse(
        '{"entity_types":[{"name":"player","fields":[{"name":"hp","kind":"float"}]},{"name":"enemy","fields":[{"name":"hp","kind":"float"}]}],"outcome":{"scalars":[{"name":"turns"}]}}'
    )
    var cfg = Json.parse(
        '{"reward":{"win":1,"loss":-0.5,"shaping":[{"field":"player.hp","weight":0.008},{"field":"player.hp","weight":0.002},{"field":"enemy.hp","kind":"value","weight":-0.02},{"scalar":"turns","weight":0.07},{"scalar":"turns","weight":0.03}]}}'
    )
    var reward = Reward(schema, cfg)
    var traj = Trajectory(1, 3, 42, Json())
    traj.scalars = [Float32(3)]
    traj.score = 0.5
    traj.steps = [item(), item(), item()]
    traj.steps[0].frame = frame_with_hp(30, [Float32(10), 6])
    traj.steps[1].frame = frame_with_hp(25, [Float32(1), 3])
    traj.steps[2].frame = frame_with_hp(10, [Float32(4)])
    reward.apply(traj, 0.9)
    close(
        traj.steps[0].reward, 0.9 * 0.25 - 0.30 - 0.08, "first shaping reward"
    )
    close(
        traj.steps[1].reward, 0.9 * 0.10 - 0.25 - 0.08, "second shaping reward"
    )
    close(
        traj.steps[2].reward,
        0.25 + 0.3 - 0.1,
        "terminal shared score and scalar reward",
    )
    var delta_only = Reward(
        schema,
        Json.parse(
            '{"reward":{"win":0,"loss":0,"shaping":[{"field":"player.hp","weight":0.01}]}}'
        ),
    )
    delta_only.apply(traj, 0.9)
    close(
        traj.steps[0].reward
        + 0.9 * traj.steps[1].reward
        + 0.81 * traj.steps[2].reward,
        -0.3,
        "discounted delta telescopes",
    )
    var large = traj.copy()
    large.steps[0].frame = frame_with_hp(1e20, [])
    delta_only.apply(large, 0.9)
    delta_only.apply(traj, 0.9)
    close(
        traj.steps[0].reward,
        0.9 * 0.25 - 0.30,
        "unrelated trajectory magnitude does not alter shaping",
    )


def test_staleness() raises:
    var reward = Reward(Json(), Json())
    var cfg = Json.parse(
        '{"gamma":0.9,"gae_lambda":1,"segment_steps":2,"max_staleness":1}'
    )
    var batch = Batch()
    var a = Trajectory(0, 2, 1, Json())
    a.score = 1
    a.steps = [item(0.2, version=5), item(0.3, version=3), item(0.4, version=4)]
    var b = Trajectory(1, 2, 2, Json())
    b.steps = [item(0, version=6)]
    batch.trajectories.append(a^)
    batch.trajectories.append(b^)
    batch.steps = 4
    var stats = Json.obj()
    var selected = prepare(batch, reward, 5, cfg, stats)
    if (
        len(selected) != 2
        or stats["stale_steps"].i() != 2
        or stats["dropped_games"].i() != 1
        or stats["segments"].i() != 1
    ):
        raise Error("staleness counts")
    var first = selected[0].copy()
    var second = selected[1].copy()
    if first[0] != 0 or first[1] != 0 or second[0] != 0 or second[1] != 2:
        raise Error("staleness selected incorrect steps")
    close(
        batch.trajectories[0].steps[0].target,
        0.81 * 0.4,
        "obsolete step retained in return calculation",
    )
    close(
        batch.trajectories[0].steps[1].target,
        0.9 * 0.4,
        "behavior-value bootstrap at the cut",
    )
    close(
        batch.trajectories[0].steps[0].advantage,
        -1,
        "normalize only fresh steps",
        1e-6,
    )
    close(
        batch.trajectories[0].steps[2].advantage,
        1,
        "normalize only fresh steps",
        1e-6,
    )
    close(
        batch.trajectories[0].steps[1].advantage,
        0.06,
        "stale step stays unnormalized",
    )


def test_entropy_schedule() raises:
    var tc = Json.parse(
        '{"entropy_coef":0.09,"entropy_coef_final":0.01,"entropy_decay_start":3,"entropy_decay_end":7}'
    )
    close(entropy_coef_at(tc, 2), 0.09, "before entropy decay")
    close(entropy_coef_at(tc, 5), 0.05, "during entropy decay")
    close(entropy_coef_at(tc, 8), 0.01, "after entropy decay")


def test_batch_append() raises:
    var left = Batch()
    var right = Batch()
    left.trajectories.append(Trajectory(0, 2, 1, Json()))
    right.trajectories.append(Trajectory(0, 2, 2, Json()))
    right.trajectories.append(Trajectory(1, 2, 3, Json()))
    left.games = 1
    right.games = 2
    left.steps = 4
    right.steps = 7
    left.add(right^)
    if left.games != 3 or left.steps != 11 or len(left.trajectories) != 3:
        raise Error("batch append counters")
    for i in range(3):
        if left.trajectories[i].seed != i + 1:
            raise Error("batch append must preserve trajectory order")


def test_update() raises:
    var schema = Json.parse(
        '{"entity_types":[],"action_types":[{"name":"go"},{"name":"stay"}]}'
    )
    var cfg = Json.parse(
        '{"model":{"d_model":8,"n_heads":2,"n_layers":1,"head_hidden":8}}'
    )
    var tc = Json.parse(
        '{"gamma":0.9,"gae_lambda":0.95,"max_staleness":1,"clip":0.2,"lr":0.001,"minibatch":2,"epochs":1,"value_coef":0.5,"entropy_coef":0.01,"ema_decay":0.05}'
    )
    var net = Net(schema, cfg)
    var step = item(version=5)
    step.frame.action_type = [0, 1]
    step.frame.action_id = [0, 0]
    var initial = net.predict(step.frame)
    var logits = initial[0].copy()
    var lp = log_probs(logits)
    step.logp = lp[0]
    step.value = Float64(initial[1])
    var old = item(version=2)
    var traj = Trajectory(0, 2, 11, Json())
    traj.score = 1
    traj.steps = [old^, step.copy()]
    var batch = Batch()
    batch.trajectories.append(traj^)
    batch.steps = 2
    var stats = Json.obj()
    var rng = Rng(11)
    var reward = Reward(schema, Json())
    var shadow = net.ema.copy()
    update(net, batch, reward, 5, tc, rng, stats)
    if (
        stats["fresh_steps"].i() != 1
        or stats["minibatches"].i() != 1
        or net.step_count != 1
    ):
        raise Error("optimizer must train exactly once on the fresh step")
    close(stats["approx_kl"].f(), 0, "actor and learner agree before update")
    var changed = False
    for i in range(len(net.params)):
        for j in range(len(net.params[i].value)):
            var before = Float64(shadow[i][j])
            var after = Float64(net.params[i].value[j])
            close(
                Float64(net.ema[i][j]),
                0.05 * before + 0.95 * after,
                "EMA follows weight update",
                1e-7,
            )
            changed = changed or before != after
    if not changed:
        raise Error("optimizer failed to change any weights")
    var before = net.params[0].value[0]
    net.grads[0][0] = exp(Float32(1000))
    close(net.update(0.001, 1), -1, "nonfinite gradient skips Adam")
    close(
        Float64(net.params[0].value[0]),
        Float64(before),
        "nonfinite gradient leaves weights intact",
    )
    if net.step_count != 1:
        raise Error("nonfinite gradient must not advance optimizer")


def main() raises:
    test_objective()
    test_distribution()
    test_gae()
    test_elapsed()
    test_reward()
    test_staleness()
    test_entropy_schedule()
    test_batch_append()
    test_update()
    print("Native PPO and rollout checks passed")
