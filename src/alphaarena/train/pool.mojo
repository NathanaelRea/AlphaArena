"""Opponent pool: historical snapshots and frozen checkpoints, with provenance and results per member."""
from std.ffi import external_call
from std.math import exp, log
from alphaarena.data import Json, Rng, now, exists, mkdir
from alphaarena.curriculum import uses_kind
from alphaarena.eval.play import parent_dir
from alphaarena.eval.background import (
    version_name,
    atomic_text,
    publish_checkpoint,
)
from .rollout import Batch
from .metrics import _group

comptime SNAPSHOT = 1
comptime FROZEN = 4
comptime WINDOW = 128
"""Games in a member's recent score average."""
comptime SETTLED = 32
"""Games before a member's recent score counts for its peak and for hard sampling."""


def _pool_path(directory: String, version: Int) -> String:
    return String(directory, "/pool/", version_name(version), ".aa")


def frozen_label(path: String) -> String:
    """`RUN/checkpoints/v000050.aa` is `RUN-v000050`, a run directory `RUN-latest`."""
    var parts = List[String]()
    for piece in path.split("/"):
        var part = String(piece)
        if part and part != "." and part != "..":
            parts.append(part^)
    var name = String("latest")
    if len(parts) and parts[len(parts) - 1].endswith(".aa"):
        var file = parts.pop()
        name = String(file[byte = 0 : file.byte_length() - 3])
        if len(parts):
            var folder = parts[len(parts) - 1].copy()
            if folder == "checkpoints" or folder == "best" or folder == "pool":
                _ = parts.pop()
    if not len(parts):
        return name^
    return String(parts[len(parts) - 1], "-", name)


def pool_slot(opponents: Int) -> Int:
    """The pool member a trajectory met, from the bits above the kinds, or -1."""
    return (opponents >> 8) - 1


def _saved(rows: Json, id: String, kind: String) -> Json:
    for i in range(len(rows)):
        if rows[i]["id"].s() == id and rows[i]["kind"].s() == kind:
            return rows[i]
    return Json()


def _member(id: String, kind: String, file: String, source: String) -> Json:
    var row = Json.obj()
    row.set("id", Json(id))
    row.set("kind", Json(kind))
    row.set("file", Json(file))
    row.set("source", Json(source))
    row.set("captured", Json(now()))
    row.set("games", Json(0))
    return row^


struct Pool(Movable):
    var directory: String
    var members: List[Json]
    """Snapshots and frozen checkpoints. A member's index is its slot in actor jobs."""
    var every: Int
    var capacity: Int
    var sampling: String
    var power: Float64

    def __init__(
        out self,
        cfg: Json,
        schema: Json,
        directory: String,
        checkpoint: String,
        metadata: Json,
    ) raises:
        var sp = cfg["selfplay"]
        self.directory = directory.copy()
        self.members = []
        var multi = schema.path("players.max").i(1) > 1
        var active = multi and uses_kind(sp, "snapshot")
        self.every = sp["snapshot_every"].i()
        self.capacity = sp["pool_size"].i() if active else 0
        self.sampling = sp["snapshot_sampling"].s("uniform")
        self.power = sp["snapshot_power"].f(1.0)
        var saved = metadata["pool_members"]
        if active:
            mkdir(directory + "/pool")
            var previous = metadata["pool"]
            var source = parent_dir(parent_dir(checkpoint))
            for i in range(
                max(0, len(previous) - self.capacity), len(previous)
            ):
                var v = previous[i].i()
                var path = _pool_path(source, v)
                if exists(path):
                    if source != directory:
                        publish_checkpoint(path, _pool_path(directory, v))
                    var row = _saved(saved, version_name(v), "snapshot")
                    if row.kind() != "object":
                        # A checkpoint written before members were recorded.
                        row = _member(version_name(v), "snapshot", "", path)
                        row.set("version", Json(v))
                        row.set("origin", Json(source))
                    row.set("file", Json(_pool_path(directory, v)))
                    if source != directory:
                        row.set("source", Json(path))
                    self.members.append(row^)
        if multi and uses_kind(sp, "frozen"):
            mkdir(directory + "/pool/frozen")
            var paths = sp["frozen_paths"]
            for i in range(len(paths)):
                var given = paths[i].s()
                var file = given.copy()
                if exists(given + "/checkpoints/latest.aa"):
                    file = given + "/checkpoints/latest.aa"
                var label = frozen_label(given)
                while self.find(label, "frozen") >= 0:
                    label += "_"
                # The first link is kept, so a source run that trains on cannot change this member.
                var local = String(directory, "/pool/frozen/", label, ".aa")
                var retained = String(
                    parent_dir(parent_dir(checkpoint)),
                    "/pool/frozen/",
                    label,
                    ".aa",
                )
                if checkpoint and exists(retained):
                    file = retained.copy()
                if not exists(local):
                    if not exists(file):
                        raise Error(
                            "selfplay.frozen_paths: no checkpoint at " + given
                        )
                    try:
                        publish_checkpoint(file, local)
                    except:
                        local = file.copy()
                var row = _saved(saved, label, "frozen")
                if row.kind() != "object":
                    row = _member(label, "frozen", local, given)
                    row.set("origin", Json(directory))
                row.set("file", Json(local))
                row.set("source", Json(given))
                self.members.append(row^)
            # Snapshot capture appends after frozen opponents. Restore those
            # slots in the order saved, or a resumed draw can pick a different
            # opponent even when all the random numbers and seeds match.
            var ordered = List[Json]()
            for i in range(len(saved)):
                var slot = self.find(saved[i]["id"].s(), saved[i]["kind"].s())
                if slot >= 0:
                    ordered.append(self.members.pop(slot))
            for member in self.members:
                ordered.append(member.copy())
            self.members = ordered^

    def find(self, id: String, kind: String) -> Int:
        for i in range(len(self.members)):
            if (
                self.members[i]["id"].s() == id
                and self.members[i]["kind"].s() == kind
            ):
                return i
        return -1

    def capture(mut self, version: Int, env_steps: Int) -> Bool:
        """Add the weights of `version` as a snapshot and evict the oldest one over capacity."""
        var count = 0
        var oldest = -1
        for i in range(len(self.members)):
            if self.members[i]["kind"].s() == "snapshot":
                count += 1
                if oldest < 0:
                    oldest = i
        var id = version_name(version)
        if (
            self.capacity == 0
            or (count and version % self.every)
            or self.find(id, "snapshot") >= 0
        ):
            return False
        var path = _pool_path(self.directory, version)
        var row = _member(id, "snapshot", path, path)
        row.set("version", Json(version))
        row.set("origin", Json(self.directory))
        row.set("env_steps", Json(env_steps))
        self.members.append(row^)
        if count + 1 > self.capacity:
            var old = self.members.pop(oldest)["file"].s()
            _ = external_call["unlink", Int32](old.as_c_string_span().ptr())
        return True

    def list_versions(self) -> Json:
        var versions = Json.array()
        for row in self.members:
            if row["kind"].s() == "snapshot":
                versions.push(row["version"])
        return versions^

    def rows(self) -> Json:
        """Members with provenance and the current policy's results against each."""
        var out = Json.array()
        for member in self.members:
            var row = member.copy()
            if row["games"].i():
                var edge = row["score"].f() - row["fair"].f()
                row.set("edge", Json(edge))
                if row.has("peak"):
                    row.set(
                        "forgetting", Json(max(0.0, row["peak"].f() - edge))
                    )
            out.push(row)
        return out^

    def write_index(self) raises:
        if not len(self.members):
            return
        var index = Json.obj()
        index.set("updated", Json(now()))
        index.set("sampling", Json(self.sampling))
        index.set("power", Json(self.power))
        index.set("members", self.rows())
        atomic_text(self.directory + "/pool/index.json", index.dump())

    def weights(self, mix: Json) -> List[Float64]:
        """Probability mass of each member as an actor's checkpoint opponent."""
        var out = List[Float64](length=len(self.members), fill=0.0)
        for kind in ["snapshot", "frozen"]:
            var share = mix[kind].f()
            var total = Float64(0)
            var rank = 0
            for i in range(len(self.members)):
                ref row = self.members[i]
                if row["kind"].s() != kind:
                    continue
                rank += 1
                var base = Float64(rank)
                if self.sampling == "hard":
                    base = 0.5
                    if row["games"].i() >= SETTLED:
                        base = min(1.0, max(0.02, 1.0 - row["score"].f()))
                var weight = Float64(1)
                if self.sampling != "uniform" and self.power > 0:
                    weight = exp(self.power * log(base))
                out[i] = weight
                total += weight
            for i in range(len(self.members)):
                if self.members[i]["kind"].s() == kind:
                    out[i] = out[i] * share / total
        return out^

    def assign(self, seed: Int, actors: Int, mix: Json) -> List[Json]:
        """One checkpoint opponent per actor: its file, kind, slot and id."""
        var rng = Rng(seed)
        var out = List[Json]()
        var weights = self.weights(mix)
        var total = Float64(0)
        for w in weights:
            total += w
        if total <= 0:
            return out^
        for _ in range(max(1, actors)):
            var r = rng.uniform() * total
            var slot = -1
            for i in range(len(weights)):
                if weights[i] > 0:
                    slot = i
                    if r < weights[i]:
                        break
                    r -= weights[i]
            ref row = self.members[slot]
            var choice = Json.obj()
            choice.set("path", row["file"])
            choice.set(
                "kind",
                Json(SNAPSHOT if row["kind"].s() == "snapshot" else FROZEN),
            )
            choice.set("slot", Json(slot))
            choice.set("id", Json(row["kind"].s() + ":" + row["id"].s()))
            out.append(choice^)
        return out^

    def rebase(self, mut batch: Batch, opponents: List[Json]):
        """Point the trajectories of a job assigned earlier at today's slots. `opponents` is the
        job's `assign`. A capture since then may have evicted a snapshot, which moves the members
        after it down a slot. A member that left keeps its kind bit and loses its slot.
        """
        for i in range(len(batch.trajectories)):
            ref t = batch.trajectories[i]
            var slot = pool_slot(t.opponents)
            if slot < 0:
                continue
            var current = -1
            for choice in opponents:
                if choice["slot"].i(-1) != slot:
                    continue
                for j in range(len(self.members)):
                    ref row = self.members[j]
                    if (
                        row["kind"].s() + ":" + row["id"].s()
                        == choice["id"].s()
                    ):
                        current = j
                break
            t.opponents = (t.opponents & 255) | ((current + 1) << 8)

    def observe(mut self, batch: Batch, mut stats: Json):
        """Score by seat and by pool member, and how far each member's result fell from its peak."""
        var seats = Json.obj()
        var by_member = Json.obj()
        for t in batch.trajectories:
            if t.players < 2:
                continue
            _group(seats, String("seat ", t.seat, " of ", t.players), t)
            var slot = pool_slot(t.opponents)
            if slot < 0 or slot >= len(self.members):
                continue
            var row = self.members[slot].copy()
            _group(by_member, row["kind"].s() + ":" + row["id"].s(), t)
            var n = row["games"].i() + 1
            var rate = 1.0 / Float64(min(n, WINDOW))
            var score = row["score"].f()
            var fair = row["fair"].f()
            score += (t.score - score) * rate
            fair += (1.0 / Float64(t.players) - fair) * rate
            row.set("games", Json(n))
            row.set("score", Json(score))
            row.set("fair", Json(fair))
            if n >= SETTLED:
                row.set("peak", Json(max(row["peak"].f(-1.0), score - fair)))
            self.members[slot] = row^
        var forgetting = Float64(0)
        for row in self.members:
            if row.has("peak"):
                forgetting = max(
                    forgetting,
                    row["peak"].f() - row["score"].f() + row["fair"].f(),
                )
        if len(seats):
            stats.set("score_by_seat", seats)
        if len(self.members):
            stats.set("score_by_member", by_member)
            stats.set("forgetting", Json(forgetting))
