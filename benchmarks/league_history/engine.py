"""Scheduled evaluation, league refits, regression checks and champion promotion."""

from __future__ import annotations

import json
from pathlib import Path
from typing import Any, Callable

from .history import History, opponent_key
from .manifest import Manifest, sha256_file
from .native import Native, read_scores
from .schedule import Checkpoint, discover_run, due, training_cost
from .stats import paired_diff, regression_status
from .store import Store, StoreError, roster_id

EVAL_KEEP = (
    "score", "score_ci95", "win_rate", "ci95", "wins", "games", "errors", "fair_share", "by_seat",
    "by_settings", "latency_ms", "p95_ms", "latency_samples", "latency_batch", "parameters",
    "mean_steps", "elapsed_s", "version", "schema_hash", "game", "seed_split",
)  # fmt: skip
SEVERITY = {"ok": 0, "unknown": 0, "suspect": 1, "regressed": 2}


class BenchmarkChanged(StoreError):
    pass


def worst(statuses: list[str]) -> str:
    return max(statuses, key=lambda s: SEVERITY[s], default="ok") if statuses else "ok"


class Engine:
    def __init__(self, manifest: Manifest, store: Store, native: Native, log: Callable[[str], None] = print):
        self.manifest = manifest
        self.store = store
        self.native = native
        self.log = log
        self._versions: dict[str, int] = {}

    # --- epoch and roster ---------------------------------------------------------------------
    def history(self) -> History:
        return History(self.store.events())

    def ensure_epoch(self, new_epoch: bool = False) -> History:
        """Freeze the roster on first use. Afterwards the benchmark definition must not drift: a changed
        config, override, seed budget, opponent list or roster needs an explicit new epoch, whose
        results are kept apart from the earlier ones."""
        history = self.history()
        frozen = history.epoch_event["roster"] if history.epoch_event else []
        pins = self.store.roster_pins(self.manifest, frozen)
        fingerprint = self.manifest.fingerprint(pins)
        if history.epoch_event and history.epoch_event["fingerprint"] == fingerprint["hash"]:
            return history
        if history.epoch_event and not new_epoch:
            before = history.epoch_event["definition"]
            changed = sorted(k for k in fingerprint["body"] if before.get(k) != fingerprint["body"][k])
            raise BenchmarkChanged(
                f"the benchmark definition changed ({', '.join(changed)}) since epoch {history.epoch}; "
                "results would no longer be comparable. Revert the change or rerun with --new-epoch"
            )
        self.store.freeze_roster(self.manifest, pins)
        self.store.append(
            "epoch",
            {"fingerprint": fingerprint["hash"], "definition": fingerprint["body"], "roster": pins,
             "league_id": self.manifest.league_id},  # fmt: skip
            history.epoch + 1,
        )
        self.log(f"epoch {history.epoch + 1}: froze {len(pins)} roster player(s)")
        return self.history()

    # --- discovery ----------------------------------------------------------------------------
    def _version_of(self, path: Path) -> int:
        digest = sha256_file(path)
        if digest not in self._versions:
            self._versions[digest] = self.native.checkpoint_version(
                self.manifest.config, str(path), self.manifest.set
            )
        return self._versions[digest]

    def discover(self) -> list[Checkpoint]:
        """Checkpoints in the tracked runs, plus archived ones whose run directory no longer has them."""
        found: dict[str, Checkpoint] = {}
        for run in self.manifest.runs:
            for item in discover_run(run, self.manifest, self._version_of if self.native.available() else None):
                found[item.id] = item
        for run, version, path in self.store.archived():
            item = Checkpoint(run, version, path, "archive")
            found.setdefault(item.id, item)
        return sorted(found.values(), key=lambda item: (item.run, item.version))

    def pending(self, history: History) -> list[Checkpoint]:
        available = self.discover()
        done = set(history.evaluated())
        selected = due(available, done, self.manifest.every_updates, self.manifest.include_latest)
        champion = history.champion_id()
        if champion and champion not in done:  # a new epoch must score the champion again
            selected += [c for c in available if c.id == champion and c not in selected]
        selected.sort(key=lambda item: (item.version, item.run))
        return selected

    # --- evaluation ---------------------------------------------------------------------------
    def _evals(self, spec: str, seq: int, name: str, history: History) -> tuple[dict[str, Any], str]:
        out: dict[str, Any] = {}
        folder = self.store.native_dir(seq, name)
        expected = history.schema_hash()
        for opponent in self.manifest.eval_opponents():
            key = opponent_key(opponent)
            data = self.native.eval(
                self.manifest.config, spec, opponent, self.manifest.eval_games, folder / key,
                self.manifest.set, self.manifest.settings,
            )  # fmt: skip
            if expected and data.get("schema_hash") and data["schema_hash"] != expected:
                raise BenchmarkChanged(
                    "the simulator schema changed since this epoch began (rebuilt game?); rerun with --new-epoch"
                )
            expected = expected or data.get("schema_hash")
            out[key] = {k: data[k] for k in EVAL_KEEP if k in data}
        return out, self.store.rel(folder)

    def evaluate_roster(self, history: History) -> int:
        done = history.roster_evals()
        count = 0
        for pin in history.epoch_event["roster"]:
            player = roster_id(pin["label"])
            if player in done:
                continue
            seq = self.store.next_seq()
            evals, folder = self._evals(self.store.roster_spec(pin), seq, f"roster-{pin['label']}", self.history())
            self.store.append("roster_eval", {"player": player, "evals": evals, "native": folder}, history.epoch)
            self.log(f"roster {pin['label']}: " + _score_line(evals))
            count += 1
        return count

    def evaluate_checkpoint(self, item: Checkpoint, history: History) -> dict[str, Any]:
        stored = self.store.archive(item.run, item.version, item.path)
        seq = self.store.next_seq()
        spec = str(self.store.dir / stored["path"])
        evals, folder = self._evals(spec, seq, f"{item.run}-v{item.version}", history)
        run = next((r for r in self.manifest.runs if r.label == item.run), None)
        cost = training_cost(run, self.manifest, item.version) if run else None
        if cost is None or cost["env_steps"] is None:  # the run is gone: reuse what an earlier epoch recorded
            earlier = [e for e in history.all if e["type"] == "checkpoint_eval" and e["player"] == item.id]
            cost = earlier[-1]["cost"] if earlier else cost or {"update": item.version, "env_steps": None,
                                                                 "train_seconds": None, "games": None}  # fmt: skip
        event = self.store.append(
            "checkpoint_eval",
            {"player": item.id, "run": item.run, "version": item.version, "source": item.source,
             "checkpoint": stored, "cost": cost, "evals": evals, "native": folder},  # fmt: skip
            history.epoch,
        )
        self.log(f"{item.id}: " + _score_line(evals))
        return event

    # --- league -------------------------------------------------------------------------------
    def league_players(self, history: History, fresh: list[str]) -> list[str]:
        """Roster first, then the champion, each run's newest checkpoint, the newest of this pass's new
        checkpoints (up to half the remaining places) and an even spread over the rest of the history,
        up to league.max_players."""
        evaluated = history.evaluated()
        roster = [roster_id(pin["label"]) for pin in history.epoch_event["roster"]]
        room = self.manifest.max_players - len(roster)
        ordered = sorted(evaluated.values(), key=lambda e: (e["run"], e["version"]))
        chosen: list[str] = []

        def take(player: str | None) -> None:
            if player and player in evaluated and player not in chosen and len(chosen) < room:
                chosen.append(player)

        take(history.champion_id())
        newest: dict[str, str] = {}
        for event in ordered:
            newest[event["run"]] = event["player"]
        for player in newest.values():
            take(player)
        budget = len(chosen) + (room - len(chosen) + 1) // 2  # new checkpoints get half of what is left
        for player in reversed(fresh):
            if len(chosen) < budget:
                take(player)
        rest = [e["player"] for e in ordered if e["player"] not in chosen]
        slots = room - len(chosen)
        if slots > 0 and rest:
            if slots >= len(rest):
                picks = rest
            else:
                picks = [rest[round(i * (len(rest) - 1) / max(1, slots - 1))] for i in range(slots)]
            for player in picks:
                take(player)
        chosen.sort(key=lambda p: (evaluated[p]["run"], evaluated[p]["version"]))
        return roster + chosen

    def run_league(self, history: History, fresh: list[str]) -> dict[str, Any] | None:
        players = self.league_players(history, fresh)
        if len(players) < 2:
            self.log("league skipped: fewer than two players")
            return None
        evaluated = history.evaluated()
        pins = {roster_id(pin["label"]): pin for pin in history.epoch_event["roster"]}
        specs = {
            p: self.store.roster_spec(pins[p]) if p in pins else str(self.store.dir / evaluated[p]["checkpoint"]["path"])
            for p in players
        }
        anchor = self.manifest.anchor
        if anchor not in ("auto", "mean"):
            anchor = specs[roster_id(anchor)]
        elif anchor == "auto" and not any(pin["spec"] in ("reference", "random") for pin in pins.values()):
            anchor = "mean"
        seq = self.store.next_seq()
        folder = self.store.native_dir(seq, "league")
        data = self.native.league(
            self.manifest.config, [specs[p] for p in players], self.manifest.league_games,
            self.manifest.bootstrap, anchor, folder, self.manifest.set, self.manifest.settings,
        )  # fmt: skip
        by_spec = {spec: player for player, spec in specs.items()}
        by_label = {row["label"]: by_spec.get(row["spec"], row["label"]) for row in data.get("players", [])}
        ratings = []
        for row in data["ratings"]:
            ratings.append(
                {"player": by_spec.get(row.get("spec"), row.get("label")),
                 **{k: row.get(k) for k in ("rank", "elo", "se", "ci95", "games", "score", "fair_share", "wins",
                                            "draws", "losses", "by_seat", "played")},
                 "worst_opponent": by_label.get((row.get("exploitability") or {}).get("worst_opponent")),
                 "worst_score": (row.get("exploitability") or {}).get("score")}  # fmt: skip
            )
        pairwise = [{**pair, "a": by_label.get(pair["a"], pair["a"]), "b": by_label.get(pair["b"], pair["b"])}
                    for pair in data.get("pairwise", [])]  # fmt: skip
        forgetting = [
            {**row, **{k: by_label.get(row[k], row[k]) for k in ("latest", "earlier", "opponent") if k in row}}
            for row in data.get("forgetting", [])
        ]
        event = self.store.append(
            "league",
            {"players": players, "ratings": ratings, "pairwise": pairwise, "forgetting": forgetting,
             "anchor": by_label.get(data.get("anchor"), data.get("anchor")), "seats": data.get("seats"),
             "tables": data.get("tables"), "games": data.get("games"), "errors": data.get("errors"),
             "bootstrap": data.get("bootstrap"), "elapsed_s": data.get("elapsed_s"),
             "native": self.store.rel(folder)},  # fmt: skip
            history.epoch,
        )
        self.log(f"league: {len(players)} players, {data.get('games')} games in {data.get('elapsed_s', 0):.1f}s")
        return event

    # --- regression checks --------------------------------------------------------------------
    def _rows(self, event: dict[str, Any], key: str) -> dict[int, dict[str, Any]]:
        return read_scores(self.store.dir / event["native"] / key / "eval.csv")

    def paired_checks(self, event: dict[str, Any], target: dict[str, Any], kind: str) -> list[dict[str, Any]]:
        """Paired score differences (event - target) on the scheduled seeds: overall for each opponent,
        and for each seat. Both played the same seeds in the same seats."""
        checks = []
        tolerance = self.manifest.regression_tolerance
        for key in event["evals"]:
            mine, theirs = self._rows(event, key), self._rows(target, key)
            if not mine or not theirs:
                continue
            overall = paired_diff({s: r["score"] for s, r in mine.items()}, {s: r["score"] for s, r in theirs.items()})
            checks.append({"kind": kind, "against": target["player"], "opponent": key, "seat": None,
                           **overall, "status": regression_status(overall, tolerance)})  # fmt: skip
            seats = sorted({r["seat"] for r in mine.values()})
            if len(seats) < 2:
                continue
            for seat in seats:
                part = paired_diff(
                    {s: r["score"] for s, r in mine.items() if r["seat"] == seat},
                    {s: r["score"] for s, r in theirs.items()},
                )
                checks.append({"kind": kind, "against": target["player"], "opponent": key, "seat": seat,
                               **part, "status": regression_status(part, tolerance)})  # fmt: skip
        return checks

    def check_regressions(self, event: dict[str, Any], history: History) -> dict[str, Any]:
        """Compare a new checkpoint with the champion and with the previous evaluated checkpoint of its
        run. A per-seat drop alone is at most `suspect`: seats split the seeds, so there are many small
        tests and some will fail by chance."""
        evaluated = history.evaluated()
        checks: list[dict[str, Any]] = []
        champion = history.champion_id()
        if champion and champion != event["player"] and champion in evaluated:
            checks += self.paired_checks(event, evaluated[champion], "champion")
        earlier = [e for e in evaluated.values() if e["run"] == event["run"] and e["version"] < event["version"]]
        if earlier:
            previous = max(earlier, key=lambda e: e["version"])
            if previous["player"] != champion:
                checks += self.paired_checks(event, previous, "previous")
        statuses = [c["status"] if c["seat"] is None else min(c["status"], "suspect", key=SEVERITY.get) for c in checks]
        status = worst(statuses)
        return self.store.append("regression", {"player": event["player"], "status": status, "checks": checks},
                                 history.epoch)  # fmt: skip

    # --- promotion ----------------------------------------------------------------------------
    def pick_candidate(self, history: History, fresh: list[str]) -> str | None:
        """The new checkpoint with the best scheduled score against the primary opponent."""
        evaluated = history.evaluated()
        key = opponent_key(self.manifest.primary_opponent())
        champion = history.champion_id()
        pool = [evaluated[p] for p in fresh if p in evaluated and p != champion and key in evaluated[p]["evals"]]
        if not pool:
            return None
        return max(pool, key=lambda e: (e["evals"][key].get("score") or 0.0, e["version"]))["player"]

    def promote(self, candidate: str, force: bool = False) -> dict[str, Any] | None:
        history = self.history()
        evaluated = history.evaluated()
        if candidate not in evaluated:
            raise StoreError(f"{candidate} has not been evaluated in this epoch; run `tick` first")
        champion = history.champion_id()
        body: dict[str, Any] = {"candidate": candidate, "champion_before": champion}
        if champion is None:
            body.update(decision="seeded", reason="first evaluated checkpoint; no champion to beat")
            self.log(f"champion seeded: {candidate}")
            return self.store.append("promotion", body, history.epoch)
        if champion == candidate:
            return None
        if history.tried(candidate, champion) and not force:
            return None
        if champion not in evaluated:
            raise StoreError(f"champion {champion} has not been evaluated in this epoch; run `tick` first")
        key = opponent_key(self.manifest.primary_opponent())
        regression = history.regressions().get(candidate)
        gates = [c for c in (regression["checks"] if regression else []) if c["kind"] == "champion"]
        if not gates:
            gates = self.paired_checks(evaluated[candidate], evaluated[champion], "champion")
        body["gates"] = gates
        scheduled = next((g for g in gates if g["opponent"] == key and g["seat"] is None), None)
        if scheduled and scheduled["status"] == "regressed" and not force:
            body.update(decision="skipped", reason="significantly below the champion on the scheduled seeds")
            self.log(f"promotion skipped: {candidate} is below champion {champion}")
            return self.store.append("promotion", body, history.epoch)

        seq = self.store.next_seq()
        folder = self.store.native_dir(seq, "promotion")
        folder.mkdir(parents=True, exist_ok=True)
        seeds_file = folder / "seeds.json"
        seeds_file.write_text(json.dumps(self.manifest.promotion_seeds()))
        m = self.manifest
        summary = self.native.compare(
            m.config, str(self.store.dir / evaluated[candidate]["checkpoint"]["path"]),
            str(self.store.dir / evaluated[champion]["checkpoint"]["path"]), m.primary_opponent(), seeds_file,
            folder, m.promotion_batch, m.delta, m.alpha, m.beta, m.set, m.settings,
        )  # fmt: skip
        rows_a, rows_b = read_scores(folder / "a.csv"), read_scores(folder / "b.csv")
        paired = paired_diff({s: r["score"] for s, r in rows_a.items()}, {s: r["score"] for s, r in rows_b.items()})
        by_seat = {}
        seats = sorted({r["seat"] for r in rows_a.values()})
        if len(seats) > 1:
            for seat in seats:
                by_seat[str(seat)] = paired_diff(
                    {s: r["score"] for s, r in rows_a.items() if r["seat"] == seat},
                    {s: r["score"] for s, r in rows_b.items()},
                )
        result = summary.get("result", {})
        verdict = summary.get("verdict", "undecided")
        blocking = {"regressed": ["regressed"], "suspect": ["regressed", "suspect"], "never": []}[m.block_on]
        blocked = [g for g in gates if g["seat"] is None and g["status"] in blocking]
        if verdict == "H1" and blocked and not force:
            decision = "blocked"
            reason = "beat the champion but regressed against " + ", ".join(sorted({g["opponent"] for g in blocked}))
        elif verdict == "H1":
            decision, reason = "promoted", f"sequential test accepted an improvement of at least {m.delta}"
        elif verdict == "H0":
            decision, reason = "rejected", f"sequential test found no improvement of {m.delta}"
        else:
            decision, reason = "undecided", f"no decision within {paired['n']} paired games; champion kept"
        body.update(
            decision=decision, reason=reason, opponent=key, verdict=verdict, stopped=summary.get("stopped"),
            paired=paired, by_seat=by_seat, native=self.store.rel(folder),
            sprt={k: result.get(k) for k in ("n", "llr", "bounds", "diff", "ci95", "score_a", "score_b", "delta")},
            seeds=summary.get("seeds"),
        )  # fmt: skip
        self.log(f"promotion {candidate} vs {champion}: {decision} ({reason})")
        return self.store.append("promotion", body, history.epoch)

    # --- one scheduled pass -------------------------------------------------------------------
    def tick(self, new_epoch: bool = False, limit: int | None = None, league: bool = True,
             promote: bool = True, force_league: bool = False) -> dict[str, Any]:  # fmt: skip
        with self.store.lock():
            history = self.ensure_epoch(new_epoch)
            rostered = self.evaluate_roster(history)
            pending = self.pending(self.history())
            cap = self.manifest.max_per_tick if limit is None else limit
            batch = pending[:cap] if cap > 0 else pending
            fresh: list[str] = []
            for item in batch:
                event = self.evaluate_checkpoint(item, self.history())
                fresh.append(event["player"])
            league_event = None
            if league and (fresh or rostered or force_league):
                league_event = self.run_league(self.history(), fresh)
            regressions = []
            for player in fresh:
                history = self.history()
                regressions.append(self.check_regressions(history.evaluated()[player], history))
            promotion = None
            if promote and fresh:
                candidate = self.pick_candidate(self.history(), fresh)
                if candidate:
                    promotion = self.promote(candidate)
            return {
                "evaluated": fresh,
                "remaining": len(pending) - len(batch),
                "league": league_event["seq"] if league_event else None,
                "regressions": {r["player"]: r["status"] for r in regressions},
                "promotion": promotion,
                "champion": self.history().champion_id(),
            }


def _score_line(evals: dict[str, Any]) -> str:
    parts = []
    for key, data in evals.items():
        low, high = (data.get("score_ci95") or [None, None])[:2]
        interval = f" [{low:.3f}, {high:.3f}]" if low is not None and high is not None else ""
        latency = f", {data['latency_ms']:.3f} ms/act" if data.get("latency_ms") is not None else ""
        parts.append(f"{key} score {data.get('score', float('nan')):.3f}{interval}{latency}")
    return "; ".join(parts)
