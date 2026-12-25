from std.ffi import external_call
from alphaarena.data import Json, now
from alphaarena.frames import bytes_text, put_word, word

comptime CLOSE_ON_EXEC = Int32(524288)


def ignore_sigpipe():
    _ = external_call["signal", Int](Int32(13), Int(1))


def fd_close(fd: Int32):
    if fd >= 0:
        _ = external_call["close", Int32](fd)


struct Stream(Movable):
    var input: Int32
    var output: Int32
    var child: Int32
    var socket_dir: String

    def __init__(out self, input: Int32, output: Int32, child: Int32 = -1):
        self.input = input
        self.output = output
        self.child = child
        self.socket_dir = ""

    def __deinit__(deinit self):
        fd_close(self.input)
        if self.output != self.input:
            fd_close(self.output)
        if self.child > 0:
            var status = Int32(0)
            var result = external_call["waitpid", Int32](
                self.child, Pointer(to=status), Int32(1)
            )
            if result == 0:
                _ = external_call["kill", Int32](self.child, Int32(9))
                _ = external_call["waitpid", Int32](
                    self.child, Pointer(to=status), Int32(0)
                )
        if self.socket_dir != "":
            var path = self.socket_dir + "/sim.sock"
            var dir = self.socket_dir.copy()
            var file_name = path.as_c_string_span()
            var dir_name = dir.as_c_string_span()
            _ = external_call["unlink", Int32](file_name.ptr())
            _ = external_call["rmdir", Int32](dir_name.ptr())

    def receive(
        self, length: Int, allow_eof: Bool = False
    ) raises -> List[UInt8]:
        var data = List[UInt8](unsafe_uninit_length=length)
        var offset = 0
        while offset < length:
            var read = external_call["read", Int](
                self.input,
                data.unsafe_ptr().unsafe_offset(offset),
                length - offset,
            )
            if read == 0 and offset == 0 and allow_eof:
                return List[UInt8]()
            if read <= 0:
                raise Error("Simulator stream ended during a read")
            offset += read
        return data^

    def send(self, data: List[UInt8]) raises:
        var offset = 0
        while offset < len(data):
            var written = external_call["write", Int](
                self.output,
                data.unsafe_ptr().unsafe_offset(offset),
                len(data) - offset,
            )
            if written <= 0:
                raise Error("Simulator stream ended during a write")
            offset += written

    def message(self, code: Int, payload: List[UInt8]) raises:
        var header = List[UInt8]()
        put_word(header, UInt32(4 + len(payload)))
        put_word(header, UInt32(code))
        self.send(header)
        self.send(payload)

    def read_message(self) raises -> Tuple[Int, List[UInt8]]:
        var header = self.receive(8, True)
        if len(header) == 0:
            return (-1, List[UInt8]())
        var offset = 0
        var size = Int(word(header, offset))
        var code = Int(word(header, offset))
        if size < 4 or size > 268435456:
            raise Error("Invalid simulator message size")
        return (code, self.receive(size - 4))

    def read_reply(self) raises -> List[UInt8]:
        var header = self.receive(8, True)
        if len(header) == 0:
            raise Error("worker exited without a response")
        var offset = 0
        var size = Int(word(header, offset))
        var code = Int(word(header, offset))
        if size < 4 or size > 268435456:
            raise Error("Invalid simulator message size")
        var payload = self.receive(size - 4)
        if code != 0:
            raise Error(bytes_text(payload))
        return payload^

    def call(self, op: Int, payload: List[UInt8]) raises -> List[UInt8]:
        self.message(op, payload)
        var response = self.read_message()
        if response[0] < 0:
            raise Error("Simulator closed its connection")
        if response[0] != 0:
            raise Error(
                String("Simulator call ", op, ": ", bytes_text(response[1]))
            )
        return response[1].copy()


def socket_address(path: String) raises -> List[UInt8]:
    if path.byte_length() == 0 or path.byte_length() > 107:
        raise Error("Unix simulator socket path must contain 1 to 107 bytes")
    var address = List[UInt8]()
    address.append(1)
    address.append(0)
    for byte in path.as_bytes():
        address.append(byte)
    address.append(0)
    return address^


def unix_socket() raises -> Int32:
    var fd = external_call["socket", Int32](
        Int32(1), Int32(1) | CLOSE_ON_EXEC, Int32(0)
    )
    if fd < 0:
        raise Error("Could not open Unix socket")
    return fd


def connect_socket(
    path: String, timeout: Float64, child: Int32 = -1
) raises -> Stream:
    ignore_sigpipe()
    var address = socket_address(path)
    var deadline = now() + timeout
    while True:
        var fd = unix_socket()
        if (
            external_call["connect", Int32](
                fd, address.unsafe_ptr(), UInt32(len(address))
            )
            == 0
        ):
            return Stream(fd, fd)
        fd_close(fd)
        if child > 0:
            var status = Int32(0)
            if (
                external_call["waitpid", Int32](
                    child, Pointer(to=status), Int32(1)
                )
                == child
            ):
                raise Error(
                    String(
                        "Simulator command exited before listening on ", path
                    )
                )
        if now() >= deadline:
            raise Error(String("Could not connect to simulator socket ", path))
        _ = external_call["usleep", Int32](UInt32(20000))


def open_pipe(
    command: Json,
    socket_path: String = "",
    config_path: String = "",
    *,
    reply_socket: Bool = False,
) raises -> Stream:
    ignore_sigpipe()
    if command.kind() != "array" or len(command) == 0:
        raise Error("Pipe simulator needs a command")
    var args = List[String]()
    for i in range(len(command)):
        var argument = command[i].s().replace("{socket}", socket_path)
        argument = argument.replace("{config}", config_path)
        var parts = config_path.split("/")
        if len(parts) > 0:
            _ = parts.pop()
        var directory = String("/").join(parts) if len(parts) > 0 else String(
            "."
        )
        args.append(argument.replace("{config_dir}", directory))
    var argv = List[Int]()
    for i in range(len(args)):
        var span = args[i].as_c_string_span()
        argv.append(Int(span.ptr()))
    argv.append(0)
    var input = List[Int32](length=2, fill=-1)
    var output = List[Int32](length=2, fill=-1)
    if external_call["pipe2", Int32](input.unsafe_ptr(), CLOSE_ON_EXEC) != 0:
        raise Error("Could not open simulator request pipe")
    # A background reader needs a reply channel it can shut down locally
    # even when the child or a descendant still has a writer open.
    var result = external_call["socketpair", Int32](
        Int32(1), Int32(1) | CLOSE_ON_EXEC, Int32(0), output.unsafe_ptr()
    ) if reply_socket else external_call["pipe2", Int32](
        output.unsafe_ptr(), CLOSE_ON_EXEC
    )
    if result != 0:
        fd_close(input[0])
        fd_close(input[1])
        raise Error("Could not open simulator response pipe")
    var program = argv[0]
    var pid = external_call["fork", Int32]()
    if pid == 0:
        _ = external_call["dup2", Int32](input[0], Int32(0))
        _ = external_call["dup2", Int32](
            output[1] if socket_path == "" else Int32(2), Int32(1)
        )
        fd_close(input[0])
        fd_close(input[1])
        fd_close(output[0])
        fd_close(output[1])
        _ = external_call["execvp", Int32](program, argv.unsafe_ptr())
        external_call["_exit", NoneType](Int32(127))
    _ = args^
    fd_close(input[0])
    fd_close(output[1])
    if pid < 0:
        fd_close(input[1])
        fd_close(output[0])
        raise Error("Could not start simulator command")
    return Stream(output[0], input[1], pid)


def id_payload(env: Int) -> List[UInt8]:
    var data = List[UInt8]()
    put_word(data, 1)
    put_word(data, UInt32(env))
    return data^


def append_bytes(mut data: List[UInt8], extra: List[UInt8]):
    for byte in extra:
        data.append(byte)


def open_socket(cfg: Json, config_path: String = "") raises -> Stream:
    var path = cfg["socket"].s()
    var command = cfg["command"]
    var directory = String()
    if path == "":
        if len(command) == 0:
            raise Error("Socket simulator needs a path or launch command")
        var pattern = text_bytes_local()
        var created = external_call["mkdtemp", Int](pattern.unsafe_ptr())
        if created == 0:
            raise Error("Could not create temporary simulator socket directory")
        _ = pattern.pop()
        directory = bytes_text(pattern)
        path = directory + "/sim.sock"
    var launcher = Stream(-1, -1)
    launcher.socket_dir = directory.copy()
    if len(command) > 0:
        var launched = open_pipe(command, path, config_path)
        launched.socket_dir = directory.copy()
        launcher.socket_dir = ""
        launcher = launched^
    var connected = connect_socket(
        path, cfg["connect_timeout"].f(10), launcher.child
    )
    connected.child = launcher.child
    connected.socket_dir = directory^
    launcher.child = -1
    launcher.socket_dir = ""
    return connected^


def text_bytes_local() -> List[UInt8]:
    var path = String("/tmp/aa-sim-XXXXXX")
    var bytes = List[UInt8]()
    for byte in path.as_bytes():
        bytes.append(byte)
    bytes.append(0)
    return bytes^
