# Adapted from AlphaDefect (https://github.com/hmty-CHEN/AlphaDefect-Public, MIT, (c) 2026 Qiyue Chen), tools/sprt.py at 51b6ccb.
from std.math import log
from .statistics import Samples


@fieldwise_init
struct SprtResult(Copyable, Movable):
    var n: Int
    var score_a: Optional[Float64]
    var score_b: Optional[Float64]
    var wins_a: Int
    var wins_b: Int
    var a_better: Float64
    var b_better: Float64
    var d: Float64
    var diff: Float64
    var ci95: Optional[Tuple[Float64, Float64]]
    var delta: Float64
    var alpha: Float64
    var beta: Float64
    var q1: Float64
    var llr: Float64
    var bounds: Tuple[Float64, Float64]
    var verdict: String


def bounds(alpha: Float64, beta: Float64) -> Tuple[Float64, Float64]:
    return (log(beta / (1.0 - alpha)), log((1.0 - beta) / alpha))


def sprt(
    a: List[Float64],
    b: List[Float64],
    delta: Float64,
    alpha: Float64 = 0.05,
    beta: Float64 = 0.05,
    d_min: Float64 = 0.1,
    q_max: Float64 = 0.95,
) raises -> SprtResult:
    if not (0.0 < alpha < 1.0 and 0.0 < beta < 1.0 and delta > 0.0):
        raise Error("sprt: need 0 < alpha, beta < 1 and delta > 0")
    if len(a) != len(b):
        raise Error("sprt: scores must pair one to one")
    var sa = Samples()
    var sb = Samples()
    var diff = Samples()
    var wins_a = 0
    var wins_b = 0
    var x = 0.0
    var y = 0.0
    for i in range(len(a)):
        var av = a[i]
        var bv = b[i]
        var dv = av - bv
        sa.add(av)
        sb.add(bv)
        diff.add(dv)
        wins_a += Int(av >= 1.0)
        wins_b += Int(bv >= 1.0)
        x += max(0.0, dv)
        y += max(0.0, -dv)
    var d = (x + y) / Float64(max(1, len(a)))
    var q1 = min(q_max, 0.5 + delta / (2.0 * max(d_min, d)))
    var llr = x * log(q1 / 0.5) + y * log((1.0 - q1) / 0.5)
    var limits = bounds(alpha, beta)
    var verdict = String("undecided")
    if llr >= limits[1]:
        verdict = "H1"
    elif llr <= limits[0]:
        verdict = "H0"
    var ci = Optional[Tuple[Float64, Float64]]()
    if len(a) > 1:
        var h = 1.96 * diff.standard_error()
        ci = (diff.mean - h, diff.mean + h)
    var mean_a = Optional[Float64]()
    var mean_b = Optional[Float64]()
    if len(a):
        mean_a = sa.mean
        mean_b = sb.mean
    return SprtResult(
        len(a),
        mean_a,
        mean_b,
        wins_a,
        wins_b,
        x,
        y,
        d,
        diff.mean,
        ci,
        delta,
        alpha,
        beta,
        q1,
        llr,
        limits,
        verdict,
    )


def verdict_meaning(verdict: String) -> String:
    if verdict == "H1":
        return "A is better than B (accept H1)"
    if verdict == "H0":
        return "A is not better than B by delta (accept H0)"
    return "undecided"


def describe(result: SprtResult) -> String:
    return String(
        "n ",
        result.n,
        ": A ",
        result.score_a.value() if result.score_a else 0.0,
        ", B ",
        result.score_b.value() if result.score_b else 0.0,
        ", diff ",
        result.diff,
        "; LLR ",
        result.llr,
        "; ",
        verdict_meaning(result.verdict),
    )
