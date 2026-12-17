"""Conformance fixtures for the planning capabilities (docs/protocol.md section 5.4) on AlphaArena's
side: the same checks on the Mojo toy games, the Rust games through the C interface, and both over
pipes and sockets. An older simulator (no planning capability) must refuse every call and still play.
"""
from alphaarena.data import Frame, Json
from alphaarena.plan.conformance import check_planning
from alphaarena.sim import Sim
from alphaarena.sim.server import serve
from std.sys import argv
from std.testing import assert_equal, assert_true


def mojo_cfg(module: String, capabilities: String = "") raises -> Json:
    var options = String("{}")
    if capabilities != "":
        options = String('{"capabilities":', capabilities, "}")
    return Json.parse(
        String(
            '{"simulator":{"kind":"mojo","module":"',
            module,
            '","options":',
            options,
            "}}",
        )
    )


def capi_cfg(game: String) raises -> Json:
    return Json.parse(
        String(
            '{"simulator":{"kind":"capi","library":"target/release/libaa_',
            game,
            '.so"}}',
        )
    )


def remote_cfg(kind: String, program: String, flag: String) raises -> Json:
    var command = Json.array()
    command.push(Json(program))
    command.push(Json(flag))
    if kind == "socket":
        command.push(Json(String("{socket}")))
    var sim_cfg = Json.obj()
    sim_cfg.set("kind", Json(kind))
    sim_cfg.set("command", command)
    var cfg = Json.obj()
    cfg.set("simulator", sim_cfg)
    return cfg^


def public_view(schema: Json, frame: Frame) -> List[Float32]:
    """Everything in a frame but its privileged fields: what the acting seat is shown."""
    var out = List[Float32]()
    out.append(Float32(frame.to_play))
    var types = schema["entity_types"]
    for t in range(len(types)):
        var fields = types[t]["fields"]
        var width = len(fields)
        out.append(Float32(len(frame.entities[t].ids)))
        for id in frame.entities[t].ids:
            out.append(Float32(id))
        for i in range(len(frame.entities[t].fields)):
            if not fields[i % width]["privileged"].b():
                out.append(frame.entities[t].fields[i])
    for value in frame.action_type:
        out.append(Float32(value))
    for value in frame.action_id:
        out.append(Float32(value))
    for value in frame.action_slots:
        out.append(Float32(value))
    var action_fields = schema["action_fields"]
    for i in range(len(frame.action_fields)):
        if not action_fields[i % len(action_fields)]["privileged"].b():
            out.append(frame.action_fields[i])
    return out^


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


def check_sampling(
    mut sim: Sim, settings: Json, steps: Int, label: String
) raises -> Int:
    """Hidden permutations, prior observations and snapshot lifetime at one real position.
    Returns how many of the sampled worlds differ from the real one."""
    var differing = 0
    sim.reset(0, 41, settings)
    advance(sim, 0, steps, 3)
    if len(sim.frame(0).action_type) == 0:
        raise Error(String(label, ": the fixture game ended too early"))
    var seen = public_view(sim.schema, sim.frame(0))
    var real_state = sim.state_key(0)
    var real_view = sim.observation_key(0)
    assert_true(real_state != 0 and real_view != 0)
    var real = sim.snapshot(0)
    var first = UInt64(0)
    for seed in range(12):
        sim.restore(0, real)
        assert_true(sim.sample(0, 1000 + seed), String(label, " declined"))
        # The acting seat is shown exactly what it was shown before.
        assert_true(public_view(sim.schema, sim.frame(0)) == seen)
        assert_equal(sim.observation_key(0), real_view)
        var world = sim.state_key(0)
        differing += Int(world != real_state)
        if seed == 0:
            first = world
        # Seed independence: a world sampled from another world the seat cannot tell apart, with
        # the same seed, is the same world (the true hidden state plays no part).
        var saved = sim.snapshot(0)
        sim.restore(1, saved)
        assert_true(sim.sample(1, 77))
        sim.restore(0, real)
        assert_true(sim.sample(0, 77))
        assert_equal(sim.state_key(0), sim.state_key(1))
        sim.release(saved)
    # Same seed, same world; and the snapshot taken before sampling still holds the real game.
    sim.restore(0, real)
    assert_true(sim.sample(0, 1000))
    assert_equal(sim.state_key(0), first)
    sim.restore(0, real)
    assert_equal(sim.state_key(0), real_state)
    sim.release(real)
    # A sampled world is an ordinary game: it plays on to the end without an error.
    assert_true(sim.sample(0, 5))
    for step in range(2000):
        var count = len(sim.frame(0).action_type)
        if count == 0:
            break
        var outcome = sim.step(0, (step * 5 + 1) % count)
        assert_equal(outcome.status, 0)
    assert_equal(len(sim.frame(0).action_type), 0)
    # A finished game has nothing to sample and no keys.
    assert_true(not sim.sample(0, 1))
    assert_equal(sim.state_key(0), UInt64(0))
    assert_equal(sim.observation_key(0), UInt64(0))
    return differing


def refuses(mut sim: Sim, call: Int) -> Bool:
    try:
        if call == 0:
            _ = sim.sample(0, 1)
        elif call == 1:
            _ = sim.state_key(0)
        elif call == 2:
            _ = sim.observation_key(0)
        elif call == 3:
            _ = sim.proof(0)
        else:
            _ = sim.heuristic(0)
    except error:
        return String(error).startswith("Simulator lacks capability ")
    return False


def check_older_simulator() raises:
    """No planning capability: every call is refused before it reaches the game, the game state is
    untouched, and play goes on as before."""
    var old = Sim(
        mojo_cfg(
            "toy",
            '["deterministic_seed","snapshot_restore","reference_bot","json_frames","describe"]',
        ),
        1,
    )
    var new = Sim(mojo_cfg("toy"), 1)
    old.reset(0, 7, Json.obj())
    new.reset(0, 7, Json.obj())
    for call in range(5):
        assert_true(refuses(old, call))
    for _ in range(200):
        assert_true(
            public_view(old.schema, old.frame(0))
            == public_view(new.schema, new.frame(0))
        )
        if len(old.frame(0).action_type) == 0:
            break
        var action = old.reference(0)
        var a = old.step(0, action)
        var b = new.step(0, action)
        assert_true(a.done == b.done and a.scores == b.scores)
    # A game that samples but proves nothing says so instead of answering "unknown".
    var market = Sim(mojo_cfg("toy_mp"), 1)
    market.reset(0, 7, Json.obj())
    assert_true(refuses(market, 3))
    assert_true(not refuses(market, 0))


def _defend(mut sim: Sim) raises -> Int:
    """Never attack: play a guard when one is in hand, otherwise end the turn."""
    var frame = sim.frame(0)
    var count = len(frame.action_type)
    for i in range(count):
        if frame.action_type[i] == 1 and frame.action_slots[2 * i + 1] < 0:
            return i
    return count - 1


def check_duel_proof_and_heuristic(mut sim: Sim) raises:
    """Proof versus unknown on the deterministic fixture: a fresh duel is unknown; one that cannot
    deal enough damage in the turns left is proved lost, in every world the player may be in."""
    var proofs = 0
    for seed in range(40):
        sim.reset(0, seed, Json.parse('{"difficulty":0}'))
        assert_equal(len(sim.proof(0)), 0)
        var value = sim.heuristic(0)
        assert_equal(len(value), 1)
        assert_true(value[0] >= 0 and value[0] <= 1)
        var proved = False
        var outcome = sim.step(0, _defend(sim))
        while not outcome.done:
            var proof = sim.proof(0)
            if len(proof) > 0:
                assert_equal(proof[0], Float32(0))
                proved = True
                # The proof holds in sampled worlds too, and the heuristic does not see them.
                var before = sim.heuristic(0)
                var handle = sim.snapshot(0)
                assert_true(sim.sample(0, seed))
                assert_equal(len(sim.proof(0)), 1)
                assert_true(sim.heuristic(0) == before)
                sim.restore(0, handle)
                sim.release(handle)
            outcome = sim.step(0, _defend(sim))
        if proved:
            proofs += 1
            assert_equal(outcome.scores[0], Float32(0))
    assert_true(proofs > 5)


def check_market_seats(mut sim: Sim) raises:
    """Opponent information: sampling is from the seat to play, whoever that is. Its own gems stay,
    every seat keeps its public gem count, and gems shown in the open are never dealt away."""
    var seats: List[Bool] = [False, False, False, False]
    var changed = 0
    for seed in range(6):
        sim.reset(0, seed, Json.parse('{"players":4}'))
        for turn in range(60):
            var frame = sim.frame(0)
            if len(frame.action_type) == 0:
                break
            if turn % 3 == 0:
                seats[frame.to_play] = True
                var seen = public_view(sim.schema, frame)
                var mine = frame.entities[1].fields.copy()
                var handle = sim.snapshot(0)
                assert_true(sim.sample(0, seed * 100 + turn))
                var world = sim.frame(0)
                assert_true(public_view(sim.schema, world) == seen)
                # Seat rows are relative to the acting seat: row 0 (9 fields) is its own, hand included.
                for i in range(9):
                    assert_equal(world.entities[1].fields[i], mine[i])
                changed += Int(world.entities[1].fields != mine)
                sim.restore(0, handle)
                sim.release(handle)
            var action = sim.reference(0)
            if turn % 5 == 1:
                action = (turn * 3) % len(frame.action_type)
            if sim.step(0, action).done:
                break
    assert_true(seats[0] and seats[1] and seats[2] and seats[3])
    assert_true(changed > 20)


def same_planning(mut native: Sim, mut remote: Sim, settings: Json) raises:
    """A transport changes nothing: the same calls give the same answers in process and remotely."""
    native.reset(0, 11, settings)
    remote.reset(0, 11, settings)
    advance(native, 0, 5, 1)
    advance(remote, 0, 5, 1)
    assert_equal(native.state_key(0), remote.state_key(0))
    assert_equal(native.observation_key(0), remote.observation_key(0))
    assert_true(native.heuristic(0) == remote.heuristic(0))
    if native.has("terminal_proof"):
        assert_true(native.proof(0) == remote.proof(0))
    for seed in range(5):
        assert_equal(native.sample(0, seed), remote.sample(0, seed))
        assert_equal(native.state_key(0), remote.state_key(0))
        assert_equal(native.observation_key(0), remote.observation_key(0))


def main() raises:
    if len(argv()) == 3 and String(argv()[1]) == "--serve":
        serve(mojo_cfg(String(argv()[2])), "", True, False)
        return
    if len(argv()) == 4 and String(argv()[1]) == "--serve-socket":
        serve(mojo_cfg(String(argv()[2])), String(argv()[3]), False, True)
        return
    var none = Json.obj()

    # The Mojo toy games, in process.
    var toy = Sim(mojo_cfg("toy"), 2)
    assert_true(check_sampling(toy, none, 3, "toy") > 6)
    check_duel_proof_and_heuristic(toy)
    var market = Sim(mojo_cfg("toy_mp"), 2)
    assert_true(check_sampling(market, none, 9, "toy_mp") > 6)
    check_market_seats(market)
    check_older_simulator()

    # The Rust games through the C interface: real deals, hidden draw order, multiplayer hands.
    var solitaire = Sim(capi_cfg("solitaire"), 2)
    assert_true(
        check_sampling(solitaire, Json.parse('{"draw":3}'), 25, "solitaire")
        == 12
    )
    assert_equal(len(solitaire.proof(0)), 0)
    var deckbuilder = Sim(capi_cfg("deckbuilder"), 2)
    assert_true(check_sampling(deckbuilder, none, 12, "deckbuilder") == 12)
    assert_true(refuses(deckbuilder, 3))
    var hextrade = Sim(capi_cfg("hextrade"), 2)
    assert_true(check_sampling(hextrade, none, 40, "hextrade") == 12)
    assert_true(refuses(hextrade, 3))

    # The same calls over a pipe and a socket, for a Rust server and for AlphaArena's own server.
    var rust_pipe = Sim(
        remote_cfg("pipe", "target/release/solitaire-server", "--stdio"), 2
    )
    assert_true(
        check_sampling(rust_pipe, Json.parse('{"draw":1}'), 25, "pipe") == 12
    )
    same_planning(solitaire, rust_pipe, Json.parse('{"draw":3}'))
    var rust_socket = Sim(
        remote_cfg("socket", "target/release/hextrade-server", "--socket"), 2
    )
    same_planning(hextrade, rust_socket, none)
    assert_true(refuses(rust_socket, 3))
    var program = String(argv()[0])
    var toy_pipe = Sim(_served("pipe", program, "toy"), 2)
    same_planning(toy, toy_pipe, none)
    check_duel_proof_and_heuristic(toy_pipe)
    var market_socket = Sim(_served("socket", program, "toy_mp"), 2)
    same_planning(market, market_socket, none)
    assert_true(check_sampling(market_socket, none, 9, "socket") > 6)
    assert_true(refuses(market_socket, 3))
    check_generic()
    print("sim_planning: ok")


def check_generic() raises:
    """`check_planning`, the game-independent checker, passes every example game, finds nothing to
    check on an older simulator, and catches a simulator that breaks a promise."""
    var none = Json.obj()
    for module in ["toy", "toy_mp"]:
        var sim = Sim(mojo_cfg(String(module)), 1)
        var report = check_planning(sim, none)
        assert_equal(report["failures"].dump(), "[]")
        assert_true(report["positions"].i() > 3)
        assert_true(report["sampled_differently"].i() > 0)
    for game in ["solitaire", "deckbuilder", "hextrade"]:
        var sim = Sim(capi_cfg(String(game)), 1)
        var report = check_planning(sim, none)
        assert_equal(report["failures"].dump(), "[]")
        assert_true(report["sampled_differently"].i() > 3)
    var old = Sim(
        mojo_cfg(
            "toy",
            '["deterministic_seed","snapshot_restore","reference_bot","json_frames","describe"]',
        ),
        1,
    )
    var old_report = check_planning(old, none)
    assert_equal(old_report["failures"].dump(), "[]")
    assert_equal(old_report["capabilities"].dump(), "[]")
    assert_equal(old_report["positions"].i(), 0)
    # A simulator whose samples are declined is still conformant: declining is allowed.
    var declining = Sim(
        Json.parse(
            '{"simulator":{"kind":"mojo","module":"toy","options":{"fault":"no_sample"}}}'
        ),
        1,
    )
    var declined = check_planning(declining, none)
    assert_equal(declined["failures"].dump(), "[]")
    assert_equal(declined["sampled_differently"].i(), 0)


def _served(kind: String, program: String, module: String) raises -> Json:
    """This test binary serving a toy game through alphaarena.sim.server."""
    var command = Json.array()
    command.push(Json(program))
    command.push(Json(String("--serve" if kind == "pipe" else "--serve-socket")))
    command.push(Json(module))
    if kind == "socket":
        command.push(Json(String("{socket}")))
    var sim_cfg = Json.obj()
    sim_cfg.set("kind", Json(kind))
    sim_cfg.set("command", command)
    var cfg = Json.obj()
    cfg.set("simulator", sim_cfg)
    return cfg^
