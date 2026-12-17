"""Checks of a simulator's planning capabilities (docs/protocol.md section 5.4).

`check_planning` plays a few games of any loaded simulator and tests what it promises for the
capabilities it declares. It needs no knowledge of the game. Capabilities that are not declared are
checked the other way round: the call must be refused.
"""
from alphaarena.data import Frame, Json
from alphaarena.sim import Sim

def planning_capabilities() -> List[String]:
    return [
        "sample_hidden",
        "state_key",
        "observation_key",
        "terminal_proof",
        "heuristic_value",
    ]


def public_view(schema: Json, frame: Frame) raises -> List[Float32]:
    """Everything in a frame but its privileged fields: what the seat to play is shown."""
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


def _refused(mut sim: Sim, capability: String) -> Bool:
    try:
        if capability == "sample_hidden":
            _ = sim.sample(0, 1)
        elif capability == "state_key":
            _ = sim.state_key(0)
        elif capability == "observation_key":
            _ = sim.observation_key(0)
        elif capability == "terminal_proof":
            _ = sim.proof(0)
        else:
            _ = sim.heuristic(0)
    except:
        return True
    return False


def _position(
    mut sim: Sim, capability: Dict[String, Bool], players: Int, mut failures: List[String]
) raises -> Int:
    """Checks at the current decision point of env 0, which is restored before returning. Returns 1
    when a sampled world differed from the real one."""
    var differed = 0
    var frame = sim.frame(0)
    var shown = public_view(sim.schema, frame)
    var state = UInt64(0)
    var view = UInt64(0)
    if capability["state_key"]:
        state = sim.state_key(0)
        if state == 0:
            failures.append("state_key is 0 for a running game")
        if sim.state_key(0) != state:
            failures.append("state_key changes between two calls on the same state")
    if capability["observation_key"]:
        view = sim.observation_key(0)
        if view == 0:
            failures.append("observation_key is 0 for a running game")
    if capability["heuristic_value"]:
        var values = sim.heuristic(0)
        if len(values) < players:
            failures.append("heuristic_values returned fewer values than players")
        for value in values:
            if not (value >= 0.0 and value <= 1.0):
                failures.append("heuristic value outside [0, 1]")
    if capability["terminal_proof"]:
        var proof = sim.proof(0)
        if len(proof) > 0:
            for value in proof:
                if not (value >= 0.0 and value <= 1.0):
                    failures.append("proven score outside [0, 1]")
            if capability["state_key"] and sim.state_key(0) != state:
                failures.append("proof_many changed the game state")
    if not (capability["sample_hidden"] and capability["snapshot_restore"]):
        return 0
    var real = sim.snapshot(0)
    try:
        if not sim.sample(0, 1001):
            # Declined: nothing may have changed.
            if public_view(sim.schema, sim.frame(0)) != shown:
                failures.append("a declined sample changed the frame")
            if capability["state_key"] and sim.state_key(0) != state:
                failures.append("a declined sample changed the game state")
            return 0
        if public_view(sim.schema, sim.frame(0)) != shown:
            failures.append("sampling changed what the seat to play is shown")
        if capability["observation_key"] and sim.observation_key(0) != view:
            failures.append("sampling changed the observation key")
        if capability["state_key"]:
            var world = sim.state_key(0)
            differed = Int(world != state)
            # Seed independence: sampling again from the sampled world (which the seat cannot tell
            # from the real one) with one seed gives the world the real state gives with that seed.
            if not sim.sample(0, 77):
                failures.append("a sampled world declined to be sampled again")
            var from_world = sim.state_key(0)
            sim.restore(0, real)
            if not sim.sample(0, 77):
                failures.append("the same state both sampled and declined")
            if sim.state_key(0) != from_world:
                failures.append(
                    "the sampled world depends on the real hidden state, not only on the seed"
                )
            sim.restore(0, real)
            _ = sim.sample(0, 1001)
            if sim.state_key(0) != world:
                failures.append("the same seed gave two different worlds")
            sim.restore(0, real)
            if sim.state_key(0) != state:
                failures.append("a snapshot taken before sampling no longer holds the real game")
    finally:
        sim.restore(0, real)
        sim.release(real)
    if public_view(sim.schema, sim.frame(0)) != shown:
        failures.append("restoring after a sample did not bring back the frame")
    return differed


def check_planning(
    mut sim: Sim, settings: Json, games: Int = 4, seed: Int = 0, max_steps: Int = 400
) raises -> Json:
    """Returns `{"capabilities": [...], "positions": N, "sampled_differently": N, "failures": [...]}`.
    An empty `failures` list means every declared planning promise held on the positions tried.
    Uses env 0 only and leaves it finished or mid-game."""
    var capability = Dict[String, Bool]()
    var declared = Json.array()
    var failures = List[String]()
    for name in planning_capabilities():
        capability[String(name)] = sim.has(String(name))
        if capability[String(name)]:
            declared.push(Json(String(name)))
    capability["snapshot_restore"] = sim.has("snapshot_restore")
    var players = sim.schema.path("players.max").i(1)
    var positions = 0
    var differed = 0
    for game in range(games):
        sim.reset(0, seed + game, settings)
        if game == 0:
            for name in planning_capabilities():
                if not capability[String(name)] and not _refused(sim, String(name)):
                    failures.append(
                        String("a call for the undeclared capability ", name, " was answered")
                    )
        for step in range(max_steps):
            var count = len(sim.frame(0).action_type)
            if count == 0:
                break
            if step % 5 == 0 and len(declared) > 0:
                differed += _position(sim, capability, players, failures)
                positions += 1
            var action = (step * 7 + game) % count
            if step % 3 != 0 and sim.has("reference_bot"):
                action = sim.reference(0)
            if sim.step(0, action).done:
                break
        if len(sim.frame(0).action_type) == 0:
            # A finished game: nothing to sample and no keys.
            if capability["sample_hidden"] and sim.sample(0, 1):
                failures.append("a finished game was sampled")
            if capability["state_key"] and sim.state_key(0) != 0:
                failures.append("state_key of a finished game is not 0")
            if capability["observation_key"] and sim.observation_key(0) != 0:
                failures.append("observation_key of a finished game is not 0")
    var unique = List[String]()
    for failure in failures:
        if failure not in unique:
            unique.append(failure)
    var listed = Json.array()
    for failure in unique:
        listed.push(Json(failure))
    var out = Json.obj()
    out.set("capabilities", declared)
    out.set("positions", Json(positions))
    out.set("sampled_differently", Json(differed))
    out.set("failures", listed)
    return out^
