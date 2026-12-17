from alphaarena.data import (
    Args,
    Json,
    append_text,
    read_text,
    exists,
    now,
    mkdir,
)
from alphaarena.config import load_config, override_config
from alphaarena.train import train
from alphaarena.sim import Sim
from alphaarena.eval.play import (
    Player,
    seeds_arg,
    write_output,
    parent_dir,
    check_non_test_seeds,
)
from alphaarena.eval.compare import compare, config_diff
from alphaarena.eval.background import atomic_text, version_name
from alphaarena.eval.sweep import dump_toml


def decide(summary: Json) -> Tuple[String, String]:
    var result = summary["result"]
    var detail = String(
        "Proposal ",
        result["score_a"].f(),
        ", baseline ",
        result["score_b"].f(),
        " across ",
        result["n"].i(),
        " paired games. LLR ",
        result["llr"].f(),
        ".",
    )
    if summary["verdict"].s() == "H1":
        return (
            "keep",
            String(
                "The paired test supports the proposal at delta ",
                summary.path("sprt.delta").f(),
                ". ",
                detail,
            ),
        )
    if summary["verdict"].s() == "H0":
        return (
            "reject",
            String(
                "The paired test accepts H0 at delta ",
                summary.path("sprt.delta").f(),
                ". ",
                detail,
            ),
        )
    return (
        "undecided",
        String(
            "The paired test reached ", summary["stopped"].s(), ". ", detail
        ),
    )


def config_patch(base: Json, proposal: Json) -> Json:
    var patch = Json.obj()
    for key in proposal.keys():
        if key == "_config_path":
            continue
        var a = base[key]
        var b = proposal[key]
        if a.dump() == b.dump():
            continue
        patch.set(
            key,
            config_patch(a, b) if a.kind() == "object"
            and b.kind() == "object" else b.copy(),
        )
    return patch^


def trial_command(
    args: Args, baseline: Json, config_path: String
) raises -> Int:
    var name = args.get("--name")
    var checkpoint = args.get("--checkpoint")
    if not name or not checkpoint:
        raise Error("trial requires --name and --checkpoint")
    for character in name.as_bytes():
        var byte = Int(character)
        if not (
            (48 <= byte <= 57)
            or (65 <= byte <= 90)
            or (97 <= byte <= 122)
            or byte == 45
            or byte == 46
            or byte == 95
        ):
            raise Error(
                "trial name may contain letters, digits, underscores, hyphens,"
                " and periods"
            )
    if name == "." or name == "..":
        raise Error("invalid trial name")
    var proposal_path = args.get("--config-with")
    var changes = args.all("--set")
    if not proposal_path and not len(changes):
        raise Error("trial requires --set or --config-with")
    var proposal = override_config(
        load_config(
            proposal_path, args.all("--set-both")
        ) if proposal_path else baseline.copy(),
        changes,
    )
    var diff = config_diff(baseline, proposal)
    if not len(diff):
        raise Error("the proposal does not change the config")
    var updates = Int(
        args.get("--updates", String(baseline.path("loop.trial_updates").i()))
    )
    if updates < 1:
        raise Error("a trial needs at least one update per branch")
    var directory = args.get("--out", String("runs/trials/", name))
    var state_path = String(directory, "/trial.json")
    var state = Json.obj()
    var identity = Json.obj()
    identity.set("name", Json(name))
    identity.set("config", Json(config_path))
    identity.set("config_with", Json(proposal_path))
    identity.set("checkpoint", Json(checkpoint))
    identity.set("updates", Json(updates))
    identity.set("config_diff", diff)
    if exists(state_path):
        state = Json.parse(read_text(state_path))
        if state["identity"].dump() != identity.dump():
            raise Error("trial directory contains a different trial")
        if state.has("decision"):
            print(String(state["decision"].s(), ": ", state["reason"].s()))
            return 0
    else:
        state.set("identity", identity)
        state.set("name", Json(name))
        state.set("created", Json(now()))
    var sim_a = Sim(proposal, 1)
    var sim_b = Sim(baseline, 1)
    var starter_a = Player(checkpoint, sim_a.schema, proposal, raw=True)
    var starter_b = Player(checkpoint, sim_b.schema, baseline, raw=True)
    if not starter_a.net or not starter_b.net:
        raise Error("trial requires a model checkpoint")
    var layout_a = List[String]()
    for parameter in starter_a.net.value().params:
        layout_a.append(String(parameter.name, ":", len(parameter.value)))
    var layout_b = List[String]()
    for parameter in starter_b.net.value().params:
        layout_b.append(String(parameter.name, ":", len(parameter.value)))
    var start_weights = starter_b.checkpoint.copy()
    if layout_a != layout_b:
        start_weights = String(directory, "/start.aa")
        if not exists(start_weights):
            mkdir(directory)
            ref net = starter_b.net.value()
            net.step_count = 0
            for i in range(len(net.params)):
                for j in range(len(net.params[i].first)):
                    net.params[i].first[j] = 0.0
                    net.params[i].second[j] = 0.0
            net.save(start_weights, starter_b.metadata)
        state.set("optimizer", Json("reset in both branches"))
    else:
        state.set("optimizer", Json("kept"))
    state.set("start", Json(start_weights))
    var version = starter_a.metadata["version"].i()
    var target = version + updates
    var controls: List[String] = [
        String("train.total_updates=", target),
        String("train.time_limit_minutes=0.0"),
        String("eval.background=false"),
    ]
    state.set("version_start", Json(version))
    state.set("version_target", Json(target))
    state.set("status", Json("training"))
    atomic_text(state_path, state.dump())
    var branches = Json.obj()
    for branch in ["proposal", "baseline"]:
        var cfg = proposal.copy() if branch == "proposal" else baseline.copy()
        var run = String(directory, "/", branch)
        var latest = String(run, "/checkpoints/latest.aa")
        var final_path = String(
            run, "/checkpoints/", version_name(target), ".aa"
        )
        if not exists(final_path):
            _ = train(
                override_config(cfg, controls),
                run,
                latest if exists(latest) else start_weights,
            )
            if not exists(final_path):
                raise Error(
                    String(branch, " training ended before version ", target)
                )
        var info = Json.obj()
        info.set("run_dir", Json(run))
        info.set("checkpoint", Json(final_path))
        branches.set(branch, info)
        state.set("branches", branches)
        atomic_text(state_path, state.dump())
    state.set("status", Json("comparing"))
    atomic_text(state_path, state.dump())
    var seeds = seeds_arg(
        proposal, "held-out", proposal_path if proposal_path else config_path
    )
    check_non_test_seeds(baseline, seeds)
    var summary = compare(
        proposal,
        branches.path("proposal.checkpoint").s(),
        baseline,
        branches.path("baseline.checkpoint").s(),
        seeds,
        proposal.path("settings.eval"),
        "",
        -1,
        String(directory, "/compare"),
        0,
    )
    var decision = decide(summary)
    state.set("comparison", summary)
    state.set("id", Json(String(name, "-", Int(state["created"].f()))))
    state.set("out", Json(directory))
    state.set("game", summary["game"])
    state.set("status", Json("decided"))
    state.set("decision", Json(decision[0]))
    state.set("reason", Json(decision[1]))
    state.set("decided", Json(now()))
    var approval = Json.obj()
    approval.set("needed", Json(decision[0] == "keep"))
    if decision[0] == "keep":
        var patch = String(directory, "/patch.toml")
        write_output(patch, dump_toml(config_patch(baseline, proposal)))
        approval.set("patch", Json(patch))
        approval.set("status", Json("pending"))
    state.set("approval", approval)
    var note = String(
        "## ", name, "\n\nDecision: ", decision[0], "\n\n", decision[1], "\n"
    )
    write_output(String(directory, "/decision.md"), note)
    var improvement_log = baseline.path("loop.log").s()
    if improvement_log:
        mkdir(parent_dir(improvement_log))
        append_text(improvement_log, String(state.dump(), "\n"))
        var markdown = improvement_log
        if markdown.endswith(".jsonl"):
            var companion = String(
                markdown[byte = : markdown.byte_length() - 6], ".md"
            )
            markdown = companion^
        else:
            markdown += ".md"
        append_text(markdown, String("\n", note))
        state.set("log", Json(improvement_log))
        state.set("logged", Json(True))
    atomic_text(state_path, state.dump())
    print(String(decision[0], ": ", decision[1]))
    return 0
