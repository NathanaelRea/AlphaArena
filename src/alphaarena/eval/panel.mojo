"""The held-out opponent panel: worst shortfall against it and forgetting across evaluations."""
from alphaarena.data import Json


def seat_fair(key: String) -> Float64:
    """Fair share of a `seat S of P` group."""
    var parts = key.split(" of ")
    try:
        return 1.0 / Float64(Int(String(parts[len(parts) - 1])))
    except:
        return 0.0


def panel_exploitability(per: Json) -> Json:
    """The panel opponent, and the opponent and seat, that leave the player furthest below its fair share.
    A proxy: it bounds exploitability from below, by the best response found in the panel.
    """
    var gap = Float64(-2)
    var opponent = String()
    var seat_gap = Float64(-2)
    var seat = String()
    for name in per.keys():
        var row = per[name]
        if row["score"].kind() == "null":
            continue
        var short = row["fair_share"].f() - row["score"].f()
        if short > gap:
            gap = short
            opponent = name.copy()
        var seats = row["by_seat"]
        for key in seats.keys():
            if seats[key]["score"].kind() == "null":
                continue
            short = seat_fair(key) - seats[key]["score"].f()
            if short > seat_gap:
                seat_gap = short
                seat = String(name, " ", key)
    var out = Json.obj()
    if opponent:
        out.set("gap", Json(gap))
        out.set("opponent", Json(opponent))
    if seat:
        out.set("seat_gap", Json(seat_gap))
        out.set("seat", Json(seat))
    return out^


def panel_forgetting(earlier: List[Json], per: Json) -> Json:
    """How far the score against each panel opponent fell from the best earlier evaluation of the run."""
    var by = Json.obj()
    var worst = Float64(0)
    for name in per.keys():
        var score = per[name]["score"]
        if score.kind() == "null":
            continue
        var best = score.f()
        var version = Json()
        for record in earlier:
            var old = record["by_opponent"][name]["score"]
            if old.kind() != "null" and old.f() > best:
                best = old.f()
                version = record["version"]
        var row = Json.obj()
        row.set("drop", Json(best - score.f()))
        row.set("best", Json(best))
        row.set("best_version", version)
        by.set(name, row)
        worst = max(worst, best - score.f())
    var out = Json.obj()
    out.set("max", Json(worst))
    out.set("by_opponent", by)
    return out^
