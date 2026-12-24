# Adapted from AlphaDefect (https://github.com/hmty-CHEN/AlphaDefect-Public, MIT, (c) 2026 Qiyue Chen), python/sts2rl/model.py at 51b6ccb.
from std.ffi import external_call
from .tape import Vec, zeros


struct Stream(Movable):
    var handle: Int

    def __init__(out self, var path: String, var mode: String) raises:
        self.handle = external_call["fopen", Int](
            path.as_c_string_span().ptr(), mode.as_c_string_span().ptr()
        )
        if self.handle == 0:
            raise Error("Cannot open checkpoint " + path)

    def __deinit__(deinit self):
        if self.handle != 0:
            _ = external_call["fclose", Int32](self.handle)

    def close(mut self) raises:
        var result = external_call["fclose", Int32](self.handle)
        self.handle = 0
        if result != 0:
            raise Error("Could not close checkpoint")

    def write(self, pointer: Pointer[_, _], n: Int) raises:
        if external_call["fwrite", Int](pointer, 1, n, self.handle) != n:
            raise Error("Could not write checkpoint")

    def read(self, pointer: Pointer[_, _], n: Int) raises:
        if external_call["fread", Int](pointer, 1, n, self.handle) != n:
            raise Error("Truncated checkpoint")

    def put_int(self, value: Int) raises:
        var n = UInt64(value)
        self.write(Pointer(to=n), 8)

    def get_int(self) raises -> Int:
        var n = UInt64(0)
        self.read(Pointer(to=n), 8)
        return Int(n)

    def put_text(self, value: String) raises:
        self.put_int(value.byte_length())
        self.write(value.unsafe_ptr(), value.byte_length())

    def get_text(self) raises -> String:
        var n = self.get_int()
        if n < 0 or n > 32 * 1024 * 1024:
            raise Error("Invalid checkpoint string length")
        var bytes = List[UInt8](length=n, fill=0)
        self.read(bytes.unsafe_ptr(), n)
        return String(
            from_utf8=Span(unsafe_ptr=bytes.unsafe_ptr(), length=n)
        )

    def put_vec(self, value: Vec) raises:
        self.write(value.unsafe_ptr(), len(value) * 4)

    def get_vec(self, n: Int) raises -> Vec:
        var result = List[Float32](unsafe_uninit_length=n)
        self.read(result.unsafe_ptr(), n * 4)
        return result^

    def read_vec_into(self, mut dst: Vec, n: Int) raises:
        if len(dst) != n:
            dst = List[Float32](unsafe_uninit_length=n)
        self.read(dst.unsafe_ptr(), n * 4)

    def skip_vec(self, n: Int) raises:
        if (
            external_call["fseek", Int32](
                self.handle, Int(n * 4), Int32(1)
            )
            != 0
        ):
            raise Error("Truncated checkpoint")

    def finish_read(self) raises:
        if external_call["fgetc", Int32](self.handle) != -1:
            raise Error("Trailing checkpoint data")


def temp_checkpoint(path: String) raises -> String:
    var template = path + ".tmp.XXXXXX"
    var bytes = List[UInt8]()
    for i in range(template.byte_length()):
        bytes.append(template.unsafe_ptr()[unsafe_offset=i])
    bytes.append(0)
    var fd = external_call["mkstemp", Int32](bytes.unsafe_ptr())
    if fd < 0:
        raise Error("Cannot create temporary file for " + path)
    _ = external_call["close", Int32](fd)
    return String(
        from_utf8=Span(
            unsafe_ptr=bytes.unsafe_ptr(), length=template.byte_length()
        )
    )


def replace_checkpoint(var temp: String, var path: String) raises:
    if (
        external_call["rename", Int32](temp.as_c_string_span().ptr(), path.as_c_string_span().ptr())
        != 0
    ):
        raise Error("Cannot replace checkpoint " + path)


def remove_temp(var path: String):
    _ = external_call["unlink", Int32](path.as_c_string_span().ptr())
