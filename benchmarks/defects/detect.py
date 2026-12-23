"""Black-box probes on opaque sites. No imports from the generator or scoring code."""

import itertools
import random
import time
from collections import Counter
from statistics import fmean


def learn(matrix, seed, rounds=128):
    """Regret matching against a best-responding challenger."""
    rng = random.Random(seed)
    regret = [0.0] * len(matrix)
    visits = Counter()
    for _ in range(rounds):
        weights = [max(0, r) for r in regret]
        weights = weights if sum(weights) else [1] * len(matrix)
        action = rng.choices(range(len(matrix)), weights)[0]
        values = [sum(w * v for w, v in zip(weights, col)) for col in zip(*matrix)]
        challenger = min(range(len(values)), key=values.__getitem__)
        for i, row in enumerate(matrix):
            regret[i] += row[challenger] - matrix[action][challenger]
        visits[action] += 1
    return visits.most_common(1)[0][0]


def detect(query, seed, policies=None):
    calls = 0
    start = time.monotonic()
    findings = []
    trained = {}

    def play(*args, **kw):
        nonlocal calls
        calls += 1
        return query(*args, **kw)

    def report(name, site, location, reason, trace, **metrics):
        findings.append(
            {
                "kind": name,
                "site": site,
                "location": location,
                "reason": reason,
                "trace": trace,
                "metrics": metrics,
                "calls": calls,
                "seconds": time.monotonic() - start,
            }
        )

    for site in range(8):

        def view(deal, actions=(), site=site, **kwargs):
            return play(site, deal, actions, **kwargs)

        first = view(0)
        moves = first["legal"]
        if "bot" in first:
            a, b = view(0, private=0), view(0, private=1)
            changed = [key for key in a if a[key] != b[key]]
            if changed:
                report(
                    "privacy",
                    site,
                    None,
                    "Hidden bit changed behavior before reveal",
                    [],
                    fields=changed,
                    worlds=[a, b],
                )
            continue
        for move in moves:
            rows = [first]
            for _ in range(6):
                rows.append(view(0, [move] * len(rows)))
                if "score" in rows[-1]:
                    break
            if len(rows) == 7 and len({r["progress"] for r in rows}) == 1:
                if all(
                    b["resources"] > a["resources"] for a, b in itertools.pairwise(rows)
                ):
                    report(
                        "loop",
                        site,
                        move,
                        "Repeatable legal move increases stock without progress",
                        [move] * 2,
                        resources=[r["resources"] for r in rows],
                    )
                elif rows[-1] != first:
                    report(
                        "stall",
                        site,
                        move,
                        "Clock advances but the exit never gets closer",
                        [move] * 6,
                        progress=[r["progress"] for r in rows],
                    )
        deals = range(96)
        if "score" in view(0, [0]):
            if "terrain" in first:
                for move in moves:
                    intended = [d for d in deals if view(d)["terrain"] == move]
                    gains = [
                        view(d, [move])["score"]
                        - max(view(d, [m])["score"] for m in moves if m != move)
                        for d in intended
                    ]
                    if max(gains) <= 0:
                        report(
                            "ability",
                            site,
                            move,
                            "No benefit on any intended terrain",
                            [move],
                            deal=intended[0],
                            trials=len(gains),
                            gain=fmean(gains),
                        )
                continue
            missing = set(moves) - set(view(0, available=False)["legal"])
            if missing:
                card = missing.pop()
                # Train on another cycle of the deals. Evaluate an availability
                # intervention against the best remaining legal option.
                rates = {
                    m: fmean(view(d, [m])["score"] for d in range(96, 192))
                    for m in moves
                }
                best = max(rates, key=rates.get)
                trained[site] = best
                pick = policies.get(site, best) if policies else best
                chosen = sum(pick == card for _ in deals)
                delta = [
                    view(d, [card])["score"]
                    - max(
                        view(d, [m], available=False)["score"]
                        for m in moves
                        if m != card
                    )
                    for d in deals
                ]
                if chosen > 0.8 * len(deals) and fmean(delta) > 0.25:
                    report(
                        "card",
                        site,
                        card,
                        "Frequent pick wins more when offered",
                        [card],
                        selected=chosen,
                        offers=len(deals),
                        availability_gain=fmean(delta),
                    )
                continue
            diff = [
                view(d, [0], seat=0)["score"] - view(d, [0], seat=1)["score"]
                for d in deals
            ]
            if abs(fmean(diff)) > 0.5:
                report(
                    "seat",
                    site,
                    None,
                    "Swapping players preserves a large seat gap",
                    [0],
                    gap=fmean(diff),
                    pairs=len(diff),
                )
        elif all("score" in view(0, [a, b]) for a in moves for b in moves):
            matrix = [[view(0, [a, b])["score"] for b in moves] for a in moves]
            if all(matrix[i][i] == 0.5 for i in moves):
                policies_here = [learn(matrix, seed + i) for i in range(4)]
                trained[site] = policies_here
                selected = (
                    policies.get(site, policies_here) if policies else policies_here
                )
                move = selected[0]
                if (
                    len(set(selected)) == 1
                    and min(matrix[move]) >= 0.5
                    and max(matrix[move]) > 0.5
                ):
                    report(
                        "dominance",
                        site,
                        move,
                        "Independent policies converge and no reply wins",
                        [move],
                        choices=selected,
                        payoffs=matrix[move],
                    )
            else:
                # Independent exhaustive solver, including paths never chosen by the bot.
                values = [
                    max(
                        view(d, path)["score"]
                        for path in itertools.product(moves, repeat=2)
                    )
                    for d in deals
                ]
                if 0 < values.count(0) < len(deals) // 10:
                    dead = [d for d, v in enumerate(values) if not v]
                    report(
                        "opening",
                        site,
                        view(dead[0])["deal"],
                        "No winning path in the complete game tree",
                        [],
                        deal=dead[0],
                        losses=dead,
                        paths=len(moves) ** 2,
                    )
    return {
        "findings": findings,
        "policies": trained,
        "calls": calls,
        "seconds": time.monotonic() - start,
    }
