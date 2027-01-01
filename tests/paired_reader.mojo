"""A paired reader forwards worker errors and can stop with an incomplete reply."""
from std.ffi import external_call
from std.sys import argv
from std.testing import assert_equal
from alphaarena.data import Json
from alphaarena.frames import text_bytes, put_word, word
from alphaarena.sim.transport import Stream, fd_close
from alphaarena.train.process import LocalActor
from alphaarena.train.rollout import Batch


def main() raises:
    if len(argv()) > 1 and argv()[1] == "_worker":
        var io = Stream(0, 1)
        var mode = io.read_reply()
        _ = io.read_reply()
        if mode[0] == 1:
            io.message(1, text_bytes("actor test error"))
        elif mode[0] == 3:
            io.message(1, [])
        else:
            # Leave a partial payload on the wire. The reader must not
            # wait for this process to finish before it can abandon a job.
            var data = List[UInt8]()
            put_word(data, 12)
            put_word(data, 0)
            put_word(data, 1)
            io.send(data)
            var offset = 1
            var ready = Int32(word(mode, offset))
            _ = external_call["write", Int](ready, data.unsafe_ptr(), Int(1))
            fd_close(ready)
            _ = io.read_message()
        return

    for mode in [1, 3]:
        var failed = LocalActor([UInt8(mode)], Json.obj(), True)
        failed.submit(Json.obj())
        var batch = Batch()
        var rejected = False
        try:
            failed.receive(batch, 2)
        except e:
            rejected = True
            if mode == 1:
                assert_equal(String(e), String("actor test error"))
        assert_equal(rejected, True)

    # Inherit a separate pipe so cancellation cannot race ahead of the
    # worker sending the incomplete reply.
    var ready = List[Int32](length=2, fill=-1)
    assert_equal(external_call["pipe", Int32](ready.unsafe_ptr()), Int32(0))
    var request: List[UInt8] = [2]
    put_word(request, UInt32(ready[1]))
    var blocked = LocalActor(request, Json.obj(), True)
    fd_close(ready[1])
    var pid = blocked.state[].stream.child
    blocked.submit(Json.obj())
    _ = external_call["alarm", UInt32](UInt32(10))
    var notice: UInt8 = 0
    assert_equal(
        external_call["read", Int](ready[0], Pointer(to=notice), Int(1)), 1
    )
    fd_close(ready[0])
    _ = blocked^
    _ = external_call["alarm", UInt32](UInt32(0))
    var status = Int32(0)
    assert_equal(
        external_call["waitpid", Int32](pid, Pointer(to=status), Int32(1)),
        Int32(-1),
    )
