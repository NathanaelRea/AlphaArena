"""Statistical validation of a candidate against a control, and ranking of validated options.

Standard library only (Python 3.11+). The contract is in docs/validation.md.
"""

import math

CONFIDENCE = 0.95
OBJECTIVES = ("win-rate", "training-efficiency", "single-pass", "strongest")
DECISIONS = ("baseline", "improved", "regressed", "inconclusive")

# Costs that join the score on the Pareto frontier, per objective. All are minimized.
AXES = {
    "win-rate": (),
    "training-efficiency": ("wall_s",),
    "single-pass": ("latency_ms", "peak_mb"),
    "strongest": ("latency_ms", "peak_mb"),
}


def opening_scores(game, seeds, scores):
    """Collapse two seat rotations of the same starting position before inference."""
    if game not in ("chess", "skirmish"):
        return scores
    values = dict(zip(seeds, scores, strict=True))
    if len(values) != len(seeds) or len(values) < 4 or any(seed ^ 1 not in values for seed in seeds):
        raise ValueError("need at least two complete opening pairs per validation panel")
    return [(values[s] + values[s + 1]) / 2 for s in sorted(values) if s % 2 == 0]


def paired(control: list[list[float]], candidate: list[list[float]], minimum: float, looks: int = 1) -> dict:
    """Decide whether `candidate` beats `control` by at least `minimum`.

    Both are [training seed][deal]: the same training seeds in the same order, and the same deals in
    the same order for every seed. `looks` is how many times this comparison is examined in total.
    """
    if not _number(minimum) or minimum < 0:
        raise ValueError("minimum must be a finite number >= 0")
    if isinstance(looks, bool) or not isinstance(looks, int) or looks < 1:
        raise ValueError("looks must be an integer >= 1")
    replicas = len(control)
    if replicas == 0 or len(candidate) != replicas:
        raise ValueError("control and candidate need the same training seeds, at least one")
    deals = len(control[0])
    if deals == 0:
        raise ValueError("every training seed needs at least one deal")
    delta = []
    for a, b in zip(control, candidate):
        if len(a) != deals or len(b) != deals:
            raise ValueError("every training seed needs the same deals for control and candidate")
        if not all(_number(x) for x in a) or not all(_number(x) for x in b):
            raise ValueError("scores must be finite numbers")
        delta.append([y - x for x, y in zip(a, b)])
    if replicas == 1 and deals == 1:
        raise ValueError("one training seed and one deal give no estimate of uncertainty")

    mean = math.fsum(map(math.fsum, delta)) / (replicas * deals)
    # Seeds and deals are crossed, so the variance of the mean has a part from each, less the
    # cell-level part they both contain. Never below the seed part alone or the deal part alone.
    seed_part = _variance([math.fsum(row) / deals for row in delta]) / replicas
    deal_part = _variance([math.fsum(column) / replicas for column in zip(*delta)]) / deals
    cell_part = _variance([x for row in delta for x in row]) / (replicas * deals)
    variance = max(seed_part + deal_part - cell_part, seed_part, deal_part)
    # Degrees of freedom: the seed part rests on `replicas - 1`, the remainder on `deals - 1`.
    rest = variance - seed_part
    pieces = 0.0
    if seed_part > 0:
        pieces += seed_part**2 / (replicas - 1)
    if rest > 0:
        pieces += rest**2 / (deals - 1)
    freedom = variance**2 / pieces if pieces > 0 else float(max(replicas, deals) - 1)

    confidence = 1 - (1 - CONFIDENCE) / looks
    error = math.sqrt(variance)
    half = _t_quantile((1 + confidence) / 2, freedom) * error if error > 0 else 0.0
    lower, upper = mean - half, mean + half
    if lower > 0 and mean >= minimum:
        decision = "improved"
    elif upper < 0 and mean <= -minimum:
        decision = "regressed"
    else:
        decision = "inconclusive"
    return {
        "decision": decision,
        "delta": mean,
        "interval": [lower, upper],
        "minimum": minimum,
        "confidence": confidence,
        "looks": looks,
        "standard_error": error,
        "freedom": freedom,
        "replicas": replicas,
        "deals": deals,
        # One training seed says nothing about other training runs of the same recipe.
        "scope": "recipe" if replicas > 1 else "checkpoint",
    }


def rank(options: list[dict], objective: str, inference_ms: float | None, memory_mb: int | None, device: str) -> dict:
    """Apply the constraints, then return the winner, the Pareto frontier and why the rest were rejected."""
    if objective not in OBJECTIVES:
        raise ValueError(f"objective must be one of {', '.join(OBJECTIVES)}")
    for limit, label in ((inference_ms, "inference_ms"), (memory_mb, "memory_mb")):
        if limit is not None and (not _number(limit) or limit <= 0):
            raise ValueError(f"{label} must be a positive number or None")
    names = [option.get("name") for option in options]
    if any(not isinstance(name, str) or not name for name in names) or len(set(names)) != len(names):
        raise ValueError("every option needs a unique name")

    axes = AXES[objective]
    baseline = next((o for o in options if o.get("decision") == "baseline" and _number(o.get("score"))), None)
    reference = baseline if baseline is not None else (options[0] if options else None)
    batch = reference.get("batch") if reference is not None else None

    rejected: dict[str, str] = {}
    kept = []
    for option in options:
        reason = _constraint(option, objective, axes, inference_ms, memory_mb, device, batch, reference)
        if reason:
            rejected[option["name"]] = reason
            continue
        # A gain that was not confirmed counts as no gain: the option stands at the baseline's score.
        score = option["score"]
        if option["decision"] == "inconclusive" and baseline is not None:
            score = baseline["score"]
        kept.append((option, (score, *(-option[axis] for axis in axes))))

    frontier = []
    for option, point in kept:
        better = next((o["name"] for o, p in kept if p != point
                       and (option["decision"] == "inconclusive" or o["decision"] != "inconclusive")
                       and all(x >= y for x, y in zip(p, point))), None)
        if better is None:
            frontier.append(option)
        else:
            rejected[option["name"]] = f"dominated by {better}"

    # Only a confirmed option can win: the baseline, or one shown to beat it.
    confirmed = [o for o in frontier if o["decision"] in ("baseline", "improved")]
    if objective == "training-efficiency":
        key = lambda o: (-o["wall_s"], o["score"])
    else:
        key = lambda o: (o["score"], *(-o[axis] for axis in axes))
    winner = None
    if confirmed:
        best = max(map(key, confirmed))
        tied = [o for o in confirmed if key(o) == best]
        if len(tied) > 1:  # the baseline keeps its place in a tie; otherwise nothing separates them
            tied = [o for o in tied if o["decision"] == "baseline"]
        winner = tied[0]["name"] if len(tied) == 1 else None
    return {"winner": winner, "frontier": [o["name"] for o in frontier], "rejected": rejected}


def _constraint(option, objective, axes, inference_ms, memory_mb, device, batch, reference) -> str | None:
    """The first reason this option may not be ranked, or None."""
    score, decision = option.get("score"), option.get("decision")
    if not _number(score):
        return "missing score"
    if decision not in DECISIONS:
        return "missing decision" if decision is None else f"unknown decision {decision!r}"
    if decision == "regressed":
        return "regressed against the baseline"
    for field in ("checkpoint", "recipe"):
        if not option.get(field):
            return f"missing {field}"
    if option.get("device") != device:
        found = option.get("device")
        return "missing device" if found is None else f"measured on {found}, not {device}"
    found = option.get("batch")
    if isinstance(found, bool) or not isinstance(found, int) or found < 1:
        return "missing batch"
    if found != batch:
        return f"measured at batch {found}, not {batch} as {reference['name']}"
    needed = list(axes)
    if inference_ms is not None:
        needed.append("p95_ms")
    if memory_mb is not None:
        needed.append("peak_mb")
    for field in needed:
        value = option.get(field)
        if not _number(value) or value < 0:
            return f"missing {field}"
    if objective == "single-pass":
        search, assistance = option.get("search"), option.get("assistance")
        if not isinstance(search, bool):
            return "missing search"
        if search:
            return "uses search, not a single pass"
        if not isinstance(assistance, dict):
            return "missing assistance"
        active = sorted(str(k) for k, v in assistance.items() if v and k in ("search", "lookahead", "online_teacher"))
        if active:
            return f"uses assistance ({', '.join(active)}), not a single pass"
    if inference_ms is not None and option["p95_ms"] > inference_ms:
        return f"p95 latency {option['p95_ms']:g} ms is over the {inference_ms:g} ms limit"
    if memory_mb is not None and option["peak_mb"] > memory_mb:
        return f"peak memory {option['peak_mb']:g} MB is over the {memory_mb:g} MB limit"
    return None


def _number(x) -> bool:
    return isinstance(x, (int, float)) and not isinstance(x, bool) and math.isfinite(x)


def _variance(xs: list[float]) -> float:
    """Sample variance; 0 for a single value."""
    if len(xs) < 2:
        return 0.0
    mean = math.fsum(xs) / len(xs)
    return math.fsum((x - mean) ** 2 for x in xs) / (len(xs) - 1)


def _t_quantile(p: float, freedom: float) -> float:
    """The value Student's t with `freedom` degrees stays below with probability p (p > 0.5)."""
    low, high = 0.0, 1.0
    while _t_cdf(high, freedom) < p:
        low, high = high, high * 2
    for _ in range(200):
        middle = (low + high) / 2
        if middle in (low, high):
            break
        if _t_cdf(middle, freedom) < p:
            low = middle
        else:
            high = middle
    return high


def _t_cdf(t: float, freedom: float) -> float:
    """P(T <= t) for t >= 0."""
    return 1 - 0.5 * _beta(freedom / (freedom + t * t), freedom / 2, 0.5)


def _beta(x: float, a: float, b: float) -> float:
    """Regularized incomplete beta function, by its continued fraction (modified Lentz)."""
    if x <= 0:
        return 0.0
    if x >= 1:
        return 1.0
    if x > (a + 1) / (a + b + 2):
        return 1 - _beta(1 - x, b, a)
    front = math.exp(math.lgamma(a + b) - math.lgamma(a) - math.lgamma(b) + a * math.log(x) + b * math.log1p(-x)) / a
    tiny = 1e-300
    c, d = 1.0, 1 - (a + b) * x / (a + 1)
    d = 1 / (d if abs(d) > tiny else tiny)
    result = d
    for m in range(1, 10000):
        for numerator in (
            m * (b - m) * x / ((a + 2 * m - 1) * (a + 2 * m)),
            -(a + m) * (a + b + m) * x / ((a + 2 * m) * (a + 2 * m + 1)),
        ):
            d = 1 + numerator * d
            d = 1 / (d if abs(d) > tiny else tiny)
            c = 1 + numerator / c
            c = c if abs(c) > tiny else tiny
            result *= d * c
        if abs(d * c - 1) < 1e-15:
            break
    return front * result
