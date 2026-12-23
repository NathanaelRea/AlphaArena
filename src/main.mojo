"""AlphaArena command-line entry point."""
from std.sys import argv
from std.ffi import external_call
from alphaarena.data import Args, Json, read_text, write_text
from alphaarena.config import load_config
from alphaarena.sim import Sim
from alphaarena.sim.commands import sim_command
from alphaarena.eval.commands import eval_command
from alphaarena.model import Net, check_gpu
from alphaarena.hints import model_schema
from alphaarena.train import train
from alphaarena.teacher.commands import teacher_command, teacher_options, teacher_usage
from alphaarena.train.bridge import actor_command
from alphaarena.train.process import child_main
from alphaarena.train.run import resolve_checkpoint


comptime USAGE = """usage: alphaarena COMMAND [arguments]

playtest CONFIG     Train, reproduce failures and test rule changes
solve CONFIG        Select and audit a player via the ./alphaarena launcher
optimize CONFIG     Run budgeted experiments via the ./alphaarena launcher
schema CONFIG       Validate and summarize a simulator schema
check CONFIG        Verify legal frames, outcomes, determinism and snapshots
bench CONFIG        Measure simulator throughput and optional lookahead cost
serve CONFIG        Serve a simulator over stdio or a Unix socket
check-gpu           Compare GPU and CPU predictions and gradients
train CONFIG        Train with PPO and local or remote actors
actor CONFIG        Connect remote actors to a learner
eval CONFIG         Play a checkpoint or baseline on fixed seeds
compare CONFIG      Run a paired sequential test of two players
sweep CONFIG        Train and evaluate candidate settings
league CONFIG       Rate checkpoints and bots in round-robin games
plateau RUN         Detect a plateau in a training run
report CONFIG       Rank likely mistakes and write replays
trial CONFIG        Train and compare two branches of a checkpoint
checkpoint CONFIG   Read the version or write a copy with a fresh optimizer

Use alphaarena COMMAND --help for options. CONFIG is a TOML file."""


def options(command: String) -> String:
    if command == "schema":
        return "--raw FILE --json FILE --resolved FILE"
    if command == "check":
        return (
            "--games N --envs N --seed N --max-steps N --snapshot-tests N"
            " --json FILE"
        )
    if command == "bench":
        return "--envs N --seconds S --seed N --hints --json FILE"
    if command == "serve":
        return "--stdio | --socket PATH [--once]"
    if command == "train":
        return "--run-dir DIR --resume DIR_OR_CHECKPOINT"
    if command == "actor":
        return "--connect HOST:PORT --token-file FILE --actors N"
    if command == "check-gpu":
        return "--quick --device DEVICE --json FILE"
    if command == "checkpoint":
        return "--checkpoint FILE [--reset-optimizer --out FILE]"
    if command == "eval":
        return (
            "--player CKPT|RUN_DIR|random|reference|rollout|beam|mcts[:CONTINUATION] --opponent PLAYER --seat N --seeds SPLIT"
            " --settings KEY=VALUE --record-actions --intervene FILE --sample --temperature T --no-ema --device"
            " DEVICE --envs N --max-steps N --csv FILE --json FILE --quiet"
        )
    if command == "compare":
        return (
            "--a PLAYER --b PLAYER --config-b FILE --set-a KEY=VALUE --set-b"
            " KEY=VALUE --seeds SPLIT --settings KEY=VALUE --opponent PLAYER"
            " --seat N --device DEVICE --envs N --max-steps N --out DIR --quiet"
        )
    if command == "sweep":
        return "--mode grid|random --trials N --parallel N --out DIR"
    if command == "league":
        return (
            "--players PLAYER ... --games N --per-run N --anchor PLAYER"
            " --bootstrap N --settings KEY=VALUE --out DIR --tables FILE --device DEVICE"
            " --envs N"
        )
    if command == "plateau":
        return "--window N --margin X --json FILE"
    if command == "report":
        return (
            "--checkpoint FILE --games N --top N --opponent PLAYER --follow N"
            " --rollouts N --device DEVICE --out DIR --quiet"
        )
    if command == "trial":
        return (
            "--checkpoint FILE --name NAME --set KEY=VALUE --config-with FILE"
            " --set-both KEY=VALUE --updates N --out DIR --quiet"
        )
    return teacher_options(command)


def parse_args(words: List[String], allowed: String) raises -> Args:
    var args = Args()
    var i = 2
    while i < len(words):
        var word = words[i].copy()
        i += 1
        if not word.startswith("--"):
            args.pos.append(word^)
            continue
        var parts = word.split("=", maxsplit=1)
        var key = String(parts[0])
        if (" " + key + " ") not in (
            " " + allowed.replace("[", "").replace("]", "") + " "
        ):
            raise Error("unknown option " + key)
        var flag = (
            key == "--stdio"
            or key == "--once"
            or key == "--quiet"
            or key == "--sample"
            or key == "--record-actions"
            or key == "--no-ema"
            or key == "--quick"
            or key == "--hints"
            or key == "--reset-optimizer"
        )
        if flag:
            if len(parts) == 2:
                raise Error(key + " takes no value")
            args.add(key, "true")
        elif len(parts) == 2:
            args.add(key, String(parts[1]))
        else:
            if i == len(words) or words[i].startswith("--"):
                raise Error("missing value for " + key)
            args.add(key, words[i])
            i += 1
            if key == "--players":
                while i < len(words) and not words[i].startswith("--"):
                    args.add(key, words[i])
                    i += 1
    return args^


def run(words: List[String]) raises -> Int:
    if (
        len(words) < 2
        or words[1] == "--help"
        or words[1] == "-h"
        or words[1] == "help"
    ):
        print(USAGE)
        print(teacher_usage())
        return 0 if len(words) > 1 else 2
    var command = words[1].copy()
    if command == "_worker" or command == "_score":
        return child_main(command == "_score")
    if command == "check-determinism":
        command = "check"
    var opts = options(command)
    if not opts:
        raise Error("unknown command " + command)
    var arg = String(" CONFIG")
    if command == "plateau":
        arg = " RUN"
    elif command == "check-gpu":
        arg = ""
    elif command != "trial":
        opts += " --set KEY=VALUE"
    if "-h" in words or "--help" in words:
        print(String("usage: alphaarena ", command, arg, " [options]\n", opts))
        return 0
    var args = parse_args(words, opts)
    if command == "check-gpu":
        return check_gpu(args)
    if len(args.pos) != 1:
        raise Error(
            String("usage: alphaarena ", command, arg, " [options]\n", opts)
        )
    if command == "plateau":
        return eval_command(command, args, Json.obj())
    var cfg = load_config(
        args.pos[0], args.all("--set-both" if command == "trial" else "--set")
    )
    if teacher_options(command):
        return teacher_command(command, args, cfg)
    if command == "schema" and args.has("--resolved"):
        write_text(args.get("--resolved"), cfg.dump())
    if command == "train":
        _ = train(cfg, args.get("--run-dir"), args.get("--resume"))
        return 0
    if command == "actor":
        return actor_command(args, cfg)
    if command == "checkpoint":
        var sim = Sim(cfg, 1)
        var net = Net(model_schema(sim.schema, cfg), cfg, "cpu")
        var metadata = net.load(
            resolve_checkpoint(args.get("--checkpoint")), False
        )
        if args.has("--reset-optimizer"):
            if not args.has("--out"):
                raise Error("--reset-optimizer requires --out")
            net.reset_optimizer()
            net.save(args.get("--out"), metadata)
        print(metadata["version"].i())
        return 0
    if (
        command == "schema"
        or command == "check"
        or command == "bench"
        or command == "serve"
    ):
        return sim_command(command, args, cfg)
    return eval_command(command, args, cfg)


def main():
    var code: Int
    try:
        var words = List[String]()
        for item in argv():
            words.append(String(item))
        code = run(words)
    except e:
        var msg = String("alphaarena: ", e, "\n")
        _ = external_call["write", Int](
            Int32(2), msg.unsafe_ptr(), msg.byte_length()
        )
        code = 1
    if code != 0:
        external_call["exit", NoneType](Int32(code))
