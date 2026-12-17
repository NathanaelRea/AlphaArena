# Adapted from AlphaDefect (https://github.com/hmty-CHEN/AlphaDefect-Public, MIT, (c) 2026 Qiyue Chen), python/sts2rl/bridge.py at 51b6ccb.
"""Remote actor workers over TCP (`[train.bridge]`).

The learner (`Bridge`) listens on `bind:port`. Remote machines run `alphaarena actor CONFIG --connect
HOST:PORT --token-file F [--actors N]`; each actor process is one worker connection. Work is allocated
synchronously: at every update boundary the learner accepts the workers that connected meanwhile
(`accept_pending`), sends each one job (`submit`) and reads each one's encoded batch back (`receive`).

Every connection authenticates both ways with the shared secret in the token file (the same file on both
machines, never in the repository), using HMAC-SHA256 from libcrypto (loaded at run time):

1. server -> client: `AAB2` + 32-byte random server nonce
2. client -> server: HMAC(token, "aa-bridge-client" + server nonce) + 32-byte random client nonce
3. server -> client: status byte (1 accepted, 0 rejected and closed) + HMAC(token, "aa-bridge-server" +
   client nonce) when accepted
4. client -> server: HELLO message `{"protocol", "schema_hash"}`; server answers WELCOME `{"ok": true}`
   or `{"error": ...}` (then closes) when the model schemas differ.

After that every message is `AAB2` + tag (u32) + payload length (u64) + payload, little-endian:

- JOB (server -> client): u64 JSON length, job JSON, u64 weights length, weights file bytes, u64
  snapshot length, snapshot file bytes. The job's `weights` and `snapshot` paths are blanked on the wire;
  the client writes the bytes to files in its private temporary directory and points the job there
  (`snapshot` stays "" when no snapshot was sent).
- BATCH (client -> server): the worker's `encode_batch` bytes, returned verbatim by `Bridge.receive`.
- FAIL (client -> server): UTF-8 error text; the client exits after sending it.
- STOP (server -> client): the learner stopped; the client exits 0.

Nothing on the wire is executed or deserialized into anything but JSON and raw bytes.
"""
from std.ffi import external_call, OwnedDLHandle
from std.os import getenv
from std.sys import argv
from alphaarena.data import Json, Args, now
from alphaarena.frames import (
    put_word,
    word,
    put_long,
    long_word,
    text_bytes,
    bytes_text,
)
from alphaarena.schema import schema_hash
from alphaarena.train.actor import Worker
from alphaarena.train.wire import encode_batch

comptime MAGIC = UInt32(0x32424141)  # "AAB2"
comptime PROTOCOL = 2
comptime HELLO = UInt32(1)
comptime WELCOME = UInt32(2)
comptime JOB = UInt32(3)
comptime BATCH = UInt32(4)
comptime FAIL = UInt32(5)
comptime STOP = UInt32(6)
comptime MAX_JSON = 1 << 20
comptime MAX_BATCH = 1 << 31
comptime MAX_FILE = 1 << 34
comptime AUTH_TIMEOUT = 10.0  # seconds a new connection has to authenticate and say hello
comptime LOST_AFTER = 600.0  # remote workers give up after this long without a learner
comptime RETRY_MICROSECONDS = 2000000
comptime DEFAULT_WAIT = 600.0  # accept_pending(True) waits this long (train.bridge.wait_seconds)

comptime AF_UNSPEC = Int32(0)
comptime AF_INET = Int32(2)
comptime AF_INET6 = Int32(10)
comptime SOCK_STREAM = Int32(1)
comptime SOCK_NONBLOCK = Int32(0x800)
comptime SOCK_CLOEXEC = Int32(0x80000)
comptime SOL_SOCKET = Int32(1)
comptime SO_REUSEADDR = Int32(2)
comptime SO_KEEPALIVE = Int32(9)
comptime SO_RCVTIMEO = Int32(20)
comptime SO_SNDTIMEO = Int32(21)
comptime IPPROTO_TCP = Int32(6)
comptime TCP_NODELAY = Int32(1)
comptime TCP_KEEPIDLE = Int32(4)
comptime TCP_KEEPINTVL = Int32(5)
comptime TCP_KEEPCNT = Int32(6)
comptime AI_PASSIVE = Int32(1)
comptime AI_NUMERICSERV = Int32(0x400)
comptime MSG_PEEK = Int32(2)
comptime MSG_DONTWAIT = Int32(0x40)
comptime MSG_NOSIGNAL = Int32(0x4000)
comptime POLLIN = Int32(1)
comptime EINTR = Int32(4)
comptime EAGAIN = Int32(11)
comptime O_WRONLY = Int32(1)
comptime O_CREAT = Int32(0x40)
comptime O_TRUNC = Int32(0x200)
comptime O_NOFOLLOW = Int32(0x20000)
comptime O_CLOEXEC = Int32(0x80000)


# ---- small POSIX helpers ------------------------------------------------------------------------


def errno() -> Int32:
    return external_call["__errno_location", Pointer[Int32, MutAnyOrigin]]()[]


def c_text(value: String) -> List[UInt8]:
    var data = text_bytes(value)
    data.append(0)
    return data^


def close_fd(fd: Int32):
    if fd >= 0:
        _ = external_call["close", Int32](fd)


def set_int_option(fd: Int32, level: Int32, name: Int32, value: Int32):
    var v = List[Int32](length=1, fill=value)
    _ = external_call["setsockopt", Int32](
        fd, level, name, v.unsafe_ptr(), UInt32(4)
    )


def set_timeout(fd: Int32, seconds: Float64):
    """Receive and send timeout for a blocking socket (0: none)."""
    var tv = List[Int](length=2, fill=0)
    tv[0] = Int(seconds)
    tv[1] = Int((seconds - Float64(Int(seconds))) * 1e6)
    _ = external_call["setsockopt", Int32](
        fd, SOL_SOCKET, SO_RCVTIMEO, tv.unsafe_ptr(), UInt32(16)
    )
    _ = external_call["setsockopt", Int32](
        fd, SOL_SOCKET, SO_SNDTIMEO, tv.unsafe_ptr(), UInt32(16)
    )


def tune_stream(fd: Int32):
    """No Nagle delay; keepalive so a vanished peer ends a blocking read within about two minutes.
    """
    set_int_option(fd, IPPROTO_TCP, TCP_NODELAY, 1)
    set_int_option(fd, SOL_SOCKET, SO_KEEPALIVE, 1)
    set_int_option(fd, IPPROTO_TCP, TCP_KEEPIDLE, 60)
    set_int_option(fd, IPPROTO_TCP, TCP_KEEPINTVL, 10)
    set_int_option(fd, IPPROTO_TCP, TCP_KEEPCNT, 6)


def send_raw(fd: Int32, data: List[UInt8]) raises:
    var offset = 0
    while offset < len(data):
        var sent = external_call["send", Int](
            fd,
            data.unsafe_ptr().unsafe_offset(offset),
            len(data) - offset,
            MSG_NOSIGNAL,
        )
        if sent < 0:
            var code = errno()
            if code == EINTR:
                continue
            if code == EAGAIN:
                raise Error("bridge: send timed out")
            raise Error(
                String(
                    "bridge: connection lost while sending (errno ", code, ")"
                )
            )
        if sent == 0:
            raise Error("bridge: connection lost while sending")
        offset += sent


def recv_into(fd: Int32, mut data: List[UInt8]) raises:
    var offset = 0
    while offset < len(data):
        var got = external_call["recv", Int](
            fd,
            data.unsafe_ptr().unsafe_offset(offset),
            len(data) - offset,
            Int32(0),
        )
        if got < 0:
            var code = errno()
            if code == EINTR:
                continue
            if code == EAGAIN:
                raise Error("bridge: receive timed out")
            raise Error(
                String(
                    "bridge: connection lost while receiving (errno ", code, ")"
                )
            )
        if got == 0:
            raise Error("bridge: connection closed by the other side")
        offset += got


def recv_exact(fd: Int32, length: Int) raises -> List[UInt8]:
    var data = List[UInt8](length=length, fill=0)
    recv_into(fd, data)
    return data^


def recv_u64(fd: Int32) raises -> Int:
    var data = recv_exact(fd, 8)
    var offset = 0
    var value = long_word(data, offset)
    if value > UInt64(1 << 62):
        raise Error("bridge: length out of range")
    return Int(value)


def u64_bytes(value: Int) -> List[UInt8]:
    var data = List[UInt8]()
    put_long(data, UInt64(value))
    return data^


def send_header(fd: Int32, tag: UInt32, length: Int) raises:
    var data = List[UInt8]()
    put_word(data, MAGIC)
    put_word(data, tag)
    put_long(data, UInt64(length))
    send_raw(fd, data)


def send_message(fd: Int32, tag: UInt32, payload: List[UInt8]) raises:
    send_header(fd, tag, len(payload))
    send_raw(fd, payload)


def recv_header(fd: Int32) raises -> Tuple[UInt32, Int]:
    var data = recv_exact(fd, 16)
    var offset = 0
    if word(data, offset) != MAGIC:
        raise Error("bridge: bad message magic")
    var tag = word(data, offset)
    var length = long_word(data, offset)
    if length > UInt64(MAX_FILE) * 3:
        raise Error("bridge: message too large")
    return (tag, Int(length))


def send_json(fd: Int32, tag: UInt32, value: Json) raises:
    send_message(fd, tag, text_bytes(value.dump()))


def recv_json(fd: Int32, expected: UInt32) raises -> Json:
    var header = recv_header(fd)
    if header[0] != expected:
        raise Error(String("bridge: unexpected message ", header[0]))
    if header[1] > MAX_JSON:
        raise Error("bridge: JSON message too large")
    return Json.parse(bytes_text(recv_exact(fd, header[1])))


# ---- secrets ------------------------------------------------------------------------------------


def random_bytes(length: Int) raises -> List[UInt8]:
    var data = List[UInt8](length=length, fill=0)
    var offset = 0
    while offset < length:
        var got = external_call["getrandom", Int](
            data.unsafe_ptr().unsafe_offset(offset), length - offset, UInt32(0)
        )
        if got < 0:
            if errno() == EINTR:
                continue
            raise Error("bridge: getrandom failed")
        offset += got
    return data^


def hmac_sha256(
    key: List[UInt8], label: String, data: List[UInt8]
) raises -> List[UInt8]:
    var message = text_bytes(label)
    for byte in data:
        message.append(byte)
    var lib = OwnedDLHandle("libcrypto.so.3")
    var md = lib.call["EVP_sha256", Int]()
    var out = List[UInt8](length=32, fill=0)
    var n = UInt32(0)
    var result = lib.call["HMAC", Int](
        md,
        key.unsafe_ptr(),
        Int32(len(key)),
        message.unsafe_ptr(),
        len(message),
        out.unsafe_ptr(),
        Pointer(to=n),
    )
    if result == 0 or n != 32:
        raise Error("bridge: HMAC-SHA256 failed")
    return out^


def same_bytes(a: List[UInt8], b: List[UInt8]) -> Bool:
    """Constant-time comparison."""
    if len(a) != len(b):
        return False
    var diff = UInt8(0)
    for i in range(len(a)):
        diff |= a[i] ^ b[i]
    return diff == 0


def expand_home(path: String) -> String:
    if path == "~" or path.startswith("~/"):
        return getenv("HOME") + String(path[byte=1:])
    return path.copy()


def load_token(path: String) raises -> List[UInt8]:
    """The shared secret: the file's content without surrounding whitespace, at least 16 bytes
    (e.g. `openssl rand -hex 32 > bridge.token`)."""
    if path.byte_length() == 0:
        raise Error(
            "bridge: a token file is required (train.bridge.token_file /"
            " --token-file)"
        )
    var raw: List[UInt8]
    with open(expand_home(path), "r") as f:
        raw = f.read_bytes()
    var start = 0
    var end = len(raw)
    while start < end and (
        raw[start] == 32 or (raw[start] >= 9 and raw[start] <= 13)
    ):
        start += 1
    while end > start and (
        raw[end - 1] == 32 or (raw[end - 1] >= 9 and raw[end - 1] <= 13)
    ):
        end -= 1
    if end - start < 16:
        raise Error(
            String(path, ": the bridge token must be at least 16 bytes")
        )
    var token = List[UInt8]()
    for i in range(start, end):
        token.append(raw[i])
    return token^


# ---- addresses ----------------------------------------------------------------------------------


struct Address(Copyable, Movable):
    var family: Int32
    var raw: List[UInt8]

    def __init__(out self, family: Int32, var raw: List[UInt8]):
        self.family = family
        self.raw = raw^


def resolve(host: String, port: Int, passive: Bool) raises -> List[Address]:
    var hints = List[Int32](length=12, fill=0)  # struct addrinfo, 48 bytes
    hints[0] = AI_NUMERICSERV | (AI_PASSIVE if passive else Int32(0))
    hints[1] = AF_UNSPEC
    hints[2] = SOCK_STREAM
    var node = c_text(host)
    var service = c_text(String(port))
    var result = 0
    var node_address = Int(node.unsafe_ptr()) if host.byte_length() > 0 else 0
    var code = external_call["getaddrinfo", Int32](
        node_address,
        service.unsafe_ptr(),
        hints.unsafe_ptr(),
        Pointer(to=result),
    )
    _ = node^
    if code != 0 or result == 0:
        raise Error(String("bridge: cannot resolve ", host, ":", port))
    var found = List[Address]()
    var item = result
    while item != 0:
        var info = List[UInt8](length=48, fill=0)
        _ = external_call["memcpy", Int](info.unsafe_ptr(), item, 48)
        var offset = 4
        var family = Int32(Int(word(info, offset)))
        offset = 16
        var size = Int(word(info, offset))
        offset = 24
        var addr = Int(long_word(info, offset))
        offset = 40
        var next = Int(long_word(info, offset))
        if (
            (family == AF_INET or family == AF_INET6)
            and size > 0
            and size <= 128
            and addr != 0
        ):
            var raw = List[UInt8](length=size, fill=0)
            _ = external_call["memcpy", Int](raw.unsafe_ptr(), addr, size)
            found.append(Address(family, raw^))
        item = next
    external_call["freeaddrinfo", NoneType](result)
    if len(found) == 0:
        raise Error(String("bridge: no usable address for ", host))
    return found^


def peer_name(fd: Int32) -> String:
    var raw = List[UInt8](length=128, fill=0)
    var size = UInt32(128)
    if (
        external_call["getpeername", Int32](
            fd, raw.unsafe_ptr(), Pointer(to=size)
        )
        != 0
    ):
        return "unknown peer"
    var family = Int32(raw[0]) | (Int32(raw[1]) << 8)
    var out = List[UInt8](length=64, fill=0)
    var at = 4 if family == AF_INET else 8
    if (
        external_call["inet_ntop", Int](
            family,
            raw.unsafe_ptr().unsafe_offset(at),
            out.unsafe_ptr(),
            UInt32(64),
        )
        == 0
    ):
        return "unknown peer"
    var n = 0
    while n < 64 and out[n] != 0:
        n += 1
    var port = (Int(raw[2]) << 8) | Int(raw[3])
    return String(
        String(from_utf8_lossy=Span(unsafe_ptr=out.unsafe_ptr(), length=n)),
        ":",
        port,
    )


def poll_one(fd: Int32, timeout_ms: Int) -> Int32:
    """Returns revents (0 on timeout, -1 on error other than EINTR)."""
    var entry = List[Int32](
        length=2, fill=0
    )  # struct pollfd: fd, events | revents << 16
    entry[0] = fd
    entry[1] = POLLIN
    var r = external_call["poll", Int32](
        entry.unsafe_ptr(), UInt64(1), Int32(timeout_ms)
    )
    if r < 0:
        return 0 if errno() == EINTR else -1
    if r == 0:
        return 0
    return (entry[1] >> 16) & 0xFFFF


# ---- learner side -------------------------------------------------------------------------------


struct Bridge(Movable):
    """The learner's view of the remote workers. Disabled (no socket, zero workers) unless
    `train.bridge.enabled`. `port` is the bound port (`train.bridge.port = 0` picks a free one).
    """

    var enabled: Bool
    var listener: Int32
    var port: Int
    var token: List[UInt8]
    var schema_hash: String
    var wait_seconds: Float64
    var workers: List[Int32]
    var names: List[String]
    var n_auth_failed: Int

    def __init__(out self, cfg: Json, schema: Json) raises:
        self.enabled = cfg.path("train.bridge.enabled").b()
        self.listener = -1
        self.port = 0
        self.token = []
        self.schema_hash = schema_hash(schema)
        self.wait_seconds = cfg.path("train.bridge.wait_seconds").f(
            DEFAULT_WAIT
        )
        self.workers = []
        self.names = []
        self.n_auth_failed = 0
        if not self.enabled:
            return
        self.token = load_token(cfg.path("train.bridge.token_file").s())
        var host = cfg.path("train.bridge.bind").s("0.0.0.0")
        var port = cfg.path("train.bridge.port").i(47800)
        var error = String("")
        for address in resolve(host, port, True):
            var fd = external_call["socket", Int32](
                address.family,
                SOCK_STREAM | SOCK_NONBLOCK | SOCK_CLOEXEC,
                Int32(0),
            )
            if fd < 0:
                error = "cannot open socket"
                continue
            set_int_option(fd, SOL_SOCKET, SO_REUSEADDR, 1)
            if (
                external_call["bind", Int32](
                    fd, address.raw.unsafe_ptr(), UInt32(len(address.raw))
                )
                != 0
            ):
                error = String("cannot bind (errno ", errno(), ")")
                close_fd(fd)
                continue
            if external_call["listen", Int32](fd, Int32(64)) != 0:
                error = String("cannot listen (errno ", errno(), ")")
                close_fd(fd)
                continue
            self.listener = fd
            break
        if self.listener < 0:
            raise Error(String("bridge: ", host, ":", port, ": ", error))
        var raw = List[UInt8](length=128, fill=0)
        var size = UInt32(128)
        _ = external_call["getsockname", Int32](
            self.listener, raw.unsafe_ptr(), Pointer(to=size)
        )
        self.port = (Int(raw[2]) << 8) | Int(raw[3])
        print(String("bridge: listening on ", host, ":", self.port))

    def __deinit__(deinit self):
        for fd in self.workers:
            close_fd(fd)
        close_fd(self.listener)

    def count(self) -> Int:
        return len(self.workers)

    def accept_pending(mut self, wait_for_one: Bool) raises -> Int:
        """Drops workers whose connection ended, accepts and authenticates every connection waiting, and
        returns the number of connected workers. With `wait_for_one` and no worker, blocks until one
        connects or `train.bridge.wait_seconds` (default 600) pass; it then returns 0.
        """
        if not self.enabled or self.listener < 0:
            return 0
        self.prune()
        var deadline = now() + self.wait_seconds
        while True:
            var timeout_ms = 0
            var waiting = wait_for_one and len(self.workers) == 0
            if waiting:
                var left = deadline - now()
                if left <= 0:
                    break
                timeout_ms = Int(min(left, 1.0) * 1000) + 1
            var events = poll_one(self.listener, timeout_ms)
            if events < 0:
                raise Error("bridge: poll failed on the listening socket")
            if events == 0:
                if waiting:
                    continue
                break
            var fd = external_call["accept4", Int32](
                self.listener, 0, 0, SOCK_CLOEXEC
            )
            if fd < 0:
                continue
            var name = peer_name(fd)
            try:
                if self.handshake(fd):
                    self.workers.append(fd)
                    self.names.append(name)
                    print(
                        String(
                            "bridge: worker connected from ",
                            name,
                            " (",
                            len(self.workers),
                            " connected)",
                        )
                    )
                else:
                    close_fd(fd)
            except e:
                print(String("bridge: ", name, ": ", e))
                close_fd(fd)
        return len(self.workers)

    def handshake(mut self, fd: Int32) raises -> Bool:
        set_timeout(fd, AUTH_TIMEOUT)
        tune_stream(fd)
        var nonce = random_bytes(32)
        var hello = List[UInt8]()
        put_word(hello, MAGIC)
        for byte in nonce:
            hello.append(byte)
        send_raw(fd, hello)
        var answer = recv_exact(fd, 64)
        var mac = List[UInt8]()
        var client_nonce = List[UInt8]()
        for i in range(32):
            mac.append(answer[i])
            client_nonce.append(answer[32 + i])
        if not same_bytes(
            mac, hmac_sha256(self.token, "aa-bridge-client", nonce)
        ):
            self.n_auth_failed += 1
            print(String("bridge: ", peer_name(fd), " failed authentication"))
            send_raw(fd, List[UInt8](length=1, fill=0))
            return False
        var proof = List[UInt8](length=1, fill=1)
        for byte in hmac_sha256(self.token, "aa-bridge-server", client_nonce):
            proof.append(byte)
        send_raw(fd, proof)
        var info = recv_json(fd, HELLO)
        var reply = Json.obj()
        if info["protocol"].i() != PROTOCOL:
            reply.set("error", Json(String("bridge protocol mismatch")))
        elif info["schema_hash"].s() != self.schema_hash:
            reply.set(
                "error",
                Json(
                    String(
                        "model schema ",
                        info["schema_hash"].s(),
                        " differs from the learner's ",
                        self.schema_hash,
                        (
                            ": run the same game version and hint settings on"
                            " both machines"
                        ),
                    )
                ),
            )
        else:
            reply.set("ok", Json(True))
        send_json(fd, WELCOME, reply)
        if reply.has("error"):
            print(
                String(
                    "bridge: rejected ", peer_name(fd), ": ", reply["error"].s()
                )
            )
            return False
        set_timeout(fd, 0)
        return True

    def prune(mut self):
        """Removes workers that are closed or misbehaving (idle workers must not send anything).
        """
        var i = 0
        while i < len(self.workers):
            var fd = self.workers[i]
            var alive = fd >= 0
            if alive:
                var events = poll_one(fd, 0)
                if events != 0:
                    var probe = List[UInt8](length=1, fill=0)
                    var got = external_call["recv", Int](
                        fd, probe.unsafe_ptr(), 1, MSG_PEEK | MSG_DONTWAIT
                    )
                    alive = got < 0 and errno() == EAGAIN
            if alive:
                i += 1
                continue
            if fd >= 0:
                close_fd(fd)
            print(String("bridge: worker ", self.names[i], " disconnected"))
            _ = self.workers.pop(i)
            _ = self.names.pop(i)

    def drop(mut self, index: Int):
        """Closes a failed worker; it is removed from the list at the next `accept_pending`.
        """
        close_fd(self.workers[index])
        self.workers[index] = -1

    def checked(self, index: Int) raises -> Int32:
        if index < 0 or index >= len(self.workers):
            raise Error(String("bridge: no remote worker ", index))
        if self.workers[index] < 0:
            raise Error(
                String(
                    "bridge: remote worker ",
                    index,
                    " (",
                    self.names[index],
                    ") is disconnected",
                )
            )
        return self.workers[index]

    def submit(mut self, index: Int, job: Json) raises:
        """Sends `job` with the bytes of its `weights` file and `snapshot` file (if any).
        """
        var fd = self.checked(index)
        var weights: List[UInt8]
        with open(job["weights"].s(), "r") as f:
            weights = f.read_bytes()
        var snapshot = List[UInt8]()
        var snapshot_path = job["snapshot"].s()
        if snapshot_path.byte_length() > 0:
            with open(snapshot_path, "r") as f:
                snapshot = f.read_bytes()
        var wire = job.copy()
        wire.set("weights", Json(String("")))
        wire.set("snapshot", Json(String("")))
        var text = text_bytes(wire.dump())
        try:
            send_header(fd, JOB, 24 + len(text) + len(weights) + len(snapshot))
            send_raw(fd, u64_bytes(len(text)))
            send_raw(fd, text)
            send_raw(fd, u64_bytes(len(weights)))
            send_raw(fd, weights)
            send_raw(fd, u64_bytes(len(snapshot)))
            send_raw(fd, snapshot)
        except e:
            var name = self.names[index].copy()
            self.drop(index)
            raise Error(
                String("bridge: remote worker ", index, " (", name, "): ", e)
            )

    def receive(mut self, index: Int) raises -> List[UInt8]:
        """Blocks for the worker's batch (its `encode_batch` bytes, not validated here). A worker error
        or a lost connection raises and drops the worker."""
        var fd = self.checked(index)
        var message: String
        try:
            var header = recv_header(fd)
            if header[0] == BATCH:
                if header[1] > MAX_BATCH:
                    raise Error("batch too large")
                return recv_exact(fd, header[1])
            if header[0] == FAIL and header[1] <= MAX_JSON:
                message = String(
                    "failed: ", bytes_text(recv_exact(fd, header[1]))
                )
            else:
                message = String("unexpected message ", header[0])
        except e:
            message = String(e)
        var name = self.names[index].copy()
        self.drop(index)
        raise Error(
            String("bridge: remote worker ", index, " (", name, ") ", message)
        )

    def close(mut self):
        """Tells every worker that the learner stopped and closes all sockets. Idempotent.
        """
        for i in range(len(self.workers)):
            var fd = self.workers[i]
            if fd >= 0:
                try:
                    set_timeout(fd, 5.0)
                    send_header(fd, STOP, 0)
                except:
                    pass
                close_fd(fd)
        self.workers.clear()
        self.names.clear()
        close_fd(self.listener)
        self.listener = -1


# ---- remote side --------------------------------------------------------------------------------


def make_private_dir() raises -> String:
    var base = getenv("TMPDIR", "/tmp")
    if base.byte_length() == 0:
        base = "/tmp"
    var template = c_text(base + "/alphaarena-actor-XXXXXX")
    if external_call["mkdtemp", Int](template.unsafe_ptr()) == 0:
        raise Error(
            "bridge: cannot create a private temporary directory in " + base
        )
    _ = template.pop()
    return bytes_text(template)


def write_private(path: String, data: List[UInt8]) raises:
    var name = c_text(path)
    var fd = external_call["openat", Int32](
        Int32(-100),
        name.unsafe_ptr(),
        O_WRONLY | O_CREAT | O_TRUNC | O_NOFOLLOW | O_CLOEXEC,
        UInt32(0o600),
    )
    if fd < 0:
        raise Error("bridge: cannot write " + path)
    var offset = 0
    while offset < len(data):
        var written = external_call["write", Int](
            fd, data.unsafe_ptr().unsafe_offset(offset), len(data) - offset
        )
        if written <= 0:
            if written < 0 and errno() == EINTR:
                continue
            close_fd(fd)
            raise Error("bridge: cannot write " + path)
        offset += written
    close_fd(fd)


def remove_path(path: String, directory: Bool = False):
    var name = c_text(path)
    if directory:
        _ = external_call["rmdir", Int32](name.unsafe_ptr())
    else:
        _ = external_call["unlink", Int32](name.unsafe_ptr())


struct Remote(Movable):
    """One worker's authenticated connection to the learner. Job files live in a private (0700)
    temporary directory removed when the connection is dropped."""

    var fd: Int32
    var dir: String
    var rejected: Bool

    def __init__(out self):
        self.fd = -1
        self.dir = ""
        self.rejected = False

    def __deinit__(deinit self):
        close_fd(self.fd)
        if self.dir.byte_length() > 0:
            remove_path(self.dir + "/weights.aa")
            remove_path(self.dir + "/snapshot.aa")
            remove_path(self.dir, True)

    def open(
        mut self, host: String, port: Int, token: List[UInt8], hash: String
    ) raises:
        """Connects, authenticates both ways and checks the schema. Sets `rejected` before raising when
        retrying cannot help (wrong token, different schema or protocol)."""
        var error = String("connection refused")
        for address in resolve(host, port, False):
            var fd = external_call["socket", Int32](
                address.family, SOCK_STREAM | SOCK_CLOEXEC, Int32(0)
            )
            if fd < 0:
                continue
            set_timeout(fd, 30.0)
            if (
                external_call["connect", Int32](
                    fd, address.raw.unsafe_ptr(), UInt32(len(address.raw))
                )
                == 0
            ):
                self.fd = fd
                break
            error = String("errno ", errno())
            close_fd(fd)
        if self.fd < 0:
            raise Error(
                String(
                    "bridge: cannot connect to ",
                    host,
                    ":",
                    port,
                    " (",
                    error,
                    ")",
                )
            )
        tune_stream(self.fd)
        set_timeout(
            self.fd, LOST_AFTER
        )  # the learner accepts new workers only between updates
        var hello = recv_exact(self.fd, 36)
        set_timeout(self.fd, 30.0)
        var offset = 0
        if word(hello, offset) != MAGIC:
            self.rejected = True
            raise Error(
                String(
                    host,
                    ":",
                    port,
                    " is not an alphaarena bridge (or a different version)",
                )
            )
        var nonce = List[UInt8]()
        for i in range(4, 36):
            nonce.append(hello[i])
        var client_nonce = random_bytes(32)
        var answer = hmac_sha256(token, "aa-bridge-client", nonce)
        for byte in client_nonce:
            answer.append(byte)
        send_raw(self.fd, answer)
        var status = recv_exact(self.fd, 1)
        if status[0] != 1:
            self.rejected = True
            raise Error(
                "bridge: the learner rejected this token (token files differ)"
            )
        if not same_bytes(
            recv_exact(self.fd, 32),
            hmac_sha256(token, "aa-bridge-server", client_nonce),
        ):
            self.rejected = True
            raise Error(
                "bridge: the learner failed to prove it holds the token"
            )
        var info = Json.obj()
        info.set("protocol", Json(PROTOCOL))
        info.set("schema_hash", Json(hash))
        send_json(self.fd, HELLO, info)
        var reply = recv_json(self.fd, WELCOME)
        if not reply["ok"].b():
            self.rejected = True
            raise Error(
                String(
                    "bridge: the learner refused this worker: ",
                    reply["error"].s(),
                )
            )
        set_timeout(self.fd, 0)

    def next_job(mut self) raises -> Json:
        """Blocks for the next job and writes its files; returns null when the learner stopped.
        """
        var header = recv_header(self.fd)
        if header[0] == STOP:
            return Json()
        if header[0] != JOB:
            raise Error(String("bridge: unexpected message ", header[0]))
        var left = header[1]
        var size = recv_u64(self.fd)
        if size > MAX_JSON or size + 8 > left:
            raise Error("bridge: bad job header")
        var job = Json.parse(bytes_text(recv_exact(self.fd, size)))
        left -= 8 + size
        if self.dir.byte_length() == 0:
            self.dir = make_private_dir()
        var paths = List[String]()
        paths.append(self.dir + "/weights.aa")
        paths.append(self.dir + "/snapshot.aa")
        for k in range(2):
            if left < 8:
                raise Error("bridge: truncated job")
            size = recv_u64(self.fd)
            if size > MAX_FILE or size + 8 > left:
                raise Error("bridge: bad job file size")
            left -= 8 + size
            if k == 1 and size == 0:
                remove_path(paths[1])
                job.set("snapshot", Json(String("")))
                continue
            write_private(paths[k], recv_exact(self.fd, size))
            job.set("weights" if k == 0 else "snapshot", Json(paths[k]))
        if left != 0:
            raise Error("bridge: job length mismatch")
        return job^

    def send_batch(self, data: List[UInt8]) raises:
        send_message(self.fd, BATCH, data)

    def send_failure(self, message: String):
        try:
            set_timeout(self.fd, 10.0)
            send_message(self.fd, FAIL, text_bytes(message))
        except:
            pass


def split_target(target: String) raises -> Tuple[String, Int]:
    """HOST:PORT, with [IPv6]:PORT accepted."""
    var colon = target.rfind(":")
    if colon <= 0 or colon == target.byte_length() - 1:
        raise Error(String("--connect expects HOST:PORT, got '", target, "'"))
    var host = String(target[byte=:colon])
    var port_text = String(target[byte = colon + 1 :])
    for byte in port_text.as_bytes():
        if byte < 48 or byte > 57:
            raise Error(
                String("--connect expects HOST:PORT, got '", target, "'")
            )
    if host.startswith("[") and host.endswith("]"):
        var inner = String(host[byte = 1 : host.byte_length() - 1])
        host = inner^
    var port = atol(port_text)
    if port <= 0 or port > 65535:
        raise Error(String("--connect: bad port ", port))
    return (host^, port)


def run_worker(
    host: String, port: Int, token: List[UInt8], cfg: Json
) raises -> Int:
    var worker = Worker(cfg)
    var hash = schema_hash(worker.schema)
    var last_ok = now()
    var jobs = 0
    while True:
        var remote = Remote()
        try:
            remote.open(host, port, token, hash)
        except e:
            if remote.rejected:
                print(String("alphaarena actor: ", e))
                return 1
            if now() - last_ok > LOST_AFTER:
                print(
                    String(
                        "alphaarena actor: no learner for 600 s: stopping (",
                        e,
                        ")",
                    )
                )
                return 1
            _ = external_call["usleep", Int32](UInt32(RETRY_MICROSECONDS))
            continue
        print(String("alphaarena actor: connected to ", host, ":", port))
        try:
            while True:
                var job = remote.next_job()
                if job.kind() == "null":
                    print(
                        String(
                            "alphaarena actor: the learner stopped after ",
                            jobs,
                            " jobs",
                        )
                    )
                    return 0
                var data: List[UInt8]
                try:
                    var batch = worker.collect(job)
                    data = encode_batch(worker.schema, batch)
                except e:
                    remote.send_failure(String(e))
                    print(String("alphaarena actor: worker failed: ", e))
                    return 1
                remote.send_batch(data)
                jobs += 1
        except e:
            print(String("alphaarena actor: ", e, "; reconnecting"))
            last_ok = now()


def spawn_actors(count: Int) raises -> Int:
    """Re-runs this executable once per actor with `--actors 1` and waits for all of them; the first
    failure stops the others. (Needs a built binary: `mojo run` cannot be re-executed this way.)
    """
    var args = List[String]()
    var raw = argv()
    var skip = False
    for i in range(len(raw)):
        var item = String(raw[i])
        if skip:
            skip = False
            continue
        if item == "--actors":
            skip = True
            continue
        if item.startswith("--actors="):
            continue
        args.append(item^)
    args.append("--actors")
    args.append("1")
    var texts = List[List[UInt8]]()
    for item in args:
        texts.append(c_text(item))
    var pointers = List[Int]()
    for i in range(len(texts)):
        pointers.append(Int(texts[i].unsafe_ptr()))
    pointers.append(0)
    var program = c_text("/proc/self/exe")
    var children = List[Int32]()
    for _ in range(count):
        var pid = external_call["fork", Int32]()
        if pid == 0:
            _ = external_call["execv", Int32](
                program.unsafe_ptr(), pointers.unsafe_ptr()
            )
            external_call["_exit", NoneType](Int32(127))
        if pid < 0:
            for child in children:
                _ = external_call["kill", Int32](child, Int32(15))
            raise Error("alphaarena actor: fork failed")
        children.append(pid)
    print(String("alphaarena actor: started ", count, " actor processes"))
    var rc = 0
    var left = len(children)
    while left > 0:
        var status = Int32(0)
        var pid = external_call["waitpid", Int32](
            Int32(-1), Pointer(to=status), Int32(0)
        )
        if pid < 0:
            if errno() == EINTR:
                continue
            break
        left -= 1
        if status != 0 and rc == 0:
            rc = 1
            for child in children:
                if child != pid:
                    _ = external_call["kill", Int32](child, Int32(15))
    _ = texts^
    _ = program^
    return rc


def actor_command(args: Args, cfg: Json) raises -> Int:
    """`alphaarena actor CONFIG --connect HOST:PORT --token-file F [--actors N]`: runs N remote workers
    for a learner with `[train.bridge] enabled`."""
    if not args.has("--connect"):
        raise Error("alphaarena actor: --connect HOST:PORT is required")
    var target = split_target(args.get("--connect"))
    var token = load_token(
        args.get("--token-file", cfg.path("train.bridge.token_file").s())
    )
    var count = atol(
        args.get("--actors", String(max(1, cfg.path("train.n_actors").i(1))))
    )
    if count < 1:
        raise Error("alphaarena actor: --actors must be at least 1")
    if count > 1:
        return spawn_actors(count)
    return run_worker(target[0], target[1], token, cfg)
