"""Read-only view of a store's event history."""

from __future__ import annotations

from typing import Any

SOLO = "solo"  # opponent key of a single-player evaluation


def opponent_key(opponent: str | None) -> str:
    return opponent or SOLO


class History:
    def __init__(self, events: list[dict[str, Any]]):
        self.all = events
        epochs = [e for e in events if e["type"] == "epoch"]
        self.epoch_event: dict[str, Any] | None = epochs[-1] if epochs else None
        self.epoch: int = self.epoch_event["epoch"] if self.epoch_event else 0
        self.epochs = len(epochs)
        self.current = [e for e in events if e["epoch"] == self.epoch]

    def of(self, kind: str) -> list[dict[str, Any]]:
        return [e for e in self.current if e["type"] == kind]

    def evaluated(self) -> dict[str, dict[str, Any]]:
        """Latest evaluation of each checkpoint in the current epoch, by player id."""
        return {e["player"]: e for e in self.of("checkpoint_eval")}

    def roster_evals(self) -> dict[str, dict[str, Any]]:
        return {e["player"]: e for e in self.of("roster_eval")}

    def schema_hash(self) -> str | None:
        for event in self.current:
            if event["type"] in ("checkpoint_eval", "roster_eval"):
                for summary in event["evals"].values():
                    if summary.get("schema_hash"):
                        return summary["schema_hash"]
        return None

    def champion(self) -> dict[str, Any] | None:
        """The last promotion that installed a champion. It carries over between epochs."""
        for event in reversed(self.all):
            if event["type"] == "promotion" and event["decision"] in ("seeded", "promoted"):
                return event
        return None

    def champion_id(self) -> str | None:
        event = self.champion()
        return event["candidate"] if event else None

    def tried(self, candidate: str, champion: str) -> bool:
        return any(
            e["candidate"] == candidate and e.get("champion_before") == champion for e in self.of("promotion")
        )

    def latest_league(self) -> dict[str, Any] | None:
        leagues = self.of("league")
        return leagues[-1] if leagues else None

    def ratings(self) -> dict[str, dict[str, Any]]:
        """Each player's rating from the most recent league fit that included it. `stale` marks a
        rating from an earlier fit than the latest one."""
        out: dict[str, dict[str, Any]] = {}
        leagues = self.of("league")
        for event in leagues:
            for row in event["ratings"]:
                out[row["player"]] = {**row, "league_seq": event["seq"], "stale": event is not leagues[-1]}
        return out

    def regressions(self) -> dict[str, dict[str, Any]]:
        return {e["player"]: e for e in self.of("regression")}
