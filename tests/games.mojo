"""The example games (games/solitaire, games/deckbuilder, games/hextrade) against the protocol through the
native Sim: the C interface, JSON frames and the native servers, plus each game's rules seen from outside.
Ported from tests/test_solitaire.py, test_deckbuilder.py and test_hextrade.py. The rules' own unit tests
are in Rust (`cargo test -p aa-solitaire` and so on).

    cargo build --release -p aa-solitaire -p aa-deckbuilder -p aa-hextrade --bins --lib
    mojo build -I src -Xlinker target/release/libaa_io.a tests/games.mojo -o /tmp/games && /tmp/games [FILTER]
"""
from std.collections import Dict
from std.sys import argv, exit
from alphaarena.data import Frame, Json, Outcome, Rng, now
from alphaarena.config import load_config
from alphaarena.frames import max_slots
from alphaarena.sim import Sim
from alphaarena.sim.outcomes import check_outcome


# ---- helpers ------------------------------------------------------------------------------------

def check(condition: Bool, message: String) raises:
    if not condition:
        raise Error(message)


def make_sim(game: String, n: Int, sets: List[String] = []) raises -> Sim:
    return Sim(load_config(String("configs/", game, ".toml"), sets), n)


def settings_of(game: String, i: Int) -> Json:
    """Varied but valid settings for game number i."""
    var out = Json.obj()
    if game == "solitaire":
        out.set("draw", Json(1 if i % 2 == 0 else 3))
    elif game == "deckbuilder":
        out.set("ascension", Json(i % 6))
    else:
        out.set("players", Json(3 + i % 2))
    return out^


def setting(key: String, value: Int) -> Json:
    var out = Json.obj()
    out.set(key, Json(value))
    return out^


def names(list: Json) -> List[String]:
    var out = List[String]()
    for i in range(len(list)):
        out.append(list[i]["name"].s() if list[i].kind() == "object" else list[i].s())
    return out^


def strings(list: Json) -> List[String]:
    var out = List[String]()
    for i in range(len(list)):
        out.append(list[i].s())
    return out^


def index_of(items: List[String], name: String) raises -> Int:
    for i in range(len(items)):
        if items[i] == name:
            return i
    raise Error(String("no ", name))


def join(items: List[String]) -> String:
    var out = String()
    for i in range(len(items)):
        out += String("," if i else "", items[i])
    return out^


def sorted_join(items: List[String]) -> String:
    var copy = items.copy()
    for i in range(len(copy)):
        for j in range(i + 1, len(copy)):
            if copy[j] < copy[i]:
                var t = copy[i]
                copy[i] = copy[j]
                copy[j] = t
    return join(copy)


def same_ints(a: List[Int], b: List[Int]) -> Bool:
    if len(a) != len(b):
        return False
    for i in range(len(a)):
        if a[i] != b[i]:
            return False
    return True


def same_floats(a: List[Float32], b: List[Float32]) -> Bool:
    if len(a) != len(b):
        return False
    for i in range(len(a)):
        if a[i] != b[i]:
            return False
    return True


def same_frame(a: Frame, b: Frame) -> Bool:
    if a.to_play != b.to_play or len(a.entities) != len(b.entities):
        return False
    for i in range(len(a.entities)):
        if not same_ints(a.entities[i].ids, b.entities[i].ids) or not same_floats(a.entities[i].fields, b.entities[i].fields):
            return False
    return (same_ints(a.action_type, b.action_type) and same_ints(a.action_id, b.action_id)
            and same_ints(a.action_slots, b.action_slots) and same_floats(a.action_fields, b.action_fields))


def same_outcome(a: Outcome, b: Outcome) -> Bool:
    return a.done == b.done and a.status == b.status and same_floats(a.scores, b.scores) and same_floats(a.scalars, b.scalars)


def is_empty(f: Frame) -> Bool:
    for e in f.entities:
        if len(e.ids):
            return False
    return f.to_play == 0 and not len(f.action_type)


struct View(Movable):
    """Schema lookups: entity indices, field columns, row widths, action types, name lists."""
    var schema: Json
    var slots: Int

    def __init__(out self, schema: Json):
        self.schema = schema.copy()
        self.slots = max_slots(schema)

    def e(self, name: String) raises -> Int:
        return index_of(names(self.schema["entity_types"]), name)

    def width(self, e: Int) -> Int:
        return len(self.schema["entity_types"][e]["fields"])

    def c(self, path: String) raises -> Int:
        """Column of "entity.field"."""
        var parts = path.split(".")
        var e = self.e(String(parts[0]))
        return index_of(names(self.schema["entity_types"][e]["fields"]), String(parts[1]))

    def act(self, name: String) raises -> Int:
        return index_of(names(self.schema["action_types"]), name)

    def name(self, list: String, i: Int) -> String:
        return self.schema["name_lists"][list][i].s()

    def name_index(self, list: String, name: String) raises -> Int:
        return index_of(strings(self.schema["name_lists"][list]), name)

    def scalar(self, name: String) raises -> Int:
        return index_of(names(self.schema.path("outcome.scalars")), name)

    def privileged(self, e: Int) -> List[Bool]:
        var fields = self.schema["entity_types"][e]["fields"]
        var out = List[Bool]()
        for i in range(len(fields)):
            out.append(fields[i]["privileged"].b())
        return out^


def at(f: Frame, e: Int, w: Int, row: Int, col: Int) -> Float64:
    return Float64(f.entities[e].fields[row * w + col])


def count(f: Frame, e: Int) -> Int:
    return len(f.entities[e].ids)


def random_or_reference(mut sim: Sim, env: Int, mut rng: Rng, p_reference: Float64) raises -> Int:
    var n = len(sim.frame(env).action_type)
    if p_reference > 0 and rng.uniform() < p_reference:
        return sim.reference(env)
    return rng.rand(n)


# ---- protocol checks shared by every game --------------------------------------------------------

def check_json_matches_binary(game: String, games: Int, first_seed: Int, p_reference: Float64) raises:
    """M2 done criterion: binary frames and the simulator's JSON frames decode to the same arrays on every
    frame to the end; finished games give empty frames. Returns nothing; checks every action type shows."""
    var binary = make_sim(game, 1, ["simulator.options.validate=true"] if game != "hextrade" else List[String]())
    var json = make_sim(game, 1, ["simulator.frames=json"])
    var view = View(binary.schema)
    var seen = List[Int](length=len(binary.schema["action_types"]), fill=0)
    var rng = Rng(1234)
    var frames = 0
    for g in range(games):
        var settings = settings_of(game, g)
        binary.reset(0, first_seed + g, settings)
        json.reset(0, first_seed + g, settings)
        while True:
            var a = binary.frame(0)
            var b = json.frame(0)
            check(same_frame(a, b), String(game, " seed ", first_seed + g, ": JSON and binary frames differ"))
            for t in a.action_type:
                seen[t] += 1
            frames += 1
            var action = random_or_reference(binary, 0, rng, p_reference)
            var x = binary.step(0, action)
            var y = json.step(0, action)
            check(x.status == 0, String(game, ": ", x.error))
            check(same_outcome(x, y), "outcomes differ between the two simulators")
            if not x.done:
                for s in x.scores:
                    check(s == 0, "scores before the end")
                for s in x.scalars:
                    check(s == 0, "outcome scalars before the end")
                continue
            check(is_empty(binary.frame(0)) and is_empty(json.frame(0)), "finished games have empty frames")
            break
    check(frames > 20 * games, String("too few frames: ", frames))
    for i in range(len(seen)):
        check(seen[i] > 0, String(game, ": action type ", i, " never legal"))
    _ = view^


def record(mut sim: Sim, env: Int, mut rng: Rng, steps: Int, mut frames: List[Frame], mut actions: List[Int],
           mut outcomes: List[Outcome], replay: List[Int] = []) raises:
    """Random legal steps (or replayed actions); records the frame after each step."""
    for j in range(steps):
        var n = len(sim.frame(env).action_type)
        if n == 0:
            break
        var a = replay[j] if len(replay) else rng.rand(n)
        actions.append(a)
        outcomes.append(sim.step(env, a))
        frames.append(sim.frame(env))


def check_determinism(game: String) raises:
    """Two instances (one with four threads) give identical games for the same seeds and actions."""
    var a = make_sim(game, 1)
    var b = make_sim(game, 1, ["simulator.options.threads=4"])
    for g in range(16):
        var settings = settings_of(game, g)
        a.reset(0, g * 31 + 7, settings)
        b.reset(0, g * 31 + 7, settings)
        var ra = Rng(5 + g)
        var rb = Rng(5 + g)
        var fa = List[Frame]()
        var fb = List[Frame]()
        var xa = List[Int]()
        var xb = List[Int]()
        var oa = List[Outcome]()
        var ob = List[Outcome]()
        check(same_frame(a.frame(0), b.frame(0)), "first frames differ")
        record(a, 0, ra, 20000, fa, xa, oa)
        record(b, 0, rb, 20000, fb, xb, ob)
        check(len(fa) == len(fb) and same_ints(xa, xb), "games differ in length or actions")
        for i in range(len(fa)):
            check(same_frame(fa[i], fb[i]) and same_outcome(oa[i], ob[i]), String("step ", i, " differs"))
        check(oa[len(oa) - 1].done, "game did not finish")


def check_snapshot_restore(game: String, settings: Json) raises:
    """A snapshot restored into any env, many times, reproduces the continuation exactly."""
    var sim = make_sim(game, 3)
    sim.reset(0, 42, settings)
    var rng = Rng(0)
    var warm = List[Frame]()
    var warm_actions = List[Int]()
    var warm_out = List[Outcome]()
    record(sim, 0, rng, 25, warm, warm_actions, warm_out)
    var handle = sim.snapshot(0)
    check(handle != 0, "zero snapshot handle")
    var at_snapshot = sim.frame(0)
    var want = List[Frame]()
    var actions = List[Int]()
    var want_out = List[Outcome]()
    record(sim, 0, rng, 400, want, actions, want_out)
    for env in [1, 2, 0, 1]:
        sim.restore(env, handle)
        check(same_frame(sim.frame(env), at_snapshot), "restored frame differs")
        var got = List[Frame]()
        var got_actions = List[Int]()
        var got_out = List[Outcome]()
        record(sim, env, rng, len(actions), got, got_actions, got_out, actions)
        check(len(got) == len(want), "continuation length differs")
        for i in range(len(got)):
            check(same_frame(got[i], want[i]) and same_outcome(got_out[i], want_out[i]), "continuation differs")
    sim.release(handle)
    var raised = False
    try:
        sim.restore(0, handle)
    except e:
        raised = "unknown snapshot handle" in String(e)
    check(raised, "restoring a released handle must fail")


def check_game_errors(game: String, settings: Json) raises:
    """An invalid action ends only that game, with an error and no outcome."""
    var sim = make_sim(game, 4)
    for env in range(3):
        sim.reset(env, env + 1, settings)
    var bad = len(sim.frame(0).action_type)  # one past the last legal index
    var a = sim.step(0, bad)
    var b = sim.step(1, 0)
    var c = sim.step(2, -1)
    check(a.done and a.status == -1 and c.done and c.status == -1, "invalid actions must fail the game")
    check(b.status == 0, "a valid step in another env must succeed")
    for o in [a.copy(), c.copy()]:
        for s in o.scores:
            check(s == 0, "failed games report no scores")
        for s in o.scalars:
            check(s == 0, "failed games report no scalars")
    check("invalid action index" in sim.last_error(0), sim.last_error(0))
    check("invalid action index -1" in sim.last_error(2), sim.last_error(2))
    check(sim.last_error(1) == "", "no error in env 1")
    check(is_empty(sim.frame(0)) and len(sim.frame(1).action_type) > 0, "failed game has an empty frame")
    var again = sim.step(0, 0)
    check(again.done and again.status == -1, "stepping a finished game fails")
    var never = sim.step(3, 0)
    check(never.done and never.status == -1 and "never reset" in sim.last_error(3), "stepping a fresh env fails")
    sim.reset(0, 1, settings)
    check(sim.last_error(0) == "", "reset clears the error")


def expect_reset_error(game: String, bad: String, message: String) raises:
    var sim = make_sim(game, 2)
    var raised = String()
    try:
        sim.reset(0, 1, Json.parse(bad))
    except e:
        raised = String(e)
    check(message in raised, String(game, " settings ", bad, " should fail with '", message, "', got '", raised, "'"))


def check_options_error(game: String) raises:
    var raised = False
    try:
        _ = make_sim(game, 2, ["simulator.options.nope=1"])
    except:
        raised = True
    check(raised, "unknown simulator options must fail")
    raised = False
    var sim = make_sim(game, 2)
    try:
        sim.reset(5, 1, Json.obj())
    except:
        raised = True
    check(raised, "out-of-range env ids must fail")


def check_reference_bot(game: String, settings: Json, n: Int) raises -> Int:
    """The reference bot's action is always legal; it wins some but not all games. Returns wins."""
    var sim = make_sim(game, 1)
    var wins = 0
    for g in range(n):
        sim.reset(0, g, settings)
        while True:
            var count = len(sim.frame(0).action_type)
            var action = sim.reference(0)
            check(action >= 0 and action < count, String("illegal reference action ", action))
            var outcome = sim.step(0, action)
            check(outcome.status == 0, outcome.error)
            if outcome.done:
                wins += Int(outcome.scores[0] == 1.0)
                break
        check(sim.reference(0) == -1, "finished games have no reference action")
    check("Game over" in sim.describe(0), "describe a finished game")
    return wins


def check_native_server(game: String, settings: Json) raises:
    """The game's native server over stdio plays the same games as the in-process library."""
    var command = String('simulator.command=["target/release/', game, '-server", "--stdio"]')
    var remote = make_sim(game, 2, ["simulator.kind=pipe", command])
    var local = make_sim(game, 2)
    check(remote.schema.dump() == local.schema.dump(), "server schema differs")
    var rng = Rng(9)
    for g in range(6):
        var env = g % 2
        remote.reset(env, 100 + g, settings)
        local.reset(env, 100 + g, settings)
        check(remote.describe(env) == local.describe(env), "describe differs")
        var steps = 0
        while True:
            check(same_frame(remote.frame(env), local.frame(env)), "server frame differs")
            var ref_action = local.reference(env)
            check(remote.reference(env) == ref_action, "server reference action differs")
            var action = ref_action if rng.uniform() < 0.7 else rng.rand(len(local.frame(env).action_type))
            if steps == 10:
                var h = remote.snapshot(env)
                var x = remote.step(env, action)
                remote.restore(env, h)
                remote.release(h)
                check(same_frame(remote.frame(env), local.frame(env)), "server restore differs")
                _ = x^
            var x = remote.step(env, action)
            var y = local.step(env, action)
            check(same_outcome(x, y), "server outcome differs")
            steps += 1
            if x.done:
                break
    remote.reset(0, 1, settings)
    var bad = remote.step(0, 10000)
    check(bad.status == -1 and "invalid action index" in bad.error, String("server error: ", bad.error))


# ---- Klondike -----------------------------------------------------------------------------------

def solitaire_schema() raises:
    var sim = make_sim("solitaire", 1)
    var s = sim.schema.copy()
    var v = View(s)
    check(s["protocol_version"].i() == 1 and s["game"].s() == "klondike", "game")
    check(s.path("players.max").i(1) == 1, "single player")
    check(sorted_join(strings(s["capabilities"])) == "describe,deterministic_seed,heuristic_value,json_frames,observation_key,reference_bot,sample_hidden,snapshot_restore,state_key,terminal_proof", "capabilities")
    check(join(names(s["entity_types"])) == "table,pile,card", "entity types")
    var caps = List[Int]()
    for i in range(3):
        caps.append(s["entity_types"][i]["capacity"].i())
    check(same_ints(caps, [1, 13, 52]), "capacities")
    var cards = strings(s["name_lists"]["card"])
    check(len(cards) == 53 and cards[0] == "ace_clubs" and cards[52] == "hidden", "card names")
    var piles = strings(s["name_lists"]["pile"])
    check(piles[0] == "stock" and piles[1] == "waste" and piles[2] == "foundation_clubs" and piles[len(piles) - 1] == "tableau_7", "pile names")
    var card = v.e("card")
    var fields = s["entity_types"][card]["fields"]
    var privileged = List[String]()
    for i in range(len(fields)):
        if fields[i]["privileged"].b():
            privileged.append(fields[i]["name"].s())
    check(join(privileged) == "true_suit,true_rank", "privileged card fields")
    var pile_field = fields[v.c("card.pile")]
    check(pile_field["kind"].s() == "ref" and pile_field["target"].s() == "pile", "card.pile is a ref")
    var groups = Dict[String, Int]()
    for t in range(len(s["entity_types"])):
        var f = s["entity_types"][t]["fields"]
        for i in range(len(f)):
            if f[i].has("hint_group"):
                groups[f[i]["hint_group"].s()] = 1
    for i in range(len(s["action_fields"])):
        if s["action_fields"][i].has("hint_group"):
            groups[s["action_fields"][i]["hint_group"].s()] = 1
    var group_names = List[String]()
    for k in groups.keys():
        group_names.append(k)
    check(sorted_join(group_names) == "foundation,history,playable,progress,reveal,stock,stock_access", sorted_join(group_names))
    check(join(names(s["action_types"])) == "draw,recycle,move", "action types")
    var targets = List[String]()
    var slots = s["action_types"][2]["slots"]
    for i in range(len(slots)):
        targets.append(slots[i]["target"].s())
    check(join(targets) == "card,pile" and len(s["action_types"][0]["slots"]) == 0, "move slots")
    check(v.slots == 2 and s["max_actions"].i() == 32, "max slots and actions")
    check(join(names(s.path("outcome.scalars"))) == "foundation_cards,revealed,moves,passes,end_reason", "scalars")
    var settings = s["settings"]
    check(join(names(settings)) == "draw,dead_position_detection,memory", "settings")
    check(settings[0]["min"].i() == 1 and settings[0]["max"].i() == 3 and settings[0]["default"].i() == 1, "draw range")


def solitaire_frames() raises:
    check_json_matches_binary("solitaire", 200, 10000, 0.5)
    # Draw 2 is legal too.
    var binary = make_sim("solitaire", 1, ["simulator.options.validate=true"])
    var json = make_sim("solitaire", 1, ["simulator.frames=json"])
    var rng = Rng(5)
    for g in range(30):
        binary.reset(0, g, setting("draw", 2))
        json.reset(0, g, setting("draw", 2))
        while True:
            check(same_frame(binary.frame(0), json.frame(0)), "draw 2 frames differ")
            var a = random_or_reference(binary, 0, rng, 0.7)
            var x = binary.step(0, a)
            _ = json.step(0, a)
            check(x.status == 0, x.error)
            if x.done:
                break


def solitaire_deal() raises:
    var sim = make_sim("solitaire", 1)
    var v = View(sim.schema)
    var card, pile, table = v.e("card"), v.e("pile"), v.e("table")
    var cw, pw, tw = v.width(card), v.width(pile), v.width(table)
    var hidden = v.name_index("card", "hidden")
    var tops = Dict[String, Int]()
    for seed in range(50):
        sim.reset(0, seed, setting("draw", 1))
        var f = sim.frame(0)
        var counts = List[Int]()
        for p in range(13):
            counts.append(Int(at(f, pile, pw, p, v.c("pile.count"))))
        check(same_ints(counts, [24, 0, 0, 0, 0, 0, 1, 2, 3, 4, 5, 6, 7]), "pile counts of the deal")
        for p in range(6, 13):
            check(Int(at(f, pile, pw, p, v.c("pile.face_down"))) == p - 6, "face-down tableau cards")
        check(at(f, pile, pw, 0, v.c("pile.unknown")) == 24, "unknown stock")
        var known = 0
        var visible = 0
        var deck = List[Bool](length=52, fill=False)
        var top = String()
        for r in range(count(f, card)):
            known += Int(at(f, card, cw, r, v.c("card.known")) == 1)
            var id = f.entities[card].ids[r]
            if id != hidden:
                visible += 1
                top += String(id, " ")
            var k = Int(at(f, card, cw, r, v.c("card.true_suit")) * 13 + at(f, card, cw, r, v.c("card.true_rank")) - 1)
            check(k >= 0 and k < 52 and not deck[k], "every card once")
            deck[k] = True
        check(known == 7 and visible == 7, "seven known cards")
        check(at(f, table, tw, 0, v.c("table.unseen")) == 45 and at(f, table, tw, 0, v.c("table.draw")) == 0, "table")
        check(f.action_type[0] == v.act("draw"), "draw first")
        tops[top] = seed
    check(len(tops) == 50, "different deals")


def solitaire_legal_moves() raises:
    """Every move action is one Klondike allows, and the hint fields agree with what can be seen."""
    var sim = make_sim("solitaire", 1)
    var v = View(sim.schema)
    var card, pile = v.e("card"), v.e("pile")
    var cw, pw = v.width(card), v.width(pile)
    var hidden = v.name_index("card", "hidden")
    var DRAW, RECYCLE, MOVE = v.act("draw"), v.act("recycle"), v.act("move")
    var WASTE, FOUNDATION, TABLEAU = 1, 2, 3
    var LOC, PILE, DEPTH, UP, KNOWN = v.c("card.location"), v.c("card.pile"), v.c("card.depth"), v.c("card.face_up"), v.c("card.known")
    var SUIT, COLOUR, RANK, MOVABLE = v.c("card.suit"), v.c("card.colour"), v.c("card.rank"), v.c("card.movable")
    var KIND, COUNT, TOP = v.c("pile.kind"), v.c("pile.count"), v.c("pile.top_rank")
    var moves = List[Int](length=5, fill=0)  # tableau, empty, foundation, back, sequence
    var rng = Rng(3)
    for g in range(120):
        sim.reset(0, g + 500, setting("draw", 1 if g % 2 == 0 else 3))
        while True:
            var f = sim.frame(0)
            var stock_n = at(f, pile, pw, 0, COUNT)
            var waste_n = at(f, pile, pw, 1, COUNT)
            var draws = 0
            var recycles = 0
            var first_empty = -1
            for p in range(6, 13):
                if at(f, pile, pw, p, COUNT) == 0 and first_empty < 0:
                    first_empty = p
            var movable = List[Bool](length=count(f, card), fill=False)
            for a in range(len(f.action_type)):
                var t = f.action_type[a]
                draws += Int(t == DRAW)
                recycles += Int(t == RECYCLE)
                if t != MOVE:
                    continue
                var c = f.action_slots[a * v.slots]
                var to = f.action_slots[a * v.slots + 1]
                movable[c] = True
                check(at(f, card, cw, c, KNOWN) == 1 and at(f, card, cw, c, UP) == 1 and f.entities[card].ids[c] != hidden, "moves only seen face-up cards")
                check(at(f, card, cw, c, MOVABLE) == 1, "movable hint")
                var rank, suit, red = at(f, card, cw, c, RANK), Int(at(f, card, cw, c, SUIT)), at(f, card, cw, c, COLOUR)
                var loc = Int(at(f, card, cw, c, LOC))
                if loc == WASTE or loc == FOUNDATION:
                    check(at(f, card, cw, c, DEPTH) == 0, "only top cards leave waste and foundations")
                if at(f, card, cw, c, DEPTH) > 0:
                    moves[4] += 1
                var kind = Int(at(f, pile, pw, to, KIND))
                if kind == FOUNDATION:
                    check(to == 2 + suit and rank == at(f, pile, pw, to, TOP) + 1 and at(f, card, cw, c, DEPTH) == 0, "foundation by suit and rank")
                    check(loc != FOUNDATION, "foundation to foundation")
                    moves[2] += 1
                else:
                    check(kind == TABLEAU and Int(at(f, card, cw, c, PILE)) != to, "tableau move to another pile")
                    if at(f, pile, pw, to, COUNT) == 0:
                        check(rank == 13 and to == first_empty, "kings only, to the first empty pile")
                        moves[1] += 1
                    else:
                        var found = False
                        for r in range(count(f, card)):
                            if Int(at(f, card, cw, r, PILE)) == to and at(f, card, cw, r, DEPTH) == 0:
                                check(at(f, card, cw, r, RANK) == rank + 1 and at(f, card, cw, r, COLOUR) != red, "build down in alternate colours")
                                found = True
                        check(found, "destination top card")
                        moves[0] += 1
                    if loc == FOUNDATION:
                        moves[3] += 1
            check(draws == Int(stock_n > 0), "draw exactly when the stock has cards")
            check(recycles <= Int(stock_n == 0 and waste_n > 0), "recycle only with an empty stock")
            for r in range(count(f, card)):
                check(movable[r] == (at(f, card, cw, r, MOVABLE) == 1), "movable hint matches the moves")
            var o = sim.step(0, random_or_reference(sim, 0, rng, 0.6))
            check(o.status == 0, o.error)
            if o.done:
                break
    for i in range(5):
        check(moves[i] > 20, String("move kind ", i, " seen ", moves[i], " times"))


def solitaire_unseen_cards_never_leak() raises:
    """Cards the player has not seen go out as `hidden` with fixed fields: what the policy sees of them
    depends only on where they lie. Their true suit and rank are only in the privileged fields."""
    var sim = make_sim("solitaire", 1)
    var v = View(sim.schema)
    var card, pile, table = v.e("card"), v.e("pile"), v.e("table")
    var cw, pw, tw = v.width(card), v.width(pile), v.width(table)
    var hidden = v.name_index("card", "hidden")
    var unknown_suit, unknown_colour = v.name_index("suit", "unknown"), v.name_index("colour", "unknown")
    var privileged = v.privileged(card)
    var place = [v.c("card.location"), v.c("card.pile"), v.c("card.depth"), v.c("card.draws_to_top")]
    var KNOWN, SUIT, COLOUR, RANK = v.c("card.known"), v.c("card.suit"), v.c("card.colour"), v.c("card.rank")
    var TSUIT, TRANK = v.c("card.true_suit"), v.c("card.true_rank")
    var zero = [RANK, v.c("card.face_up"), v.c("card.movable"), v.c("card.foundation_next")]
    var by_place = Dict[String, String]()
    var truths = Dict[String, Int]()
    var distinct = Dict[String, Int]()
    var hidden_rows = 0
    var rng = Rng(8)
    for g in range(100):
        sim.reset(0, g + 900, setting("draw", 1 if g % 2 == 0 else 3))
        while True:
            var f = sim.frame(0)
            for r in range(count(f, card)):
                var unseen = at(f, card, cw, r, KNOWN) == 0
                check(unseen == (f.entities[card].ids[r] == hidden), "unseen cards are hidden")
                if not unseen:
                    check(at(f, card, cw, r, SUIT) == at(f, card, cw, r, TSUIT) and at(f, card, cw, r, RANK) == at(f, card, cw, r, TRANK), "seen cards show their identity")
                    continue
                check(Int(at(f, card, cw, r, SUIT)) == unknown_suit and Int(at(f, card, cw, r, COLOUR)) == unknown_colour, "unknown suit and colour")
                for c in zero:
                    check(at(f, card, cw, r, c) == 0, "hidden cards show no rank or play hints")
                var key = String()
                for c in place:
                    key += String(at(f, card, cw, r, c), ",")
                var where = key
                if Int(at(f, card, cw, r, place[0])) == 0:  # stock: the draw count and pile lengths fix the flags
                    key += String(at(f, table, tw, 0, v.c("table.draw")), ",", at(f, pile, pw, 0, v.c("pile.count")), ",", at(f, pile, pw, 1, v.c("pile.count")))
                var seen_as = String()
                for c in range(cw):
                    if not privileged[c]:
                        seen_as += String(at(f, card, cw, r, c), ",")
                var previous = by_place.get(key, seen_as)
                check(previous == seen_as, String("hidden card at ", key, " leaks: ", previous, " vs ", seen_as))
                by_place[key] = seen_as
                var truth = String(where, "|", at(f, card, cw, r, TSUIT), ",", at(f, card, cw, r, TRANK))
                if truth not in truths:
                    truths[truth] = 1
                    distinct[where] = distinct.get(where, 0) + 1
                hidden_rows += 1
            var o = sim.step(0, rng.rand(len(f.action_type)))
            if o.done:
                break
    check(hidden_rows > 100000, String("hidden rows ", hidden_rows))
    var total = 0
    for entry in distinct.items():
        total += entry.value
    check(Float64(total) / Float64(len(distinct)) > 10, "the same place holds many different cards")


def solitaire_win_and_outcome_scalars() raises:
    var sim = make_sim("solitaire", 1)
    var v = View(sim.schema)
    var K = len(sim.schema.path("outcome.scalars"))
    var FOUND, END, MOVES, REV = v.scalar("foundation_cards"), v.scalar("end_reason"), v.scalar("moves"), v.scalar("revealed")
    var wins = 0
    var ends = List[Int](length=4, fill=0)
    for g in range(200):
        sim.reset(0, g, setting("draw", 1))
        while True:
            var o = sim.step(0, sim.reference(0))
            check(o.status == 0, o.error)
            if not o.done:
                continue
            var won = o.scores[0] == 1
            if won:
                check(o.scalars[FOUND] == 52 and o.scalars[END] == 0 and o.scalars[REV] == 21, "won game scalars")
            else:
                check(o.scalars[FOUND] < 52 and o.scalars[END] > 0, "lost game scalars")
            check(o.scalars[MOVES] <= 300 and o.scalars[REV] <= 21, "decision and reveal limits")
            ends[Int(o.scalars[END])] += 1
            wins += Int(won)
            _ = K
            break
    check(wins > 60 and wins < 140, String("the bot wins about half its draw-1 games, not ", wins))
    check(ends[0] == wins and ends[1] + ends[2] + ends[3] == 200 - wins, "end reasons")


def solitaire_errors_and_bot() raises:
    check_game_errors("solitaire", setting("draw", 1))
    expect_reset_error("solitaire", '{"ascension": 1}', "unknown setting")
    expect_reset_error("solitaire", '{"draw": 4}', "outside")
    expect_reset_error("solitaire", '{"draw": 0}', "outside")
    expect_reset_error("solitaire", '{"draw": "three"}', "integer")
    check_options_error("solitaire")
    var sim = make_sim("solitaire", 1)
    sim.reset(0, 0, setting("draw", 3))
    var text = sim.describe(0)
    check(text.startswith("Klondike, draw 3") and "Actions:" in text and "0: draw 3 [draw]" in text, text)
    check("Stock (24, next draw first): ## ##" in text and "7: ## ## ## ## ## ##" in text, text)
    var wins = check_reference_bot("solitaire", setting("draw", 3), 60)
    check(wins > 0 and wins < 60, String("draw-3 bot wins ", wins))


# ---- deckbuilder --------------------------------------------------------------------------------

def deckbuilder_schema() raises:
    var sim = make_sim("deckbuilder", 1)
    var s = sim.schema.copy()
    var v = View(s)
    check(s["protocol_version"].i() == 1 and s.path("players.max").i(1) == 1, "single player, protocol 1")
    check(sorted_join(strings(s["capabilities"])) == "describe,deterministic_seed,heuristic_value,json_frames,observation_key,reference_bot,sample_hidden,snapshot_restore,state_key", "capabilities")
    check(join(names(s["entity_types"])) == "player,card,enemy,power", "entity types")
    check(s["entity_types"][v.e("player")]["capacity"].i() == 1, "one player")
    var card = s["entity_types"][v.e("card")]["fields"]
    check(card[v.c("card.draw_position")]["privileged"].b() and card[v.c("card.zone")]["kind"].s() == "cat", "card fields")
    var power = s["entity_types"][v.e("power")]["fields"]
    var targets = List[String]()
    for i in range(len(power)):
        if power[i]["kind"].s() == "ref":
            targets.append(power[i]["target"].s())
    check(sorted_join(targets) == "enemy,player", "power refs")
    var previews = False
    for i in range(len(s["action_fields"])):
        previews = previews or s["action_fields"][i]["hint_group"].s() == "previews"
    check(previews, "preview action fields")
    var threat = False
    var player = s["entity_types"][v.e("player")]["fields"]
    for i in range(len(player)):
        threat = threat or player[i]["hint_group"].s() == "threat"
    check(threat, "threat hints")
    check(s["action_types"][v.act("choose_path")]["names"].s() == "path", "choose_path names")
    check(v.slots == 2 and join(names(s.path("outcome.scalars"))) == "floor,fights_won,elites_won,hp_left,decisions", "scalars")
    var settings = s["settings"]
    check(len(settings) == 4 and settings[0]["name"].s() == "ascension" and settings[0]["max"].i() == 5, "settings")
    check(settings[1]["name"].s() == "lesson" and settings[1]["default"].i() == 0 and settings[1]["max"].i() == 6, "curriculum")
    check(settings[2]["name"].s() == "exhaust_recall" and settings[3]["name"].s() == "exhaust_sidestep", "rule trials")
    for i in range(2,4):
        check(settings[i]["default"].i() == 0 and settings[i]["max"].i() == 1, "stock recycling rules")


def deckbuilder_frames() raises:
    check_json_matches_binary("deckbuilder", 300, 0, 0.5)


def deckbuilder_errors_and_bot() raises:
    check_game_errors("deckbuilder", Json.obj())
    expect_reset_error("deckbuilder", '{"difficulty": 1}', "unknown setting")
    expect_reset_error("deckbuilder", '{"ascension": 6}', "outside")
    check_options_error("deckbuilder")
    var sim = make_sim("deckbuilder", 1)
    var v = View(sim.schema)
    var FLOOR, HP = v.scalar("floor"), v.scalar("hp_left")
    sim.reset(0, 0, Json.obj())
    check("Floor 0/8" in sim.describe(0) and "Actions:" in sim.describe(0), sim.describe(0))
    var wins = 0
    for g in range(40):
        sim.reset(0, g, Json.obj())
        while True:
            var o = sim.step(0, sim.reference(0))
            check(o.status == 0, o.error)
            if not o.done:
                continue
            if o.scores[0] == 1:
                wins += 1
                check(o.scalars[FLOOR] == 9 and o.scalars[HP] > 0, "a won run clears floor 9 alive")
            else:
                check(o.scalars[FLOOR] < 9 and o.scalars[HP] == 0, "a lost run dies early")
            break
    check(wins > 0 and wins < 40, String("bot wins ", wins))
    wins = check_reference_bot("deckbuilder", Json.obj(), 40)
    check(wins > 0 and wins < 40, String("bot wins ", wins))


# ---- Hextrade ----------------------------------------------------------------------------------

def resources() -> List[String]:
    return ["reed", "salt", "copper", "silk"]


struct Log(Movable):
    """One game: frames[i] is the frame before actions[i]; frames[len(actions)] is the final frame."""
    var frames: List[Frame]
    var actions: List[Int]

    def __init__(out self):
        self.frames = []
        self.actions = []


def play_logged(seed: Int, players: Int, p_reference: Float64 = 0.8, rng_seed: Int = 0) raises -> Log:
    var sim = make_sim("hextrade", 1)
    sim.reset(0, seed, setting("players", players))
    var rng = Rng(rng_seed)
    var log = Log()
    log.frames.append(sim.frame(0))
    while len(log.frames[len(log.frames) - 1].action_type):
        var a = random_or_reference(sim, 0, rng, p_reference)
        var o = sim.step(0, a)
        check(o.status == 0, o.error)
        log.actions.append(a)
        log.frames.append(sim.frame(0))
    return log^


def phase(v: View, f: Frame) raises -> String:
    var game = v.e("game")
    if not count(f, game):
        return "over"
    return v.name("phase", Int(at(f, game, v.width(game), 0, v.c("game.phase"))))


def type_name(v: View, f: Frame, a: Int) -> String:
    return v.schema["action_types"][f.action_type[a]]["name"].s()


def held(v: View, f: Frame) raises -> List[Int]:
    var e = v.e("resource")
    var out = List[Int]()
    for r in range(count(f, e)):
        out.append(Int(at(f, e, v.width(e), r, v.c("resource.held"))))
    return out^


def gfield(v: View, f: Frame, name: String) raises -> Float64:
    var e = v.e("game")
    return at(f, e, v.width(e), 0, v.c(String("game.", name)))


def hextrade_schema() raises:
    var sim = make_sim("hextrade", 1)
    var s = sim.schema.copy()
    var v = View(s)
    check(s["protocol_version"].i() == 1 and s.path("players.min").i() == 3 and s.path("players.max").i() == 4, "3-4 players")
    var settings = s["settings"]
    check(len(settings) == 1 and settings[0]["name"].s() == "players" and settings[0]["default"].i() == 4, "settings")
    check(sorted_join(strings(s["capabilities"])) == "describe,deterministic_seed,heuristic_value,json_frames,observation_key,reference_bot,sample_hidden,snapshot_restore,state_key", "capabilities")
    check(join(names(s["entity_types"])) == "game,seat,resource,hex,site,edge,contract,proposal", "entity types")
    var caps = List[Int]()
    for i in range(8):
        caps.append(s["entity_types"][i]["capacity"].i())
    check(same_ints(caps, [1, 4, 4, 20, 58, 77, 3, 1]), "capacities")
    var seat = s["entity_types"][v.e("seat")]["fields"]
    check(seat[0]["name"].s() == "rel" and seat[0]["kind"].s() == "cat", "seat.rel first")
    var privileged = List[String]()
    var refs = List[String]()
    for t in range(len(s["entity_types"])):
        var f = s["entity_types"][t]["fields"]
        for i in range(len(f)):
            if f[i]["privileged"].b():
                privileged.append(f[i]["name"].s())
                check(t == v.e("seat"), "only seat fields are privileged")
            if f[i]["kind"].s() == "ref":
                refs.append(String(s["entity_types"][t]["name"].s(), ".", f[i]["name"].s(), ">", f[i]["target"].s()))
    check(join(privileged) == join(resources()), "other seats' cards are privileged")
    check(sorted_join(refs) == "edge.owner_seat>seat,edge.site_a>site,edge.site_b>site,hex.workshop_seat>seat,proposal.proposer>seat,site.hex_a>hex,site.hex_b>hex,site.hex_c>hex,site.owner_seat>seat", sorted_join(refs))
    var market = s["action_types"][v.act("market")]["slots"]
    check(len(market) == 2 and market[0]["name"].s() == "buy" and market[1]["target"].s() == "resource", "market slots")
    check(s["action_types"][v.act("propose")]["names"].s() == "offer", "propose names")
    var offers = strings(s["name_lists"]["offer"])
    check(len(offers) == 36 and offers[0] == "give_1_reed_for_1_salt", "offers")
    check(len(s["name_lists"]["contract"]) == 24 and len(s["name_lists"]["provisions"]) == 10, "name lists")
    check(s["max_actions"].i() == 58 + 77 + 20 + 3 + 12 + 36 + 1, "max actions")
    check(join(names(s.path("outcome.scalars"))) == "points,posts,workshops,trails,contracts,trades,market_buys,produced,decisions,rounds", "scalars")


def hextrade_frames() raises:
    check_json_matches_binary("hextrade", 60, 0, 0.6)


def hextrade_setup() raises:
    """The setup runs in a snake from the last seat, then each seat picks secret provisions."""
    var v = View(make_sim("hextrade", 1).schema)
    var site, edge = v.e("site"), v.e("edge")
    var sw, ew = v.width(site), v.width(edge)
    for n in [3, 4]:
        var log = play_logged(5, n)
        var order = List[Int]()
        var phases = List[String]()
        var provisions = List[Int]()
        var first_provisions = -1
        for i in range(len(log.actions)):
            ref f = log.frames[i]
            var p = phase(v, f)
            if p.startswith("setup"):
                phases.append(p)
                if p == "setup_post":
                    order.append(f.to_play)
            elif p == "provisions":
                provisions.append(f.to_play)
                if first_provisions < 0:
                    first_provisions = i
        var want = List[Int]()
        for s in range(n - 1, -1, -1):
            want.append(s)
        for s in range(n):
            want.append(s)
        check(same_ints(order, want), "setup posts run in a snake from the last seat")
        for i in range(len(phases)):
            check(phases[i] == ("setup_post" if i % 2 == 0 else "setup_trail"), "post then trail")
        check(len(phases) == 4 * n, "two posts and trails per seat")
        var seats = List[Int]()
        for s in range(n):
            seats.append(s)
        check(same_ints(provisions, seats), "provisions in seat order")
        ref fp = log.frames[first_provisions]
        check(len(fp.action_type) == 10, "ten provisions")
        for a in range(10):
            check(type_name(v, fp, a) == "provisions", "only provisions")
        for i in range(4 * n):
            ref f = log.frames[i]
            if phase(v, f) == "setup_post":
                var open = List[Int]()
                for r in range(count(f, site)):
                    if at(f, site, sw, r, v.c("site.open")) != 0:
                        open.append(r)
                var offered = List[Int]()
                for a in range(len(f.action_type)):
                    offered.append(f.action_slots[a * v.slots])
                sort(offered)
                check(same_ints(offered, open), "every open site may take a post")
            else:
                for a in range(len(f.action_type)):
                    var e = f.action_slots[a * v.slots]
                    var ends = [Int(at(f, edge, ew, e, v.c("edge.site_a"))), Int(at(f, edge, ew, e, v.c("edge.site_b")))]
                    var touches = False
                    for s in ends:
                        touches = touches or at(f, site, sw, s, v.c("site.owner")) == 1
                    check(touches, "the trail goes at the post just placed")


def hextrade_building_and_market() raises:
    var v = View(make_sim("hextrade", 1).schema)
    var seat, contract, resource = v.e("seat"), v.e("contract"), v.e("resource")
    var cost = Dict[String, List[Int]]()
    cost["post"] = [1, 1, 0, 1]
    cost["trail"] = [1, 0, 1, 0]
    cost["workshop"] = [0, 2, 2, 1]
    var seen = Dict[String, Int]()
    for seed in range(12):
        var log = play_logged(seed, 3 + seed % 2, 0.8, seed)
        for i in range(len(log.actions)):
            ref f = log.frames[i]
            ref g = log.frames[i + 1]
            var a = log.actions[i]
            var kind = type_name(v, f, a)
            if phase(v, f) != "main" or phase(v, g) != "main" or g.to_play != f.to_play or gfield(v, g, "round") != gfield(v, f, "round"):
                continue  # the turn ended or the game is over: no same-seat frame after
            var before = held(v, f)
            var after = held(v, g)
            var points = at(g, seat, v.width(seat), 0, v.c("seat.points")) - at(f, seat, v.width(seat), 0, v.c("seat.points"))
            if kind in cost:
                var c = cost[kind].copy()
                for r in range(4):
                    check(before[r] - after[r] == c[r], String(kind, " costs"))
                check(points == Float64(Int(kind != "trail")), String(kind, " points"))
                seen[kind] = 1
            elif kind == "fulfil":
                var row = f.action_slots[a * v.slots]
                var names = resources()
                for r in range(4):
                    var need = Int(at(f, contract, v.width(contract), row, v.c(String("contract.", names[r]))))
                    check(before[r] - after[r] == need, "contract cost")
                check(points == at(f, contract, v.width(contract), row, v.c("contract.points")), "contract points")
                seen[kind] = 1
            elif kind == "market":
                var buy = f.action_slots[a * v.slots]
                var pay = f.action_slots[a * v.slots + 1]
                var price = at(f, resource, v.width(resource), buy, v.c("resource.price"))
                for r in range(4):
                    var want = 1 if r == buy else (-Int(price) if r == pay else 0)
                    check(after[r] - before[r] == want, "market exchange")
                check(at(g, resource, v.width(resource), buy, v.c("resource.price")) == min(price + 1, 5), "market price rises")
                seen[kind] = 1
    check(len(seen) == 5, "post, trail, workshop, fulfil and market all seen")


def hextrade_trades() raises:
    """Trades are answered by the other seats in turn order, chosen by the proposer, and capped."""
    var v = View(make_sim("hextrade", 1).schema)
    var game, seat, proposal = v.e("game"), v.e("seat"), v.e("proposal")
    var proposals = 0
    var answered = 0
    var completed = 0
    for seed in range(20):
        var n = 3 + seed % 2
        var log = play_logged(seed, n, 0.5, seed)
        for i in range(len(log.actions)):
            ref f = log.frames[i]
            var a = log.actions[i]
            if type_name(v, f, a) == "propose":
                proposals += 1
                var me = f.to_play
                var oid = f.action_id[a]
                var left = gfield(v, f, "proposals_left")
                check(left >= 1, "a proposal needs proposals left")
                var asked = List[Int]()
                for j in range(i + 1, len(log.actions)):
                    ref f2 = log.frames[j]
                    var p = phase(v, f2)
                    if p == "answer":
                        check(f2.to_play != me, "the proposer does not answer")
                        asked.append((f2.to_play - me + n) % n)
                        check(f2.entities[proposal].ids[0] == oid, "the proposal shown is the offer")
                        check(Int(at(f2, proposal, v.width(proposal), 0, v.c("proposal.proposer"))) == (me - f2.to_play + n) % n, "relative proposer")
                        check(at(f2, proposal, v.width(proposal), 0, v.c("proposal.mine")) == 0, "not mine")
                        for b in range(len(f2.action_type)):
                            var t = type_name(v, f2, b)
                            check(t == "accept" or t == "refuse", "answers only")
                        answered += 1
                    elif p == "choose":
                        check(f2.to_play == me and at(f2, proposal, v.width(proposal), 0, v.c("proposal.mine")) == 1, "the proposer chooses")
                        var partners = 0
                        for b in range(len(f2.action_type)):
                            if type_name(v, f2, b) == "trade_with":
                                partners += 1
                                var r = f2.action_slots[b * v.slots]
                                check(at(f2, seat, v.width(seat), r, v.c("seat.answer")) == 2, "partners accepted")
                        check(partners > 0, "someone accepted")
                        completed += Int(type_name(v, f2, log.actions[j]) == "trade_with")
                        break
                    else:
                        if p == "main" and f2.to_play == me:
                            check(gfield(v, f2, "proposals_left") == left - 1, "a proposal is used up")
                        break
                for k in range(1, len(asked)):
                    check(asked[k] > asked[k - 1], "answers in turn order, once each")
            if phase(v, f) == "main" and gfield(v, f, "proposals_left") == 0:
                for b in range(len(f.action_type)):
                    check(type_name(v, f, b) != "propose", "at most 2 proposals a turn")
    _ = game
    check(proposals > 50 and answered > 30 and completed > 5, String(proposals, " ", answered, " ", completed))


def hextrade_storms() raises:
    """Doubles are storms that flood the hexes of that number; production is by the higher die."""
    var v = View(make_sim("hextrade", 1).schema)
    var hex = v.e("hex")
    var hw = v.width(hex)
    var storms = 0
    var rolls = 0
    for seed in range(30):
        var log = play_logged(seed, 4, 0.8, seed)
        for i in range(1, len(log.frames)):
            ref g = log.frames[i]
            if phase(v, g) != "main":
                continue
            var hi = Int(gfield(v, g, "high_die"))
            var lo = Int(gfield(v, g, "low_die"))
            if hi == 0:
                continue
            rolls += 1
            check(1 <= lo and lo <= hi and hi <= 6, "dice")
            check(gfield(v, g, "storm") == Float64(Int(hi == lo)), "storm on doubles")
            var flood = Int(gfield(v, g, "flood"))
            if hi == lo:
                storms += 1
                check(flood == (hi if hi >= 2 else 0), "flood number")
            for r in range(count(g, hex)):
                var flooded = at(g, hex, hw, r, v.c("hex.flooded")) == 1
                var number = at(g, hex, hw, r, v.c("hex.number"))
                check(flooded == (Int(number) == flood), "flooded hexes")
                var chance = at(g, hex, hw, r, v.c("hex.chance"))
                if flooded:
                    check(chance == 0, "flooded hexes produce nothing")
                else:
                    check(abs(chance - 2 * (number - 1) / 36) < 1e-5, "production chance")
    var rate = Float64(storms) / Float64(rolls)
    check(rolls > 300 and rate > 0.08 and rate < 0.3, String(rolls, " rolls, storm rate ", rate))


def hextrade_scores_and_end_rules() raises:
    """The first seat to 10 points wins alone; at the round cap the most points share the win."""
    var sim = make_sim("hextrade", 1)
    var v = View(sim.schema)
    var K = len(sim.schema.path("outcome.scalars"))
    var POINTS, ROUNDS, POSTS, SHOPS, CONTRACTS, TRAILS = v.scalar("points"), v.scalar("rounds"), v.scalar("posts"), v.scalar("workshops"), v.scalar("contracts"), v.scalar("trails")
    var reached = 0
    var capped = 0
    for p in [3, 4]:
        var rng = Rng(p)
        for g in range(200):
            sim.reset(0, g + 300, setting("players", p))
            while True:
                var f = sim.frame(0)
                check(f.to_play < p, "only seated players act")
                var a = rng.rand(len(f.action_type))
                if g % 2 == 0 and rng.uniform() < 0.9:
                    a = sim.reference(0)
                var o = sim.step(0, a)
                check(o.status == 0, o.error)
                if not o.done:
                    continue
                var best = -1.0
                var top = 0
                var over = 0
                for s in range(p):
                    var pts = Float64(o.scalars[s * K + POINTS])
                    if pts > best:
                        best = pts
                        top = s
                    over += Int(pts >= 10)
                    check(o.scalars[s * K + ROUNDS] == o.scalars[ROUNDS], "rounds alike for every seat")
                    var built = Float64(o.scalars[s * K + POSTS] + o.scalars[s * K + SHOPS])
                    var c = Float64(o.scalars[s * K + CONTRACTS])
                    check(built + c <= pts and pts <= built + 2 * c, "points from posts, workshops and contracts")
                    check(o.scalars[s * K + POSTS] >= 2 and o.scalars[s * K + TRAILS] >= 2, "setup pieces")
                for s in range(p, len(o.scores)):
                    check(o.scores[s] == 0, "empty seats score nothing")
                    for k in range(K):
                        check(o.scalars[s * K + k] == 0, "empty seats have no scalars")
                var total = 0.0
                for s in range(p):
                    total += Float64(o.scores[s])
                if best >= 10:
                    reached += 1
                    check(over == 1 and o.scores[top] == 1 and abs(total - 1) < 1e-6, "one winner at the target")
                else:
                    capped += 1
                    check(o.scalars[ROUNDS] == 25, "round cap")
                    var tied = 0
                    for s in range(p):
                        tied += Int(Float64(o.scalars[s * K + POINTS]) == best)
                    for s in range(p):
                        var want = 1.0 / Float64(tied) if Float64(o.scalars[s * K + POINTS]) == best else 0.0
                        check(abs(Float64(o.scores[s]) - want) < 1e-6, "the most points share the win")
                break
    check(reached > 150 and capped > 20, String(reached, " reached, ", capped, " capped"))


def public_view(v: View, f: Frame) -> String:
    """Everything in a frame except privileged fields: what the policy sees."""
    var out = String(f.to_play, "|")
    for e in range(len(f.entities)):
        var w = v.width(e)
        var privileged = v.privileged(e)
        out += String(count(f, e), ":")
        for id in f.entities[e].ids:
            out += String(id, ",")
        for r in range(count(f, e)):
            for c in range(w):
                if not privileged[c]:
                    out += String(at(f, e, w, r, c), ",")
        out += "|"
    for x in f.action_type:
        out += String(x, ",")
    for x in f.action_id:
        out += String(x, ",")
    for x in f.action_slots:
        out += String(x, ",")
    for x in f.action_fields:
        out += String(x, ",")
    return out^


def hextrade_hidden_cards() raises:
    """Seat 1 secretly picks different provisions in two copies of the same game, then only ever ends its
    turn or refuses. Every frame of every other seat must look the same to the policy in both games; only
    the privileged seat fields may differ (and do)."""
    for n in [3, 4]:
        var sim = make_sim("hextrade", 2)
        var v = View(sim.schema)
        var seat = v.e("seat")
        sim.reset(0, 77, setting("players", n))
        sim.reset(1, 77, setting("players", n))
        var rng = Rng(n)
        var compared = 0
        var differs = 0
        var picks = [v.name_index("provisions", "reed_reed"), v.name_index("provisions", "silk_silk")]
        for _ in range(3000):
            var fa = sim.frame(0)
            var fb = sim.frame(1)
            if not len(fa.action_type) or not len(fb.action_type):
                break
            var moved = False
            for env in range(2):
                var f = fa.copy() if env == 0 else fb.copy()
                if f.to_play != 1:
                    continue
                var p = phase(v, f)
                var a = -1
                for k in range(len(f.action_type)):
                    var t = type_name(v, f, k)
                    if p == "provisions":
                        if t == "provisions" and f.action_id[k] == picks[env]:
                            a = k
                    elif p.startswith("setup"):
                        a = 0
                    elif a < 0 and (t == "end_turn" or t == "refuse" or t == "cancel"):
                        a = k
                check(a >= 0, String("no move for seat 1 in phase ", p))
                var o = sim.step(env, a)
                check(o.status == 0, o.error)
                moved = True
            if moved:
                continue
            check(public_view(v, fa) == public_view(v, fb), String(n, " seats: seat 1's cards leak to seat ", fa.to_play))
            compared += 1
            differs += Int(not same_floats(fa.entities[seat].fields, fb.entities[seat].fields))
            var a = rng.rand(len(fa.action_type))
            var x = sim.step(0, a)
            var y = sim.step(1, a)
            check(x.status == 0 and y.status == 0 and x.done == y.done, "both copies step alike")
        check(compared > 100 and differs > 50, String(compared, " compared, ", differs, " differ"))


def hextrade_perspective() raises:
    var sim = make_sim("hextrade", 8)
    var v = View(sim.schema)
    var seat, site, edge, hex = v.e("seat"), v.e("site"), v.e("edge"), v.e("hex")
    var sw = v.width(seat)
    var names = resources()
    for e in range(8):
        sim.reset(e, e, setting("players", 4))
    var rng = Rng(0)
    var checked = 0
    for _ in range(400):
        for e in range(8):
            var f = sim.frame(e)
            if not len(f.action_type):
                continue
            for r in range(4):
                check(Int(at(f, seat, sw, r, v.c("seat.rel"))) == r, "seats in relative order")
            var mine = held(v, f)
            var cards = 0
            for r in range(4):
                check(Int(at(f, seat, sw, 0, v.c(String("seat.", names[r])))) == mine[r], "own cards are resource.held")
                cards += mine[r]
            check(Float64(cards) == at(f, seat, sw, 0, v.c("seat.cards")), "own card count")
            var pairs = [("site", "site.owner", "site.owner_seat"), ("edge", "edge.owner", "edge.owner_seat"), ("hex", "hex.workshop", "hex.workshop_seat")]
            for pair in pairs:
                var t = v.e(pair[0])
                for r in range(count(f, t)):
                    check(at(f, t, v.width(t), r, v.c(pair[1])) == at(f, t, v.width(t), r, v.c(pair[2])) + 1, "relative ownership")
            for s in range(4):
                var posts = 0
                for r in range(count(f, site)):
                    posts += Int(Int(at(f, site, v.width(site), r, v.c("site.owner_seat"))) == s)
                check(Float64(posts) == at(f, seat, sw, s, v.c("seat.posts")), "posts add up")
            var moving = -1
            for s in range(4):
                if moving < 0 and at(f, seat, sw, s, v.c("seat.to_move")) != 0:
                    moving = s
            var p = phase(v, f)
            if p == "answer":
                check(moving != 0, "answers come from another seat's turn")
            if p == "main" or p == "choose":
                check(moving == 0, "the acting seat's own turn")
            checked += 1
            var o = sim.step(e, random_or_reference(sim, e, rng, 0.7))
            check(o.status == 0, o.error)
        _ = edge
        _ = hex
    check(checked > 1000, String("checked ", checked))


def hextrade_errors_and_bot() raises:
    check_game_errors("hextrade", setting("players", 3))
    expect_reset_error("hextrade", '{"ascension": 1}', "unknown setting")
    expect_reset_error("hextrade", '{"players": 5}', "outside")
    expect_reset_error("hextrade", '{"players": 2}', "outside")
    check_options_error("hextrade")
    var sim = make_sim("hextrade", 1)
    sim.reset(0, 3, setting("players", 3))
    var text = sim.describe(0)
    check("Actions:" in text, text)
    # The reference bot is legal for every seat and beats random play in every seat.
    for p in [3, 4]:
        var wins = 0
        var games = 60
        for g in range(games):
            var bot = g % p
            sim.reset(0, g, setting("players", p))
            var rng = Rng(g)
            while True:
                var f = sim.frame(0)
                var a = rng.rand(len(f.action_type))
                var r = sim.reference(0)
                check(r >= 0 and r < len(f.action_type), "legal reference action for every seat")
                if f.to_play == bot:
                    a = r
                var o = sim.step(0, a)
                check(o.status == 0, o.error)
                if o.done:
                    wins += Int(o.scores[bot] == 1)
                    break
            check(sim.reference(0) == -1, "finished games have no reference action")
        check(Float64(wins) / Float64(games) > 0.9, String(p, " seats: the bot wins ", wins, " of ", games))
    check("Game over" in sim.describe(0), "describe a finished game")


# ---- runner -------------------------------------------------------------------------------------

def run(name: String, filter: String, mut failures: List[String], test: def () raises thin -> None):
    if filter and filter not in name:
        return
    var t0 = now()
    try:
        test()
        print(String("ok   ", name, " (", Int((now() - t0) * 1000), " ms)"))
    except e:
        print(String("FAIL ", name, ": ", e))
        failures.append(name)


def protocol(game: String) raises:
    check_determinism(game)
    check_snapshot_restore(game, settings_of(game, 1))
    check_native_server(game, settings_of(game, 1))


def solitaire_protocol() raises:
    protocol("solitaire")
    var a = make_sim("solitaire", 1)
    a.reset(0, 7, setting("draw", 1))
    var b = a.frame(0)
    a.reset(0, 7, setting("draw", 3))
    check(not same_frame(a.frame(0), b), "the draw setting shows in the first frame")


def deckbuilder_protocol() raises:
    protocol("deckbuilder")


def hextrade_protocol() raises:
    protocol("hextrade")


def shared_scores() raises:
    var result = Outcome()
    result.done = True
    result.scores = [1, 1, 1, 1]
    check_outcome(result, 4, True)
    var raised = False
    try:
        check_outcome(result, 4)
    except:
        raised = True
    check(raised, "team scores require an explicit declaration")
    result.scores[3] = 0
    raised = False
    try:
        check_outcome(result, 4, True)
    except:
        raised = True
    check(raised, "shared rewards must agree")
    result.scores = [0.25, 0.25, 0.25, 0.25]
    check_outcome(result, 4)
    raised = False
    try:
        check_outcome(result, 4, True)
    except:
        raised = True
    check(raised, "shared rewards must be binary")


def main() raises:
    var args = argv()
    var filter = String(args[1]) if len(args) > 1 else String()
    var failures = List[String]()
    run("shared_scores", filter, failures, shared_scores)
    run("solitaire_schema", filter, failures, solitaire_schema)
    run("solitaire_frames", filter, failures, solitaire_frames)
    run("solitaire_deal", filter, failures, solitaire_deal)
    run("solitaire_legal_moves", filter, failures, solitaire_legal_moves)
    run("solitaire_unseen_cards_never_leak", filter, failures, solitaire_unseen_cards_never_leak)
    run("solitaire_win_and_outcome_scalars", filter, failures, solitaire_win_and_outcome_scalars)
    run("solitaire_errors_and_bot", filter, failures, solitaire_errors_and_bot)
    run("solitaire_protocol", filter, failures, solitaire_protocol)
    run("deckbuilder_schema", filter, failures, deckbuilder_schema)
    run("deckbuilder_frames", filter, failures, deckbuilder_frames)
    run("deckbuilder_errors_and_bot", filter, failures, deckbuilder_errors_and_bot)
    run("deckbuilder_protocol", filter, failures, deckbuilder_protocol)
    run("hextrade_schema", filter, failures, hextrade_schema)
    run("hextrade_frames", filter, failures, hextrade_frames)
    run("hextrade_setup", filter, failures, hextrade_setup)
    run("hextrade_building_and_market", filter, failures, hextrade_building_and_market)
    run("hextrade_trades", filter, failures, hextrade_trades)
    run("hextrade_storms", filter, failures, hextrade_storms)
    run("hextrade_scores_and_end_rules", filter, failures, hextrade_scores_and_end_rules)
    run("hextrade_hidden_cards", filter, failures, hextrade_hidden_cards)
    run("hextrade_perspective", filter, failures, hextrade_perspective)
    run("hextrade_errors_and_bot", filter, failures, hextrade_errors_and_bot)
    run("hextrade_protocol", filter, failures, hextrade_protocol)
    if len(failures):
        print(String(len(failures), " failed: ", join(failures)))
        exit(1)
    print("all game tests passed")
