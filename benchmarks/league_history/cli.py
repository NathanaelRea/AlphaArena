"""Command line for the persistent benchmark league. See docs/league-history.md."""

from __future__ import annotations

import argparse
import json
import sys
import time
from pathlib import Path

from . import dashboard
from .engine import Engine
from .manifest import REPO_ROOT, ManifestError, load_manifest, scaffold
from .native import Native, NativeError
from .store import DEFAULT_ROOT, Store, StoreError


def _engine(args: argparse.Namespace, manifest_path: str) -> Engine:
    manifest = load_manifest(manifest_path, Path(args.root))
    store = Store.for_manifest(manifest, args.store)
    log = (lambda line: print(line, flush=True)) if not args.quiet else (lambda _line: None)
    native = Native(args.bin, manifest.root, args.timeout, log=log if args.verbose else None)
    return Engine(manifest, store, native, log)


def _report(engine: Engine, pending: int | None = None) -> dict:
    summary = dashboard.build(engine.manifest, engine.store, pending)
    engine.log(f"dashboard: {engine.store.dir / 'dashboard.html'}")
    return summary


def cmd_new(args: argparse.Namespace) -> int:
    text = scaffold(args.league_id, args.config, args.run, Path(args.root), args.roster, args.opponent)
    if args.out:
        out = Path(args.out)
        if out.exists() and not args.force:
            raise ManifestError(f"{out} exists; pass --force to overwrite")
        out.parent.mkdir(parents=True, exist_ok=True)
        out.write_text(text)
        print(out)
    else:
        print(text)
    return 0


def cmd_init(args: argparse.Namespace) -> int:
    engine = _engine(args, args.manifest)
    with engine.store.lock():
        history = engine.ensure_epoch(args.new_epoch)
    print(f"{engine.store.dir}: epoch {history.epoch}, fingerprint {history.epoch_event['fingerprint'][:12]}")
    for pin in history.epoch_event["roster"]:
        print(f"  roster {pin['label']}: {pin['spec']}" + (f" sha256 {pin['sha256'][:12]}" if pin["sha256"] else ""))
    return 0


def cmd_status(args: argparse.Namespace) -> int:
    engine = _engine(args, args.manifest)
    history = engine.history()
    if not history.epoch_event:
        print(f"{engine.store.dir}: not initialised; run `init` or `tick`")
        return 0
    pending = engine.pending(history)
    out = {
        "store": str(engine.store.dir),
        "epoch": history.epoch,
        "champion": history.champion_id(),
        "evaluated": sorted(history.evaluated()),
        "pending": [item.id for item in pending],
        "leagues": len(history.of("league")),
        "regressions": {p: e["status"] for p, e in history.regressions().items() if e["status"] != "ok"},
    }
    if args.json:
        print(json.dumps(out, indent=1))
    else:
        print(f"{out['store']}: epoch {out['epoch']}, champion {out['champion'] or 'none'}")
        print(f"  evaluated {len(out['evaluated'])}, pending {len(pending)}: {', '.join(out['pending']) or '-'}")
        for player, status in out["regressions"].items():
            print(f"  {status}: {player}")
    return 0


def cmd_tick(args: argparse.Namespace) -> int:
    engine = _engine(args, args.manifest)
    code = 0
    while True:
        result = engine.tick(new_epoch=args.new_epoch, limit=args.max, league=not args.no_league,
                             promote=not args.no_promote, force_league=args.force_league)  # fmt: skip
        args.new_epoch = False
        if result["evaluated"] or args.force_league or not (engine.store.dir / "dashboard.html").is_file():
            _report(engine, result["remaining"])
        engine.log(f"evaluated {len(result['evaluated'])}, {result['remaining']} waiting, "
                   f"champion {result['champion'] or 'none'}")  # fmt: skip
        flagged = [p for p, s in result["regressions"].items() if s == "regressed" or (args.strict and s == "suspect")]
        if flagged:
            engine.log("regression: " + ", ".join(flagged))
            code = 1 if args.fail_on_regression else code
        if args.watch <= 0:
            return code
        if result["remaining"] == 0:
            time.sleep(args.watch)


def cmd_promote(args: argparse.Namespace) -> int:
    engine = _engine(args, args.manifest)
    with engine.store.lock():
        history = engine.ensure_epoch()
        candidate = args.candidate or engine.pick_candidate(history, sorted(history.evaluated()))
        if not candidate:
            raise StoreError("no evaluated checkpoint to promote; run `tick` first")
        event = engine.promote(candidate, force=args.force)
    if event is None:
        print(f"{candidate}: already the champion or already tested against it (use --force to repeat)")
    else:
        print(json.dumps({k: event.get(k) for k in ("candidate", "champion_before", "decision", "reason", "paired")}, indent=1))
    _report(engine)
    return 0


def cmd_check(args: argparse.Namespace) -> int:
    """Exit 1 when the newest evaluated checkpoint of a run regressed."""
    engine = _engine(args, args.manifest)
    history = engine.history()
    newest: dict[str, dict] = {}
    for event in history.evaluated().values():
        if event["run"] not in newest or event["version"] > newest[event["run"]]["version"]:
            newest[event["run"]] = event
    regressions = history.regressions()
    failed = False
    for run, event in sorted(newest.items()):
        status = (regressions.get(event["player"]) or {}).get("status", "ok")
        bad = status == "regressed" or (args.strict and status == "suspect")
        failed = failed or bad
        print(f"{'FAIL' if bad else 'ok  '} {event['player']}: {status}")
        for check in (regressions.get(event["player"]) or {}).get("checks", []):
            if check["status"] in ("regressed", "suspect"):
                seat = "" if check["seat"] is None else f" seat {check['seat']}"
                print(f"       {check['status']} vs {check['against']} ({check['opponent']}{seat}): "
                      f"{dashboard.num(check['diff'])} {dashboard.interval(check['ci95'])} over {check['n']} pairs")  # fmt: skip
    if not newest:
        print("no evaluated checkpoints")
    return 1 if failed else 0


def cmd_dashboard(args: argparse.Namespace) -> int:
    summaries = []
    for path in args.manifest:
        engine = _engine(args, path)
        if not engine.history().epoch_event:
            raise StoreError(f"{engine.store.dir} is empty; run `tick {path}` first")
        summaries.append(_report(engine, len(engine.pending(engine.history()))))
        if args.png:
            from .plots import write_png  # optional dependency, isolated

            for image in write_png(summaries[-1], Path(args.png)):
                print(image)
    if args.out or len(summaries) > 1:
        out = Path(args.out or Path(args.root) / (args.store or DEFAULT_ROOT) / "dashboard.html")
        out.parent.mkdir(parents=True, exist_ok=True)
        out.write_text(dashboard.render_html(summaries))
        print(out)
    return 0


def parser() -> argparse.ArgumentParser:
    top = argparse.ArgumentParser(
        prog="league_history",
        description="Persistent benchmark league and training quality dashboard for AlphaArena.",
    )
    common = argparse.ArgumentParser(add_help=False)
    common.add_argument("--store", help=f"store root (default {DEFAULT_ROOT})")
    common.add_argument("--root", default=str(REPO_ROOT), help="directory that manifest paths are relative to")
    common.add_argument("--bin", help="native launcher (default ./alphaarena or $ALPHAARENA_BIN)")
    common.add_argument("--timeout", type=float, help="seconds allowed for one native command")
    common.add_argument("--quiet", action="store_true")
    common.add_argument("--verbose", action="store_true", help="print each native command")
    sub = top.add_subparsers(dest="command", required=True)

    p = sub.add_parser("new", parents=[common], help="write a manifest for existing runs")
    p.add_argument("league_id")
    p.add_argument("--config", required=True)
    p.add_argument("--run", action="append", default=[], help="run directory to track (repeatable)")
    p.add_argument("--roster", action="append", default=[], help="frozen player: bot or checkpoint (repeatable)")
    p.add_argument("--opponent", action="append", default=[], help="scheduled evaluation opponent (multiplayer)")
    p.add_argument("--out")
    p.add_argument("--force", action="store_true")
    p.set_defaults(run_command=cmd_new)

    p = sub.add_parser("init", parents=[common], help="create the store and freeze the roster")
    p.add_argument("manifest")
    p.add_argument("--new-epoch", action="store_true", help="accept a changed benchmark definition")
    p.set_defaults(run_command=cmd_init)

    p = sub.add_parser("status", parents=[common], help="show the champion and checkpoints waiting")
    p.add_argument("manifest")
    p.add_argument("--json", action="store_true")
    p.set_defaults(run_command=cmd_status)

    p = sub.add_parser("tick", parents=[common], help="evaluate due checkpoints, refit the league, test promotion")
    p.add_argument("manifest")
    p.add_argument("--max", type=int, help="checkpoints to evaluate in this pass (default schedule.max_per_tick)")
    p.add_argument("--watch", type=float, default=0.0, metavar="SECONDS", help="keep polling the runs")
    p.add_argument("--no-league", action="store_true")
    p.add_argument("--no-promote", action="store_true")
    p.add_argument("--force-league", action="store_true", help="refit the league even without new checkpoints")
    p.add_argument("--new-epoch", action="store_true", help="accept a changed benchmark definition")
    p.add_argument("--fail-on-regression", action="store_true")
    p.add_argument("--strict", action="store_true", help="count `suspect` as a regression")
    p.set_defaults(run_command=cmd_tick)

    p = sub.add_parser("promote", parents=[common], help="paired test of a checkpoint against the champion")
    p.add_argument("manifest")
    p.add_argument("--candidate", help="player id such as RUN@v12 (default: best scheduled score)")
    p.add_argument("--force", action="store_true", help="repeat a test, ignore regression gates")
    p.set_defaults(run_command=cmd_promote)

    p = sub.add_parser("check", parents=[common], help="exit 1 if a run's newest checkpoint regressed")
    p.add_argument("manifest")
    p.add_argument("--strict", action="store_true", help="count `suspect` as a regression")
    p.set_defaults(run_command=cmd_check)

    p = sub.add_parser("dashboard", parents=[common], help="rebuild summary.json, summary.md and dashboard.html")
    p.add_argument("manifest", nargs="+")
    p.add_argument("--out", help="combined HTML page (default with several manifests: STORE/dashboard.html)")
    p.add_argument("--png", metavar="DIR", help="also write PNG charts (needs matplotlib)")
    p.set_defaults(run_command=cmd_dashboard)
    return top


def main(argv: list[str] | None = None) -> int:
    args = parser().parse_args(argv)
    try:
        return args.run_command(args)
    except (ManifestError, StoreError, NativeError) as error:
        print(f"league_history: {error}", file=sys.stderr)
        return 2
    except KeyboardInterrupt:
        return 130
    except Exception as error:  # the optional plotting module raises its own type
        if type(error).__name__ == "PlotsUnavailable":
            print(f"league_history: {error}", file=sys.stderr)
            return 2
        raise
