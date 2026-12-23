"""Compare a memoryless actor's decisions at matching public frames."""

import hashlib


class Choices:
    def __init__(self, data):
        manifest = data["assistance"]
        if (
            data["player"] != "model"
            or not data["greedy"]
            or manifest["search"]["enabled"]
            or manifest["hints"]["lookahead"]
            or manifest["history"]["enabled"]
            or manifest["inference"]["repeat_penalty"]
        ):
            raise ValueError(
                "public action check requires a direct greedy model without history, repeat penalty or lookahead"
            )
        self.seen = {}
        self.decisions = self.repeats = self.different_private = self.other_seeds = 0
        self.disagreements = 0
        self.examples = []

    def observe(self, frame, action, seed, decision):
        if frame.n_actions < 2:
            return
        self.decisions += 1
        key = frame.public_obs_hash
        full = hashlib.sha256(frame.raw_bytes).digest()
        if key not in self.seen:
            self.seen[key] = (full, action, seed, decision)
            return
        prior, choice, first, step = self.seen[key]
        self.repeats += 1
        if prior != full:
            self.different_private += 1
            self.other_seeds += int(first != seed)
        if action != choice:
            self.disagreements += 1
            if len(self.examples) < 10:
                self.examples.append(
                    {
                        "seeds": [first, seed],
                        "decisions": [step, decision],
                        "actions": [choice, action],
                        "private_changed": prior != full,
                    }
                )

    def result(self):
        return {
            "status": "review"
            if self.disagreements
            else ("consistent" if self.different_private else "inconclusive"),
            "decisions": self.decisions,
            "unique_views": len(self.seen),
            "repeated_views": self.repeats,
            "different_private": self.different_private,
            "different_private_and_seed": self.other_seeds,
            "disagreements": self.disagreements,
            "examples": self.examples,
        }
