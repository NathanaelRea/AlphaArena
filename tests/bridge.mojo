from std.ffi import external_call
from std.testing import assert_equal, assert_true, assert_raises
from alphaarena.data import Json, write_text, mkdir
from alphaarena.frames import text_bytes, bytes_text
from alphaarena.schema import schema_hash
from alphaarena.train.bridge import Bridge, Remote, load_token, make_private_dir, remove_path, split_target

comptime TOKEN = "0123456789abcdef0123456789abcdef"


def schema(name: String) -> Json:
    var s = Json.obj()
    s.set("game", Json(name))
    return s^


def config(token_file: String) -> Json:
    var bridge = Json.obj()
    bridge.set("enabled", Json(True))
    bridge.set("bind", Json(String("127.0.0.1")))
    bridge.set("port", Json(0))
    bridge.set("token_file", Json(token_file))
    bridge.set("wait_seconds", Json(Float64(20)))
    var train = Json.obj()
    train.set("bridge", bridge)
    var cfg = Json.obj()
    cfg.set("train", train)
    return cfg^


def read_all(path: String) raises -> List[UInt8]:
    with open(path, "r") as f:
        return f.read_bytes()


def child_exit(code: Int):
    external_call["_exit", NoneType](Int32(code))


def echo_worker(port: Int, token_text: String, hash: String, jobs: Int) -> Int:
    """Child process: answers each job with weights + "|" + snapshot + "|" + job JSON."""
    try:
        var token = text_bytes(token_text)
        var remote = Remote()
        remote.open("127.0.0.1", port, token, hash)
        for _ in range(jobs):
            var job = remote.next_job()
            if job.kind() == "null":
                return 3
            var out = read_all(job["weights"].s())
            out.append(124)
            if job["snapshot"].s().byte_length() > 0:
                for b in read_all(job["snapshot"].s()):
                    out.append(b)
            out.append(124)
            for b in text_bytes(job.dump()):
                out.append(b)
            remote.send_batch(out)
        var last = remote.next_job()
        if last.kind() != "null":
            return 4
        return 0
    except e:
        print("child:", e)
        return 2


def rejected_worker(port: Int, token_text: String, hash: String) -> Int:
    var remote = Remote()
    try:
        remote.open("127.0.0.1", port, text_bytes(token_text), hash)
    except e:
        return 0 if remote.rejected else 5
    return 6


def failing_worker(port: Int, token_text: String, hash: String) -> Int:
    try:
        var remote = Remote()
        remote.open("127.0.0.1", port, text_bytes(token_text), hash)
        _ = remote.next_job()
        remote.send_failure("boom")
        return 0
    except:
        return 2


def wait_child(pid: Int32) -> Int:
    var status = Int32(0)
    _ = external_call["waitpid", Int32](pid, Pointer(to=status), Int32(0))
    return Int((status >> 8) & 0xFF) if (status & 0x7F) == 0 else 100


def fork() -> Int32:
    return external_call["fork", Int32]()


def main() raises:
    var dir = make_private_dir()
    var token_file = dir + "/bridge.token"
    write_text(token_file, String(TOKEN, "\n"))
    assert_equal(len(load_token(token_file)), 32)
    write_text(dir + "/short.token", "short")
    with assert_raises():
        _ = load_token(dir + "/short.token")
    var target = split_target("[::1]:47800")
    assert_equal(target[0], "::1")
    assert_equal(target[1], 47800)
    with assert_raises():
        _ = split_target("host")

    # disabled bridge: no socket, no workers
    var off = Bridge(Json.obj(), schema("toy"))
    assert_equal(off.accept_pending(False), 0)
    off.close()

    var model = schema("toy")
    var hash = schema_hash(model)
    var bridge = Bridge(config(token_file), model)
    assert_true(bridge.port > 0)
    assert_equal(bridge.accept_pending(False), 0)

    # wrong token and wrong schema are rejected; the bridge stays empty
    var bad = fork()
    if bad == 0:
        child_exit(rejected_worker(bridge.port, "ffffffffffffffffffffffffffffffff", hash))
    var other = fork()
    if other == 0:
        child_exit(rejected_worker(bridge.port, TOKEN, schema_hash(schema("other"))))
    _ = external_call["usleep", Int32](UInt32(300000))
    assert_equal(bridge.accept_pending(False), 0)
    assert_equal(wait_child(bad), 0)
    assert_equal(wait_child(other), 0)
    assert_equal(bridge.n_auth_failed, 1)

    # two echo workers, two jobs each
    var first = fork()
    if first == 0:
        child_exit(echo_worker(bridge.port, TOKEN, hash, 2))
    var count = bridge.accept_pending(True)
    assert_true(count >= 1)
    var second = fork()
    if second == 0:
        child_exit(echo_worker(bridge.port, TOKEN, hash, 2))
    while count < 2:
        _ = external_call["usleep", Int32](UInt32(50000))
        count = bridge.accept_pending(False)
    assert_equal(count, 2)

    var weights = dir + "/weights.aa"
    var snapshot = dir + "/snapshot.aa"
    var big = String("")
    for i in range(20000):
        big += String(i % 10)
    write_text(weights, String("W", big))
    write_text(snapshot, "SNAP")
    for round in range(2):
        for i in range(2):
            var job = Json.obj()
            job.set("version", Json(round + 1))
            job.set("start", Json(1000 * i))
            job.set("stride", Json(2))
            job.set("target", Json(64))
            job.set("weights", Json(weights))
            job.set("snapshot", Json(snapshot if round == 1 else String("")))
            bridge.submit(i, job)
        for i in range(2):
            var text = bytes_text(bridge.receive(i))
            var parts = text.split("|")
            assert_equal(len(parts), 3)
            assert_equal(String(parts[0]), String("W", big))
            assert_equal(String(parts[1]), "SNAP" if round == 1 else "")
            var echoed = Json.parse(String(parts[2]))
            assert_equal(echoed["start"].i(), 1000 * i)
            assert_equal(echoed["version"].i(), round + 1)
            assert_true(echoed["weights"].s().startswith("/"))
            assert_true(echoed["weights"].s() != weights)

    # a failing worker raises on receive and is dropped at the next boundary
    var failing = fork()
    if failing == 0:
        child_exit(failing_worker(bridge.port, TOKEN, hash))
    while count < 3:
        _ = external_call["usleep", Int32](UInt32(50000))
        count = bridge.accept_pending(False)
    var job = Json.obj()
    job.set("weights", Json(weights))
    job.set("snapshot", Json(String("")))
    bridge.submit(2, job)
    with assert_raises(contains="boom"):
        _ = bridge.receive(2)
    with assert_raises():
        bridge.submit(2, job)
    assert_equal(wait_child(failing), 0)
    assert_equal(bridge.accept_pending(False), 2)

    bridge.close()
    assert_equal(wait_child(first), 0)
    assert_equal(wait_child(second), 0)
    for name in ["bridge.token", "short.token", "weights.aa", "snapshot.aa"]:
        remove_path(dir + "/" + name)
    remove_path(dir, True)
    print("bridge ok")
