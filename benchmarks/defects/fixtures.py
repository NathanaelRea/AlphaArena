"""Paired, randomized small games. Only the benchmark scorer sees this module's keys."""

from dataclasses import dataclass, replace
from random import Random

FAULTS = ("card", "loop", "seat", "dominance", "ability", "privacy", "stall", "opening")


@dataclass(frozen=True)
class Rules:
    event: int
    move: int
    opening: int
    fault: str = ""

    def play(self, event, seed, actions, *, private=0, available=True, seat=0):
        """A public transition oracle. Actions are local, opaque indices."""
        changed = self.fault if event == self.event else ""
        deal = seed % 32
        target = (seed // 32 + deal) % 3
        frame = {"deal": deal, "legal": [0, 1, 2], "progress": 0, "resources": 2}
        if event == 0:  # draft, followed by an encounter
            if not available:
                frame["legal"].remove(self.move)
            if actions:
                frame["score"] = int(
                    actions[0] == target
                    or (changed == "card" and actions[0] == self.move)
                )
        elif event == 1:  # mine and sell, or take a step towards the gate
            for a in actions:
                if a == self.move:
                    frame["resources"] += 1 if changed == "loop" else -1
                else:
                    frame["progress"] += 1
                if frame["progress"] == 3 or frame["resources"] == 0:
                    frame["score"] = int(frame["progress"] == 3)
                    break
        elif event == 2:  # alternating initiative
            if actions:
                frame["score"] = int(seat == (0 if changed == "seat" else seed % 2))
        elif event == 3:  # simultaneous duel, resolve after both commitments
            if len(actions) == 2:
                a, b = actions
                delta = (a - b) % 3
                if changed == "dominance" and a != b and self.move in actions:
                    delta = 1 if a == self.move else 2
                frame["score"] = (0.5, 1, 0)[delta]
        elif event == 4:  # arsenal. Each ability advertises its intended terrain.
            frame["terrain"] = target
            if actions:
                frame["score"] = int(
                    actions[0] == target
                    and not (changed == "ability" and target == self.move)
                )
        elif event == 5:  # concealed bit, scout reveals it
            if not actions:
                frame["bot"] = private if changed == "privacy" else 0
                frame["key"] = deal
                frame["sample"] = private if changed == "privacy" else seed % 2
            else:
                frame["reveal"] = private
                if len(actions) > 1:
                    frame["score"] = int(private == actions[1])
        elif event == 6:  # count down to the exit
            frame["clock"] = len(actions)
            frame["progress"] = sum(
                a != self.move or changed != "stall" for a in actions
            )
            if frame["progress"] >= 3:
                frame["score"] = 1
        elif event == 7 and len(actions) == 2:  # two switches, find the path out
            frame["score"] = int(
                (sum(actions) % 3 == target)
                and not (changed == "opening" and deal == self.opening)
            )
        return frame

    def blinded(self, seed):
        order = list(range(8))
        Random(seed).shuffle(order)
        sites = [order.index(i) for i in range(8)]

        def query(site, deal, actions=(), **kwargs):
            return self.play(order[site], deal, actions, **kwargs)

        return query, sites[self.event]

    def location(self):
        if self.event in (0, 1, 3, 4, 6):
            return self.move
        return self.opening if self.event == 7 else None

    def repair(self, finding, seed):
        """Apply the fixture's known inverse only for a correctly targeted fix."""
        if (finding["site"], finding["kind"], finding["location"]) == (
            self.blinded(seed)[1],
            self.fault,
            self.location(),
        ):
            return replace(self, fault="")
        return self
