"""Reproduce the boss regressions and generate held-out variations of public snapshots."""

from collections import Counter
from random import Random


def regression(items):
    # Original zero-based index, combat seed, optional stress HP.
    for i, seed, hp in (
        (156, "CHECKA0156", None),
        (26, "CHECKA0026", None),
        (59, "CHECKA0059", None),
        (159, "CHECKA0159", None),
        (161, "CHECKA0161", None),
        (0, "CHECKB0000", 600),
        (40, "CHECKB0040", 600),
    ):
        spec = dict(items[i]["spec"], seed=seed)
        if hp:
            spec.update(hp=hp, max_hp=hp)
        yield spec


def variations(items, suite):
    if suite == "regression":
        yield from regression(items)
        return
    counts = Counter()
    for i, item in enumerate(items):
        original = item["spec"]
        if suite == "exam":
            yield original
        elif suite == "fresh":
            yield dict(original, seed=f"CHECKA{i:04d}")
        elif suite == "stress":
            pair = original["encounter"], original["next_encounter"]
            if counts[pair] < 6:
                counts[pair] += 1
                yield dict(original, seed=f"CHECKB{i:04d}", hp=600, max_hp=600)
        elif suite == "matrix":
            first = original["encounter"].removeprefix("ENCOUNTER.")
            second = original["next_encounter"].removeprefix("ENCOUNTER.")
            for variant in range(6):
                spec = dict(original, seed=f"MATRIX{variant}{i:04d}")
                if variant in (1, 4):
                    spec.update(encounter=second, next_encounter=first)
                if variant == 2:
                    spec.update(
                        encounter=second, prev_encounter=first, next_encounter=""
                    )
                if variant in (3, 4):
                    spec.update(hp=600, max_hp=600)
                if variant == 5:
                    spec.update(hp=1)
                yield spec
        else:
            raise ValueError(suite)


def policy(suite, i, action_seed):
    if action_seed is not None:
        return Random(action_seed + i)
    if suite == "matrix" and i % 6 in (1, 2, 4):
        return PlayCards(i)
    return None


class PlayCards(Random):
    """Choose a playable card or potion when possible, sampling all other decisions."""

    def choose(self, choices):
        active = [i for i, ch in enumerate(choices) if ch[0] in ("play", "potion")]
        return self.choice(active) if active else self.randrange(len(choices))
