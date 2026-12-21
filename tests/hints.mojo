"""Behavioral tests for native Mojo lookahead hints (src/alphaarena/hints/*.mojo)."""
from alphaarena.config import load_config, override_config
from alphaarena.data import Entities, Frame, Json, Rng
from alphaarena.frames import encode_frame
from alphaarena.hints import (
    LookaheadHints,
    add_hints,
    cost_summary,
    lookahead_on,
    model_schema,
    scratch_envs,
)
from alphaarena.model import Net
from alphaarena.model.checkpoint import remove_temp, temp_checkpoint
from alphaarena.schema import find_name, validate_schema
from alphaarena.sim import Sim


def fail(msg: String) raises:
    raise Error(msg)


def assert_true(cond: Bool, msg: String) raises:
    if not cond:
        fail(msg)


def assert_eq_int(a: Int, b: Int, msg: String) raises:
    if a != b:
        fail(String(msg, ": got ", a, ", expected ", b))


def assert_eq_str(a: String, b: String, msg: String) raises:
    if a != b:
        fail(String(msg, ": got '", a, "', expected '", b, "'"))


def assert_close(a: Float32, b: Float32, tol: Float32, msg: String) raises:
    if abs(a - b) > tol:
        fail(String(msg, ": ", a, " differs from ", b))


def frame_bytes(schema: Json, frame: Frame) -> List[UInt8]:
    var data = List[UInt8]()
    encode_frame(schema, frame, data)
    return data^


def bytes_equal(a: List[UInt8], b: List[UInt8]) -> Bool:
    if len(a) != len(b):
        return False
    for i in range(len(a)):
        if a[i] != b[i]:
            return False
    return True


def toy_cfg(extra: List[String] = List[String]()) raises -> Json:
    var overs = List[String]()
    overs.append("hints.lookahead.enabled=true")
    for i in range(len(extra)):
        overs.append(extra[i].copy())
    return load_config("configs/toy.toml", overs)


def mp_cfg(extra: List[String] = List[String]()) raises -> Json:
    var overs = List[String]()
    overs.append("hints.lookahead.enabled=true")
    for i in range(len(extra)):
        overs.append(extra[i].copy())
    return load_config("configs/toy_mp.toml", overs)


def with_la_over(base: Json, key: String, val: Json) -> Json:
    var cfg = base.copy()
    var hints = cfg["hints"]
    var la = hints["lookahead"]
    la.set(key, val)
    hints.set("lookahead", la)
    cfg.set("hints", hints)
    return cfg^


def expect_error(cfg: Json, schema: Json, needle: String, label: String) raises:
    var raised = False
    var msg = String()
    try:
        _ = model_schema(schema, cfg)
    except e:
        raised = True
        msg = String(e)
    if not raised:
        fail(String(label, ": expected error containing '", needle, "', but succeeded"))
    if needle not in msg:
        fail(String(label, ": expected '", needle, "' in error '", msg, "'"))


def _ref_in_list(val: Int, items: List[Int]) -> Bool:
    for i in range(len(items)):
        if items[i] == val:
            return True
    return False


def _ref_values(schema: Json, la: Json, frame: Frame) raises -> Tuple[List[Float64], List[Float64]]:
    var entities = schema["entity_types"]
    var raw_fields = la["fields"]
    var v = List[Float64]()
    for i in range(len(raw_fields)):
        var spec = raw_fields[i].s()
        var parts = spec.split(".")
        var tpart = String(parts[0])
        var fname = String(parts[1])
        var has_idx = False
        var idx = -1
        if "[" in tpart:
            var bparts = tpart.split("[")
            var entity_name = String(bparts[0])
            var num_str = String(bparts[1].split("]")[0])
            tpart = entity_name^
            idx = Int(num_str)
            has_idx = True
        var et_idx = find_name(entities, tpart)
        var et_fields = entities[et_idx]["fields"]
        var col = find_name(et_fields, fname)
        var width = len(et_fields)
        ref ent = frame.entities[et_idx]
        var count = len(ent.ids)
        if not has_idx:
            var total = Float64(0.0)
            for row in range(count):
                total += Float64(ent.fields[row * width + col])
            v.append(total)
        elif idx < count:
            v.append(Float64(ent.fields[idx * width + col]))
        else:
            v.append(0.0)
    var raw_removed = la["entities_removed"]
    var c = List[Float64]()
    for i in range(len(raw_removed)):
        var et_idx = find_name(entities, raw_removed[i].s())
        c.append(Float64(len(frame.entities[et_idx].ids)))
    return (v^, c^)


def reference_hints(mut sim: Sim, env: Int, cfg: Json) raises -> List[Float32]:
    """Independent reference implementation directly from the documented lookahead rules."""
    var la = cfg.path("hints.lookahead")
    var sc = sim.schema.copy()
    var atypes = sc["action_types"]
    var prio = List[Int]()
    var raw_prio = la["action_types"]
    for i in range(len(raw_prio)):
        prio.append(find_name(atypes, raw_prio[i].s()))
    var stop_after = List[Int]()
    var raw_stop = la["stop_after"]
    for i in range(len(raw_stop)):
        stop_after.append(find_name(atypes, raw_stop[i].s()))
    var only_when = List[Int]()
    var raw_only = la["only_when"]
    for i in range(len(raw_only)):
        only_when.append(find_name(atypes, raw_only[i].s()))

    var policy = la["policy"].s("action_types")
    var others = la["others"].s("reference")
    var max_steps = la["max_steps"].i(1)
    var max_other_steps = la["max_other_steps"].i(200)
    var max_actions = la["max_actions"].i(0)
    var game_over = la["game_over"].b(True)
    var single = sc.path("players.max").i(1) <= 1

    var f0 = sim.frame(env)
    var n = len(f0.action_type)
    var d_count = len(la["fields"])
    var r_count = len(la["entities_removed"])
    var width = d_count + r_count + (2 if game_over else 0) + 1
    var out = List[Float32](length=n * width, fill=Float32(0.0))
    if n == 0:
        return out^

    if len(only_when) > 0:
        var matched = False
        for a in range(n):
            if _ref_in_list(f0.action_type[a], only_when):
                matched = True
        if not matched:
            return out^
    if max_actions > 0 and n > max_actions:
        return out^

    var init_vals = _ref_values(sc, la, f0)
    ref v0 = init_vals[0]
    ref c0 = init_vals[1]
    var seat = f0.to_play
    var snap = sim.snapshot(env)

    for a in range(n):
        sim.restore(env, snap)
        var ended = _ref_in_list(f0.action_type[a], stop_after)
        var res = sim.step(env, a)
        var v = v0.copy()
        var c = c0.copy()
        var win = Float64(0.0)
        var loss = Float64(0.0)
        var err = False
        var own_steps = 0
        var other_steps = 0
        while True:
            if res.done or res.status < 0:
                if res.status < 0 or res.error.byte_length() > 0:
                    err = True
                else:
                    win = Float64(res.scores[seat])
                    loss = 1.0 - win
                break
            var ob = sim.frame(env)
            var own = ob.to_play == seat
            if own:
                var vals = _ref_values(sc, la, ob)
                v = vals[0].copy()
                c = vals[1].copy()
            var has_stop = False
            for j in range(len(ob.action_type)):
                if _ref_in_list(ob.action_type[j], stop_after):
                    has_stop = True
            if own and ended and (single or has_stop):
                break
            var x = -1
            if own and not ended:
                if own_steps >= max_steps:
                    break
                if policy == "first":
                    x = 0 if len(ob.action_type) > 0 else -1
                elif policy == "reference":
                    x = sim.reference(env)
                else:
                    for p in range(len(prio)):
                        for j in range(len(ob.action_type)):
                            if ob.action_type[j] == prio[p]:
                                x = j
                                break
                        if x >= 0:
                            break
                if x < 0:
                    break
                own_steps += 1
                if _ref_in_list(ob.action_type[x], stop_after):
                    ended = True
            else:
                if others == "stop" or other_steps >= max_other_steps:
                    break
                var rule = policy if others == "policy" else others
                if rule == "first":
                    x = 0 if len(ob.action_type) > 0 else -1
                elif rule == "reference":
                    x = sim.reference(env)
                else:
                    for p in range(len(prio)):
                        for j in range(len(ob.action_type)):
                            if ob.action_type[j] == prio[p]:
                                x = j
                                break
                        if x >= 0:
                            break
                if x < 0:
                    break
                other_steps += 1
            res = sim.step(env, x)
        var off = a * width
        if err:
            out[off + width - 1] = Float32(1.0)
        else:
            for j in range(d_count):
                out[off + j] = Float32(v[j] - v0[j])
            for j in range(r_count):
                out[off + d_count + j] = Float32(c0[j] - c[j])
            if game_over:
                out[off + d_count + r_count] = Float32(win)
                out[off + d_count + r_count + 1] = Float32(loss)
            out[off + width - 1] = Float32(0.0)

    sim.restore(env, snap)
    sim.release(snap)
    return out^


def compare_with_reference(mut sim: Sim, env: Int, cfg: Json, label: String) raises -> Bool:
    var raw = sim.frame(env)
    var before_bytes = frame_bytes(sim.schema, raw)
    var base_width = len(sim.schema["action_fields"])
    var n = len(raw.action_type)
    var hinted = raw.copy()
    add_hints(sim, env, hinted, cfg)
    var after_bytes = frame_bytes(sim.schema, sim.frame(env))
    assert_true(bytes_equal(before_bytes, after_bytes), String(label, ": env state changed after add_hints"))

    var want = reference_hints(sim, env, cfg)
    var ms = model_schema(sim.schema, cfg)
    var total_width = len(ms["action_fields"])
    var extra_width = total_width - base_width
    assert_eq_int(len(hinted.action_fields), n * total_width, String(label, ": action_fields length"))
    var any_nonzero = False
    for a in range(n):
        for j in range(base_width):
            assert_close(
                hinted.action_fields[a * total_width + j],
                raw.action_fields[a * base_width + j],
                Float32(0.0),
                String(label, ": base action field corrupted"),
            )
        for j in range(extra_width):
            var got = hinted.action_fields[a * total_width + base_width + j]
            var exp = want[a * extra_width + j]
            assert_close(got, exp, Float32(0.0), String(label, ": hint mismatch action ", a, " col ", j))
            if got != 0:
                any_nonzero = True
    return any_nonzero


# ---- Test 1: fields, names, groups, normalization, disable_groups, scratch_envs ----

def test_fields_names_groups_and_normalization() raises:
    var cfg = toy_cfg([
        'hints.lookahead.fields=["player.hp", "enemy.hp", "enemy[1].hp", "player.energy"]',
        'hints.lookahead.entities_removed=["enemy", "card"]',
    ])
    var sim = Sim(cfg, 1)
    var base_af = len(sim.schema["action_fields"])
    var ms = model_schema(sim.schema, cfg)
    validate_schema(ms)
    assert_eq_int(len(sim.schema["action_fields"]), base_af, "sim.schema must remain unmodified")

    var af = ms["action_fields"]
    var expected: List[String] = [
        "la_delta_player_hp",
        "la_delta_enemy_hp",
        "la_delta_enemy1_hp",
        "la_delta_player_energy",
        "la_removed_enemy",
        "la_removed_card",
        "la_win",
        "la_loss",
        "la_error",
    ]
    assert_eq_int(len(af) - base_af, len(expected), "extra action field count")
    for i in range(len(expected)):
        var f = af[base_af + i]
        assert_eq_str(f["name"].s(), expected[i], String("field name ", i))
        assert_eq_str(f["hint_group"].s(), "lookahead", String("hint_group ", i))
    # Source norm preserved: player.hp has scale 30; player.energy has none
    var hp_field = af[base_af]
    assert_eq_str(hp_field["norm"]["kind"].s(), "scale", "player.hp norm kind")
    assert_close(Float32(hp_field["norm"]["scale"].f()), Float32(30.0), Float32(1e-6), "player.hp norm scale")
    var energy_field = af[base_af + 3]
    assert_eq_str(energy_field["norm"]["kind"].s(), "none", "player.energy norm kind")
    assert_eq_str(af[base_af + 4]["norm"]["kind"].s(), "none", "la_removed norm kind")
    assert_eq_str(af[base_af + 8]["kind"].s(), "bool", "la_error kind")

    # Implicit float norm (symlog) vs bool norm (none)
    var custom_schema = Json.parse(
        '{"protocol_version":1,"game":"norm_test","capabilities":["snapshot_restore"],'
        '"entity_types":[{"name":"u","capacity":2,"fields":['
        '{"name":"x","kind":"float"},'
        '{"name":"flag","kind":"bool"}'
        ']}],"action_types":[{"name":"go","slots":[]}],"action_fields":[],"max_actions":2}'
    )
    var custom_cfg = Json.parse(
        '{"hints":{"disable_groups":[],"lookahead":{'
        '"enabled":true,"policy":"first","max_steps":0,"fields":["u.x","u.flag"],"game_over":false'
        '}}}'
    )
    var custom_ms = model_schema(custom_schema, custom_cfg)
    validate_schema(custom_ms)
    assert_eq_str(custom_ms["action_fields"][0]["norm"]["kind"].s(), "symlog", "implicit float norm -> symlog")
    assert_eq_str(custom_ms["action_fields"][1]["norm"]["kind"].s(), "none", "implicit bool norm -> none")

    # scratch_envs helper & disable_groups
    assert_eq_int(scratch_envs(cfg, 4), 4 * 32, "scratch_envs 4")
    assert_eq_int(scratch_envs(cfg, 100), 1024, "scratch_envs cap 1024")
    assert_eq_int(scratch_envs(toy_cfg(["hints.lookahead.max_actions=5"]), 4), 20, "scratch_envs max_actions=5")
    assert_eq_int(scratch_envs(toy_cfg(["hints.lookahead.scratch_envs=7"]), 4), 7, "scratch_envs explicit=7")

    var off = load_config("configs/toy.toml", List[String]())
    assert_true(not lookahead_on(off), "off should disable lookahead")
    assert_eq_int(scratch_envs(off, 8), 0, "off scratch_envs 0")
    assert_eq_int(len(model_schema(sim.schema, off)["action_fields"]), base_af, "off schema unchanged")

    var grp = override_config(cfg, ['hints.disable_groups=["lookahead"]'])
    assert_true(not lookahead_on(grp), "disable_groups should disable lookahead")
    assert_eq_int(scratch_envs(grp, 8), 0, "disabled scratch_envs 0")
    assert_eq_int(len(model_schema(sim.schema, grp)["action_fields"]), base_af, "disabled schema unchanged")
    sim.reset(0, 1, Json.obj())
    var f_before = sim.frame(0)
    var f_after = f_before.copy()
    add_hints(sim, 0, f_after, grp)
    assert_eq_int(len(f_after.action_fields), len(f_before.action_fields), "disabled add_hints is no-op")
    print("  [ok] test_fields_names_groups_and_normalization")


# ---- Test 2: bad configs refused ----

def test_bad_configs_are_refused() raises:
    var base = toy_cfg([
        'hints.lookahead.action_types=["end_turn"]',
        'hints.lookahead.fields=["enemy.hp"]',
        'hints.lookahead.entities_removed=[]',
    ])
    var sim = Sim(base, 1)
    var sc = sim.schema.copy()

    expect_error(with_la_over(base, "fields", Json.parse('["enemy.protects"]')), sc, "ref field", "ref field")
    expect_error(with_la_over(base, "fields", Json.parse('["enemy.next_intent"]')), sc, "privileged", "privileged field")
    expect_error(with_la_over(base, "fields", Json.parse('["enemy.nope"]')), sc, "no field", "missing field")
    expect_error(with_la_over(base, "fields", Json.parse('["dragon.hp"]')), sc, "dragon", "missing entity")
    expect_error(with_la_over(base, "fields", Json.parse('["hp"]')), sc, "type.field", "bad spec")
    expect_error(with_la_over(base, "fields", Json.parse('["enemy[-1].hp"]')), sc, "type.field", "negative index")
    expect_error(with_la_over(base, "fields", Json.parse('["enemy[5].hp"]')), sc, "capacity", "past capacity")
    expect_error(with_la_over(base, "entities_removed", Json.parse('["dragon"]')), sc, "dragon", "missing removed entity")
    expect_error(with_la_over(base, "action_types", Json.parse('["fly"]')), sc, "unknown action types", "bad action_types")
    expect_error(with_la_over(base, "only_when", Json.parse('["fly"]')), sc, "unknown action types", "bad only_when")
    expect_error(with_la_over(base, "stop_after", Json.parse('["fly"]')), sc, "unknown action types", "bad stop_after")
    expect_error(with_la_over(base, "action_types", Json.parse('[]')), sc, "needs action_types", "empty action_types")
    expect_error(with_la_over(base, "policy", Json("best")), sc, "policy", "bad policy")
    expect_error(with_la_over(base, "others", Json("nobody")), sc, "others", "bad others")
    expect_error(with_la_over(base, "max_steps", Json(-1)), sc, "max_steps", "negative max_steps")
    expect_error(with_la_over(base, "max_other_steps", Json(-2)), sc, "max_other_steps", "negative max_other_steps")
    expect_error(with_la_over(base, "max_actions", Json(-1)), sc, "max_actions", "negative max_actions")
    expect_error(with_la_over(base, "scratch_envs", Json(-1)), sc, "scratch_envs", "negative scratch_envs")

    var empty_hints = with_la_over(base, "fields", Json.parse('[]'))
    empty_hints = with_la_over(empty_hints, "entities_removed", Json.parse('[]'))
    empty_hints = with_la_over(empty_hints, "game_over", Json(False))
    expect_error(empty_hints, sc, "no hint fields", "no hint fields")

    expect_error(with_la_over(base, "fields", Json.parse('["enemy.hp", "enemy.hp"]')), sc, "duplicate", "duplicate hint fields")

    var clash_schema = sc.copy()
    var af = clash_schema["action_fields"]
    af.push(Json.parse('{"name":"la_win","kind":"float"}'))
    clash_schema.set("action_fields", af)
    expect_error(base, clash_schema, "clash", "action_fields clash")
    print("  [ok] test_bad_configs_are_refused")


# ---- Test 3: capabilities and private state guard ----

def test_capabilities_and_private_state_guard() raises:
    var cfg_no_snap = toy_cfg(['simulator.options={"capabilities":["deterministic_seed","reference_bot"]}'])
    var sim_no_snap = Sim(cfg_no_snap, 1)
    expect_error(cfg_no_snap, sim_no_snap.schema, "snapshot_restore", "missing snapshot_restore")

    var cfg_no_ref = toy_cfg([
        'hints.lookahead.policy="reference"',
        'simulator.options={"capabilities":["snapshot_restore"]}',
    ])
    var sim_no_ref = Sim(cfg_no_ref, 1)
    expect_error(cfg_no_ref, sim_no_ref.schema, "reference_bot", "policy=reference needs reference_bot")

    var mp_no_ref = mp_cfg(['simulator.options={"capabilities":["snapshot_restore"]}'])
    var sim_mp_no_ref = Sim(mp_no_ref, 1)
    expect_error(mp_no_ref, sim_mp_no_ref.schema, "reference_bot", "others=reference needs reference_bot")

    # Multiplayer with others="first" does NOT need reference_bot
    var mp_first_no_ref = mp_cfg([
        'hints.lookahead.others="first"',
        'simulator.options={"capabilities":["snapshot_restore"]}',
    ])
    var sim_mp_first = Sim(mp_first_no_ref, 1)
    _ = model_schema(sim_mp_first.schema, mp_first_no_ref)

    # Guarding private state: toy has enemy.next_intent privileged
    var toy_forbid = toy_cfg(["hints.lookahead.forbid_private_state=true"])
    var sim_toy = Sim(toy_forbid, 1)
    expect_error(toy_forbid, sim_toy.schema, "exact snapshots", "toy forbid_private_state")

    # Guarding private state: Solitaire ships with forbid_private_state=true
    var sol_cfg = load_config("configs/solitaire.toml", ["hints.lookahead.enabled=true"])
    var sim_sol = Sim(sol_cfg, 1)
    expect_error(sol_cfg, sim_sol.schema, "exact snapshots", "solitaire rejects private snapshot hints")

    # Solitaire with forbid_private_state=false succeeds
    var sol_ok = load_config("configs/solitaire.toml", [
        "hints.lookahead.enabled=true",
        "hints.lookahead.forbid_private_state=false",
    ])
    validate_schema(model_schema(sim_sol.schema, sol_ok))
    print("  [ok] test_capabilities_and_private_state_guard")


# ---- Test 4: toy exact rules check ----

def test_toy_attack_hint_is_exact() raises:
    var cfg = toy_cfg()
    var sim = Sim(cfg, 16)
    for e in range(16):
        sim.reset(e, 500 + e, Json.obj())
    var prov = LookaheadHints(cfg, sim.schema)
    # Fields in toy.toml: la_delta_player_hp (0), la_delta_enemy_hp (1), la_removed_enemy (2), la_win (3), la_loss (4), la_error (5)
    var w = len(prov.fields)
    assert_eq_int(w, 6, "toy hint field count")
    var checked = 0
    var rng = Rng(5)
    for _ in range(4):
        for e in range(16):
            var f = sim.frame(e)
            var out = prov.compute(sim, e, f)
            var g = sim.duels[e].copy()
            var alive_count = 0
            var hit = 0
            for i in range(len(g.enemies)):
                if g.enemies[i].hp > 0:
                    alive_count += 1
                    hit += g.enemies[i].intent
            for a in range(len(g.actions)):
                ref act = g.actions[a]
                var off = a * w
                if act.kind == 1:  # play
                    var card_idx = act.first
                    var card_id = g.hand[card_idx]
                    var cost = 1 if card_id < 2 else 2
                    var left = g.energy - cost
                    var another_playable = False
                    for k in range(len(g.hand)):
                        if k != card_idx:
                            var kc = 1 if g.hand[k] < 2 else 2
                            if kc <= left:
                                another_playable = True
                    if not another_playable:
                        continue  # toy ends turn automatically
                    var dmg = act.value
                    var tgt = act.target
                    if tgt >= 0 and dmg < g.enemies[tgt].hp:
                        var taken = max(0, hit - g.block)
                        if taken >= g.hp:
                            assert_close(out[off + 4], Float32(1.0), Float32(0.0), "death la_loss")
                            assert_close(out[off + 1], Float32(-dmg), Float32(0.0), "death la_delta_enemy_hp")
                            continue
                        assert_close(out[off + 1], Float32(-dmg), Float32(0.0), "attack la_delta_enemy_hp")
                        assert_close(out[off + 0], Float32(-taken), Float32(0.0), "attack la_delta_player_hp")
                        assert_close(out[off + 2], Float32(0.0), Float32(0.0), "attack la_removed_enemy")
                        assert_close(out[off + 3], Float32(0.0), Float32(0.0), "attack la_win")
                        assert_close(out[off + 5], Float32(0.0), Float32(0.0), "attack la_error")
                        assert_close(Float32(dmg), f.action_fields[a], Float32(0.0), "damage preview")
                        checked += 1
                    elif tgt >= 0 and alive_count == 1 and dmg >= g.enemies[tgt].hp:
                        assert_close(out[off + 3], Float32(1.0), Float32(0.0), "kill last la_win")
                        assert_close(out[off + 4], Float32(0.0), Float32(0.0), "kill last la_loss")
                    elif tgt < 0:
                        var taken = max(0, hit - g.block - 5)
                        if taken < g.hp:
                            assert_close(out[off + 0], Float32(-taken), Float32(0.0), "guard la_delta_player_hp")
            # Advance 2 random steps
            for _ in range(2):
                var cur = sim.frame(e)
                var res = sim.step(e, rng.rand(len(cur.action_type)))
                if res.done:
                    sim.reset(e, rng.rand(1000000), Json.obj())
    assert_true(checked > 50, String("expected > 50 checked attacks, got ", checked))
    print("  [ok] test_toy_attack_hint_is_exact (checked=", checked, ")")


# ---- Test 5: toy matches independent reference across configs ----

def test_toy_matches_reference() raises:
    var configs = List[Json]()
    configs.append(toy_cfg())
    configs.append(toy_cfg(["hints.lookahead.stop_after=[]", "hints.lookahead.max_steps=2"]))
    configs.append(toy_cfg(['hints.lookahead.policy="reference"', "hints.lookahead.max_steps=3", "hints.lookahead.stop_after=[]"]))
    configs.append(toy_cfg(['hints.lookahead.policy="first"', "hints.lookahead.max_steps=2", "hints.lookahead.stop_after=[]", "hints.lookahead.game_over=false"]))
    configs.append(toy_cfg([
        "hints.lookahead.max_steps=0",
        "hints.lookahead.stop_after=[]",
        'hints.lookahead.fields=["enemy[0].hp", "card.power"]',
        'hints.lookahead.entities_removed=["card"]',
    ]))

    for c_idx in range(len(configs)):
        var cfg = configs[c_idx].copy()
        var sim = Sim(cfg, 8)
        for e in range(8):
            sim.reset(e, 70 + e, Json.obj())
        var rng = Rng(2 + c_idx)
        for step_round in range(3):
            for e in range(8):
                _ = compare_with_reference(sim, e, cfg, String("toy cfg ", c_idx, " round ", step_round, " env ", e))
                for _ in range(3):
                    var cur = sim.frame(e)
                    var res = sim.step(e, rng.rand(len(cur.action_type)))
                    if res.done:
                        sim.reset(e, rng.rand(1000000), Json.obj())
    print("  [ok] test_toy_matches_reference")


# ---- Test 6: toy_mp matches reference + acting seat perspective ----

def test_toy_mp_matches_reference_and_perspective() raises:
    var configs = List[Json]()
    configs.append(mp_cfg())
    configs.append(mp_cfg(['hints.lookahead.others="first"', "hints.lookahead.game_over=false"]))
    configs.append(mp_cfg(['hints.lookahead.others="policy"', 'hints.lookahead.action_types=["pass", "refuse"]']))
    configs.append(mp_cfg(['hints.lookahead.others="stop"', "hints.lookahead.max_steps=0", "hints.lookahead.stop_after=[]"]))
    configs.append(mp_cfg(['hints.lookahead.policy="reference"', "hints.lookahead.stop_after=[]", "hints.lookahead.max_steps=2", "hints.lookahead.max_other_steps=3"]))

    for c_idx in range(len(configs)):
        var cfg = configs[c_idx].copy()
        var sim = Sim(cfg, 9)
        var players_choices: List[Int] = [2, 3, 4]
        for e in range(9):
            var s = Json.obj()
            s.set("players", Json(players_choices[e % 3]))
            sim.reset(e, 40 + e, s)
        var rng = Rng(4 + c_idx)
        var answering = 0
        for r in range(8):
            for e in range(9):
                var cur = sim.frame(e)
                answering += Int(cur.entities[0].fields[3])  # table.answering
                _ = compare_with_reference(sim, e, cfg, String("toy_mp cfg ", c_idx, " r ", r, " e ", e))
                for _ in range(2):
                    var f = sim.frame(e)
                    var res = sim.step(e, rng.rand(len(f.action_type)))
                    if res.done:
                        var s = Json.obj()
                        s.set("players", Json(players_choices[e % 3]))
                        sim.reset(e, rng.rand(1000000), s)
        assert_true(answering > 0, String("toy_mp cfg ", c_idx, ": expected answering frames"))

    # Own points from acting seat's perspective
    var cfg = mp_cfg()
    var sim = Sim(cfg, 12)
    var s3 = Json.obj()
    s3.set("players", Json(3))
    for e in range(12):
        sim.reset(e, 900 + e, s3)
    var prov = LookaheadHints(cfg, sim.schema)
    var w = len(prov.fields)
    var rng = Rng(8)
    var checked = 0
    for _ in range(8):
        for e in range(12):
            var f = sim.frame(e)
            var out = prov.compute(sim, e, f)
            if sim.markets[e].round < 7:
                for a in range(len(f.action_type)):
                    var own_delta = out[a * w + 0]
                    var all_delta = out[a * w + 1]
                    assert_close(own_delta, f.action_fields[a], Float32(0.0), "la_delta_seat0_points == action points")
                    assert_true(all_delta >= own_delta, "all seats points >= own seat points")
                    if own_delta > 0:
                        checked += 1
            for _ in range(3):
                var cur = sim.frame(e)
                var res = sim.step(e, rng.rand(len(cur.action_type)))
                if res.done:
                    sim.reset(e, rng.rand(1000000), s3)
    assert_true(checked > 5, String("expected > 5 positive own-points checks, got ", checked))
    print("  [ok] test_toy_mp_matches_reference_and_perspective (checked=", checked, ")")


# ---- Test 7: game state untouched & deterministic ----

def test_game_state_untouched_and_deterministic() raises:
    var cfg_on = toy_cfg(['hints.lookahead.policy="reference"', "hints.lookahead.max_steps=2", "hints.lookahead.stop_after=[]"])
    var cfg_off = load_config("configs/toy.toml", List[String]())

    var sim_on = Sim(cfg_on, 10)
    var sim_off = Sim(cfg_off, 10)
    var sim_again = Sim(cfg_on, 10)
    for e in range(10):
        sim_on.reset(e, 123 + e, Json.obj())
        sim_off.reset(e, 123 + e, Json.obj())
        sim_again.reset(e, 123 + e, Json.obj())

    var rng_on = Rng(11)
    var rng_off = Rng(11)
    var rng_again = Rng(11)
    for step_i in range(25):
        for e in range(10):
            var f_on = sim_on.frame(e)
            var f_off = sim_off.frame(e)
            var f_again = sim_again.frame(e)
            var b_on = frame_bytes(sim_on.schema, f_on)
            var b_off = frame_bytes(sim_off.schema, f_off)
            assert_true(bytes_equal(b_on, b_off), String("step ", step_i, " env ", e, ": hints ON vs OFF diverged"))

            var h1 = f_on.copy()
            add_hints(sim_on, e, h1, cfg_on)
            var b_post = frame_bytes(sim_on.schema, sim_on.frame(e))
            assert_true(bytes_equal(b_on, b_post), String("step ", step_i, " env ", e, ": env mutated by add_hints"))

            var h2 = f_again.copy()
            add_hints(sim_again, e, h2, cfg_on)
            assert_eq_int(len(h1.action_fields), len(h2.action_fields), "determinism len")
            for k in range(len(h1.action_fields)):
                assert_close(h1.action_fields[k], h2.action_fields[k], Float32(0.0), "determinism value")

            var act_on = rng_on.rand(len(f_on.action_type))
            var act_off = rng_off.rand(len(f_off.action_type))
            var act_again = rng_again.rand(len(f_again.action_type))
            if sim_on.step(e, act_on).done:
                sim_on.reset(e, rng_on.rand(1000000), Json.obj())
            if sim_off.step(e, act_off).done:
                sim_off.reset(e, rng_off.rand(1000000), Json.obj())
            if sim_again.step(e, act_again).done:
                sim_again.reset(e, rng_again.rand(1000000), Json.obj())

    # Multiplayer 4-seat state untouched
    var mp = mp_cfg()
    var sim_mp = Sim(mp, 6)
    var s4 = Json.obj()
    s4.set("players", Json(4))
    var rng_mp = Rng(0)
    for e in range(6):
        sim_mp.reset(e, e, s4)
        for _ in range(7):
            var f = sim_mp.frame(e)
            if sim_mp.step(e, rng_mp.rand(len(f.action_type))).done:
                sim_mp.reset(e, rng_mp.rand(1000000), s4)
        var before = frame_bytes(sim_mp.schema, sim_mp.frame(e))
        var hf = sim_mp.frame(e)
        add_hints(sim_mp, e, hf, mp)
        var after = frame_bytes(sim_mp.schema, sim_mp.frame(e))
        assert_true(bytes_equal(before, after), String("mp env ", e, ": state mutated"))
    print("  [ok] test_game_state_untouched_and_deterministic")


# ---- Test 8: max_actions and only_when skipping ----

def test_max_actions_and_only_when_skip() raises:
    var cfg = toy_cfg(["hints.lookahead.max_actions=7"])
    var sim = Sim(cfg, 16)
    for e in range(16):
        sim.reset(e, e, Json.obj())
    var prov = LookaheadHints(cfg, sim.schema)
    var skipped_count = 0
    var hinted_count = 0
    var expected_lookaheads = 0
    for e in range(16):
        var f = sim.frame(e)
        var n = len(f.action_type)
        var out = prov.compute(sim, e, f)
        var any_nz = False
        for k in range(len(out)):
            if out[k] != 0:
                any_nz = True
        if n > 7:
            assert_true(not any_nz, "skipped frame must have all-zero hints")
            skipped_count += 1
        else:
            hinted_count += 1
            expected_lookaheads += n
        # Also verify add_hints still expands action_fields to full width on skipped frames
        var f2 = f.copy()
        add_hints(sim, e, f2, cfg)
        assert_eq_int(
            len(f2.action_fields),
            n * (len(sim.schema["action_fields"]) + len(prov.fields)),
            "expanded action_fields width on skipped/hinted frame",
        )
    assert_true(skipped_count > 0 and hinted_count > 0, "need both skipped and hinted frames")
    var st = prov.stats()
    assert_eq_int(st["hint_skipped"].i(), skipped_count, "hint_skipped")
    assert_eq_int(st["hint_frames"].i(), hinted_count, "hint_frames")
    assert_eq_int(st["hint_lookaheads"].i(), expected_lookaheads, "hint_lookaheads")

    # only_when=["accept"] in toy_mp
    var mpc = mp_cfg(['hints.lookahead.only_when=["accept"]'])
    var msim = Sim(mpc, 12)
    var s2 = Json.obj()
    s2.set("players", Json(2))
    for e in range(12):
        msim.reset(e, e, s2)
    var mprov = LookaheadHints(mpc, msim.schema)
    var rng = Rng(1)
    var seen_accept = 0
    var w = len(mprov.fields)
    for _ in range(30):
        for e in range(12):
            var f = msim.frame(e)
            var out = mprov.compute(msim, e, f)
            var has_accept = False
            for a in range(len(f.action_type)):
                if f.action_type[a] == 3:  # accept
                    has_accept = True
            if not has_accept:
                for k in range(len(out)):
                    assert_close(out[k], Float32(0.0), Float32(0.0), "only_when non-matching must be zero")
            else:
                seen_accept += 1
                for a in range(len(f.action_type)):
                    assert_close(out[a * w + w - 1], Float32(0.0), Float32(0.0), "no error on accept frame")
            if msim.step(e, rng.rand(len(f.action_type))).done:
                msim.reset(e, rng.rand(1000000), s2)
    assert_true(seen_accept > 0, "expected accept frames in toy_mp")
    print("  [ok] test_max_actions_and_only_when_skip")


# ---- Test 9: runtime simulator errors marked and counted, not raised ----

def test_error_handling_and_recovery() raises:
    var cfg = toy_cfg(['hints.lookahead.policy="reference"', "hints.lookahead.stop_after=[]"])
    var sim = Sim(cfg, 4)
    for e in range(4):
        sim.reset(e, e, Json.obj())
    var prov = LookaheadHints(cfg, sim.schema)
    var w = len(prov.fields)
    var saved_caps = sim.schema["capabilities"].copy()

    # 1. Snapshot fails (remove snapshot_restore capability after construction)
    sim.schema.set("capabilities", Json.parse('["reference_bot"]'))
    var f0 = sim.frame(0)
    var n0 = len(f0.action_type)
    var out = prov.compute(sim, 0, f0)
    for a in range(n0):
        for j in range(w - 1):
            assert_close(out[a * w + j], Float32(0.0), Float32(0.0), "snapshot error zeros other fields")
        assert_close(out[a * w + w - 1], Float32(1.0), Float32(0.0), "snapshot error sets la_error=1")
    assert_eq_int(prov.stats()["hint_errors"].i(), n0, "snapshot error count")
    assert_true(len(prov.recent_errors) > 0 and "snapshot" in prov.recent_errors[len(prov.recent_errors) - 1], "snapshot recent_errors")

    # 2. Reference bot fails during continuation (remove reference_bot after construction)
    sim.schema.set("capabilities", Json.parse('["snapshot_restore"]'))
    var before_bytes = frame_bytes(sim.schema, sim.frame(0))
    var err_before = prov.stats()["hint_errors"].i()
    var out2 = prov.compute(sim, 0, f0)
    var after_bytes = frame_bytes(sim.schema, sim.frame(0))
    assert_true(bytes_equal(before_bytes, after_bytes), "env restored even after reference error")
    var ref_errs = 0
    for a in range(n0):
        if out2[a * w + w - 1] == 1.0:
            ref_errs += 1
            for j in range(w - 1):
                assert_close(out2[a * w + j], Float32(0.0), Float32(0.0), "ref error zeros other fields")
    assert_true(ref_errs > 0, "expected reference errors")
    assert_eq_int(prov.stats()["hint_errors"].i(), err_before + ref_errs, "ref error count")
    assert_true("reference" in prov.recent_errors[len(prov.recent_errors) - 1], "ref recent_errors")

    # 3. Recover completely once capabilities restored
    sim.schema.set("capabilities", saved_caps)
    var err_mid = prov.stats()["hint_errors"].i()
    var good = prov.compute(sim, 0, f0)
    assert_eq_int(prov.stats()["hint_errors"].i(), err_mid, "no errors after recovery")
    var any_nz = False
    for a in range(n0):
        assert_close(good[a * w + w - 1], Float32(0.0), Float32(0.0), "la_error=0 after recovery")
        for j in range(w - 1):
            if good[a * w + j] != 0:
                any_nz = True
    assert_true(any_nz, "recovered hints are non-zero")

    # 4. Malformed frame.action_fields length raises on add_hints
    var bad_frame = f0.copy()
    bad_frame.action_fields.append(Float32(0.0))
    var bad_raised = False
    try:
        add_hints(sim, 0, bad_frame, cfg)
    except:
        bad_raised = True
    assert_true(bad_raised, "malformed action_fields length must raise")
    print("  [ok] test_error_handling_and_recovery")


# ---- Test 10: cost_summary ----

def test_cost_summary() raises:
    var cfg = toy_cfg()
    var sim = Sim(cfg, 8)
    var prov = LookaheadHints(cfg, sim.schema)
    var s0 = prov.stats()
    var total_actions = 0
    for e in range(8):
        sim.reset(e, e, Json.obj())
        var f = sim.frame(e)
        total_actions += len(f.action_type)
        prov.add(sim, e, f)
    var s1 = prov.stats()
    var c = cost_summary(s1, s0)
    assert_eq_int(c["decisions"].i(), 8, "cost decisions")
    assert_eq_int(c["frames"].i(), 8, "cost frames")
    assert_eq_int(c["errors"].i(), 0, "cost errors")
    assert_eq_int(c["lookaheads"].i(), total_actions, "cost lookaheads")
    assert_true(c["sim_steps"].i() >= total_actions, "cost sim_steps >= lookaheads")
    assert_true(c["sim_steps_per_decision"].f() >= c["lookaheads_per_decision"].f(), "sim_steps_per_decision")
    assert_eq_int(cost_summary(s1, s1)["decisions"].i(), 0, "zero delta decisions")
    print("  [ok] test_cost_summary")


# ---- Test 11: checkpoint compatibility with Net + model_schema + add_hints ----

def test_checkpoint_without_hints_loads_with_hints_on() raises:
    var off_cfg = load_config("configs/toy.toml", List[String]())
    var on_cfg = toy_cfg()
    var sim = Sim(on_cfg, 1)
    sim.reset(0, 77, Json.obj())

    var net0 = Net(model_schema(sim.schema, off_cfg), off_cfg)
    var rng = Rng(1234)
    for i in range(len(net0.params)):
        for j in range(len(net0.params[i].value)):
            net0.params[i].value[j] += Float32(0.05 * (2.0 * rng.uniform() - 1.0))
        net0.ema[i] = net0.params[i].value.copy()
    net0.refresh()

    var path = temp_checkpoint("/tmp/aa-hints-ckpt-test.aa")
    net0.save(path, Json(1))

    var net1 = Net(model_schema(sim.schema, on_cfg), on_cfg)
    _ = net1.load(path, False)

    var raw = sim.frame(0)
    var hinted = raw.copy()
    add_hints(sim, 0, hinted, on_cfg)
    var base_w = len(sim.schema["action_fields"])
    var total_w = len(model_schema(sim.schema, on_cfg)["action_fields"])
    var any_hint = False
    for a in range(len(hinted.action_type)):
        for j in range(base_w, total_w):
            if hinted.action_fields[a * total_w + j] != 0:
                any_hint = True
    assert_true(any_hint, "expected non-zero hints for checkpoint test")

    var p0 = net0.predict(raw)
    var p1 = net1.predict(hinted)
    ref l0 = p0[0]
    ref l1 = p1[0]
    assert_eq_int(len(l0), len(l1), "logits length")
    for i in range(len(l0)):
        assert_close(l0[i], l1[i], Float32(1e-5), String("checkpoint logit ", i))
    assert_close(p0[1], p1[1], Float32(1e-5), "checkpoint value")
    remove_temp(path)
    print("  [ok] test_checkpoint_without_hints_loads_with_hints_on")


# ---- Test 12: shipped Rust C ABI games (deckbuilder, solitaire, hextrade) ----

def test_shipped_capi_games() raises:
    var games: List[String] = ["deckbuilder", "solitaire", "hextrade"]
    for g_idx in range(len(games)):
        var game = games[g_idx].copy()
        var cfg = load_config(
            String("configs/", game, ".toml"),
            ["hints.lookahead.enabled=true", "hints.lookahead.forbid_private_state=false"],
        )
        var sim = Sim(cfg, 2)
        validate_schema(model_schema(sim.schema, cfg))
        var settings = Json.obj()
        if sim.schema.path("players.max").i(1) > 1:
            settings.set("players", Json(3))
        for e in range(2):
            sim.reset(e, 11 + e, settings)
        var compared_nonzero = 0
        for t in range(30):
            if t % 5 == 4:
                for e in range(2):
                    if compare_with_reference(sim, e, cfg, String(game, " t=", t, " e=", e)):
                        compared_nonzero += 1
            for e in range(2):
                var act = sim.reference(e)
                if sim.step(e, act).done:
                    sim.reset(e, 100 + t * 10 + e, settings)
        assert_true(compared_nonzero > 0, String(game, ": expected non-zero lookahead hints"))
        print("  [ok] shipped C ABI game ", game, " (nonzero_frames=", compared_nonzero, ")")


def main() raises:
    print("Running lookahead hints behavioral tests...")
    test_fields_names_groups_and_normalization()
    test_bad_configs_are_refused()
    test_capabilities_and_private_state_guard()
    test_toy_attack_hint_is_exact()
    test_toy_matches_reference()
    test_toy_mp_matches_reference_and_perspective()
    test_game_state_untouched_and_deterministic()
    test_max_actions_and_only_when_skip()
    test_error_handling_and_recovery()
    test_cost_summary()
    test_checkpoint_without_hints_loads_with_hints_on()
    test_shipped_capi_games()
    print("All lookahead hints tests passed!")
