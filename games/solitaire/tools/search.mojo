"""Evaluate a checkpoint and compare its moves with sampled-deal search.

    cargo build --release -p aa-solitaire --bin solitaire-search
    mojo build -I src -Xlinker target/release/libaa_io.a games/solitaire/tools/search.mojo -o search
    ./search CHECKPOINT --device gpu --draw 1 --play-search

Whole games use the checkpoint. At sampled decisions, each candidate gets the same
compatible hidden deals. Independent holdout worlds compare the selected move and
the checkpoint move. The replay also compares these two moves on the actual deal,
with reference-bot continuation after either move. These are local counterfactuals.
With --play-search, the search policy also plays complete games on the checkpoint's deals.
The replay runs in the native solitaire-search binary, one JSON line per game over a pipe.
"""
from std.ffi import external_call
from std.sys import argv, exit
from alphaarena.data import Json, exists, write_text
from alphaarena.config import load_config, override_config
from alphaarena.sim import Sim
from alphaarena.sim.transport import Stream, open_pipe, fd_close
from alphaarena.frames import text_bytes, bytes_text
from alphaarena.eval.play import Player, play_many, seeds_arg, summarize
from alphaarena.eval.statistics import wilson

comptime USAGE = """usage: search CHECKPOINT [--config PATH] [--set KEY=VALUE ...] [--binary PATH] [--device DEVICE]
              [--draw 1|2|3] [--seed-start N] [--games N] [--envs N] [--stride N] [--worlds N] [--holdout-worlds N]
              [--search-seed N] [--play-search] [--skip-counterfactuals] [--details PATH]"""


struct Cli(Movable):
    var keys: List[String]
    var values: List[List[String]]

    var pos: List[String]

    def __init__(out self, allowed: List[String], flags: List[String]) raises:
        """Each option takes one value and each flag none; anything else is positional.
        """
        self.keys = []
        self.values = []
        self.pos = []
        var args = argv()
        var open = False
        for i in range(1, len(args)):
            var arg = String(args[i])
            if arg == "-h" or arg == "--help":
                print(USAGE)
                exit(0)
            if arg.startswith("--"):
                if arg not in allowed and arg not in flags:
                    fail(String("unknown option ", arg))
                self.keys.append(arg)
                self.values.append(List[String]())
                open = arg not in flags
            elif open:
                self.values[len(self.values) - 1].append(arg)
                open = False
            else:
                self.pos.append(arg)
        if open:
            fail(
                String(
                    "option ", self.keys[len(self.keys) - 1], " needs a value"
                )
            )

    def has(self, key: String) -> Bool:
        return key in self.keys

    def all(self, key: String) -> List[String]:
        var out = List[String]()
        for i in range(len(self.keys)):
            if self.keys[i] == key:
                for value in self.values[i]:
                    out.append(value)
        return out^

    def get(self, key: String, fallback: String) -> String:
        var values = self.all(key)
        return values[len(values) - 1] if len(values) else fallback

    def int(self, key: String, fallback: Int) raises -> Int:
        return Int(self.get(key, String(fallback)))


def fail(message: String):
    print(USAGE)
    print(String("error: ", message))
    exit(2)


struct LineReader(Movable):
    """Reads newline-terminated replies from the search process."""

    var stream: Stream
    var pending: List[UInt8]

    def __init__(out self, var stream: Stream):
        self.stream = stream^
        self.pending = []

    def send(self, line: String) raises:
        self.stream.send(text_bytes(line + "\n"))

    def read_line(mut self) raises -> String:
        while True:
            for i in range(len(self.pending)):
                if self.pending[i] == 10:
                    var head = List[UInt8](capacity=i)
                    var rest = List[UInt8](capacity=len(self.pending) - i - 1)
                    for j in range(len(self.pending)):
                        if j < i:
                            head.append(self.pending[j])
                        elif j > i:
                            rest.append(self.pending[j])
                    self.pending = rest^
                    return bytes_text(head)
            var chunk = List[UInt8](length=65536, fill=0)
            var got = external_call["read", Int](
                self.stream.input, chunk.unsafe_ptr(), 65536
            )
            if got <= 0:
                raise Error(
                    "solitaire-search ended before answering every game"
                )
            for i in range(got):
                self.pending.append(chunk[i])

    def finish(mut self):
        fd_close(self.stream.output)  # end of input: the search process exits
        self.stream.output = -1


def count_true(roots: List[Json], key: String) -> Int:
    var n = 0
    for root in roots:
        n += Int(root[key].b())
    return n


def summarize_roots(reports: List[Json]) -> Json:
    var roots = List[Json]()
    var holdout_pairs = 0
    for report in reports:
        var r = report["roots"]
        holdout_pairs += len(r) * report["holdout_worlds"].i()
        for i in range(len(r)):
            roots.append(r[i])
    var changed = List[Json]()
    for root in roots:
        if root["model_action"].i() != root["search_action"].i():
            changed.append(root.copy())
    var holdout_wins = Json.obj()
    var holdout_only = Json.obj()
    var actual = Json.obj()
    var actual_only = Json.obj()
    for which in ["model", "search"]:
        var other = String("search") if which == "model" else String("model")
        var wins = 0
        var only = 0
        for root in roots:
            wins += root[String("holdout_", which, "_wins")].i()
            only += root[String("holdout_only_", which)].i()
        holdout_wins.set(which, Json(wins))
        holdout_only.set(which, Json(only))
        actual.set(
            which, Json(count_true(roots, String("actual_", which, "_win")))
        )
        var exclusive = 0
        for root in changed:
            exclusive += Int(
                root[String("actual_", which, "_win")].b()
                and not root[String("actual_", other, "_win")].b()
            )
        actual_only.set(which, Json(exclusive))
    var out = Json.obj()
    out.set("positions", Json(len(roots)))
    out.set("different_actions", Json(len(changed)))
    out.set("holdout_pairs", Json(holdout_pairs))
    out.set("holdout_wins", holdout_wins)
    out.set("holdout_wins_only", holdout_only)
    out.set("actual_deal_wins", actual)
    out.set("actual_deal_wins_only", actual_only)
    return out^


def summarize_search_games(reports: List[Json]) -> Json:
    var wins = 0
    var search_only = 0
    var checkpoint_only = 0
    for report in reports:
        var search_win = report["search_game"]["win"].b()
        var model_win = report["model_win"].b()
        wins += Int(search_win)
        search_only += Int(search_win and not model_win)
        checkpoint_only += Int(model_win and not search_win)
    var games = len(reports)
    var ci = wilson(wins, games)
    var interval = Json.array()
    interval.push(Json(ci[0]))
    interval.push(Json(ci[1]))
    var out = Json.obj()
    out.set("games", Json(games))
    out.set("wins", Json(wins))
    out.set("win_rate", Json(Float64(wins) / Float64(games)))
    out.set("ci95", interval)
    out.set("search_only_wins", Json(search_only))
    out.set("checkpoint_only_wins", Json(checkpoint_only))
    out.set(
        "win_rate_difference",
        Json(Float64(search_only - checkpoint_only) / Float64(games)),
    )
    return out^


def main() raises:
    var cli = Cli(
        [
            "--config",
            "--set",
            "--binary",
            "--device",
            "--draw",
            "--seed-start",
            "--games",
            "--envs",
            "--stride",
            "--worlds",
            "--holdout-worlds",
            "--search-seed",
            "--details",
        ],
        ["--play-search", "--skip-counterfactuals"],
    )
    if len(cli.pos) != 1:
        fail("expected exactly one CHECKPOINT")
    var checkpoint = cli.pos[0]
    var config_path = cli.get("--config", "configs/solitaire.toml")
    var binary = cli.get("--binary", "target/release/solitaire-search")
    var draw = cli.int("--draw", 1)
    var games = cli.int("--games", 32)
    var stride = cli.int("--stride", 10)
    var worlds = cli.int("--worlds", 16)
    var holdout_worlds = cli.int("--holdout-worlds", 32)
    var search_seed = cli.int("--search-seed", 8472359)
    var play_search = cli.has("--play-search")
    var skip_counterfactuals = cli.has("--skip-counterfactuals")
    if draw < 1 or draw > 3:
        fail("--draw must be 1, 2 or 3")
    if min(games, stride, worlds, holdout_worlds) < 1:
        fail("counts and stride must be positive")
    if not exists(binary):
        fail("build solitaire-search or point --binary at an existing build")
    if search_seed < 0 or max(worlds, holdout_worlds) > 10000:
        fail(
            "search seeds must be nonnegative and world counts must be at most"
            " 10000"
        )

    var overrides = cli.all("--set")
    overrides.append("eval.greedy=true")
    if cli.has("--device"):
        overrides.append(String("eval.device=", cli.get("--device", "")))
    var cfg = load_config(config_path, overrides)
    if cfg.path("hints.lookahead.enabled").b():
        fail("exact snapshots would expose hidden cards to the checkpoint")
    if cli.has("--seed-start"):
        if cfg.path("seeds.eval_file").s():
            fail("--seed-start conflicts with seeds.eval_file")
        cfg = override_config(
            cfg, [String("seeds.eval_start=", cli.int("--seed-start", 0))]
        )
    var seeds = seeds_arg(cfg, String(games), config_path)
    if not len(seeds):
        fail("expected distinct validation seeds")
    for i in range(len(seeds)):
        for j in range(i):
            if seeds[i] == seeds[j]:
                fail("expected distinct validation seeds")

    var envs = cli.int("--envs", cfg.path("eval.envs").i())
    if envs <= 0:
        fail("--envs must be positive")
    var sim = Sim(cfg, min(envs, len(seeds)))
    if sim.schema["game"].s() != "klondike":
        raise Error("search diagnostics require Klondike solitaire")
    var player = Player(checkpoint, sim.schema, cfg)
    var opponent = Optional[Player]()
    var settings = cfg.path("settings.eval")
    if settings.kind() != "object":
        settings = Json.obj()
    settings.set("draw", Json(draw))
    settings.set("dead_position_detection", Json(0))
    var max_steps = cfg.path("eval.max_steps").i(10000)
    var results = play_many(
        sim, player, opponent, seeds, settings, -1, max_steps, True
    )
    for row in results:
        if row["error"].kind() != "null":
            raise Error(
                String("checkpoint evaluation failed: ", row["error"].s())
            )

    var command = Json.array()
    command.push(Json(binary))
    var search = LineReader(open_pipe(command))
    var reports = List[Json]()
    var details = String()
    for i in range(len(results)):
        ref result = results[i]
        var request = Json.obj()
        request.set("seed", Json(result["seed"].i()))
        request.set("draw", Json(draw))
        request.set("actions", result["actions"])
        request.set("stride", Json(stride))
        request.set("worlds", Json(worlds))
        request.set("holdout_worlds", Json(holdout_worlds))
        request.set("search_seed", Json(search_seed + i))
        request.set("play_search", Json(play_search))
        request.set("skip_counterfactuals", Json(skip_counterfactuals))
        request.set("online_search_seed", Json(search_seed))
        search.send(request.dump())
        var line = search.read_line()
        var report = Json.parse(line)
        if report.has("error"):
            raise Error(
                String(
                    "replay seed ",
                    result["seed"].i(),
                    ": ",
                    report["error"].s(),
                )
            )
        if (
            result["seed"].i() != report["seed"].i()
            or result["steps"].i() != report["steps"].i()
            or result["win"].b() != report["model_win"].b()
        ):
            raise Error(
                String("replay outcome mismatch on seed ", result["seed"].i())
            )
        details += line + "\n"
        reports.append(report^)
    search.finish()
    if cli.has("--details"):
        write_text(cli.get("--details", ""), details)

    var dead = 0
    var idle = 0
    var dead_of_idle = 0
    var steps = 0
    var steps_saved = 0
    for report in reports:
        var proven = report["dead_proven"].b()
        dead += Int(proven)
        steps += report["steps"].i()
        steps_saved += report["steps_saved"].i()
        if report["end_reason"].i() == 2:
            idle += 1
            dead_of_idle += Int(proven)
    var proof = Json.obj()
    proof.set("dead", Json(dead))
    proof.set("idle", Json(idle))
    proof.set("dead_of_idle", Json(dead_of_idle))
    proof.set("steps", Json(steps))
    proof.set("steps_saved", Json(steps_saved))
    var summary = Json.obj()
    summary.set("first_seed", Json(seeds[0]))
    summary.set("last_seed", Json(seeds[len(seeds) - 1]))
    summary.set("search_seed", Json(search_seed))
    summary.set("proof", proof)
    summary.set("checkpoint", player.describe())
    summary.set("draw", Json(draw))
    summary.set("worlds", Json(worlds))
    summary.set("holdout_worlds", Json(holdout_worlds))
    summary.set("stride", Json(stride))
    summary.set("checkpoint_results", summarize(results))
    if not skip_counterfactuals:
        summary.set("counterfactuals", summarize_roots(reports))
    if play_search:
        summary.set("search_results", summarize_search_games(reports))
    print(summary.dump())
