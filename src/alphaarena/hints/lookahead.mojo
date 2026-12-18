"""Generic lookahead hints (PRD H2): for each legal action, what happens if it is taken and a short default
continuation is played. Works for any simulator with `snapshot_restore`; configured by `[hints.lookahead]`."""
from std.collections import Set
from std.math import round
from alphaarena.features.history import HistorySpec
from alphaarena.data import Frame, Json, Outcome, now
from alphaarena.schema import find_name
from alphaarena.sim import Sim

comptime GROUP = "lookahead"
comptime DEFAULT_SCRATCH_PER_ENV = 32
comptime MAX_DEFAULT_SCRATCH = 1024
comptime MAX_RECENT_ERRORS = 20


@fieldwise_init
struct DeltaSpec(Copyable, Movable):
    var entity_idx: Int
    var field_col: Int
    var entity_width: Int
    var index: Int  # -1 for sum over all entities of this type
    var capacity: Int


def _bad(game: String, msg: String) -> Error:
    return Error(String("[hints.lookahead] for '", game, "': ", msg))


def _is_valid_name(name: String) -> Bool:
    var bytes = name.as_bytes()
    if len(bytes) == 0:
        return False
    var first = Int(bytes[0])
    if not (97 <= first <= 122):
        return False
    for i in range(1, len(bytes)):
        var c = Int(bytes[i])
        if not ((97 <= c <= 122) or (48 <= c <= 57) or c == 95):
            return False
    return True


def _parse_field_spec(spec: String) -> Tuple[Bool, String, Bool, Int, String]:
    """Parse 'type.field' or 'type[i].field' matching ^([a-z][a-z0-9_]*)(?:\\[(\\d+)\\])?\\.([a-z][a-z0-9_]*)$."""
    var bytes = spec.as_bytes()
    var n = len(bytes)
    var i = 0
    if i >= n or not (97 <= Int(bytes[i]) <= 122):
        return (False, String(), False, -1, String())
    var t_start = i
    i += 1
    while i < n:
        var c = Int(bytes[i])
        if (97 <= c <= 122) or (48 <= c <= 57) or c == 95:
            i += 1
        else:
            break
    var tname = String(
        unsafe_from_utf8=Span(
            unsafe_ptr=bytes.unsafe_ptr().unsafe_offset(t_start),
            length=i - t_start,
        )
    )
    var has_idx = False
    var idx = -1
    if i < n and Int(bytes[i]) == 91:  # '['
        i += 1
        var d_start = i
        var val = 0
        while i < n and (48 <= Int(bytes[i]) <= 57):
            var digit = Int(bytes[i]) - 48
            if val <= 100000000:
                val = val * 10 + digit
            i += 1
        if i == d_start or i >= n or Int(bytes[i]) != 93:  # ']'
            return (False, String(), False, -1, String())
        i += 1
        has_idx = True
        idx = val
    if i >= n or Int(bytes[i]) != 46:  # '.'
        return (False, String(), False, -1, String())
    i += 1
    if i >= n or not (97 <= Int(bytes[i]) <= 122):
        return (False, String(), False, -1, String())
    var f_start = i
    i += 1
    while i < n:
        var c = Int(bytes[i])
        if (97 <= c <= 122) or (48 <= c <= 57) or c == 95:
            i += 1
        else:
            break
    if i != n:
        return (False, String(), False, -1, String())
    var fname = String(
        unsafe_from_utf8=Span(
            unsafe_ptr=bytes.unsafe_ptr().unsafe_offset(f_start),
            length=i - f_start,
        )
    )
    return (True, tname^, has_idx, idx, fname^)


def _default_norm() -> Json:
    var out = Json.obj()
    out.set("kind", Json("none"))
    out.set("scale", Json(Float64(1.0)))
    return out^


def _source_norm(field: Json) -> Json:
    var kind = field["kind"].s()
    var raw = field["norm"]
    var norm_kind = String("none")
    var scale = Float64(1.0)
    if raw.kind() == "null":
        if kind == "float":
            norm_kind = "symlog"
    elif raw.kind() == "string":
        norm_kind = raw.s("none")
    elif raw.kind() == "object":
        norm_kind = raw["kind"].s("none")
        scale = raw["scale"].f(1.0)
    var out = Json.obj()
    out.set("kind", Json(norm_kind))
    out.set("scale", Json(scale if norm_kind != "none" else Float64(1.0)))
    return out^


def _make_field(name: String, kind: String, norm: Json, description: String) -> Json:
    var f = Json.obj()
    f.set("name", Json(name))
    f.set("kind", Json(kind))
    f.set("hint_group", Json(GROUP))
    f.set("norm", norm)
    f.set("description", Json(description))
    return f^


def _in_list(value: Int, items: List[Int]) -> Bool:
    for i in range(len(items)):
        if items[i] == value:
            return True
    return False


def _has_any(types: List[Int], targets: List[Int]) -> Bool:
    if len(targets) == 0:
        return False
    for i in range(len(types)):
        if _in_list(types[i], targets):
            return True
    return False


def _by_types(types: List[Int], prio: List[Int]) -> Int:
    for p in range(len(prio)):
        var target = prio[p]
        for i in range(len(types)):
            if types[i] == target:
                return i
    return -1


def _nonneg_int(la: Json, key: String, fallback: Int, game: String) raises -> Int:
    var node = la[key]
    if node.kind() == "null":
        return fallback
    if node.kind() != "int" or node.i() < 0:
        raise _bad(game, String(key, " must be an int >= 0, got ", node.dump()))
    return node.i()


def _parse_action_types(
    la: Json, key: String, action_types: Json, game: String
) raises -> List[Int]:
    var items = la[key]
    var result = List[Int]()
    if items.kind() == "null":
        return result^
    if items.kind() != "array":
        raise _bad(game, String(key, " must be an array"))
    var unknown = List[String]()
    for i in range(len(items)):
        var item = items[i]
        var name = item.s() if item.kind() == "string" else item.dump()
        if item.kind() != "string":
            unknown.append(name^)
            continue
        try:
            result.append(find_name(action_types, name))
        except:
            unknown.append(name^)
    if len(unknown) > 0:
        var known = List[String]()
        for i in range(len(action_types)):
            known.append(action_types[i]["name"].s())
        raise _bad(
            game,
            String(
                key,
                ": unknown action types [",
                ", ".join(unknown),
                "]; the schema has [",
                ", ".join(known),
                "]",
            ),
        )
    return result^


def lookahead_on(cfg: Json) -> Bool:
    """Lookahead hints are switched on and their group is not disabled."""
    return cfg.path("hints.lookahead.enabled").b(False) and not cfg.path(
        "hints.disable_groups"
    ).contains(GROUP)


def scratch_envs(cfg: Json, n_envs: Int) -> Int:
    """Spare simulator envs equivalent to Python's default_scratch_envs (0 when lookahead is off)."""
    if not lookahead_on(cfg):
        return 0
    var la = cfg.path("hints.lookahead")
    var configured = la["scratch_envs"].i(0)
    if configured > 0:
        return configured
    var max_actions = la["max_actions"].i(0)
    var per = max_actions if max_actions > 0 else DEFAULT_SCRATCH_PER_ENV
    return max(1, min(n_envs * per, MAX_DEFAULT_SCRATCH))


def _round_to(value: Float64, decimals: Int) -> Float64:
    var factor = Float64(1.0)
    for _ in range(decimals):
        factor *= 10.0
    return round(value * factor) / factor


def cost_summary(stats: Json, before: Json) -> Json:
    """Per-decision cost from a provider's `stats()` (the difference to `before` when given)."""
    var decisions = stats["hint_decisions"].i(0) - before["hint_decisions"].i(0)
    var frames = stats["hint_frames"].i(0) - before["hint_frames"].i(0)
    var skipped = stats["hint_skipped"].i(0) - before["hint_skipped"].i(0)
    var lookaheads = stats["hint_lookaheads"].i(0) - before["hint_lookaheads"].i(0)
    var sim_steps = stats["hint_sim_steps"].i(0) - before["hint_sim_steps"].i(0)
    var errors = stats["hint_errors"].i(0) - before["hint_errors"].i(0)
    var seconds = stats["hint_seconds"].f(0.0) - before["hint_seconds"].f(0.0)
    var n = Float64(max(decisions, 1))
    var out = Json.obj()
    out.set("decisions", Json(decisions))
    out.set("frames", Json(frames))
    out.set("skipped", Json(skipped))
    out.set("lookaheads", Json(lookaheads))
    out.set("sim_steps", Json(sim_steps))
    out.set("errors", Json(errors))
    out.set("seconds", Json(_round_to(seconds, 4)))
    out.set("ms_per_decision", Json(_round_to(1000.0 * seconds / n, 4)))
    out.set("lookaheads_per_decision", Json(_round_to(Float64(lookaheads) / n, 3)))
    out.set("sim_steps_per_decision", Json(_round_to(Float64(sim_steps) / n, 3)))
    out.set(
        "sim_steps_per_lookahead",
        Json(_round_to(Float64(sim_steps) / Float64(max(lookaheads, 1)), 3)),
    )
    return out^


struct LookaheadHints(Copyable, Movable):
    """The H2 generic lookahead hint provider."""

    var fields: List[Json]
    var deltas: List[DeltaSpec]
    var removed: List[Int]
    var prio: List[Int]
    var stop_after: List[Int]
    var only_when: List[Int]
    var has_only_when: Bool
    var policy: String
    var others: String
    var max_steps: Int
    var max_other_steps: Int
    var max_actions: Int
    var scratch_envs: Int
    var game_over: Bool
    var multiplayer: Bool
    var base_action_fields: Int

    var hint_seconds: Float64
    var hint_calls: Int
    var hint_decisions: Int
    var hint_frames: Int
    var hint_skipped: Int
    var hint_lookaheads: Int
    var hint_sim_steps: Int
    var hint_rounds: Int
    var hint_errors: Int
    var recent_errors: List[String]

    def __init__(out self, cfg: Json, schema: Json) raises:
        var la = cfg.path("hints.lookahead") if cfg.has("hints") else cfg.copy()
        var game = schema["game"].s()
        var entities = schema["entity_types"]
        var action_types = schema["action_types"]
        var action_fields = schema["action_fields"]

        if la["forbid_private_state"].b(False):
            var has_priv = False
            for i in range(len(entities)):
                var efields = entities[i]["fields"]
                for j in range(len(efields)):
                    if efields[j]["privileged"].b(False):
                        has_priv = True
                        break
                if has_priv:
                    break
            if not has_priv:
                for i in range(len(action_fields)):
                    if action_fields[i]["privileged"].b(False):
                        has_priv = True
                        break
            if has_priv:
                raise _bad(
                    game,
                    "exact snapshots can expose hidden information. Set forbid_private_state=false only for privileged diagnostics",
                )

        if not schema["capabilities"].contains("snapshot_restore"):
            raise _bad(game, "needs the simulator capability snapshot_restore")

        var policy_node = la["policy"]
        var policy = String("action_types")
        if policy_node.kind() != "null":
            if policy_node.kind() != "string":
                raise _bad(
                    game,
                    String(
                        "policy ",
                        policy_node.dump(),
                        " not in ('action_types', 'reference', 'first')",
                    ),
                )
            policy = policy_node.s()
        if policy != "action_types" and policy != "reference" and policy != "first":
            raise _bad(
                game,
                String(
                    "policy '",
                    policy,
                    "' not in ('action_types', 'reference', 'first')",
                ),
            )

        var others_node = la["others"]
        var others = String("reference")
        if others_node.kind() != "null":
            if others_node.kind() != "string":
                raise _bad(
                    game,
                    String(
                        "others ",
                        others_node.dump(),
                        " not in ('reference', 'policy', 'first', 'stop')",
                    ),
                )
            others = others_node.s()
        if (
            others != "reference"
            and others != "policy"
            and others != "first"
            and others != "stop"
        ):
            raise _bad(
                game,
                String(
                    "others '",
                    others,
                    "' not in ('reference', 'policy', 'first', 'stop')",
                ),
            )

        var max_steps = _nonneg_int(la, "max_steps", 1, game)
        var max_other_steps = _nonneg_int(la, "max_other_steps", 200, game)
        var max_actions = _nonneg_int(la, "max_actions", 0, game)
        var scratch_count = _nonneg_int(la, "scratch_envs", 0, game)

        var multiplayer = schema.path("players.max").i(1) > 1
        var uses_ref = (policy == "reference") or (
            multiplayer
            and (others == "reference" or (others == "policy" and policy == "reference"))
        )
        if uses_ref and not schema["capabilities"].contains("reference_bot"):
            raise _bad(
                game,
                "the continuation uses the reference bot (policy or others = \"reference\"), but the simulator lacks the capability reference_bot",
            )

        var prio = _parse_action_types(la, "action_types", action_types, game)
        var stop_after = _parse_action_types(la, "stop_after", action_types, game)
        var only_when = _parse_action_types(la, "only_when", action_types, game)
        var has_only_when = len(only_when) > 0

        var needs_types = max_steps > 0 or (multiplayer and others == "policy")
        if policy == "action_types" and needs_types and len(prio) == 0:
            raise _bad(
                game,
                "policy = \"action_types\" needs action_types (such as [\"end_turn\"])",
            )

        var fields = List[Json]()
        var deltas = List[DeltaSpec]()
        var raw_fields = la["fields"]
        if raw_fields.kind() != "null" and raw_fields.kind() != "array":
            raise _bad(game, "fields must be an array")
        for i in range(len(raw_fields)):
            var item = raw_fields[i]
            if item.kind() != "string":
                raise _bad(
                    game,
                    String(
                        "fields: ",
                        item.dump(),
                        " is not \"type.field\" or \"type[i].field\"",
                    ),
                )
            var spec = item.s()
            var parsed = _parse_field_spec(spec)
            if not parsed[0]:
                raise _bad(
                    game,
                    String(
                        "fields: '",
                        spec,
                        "' is not \"type.field\" or \"type[i].field\"",
                    ),
                )
            var tname = parsed[1].copy()
            var has_idx = parsed[2]
            var idx = parsed[3]
            var fname = parsed[4].copy()
            var et_idx: Int
            try:
                et_idx = find_name(entities, tname)
            except:
                raise _bad(
                    game,
                    String("fields: '", spec, "': schema has no entity type '", tname, "'"),
                )
            var et = entities[et_idx]
            var et_fields = et["fields"]
            var col: Int
            try:
                col = find_name(et_fields, fname)
            except:
                raise _bad(
                    game,
                    String(
                        "fields: '",
                        spec,
                        "': entity type '",
                        tname,
                        "' has no field '",
                        fname,
                        "'",
                    ),
                )
            var f = et_fields[col]
            var fkind = f["kind"].s()
            if fkind != "float" and fkind != "bool":
                raise _bad(
                    game,
                    String(
                        "fields: '",
                        spec,
                        "' is a ",
                        fkind,
                        " field; only float and bool fields have a delta",
                    ),
                )
            if f["privileged"].b(False):
                raise _bad(
                    game,
                    String(
                        "fields: '",
                        spec,
                        "' is privileged; its delta would show the policy hidden information",
                    ),
                )
            var cap = et["capacity"].i()
            if has_idx and idx >= cap:
                raise _bad(
                    game,
                    String(
                        "fields: '",
                        spec,
                        "': entity ",
                        idx,
                        " is past the capacity ",
                        cap,
                        " of '",
                        tname,
                        "'",
                    ),
                )
            var where = String(tname, idx) if has_idx else tname.copy()
            var what = (
                String("entity ", idx, " of type ", tname)
                if has_idx
                else String("summed over ", tname, " entities")
            )
            deltas.append(DeltaSpec(et_idx, col, len(et_fields), idx if has_idx else -1, cap))
            fields.append(
                _make_field(
                    String("la_delta_", where, "_", fname),
                    "float",
                    _source_norm(f),
                    String("lookahead: change of ", fname, " (", what, ")"),
                )
            )

        var removed = List[Int]()
        var raw_removed = la["entities_removed"]
        if raw_removed.kind() != "null" and raw_removed.kind() != "array":
            raise _bad(game, "entities_removed must be an array")
        for i in range(len(raw_removed)):
            var item = raw_removed[i]
            var tname = item.s() if item.kind() == "string" else item.dump()
            var et_idx = -1
            if item.kind() == "string":
                try:
                    et_idx = find_name(entities, tname)
                except:
                    et_idx = -1
            if et_idx < 0:
                raise _bad(
                    game, String("entities_removed: no entity type '", tname, "'")
                )
            removed.append(et_idx)
            fields.append(
                _make_field(
                    String("la_removed_", tname),
                    "float",
                    _default_norm(),
                    String("lookahead: drop in the number of ", tname, " entities"),
                )
            )

        var game_over = la["game_over"].b(True)
        if game_over:
            fields.append(
                _make_field(
                    "la_win",
                    "float",
                    _default_norm(),
                    "lookahead: the game ended; the acting seat's score",
                )
            )
            fields.append(
                _make_field(
                    "la_loss",
                    "float",
                    _default_norm(),
                    "lookahead: the game ended; 1 minus the acting seat's score",
                )
            )

        if len(fields) == 0:
            raise _bad(game, "no hint fields: set fields, entities_removed or game_over")

        fields.append(
            _make_field(
                "la_error",
                "bool",
                _default_norm(),
                "lookahead: the simulator failed during the lookahead",
            )
        )

        var seen = Set[String]()
        var dups = List[String]()
        var existing = Set[String]()
        for i in range(len(action_fields)):
            existing.add(action_fields[i]["name"].s())
        var clashes = List[String]()
        for i in range(len(fields)):
            var fname = fields[i]["name"].s()
            if fname in seen and fname not in dups:
                dups.append(fname.copy())
            seen.add(fname.copy())
            if fname in existing and fname not in clashes:
                clashes.append(fname.copy())
            if not _is_valid_name(fname):
                raise _bad(
                    game,
                    String("hint name '", fname, "' must match ^[a-z][a-z0-9_]*$"),
                )
        if len(dups) > 0:
            raise _bad(
                game, String("fields give duplicate names [", ", ".join(dups), "]")
            )
        if len(clashes) > 0:
            raise _bad(
                game,
                String(
                    "hint names [",
                    ", ".join(clashes),
                    "] clash with the schema's action fields",
                ),
            )

        self.fields = fields^
        self.deltas = deltas^
        self.removed = removed^
        self.prio = prio^
        self.stop_after = stop_after^
        self.only_when = only_when^
        self.has_only_when = has_only_when
        self.policy = policy^
        self.others = others^
        self.max_steps = max_steps
        self.max_other_steps = max_other_steps
        self.max_actions = max_actions
        self.scratch_envs = scratch_count
        self.game_over = game_over
        self.multiplayer = multiplayer
        self.base_action_fields = len(action_fields)

        self.hint_seconds = 0.0
        self.hint_calls = 0
        self.hint_decisions = 0
        self.hint_frames = 0
        self.hint_skipped = 0
        self.hint_lookaheads = 0
        self.hint_sim_steps = 0
        self.hint_rounds = 0
        self.hint_errors = 0
        self.recent_errors = List[String]()

    def stats(self) -> Json:
        var out = Json.obj()
        out.set("hint_seconds", Json(self.hint_seconds))
        out.set("hint_calls", Json(self.hint_calls))
        out.set("hint_decisions", Json(self.hint_decisions))
        out.set("hint_frames", Json(self.hint_frames))
        out.set("hint_skipped", Json(self.hint_skipped))
        out.set("hint_lookaheads", Json(self.hint_lookaheads))
        out.set("hint_sim_steps", Json(self.hint_sim_steps))
        out.set("hint_rounds", Json(self.hint_rounds))
        out.set("hint_errors", Json(self.hint_errors))
        return out^

    def apply_schema(self, schema: Json) -> Json:
        var out = schema.copy()
        var af = out["action_fields"]
        if af.kind() != "array":
            af = Json.array()
        for i in range(len(self.fields)):
            af.push(self.fields[i])
        out.set("action_fields", af)
        return out^

    def _note(mut self, count: Int, msg: String):
        self.hint_errors += count
        if len(self.recent_errors) >= MAX_RECENT_ERRORS:
            _ = self.recent_errors.pop(0)
        self.recent_errors.append(msg.copy())

    def _values(self, frame: Frame) -> Tuple[List[Float64], List[Float64]]:
        var d_count = len(self.deltas)
        var r_count = len(self.removed)
        var v = List[Float64](length=d_count, fill=0.0)
        for j in range(d_count):
            ref d = self.deltas[j]
            ref ent = frame.entities[d.entity_idx]
            var count = len(ent.ids)
            if d.index < 0:
                var total = Float64(0.0)
                for row in range(count):
                    total += Float64(ent.fields[row * d.entity_width + d.field_col])
                v[j] = total
            elif d.index < count:
                v[j] = Float64(ent.fields[d.index * d.entity_width + d.field_col])
        var c = List[Float64](length=r_count, fill=0.0)
        for j in range(r_count):
            c[j] = Float64(len(frame.entities[self.removed[j]].ids))
        return (v^, c^)

    def compute(mut self, mut sim: Sim, env: Int, frame: Frame) -> List[Float32]:
        """Compute lookahead hints for `frame` of `env`, restoring `env` intact afterwards.
        Returns flattened float32 `[len(frame.action_type), len(self.fields)]`."""
        var t0 = now()
        self.hint_calls += 1
        self.hint_decisions += 1
        var n = len(frame.action_type)
        var width = len(self.fields)
        var out = List[Float32](length=n * width, fill=Float32(0.0))
        if n == 0:
            self.hint_seconds += now() - t0
            return out^

        var skip = False
        if self.has_only_when and not _has_any(frame.action_type, self.only_when):
            skip = True
        if self.max_actions > 0 and n > self.max_actions:
            skip = True
        if skip:
            self.hint_skipped += 1
            self.hint_seconds += now() - t0
            return out^

        self.hint_frames += 1
        self.hint_lookaheads += n
        var init_vals = self._values(frame)
        ref v0 = init_vals[0]
        ref c0 = init_vals[1]
        var seat = frame.to_play
        var d_count = len(self.deltas)
        var r_count = len(self.removed)
        var single = not self.multiplayer

        var handle: Int
        try:
            handle = sim.snapshot(env)
        except e:
            for a in range(n):
                out[a * width + width - 1] = Float32(1.0)
            self._note(n, String("snapshot: ", e))
            self.hint_seconds += now() - t0
            return out^

        var dirty = False
        for a in range(n):
            if dirty:
                try:
                    sim.restore(env, handle)
                except e:
                    out[a * width + width - 1] = Float32(1.0)
                    self._note(1, String("restore: ", e))
                    continue

            dirty = True
            var v = v0.copy()
            var c = c0.copy()
            var win = Float64(0.0)
            var loss = Float64(0.0)
            var errored = False
            var own_steps = 0
            var other_steps = 0
            var ended = _in_list(frame.action_type[a], self.stop_after)
            var next_action = a

            while True:
                var outcome: Outcome
                try:
                    outcome = sim.step(env, next_action)
                except e:
                    errored = True
                    self._note(1, String("step: ", e))
                    break
                self.hint_sim_steps += 1
                self.hint_rounds += 1

                if outcome.status < 0 or outcome.error.byte_length() > 0:
                    errored = True
                    var msg = (
                        outcome.error
                        if outcome.error.byte_length() > 0
                        else String("simulator step error")
                    )
                    self._note(1, msg)
                    break

                if outcome.done:
                    if seat >= 0 and seat < len(outcome.scores):
                        win = Float64(outcome.scores[seat])
                        loss = 1.0 - win
                    else:
                        errored = True
                        self._note(1, String("score missing for seat ", seat))
                    break

                var ob: Frame
                try:
                    ob = sim.frame(env)
                except e:
                    errored = True
                    self._note(1, String("frame: ", e))
                    break

                var own = ob.to_play == seat
                if own:
                    var cur = self._values(ob)
                    v = cur[0].copy()
                    c = cur[1].copy()

                var stop_here = False
                if own and ended:
                    if single or _has_any(ob.action_type, self.stop_after):
                        stop_here = True
                if stop_here:
                    break

                var mine = own and not ended
                var rule = self.policy.copy()
                if mine:
                    if own_steps >= self.max_steps:
                        break
                else:
                    if self.others == "stop" or other_steps >= self.max_other_steps:
                        break
                    rule = (
                        self.policy.copy()
                        if self.others == "policy"
                        else self.others.copy()
                    )

                var ob_n = len(ob.action_type)
                if ob_n == 0:
                    break

                var choice: Int
                if rule == "first":
                    choice = 0
                elif rule == "action_types":
                    choice = _by_types(ob.action_type, self.prio)
                else:
                    try:
                        choice = sim.reference(env)
                    except e:
                        errored = True
                        self._note(1, String("reference_actions: ", e))
                        break
                    if choice < 0 or choice >= ob_n:
                        errored = True
                        self._note(
                            1,
                            String(
                                "reference_actions gave ",
                                choice,
                                ", outside the legal actions",
                            ),
                        )
                        break

                if choice < 0:
                    break

                if mine:
                    own_steps += 1
                    if len(self.stop_after) > 0:
                        ended = ended or _in_list(ob.action_type[choice], self.stop_after)
                else:
                    other_steps += 1
                next_action = choice

            var row_off = a * width
            if errored:
                out[row_off + width - 1] = Float32(1.0)
            else:
                for j in range(d_count):
                    out[row_off + j] = Float32(v[j] - v0[j])
                for j in range(r_count):
                    out[row_off + d_count + j] = Float32(c0[j] - c[j])
                if self.game_over:
                    out[row_off + d_count + r_count] = Float32(win)
                    out[row_off + d_count + r_count + 1] = Float32(loss)
                out[row_off + width - 1] = Float32(0.0)

        if dirty:
            try:
                sim.restore(env, handle)
            except e:
                self._note(0, String("restore: ", e))
        try:
            sim.release(handle)
        except e:
            self._note(0, String("release: ", e))

        self.hint_seconds += now() - t0
        return out^

    def add(mut self, mut sim: Sim, env: Int, mut frame: Frame) raises:
        """Compute lookahead hints for `frame` and append them to `frame.action_fields` in place."""
        var n = len(frame.action_type)
        var base_width = len(sim.schema["action_fields"])
        if len(frame.action_fields) != n * base_width:
            raise Error(
                String(
                    "expected ",
                    n * base_width,
                    " action fields for ",
                    n,
                    " actions, got ",
                    len(frame.action_fields),
                )
            )
        var hints = self.compute(sim, env, frame)
        if n == 0:
            return
        var extra_width = len(self.fields)
        var combined = List[Float32](capacity=n * (base_width + extra_width))
        for a in range(n):
            var base_off = a * base_width
            for j in range(base_width):
                combined.append(frame.action_fields[base_off + j])
            var hint_off = a * extra_width
            for j in range(extra_width):
                combined.append(hints[hint_off + j])
        frame.action_fields = combined^


def model_schema(schema: Json, cfg: Json) raises -> Json:
    """Return `schema` with any enabled lookahead hint action fields appended, then the
    native public history (alphaarena.features.history), which always comes last."""
    var out = schema.copy()
    if lookahead_on(cfg):
        var provider = LookaheadHints(cfg, schema)
        out = provider.apply_schema(schema)
    return HistorySpec(cfg, schema).apply_schema(out)


def add_hints(mut sim: Sim, env: Int, mut frame: Frame, cfg: Json) raises:
    """Compute any enabled lookahead hints for `env` and append them to `frame.action_fields` in place."""
    if not lookahead_on(cfg):
        return
    var provider = LookaheadHints(cfg, sim.schema)
    provider.add(sim, env, frame)
