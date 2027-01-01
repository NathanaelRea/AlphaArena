"""Long-lived local workers and a low-priority evaluator, using the CLI executable."""
from std.ffi import external_call
from std.memory import OwnedPointer
from alphaarena.data import Json, append_text
from alphaarena.frames import text_bytes, bytes_text
from alphaarena.sim.transport import Stream, open_pipe
from alphaarena.eval.background import background_eval, publish_checkpoint
from alphaarena.hints import lookahead_on
from .actor import Worker
from .wire import encode_batch, decode_batch
from .rollout import Batch
from .bridge import Bridge


def child(mode: String, *, reply_socket: Bool = False) raises -> Stream:
    var args = Json.array()
    args.push(Json("/proc/self/exe"))
    args.push(Json(mode))
    return open_pipe(args, reply_socket=reply_socket)


def _reply(stream: Stream) raises -> List[UInt8]:
    return stream.read_reply()


def child_main(evaluate: Bool) raises -> Int:
    var stream = Stream(0, 1)
    try:
        var cfg = Json.parse(bytes_text(_reply(stream)))
        if evaluate:
            _ = external_call["nice", Int32](
                Int32(cfg.path("eval.background_nice").i())
            )
            var job = Json.parse(bytes_text(_reply(stream)))
            var status = background_eval(
                cfg, job["dir"].s(), job["version"].i(), job["source"].s()
            )
            stream.message(0, text_bytes(status))
        else:
            var worker = Worker(cfg, paired=cfg.path("train.pair_actors").b())
            while True:
                var request = stream.read_message()
                if request[0] != 0:
                    break
                var job = Json.parse(bytes_text(request[1]))
                var batches = worker.collect_jobs(job, job["second_target"].i())
                # Keep a separate bounded wire message for each logical actor.
                for batch in batches:
                    stream.message(0, encode_batch(worker.schema, batch))
        return 0
    except e:
        stream.message(1, text_bytes(String(e)))
        return 1


struct Inbox(Movable):
    var stream: Stream
    var schema: Json
    var batches: List[Batch]
    var error: String

    def __init__(out self, var stream: Stream, schema: Json):
        self.stream = stream^
        self.schema = schema.copy()
        self.batches = []
        self.error = ""


def read_pair(ptr: Pointer[Inbox, MutAnyOrigin]) -> Int:
    # Read both ordered messages even if PPO hasn't finished yet. Each reader
    # owns its inbox exclusively until joined, including the two new batches.
    try:
        for _ in range(2):
            var data = ptr[].stream.read_reply()
            ptr[].batches.append(decode_batch(ptr[].schema, data, False))
    except e:
        ptr[].error = String(e)
    return 0


struct LocalActor(Movable):
    # The inbox stays at a fixed address even if Workers is moved.
    var state: OwnedPointer[Inbox]
    var reply_fd: Int32
    var thread: UInt

    def __init__(out self, payload: List[UInt8], schema: Json, paired: Bool) raises:
        var stream = child("_worker", reply_socket=paired)
        stream.message(0, payload)
        self.reply_fd = stream.input if paired else -1
        self.state = OwnedPointer(Inbox(stream^, schema))
        self.thread = 0

    def __deinit__(deinit self):
        if self.thread:
            # Wake a blocked read on an abandoned job. Only after the reader
            # exits can Stream close the descriptors and reap its child.
            _ = external_call["shutdown", Int32](self.reply_fd, Int32(0))
            _ = external_call["pthread_join", Int32](self.thread, Int(0))
        _ = self.state^

    def stop(self) raises:
        if not self.thread:
            self.state[].stream.message(1, [])

    def submit(mut self, job: Json) raises:
        if self.thread:
            raise Error("an actor read is already in flight")
        self.state[].stream.message(0, text_bytes(job.dump()))
        if self.reply_fd < 0:
            return
        # The thread only borrows the inbox between submit and join. Reading
        # can overlap PPO, but only receive hands the result to the learner.
        var handle: UInt = 0
        if external_call["pthread_create", Int32](
            Pointer(to=handle), Int(0), read_pair, self.state.ptr()
        ) == 0:
            self.thread = handle

    def receive(mut self, mut batch: Batch, count: Int) raises:
        if self.thread:
            _ = external_call["pthread_join", Int32](self.thread, Int(0))
            self.thread = 0
            ref inbox = self.state[]
            if inbox.error:
                raise Error(inbox.error)
            if len(inbox.batches) != count:
                raise Error("incomplete actor reply")
            inbox.batches.reverse()
            while len(inbox.batches):
                batch.add(inbox.batches.pop())
        else:
            # If no reader was started we can still drain the same channel here.
            for _ in range(count):
                var data = self.state[].stream.read_reply()
                batch.add(decode_batch(self.state[].schema, data, False))


struct Workers(Movable):
    var local: List[LocalActor]
    var per_process: Int
    var remote: Bridge
    var schema: Json
    var pending: Int
    """Logical actors holding the one job in flight. Zero when idle."""

    def __init__(out self, cfg: Json, schema: Json) raises:
        self.pending = 0
        self.local = []
        self.schema = schema.copy()
        var count = cfg.path("train.n_actors").i()
        self.per_process = 1
        if cfg.path("train.pair_actors").b():
            if (
                count < 2 or count % 2
                or cfg.path("train.bridge.enabled").b()
                or schema.path("players.max").i(1) != 1
                or cfg.path("simulator.kind").s() != "capi"
                or not cfg.path("train.batch_games").b()
                or cfg.path("train.reset_overlap").i()
                or lookahead_on(cfg)
            ):
                raise Error(
                    "train.pair_actors requires an even number of local actors"
                    " and single-player batched C API games without a bridge,"
                    " delayed resets or lookahead"
                )
            self.per_process = 2
        if count == 0 and not cfg.path("train.bridge.enabled").b():
            raise Error("training needs at least one actor or a remote bridge")
        self.remote = Bridge(cfg, schema)
        var payload = text_bytes(cfg.dump())
        for _ in range(count // self.per_process):
            self.local.append(LocalActor(payload, schema, self.per_process == 2))

    def collect(
        mut self,
        target: Int,
        start: Int,
        version: Int,
        weights: String,
        opponents: List[Json],
        plan: Json,
        mut stats: Json,
    ) raises -> Batch:
        self.submit(target, start, version, weights, opponents, plan)
        return self.receive(stats)

    def submit(
        mut self,
        target: Int,
        start: Int,
        version: Int,
        weights: String,
        opponents: List[Json],
        plan: Json,
    ) raises:
        """Hand every worker its share of one job and return without waiting. The queue is one
        job deep: a second job is refused until `receive` took the first. A local worker reads
        `weights` and its checkpoint opponent when it starts, so those files must keep their
        contents until then; a remote worker is sent their bytes here."""
        if self.pending:
            raise Error("an actor job is already in flight")
        if self.per_process > 1 and len(opponents):
            raise Error("paired actors cannot share checkpoint opponents")
        var nlocal = len(self.local) * self.per_process
        var remote = self.remote.accept_pending(nlocal == 0)
        var workers = nlocal + remote
        if not workers:
            raise Error("no actors connected")
        for i in range(0, workers, self.per_process):
            var job = Json.obj()
            job.set("start", Json(start + i))
            job.set("stride", Json(workers))
            job.set("version", Json(version))
            job.set("weights", Json(weights))
            job.set(
                "target", Json(max(1, (target + workers - 1 - i) // workers))
            )
            if self.per_process == 2:
                job.set(
                    "second_target",
                    Json(max(1, (target + workers - 2 - i) // workers)),
                )
            # Self-play: the stage's weights and settings, and this worker's one checkpoint opponent.
            job.set("mix", plan["mix"])
            job.set("settings", plan["settings"])
            job.set("snapshot", Json(String("")))
            if len(opponents):
                var chosen = opponents[i % len(opponents)].copy()
                var opponent = Json.obj()
                for key in ["kind", "slot", "id"]:
                    opponent.set(key, chosen[key])
                job.set("snapshot", chosen["path"])
                job.set("opponent", opponent)
            if i < nlocal:
                self.local[i // self.per_process].submit(job)
            else:
                self.remote.submit(i - nlocal, job)
            # Counted as it goes: after a failed send, the jobs already handed out are in flight.
            self.pending = i + self.per_process

    def receive(mut self, mut stats: Json) raises -> Batch:
        """Join the batch in worker order. Prefetch cannot issue another job."""
        var workers = self.pending
        if not workers:
            raise Error("no actor job is in flight")
        var nlocal = min(workers, len(self.local) * self.per_process)
        var batch = Batch()
        for i in range(nlocal // self.per_process):
            self.local[i].receive(batch, self.per_process)
        for i in range(workers - nlocal):
            batch.add(decode_batch(self.schema, self.remote.receive(i), True))
        self.pending = 0
        stats.set("messages", Json(workers))
        stats.set("remote_messages", Json(workers - nlocal))
        return batch^

    def close(mut self) raises:
        """Stop the workers. A job still in flight is abandoned: remote workers are told to stop,
        and a local worker that does not exit at once is killed when its stream is dropped."""
        self.pending = 0
        self.remote.close()
        for i in range(len(self.local)):
            try:
                self.local[i].stop()
            except:
                pass
        self.local.clear()


struct Evaluator(Movable):
    var running: Optional[Stream]
    var checkpoint: String
    var directory: String
    var status: String

    def __init__(out self, directory: String):
        self.running = None
        self.directory = directory.copy()
        self.checkpoint = directory + "/eval/inflight.aa"
        self.status = ""

    def launch(mut self, cfg: Json, version: Int, source: String) raises:
        if self.running:
            return
        publish_checkpoint(source, self.checkpoint)
        var job = Json.obj()
        job.set("dir", Json(self.directory))
        job.set("version", Json(version))
        job.set("source", Json(self.checkpoint))
        var worker = child("_score")
        worker.message(0, text_bytes(cfg.dump()))
        worker.message(0, text_bytes(job.dump()))
        self.running = worker^

    def finish(mut self, block: Bool) raises:
        if not self.running:
            return
        if not block:
            # struct pollfd: int fd, short events = POLLIN, short revents.
            var fd = Array[Int32, 2](fill=0)
            fd[0] = self.running.value().input
            fd[1] = 1
            if (
                external_call["poll", Int32](Pointer(to=fd), UInt(1), Int32(0))
                <= 0
            ):
                return
        try:
            var result = bytes_text(_reply(self.running.value()))
            if result:
                self.status = result^
        except e:
            append_text(self.directory + "/eval_errors.txt", String(e, "\n"))
            print("background evaluation failed:", e)
        self.running = None
        var path = self.checkpoint.copy()
        _ = external_call["unlink", Int32](path.as_c_string_span().ptr())
