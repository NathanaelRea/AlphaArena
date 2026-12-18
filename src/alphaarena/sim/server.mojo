from std.ffi import external_call
from std.memory import bitcast
from alphaarena.data import Json, Outcome
from alphaarena.frames import (
    bytes_text,
    text_bytes,
    encode_frame,
    word,
    long_word,
    put_word,
    put_long,
)
from alphaarena.sim import Sim
from .transport import (
    CLOSE_ON_EXEC,
    Stream,
    fd_close,
    ignore_sigpipe,
    socket_address,
    unix_socket,
)


def env_ids(
    payload: List[UInt8], count: Int, mut offset: Int
) raises -> List[Int]:
    if count > (len(payload) - offset) // 4:
        raise Error("Request is shorter than its environment count")
    var ids = List[Int]()
    for _ in range(count):
        ids.append(Int(Int32(word(payload, offset))))
    return ids^


def handle(mut sim: Sim, op: Int, payload: List[UInt8]) raises -> List[UInt8]:
    var result = List[UInt8]()
    var offset = 0
    if op == 11 or op == 12:
        var env = Int(Int32(word(payload, offset)))
        return text_bytes(
            sim.last_error(env) if op == 11 else sim.describe(env)
        )
    var count = Int(word(payload, offset))
    if op == 3 or op == 8 or op == 9 or op == 15:
        if count > (len(payload) - offset) // 8:
            raise Error("Request is shorter than its seed or handle count")
        var values = List[Int]()
        for _ in range(count):
            values.append(Int(long_word(payload, offset)))
        if op == 9:
            for value in values:
                sim.release(value)
            return result^
        var ids = env_ids(payload, count, offset)
        if op == 15:
            for i in range(count):
                put_word(result, UInt32(Int(sim.sample(ids[i], values[i]))))
            return result^
        if op == 8:
            for i in range(count):
                sim.restore(ids[i], values[i])
        else:
            var settings = (
                Json.parse(bytes_text(payload, offset)) if offset
                < len(payload) else Json.obj()
            )
            for i in range(count):
                sim.reset(ids[i], values[i], settings)
        return result^
    var ids = env_ids(payload, count, offset)
    if op == 4 or op == 6:
        var actions = env_ids(payload, count, offset)
        var outcomes = List[Outcome]()
        for i in range(count):
            outcomes.append(sim.step(ids[i], actions[i]))
        for outcome in outcomes:
            put_word(result, UInt32(Int(outcome.done)))
        for outcome in outcomes:
            put_word(result, UInt32(outcome.status))
        for outcome in outcomes:
            for score in outcome.scores:
                put_word(result, bitcast[DType.uint32](score))
        for outcome in outcomes:
            for value in outcome.scalars:
                put_word(result, bitcast[DType.uint32](value))
        if op == 4:
            return result^
    if op == 5 or op == 6:
        put_word(result, UInt32(count))
        for env in ids:
            encode_frame(sim.schema, sim.binary_frame(env), result)
    elif op == 7:
        put_word(result, UInt32(count))
        for env in ids:
            put_long(result, UInt64(sim.snapshot(env)))
    elif op == 10:
        for env in ids:
            put_word(result, UInt32(sim.reference(env)))
    elif op == 16 or op == 17:
        put_word(result, UInt32(count))
        for env in ids:
            put_long(
                result,
                sim.state_key(env) if op == 16 else sim.observation_key(env),
            )
    elif op == 18 or op == 19:
        var players = sim.schema.path("players.max").i(1)
        var rows = List[List[Float32]]()
        for env in ids:
            rows.append(sim.proof(env) if op == 18 else sim.heuristic(env))
        if op == 18:
            for row in rows:
                put_word(result, UInt32(Int(len(row) > 0)))
        for row in rows:
            for seat in range(players):
                put_word(
                    result,
                    bitcast[DType.uint32](
                        row[seat] if seat < len(row) else Float32(0)
                    ),
                )
    elif op == 13:
        var frames = Json.array()
        for env in ids:
            frames.push(sim.encode_json(env))
        return text_bytes(frames.dump())
    else:
        raise Error(String("Unknown simulator opcode ", op))
    return result^


def serve_stream(cfg: Json, stream: Stream, raw_schema: String) raises:
    var active: Optional[Sim] = None
    while True:
        var request = stream.read_message()
        var op = request[0]
        if op < 0:
            return
        var payload = request[1].copy()
        var result = List[UInt8]()
        try:
            if op == 1:
                result = text_bytes(raw_schema)
            elif op == 2:
                var offset = 0
                var count = Int(word(payload, offset))
                var modified = cfg.copy()
                var sim_cfg = cfg["simulator"]
                var options = sim_cfg["options"]
                if options.kind() != "object":
                    options = Json.obj()
                if offset < len(payload):
                    var extra = Json.parse(bytes_text(payload, offset))
                    for key in extra.keys():
                        options.set(key, extra[key])
                sim_cfg.set("options", options)
                sim_cfg.set("frames", Json(String("binary")))
                modified.set("simulator", sim_cfg)
                active = Sim(modified, count)
            elif op != 14:
                if not active:
                    raise Error("NEW must come before environment calls")
                result = handle(active.value(), op, payload)
        except error:
            stream.message(1, text_bytes(String(error)))
            continue
        stream.message(0, result)
        if op == 14:
            return


def serve(cfg: Json, path: String, stdio: Bool, once: Bool) raises:
    ignore_sigpipe()
    if stdio:
        var output = external_call["dup", Int32](Int32(1))
        if output < 0 or external_call["dup2", Int32](Int32(2), Int32(1)) < 0:
            fd_close(output)
            raise Error(
                "Could not reserve standard output for simulator messages"
            )
        var stream = Stream(0, output)
        var sim = Sim(cfg, 1)
        var raw_schema = sim.raw_schema.copy()
        _ = sim^
        serve_stream(cfg, stream, raw_schema)
        return
    var sim = Sim(cfg, 1)
    var raw_schema = sim.raw_schema.copy()
    _ = sim^
    var address = socket_address(path)
    var server = unix_socket()
    var name = path.copy()
    if (
        external_call["bind", Int32](
            server, address.unsafe_ptr(), UInt32(len(address))
        )
        != 0
    ):
        fd_close(server)
        raise Error(String("Could not bind simulator socket ", path))
    try:
        if external_call["listen", Int32](server, Int32(16)) != 0:
            raise Error("Could not listen on simulator socket")
        while True:
            var client = external_call["accept4", Int32](
                server, Int(0), Int(0), CLOSE_ON_EXEC
            )
            if client < 0:
                raise Error("Could not accept simulator connection")
            if once:
                serve_stream(cfg, Stream(client, client), raw_schema)
                break
            var pid = external_call["fork", Int32]()
            if pid == 0:
                fd_close(server)
                try:
                    serve_stream(cfg, Stream(client, client), raw_schema)
                except:
                    pass
                external_call["_exit", NoneType](Int32(0))
            fd_close(client)
            if pid < 0:
                raise Error("Could not start a simulator socket session")
            var status = Int32(0)
            while (
                external_call["waitpid", Int32](
                    Int32(-1), Pointer(to=status), Int32(1)
                )
                > 0
            ):
                pass
    finally:
        fd_close(server)
        var cstring = name.as_c_string_span()
        _ = external_call["unlink", Int32](cstring.ptr())
