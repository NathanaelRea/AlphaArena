"""`alphaarena compare`: paired comparison of two players or two configs with a sequential test (PRD E2, S3).

    uv run alphaarena compare CONFIG --a PLAYER --b PLAYER [--config-b OTHER.toml] [--set k=v] [--set-a k=v]
        [--set-b k=v] [--seeds held-out|N|test|FILE] [--settings k=v] [--opponent P] [--seat N] [--out DIR]

A player is a checkpoint file or run directory, `random`, `reference`, or a per-seed CSV written earlier by
`alphaarena eval --csv` or `compare` (E3: recorded results; the other side then plays the seeds, settings
and seats the file has). Side A uses CONFIG with `--set` and `--set-a`; side B uses `--config-b` (default
CONFIG) with `--set` and `--set-b`. So two configs compare as two players: the same checkpoint with and
without a hint group is `--a RUN --b RUN --set-b 'hints.disable_groups=["previews"]'`, and two branches of
a hint trial are `--a RUN_WITH --b RUN_WITHOUT --config-b without.toml`. Each side's player is built from
its own config (inputs, hints, simulator).

Both sides play the same held-out seeds with the same settings (CONFIG's `[settings.eval]`, sampled per
seed, or `--settings`), and in multiplayer games the same seat (`seed % players` unless `--seat`) against
the same opponents (`--opponent`, default the reference bot, else random). The opponent is loaded with
CONFIG's settings on each side's simulator, so it plays the same way on both sides. Seeds are played in
batches of `[sprt] batch`; after each batch the paired SPRT (sprt.py) runs on every pair so far, and the
comparison stops when it accepts H1 (A is better by `[sprt] delta`) or H0 (A is not), after `max_games`
pairs, or when the seeds run out (undecided).

Output directory (default `runs/compare-<time>`): `a.csv`, `b.csv` (per-seed results, E3, rewritten after
every batch) and `summary.json` (both players and configs, the config keys that differ, the SPRT after
every batch, the final result and verdict, why it stopped, both sides' summaries).

In Python: `compare(cfg_a, "runs/x", cfg_b, "runs/y")` returns the same summary.
"""
from __future__ import annotations

import argparse
import json
import os
import sys
import time
from pathlib import Path
from typing import Any, Callable, Mapping, Sequence

from ..config import Config
from .play import (GameResult, Player, RandomPlayer, ReferencePlayer, _parse_settings, load_model_player, load_opponent,
                   check_non_test_seeds, play, read_csv, seats_for, seed_split, seeds_arg, settings_for,
                   summarize, write_csv)
from .sprt import VERDICTS, describe, pair_scores, sprt


class Side:
    """One side of a comparison: a player and its config (or recorded results from a CSV)."""

    def __init__(self, name: str, cfg: Config, spec: str | Player, schema, *, device: str | None = None):
        self.name, self.cfg, self.schema = name, cfg, schema
        self.recorded: dict[int, GameResult] | None = None
        self.player: Player | None = None
        self.opponent: Player | None = None
        if isinstance(spec, Player):
            self.player = spec
        elif spec == "random":
            self.player = RandomPlayer()
        elif spec == "reference":
            self.player = ReferencePlayer()
        elif str(spec).endswith(".csv"):
            self.recorded = {r.seed: r for r in read_csv(spec)}
            self.source = str(spec)
        elif Path(spec).exists():
            self.player = load_model_player(cfg, spec, schema=schema, device=device)
        else:
            raise ValueError(f"player {spec!r}: not random, reference, a CSV of results, or an existing checkpoint / "
                             "run directory")

    def describe(self) -> dict:
        d = {"recorded": self.source} if self.recorded is not None else self.player.describe()
        return {**d, "config": self.cfg.path, "game": self.schema.game, "schema_hash": self.schema.hash}

    def play(self, seeds: list[int], sets: list[dict], seats: list[int] | None, *, envs: int | None,
             max_steps: int | None) -> list[GameResult]:
        if self.recorded is not None:
            return [self.recorded[s] for s in seeds]
        return play(self.cfg, self.player, seeds, sets, opponent=self.opponent, seats=seats, envs=envs,
                    max_steps=max_steps)


def _flat(d: Any, prefix: str = "") -> dict[str, Any]:
    if isinstance(d, dict):
        out: dict[str, Any] = {}
        for k, v in d.items():
            out.update(_flat(v, f"{prefix}.{k}" if prefix else str(k)))
        return out
    return {prefix: d}


def config_diff(a: Config, b: Config) -> dict[str, list]:
    """The config keys whose values differ: {"hints.disable_groups": [A's, B's], ...}."""
    fa, fb = _flat(a.to_dict()), _flat(b.to_dict())
    return {k: [fa.get(k), fb.get(k)] for k in sorted(set(fa) | set(fb)) if fa.get(k) != fb.get(k)}


def _write_json(path: Path, obj: dict) -> None:
    tmp = path.with_name(path.name + ".tmp")
    tmp.write_text(json.dumps(obj, indent=1, default=str))
    os.replace(tmp, path)


def compare(cfg_a: Config, a: str | Player, cfg_b: Config | None, b: str | Player, *,
            seeds: Sequence[int] | str | None = None, settings: Mapping[str, Any] | None = None,
            opponent: str | None = None, seats: int | None = None, out: str | os.PathLike | None = None,
            device: str | None = None, envs: int | None = None, max_steps: int | None = None,
            log: Callable[[str], None] | None = None) -> dict:
    """Play A and B on the same seeds batch by batch until the SPRT decides (see the module docstring); write
    `out/a.csv`, `out/b.csv` and `out/summary.json` when `out` is given; return the summary. The seeds, settings
    and `[sprt]` parameters come from `cfg_a`; `cfg_b` defaults to `cfg_a`."""
    from ..sim import load_schema, players_of, validate_settings
    log = log or (lambda s: print(s, flush=True))
    cfg_b = cfg_b or cfg_a
    schema_a = load_schema(cfg_a)
    schema_b = schema_a if cfg_b is cfg_a else load_schema(cfg_b)
    if schema_a.game != schema_b.game:
        raise ValueError(f"A plays {schema_a.game!r} and B {schema_b.game!r}: compare players of one game")
    multi = schema_a.multiplayer
    pr = cfg_a.sprt
    if pr.batch < 1 or pr.max_games < 1:
        raise ValueError("sprt.batch and sprt.max_games must be at least 1")
    side_a = Side("A", cfg_a, a, schema_a, device=device)
    side_b = Side("B", cfg_b, b, schema_b, device=device)
    if not multi and (opponent is not None or seats not in (None, 0)):
        raise ValueError(f"{schema_a.game!r} is single-player: opponent and seat do not apply")

    if seeds is None or isinstance(seeds, str):
        split = seed_split(seeds)
        seeds = seeds_arg(cfg_a, seeds)
    else:
        split = "custom"
        seeds = [int(s) for s in seeds]
        check_non_test_seeds(cfg_a, seeds)
    if split == "test":
        if cfg_b is not cfg_a and seeds != seeds_arg(cfg_b, "test"):
            raise ValueError("compare --seeds test requires matching reserved test seed ranges")
    elif cfg_b is not cfg_a:
        check_non_test_seeds(cfg_b, seeds)
    rec = [s for s in (side_a, side_b) if s.recorded is not None]
    for s in rec:
        seeds = [x for x in seeds if x in s.recorded]
    seeds = seeds[:pr.max_games]
    if not seeds:
        raise ValueError("no seeds to play" + (" (none of them is in the recorded results)" if rec else ""))
    if rec:            # recorded results fix the settings and seats the live side plays
        sets = [dict(rec[0].recorded[x].settings) for x in seeds]
        seat_list = [rec[0].recorded[x].seat for x in seeds] if multi else None
    else:
        sets = settings_for(seeds, cfg_a.settings.get("eval", {}) if settings is None else settings)
        seat_list = None
        if multi:
            players = [players_of(schema_a, validate_settings(schema_a, s)) for s in sets]
            seat_list = seats_for(seeds, players, seats)
    opp_name = None
    if multi:
        opp_name = opponent or ("reference" if schema_a.has("reference_bot") else "random")
        for side in (side_a, side_b):        # CONFIG's opponent, built on each side's schema
            if side.recorded is None:
                side.opponent = load_opponent(cfg_a, opp_name, side.schema, device=device)

    out_dir = Path(out) if out is not None else None
    if out_dir is not None:
        out_dir.mkdir(parents=True, exist_ok=True)
    scalars = schema_a.outcome_scalars if schema_a.outcome_scalars == schema_b.outcome_scalars else None
    t0 = time.time()
    res_a: list[GameResult] = []
    res_b: list[GameResult] = []
    rounds: list[dict] = []
    summary: dict = {}
    stopped = None
    log(f"compare on {schema_a.game}: A = {_who(side_a)}, B = {_who(side_b)}"
        + (f", against {opp_name}" if multi else "") + f"; up to {len(seeds)} seeds in batches of {pr.batch}, "
        f"delta {pr.delta}, alpha {pr.alpha}, beta {pr.beta}")
    diff = config_diff(cfg_a, cfg_b)
    if diff:
        log("  configs differ in " + ", ".join(f"{k}: {va!r} / {vb!r}" for k, (va, vb) in diff.items()))
    i = 0
    while True:
        j = min(len(seeds), i + pr.batch)
        chunk = seeds[i:j]
        sl = seat_list[i:j] if seat_list is not None else None
        res_a += side_a.play(chunk, sets[i:j], sl, envs=envs, max_steps=max_steps)
        res_b += side_b.play(chunk, sets[i:j], sl, envs=envs, max_steps=max_steps)
        i = j
        _, sa, sb = pair_scores(res_a, res_b)
        r = sprt(sa, sb, pr.delta, pr.alpha, pr.beta)
        r["elapsed_s"] = round(time.time() - t0, 2)
        rounds.append(r)
        log(f"  batch {len(rounds)}: {describe(r)}")
        if r["verdict"] != "undecided":
            stopped = r["verdict"]
        elif i >= len(seeds):
            stopped = "max_games" if i >= pr.max_games else "seeds"
        summary = {
            "game": schema_a.game, "a": side_a.describe(), "b": side_b.describe(),
            "config_diff": {k: {"a": va, "b": vb} for k, (va, vb) in diff.items()},
            "opponent": opp_name, "settings": dict(settings) if settings is not None else cfg_a.settings.get("eval", {}),
            "seeds": {"split": split, "planned": len(seeds), "played": i, "first": seeds[0], "last": seeds[i - 1]},
            "sprt": {"delta": pr.delta, "alpha": pr.alpha, "beta": pr.beta, "batch": pr.batch, "max_games": pr.max_games},
            "verdict": r["verdict"], "meaning": VERDICTS[r["verdict"]], "stopped": stopped, "result": r,
            "rounds": rounds, "summary_a": summarize(res_a), "summary_b": summarize(res_b),
            "elapsed_s": round(time.time() - t0, 2)}
        if out_dir is not None:
            P = max(schema_a.max_players, schema_b.max_players)
            write_csv(out_dir / "a.csv", res_a, scalars, P)
            write_csv(out_dir / "b.csv", res_b, scalars, P)
            summary["files"] = {"a": "a.csv", "b": "b.csv", "summary": "summary.json"}
            _write_json(out_dir / "summary.json", summary)
        if stopped is not None:
            break
    why = {"H1": "decided", "H0": "decided", "max_games": f"stopped at max_games = {pr.max_games}",
           "seeds": "the seeds ran out"}[stopped]
    log(f"{VERDICTS[summary['verdict']]} after {summary['result']['n']} pairs ({why})"
        + (f"; results in {out_dir}" if out_dir is not None else ""))
    return summary


def _who(side: Side) -> str:
    if side.recorded is not None:
        return f"recorded {side.source}"
    p = side.player
    return str(p.info.get("checkpoint")) if p.name == "model" else p.name


def main(argv: list[str] | None = None) -> int:
    from ..cli import add_config_args, parse_overrides
    from ..config import ConfigError, load
    ap = argparse.ArgumentParser(prog="alphaarena compare",
                                 description="Paired comparison of two players or configs on the same seeds (SPRT).")
    add_config_args(ap)
    ap.add_argument("--a", required=True, metavar="PLAYER",
                    help="a checkpoint file or run directory, `random`, `reference`, or a per-seed results CSV")
    ap.add_argument("--b", required=True, metavar="PLAYER", help="the player A is compared with (same kinds)")
    ap.add_argument("--config-b", metavar="CONFIG", help="B's config (default CONFIG)")
    ap.add_argument("--set-a", action="append", default=[], metavar="KEY=VALUE", help="override a key for A only")
    ap.add_argument("--set-b", action="append", default=[], metavar="KEY=VALUE", help="override a key for B only")
    ap.add_argument("--seeds", default="held-out", help="`held-out`, N (the first N held-out seeds), `test` (reserved final evaluation seeds), or a file")
    ap.add_argument("--settings", action="append", default=[], metavar="KEY=VALUE",
                    help="override CONFIG's [settings.eval] (repeatable); a JSON list is sampled per seed")
    ap.add_argument("--opponent", help="multiplayer: who plays the other seats (default the reference bot, else random)")
    ap.add_argument("--seat", type=int, help="multiplayer: the compared players' seat (default seed %% players)")
    ap.add_argument("--out", help="output directory (default runs/compare-<time>)")
    ap.add_argument("--device", help="device for checkpoints (default eval.device)")
    ap.add_argument("--envs", type=int, help="games played together (default eval.envs)")
    ap.add_argument("--max-steps", type=int, help="cut a game off after this many decisions (default eval.max_steps)")
    ap.add_argument("--quiet", action="store_true", help="print only the result")
    args = ap.parse_args(argv)
    common = parse_overrides(args.overrides)
    try:
        cfg_a = load(args.config, {**common, **parse_overrides(args.set_a)})
        cfg_b = load(args.config_b or args.config, {**common, **parse_overrides(args.set_b)})
    except (OSError, ConfigError) as e:
        print(f"alphaarena compare: cannot load config: {e}", file=sys.stderr)
        return 1
    out = args.out or str(Path("runs") / f"compare-{time.strftime('%Y%m%d-%H%M%S')}")
    lines: list[str] = []
    log = (lambda s: lines.append(s)) if args.quiet else (lambda s: print(s, flush=True))
    try:
        extra = _parse_settings(args.settings)
        settings = {**cfg_a.settings.get("eval", {}), **extra} if extra else None
        s = compare(cfg_a, args.a, cfg_b, args.b, seeds=args.seeds, settings=settings,
                    opponent=args.opponent, seats=args.seat, out=out, device=args.device, envs=args.envs,
                    max_steps=args.max_steps, log=log)
    except (OSError, ValueError) as e:
        print(f"alphaarena compare: {e}", file=sys.stderr)
        return 1
    if args.quiet:
        print(f"{s['verdict']}: {describe(s['result'])} -> {out}/summary.json")
    return 0
