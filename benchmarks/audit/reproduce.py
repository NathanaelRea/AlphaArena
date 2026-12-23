"""Verify both recorded continuations using only simulator commands and legal indices."""

import argparse
from pathlib import Path

from optimizer.discovery import SimulatorClient, _canonical_schema_hash
from optimizer.runner import BINARY
from optimizer.store import read

from . import serve
from .branches import public_view, simulator_identity


def verify(report, config, binary=BINARY, *, overrides=()):
    options = [s for s in overrides if s.startswith("simulator.")]
    if (
        "identity" in report
        and simulator_identity(config, options) != report["identity"]
    ):
        raise ValueError("configuration or simulator changed")
    checks = 0
    with SimulatorClient(serve(binary, config, overrides)) as client:
        schema = client.schema()
        if (
            schema["game"] != report["game"]
            or _canonical_schema_hash(schema) != report["schema_hash"]
        ):
            raise ValueError("trace simulator changed")
        client.new(1)
        for trace in report["traces"]:
            step = trace["step"]
            if step != len(trace["prefix"]) or trace["action"] == trace["alternative"]:
                raise ValueError("invalid branch point")
            for key, choice in (
                ("baseline", "action"),
                ("counterfactual", "alternative"),
            ):
                row = trace[key]
                moves = row["actions"]
                if (
                    len(moves) != row["steps"]
                    or len(moves) > report["max_steps"]
                    or moves[: step + 1] != trace["prefix"] + [trace[choice]]
                ):
                    raise ValueError("invalid prefix or decision count")
                client.reset_many([0], [trace["seed"]], trace["settings"])
                for i, action in enumerate(moves):
                    frame = client.encode_frames([0])[0]
                    if i == step and (
                        frame.to_play != trace["seat"]
                        or public_view(frame, client.layout) != trace["information"]
                    ):
                        raise ValueError("available information changed")
                    if type(action) is not int or not 0 <= action < frame.n_actions:
                        raise ValueError("illegal replay action")
                    outcome = client.step_many([0], [action])[0]
                    if outcome["status"] or outcome["done"] != (
                        i + 1 == len(moves) and not row["error"]
                    ):
                        raise ValueError("termination changed")
                if row["error"]:
                    if (
                        row["error"] != f"cut off after {report['max_steps']} steps"
                        or len(moves) != report["max_steps"]
                        or row["scores"]
                        or row["score"]
                        or row["scalars"]
                    ):
                        raise ValueError("invalid cutoff")
                else:
                    hero = trace["seat"]
                    fields = dict(
                        zip(
                            client.layout["scalar_names"],
                            outcome["scalars"][hero],
                            strict=True,
                        )
                    )
                    if (
                        outcome["scores"][: trace["players"]] != row["scores"]
                        or outcome["scores"][hero] != row["score"]
                        or row["scalars"] != fields
                    ):
                        raise ValueError("recorded result changed")
                checks += 1
    if not checks:
        raise ValueError("empty trace collection")
    return checks


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("traces", type=Path)
    parser.add_argument("config", type=Path)
    parser.add_argument("--set", action="append", default=[])
    args = parser.parse_args()
    print(
        verify(read(args.traces), args.config, overrides=args.set),
        "continuations reproduced",
    )
