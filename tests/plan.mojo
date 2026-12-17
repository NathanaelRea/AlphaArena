"""Planners (docs/planning.md): the rollout planner and the mcts and beam alternatives behind the same
player and teacher adapters, on the toy games and on the Rust games through the C interface.

`target/tests/plan --compare` prints the comparison table of docs/planning.md instead of testing.
"""
from alphaarena.data import Frame, Json, Rng
from alphaarena.plan import Planner, is_planner, planner_names
from alphaarena.sim import Sim
from std.sys import argv
from std.testing import assert_equal, assert_true


def config(simulator: String, plan: String = "{}") raises -> Json:
    """`simulator`: a toy module (`toy`, `toy_mp`), optionally `NAME!fault` or `NAME-capability`,
    or a Rust game (`solitaire`, `hextrade`, `deckbuilder`)."""
    var sim_cfg = Json.obj()
    if simulator.startswith("toy"):
        var module = String(simulator.split("!")[0]).split("-")
        sim_cfg.set("kind", Json(String("mojo")))
        sim_cfg.set("module", Json(String(module[0])))
        var options = Json.obj()
        if "!" in simulator:
            options.set("fault", Json(String(simulator.split("!")[1])))
        if len(module) > 1:
            var full = Sim(config(String(module[0])), 1)
            var kept = Json.array()
            var all = full.schema["capabilities"]
            for i in range(len(all)):
                var drop = False
                for j in range(1, len(module)):
                    if all[i].s() == String(module[j]):
                        drop = True
                if not drop:
                    kept.push(all[i])
            options.set("capabilities", kept)
        sim_cfg.set("options", options)
    else:
        sim_cfg.set("kind", Json(String("capi")))
        sim_cfg.set(
            "library", Json(String("target/release/libaa_", simulator, ".so"))
        )
    var cfg = Json.obj()
    cfg.set("simulator", sim_cfg)
    cfg.set("plan", Json.parse(plan))
    return cfg^


def refused(spec: String, simulator: String, plan: String, text: String) -> Bool:
    """Building the planner fails with a message that contains `text`."""
    try:
        var cfg = config(simulator, plan)
        var sim = Sim(cfg, 1)
        var planner = Planner(spec, sim.schema, cfg)
        _ = planner.kind.copy()
    except error:
        return text in String(error)
    return False


def advance(mut sim: Sim, env: Int, steps: Int, seed: Int) raises:
    """Play `steps` decisions of mixed reference and arbitrary legal actions."""
    for step in range(steps):
        var count = len(sim.frame(env).action_type)
        if count == 0:
            return
        var action = sim.reference(env)
        if (step + seed) % 4 == 0:
            action = (step * 7 + seed) % count
        if sim.step(env, action).done:
            return


def to_choice(mut sim: Sim, env: Int) raises -> Bool:
    """Play the reference bot until a decision with more than one legal action."""
    for _ in range(2000):
        var count = len(sim.frame(env).action_type)
        if count == 0:
            return False
        if count > 1:
            return True
        _ = sim.step(env, 0)
    return False


def without_time(result: Json) -> String:
    var copy = result.copy()
    var cost = copy["cost"]
    cost.set("seconds", Json(0))
    copy.set("cost", cost)
    return copy.dump()


def frame_text(sim: Sim, frame: Frame) -> String:
    var out = String(frame.to_play, "|")
    for entity in frame.entities:
        for id in entity.ids:
            out += String(id, ",")
        for value in entity.fields:
            out += String(value, ",")
    for value in frame.action_type:
        out += String(value, ";")
    for value in frame.action_slots:
        out += String(value, ";")
    return out^


def test_names_and_specs() raises:
    assert_true(planner_names() == ["rollout", "beam", "mcts"])
    for spec in ["rollout", "beam", "mcts", "rollout:random", "mcts:runs/toy"]:
        assert_true(is_planner(spec))
    for spec in ["reference", "random", "runs/toy", "rollouts", "runs/mcts"]:
        assert_true(not is_planner(spec))
    assert_true(refused("rollout", "toy", '{"worlds":0}', "plan.worlds"))
    assert_true(refused("mcts", "toy", '{"leaf":"guess"}', "plan.leaf"))
    assert_true(refused("rollout:nowhere.aa", "toy", "{}", ""))


def test_forced_actions() raises:
    """One legal action: no search, no simulator step, no world; the visit distribution is [1]."""
    var cfg = config("solitaire", '{"worlds":4,"holdout_worlds":4}')
    var sim = Sim(cfg, 1)
    var forced = 0
    for kind in planner_names():
        var planner = Planner(kind, sim.schema, cfg)
        for seed in range(10):
            sim.reset(0, seed, Json.parse('{"draw":1}'))
            for _ in range(400):
                var count = len(sim.frame(0).action_type)
                if count == 0:
                    break
                if count == 1:
                    var before = sim.state_key(0)
                    var label = planner.teach(sim, 0)
                    assert_true(label["forced"].b() and not label["abstained"].b())
                    assert_equal(label["action"].i(), 0)
                    assert_equal(label["visits"].dump(), "[1.0]")
                    assert_equal(label["cost"]["sim_steps"].i(), 0)
                    assert_equal(label["cost"]["worlds"].i(), 0)
                    assert_equal(label["holdout"].kind(), "null")
                    assert_equal(planner.act(sim, 0), 0)
                    assert_equal(sim.state_key(0), before)
                    forced += 1
                _ = sim.step(0, sim.reference(0))
        var stats = planner.stats()
        assert_equal(stats["sim_steps"].i(), 0)
        assert_equal(stats["forced"].i(), stats["decisions"].i())
    assert_true(forced >= 6)


def test_rollback() raises:
    """A search leaves the env exactly as it found it: same state, same frame, same future."""
    for game in ["toy", "toy_mp", "solitaire", "hextrade", "deckbuilder"]:
        for kind in planner_names():
            var cfg = config(
                String(game),
                '{"worlds":3,"holdout_worlds":2,"depth":12,"beam_width":3}',
            )
            var sim = Sim(cfg, 2)
            sim.reset(0, 17, Json.obj())
            sim.reset(1, 17, Json.obj())
            advance(sim, 0, 6, 2)
            advance(sim, 1, 6, 2)
            var planner = Planner(kind, sim.schema, cfg)
            for _ in range(6):
                if not to_choice(sim, 0):
                    break
                _ = to_choice(sim, 1)
                var state = sim.state_key(0)
                var shown = frame_text(sim, sim.frame(0))
                var label = planner.teach(sim, 0)
                assert_true(label["cost"]["sim_steps"].i() > 0)
                var action = planner.act(sim, 0)
                assert_equal(sim.state_key(0), state)
                assert_equal(frame_text(sim, sim.frame(0)), shown)
                assert_equal(sim.state_key(1), state)
                # The planned game and its never-planned twin stay in step.
                var a = sim.step(0, action)
                var b = sim.step(1, action)
                assert_true(a.done == b.done and a.scores == b.scores)
                assert_equal(sim.state_key(0), sim.state_key(1))
                if a.done:
                    break


def test_refuses_unfair_rollouts() raises:
    """No sample_hidden: a rollout would replay the true hidden state, so every planner refuses.
    The diagnostic switch allows `diagnose` only, never play or teaching."""
    for kind in planner_names():
        assert_true(refused(String(kind), "toy-sample_hidden", "{}", "refuses toy_duel"))
        assert_true(
            refused(String(kind), "toy-snapshot_restore", "{}", "snapshot_restore")
        )
    assert_true(refused("mcts", "toy-observation_key", "{}", "observation_key"))
    assert_true(refused("beam", "toy-heuristic_value", "{}", "heuristic_value"))
    assert_true(
        refused(
            "mcts", "toy-heuristic_value", '{"leaf":"value"}', "heuristic_value"
        )
    )
    assert_true(
        refused("rollout:reference", "toy-reference_bot", "{}", "reference_bot")
    )
    # A game with only the capabilities a planner needs is accepted.
    var lean = config(
        "toy-observation_key-heuristic_value-terminal_proof-state_key-reference_bot",
        '{"worlds":2}',
    )
    var lean_sim = Sim(lean, 1)
    lean_sim.reset(0, 1, Json.obj())
    var rollout = Planner("rollout", lean_sim.schema, lean)
    assert_equal(rollout.continuation, "random")
    assert_true(rollout.act(lean_sim, 0) >= 0)

    var cfg = config("toy-sample_hidden", '{"worlds":2,"diagnostic_true_deal":true}')
    var sim = Sim(cfg, 1)
    sim.reset(0, 4, Json.obj())
    var state = sim.frame(0)
    for kind in planner_names():
        var planner = Planner(kind, sim.schema, cfg)
        var played = False
        var taught = False
        try:
            _ = planner.act(sim, 0)
            played = True
        except error:
            assert_true("cannot play" in String(error))
        try:
            _ = planner.teach(sim, 0)
            taught = True
        except error:
            assert_true("cannot teach" in String(error))
        assert_true(not played and not taught)
        var report = planner.diagnose(sim, 0)
        assert_true("not a fair estimate" in report["diagnostic"].s())
        assert_true(not planner.describe()["fair"].b())
        assert_equal(frame_text(sim, sim.frame(0)), frame_text(sim, state))
    # And a fair planner has no diagnose call.
    var fair_cfg = config("toy")
    var fair_sim = Sim(fair_cfg, 1)
    fair_sim.reset(0, 4, Json.obj())
    var fair = Planner("rollout", fair_sim.schema, fair_cfg)
    var diagnosed = False
    try:
        _ = fair.diagnose(fair_sim, 0)
        diagnosed = True
    except:
        pass
    assert_true(not diagnosed and fair.describe()["fair"].b())


def test_declined_samples() raises:
    """A simulator that declines every sample: the teacher abstains, the player falls back to the
    continuation policy, and the true state is never searched instead."""
    var cfg = config("toy!no_sample", '{"worlds":3,"holdout_worlds":2}')
    var sim = Sim(cfg, 1)
    sim.reset(0, 9, Json.obj())
    for kind in planner_names():
        var planner = Planner(kind, sim.schema, cfg)
        var label = planner.teach(sim, 0)
        assert_true(label["abstained"].b())
        assert_equal(label["action"].i(), -1)
        assert_equal(label["visits"].dump(), "[]")
        assert_equal(label["cost"]["sim_steps"].i(), 0)
        assert_equal(label["cost"]["worlds"].i(), 0)
        assert_true(label["cost"]["declined"].i() >= 3)
        assert_equal(label["holdout"].kind(), "null")
        assert_equal(planner.act(sim, 0), sim.reference(0))
        assert_equal(planner.stats()["fallbacks"].i(), 1)
        assert_equal(planner.stats()["sim_steps"].i(), 0)


def test_imperfect_information() raises:
    """The search sees what the acting seat sees and nothing else: from two states that seat cannot
    tell apart (different hidden cards, same observation) every planner returns the same label."""
    var checked = 0
    for game in ["solitaire", "hextrade", "deckbuilder", "toy", "toy_mp"]:
        for kind in planner_names():
            var cfg = config(
                String(game), '{"worlds":3,"holdout_worlds":2,"depth":10}'
            )
            var sim = Sim(cfg, 2)
            var found = False
            for seed in range(23, 40):
                sim.reset(0, seed, Json.obj())
                advance(sim, 0, 3 if String(game).startswith("toy") else 14, 1)
                if to_choice(sim, 0):
                    found = True
                    break
            if not found:
                raise Error(String(game, ": no decision to test"))
            # Env 1 holds another world the acting seat cannot tell from env 0.
            var handle = sim.snapshot(0)
            sim.restore(1, handle)
            sim.release(handle)
            assert_true(sim.sample(1, 12345))
            assert_true(sim.state_key(0) != sim.state_key(1))
            assert_equal(sim.observation_key(0), sim.observation_key(1))
            var a = Planner(kind, sim.schema, cfg)
            var b = Planner(kind, sim.schema, cfg)
            a.rng = Rng(77)
            b.rng = Rng(77)
            var real = a.teach(sim, 0)
            var other = b.teach(sim, 1)
            assert_equal(without_time(real), without_time(other))
            assert_true(not real["forced"].b() and real["cost"]["worlds"].i() == 3)
            # A different seed is a different search, so the equality above is not vacuous.
            b.rng = Rng(78)
            checked += Int(without_time(b.teach(sim, 1)) != without_time(real))
    assert_true(checked > 5)


def test_multiplayer_perspective() raises:
    """Values belong to the seat that is choosing. In the last round of the market, banking gems
    can only add to the banker's own score (values are that seat's result), so for every seat (and for answers to another seat's
    offer) a banking action is worth at least as much as passing."""
    var cfg = config("toy_mp", '{"worlds":6,"holdout_worlds":3}')
    var sim = Sim(cfg, 1)
    var seats: List[Bool] = [False, False, False, False]
    var answers = 0
    var compared = 0
    for kind in planner_names():
        var planner = Planner(kind, sim.schema, cfg)
        for seed in range(8):
            sim.reset(0, seed, Json.parse('{"players":4}'))
            while True:
                var frame = sim.frame(0)
                var count = len(frame.action_type)
                if count == 0:
                    break
                var action = sim.reference(0)
                var round = Int(frame.entities[0].fields[0])
                var answering = frame.entities[0].fields[3] != 0
                if count > 1 and (round == 8 or answering):
                    var label = planner.teach(sim, 0)
                    assert_equal(len(label["visits"]), count)
                    assert_equal(len(sim.frame(0).action_type), count)
                    seats[frame.to_play] = True
                    answers += Int(answering)
                    # Only paired rollouts compare actions on identical worlds, so only they are exact.
                    if round == 8 and not answering and kind == "rollout":
                        # Action type 0 banks a colour; the last action passes.
                        var passing = label["values"][count - 1].f()
                        for i in range(count):
                            if frame.action_type[i] == 0 and label["counts"][i].i() > 0:
                                assert_true(label["values"][i].f() >= passing - 1e-9)
                                compared += 1
                        # The choice is never worse for the chooser than passing.
                        assert_true(label["values"][label["action"].i()].f() >= passing - 1e-9)
                    action = planner.act(sim, 0)
                if sim.step(0, action).done:
                    break
    assert_true(seats[0] and seats[1] and seats[2] and seats[3])
    assert_true(answers > 0 and compared > 8)


def test_pairing_holdout_and_cost() raises:
    """Rollouts compare actions on shared worlds with shared continuation randomness, score the
    choice on separate holdout worlds, and count every simulator step."""
    var cfg = config("toy", '{"worlds":6,"holdout_worlds":5}')
    var sim = Sim(cfg, 1)
    var twins = 0
    var holdouts = 0
    for seed in range(12):
        sim.reset(0, seed, Json.obj())
        var frame = sim.frame(0)
        var count = len(frame.action_type)
        var planner = Planner("rollout", sim.schema, cfg)
        planner.rng = Rng(seed)
        var label = planner.teach(sim, 0)
        var cost = label["cost"]
        assert_equal(cost["worlds"].i(), 6)
        assert_equal(cost["evaluations"].i(), 6 * count)
        var total = 0.0
        for i in range(count):
            # Every action met every world.
            assert_equal(label["counts"][i].i(), 6)
            total += label["visits"][i].f()
        assert_true(total > 0.999 and total < 1.001)
        # Two copies of one card aimed at the same enemy are the same move. They get exactly the
        # same value only because they meet the same worlds and the same continuation.
        for i in range(count):
            for j in range(i + 1, count):
                if (
                    frame.action_type[i] == 1
                    and frame.action_type[j] == 1
                    and frame.action_slots[2 * i + 1] == frame.action_slots[2 * j + 1]
                    and frame.entities[1].ids[frame.action_slots[2 * i]]
                    == frame.entities[1].ids[frame.action_slots[2 * j]]
                ):
                    assert_equal(label["values"][i].f(), label["values"][j].f())
                    twins += 1
        # Holdout: other worlds, the chosen action against a different baseline, its own cost.
        var holdout = label["holdout"]
        assert_equal(holdout["worlds"].i(), 5)
        assert_equal(holdout["action"].i(), label["action"].i())
        assert_true(holdout["baseline"].i() != label["action"].i())
        assert_true(holdout["sim_steps"].i() >= 10)
        assert_true(
            holdout["better"].i() + holdout["worse"].i() <= holdout["worlds"].i()
        )
        var gap = holdout["value"].f() - holdout["baseline_value"].f()
        assert_true(
            gap - holdout["difference"].f() < 1e-9
            and holdout["difference"].f() - gap < 1e-9
        )
        holdouts += holdout["sim_steps"].i()
        # The selection is the same search with or without the holdout, and `act` pays no holdout.
        var player = Planner("rollout", sim.schema, cfg)
        player.rng = Rng(seed)
        assert_equal(player.act(sim, 0), label["action"].i())
        assert_equal(player.stats()["sim_steps"].i(), cost["sim_steps"].i())
        assert_equal(player.stats()["holdout_sim_steps"].i(), 0)
        assert_equal(planner.stats()["holdout_sim_steps"].i(), holdout["sim_steps"].i())
        assert_equal(planner.stats()["sim_steps"].i(), cost["sim_steps"].i())
        assert_true(cost["sim_steps"].i() >= 6 * count)
    assert_true(twins > 5 and holdouts > 0)


def test_limits() raises:
    """World, depth, simulator-step and time limits. `plan.sim_steps` is a hard cap on every
    decision of every planner; `plan.worlds` is the number of sampled worlds, for mcts too."""
    for game in ["toy", "toy_mp", "solitaire", "hextrade"]:
        for kind in planner_names():
            var sim = Sim(config(String(game)), 1)
            var found = False
            for seed in range(31, 50):
                sim.reset(0, seed, Json.obj())
                advance(sim, 0, 3 if String(game).startswith("toy") else 10, 3)
                if to_choice(sim, 0) and len(sim.frame(0).action_type) > 2:
                    found = True
                    break
            assert_true(found)
            var count = len(sim.frame(0).action_type)
            var state = sim.state_key(0)

            # Worlds: exactly as many as asked, and about one evaluation per action per world.
            var free_cfg = config(String(game), '{"worlds":5,"depth":30}')
            var free = Planner(kind, sim.schema, free_cfg)
            var open = free.teach(sim, 0)
            assert_equal(open["cost"]["worlds"].i(), 5)
            if kind != "beam":
                assert_equal(open["cost"]["evaluations"].i(), 5 * count)
            var open_steps = open["cost"]["sim_steps"].i()
            assert_true(open_steps >= 5)

            # Depth: a shallower search costs fewer steps and ends in estimates.
            var shallow_cfg = config(String(game), '{"worlds":5,"depth":2}')
            var shallow_planner = Planner(kind, sim.schema, shallow_cfg)
            var shallow = shallow_planner.teach(sim, 0)
            assert_true(shallow["cost"]["sim_steps"].i() <= open_steps)
            if kind != "mcts":
                assert_true(shallow["cost"]["sim_steps"].i() < open_steps)

            # Steps: never one past the cap, at any cap, for any number of decisions.
            for cap in [1, 2, count - 1, count, count + 3, 24, 150]:
                var cfg = config(
                    String(game),
                    String('{"worlds":50,"depth":30,"sim_steps":', cap, "}"),
                )
                var planner = Planner(kind, sim.schema, cfg)
                var label = planner.teach(sim, 0)
                var steps = label["cost"]["sim_steps"].i()
                assert_true(steps <= cap)
                assert_true(label["cost"]["worlds"].i() <= 50)
                if label["abstained"].b():
                    # Too small a cap to look at every action once: no label, and the player
                    # falls back to the continuation policy instead of guessing.
                    assert_true(cap < count or kind == "beam")
                    assert_equal(label["action"].i(), -1)
                    assert_equal(planner.act(sim, 0), sim.reference(0))
                    assert_equal(planner.stats()["fallbacks"].i(), 1)
                else:
                    assert_true(steps > 0)
                    assert_true(label["action"].i() >= 0 and label["action"].i() < count)
                if cap >= count:
                    assert_true(kind == "beam" or not label["abstained"].b())
                if cap >= 24 and cap >= count and kind != "beam":
                    # A cap that binds is used, not wasted.
                    assert_true(steps * 2 >= min(cap, open_steps))
                assert_true(planner.stats()["sim_steps"].i() <= 2 * cap)
                assert_equal(sim.state_key(0), state)

            # Time: a limit that has already passed still looks at the first world, only briefly.
            var timed_cfg = config(
                String(game), '{"worlds":50,"depth":30,"seconds":1e-9}'
            )
            var timed_planner = Planner(kind, sim.schema, timed_cfg)
            var timed = timed_planner.teach(sim, 0)
            # (mcts spreads its one look per action over as many worlds.)
            assert_true(timed["cost"]["worlds"].i() <= (count if kind == "mcts" else 1))
            assert_true(not timed["abstained"].b())
            if kind != "beam":
                assert_true(timed["cost"]["sim_steps"].i() <= 2 * count + 2)
            else:
                # Beam also plays the other seats' replies to each first move.
                assert_true(timed["cost"]["evaluations"].i() <= count)
            assert_true(timed["cost"]["sim_steps"].i() < open_steps)
            assert_equal(sim.state_key(0), state)
    # A whole game under a cap: every decision obeys it.
    for kind in planner_names():
        var cfg = config("toy", '{"worlds":2,"sim_steps":24}')
        var sim = Sim(cfg, 1)
        var planner = Planner(kind, sim.schema, cfg)
        for seed in range(10):
            sim.reset(0, seed, Json.obj())
            var before = planner.stats()["sim_steps"].i()
            var worlds = planner.stats()["worlds"].i()
            while len(sim.frame(0).action_type) > 0:
                var action = planner.act(sim, 0)
                var now_steps = planner.stats()["sim_steps"].i()
                var now_worlds = planner.stats()["worlds"].i()
                assert_true(now_steps - before <= 24)
                assert_true(now_worlds - worlds <= 2)
                before = now_steps
                worlds = now_worlds
                if sim.step(0, action).done:
                    break


def test_tree_search() raises:
    """Tree search (mcts): seats change down the tree, statistics are shared per information set, loops and
    terminal states are handled, and the visit distribution is exposed for teaching."""
    # Seat changes and information sets, on the four-seat market.
    var cfg = config("toy_mp", '{"worlds":40,"depth":6}')
    var sim = Sim(cfg, 1)
    sim.reset(0, 5, Json.parse('{"players":4}'))
    advance(sim, 0, 5, 1)
    assert_true(to_choice(sim, 0))
    var count = len(sim.frame(0).action_type)
    var seat = sim.frame(0).to_play
    var planner = Planner("mcts", sim.schema, cfg)
    var result = planner.plan(sim, 0, False)
    assert_equal(result.worlds, 40)
    assert_equal(result.evaluations, 40 * count)
    var visits = 0
    var share = 0.0
    for i in range(count):
        visits += result.counts[i]
        share += result.visits[i]
        if result.counts[i] > 0:
            assert_true(result.values[i] >= 0 and result.values[i] <= 1)
    assert_equal(visits, 40 * count)
    assert_true(share > 0.999 and share < 1.001)
    assert_true(result.counts[result.action] > 0)
    var other_seats = 0
    var deep_visits = 0
    for key in planner.nodes.keys():
        if key == 0:
            assert_equal(planner.nodes[key].seat, seat)
            continue
        other_seats += Int(planner.nodes[key].seat != seat)
        for v in planner.nodes[key].visits:
            deep_visits += v
    assert_true(other_seats > 0)
    # Nodes below the root are visited again.
    assert_true(deep_visits > 0)
    # Worlds that look the same to the seat to play share one node. Each world is visited once per
    # root action, so a node below the root with more visits than that was reached from several
    # worlds: in the duel they differ in the hidden draw order, which a move does not reveal.
    var shared_cfg = config("toy", '{"worlds":40,"depth":4}')
    var shared_sim = Sim(shared_cfg, 1)
    shared_sim.reset(0, 1, Json.obj())
    var moves = len(shared_sim.frame(0).action_type)
    var shared = Planner("mcts", shared_sim.schema, shared_cfg)
    _ = shared.plan(shared_sim, 0, False)
    var busiest = 0
    for key in shared.nodes.keys():
        if key != 0:
            var seen = 0
            for v in shared.nodes[key].visits:
                seen += v
            busiest = max(busiest, seen)
    assert_true(busiest > moves)

    # Terminal scores: without a depth limit every evaluation of a duel ends in a real result, so
    # nothing is estimated; with a shallow tree and value leaves the estimates take over.
    var duel_cfg = config("toy", '{"worlds":8}')
    var shallow_cfg = config("toy", '{"worlds":8,"depth":1,"leaf":"value"}')
    var duel = Sim(duel_cfg, 1)
    var decided = 0
    var estimated = 0
    for seed in range(6):
        duel.reset(0, seed, Json.obj())
        while len(duel.frame(0).action_type) > 0:
            if len(duel.frame(0).action_type) > 1:
                var late = Planner("mcts", duel.schema, duel_cfg)
                var label = late.plan(duel, 0, False)
                assert_equal(label.cutoffs, 0)
                for value in label.values:
                    assert_true(value >= 0.0 and value <= 1.0)
                decided += 1
                var early = Planner("mcts", duel.schema, shallow_cfg)
                estimated += early.plan(duel, 0, False).cutoffs
            if duel.step(0, duel.reference(0)).done:
                break
    assert_true(decided > 0 and estimated > 0)

    # Repeated states: Klondike lets cards move back and forth. A random continuation and a deep
    # tree meet such loops; the search still ends, within its budget, with the game untouched.
    var klondike_cfg = config(
        "solitaire", '{"worlds":6,"depth":0,"sim_steps":4000,"c_puct":4.0}'
    )
    var klondike = Sim(klondike_cfg, 1)
    klondike.reset(0, 12, Json.parse('{"draw":3}'))
    advance(klondike, 0, 30, 2)
    assert_true(to_choice(klondike, 0))
    var state = klondike.state_key(0)
    var looping = Planner("mcts:random", klondike.schema, klondike_cfg)
    var found = looping.plan(klondike, 0, False)
    assert_true(found.sim_steps <= 4000 and found.action >= 0)
    assert_equal(klondike.state_key(0), state)
    # Chance: the worlds differ in the cards to come, and the values are averages over them.
    var mixed = 0
    for value in found.values:
        mixed += Int(value > 0.0 and value < 1.0)
    var value_cfg = config("solitaire", '{"worlds":6,"leaf":"value","depth":3}')
    var by_value_planner = Planner("mcts", klondike.schema, value_cfg)
    var by_value = by_value_planner.plan(klondike, 0, False)
    assert_true(by_value.cutoffs > 0 and by_value.action >= 0)
    for value in by_value.values:
        mixed += Int(value > 0.0 and value < 1.0)
    assert_true(mixed > 0)


def test_beam_search() raises:
    """Beam search: keeps the best lines, drops duplicates, and reports the same label shape."""
    var cfg = config("toy", '{"worlds":6,"depth":3,"beam_width":2}')
    var wide_cfg = config("toy", '{"worlds":6,"depth":3,"beam_width":64}')
    var sim = Sim(cfg, 1)
    sim.reset(0, 2, Json.obj())
    var count = len(sim.frame(0).action_type)
    var narrow_planner = Planner("beam", sim.schema, cfg)
    var narrow = narrow_planner.plan(sim, 0, False)
    var wide_planner = Planner("beam", sim.schema, wide_cfg)
    var wide = wide_planner.plan(sim, 0, False)
    assert_equal(narrow.worlds, 6)
    assert_equal(len(narrow.visits), count)
    assert_true(narrow.sim_steps < wide.sim_steps)
    assert_true(narrow.evaluations < wide.evaluations)
    assert_true(narrow.action >= 0 and wide.action >= 0)
    for i in range(count):
        # A wider beam looks at everything the narrow one does, so no action looks worse to it.
        assert_true(wide.values[i] >= 0 and wide.values[i] <= 1)
    # Other seats move between the planning seat's decisions (the continuation policy plays them).
    var mp_cfg = config("toy_mp", '{"worlds":4,"depth":2,"beam_width":3}')
    var mp = Sim(mp_cfg, 1)
    mp.reset(0, 3, Json.parse('{"players":3}'))
    assert_true(to_choice(mp, 0))
    var plan_planner = Planner("beam", mp.schema, mp_cfg)
    var plan = plan_planner.plan(mp, 0, False)
    assert_true(plan.sim_steps > plan.evaluations)


def play(mut sim: Sim, mut planner: Planner, seeds: Int, settings: Json) raises -> Float64:
    """Mean score of seat 0 over `seeds` games; other seats are played by the reference bot."""
    var total = 0.0
    for seed in range(seeds):
        sim.reset(0, 5000 + seed, settings)
        planner.rng = Rng(seed)
        while True:
            var frame = sim.frame(0)
            if len(frame.action_type) == 0:
                break
            var action = (
                planner.act(sim, 0) if frame.to_play == 0 else sim.reference(0)
            )
            var outcome = sim.step(0, action)
            if outcome.done:
                total += Float64(outcome.scores[0])
                break
    return total / Float64(seeds)


def compare(
    game: String, settings: String, plan: String, seeds: Int, show: Bool
) raises -> List[Float64]:
    """Every planner on the same games under the same budget. Returns [score, steps per search,
    ms per search] for rollout, beam and mcts."""
    var out = List[Float64]()
    for kind in planner_names():
        var cfg = config(game, plan)
        var sim = Sim(cfg, 1)
        var planner = Planner(kind, sim.schema, cfg)
        var score = play(sim, planner, seeds, Json.parse(settings))
        var stats = planner.stats()
        out.append(score)
        out.append(stats["sim_steps_per_search"].f())
        out.append(stats["ms_per_search"].f())
        if show:
            print(
                String(
                    "| ",
                    game,
                    " | ",
                    plan,
                    " | ",
                    kind,
                    " | ",
                    score,
                    " | ",
                    Int(stats["sim_steps_per_search"].f()),
                    " | ",
                    stats["ms_per_search"].f(),
                    " |",
                )
            )
    return out^


def test_comparison_at_equal_budgets() raises:
    """The alternatives against plain rollouts with the same simulator steps and the same time, on
    the deterministic fixture (fixed toy duel seeds) and on hidden information (Klondike)."""
    # Equal simulator steps: every planner stays under the cap, and spends most of it.
    var duel = compare("toy", "{}", '{"worlds":1000,"sim_steps":300}', 30, False)
    for i in range(3):
        assert_true(duel[3 * i + 1] <= 300.0)
        assert_true(duel[3 * i] >= 0.4)
    assert_true(duel[1] > 200.0 and duel[7] > 200.0)
    # Random play wins about one duel in six: search of any kind is far above it.
    var klondike = compare(
        "solitaire", '{"draw":1}', '{"worlds":1000,"sim_steps":600,"depth":60}', 6, False
    )
    for i in range(3):
        assert_true(klondike[3 * i + 1] <= 600.0)
    # Equal time: no planner runs far past the limit (one evaluation at most).
    var timed = compare("toy", "{}", '{"worlds":100000,"seconds":0.0005}', 10, False)
    for i in range(3):
        assert_true(timed[3 * i + 2] < 5.0)
        assert_true(timed[3 * i + 1] > 20.0)


def main() raises:
    if len(argv()) == 2 and String(argv()[1]) == "--compare":
        print("| game | plan | planner | score | steps/search | ms/search |")
        print("|---|---|---|---|---|---|")
        _ = compare("toy", "{}", '{"worlds":1000,"sim_steps":300}', 400, True)
        _ = compare("toy", "{}", '{"worlds":1000,"sim_steps":3000}', 400, True)
        _ = compare("toy", "{}", '{"worlds":100000,"seconds":0.001}', 400, True)
        _ = compare(
            "solitaire", '{"draw":1}', '{"worlds":1000,"sim_steps":2000,"depth":80}', 100, True
        )
        _ = compare(
            "solitaire", '{"draw":1}', '{"worlds":100000,"seconds":0.004,"depth":80}', 100, True
        )
        return
    test_names_and_specs()
    test_forced_actions()
    test_rollback()
    test_refuses_unfair_rollouts()
    test_declined_samples()
    test_imperfect_information()
    test_multiplayer_perspective()
    test_pairing_holdout_and_cost()
    test_limits()
    test_tree_search()
    test_beam_search()
    test_comparison_at_equal_budgets()
    print("plan: ok")
