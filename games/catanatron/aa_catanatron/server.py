"""Out-of-process server for the adapter (docs/protocol.md section 6).

    python -m aa_catanatron.server --stdio               talk on stdin/stdout
    python -m aa_catanatron.server --socket PATH [--once] listen on a Unix socket, one simulator per connection

Messages are little-endian. Request: u32 length (of what follows), u32 opcode, payload.
Response: u32 length, u32 status (0 ok, 1 error with a UTF-8 message as payload), payload.
"""

import os
import socket
import stat
import struct
import sys
import threading

SCHEMA, NEW, RESET, STEP, ENCODE, STEP_ENCODE, SNAPSHOT, RESTORE, RELEASE = range(1, 10)
REFERENCE, LAST_ERROR, DESCRIBE, ENCODE_JSON, CLOSE = range(10, 15)
PLANNING = range(15, 20)  # sample_hidden and the other planning calls: not declared, so refused
MAX_MESSAGE = 1 << 28


class Payload:
    def __init__(self, data):
        self.data = data
        self.pos = 0

    def take(self, fmt, count):
        size = struct.calcsize("<" + fmt) * count
        if count < 0 or self.pos + size > len(self.data):
            raise ValueError("request payload too short")
        values = struct.unpack_from("<%d%s" % (count, fmt), self.data, self.pos)
        self.pos += size
        return values

    def count(self):
        n = self.take("I", 1)[0]
        if 4 * n > len(self.data):
            raise ValueError("request payload too short")
        return n

    def ids(self):
        return self.take("i", self.count())

    def text(self):
        text = self.data[self.pos:].decode("utf-8")
        self.pos = len(self.data)
        return text


def step_payload(sim_module, sim, payload):
    n = payload.count()
    env_ids = payload.take("i", n)
    actions = payload.take("i", n)
    results = sim.step_many(env_ids, actions)
    scores = [value for result in results for value in result[2]]
    scalars = [value for result in results for value in result[3]]
    out = struct.pack("<%di" % (2 * n), *[r[0] for r in results], *[r[1] for r in results])
    out += struct.pack("<%df" % len(scores), *scores) + struct.pack("<%df" % len(scalars), *scalars)
    return out, env_ids


def handle(sim_module, holder, opcode, payload):
    if opcode == SCHEMA:
        return sim_module.SCHEMA_JSON.encode()
    if opcode == NEW:
        n = payload.take("I", 1)[0]
        holder[0] = sim_module.Sim(n, payload.text())
        return b""
    if opcode == CLOSE:
        return b""
    sim = holder[0]
    if sim is None:
        raise ValueError("NEW must come before this call")
    if opcode == RESET:
        n = payload.count()
        seeds = payload.take("Q", n)
        sim.reset_many(payload.take("i", n), seeds, payload.text())
        return b""
    if opcode == STEP:
        return step_payload(sim_module, sim, payload)[0]
    if opcode == ENCODE:
        return sim.encode_frames(payload.ids())
    if opcode == STEP_ENCODE:
        out, env_ids = step_payload(sim_module, sim, payload)
        return out + sim.encode_frames(env_ids)
    if opcode == SNAPSHOT:
        handles = sim.snapshot_many(payload.ids())
        return struct.pack("<I%dQ" % len(handles), len(handles), *handles)
    if opcode == RESTORE:
        n = payload.count()
        handles = payload.take("Q", n)
        sim.restore_many(payload.take("i", n), handles)
        return b""
    if opcode == RELEASE:
        sim.release_many(payload.take("Q", payload.count()))
        return b""
    if opcode == REFERENCE:
        actions = sim.reference_actions(payload.ids())
        return struct.pack("<%di" % len(actions), *actions)
    if opcode == LAST_ERROR:
        env_id = payload.take("i", 1)[0]
        return (holder[1] if env_id < 0 else sim.last_error(env_id)).encode()
    if opcode == DESCRIBE:
        return sim.describe(payload.take("i", 1)[0]).encode()
    if opcode == ENCODE_JSON:
        return sim.encode_json(payload.ids()).encode()
    if opcode in PLANNING:
        raise ValueError(f"opcode {opcode} needs a planning capability this simulator does not declare")
    raise ValueError(f"unknown opcode {opcode}")


def read_exact(stream, size):
    chunks = []
    while size > 0:
        chunk = stream.read(size)
        if not chunk:
            return None
        chunks.append(chunk)
        size -= len(chunk)
    return b"".join(chunks)


def serve(reader, writer):
    """Serves one connection (one simulator) until CLOSE or end of input."""
    from . import sim as sim_module

    holder = [None, ""]  # the simulator, the last call error
    while True:
        head = read_exact(reader, 4)
        if head is None:
            return
        length = struct.unpack("<I", head)[0]
        if length < 4 or length > MAX_MESSAGE:
            raise OSError("invalid request length")
        message = read_exact(reader, length)
        if message is None:
            raise OSError("request cut short")
        opcode = struct.unpack_from("<I", message)[0]
        try:
            status, body = 0, handle(sim_module, holder, opcode, Payload(message[4:]))
        except Exception as error:  # a call error is answered, never raised across the connection
            holder[1] = str(error) or repr(error)
            status, body = 1, holder[1].encode()
        writer.write(struct.pack("<II", 4 + len(body), status) + body)
        writer.flush()
        if opcode == CLOSE:
            return


def remove_socket(path):
    try:
        if stat.S_ISSOCK(os.lstat(path).st_mode):
            os.unlink(path)
    except FileNotFoundError:
        pass


def listen(path, once):
    remove_socket(path)
    listener = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    listener.bind(path)
    listener.listen()
    try:
        while True:
            connection, _ = listener.accept()

            def run(connection=connection):
                with connection, connection.makefile("rb") as reader, connection.makefile("wb") as writer:
                    try:
                        serve(reader, writer)
                    except OSError as error:
                        print(f"catanatron-server: connection ended: {error}", file=sys.stderr)

            if once:
                run()
                return
            threading.Thread(target=run, daemon=True).start()
    finally:
        listener.close()
        remove_socket(path)


def main(argv=None):
    args = list(sys.argv[1:] if argv is None else argv)
    if args == ["--stdio"]:
        # Only messages may reach stdout: keep the real stdout for them and point fd 1 at stderr, so a
        # stray print from any library cannot corrupt the stream.
        writer = os.fdopen(os.dup(1), "wb")
        os.dup2(2, 1)
        sys.stdout = sys.stderr
        serve(sys.stdin.buffer, writer)
    elif len(args) in (2, 3) and args[0] == "--socket" and args[2:] in ([], ["--once"]):
        listen(args[1], len(args) == 3)
    else:
        print("usage: catanatron-server (--stdio | --socket PATH [--once])", file=sys.stderr)
        return 2
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main())
    except OSError as error:
        print(f"catanatron-server: {error}", file=sys.stderr)
        sys.exit(1)
