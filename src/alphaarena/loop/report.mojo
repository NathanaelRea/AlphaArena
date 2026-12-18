from std.math import exp
from alphaarena.data import Args, Frame, Json, Rng
from alphaarena.schema import schema_hash
from alphaarena.eval.play import (
    Player,
    capability,
    default_opponent,
    players_of,
    sample_settings,
    seeds_arg,
    write_output,
)
from alphaarena.eval.background import version_name
from alphaarena.hints import LookaheadHints, add_hints, model_schema
from alphaarena.hints.lookahead import _by_types, _in_list, _has_any
from alphaarena.train.rollout import Reward
from alphaarena.sim import Sim
from .render import named_action, named_frame


def continuation(
    mut sim: Sim,
    mut model: Player,
    mut opponent: Optional[Player],
    action: Int,
    seat: Int,
    steps: Int,
) raises -> Float64:
    var next_action = action
    for _ in range(steps):
        var result = sim.step(0, next_action)
        if result.done:
            if result.status < 0:
                return 0.0
            return Float64(result.scores[seat])
        if sim.frame(0).to_play == seat or not opponent:
            next_action = model.act(sim, 0)
        else:
            next_action = opponent.value().act(sim, 0)
    return 0.0


def make_continuation(
    cfg: Json, schema: Json
) -> Tuple[Optional[LookaheadHints], Json]:
    var description = Json.obj()
    description.set("available", Json(False))
    var options = cfg.path("hints.lookahead")
    if not capability(schema, "snapshot_restore"):
        description.set(
            "why", Json("needs the simulator capability snapshot_restore")
        )
        return (None, description^)
    options.set("enabled", Json(True))
    options.set("fields", Json.array())
    options.set("entities_removed", Json.array())
    options.set("only_when", Json.array())
    options.set("max_actions", Json(0))
    options.set("game_over", Json(True))
    try:
        var engine = LookaheadHints(options, schema)
        description.set("available", Json(True))
        description.set("fallback", Json(False))
        description.set("continuation", options)
        return (engine^, description^)
    except error:
        description.set("why", Json(String(error)))
        if options["forbid_private_state"].b():
            return (None, description^)
    options.set("policy", Json("first"))
    options.set("max_steps", Json(0))
    options.set("action_types", Json.array())
    options.set("stop_after", Json.array())
    options.set(
        "others",
        Json("reference" if capability(schema, "reference_bot") else "first"),
    )
    try:
        var engine = LookaheadHints(options, schema)
        description.set("available", Json(True))
        description.set("fallback", Json(True))
        description.set("continuation", options)
        return (engine^, description^)
    except error:
        description.set("why", Json(String(error)))
        return (None, description^)


def continuation_end(
    mut sim: Sim, rules: LookaheadHints, frame: Frame, action: Int
) raises -> Tuple[Optional[Frame], Optional[Float64]]:
    var seat = frame.to_play
    var next_action = action
    var own_steps = 0
    var other_steps = 0
    var ended = _in_list(frame.action_type[action], rules.stop_after)
    var last = Optional[Frame]()
    while True:
        var result = sim.step(0, next_action)
        if result.status < 0 or result.error:
            return (None, None)
        if result.done:
            return (None, Float64(result.scores[seat]))
        var observed = sim.frame(0)
        var own = observed.to_play == seat
        if own:
            last = observed.copy()
            if ended and (
                not rules.multiplayer
                or _has_any(observed.action_type, rules.stop_after)
            ):
                break
        var mine = own and not ended
        var rule = rules.policy.copy()
        if mine:
            if own_steps >= rules.max_steps:
                break
        else:
            if rules.others == "stop" or other_steps >= rules.max_other_steps:
                break
            if rules.others != "policy":
                rule = rules.others.copy()
        if not len(observed.action_type):
            break
        if rule == "action_types":
            next_action = _by_types(observed.action_type, rules.prio)
            if next_action < 0:
                break
        elif rule == "reference":
            next_action = sim.reference(0)
            if next_action < 0 or next_action >= len(observed.action_type):
                return (None, None)
        else:
            next_action = 0
        if mine:
            own_steps += 1
            ended = _in_list(
                observed.action_type[next_action], rules.stop_after
            )
        else:
            other_steps += 1
    return (last^, None)


def potential(reward: Reward, frame: Frame) -> Float64:
    var value = 0.0
    for term in reward.fields:
        if term.delta:
            value += term.weight * term.total(frame)
    return value


def lookahead_values(
    mut sim: Sim,
    mut model: Player,
    rules: LookaheadHints,
    frame: Frame,
    reward: Reward,
    extra_fields: Int,
) raises -> List[Optional[Float64]]:
    var q = List[Optional[Float64]](length=len(frame.action_type), fill=None)
    var snapshot: Int
    try:
        snapshot = sim.snapshot(0)
    except:
        return q^
    var origin = potential(reward, frame)
    for action in range(len(frame.action_type)):
        try:
            sim.restore(0, snapshot)
            var end = continuation_end(sim, rules, frame, action)
            if end[1]:
                q[action] = (
                    reward.loss
                    + (reward.win - reward.loss) * end[1].value()
                    - origin
                )
            elif end[0]:
                var observation = end[0].value().copy()
                var value = potential(reward, observation) - origin
                var history_cols = Int(
                    model.history.enabled() and model.history.spec.repeats
                )
                var pad = extra_fields - history_cols
                if pad > 0 and len(observation.action_type):
                    var count = len(observation.action_type)
                    var width = len(observation.action_fields) // count
                    var expanded = List[Float32](
                        length=count * (width + pad), fill=0.0
                    )
                    for row in range(count):
                        for col in range(width):
                            expanded[
                                row * (width + pad) + col
                            ] = observation.action_fields[row * width + col]
                    observation.action_fields = expanded^
                # Approximation: the continuation's own moves are not in the history.
                model.history.augment(0, observation)
                var prediction = model.net.value().predict(observation)
                q[action] = Float64(prediction[1]) + value
        except:
            pass
    try:
        sim.restore(0, snapshot)
    except error:
        sim.release(snapshot)
        raise error
    sim.release(snapshot)
    return q^


def add_candidate(mut candidates: List[Json], item: Json, cap: Int):
    if cap <= 0:
        return
    var position = 0
    while (
        position < len(candidates)
        and candidates[position]["severity"].f() >= item["severity"].f()
    ):
        position += 1
    if position < cap:
        candidates.insert(position, item.copy())
        if len(candidates) > cap:
            _ = candidates.pop()


def report_command(args: Args, cfg: Json, config_path: String) raises -> Int:
    var checkpoint = args.get("--checkpoint")
    if not checkpoint:
        raise Error("report requires --checkpoint")
    var sim = Sim(cfg, 1)
    var model = Player(checkpoint, sim.schema, cfg, device=args.get("--device"))
    if not model.net:
        raise Error("report requires a model checkpoint")
    var count = Int(
        args.get("--games", String(cfg.path("loop.report_games").i()))
    )
    var top = Int(args.get("--top", String(cfg.path("loop.report_top").i())))
    var follow = Int(args.get("--follow", "3"))
    var requested_rollouts = Int(
        args.get("--rollouts", String(cfg.path("loop.report_rollouts").i()))
    )
    if count <= 0 or top < 0 or follow < 0 or requested_rollouts < 1:
        raise Error("invalid report games, top, follow, or rollouts")
    var version = model.metadata["version"].i()
    var output = args.get(
        "--out", String("runs/report-", version_name(version))
    )
    var seeds = seeds_arg(cfg, String(count), config_path)
    var candidates = List[Json]()
    var traces = String()
    var decisions = 0
    var wins = 0
    var errors = 0
    var can_snapshot = capability(sim.schema, "snapshot_restore")
    var has_reference = capability(sim.schema, "reference_bot") and can_snapshot
    var rules = make_continuation(cfg, sim.schema)
    var reward = Reward(sim.schema, cfg)
    var reward_unit = max(1e-9, abs(reward.win - reward.loss))
    var inputs = model_schema(sim.schema, cfg)
    var extra_fields = len(inputs["action_fields"]) - len(
        sim.schema["action_fields"]
    )
    var value_threshold = cfg.path("loop.value_drop").f()
    var confident_threshold = cfg.path("loop.confident_win").f()
    var lookahead_threshold = cfg.path("loop.lookahead_margin").f()
    var source_names = [
        "reference_bot",
        "lookahead",
        "value_drop",
        "confident_win",
    ]
    var per_source = Dict[String, List[Json]]()
    var flag_counts = Dict[String, Int]()
    for source in source_names:
        per_source[source] = List[Json]()
        flag_counts[source] = 0
    var multi = sim.schema.path("players.max").i(1) > 1
    var opponent = Optional[Player]()
    var name = args.get("--opponent", "default")
    if multi and name != "self":
        opponent = Player(
            default_opponent(sim.schema) if name == "default" else name,
            sim.schema,
            cfg,
        )
    var max_steps = cfg.path("eval.max_steps").i()
    for seed in seeds:
        var settings = sample_settings(cfg.path("settings.eval"), seed)
        var seat = seed % players_of(sim.schema, settings)
        sim.reset(0, seed, settings)
        model.rng = Rng(seed)
        if opponent:
            opponent.value().rng = Rng(seed ^ 0x75EA9)
        var trace = List[Json]()
        var score = 0.0
        var finished = False
        for step in range(max_steps):
            var frame = sim.frame(0)
            var own = frame.to_play == seat
            var action: Int
            # The model's input before act records this decision in its history.
            var input = frame.copy()
            if own:
                model.inputs(sim, 0, input)
            if own or not opponent:
                action = model.act(sim, 0)
            else:
                action = opponent.value().act(sim, 0)
            if own:
                decisions += 1
                var encoded = named_frame(sim.schema, frame)
                var prediction = model.net.value().predict(input)
                var value = Float64(prediction[1])
                ref logits = prediction[0]
                var largest = Float64(logits[0])
                for logit in logits:
                    largest = max(largest, Float64(logit))
                var total = 0.0
                for logit in logits:
                    total += exp(Float64(logit) - largest)
                var probabilities = Json.array()
                for logit in logits:
                    probabilities.push(
                        Json(exp(Float64(logit) - largest) / total)
                    )
                var mark = Json.obj()
                mark.set("seed", Json(seed))
                mark.set("step", Json(step))
                mark.set("state", encoded)
                if capability(sim.schema, "describe"):
                    mark.set("description", Json(sim.describe(0)))
                mark.set("action", named_action(sim.schema, frame, action))
                mark.set("value", Json(value))
                mark.set("probabilities", probabilities)
                mark.set("seat", Json(seat))
                mark.set("settings", settings)
                if rules[0]:
                    var values = lookahead_values(
                        sim,
                        model,
                        rules[0].value(),
                        frame,
                        reward,
                        extra_fields,
                    )
                    var all_values = Json.array()
                    var best = action
                    for i in range(len(values)):
                        all_values.push(
                            Json(values[i].value()) if values[i] else Json()
                        )
                        if values[i] and (
                            not values[best]
                            or values[i].value() > values[best].value()
                        ):
                            best = i
                    mark.set("lookahead_values", all_values)
                    if values[action] and best != action:
                        var best_value = values[best].value()
                        var selected_value = values[action].value()
                        mark.set(
                            "lookahead_gap",
                            Json((best_value - selected_value) / reward_unit),
                        )
                        mark.set(
                            "lookahead", named_action(sim.schema, frame, best)
                        )
                if has_reference:
                    var alternate = sim.reference(0)
                    if alternate != action:
                        var snapshot = sim.snapshot(0)
                        var model_rng = model.rng.copy()
                        var opponent_rng = Rng(0)
                        if opponent:
                            opponent_rng = opponent.value().rng.copy()
                        var alternative_score = 0.0
                        var chosen_score = 0.0
                        var rollouts = (
                            requested_rollouts if not model.greedy
                            or (
                                opponent
                                and (
                                    opponent.value().name == "random"
                                    or not opponent.value().greedy
                                )
                            ) else 1
                        )
                        for roll in range(rollouts):
                            var rollout_seed = seed ^ step ^ (roll * 0x75EA9)
                            for branch in range(2):
                                sim.restore(0, snapshot)
                                model.rng = Rng(rollout_seed)
                                if opponent:
                                    opponent.value().rng = Rng(
                                        rollout_seed ^ 0x75EA9
                                    )
                                var result = continuation(
                                    sim,
                                    model,
                                    opponent,
                                    action if branch == 0 else alternate,
                                    seat,
                                    max_steps - step,
                                )
                                if branch == 0:
                                    chosen_score += result
                                else:
                                    alternative_score += result
                        sim.restore(0, snapshot)
                        sim.release(snapshot)
                        model.rng = model_rng^
                        if opponent:
                            opponent.value().rng = opponent_rng^
                        var regret = (
                            alternative_score - chosen_score
                        ) / Float64(rollouts)
                        if regret > 0.0:
                            mark.set(
                                "reference",
                                named_action(sim.schema, frame, alternate),
                            )
                            mark.set("reference_regret", Json(regret))
                trace.append(mark^)
            var result = sim.step(0, action)
            if result.done:
                if result.status >= 0:
                    finished = True
                    score = Float64(result.scores[seat])
                break
        wins += Int(score >= 1.0)
        errors += Int(not finished)
        var confident_turn = -1
        var highest_drop = -1e30
        var peak = -1e30
        if finished and score <= 0.0:
            for j in range(len(trace)):
                var estimate = trace[j]["value"].f()
                peak = max(peak, estimate)
                if peak < confident_threshold:
                    continue
                var follow_value = (
                    trace[j + 1]["value"].f() if j + 1 < len(trace) else 0.0
                )
                if estimate - follow_value > highest_drop:
                    highest_drop = estimate - follow_value
                    confident_turn = j
        for j in range(len(trace)):
            var item = trace[j].copy()
            item.set("score", Json(score))
            item.set("finished", Json(finished))
            traces += String(item.dump(), "\n")
            var next_moves = Json.array()
            for k in range(j + 1, min(len(trace), j + 1 + follow)):
                next_moves.push(trace[k]["action"])
            item.set("follow", next_moves)
            var next_value = score
            if j + 1 < len(trace):
                next_value = trace[j + 1]["value"].f()
            item.set("next_value", Json(next_value))
            for source in source_names:
                var severity = 0.0
                if source == "reference_bot":
                    severity = item["reference_regret"].f()
                elif source == "lookahead":
                    var gap = item["lookahead_gap"].f()
                    if gap > lookahead_threshold:
                        severity = gap
                elif source == "value_drop" and finished:
                    var drop = item["value"].f() - next_value
                    if drop > value_threshold:
                        severity = drop
                elif source == "confident_win" and j == confident_turn:
                    severity = peak
                if severity > 0.0:
                    item.set("source", Json(source))
                    item.set("severity", Json(severity))
                    item.set("rank_score", Json(severity))
                    flag_counts[source] = flag_counts[source] + 1
                    add_candidate(per_source[source], item, max(1, top))
    var sources = Json.obj()
    var other_items = List[Json]()
    for source in source_names:
        var meta = Json.obj()
        var available = True
        if source == "lookahead":
            meta = rules[1].copy()
            available = meta["available"].b()
        elif source == "reference_bot":
            available = has_reference
        meta.set("available", Json(available))
        meta.set("flagged", Json(flag_counts[source]))
        ref ranked = per_source[source]
        if len(ranked) and top > 0:
            candidates.append(ranked[0].copy())
            for i in range(1, len(ranked)):
                add_candidate(other_items, ranked[i], top)
        sources.set(source, meta)
    for item in other_items:
        if len(candidates) >= top:
            break
        candidates.append(item.copy())
    var doc = Json.obj()
    var games = Json.obj()
    games.set("count", Json(len(seeds)))
    games.set("decisions", Json(decisions))
    games.set("wins", Json(wins))
    games.set("errors", Json(errors))
    doc.set("game", sim.schema["game"])
    doc.set("schema_hash", Json(schema_hash(sim.schema)))
    doc.set("checkpoint", Json(checkpoint))
    doc.set("version", Json(version))
    doc.set("games", games)
    var items = Json.array()
    var markdown = String(
        "# Policy mistake report\n\n",
        len(seeds),
        " games, ",
        decisions,
        " decisions, ",
        wins,
        " wins.\n",
    )
    for item in candidates:
        items.push(item)
        markdown += String(
            "\n## Seed ",
            item["seed"].i(),
            ", decision ",
            item["step"].i(),
            "\n\n",
            item["source"].s(),
            " (",
            item["severity"].f(),
            ").\n\nPlayed ",
            item["action"]["text"].s(),
            ".\n",
        )
        if item.has("reference"):
            markdown += String(
                "\nReference alternative ", item["reference"]["text"].s(), ".\n"
            )
        if item.has("lookahead"):
            markdown += String(
                "\nLookahead alternative ", item["lookahead"]["text"].s(), ".\n"
            )
        var next_actions = item["follow"]
        if len(next_actions):
            markdown += "\nLater decisions\n"
            for i in range(len(next_actions)):
                markdown += String("\n- ", next_actions[i]["text"].s())
            markdown += "\n"
        var description = item["description"].s()
        if not description:
            var entities = item.path("state.entities")
            for kind in entities.keys():
                var rows = entities[kind]
                for i in range(len(rows)):
                    description += String(
                        rows[i]["label"].s(),
                        " ",
                        rows[i]["fields"].dump(),
                        "\n",
                    )
        if description:
            markdown += String("\n```text\n", description, "\n```\n")
    doc.set("items", items)
    doc.set("sources", sources)
    doc.set(
        "files",
        Json.parse(
            '{"json":"report.json","text":"report.md","decisions":"decisions.jsonl"}'
        ),
    )
    write_output(String(output, "/report.json"), doc.dump())
    write_output(String(output, "/report.md"), markdown)
    write_output(String(output, "/decisions.jsonl"), traces)
    print(String("Report written to ", output))
    return 0
