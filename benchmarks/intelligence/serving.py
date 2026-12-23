"""Local vectorized evaluation for several concurrent policy jobs on matched games."""

import random
import time

from optimizer.discovery import SimulatorClient, _players_for_settings, _sample_settings

from .model import batch, encode


def evaluate_jobs(task, models, seeds, binary, width=32):
    if not seeds or not models or width < 1:
        raise ValueError("batch needs jobs and games")
    started = time.monotonic()
    jobs = [(j, seed) for seed in seeds for j in range(len(models))]
    results = [[] for m in models]
    sizes = []
    decisions = 0
    with SimulatorClient.from_config(task.cfg, alphaarena_bin=binary)[0] as c:
        c.new(width)
        for i in range(0, len(jobs), width):
            active = list(range(min(width, len(jobs) - i)))
            seats = {}
            owners = {}
            for env in active:
                owners[env], seed = jobs[i + env]
                settings = _sample_settings(
                    task.cfg["settings"]["eval"], random.Random(seed)
                )
                c.reset_many([env], [seed], settings)
                seats[env] = seed % _players_for_settings(task.schema, settings)
            scores = {}
            for _ in range(task.cfg["eval"]["max_steps"]):
                frames = c.encode_frames(active)
                moves = {}
                requests = {}
                opponents = []
                for env, f in zip(active, frames, strict=True):
                    if seats[env] == f.to_play:
                        requests[env] = (
                            models[owners[env]],
                            encode(f, task.schema, c.layout),
                        )
                    else:
                        opponents.append(env)
                if opponents:
                    moves.update(
                        zip(opponents, c.reference_actions(opponents), strict=True)
                    )
                if requests:
                    sizes.append(len(requests))
                    for env, pred in zip(
                        requests, batch(list(requests.values())), strict=True
                    ):
                        moves[env] = int(pred.argmax())
                outcomes = c.step_many(active, [moves[e] for e in active])
                decisions += len(active)
                for env, out in zip(active, outcomes, strict=True):
                    if out["status"]:
                        raise ValueError(c.last_error(env))
                    if out["done"]:
                        scores[env] = out["scores"][seats[env]]
                active = [e for e in active if e not in scores]
                if not active:
                    break
            if active:
                raise ValueError("batched evaluation cutoff")
            for env in sorted(scores):
                results[owners[env]].append(scores[env])
    return {
        "scores": results,
        "jobs": len(models),
        "games": len(jobs),
        "decisions": decisions,
        "batch_calls": len(sizes),
        "positions": sum(sizes),
        "seconds": time.monotonic() - started,
    }
