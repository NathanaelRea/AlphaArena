"""Blind paired fault injection with a separate post-discovery scorer."""

import argparse
import json
from pathlib import Path
from random import Random

from optimizer.store import write

from .detect import detect
from .fixtures import FAULTS, Rules


def benchmark(seed=17, replicas=3):
    rng = Random(seed)
    cases = []
    for _ in range(replicas):
        for event, fault in enumerate(FAULTS):
            move, opening, salt = (
                rng.randrange(3),
                rng.randrange(32),
                rng.getrandbits(32),
            )
            for label in ("", fault):
                cases.append((Rules(event, move, opening, label), salt))
    rng.shuffle(cases)
    records = []
    for rules, salt in cases:
        query, site = rules.blinded(salt)
        result = detect(query, salt)
        findings = result["findings"]
        match = next(
            (f for f in findings if f["site"] == site and f["kind"] == rules.fault),
            None,
        )

        def signature(response):
            return [
                {k: v for k, v in f.items() if k not in ("calls", "seconds")}
                for f in response["findings"]
            ]

        replay = detect(query, salt)
        costs = [result, replay]
        row = {
            "seed": salt,
            "truth": rules.fault or "clean",
            "site": site,
            "result": result,
            "detected": bool(match),
            "explained": bool(match and match["location"] == rules.location()),
            "reproduced": signature(result) == signature(replay),
        }
        if findings:
            fixed = rules.repair(findings[0], salt).blinded(salt)[0]
            frozen = detect(fixed, salt, result["policies"])
            adapted = detect(fixed, salt + 1000)
            costs.extend([frozen, adapted])
            row.update(
                frozen=signature(frozen),
                adapted=signature(adapted),
                fixed=not frozen["findings"],
                recurrence=bool(adapted["findings"]),
            )
        row["total"] = {k: sum(c[k] for c in costs) for k in ("calls", "seconds")}
        records.append(row)
    broken = [r for r in records if r["truth"] != "clean"]
    clean = [r for r in records if r["truth"] == "clean"]
    n = len(broken)
    return {
        "pairs": n,
        "seed": seed,
        "detected": sum(r["detected"] for r in broken) / n,
        "false_positive": sum(bool(r["result"]["findings"]) for r in clean) / n,
        "explanation_accuracy": sum(r["explained"] for r in broken) / n,
        "reproducibility": sum(r["reproduced"] for r in records) / len(records),
        "fix_success": sum(r.get("fixed", False) for r in broken) / n,
        "recurrence": sum(r.get("recurrence", False) for r in broken) / n,
        "calls": sum(r["result"]["calls"] for r in records),
        "seconds": sum(r["result"]["seconds"] for r in records),
        "including_replay_and_repairs": {
            k: sum(r["total"][k] for r in records) for k in ("calls", "seconds")
        },
        "cases": records,
    }


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--seed", type=int, default=17)
    parser.add_argument("--replicas", type=int, default=3)
    parser.add_argument("--out", type=Path, default=Path("runs/defects.json"))
    a = parser.parse_args()
    if a.replicas < 1:
        parser.error("need at least one pair per fault")
    report = benchmark(a.seed, a.replicas)
    write(a.out, report)
    print(json.dumps({k: v for k, v in report.items() if k != "cases"}, indent=2))
