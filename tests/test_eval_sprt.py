"""The paired SPRT (eval/sprt.py): LLRs against hand-computed values, both verdicts, fractional (multiplayer)
scores, pairing of results by seed and seat, and error rates of the batched sequential procedure."""
import math

import numpy as np
import pytest

from alphaarena.eval.play import GameResult
from alphaarena.eval.sprt import bounds, pair_scores, sprt

LN19 = 2.944438979166440          # ln(0.95 / 0.05): the bounds at alpha = beta = 0.05


def pairs(only_a: int, only_b: int, both: int, neither: int) -> tuple[list[int], list[int]]:
    a = [1] * only_a + [0] * only_b + [1] * both + [0] * neither
    b = [0] * only_a + [1] * only_b + [1] * both + [0] * neither
    return a, b


def test_bounds():
    lo, hi = bounds(0.05, 0.05)
    assert hi == pytest.approx(LN19) and lo == pytest.approx(-LN19)
    lo, hi = bounds(0.05, 0.10)
    assert hi == pytest.approx(math.log(0.90 / 0.05)) and lo == pytest.approx(math.log(0.10 / 0.95))


@pytest.mark.parametrize("x, y, llr, verdict", [
    # d = 0.5, delta = 0.05: q1 = 0.55; LLR = x ln 1.1 + y ln 0.9
    (45, 5, 45 * 0.0953101798043249 + 5 * -0.105360515657826, "H1"),        # 3.76216
    (40, 10, 40 * 0.0953101798043249 + 10 * -0.105360515657826, "undecided"),  # 2.75880
    (10, 40, 10 * 0.0953101798043249 + 40 * -0.105360515657826, "H0"),       # -3.26132
])
def test_llr_by_hand(x, y, llr, verdict):
    a, b = pairs(x, y, both=20, neither=30)                 # n = 100, d = (x + y) / n = 0.5
    r = sprt(a, b, delta=0.05)
    assert r["n"] == 100 and r["a_better"] == x and r["b_better"] == y and r["d"] == 0.5
    assert r["q1"] == pytest.approx(0.55)
    assert r["llr"] == pytest.approx(llr, abs=1e-6)
    assert r["bounds"] == pytest.approx([-LN19, LN19], abs=1e-6)
    assert r["verdict"] == verdict
    assert r["wins_a"] == x + 20 and r["wins_b"] == y + 20
    assert r["score_a"] == pytest.approx((x + 20) / 100) and r["diff"] == pytest.approx((x - y) / 100)
    # AlphaDefect's interval: se^2 = ((x + y) / n - diff^2) / (n - 1)
    se = math.sqrt((0.5 - ((x - y) / 100) ** 2) / 99)
    assert r["ci95"] == pytest.approx([(x - y) / 100 - 1.96 * se, (x - y) / 100 + 1.96 * se], abs=1e-5)


def test_discordance_floor_and_q1_cap():
    # d = 4/100 is floored at 0.1: q1 = 0.5 + 0.05 / 0.2 = 0.75, LLR = 3 ln 1.5 + ln 0.5
    a, b = pairs(3, 1, both=0, neither=96)
    r = sprt(a, b, delta=0.05)
    assert r["d"] == 0.04 and r["q1"] == 0.75
    assert r["llr"] == pytest.approx(3 * math.log(1.5) + math.log(0.5), abs=1e-6)          # 0.52325
    # delta = 0.3, d = 0.1: q1 = 2.0, capped at 0.95; LLR = 5 ln 1.9 = 3.20927 -> H1
    a, b = pairs(5, 0, both=0, neither=45)
    r = sprt(a, b, delta=0.3)
    assert r["q1"] == 0.95 and r["llr"] == pytest.approx(5 * math.log(1.9), abs=1e-6) and r["verdict"] == "H1"


def test_fractional_scores_count_in_proportion():
    # multiplayer scores: a tie shares the win. x = 1 + 0.5 = 1.5, y = 0.5, n = 6, d = 1/3, delta = 0.1:
    # q1 = 0.5 + 0.1 / (2/3) = 0.65, LLR = 1.5 ln 1.3 + 0.5 ln 0.7 = 0.215209
    a = [1, 0.5, 0, 1 / 3, 1, 0]
    b = [0, 0, 0.5, 1 / 3, 1, 0]
    r = sprt(a, b, delta=0.1)
    assert r["a_better"] == 1.5 and r["b_better"] == 0.5
    assert r["d"] == pytest.approx(1 / 3, abs=1e-6) and r["q1"] == pytest.approx(0.65)
    assert r["llr"] == pytest.approx(1.5 * math.log(1.3) + 0.5 * math.log(0.7), abs=1e-6)
    assert r["wins_a"] == 2 and r["wins_b"] == 1 and r["verdict"] == "undecided"


def test_identical_players_never_accept_h1():
    a = [1, 0, 1, 1, 0] * 40
    r = sprt(a, a, delta=0.03)
    assert r["llr"] == 0 and r["verdict"] == "undecided" and r["diff"] == 0 and r["ci95"] == [0, 0]


def test_bad_input():
    with pytest.raises(ValueError):
        sprt([1, 0], [1], delta=0.05)
    with pytest.raises(ValueError):
        sprt([1], [0], delta=0)
    with pytest.raises(ValueError):
        sprt([1], [0], delta=0.05, alpha=0)


def sequential(rng, pa: float, pb: float, delta: float, batch: int = 50, max_games: int = 3000) -> str:
    """The batched procedure on independent Bernoulli wins: test after every batch until decided."""
    a = rng.random(max_games) < pa
    b = rng.random(max_games) < pb
    for n in range(batch, max_games + 1, batch):
        v = sprt(a[:n], b[:n], delta)["verdict"]
        if v != "undecided":
            return v
    return "undecided"


def test_verdicts_on_synthetic_data():
    rng = np.random.default_rng(7)
    assert sequential(rng, 0.70, 0.40, delta=0.05) == "H1"       # A clearly better
    assert sequential(rng, 0.40, 0.70, delta=0.05) == "H0"       # A clearly worse: not better
    assert sequential(rng, 0.50, 0.50, delta=0.10) == "H0"       # no difference, enough games to say so


def test_error_rates_of_the_batched_procedure():
    """Under H0 (no difference) H1 is accepted rarely; under H1 (a difference of delta) H0 is accepted rarely.
    Nominal alpha = beta = 0.05; the plug-in discordance and testing in batches make the rates approximate."""
    rng = np.random.default_rng(11)
    runs = 200
    h0 = [sequential(rng, 0.5, 0.5, delta=0.1) for _ in range(runs)]
    h1 = [sequential(rng, 0.55, 0.45, delta=0.1) for _ in range(runs)]
    assert h0.count("H1") / runs < 0.08, h0.count("H1")
    assert h1.count("H0") / runs < 0.10, h1.count("H0")
    assert h0.count("H0") > 0.85 * runs and h1.count("H1") > 0.85 * runs


def test_pair_scores_by_seed_and_seat():
    def g(seed, win, score=None, seat=0, players=1, result=None):
        return GameResult(seed, {}, win, (1 if win else 0) if result is None else result, 10, seat=seat,
                          players=players, score=float(win) if score is None else score)
    a = [g(1, True), g(2, False), g(3, True, result=-1), g(4, True)]
    b = [g(4, False), g(2, True), g(1, True), g(3, False)]
    seeds, sa, sb = pair_scores(a, b)
    assert seeds == [1, 2, 3, 4] and sa == [1, 0, 0, 1] and sb == [1, 1, 0, 0]      # an error scores 0
    # multiplayer: the seat's score (a share for a tie), and the seats must match
    a = [g(0, False, 0.5, seat=0, players=3), g(1, True, 1.0, seat=1, players=3)]
    b = [g(0, False, 0.0, seat=0, players=3), g(1, False, 0.0, seat=1, players=3), g(9, True, seat=0, players=3)]
    assert pair_scores(a, b) == ([0, 1], [0.5, 1.0], [0.0, 0.0])
    with pytest.raises(ValueError, match="same seat"):
        pair_scores(a, [g(0, False, 0.0, seat=2, players=3)])
