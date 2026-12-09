"""Hint trials (PRD L4, L5): `alphaarena trial`.

    uv run alphaarena trial CONFIG --checkpoint CKPT --name NAME (--set KEY=VALUE ... | --config-with OTHER.toml)
        [--set-both KEY=VALUE ...] [--updates N] [--out DIR]

**The proposal** is what `--set` and `--config-with` change; the **baseline** is CONFIG as it is:

- a lookahead hint switched on: `--set hints.lookahead.enabled=true` (with more `--set hints.lookahead.*`);
- a hint group switched off or on: `--set 'hints.disable_groups=["previews"]'` / `'hints.disable_groups=[]'`;
- a new simulator version or config: `--config-with OTHER.toml` (`--set` applies on top of it), such as a
  simulator that adds a game-specific field: new fields, names and hints load into the checkpoint at zero
  weights (PRD M3), so both branches start from the same outputs.

`--set-both` changes both branches alike (smaller test runs, `loop.log`).

**What it does.** Both branches continue training from the checkpoint (`alphaarena train --resume CKPT` in a
child process, the background evaluator off, no time limit) for `[loop] trial_updates` (or `--updates`)
updates each, with the same `train.seed` and the same training seeds (the checkpoint's seed position), so
they differ only in the proposal. When the proposal changes the network's parameters (new inputs) the
optimizer state cannot carry over to that branch, so both branches start without it (from `start.pt`, the
checkpoint minus its optimizer state). The two final checkpoints are then compared with the paired test
(E2, eval/compare.py): A = the proposal with its config, B = the baseline with CONFIG, on the held-out seeds
(`[sprt]`, `[seeds]` of the proposal's config). The **decision**:

    keep       the test accepts H1: the proposal is better by at least `[sprt] delta`
    reject     the test accepts H0: it is not better by `delta` (this includes clearly worse)
    undecided  the test did not decide within `[sprt] max_games` pairs or the held-out seeds

It never edits a config. A kept proposal is written as `patch.toml` (the config keys it changes, with the
proposal's values) and its decision record says approval is needed before it joins the default config
(L5). Each finished trial appends one JSON line to `[loop] log` (relative to the current directory) and a
human-readable entry to the file next to it with the suffix `.md`.

**Agent use** (L5). No prompts; deterministic paths (default `--out runs/trials/<NAME>`); the outcome is JSON
(`trial.json`); exit code 0 when a decision was made (keep, reject or undecided) and 1 on a failure.
Running the same command again resumes: finished branches are not retrained (an interrupted one resumes from
its own `latest.pt`), a finished comparison is reused, and a trial already decided only prints its decision.

Output directory:

    trial.json         the proposal, the checkpoint, both branches (run dirs, final checkpoints, last training
                       metrics), the comparison, the decision and its reason, the approval note; the progress
                       while it runs
    proposal/, baseline/   the branches' run directories (train.log, metrics.jsonl, checkpoints/)
    compare/           the comparison (a.csv = the proposal, b.csv = the baseline, summary.json)
    start.pt           the checkpoint without optimizer state, when the proposal adds parameters
    decision.md        the human-readable entry also appended to the log's `.md`
    patch.toml         only when kept: the proposed config change, for approval
"""
from __future__ import annotations

import argparse
import dataclasses
import json
import os
import re
import subprocess
import sys
import time
from pathlib import Path
from typing import Any, Callable

from ..config import Config, ConfigError, load

NAME_RE = re.compile(r"^[A-Za-z0-9][A-Za-z0-9_.-]*$")
BRANCHES = ("proposal", "baseline")


# ---- the decision -------------------------------------------------------------------------------

def decide(summary: dict) -> tuple[str, str]:
    """(keep | reject | undecided, the reason) from a comparison summary (eval/compare.py), A = the proposal."""
    r, sp = summary["result"], summary["sprt"]
    lo, hi = r.get("ci95") or (None, None)
    ci = f" [{lo:+.3f}, {hi:+.3f}]" if lo is not None else ""
    stats = (f"proposal {r['score_a'] or 0:.3f} against baseline {r['score_b'] or 0:.3f} on {r['n']} paired games "
             f"(difference {r['diff']:+.3f}{ci}; LLR {r['llr']:.2f}, bounds {r['bounds'][0]:.2f} and "
             f"{r['bounds'][1]:.2f})")
    v = summary["verdict"]
    if v == "H1":
        return "keep", f"the paired test accepts that the proposal is better by at least delta = {sp['delta']:g}: {stats}"
    if v == "H0":
        return "reject", f"the paired test accepts that the proposal is not better by delta = {sp['delta']:g}: {stats}"
    why = {"max_games": f"it reached [sprt] max_games = {sp['max_games']}",
           "seeds": "the held-out seeds ran out"}.get(summary.get("stopped"), str(summary.get("stopped")))
    return "undecided", (f"the paired test did not decide ({why}): {stats}; more held-out seeds ([seeds] eval_count, "
                         "[sprt] max_games), a larger [sprt] delta or longer branches ([loop] trial_updates) may")


# ---- helpers ------------------------------------------------------------------------------------

def _set_args(over: dict[str, Any]) -> list[str]:
    out: list[str] = []
    for k, v in over.items():
        out += ["--set", f"{k}={json.dumps(v)}"]
    return out


def changed(a: dict, b: dict) -> dict:
    """The part of config dict `b` that differs from `a`, nested like the config ({"hints": {"lookahead":
    {"enabled": True}}}); tables recurse, any other value (lists included) is compared whole."""
    out: dict = {}
    for k, v in b.items():
        if isinstance(v, dict) and isinstance(a.get(k), dict):
            sub = changed(a[k], v)
            if sub:
                out[k] = sub
        elif k not in a or a[k] != v:
            out[k] = v
    return out


def _write_json(path: Path, obj: dict) -> None:
    tmp = path.with_name(path.name + ".tmp")
    tmp.write_text(json.dumps(obj, indent=1, default=str))
    os.replace(tmp, path)


def _read_json(path: Path) -> dict | None:
    try:
        return json.loads(path.read_text())
    except (OSError, ValueError):
        return None


def _version(ckpt: Path) -> int | None:
    from ..model.checkpoint import read_checkpoint
    try:
        return int((read_checkpoint(ckpt).get("extra") or {}).get("version", 0))
    except Exception:                               # noqa: BLE001 - missing or half-written: treated as absent
        return None


def _last_metrics(run: Path) -> dict:
    try:
        lines = (run / "metrics.jsonl").read_text().splitlines()
        m = json.loads(lines[-1]) if lines else {}
    except (OSError, ValueError):
        return {}
    keep = ("version", "env_steps", "win_rate", "score", "explained_variance", "entropy", "hints", "plateau")
    return {k: m.get(k) for k in keep if k in m}


def load_check(cfg: Config, ckpt: dict) -> dict:
    """Load the checkpoint into the network `cfg` trains (inputs from its schema and hints): what is added or
    removed, and whether the optimizer state carries over. Raises when it does not fit (M4)."""
    from ..hints import hint_fields, make_hint_provider
    from ..model.checkpoint import load_into
    from ..model.inputs import InputSpec
    from ..model.net import PolicyValueNet
    from ..sim import load_schema
    schema = load_schema(cfg)
    spec = InputSpec.build(schema, cfg, extra_action_fields=hint_fields(make_hint_provider(cfg, schema)))
    rep = load_into(PolicyValueNet(spec, dataclasses.replace(cfg.model, compile=False)), spec, ckpt)
    return {"schema_hash": schema.hash, "layout_unchanged": rep.layout_unchanged,
            "optimizer_reset": rep.optimizer_reset, "new_params": rep.new_params, **rep.to_dict()}


# ---- the trial ----------------------------------------------------------------------------------

class TrialError(RuntimeError):
    pass


def run_trial(config: str, checkpoint: str, name: str, *, set_proposal: dict[str, Any] | None = None,
              config_with: str | None = None, set_both: dict[str, Any] | None = None, updates: int | None = None,
              out: str | os.PathLike | None = None, log: Callable[[str], None] | None = None) -> dict:
    """Run (or resume) a trial; returns trial.json's content (module docstring). Raises TrialError on failure."""
    from ..eval.compare import compare, config_diff
    from ..model.checkpoint import read_checkpoint
    log = log or (lambda s: print(s, flush=True))
    if not NAME_RE.match(name or ""):
        raise TrialError(f"--name {name!r}: use letters, digits, '_', '-' and '.'")
    set_proposal, set_both = dict(set_proposal or {}), dict(set_both or {})
    if not set_proposal and not config_with:
        raise TrialError("nothing proposed: give --set KEY=VALUE (the proposal's changes) and/or --config-with OTHER.toml")
    try:
        base = load(config, set_both)
        prop = load(config_with or config, {**set_both, **set_proposal})
    except (OSError, ConfigError) as e:
        raise TrialError(f"cannot load config: {e}") from None
    ck_path = Path(checkpoint)
    if ck_path.is_dir():
        ck_path = ck_path / "checkpoints" / "latest.pt"
    if not ck_path.exists():
        raise TrialError(f"no checkpoint {checkpoint}")
    n_up = int(updates if updates is not None else base.loop.trial_updates)
    if n_up < 1:
        raise TrialError("a trial needs at least 1 update per branch")
    out_dir = Path(out) if out is not None else Path("runs") / "trials" / name
    out_dir.mkdir(parents=True, exist_ok=True)
    diff = config_diff(base, prop)
    ident = {"name": name, "config": base.path, "config_with": prop.path if config_with else None,
             "set": set_proposal, "set_both": set_both, "checkpoint": str(ck_path.resolve()), "updates": n_up}
    state_path = out_dir / "trial.json"
    state = _read_json(state_path)
    if state is not None:
        if {k: state.get(k) for k in ident} != ident:
            raise TrialError(f"{state_path} holds a different trial ({state.get('name')!r}); use another --out or --name")
        if state.get("decision"):
            log(f"trial {name}: already decided: {state['decision']}: {state['reason']}")
            _log_entry(state, base, out_dir, log)
            _write_json(state_path, state)
            return state
    else:
        state = {**ident, "created": time.strftime("%Y-%m-%dT%H:%M:%S%z")}

    def save(**kw) -> None:
        state.update(kw, updated=time.strftime("%Y-%m-%dT%H:%M:%S%z"))
        _write_json(state_path, state)

    # the start: both configs must load the checkpoint; the optimizer carries over only if it does for both
    ck = read_checkpoint(ck_path)
    v0 = int((ck.get("extra") or {}).get("version", 0))
    try:
        loads = {"proposal": load_check(prop, ck), "baseline": load_check(base, ck)}
    except Exception as e:                          # noqa: BLE001 - SchemaMismatch, CheckpointError, LookaheadError...
        raise TrialError(f"the checkpoint does not load into a branch: {e}") from None
    if not diff and loads["proposal"]["schema_hash"] == loads["baseline"]["schema_hash"]:
        raise TrialError("the proposal changes nothing: its config and simulator schema are the baseline's")
    start = ck_path
    if any(x["optimizer_reset"] for x in loads.values()):
        start = out_dir / "start.pt"
        if not start.exists():
            import torch
            blob = dict(ck)
            blob["extra"] = {k: v for k, v in (ck.get("extra") or {}).items() if k != "optimizer"}
            tmp = start.with_name("start.pt.tmp")
            torch.save(blob, tmp)
            os.replace(tmp, start)
    target = v0 + n_up
    save(game=None, version_start=v0, version_target=target, start=str(start), status="training",
         proposal={"set": set_proposal, "config_with": prop.path if config_with else None,
                   "config_diff": {k: {"baseline": a, "proposal": b} for k, (a, b) in diff.items()}},
         loads={k: {x: v[x] for x in ("schema_hash", "layout_unchanged", "optimizer_reset", "added", "new_params")}
                for k, v in loads.items()},
         optimizer="kept" if start == ck_path else "reset in both branches (the proposal changes the parameters)")
    log(f"trial {name}: {len(diff)} config key(s) differ; both branches continue {ck_path} from version {v0} to "
        f"{target} ({n_up} updates each) -> {out_dir}")

    # the branches
    branches: dict[str, dict] = dict(state.get("branches") or {})
    for br, cfg, sets in (("proposal", prop, {**set_both, **set_proposal}), ("baseline", base, set_both)):
        run = out_dir / br
        final = run / "checkpoints" / f"v{target:06d}.pt"
        latest = run / "checkpoints" / "latest.pt"
        have = _version(latest) if latest.exists() else None
        if have is not None and have >= target and final.exists():
            log(f"  {br}: done (version {have})")
        else:
            src = str(run) if have is not None else str(start)
            over = {**sets, "train.total_updates": target, "train.time_limit_minutes": 0.0, "eval.background": False}
            cmd = [sys.executable, "-m", "alphaarena", "train", str(cfg.path), "--run-dir", str(run), "--resume", src,
                   *_set_args(over)]
            run.mkdir(parents=True, exist_ok=True)
            log(f"  {br}: training from {'its own latest.pt (resumed)' if have is not None else src} "
                f"(log {run / 'train.log'})")
            t0 = time.time()
            with open(run / "train.log", "a") as lf:
                lf.write(f"$ {' '.join(cmd)}\n")
                lf.flush()
                rc = subprocess.run(cmd, stdout=lf, stderr=subprocess.STDOUT).returncode
            have = _version(latest) if latest.exists() else None
            if rc != 0 or have is None or have < target or not final.exists():
                save(status=f"failed: {br} training exited with code {rc} at version {have}")
                raise TrialError(f"{br} training failed (exit code {rc}, version {have}); see {run / 'train.log'}")
            log(f"  {br}: version {have} in {time.time() - t0:.0f} s")
        branches[br] = {"run_dir": str(run), "checkpoint": str(final), "config": str(cfg.path),
                        "set": sets, "last_metrics": _last_metrics(run)}
        save(branches=branches)

    # the comparison (E2): A = the proposal, B = the baseline
    cdir = out_dir / "compare"
    summ = _read_json(cdir / "summary.json")
    fresh = (summ is not None and summ.get("stopped") is not None
             and (summ.get("a") or {}).get("checkpoint") == branches["proposal"]["checkpoint"]
             and (summ.get("b") or {}).get("checkpoint") == branches["baseline"]["checkpoint"])
    if fresh:
        log(f"  comparison: done ({summ['verdict']})")
    else:
        save(status="comparing")
        log("  comparison (A = proposal, B = baseline):")
        try:
            summ = compare(prop, branches["proposal"]["checkpoint"], base, branches["baseline"]["checkpoint"],
                           out=cdir, log=lambda s: log("    " + s))
        except (OSError, ValueError) as e:
            save(status=f"failed: comparison: {e}")
            raise TrialError(f"comparison failed: {e}") from None
    decision, reason = decide(summ)
    r = summ["result"]
    comparison = {"dir": str(cdir), "verdict": summ["verdict"], "meaning": summ["meaning"], "stopped": summ["stopped"],
                  "pairs": r["n"], "score_proposal": r["score_a"], "score_baseline": r["score_b"], "diff": r["diff"],
                  "diff_ci95": r["ci95"], "llr": r["llr"], "bounds": r["bounds"], "sprt": summ["sprt"],
                  "seeds": summ["seeds"], "opponent": summ.get("opponent")}
    approval: dict[str, Any] = {"needed": False}
    if decision == "keep":
        patch = out_dir / "patch.toml"
        _write_patch(patch, changed(base.to_dict(), prop.to_dict()), diff, state, reason)
        approval = {"needed": True, "status": "pending", "patch": str(patch),
                    "note": "keeping a hint in the default config needs approval (PRD L5): review patch.toml, then "
                            f"copy its keys into {base.path}"}
    save(status="decided", game=summ.get("game"), comparison=comparison, decision=decision, reason=reason,
         approval=approval, decided=time.strftime("%Y-%m-%dT%H:%M:%S%z"),
         id=state.get("id") or f"{name}-{time.strftime('%Y%m%d-%H%M%S')}", logged=bool(state.get("logged")))
    log(f"decision: {decision}: {reason}")
    _log_entry(state, base, out_dir, log)
    _write_json(state_path, state)
    return state


def _write_patch(path: Path, patch: dict, diff: dict, state: dict, reason: str) -> None:
    from ..eval.sweep import dump_toml
    head = [f"Proposed config change from hint trial {state['name']!r} ({time.strftime('%Y-%m-%d %H:%M:%S')}).",
            "Decision: keep, pending approval (PRD L5): it is not in any config until a person applies it.",
            f"Reason: {reason}", f"Config: {state['config']}"]
    if state.get("config_with"):
        head.append(f"Proposal config: {state['config_with']} (the keys below are where it differs)")
    gone = sorted(k for k, (a, b) in diff.items() if b is None)
    if gone:
        head.append(f"Keys the proposal removes: {', '.join(gone)}")
    text = "".join(f"# {line}\n" for line in head) + "\n" + (dump_toml(patch) if patch else "")
    path.write_text(text)


def entry_markdown(state: dict) -> str:
    """The human-readable log entry of a decided trial."""
    c = state["comparison"]
    lines = [f"## {state['id']}: {state['decision']}", "",
             f"- Trial: {state['name']} on {state.get('game')}, config {state['config']}"
             + (f", proposal config {state['config_with']}" if state.get("config_with") else ""),
             "- Proposal: " + (", ".join(f"{k} = {json.dumps(v['proposal'])} (baseline {json.dumps(v['baseline'])})"
                                          for k, v in state["proposal"]["config_diff"].items()) or "a different simulator"),
             f"- Start: {state['checkpoint']} (version {state['version_start']}); {state['updates']} updates per branch to "
             f"version {state['version_target']}, same training seeds; optimizer {state['optimizer']}"]
    for br in BRANCHES:
        b = state["branches"][br]
        m = b.get("last_metrics") or {}
        lines.append(f"- {br}: {b['checkpoint']} (training win rate {m.get('win_rate')}, score {m.get('score')})")
    lines.append(f"- Comparison: {c['verdict']} ({c['meaning']}) after {c['pairs']} pairs, stopped: {c['stopped']}; "
                 f"{c['dir']}")
    lines.append(f"- Decision: **{state['decision']}**: {state['reason']}")
    ap = state.get("approval") or {}
    if ap.get("needed"):
        lines.append(f"- Approval: needed ({ap['status']}): {ap['patch']}")
    return "\n".join(lines) + "\n"


def _log_entry(state: dict, cfg: Config, out_dir: Path, log: Callable[[str], None]) -> None:
    """Append the decision to `[loop] log` (JSONL) and its `.md` companion, once."""
    md = entry_markdown(state)
    (out_dir / "decision.md").write_text(md)
    if state.get("logged"):
        return
    path = Path(os.path.expanduser(cfg.loop.log))
    path.parent.mkdir(parents=True, exist_ok=True)
    rec = {k: state.get(k) for k in ("id", "name", "game", "decided", "config", "config_with", "checkpoint",
                                     "version_start", "version_target", "updates", "proposal", "optimizer", "branches",
                                     "comparison", "decision", "reason", "approval")}
    rec["out"] = str(out_dir)
    with open(path, "a") as f:
        f.write(json.dumps(rec, default=str) + "\n")
    with open(path.with_suffix(".md"), "a") as f:
        f.write(md + "\n")
    state["logged"] = True
    state["log"] = str(path)
    log(f"logged to {path} and {path.with_suffix('.md')}")


# ---- command ------------------------------------------------------------------------------------

def main(argv: list[str] | None = None) -> int:
    from ..cli import parse_overrides
    ap = argparse.ArgumentParser(prog="alphaarena trial",
                                 description="Branch training from a checkpoint with and without a proposed hint, "
                                             "compare the two (SPRT) and log the decision.")
    ap.add_argument("config", metavar="CONFIG", help="the baseline game config (TOML)")
    ap.add_argument("--checkpoint", required=True, help="the checkpoint both branches start from (file or run directory)")
    ap.add_argument("--name", required=True, help="the trial's name (output directory runs/trials/<NAME>, log id)")
    ap.add_argument("--set", dest="proposal", action="append", default=[], metavar="KEY=VALUE",
                    help="the proposal: a config key it changes (repeatable), e.g. hints.lookahead.enabled=true")
    ap.add_argument("--config-with", metavar="OTHER.toml", help="the proposal's config (a new simulator or config); "
                                                                "--set applies on top")
    ap.add_argument("--set-both", action="append", default=[], metavar="KEY=VALUE",
                    help="a config key changed in both branches (repeatable)")
    ap.add_argument("--updates", type=int, help="training updates per branch (default [loop] trial_updates)")
    ap.add_argument("--out", help="output directory (default runs/trials/<NAME>)")
    ap.add_argument("--quiet", action="store_true", help="print only the decision")
    args = ap.parse_args(argv)
    log = (lambda s: None) if args.quiet else (lambda s: print(s, flush=True))
    try:
        st = run_trial(args.config, args.checkpoint, args.name, set_proposal=parse_overrides(args.proposal),
                       config_with=args.config_with, set_both=parse_overrides(args.set_both), updates=args.updates,
                       out=args.out, log=log)
    except TrialError as e:
        print(f"alphaarena trial: {e}", file=sys.stderr)
        return 1
    if args.quiet:
        print(f"{st['decision']}: {st['reason']}")
    return 0
