"""Command entry points for teachers and distillation. `main.mojo` dispatches to `teacher_command`."""
from alphaarena.data import Args, Json
from alphaarena.eval.play import Player, write_output
from alphaarena.hints import model_schema
from .contract import Teacher
from .dataset import Dataset, read_dataset, write_dataset
from .distill import clone
from .select import open_sim, collect_teacher, collect_student
from .advantage import teacher_trial, compare_selection
from .experiment import distill_compare

comptime TEACHER_COMMANDS = (
    "teacher-collect teacher-check teacher-rank teacher-select clone"
    " distill-compare"
)


def teacher_usage() -> String:
    return """teacher-collect CONFIG   Label training games with a teacher, or the student's own states
teacher-check CONFIG     Validate a demonstration file against the config and simulator
teacher-rank CONFIG      Rank teachers by paired gain, uncertainty and cost
teacher-select CONFIG    Compare label selection strategies at one label budget
clone CONFIG             Pretrain a student on demonstrations (behavior cloning)
distill-compare CONFIG   Compare PPO, cloning, hybrid and selective supervision at equal cost"""


def teacher_options(command: String) -> String:
    """Allowed options for a teacher command, or empty if `command` is not one.
    """
    if command == "teacher-collect":
        return (
            "--teacher SPEC --out FILE --games N --labels N --student PLAYER"
            " --select STRATEGY --budget N --log FILE --json FILE"
        )
    if command == "teacher-check":
        return "--data FILE --json FILE"
    if command == "teacher-rank":
        return "--student PLAYER --teacher SPEC --out DIR"
    if command == "teacher-select":
        return (
            "--student PLAYER --teacher SPEC --strategies LIST --budget N"
            " --games N --out DIR"
        )
    if command == "clone":
        return "--data FILE --run-dir DIR --checkpoint FILE --epochs N"
    if command == "distill-compare":
        return (
            "--teacher SPEC --checkpoint FILE --budget X --unit steps|seconds"
            " --arms LIST --share X --eval-games N --agreement-games N"
            " --out DIR"
        )
    return ""


def _list(text: String) -> List[String]:
    var out = List[String]()
    for part in text.split(","):
        if part.strip():
            out.append(String(part.strip()))
    return out^


def _need(args: Args, key: String) raises -> String:
    var value = args.get(key)
    if not value:
        raise Error("missing " + key)
    return value^


def teacher_command(command: String, args: Args, cfg: Json) raises -> Int:
    if command == "teacher-collect":
        var out = _need(args, "--out")
        var sim = open_sim(cfg)
        var teacher = Teacher(_need(args, "--teacher"), sim.schema, cfg)
        if not teacher.allowed(cfg):
            raise Error(
                "privileged teacher violates teacher.information = public"
            )
        var tc = cfg["teacher"]
        var data: Dataset
        if args.has("--student"):
            var student = Player(
                args.get("--student"), sim.schema, cfg, sample=True
            )
            data = collect_student(
                cfg,
                sim,
                student,
                teacher,
                args.get("--select", tc["select"].s()),
                Int(args.get("--games", String(tc["candidate_games"].i()))),
                Int(args.get("--budget", String(tc["label_budget"].i()))),
                args.get("--log", out + ".selection.jsonl"),
            )
        else:
            data = collect_teacher(
                cfg,
                sim,
                teacher,
                Int(args.get("--games", "16")),
                Int(args.get("--labels", "0")),
            )
        write_dataset(out, model_schema(sim.schema, cfg), data)
        print(String(data.labeled(), " labels written to ", out))
        if args.has("--json"):
            write_output(args.get("--json"), data.header.dump())
        return 0
    if command == "teacher-check":
        var sim = open_sim(cfg)
        var path = _need(args, "--data")
        var data = read_dataset(path, cfg, sim.schema)
        var summary = Json.obj()
        summary.set("data", Json(path))
        summary.set("records", Json(len(data.demos)))
        summary.set("labeled", Json(data.labeled()))
        summary.set("header", data.header)
        print(
            String(
                path,
                ": ",
                data.labeled(),
                " of ",
                len(data.demos),
                " records labeled, valid",
            )
        )
        if args.has("--json"):
            write_output(args.get("--json"), summary.dump())
        return 0
    if command == "teacher-rank":
        var teachers = args.all("--teacher")
        if not len(teachers):
            raise Error("teacher-rank needs at least one --teacher")
        var result = teacher_trial(
            cfg,
            _need(args, "--student"),
            teachers,
            args.get("--out", "runs/teachers"),
        )
        var ranking = result["ranking"]
        for i in range(len(ranking)):
            var row = ranking[i]
            print(
                String(
                    row["rank"].i(),
                    ". ",
                    row["teacher"].s(),
                    "  ",
                    row["status"].s(),
                    "  gain ",
                    row.path("full_game_gain.mean").f(),
                    "  ",
                    row["reason"].s(),
                )
            )
        print(String(result["decision"].s(), ": ", result["reason"].s()))
        return 0
    if command == "teacher-select":
        var result = compare_selection(
            cfg,
            _need(args, "--student"),
            _need(args, "--teacher"),
            _list(
                args.get(
                    "--strategies",
                    "uniform,uncertainty,margin,mistakes,critical",
                )
            ),
            Int(
                args.get(
                    "--budget", String(cfg.path("teacher.label_budget").i())
                )
            ),
            Int(
                args.get(
                    "--games", String(cfg.path("teacher.candidate_games").i())
                )
            ),
            args.get("--out", "runs/teacher-select"),
        )
        var rows = result["strategies"]
        for i in range(len(rows)):
            var row = rows[i]
            print(
                String(
                    row["strategy"].s(),
                    "  ",
                    row["status"].s(),
                    "  labels ",
                    row["labels"].i(),
                    "  disagreement ",
                    row["disagreement_rate"].f(),
                    "  ",
                    row["reason"].s(),
                )
            )
        return 0
    if command == "clone":
        var run_cfg = cfg.copy()
        var dc = run_cfg["distill"]
        var files = args.all("--data")
        if len(files):
            var data = Json.array()
            for f in files:
                data.push(Json(f))
            dc.set("data", data)
        if args.has("--epochs"):
            dc.set("pretrain_epochs", Json(Int(args.get("--epochs"))))
        run_cfg.set("distill", dc)
        var sim = open_sim(run_cfg)
        var summary = clone(
            run_cfg,
            sim.schema,
            _need(args, "--run-dir"),
            args.get("--checkpoint"),
        )
        print(
            String(
                "cloned ",
                summary["labels"].i(),
                " labels for ",
                summary["epochs"].i(),
                " epochs, checkpoint in ",
                summary["checkpoint"].s(),
            )
        )
        return 0
    if command == "distill-compare":
        var summary = distill_compare(
            cfg,
            _need(args, "--teacher"),
            args.get("--checkpoint"),
            args.get("--out", "runs/distill-compare"),
            args.get("--unit", "steps"),
            Float64(_need(args, "--budget")),
            _list(args.get("--arms", "ppo,clone,hybrid,selective")),
            Float64(args.get("--share", "0.5")),
            Int(args.get("--eval-games", "0")),
            Int(args.get("--agreement-games", "8")),
        )
        var arms = summary["arms"]
        for name in arms.keys():
            var arm = arms[name]
            print(
                String(
                    name,
                    "  score ",
                    arm.path("student_only.score").f(),
                    "  cost ",
                    arm.path("cost.total").f(),
                    "  agreement ",
                    arm.path("teacher_agreement.agreement").f(),
                    "  vs ppo ",
                    arm.path("vs_ppo.mean").f(),
                )
            )
        return 0
    raise Error("unknown teacher command " + command)
