from alphaarena.data import Outcome
from std.math import isfinite


def check_outcome(outcome: Outcome, players: Int, shared: Bool = False) raises:
    if outcome.status != 0:
        raise Error(String("Unexpected game error: ", outcome.error))
    var sum = Float32(0)
    var winner = Float32(0)
    for seat in range(len(outcome.scores)):
        var score = outcome.scores[seat]
        if (
            not isfinite(score)
            or score < 0
            or score > 1
            or ((seat >= players or not outcome.done) and score != 0)
        ):
            raise Error("Invalid outcome score")
        if shared and seat < players and (score != outcome.scores[0] or (score != 0 and score != 1)):
            raise Error("Shared rewards require identical binary scores")
        if score > 0:
            if winner != 0 and abs(score - winner) > 0.00001:
                raise Error("Outcome winners have unequal scores")
            winner = score
        sum += score
    if not shared and sum != 0 and abs(sum - 1) > 0.00001:
        raise Error("Outcome scores must sum to zero or one")
    var width = len(outcome.scalars) // len(outcome.scores)
    for i in range(len(outcome.scalars)):
        var value = outcome.scalars[i]
        if not isfinite(value) or (
            (not outcome.done or i >= players * width) and value != 0
        ):
            raise Error("Invalid outcome scalar")


