from std.math import sqrt, round
from alphaarena.data import Json, read_text
from alphaarena.eval.statistics import wilson
from alphaarena.eval.play import interval


def read_eval_log(run_dir: String) -> List[Json]:
    var rows = List[Json]()
    try:
        var text = read_text(String(run_dir, "/eval.jsonl"))
        for line in text.split("\n"):
            try:
                var row = Json.parse(String(line))
                if row.kind() == "object":
                    rows.append(row^)
            except:
                pass
    except:
        pass
    return rows^


def comparable(records: List[Json]) raises -> List[Json]:
    var last = Json()
    var by_version = Dict[Int, Json]()
    var versions = List[Int]()
    for i in range(len(records) - 1, -1, -1):
        if (
            records[i]["version"].kind() != "null"
            and records[i]["score"].kind() != "null"
        ):
            last = records[i].copy()
            break
    if last.kind() == "null":
        return List[Json]()
    for row in records:
        if row["version"].kind() == "null" or row["score"].kind() == "null":
            continue
        if (
            row["games"].dump() != last["games"].dump()
            or row["seeds"].dump() != last["seeds"].dump()
            or row["opponent"].dump() != last["opponent"].dump()
        ):
            continue
        var version = row["version"].i()
        if version not in by_version:
            versions.append(version)
        by_version[version] = row.copy()
    for i in range(1, len(versions)):
        var j = i
        while j > 0 and versions[j - 1] > versions[j]:
            var value = versions[j - 1]
            versions[j - 1] = versions[j]
            versions[j] = value
            j -= 1
    var result = List[Json]()
    for version in versions:
        result.append(by_version[version].copy())
    return result^


def uncertainty(row: Json) -> Float64:
    var ci = row["score_ci95"]
    if (
        len(ci) == 2
        and ci[0].kind() != "null"
        and ci[1].kind() != "null"
        and ci[1].f() > ci[0].f()
    ):
        return (ci[1].f() - ci[0].f()) / 3.92
    var games = row["games"].i()
    if games <= 0:
        return Float64(1.0) / Float64(0.0)
    var estimate = wilson(Int(round(row["score"].f() * Float64(games))), games)
    return (estimate[1] - estimate[0]) / 3.92


def summarize_window(records: List[Json]) -> Json:
    var n = Float64(len(records))
    var total = 0.0
    var squares = 0.0
    for row in records:
        total += row["score"].f()
        var se = uncertainty(row)
        squares += se * se
    var mean = total / n
    var se = sqrt(squares) / n
    var result = Json.obj()
    var versions = Json.array()
    versions.push(records[0]["version"])
    versions.push(records[len(records) - 1]["version"])
    result.set("versions", versions)
    result.set("evaluations", Json(len(records)))
    result.set("mean", Json(mean))
    result.set("se", Json(se))
    result.set("ci95", interval(mean - 1.96 * se, mean + 1.96 * se))
    return result^


def detect(records: List[Json], margin: Float64, window: Int) raises -> Json:
    if window < 1:
        raise Error("plateau_window must be at least 1")
    var rows = comparable(records)
    var out = Json.obj()
    out.set("status", Json("insufficient"))
    out.set("plateau", Json(False))
    out.set("margin", Json(margin))
    out.set("window", Json(window))
    out.set("metric", Json("score"))
    out.set("evaluations", Json(len(rows)))
    out.set("version", Json())
    out.set("recent", Json())
    out.set("previous", Json())
    out.set("improvement", Json())
    var ci = Json.array()
    ci.push(Json())
    ci.push(Json())
    out.set("improvement_ci95", ci)
    out.set("declining", Json(False))
    out.set("best", Json())
    if not len(rows):
        out.set("reason", Json("no evaluations"))
        return out^
    var version = rows[len(rows) - 1]["version"].i()
    var best = Json.obj()
    var previous = List[Json]()
    var recent = List[Json]()
    for row in rows:
        var v = row["version"].i()
        var score = row["score"].f()
        if score >= best["score"].f(-1.0):
            best.set("version", Json(v))
            best.set("score", Json(score))
            best.set("score_ci95", row["score_ci95"])
        if version - window < v:
            recent.append(row.copy())
        elif version - 2 * window < v:
            previous.append(row.copy())
    out.set("version", Json(version))
    out.set("best", best)
    var latest = summarize_window(recent)
    out.set("recent", latest.copy())
    if not len(previous):
        out.set(
            "reason",
            Json(
                String(
                    "no evaluation in the ",
                    window,
                    " updates before the recent window",
                )
            ),
        )
        return out^
    var prior = summarize_window(previous)
    var improvement = latest["mean"].f() - prior["mean"].f()
    var se_a = latest["se"].f()
    var se_b = prior["se"].f()
    var h = 1.96 * sqrt(se_a * se_a + se_b * se_b)
    var lo = improvement - h
    var hi = improvement + h
    var status = String("unclear")
    var reason = String("the improvement interval contains the margin ", margin)
    if hi < margin:
        status = "plateau"
        reason = String(
            "the improvement is below the margin ",
            margin,
            " with 95% confidence",
        )
    elif lo > margin:
        status = "improving"
        reason = String(
            "the improvement is above the margin ",
            margin,
            " with 95% confidence",
        )
    out.set("status", Json(status))
    out.set("reason", Json(reason))
    out.set("plateau", Json(status == "plateau"))
    out.set("previous", prior)
    out.set("improvement", Json(improvement))
    out.set("improvement_ci95", interval(lo, hi))
    out.set("declining", Json(hi < 0.0))
    return out^


def analyze(records: List[Json], margin: Float64, window: Int) raises -> Json:
    var rows = comparable(records)
    var result = detect(rows, margin, window)
    var statuses = List[Json]()
    var since = Json()
    var following_plateau = True
    for i in range(len(rows) - 1, -1, -1):
        if len(statuses) >= 100 and not following_plateau:
            break
        var state = result.copy() if i == len(rows) - 1 else detect(
            List[Json](rows[: i + 1]), margin, window
        )
        var status = state["status"]
        if following_plateau:
            if status.s() == "plateau":
                since = rows[i]["version"]
            else:
                following_plateau = False
        if len(statuses) < 100:
            var point = Json.obj()
            point.set("version", rows[i]["version"])
            point.set("status", status)
            statuses.append(point^)
    var history = Json.array()
    for i in range(len(statuses) - 1, -1, -1):
        history.push(statuses[i])
    result.set("history", history)
    result.set("since", since)
    return result^
