"""Long-lived local workers and a low-priority evaluator, using the CLI executable."""
from std.ffi import external_call
from alphaarena.data import Json, append_text
from alphaarena.frames import text_bytes, bytes_text
from alphaarena.sim.transport import Stream, open_pipe
from alphaarena.eval.background import background_eval, publish_checkpoint
from .actor import Worker
from .wire import encode_batch, decode_batch
from .rollout import Batch
from .bridge import Bridge


def child(mode: String) raises -> Stream:
    var args = Json.array()
    args.push(Json("/proc/self/exe"))
    args.push(Json(mode))
    return open_pipe(args)


def _reply(stream: Stream) raises -> List[UInt8]:
    var msg = stream.read_message()
    if msg[0] < 0:
        raise Error("worker exited without a response")
    if msg[0] != 0:
        raise Error(bytes_text(msg[1]))
    return msg[1].copy()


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
            var worker = Worker(cfg)
            while True:
                var request = stream.read_message()
                if request[0] != 0:
                    break
                var batch = worker.collect(Json.parse(bytes_text(request[1])))
                stream.message(0, encode_batch(worker.schema, batch))
        return 0
    except e:
        stream.message(1, text_bytes(String(e)))
        return 1


struct Workers(Movable):
    var local: List[Stream]
    var remote: Bridge
    var schema: Json
    var pending: Int
    """Workers holding the one job in flight, the first `len(local)` of them local. 0 when idle."""

    def __init__(out self, cfg: Json, schema: Json) raises:
        self.pending = 0
        self.local = []
        self.remote = Bridge(cfg, schema)
        self.schema = schema.copy()
        var count = cfg.path("train.n_actors").i()
        if count == 0 and not cfg.path("train.bridge.enabled").b():
            raise Error("training needs at least one actor or a remote bridge")
        var payload = text_bytes(cfg.dump())
        for _ in range(count):
            var worker = child("_worker")
            worker.message(0, payload)
            self.local.append(worker^)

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
        var nlocal = len(self.local)
        var remote = self.remote.accept_pending(nlocal == 0)
        var workers = nlocal + remote
        if not workers:
            raise Error("no actors connected")
        for i in range(workers):
            var job = Json.obj()
            job.set("start", Json(start + i))
            job.set("stride", Json(workers))
            job.set("version", Json(version))
            job.set("weights", Json(weights))
            job.set(
                "target", Json(max(1, (target + workers - 1 - i) // workers))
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
                self.local[i].message(0, text_bytes(job.dump()))
            else:
                self.remote.submit(i - nlocal, job)
            # Counted as it goes: after a failed send, the jobs already handed out are in flight.
            self.pending = i + 1

    def receive(mut self, mut stats: Json) raises -> Batch:
        """Block for the batch of the job in flight, in worker order. A worker that finished
        early waits in its write, so nothing collects beyond the one job."""
        var workers = self.pending
        if not workers:
            raise Error("no actor job is in flight")
        var nlocal = min(workers, len(self.local))
        var batch = Batch()
        for i in range(workers):
            var data = _reply(
                self.local[i]
            ) if i < nlocal else self.remote.receive(i - nlocal)
            batch.add(decode_batch(self.schema, data, i >= nlocal))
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
                self.local[i].message(1, [])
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
