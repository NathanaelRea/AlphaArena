"""Bounded, data-only actor messages. Each decision embeds one protocol frame."""
from std.memory import bitcast
from std.math import isfinite
from alphaarena.data import Json
from alphaarena.frames import (
    FrameLayout,
    put_word,
    put_long,
    word,
    long_word,
    frame_encoded_bytes,
    encode_frame,
    decode_frame_layout,
    validate_frame,
)
from .rollout import Batch, Step, Trajectory


def put_json(mut buf: List[UInt8], value: Json):
    var text = value.dump()
    put_word(buf, UInt32(text.byte_length()))
    for byte in text.as_bytes():
        buf.append(byte)


def get_json(buf: List[UInt8], mut offset: Int) raises -> Json:
    var n = Int(word(buf, offset))
    if n > len(buf) - offset:
        raise Error("truncated actor metadata")
    var text = String(
        from_utf8=Span(
            unsafe_ptr=buf.unsafe_ptr().unsafe_offset(offset), length=n
        )
    )
    offset += n
    return Json.parse(text)


def encode_batch(schema: Json, batch: Batch) -> List[UInt8]:
    var est = 1024
    for t in batch.trajectories:
        est += 64 + len(t.scalars) * 4
        for s in t.steps:
            est += 24 + frame_encoded_bytes(s.frame)
    var buf = List[UInt8](capacity=est)
    put_word(buf, 0x32424141)  # AAB2
    var header = Json.obj()
    header.set("env_steps", Json(batch.env_steps))
    header.set("games", Json(batch.games))
    header.set("truncated", Json(batch.truncated))
    header.set("bootstrapped", Json(batch.bootstrapped))
    var cuts = Json.array()
    for i in range(len(batch.trajectories)):
        if batch.trajectories[i].truncated:
            var cut = Json.array()
            cut.push(Json(i))
            cut.push(Json(batch.trajectories[i].bootstrap))
            cuts.push(cut)
    header.set("cuts", cuts)
    header.set("errors", Json(batch.errors))
    header.set("discarded", Json(batch.discarded))
    header.set("next_seed", Json(batch.next_seed))
    header.set("hints", batch.hints)
    var timing = Json.array()
    for seconds in batch.timing:
        timing.push(Json(seconds))
    header.set("timing", timing)
    var messages = Json.array()
    for msg in batch.messages:
        messages.push(Json(msg))
    header.set("messages", messages)
    put_json(buf, header)
    put_word(buf, UInt32(len(batch.trajectories)))
    for t in batch.trajectories:
        put_long(buf, UInt64(t.seed))
        put_word(buf, UInt32(t.seat))
        put_word(buf, UInt32(t.players))
        put_word(buf, UInt32(t.opponents))
        put_json(buf, t.settings)
        put_long(buf, bitcast[DType.uint64](t.score))
        for v in t.scalars:
            put_word(buf, bitcast[DType.uint32](v))
        put_word(buf, UInt32(len(t.steps)))
        for s in t.steps:
            put_word(buf, UInt32(s.action))
            put_word(buf, UInt32(s.version))
            put_long(buf, bitcast[DType.uint64](s.logp))
            put_long(buf, bitcast[DType.uint64](s.value))
            encode_frame(schema, s.frame, buf)
    return buf^


def decode_batch(
    schema: Json, buf: List[UInt8], remote: Bool = True
) raises -> Batch:
    var pos = 0
    if word(buf, pos) != 0x32424141:
        raise Error("wrong actor protocol")
    var h = get_json(buf, pos)
    var batch = Batch()
    batch.env_steps = h["env_steps"].i()
    batch.games = h["games"].i()
    batch.truncated = h["truncated"].i()
    batch.bootstrapped = h["bootstrapped"].i()
    batch.errors = h["errors"].i()
    batch.discarded = h["discarded"].i()
    batch.next_seed = h["next_seed"].i()
    batch.hints = h["hints"]
    for i in range(min(len(batch.timing), len(h["timing"]))):
        batch.timing[i] = h["timing"][i].f()
    for i in range(len(h["messages"])):
        batch.messages.append(h["messages"][i].s())
    var scalars = len(schema.path("outcome.scalars"))
    var min_players = schema.path("players.min").i(1)
    var max_players = schema.path("players.max").i(1)
    var layout = FrameLayout(schema)
    var trajectories = Int(word(buf, pos))
    batch.trajectories = List[Trajectory](capacity=trajectories)
    for _ in range(trajectories):
        var seed = Int(long_word(buf, pos))
        var seat = Int(word(buf, pos))
        var players = Int(word(buf, pos))
        if (
            seat >= players
            or players > max_players
            or players < min_players
        ):
            raise Error("invalid actor seat")
        var opponents = Int(word(buf, pos))
        var t = Trajectory(seat, players, seed, get_json(buf, pos))
        t.opponents = opponents
        t.score = bitcast[DType.float64](long_word(buf, pos))
        if not isfinite(t.score) or t.score < 0 or t.score > 1:
            raise Error("invalid actor score")
        for _ in range(scalars):
            var x = bitcast[DType.float32](word(buf, pos))
            if not isfinite(x):
                raise Error("non-finite actor scalar")
            t.scalars.append(x)
        var steps = Int(word(buf, pos))
        t.steps = List[Step](capacity=steps)
        for _ in range(steps):
            var action = Int(word(buf, pos))
            var version = Int(word(buf, pos))
            var logp = bitcast[DType.float64](long_word(buf, pos))
            var value = bitcast[DType.float64](long_word(buf, pos))
            var frame = decode_frame_layout(layout, buf, pos)
            if remote:
                validate_frame(schema, frame, False, players)
            if (
                frame.to_play != seat
                or action >= len(frame.action_type)
                or not isfinite(logp)
                or logp > 0
                or not isfinite(value)
            ):
                raise Error("invalid actor decision")
            t.steps.append(Step(frame^, action, logp, value, version, 0, 0, 0))
        batch.steps += steps
        batch.trajectories.append(t^)
    if pos != len(buf) or batch.steps <= 0 or batch.steps > batch.env_steps:
        raise Error("inconsistent actor batch")
    var cuts = h["cuts"]
    for i in range(len(cuts)):
        var index = cuts[i][0].i(-1)
        var value = cuts[i][1].f()
        if index < 0 or index >= len(batch.trajectories) or not isfinite(value):
            raise Error("invalid actor bootstrap")
        batch.trajectories[index].truncated = True
        batch.trajectories[index].bootstrap = value
    return batch^
