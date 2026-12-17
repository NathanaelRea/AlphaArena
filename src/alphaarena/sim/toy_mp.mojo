"""The deterministic multiplayer gem-trading simulator."""
from alphaarena.data import Frame, Entities, Outcome
from .game import Action, append_entity, append_actions
from .rng import draw


def schema_json() -> String:
    return """
{
  "protocol_version": 1,
  "game": "toy_market",
  "game_version": "1",
  "capabilities": [
    "deterministic_seed",
    "snapshot_restore",
    "reference_bot",
    "json_frames",
    "describe"
  ],
  "players": {
    "min": 2,
    "max": 4
  },
  "settings": [
    {
      "name": "players",
      "kind": "int",
      "min": 2,
      "max": 4,
      "default": 3
    }
  ],
  "name_lists": {
    "gem": [
      "amber",
      "jade",
      "onyx"
    ]
  },
  "entity_types": [
    {
      "name": "table",
      "capacity": 1,
      "fields": [
        {
          "name": "round",
          "kind": "float",
          "norm": {
            "kind": "scale",
            "scale": 8
          }
        },
        {
          "name": "rounds_left",
          "kind": "float",
          "norm": {
            "kind": "scale",
            "scale": 8
          },
          "description": "rounds after this one"
        },
        {
          "name": "players",
          "kind": "cat",
          "size": 5,
          "description": "the players setting"
        },
        {
          "name": "answering",
          "kind": "bool",
          "description": "the acting seat is answering an offer"
        },
        {
          "name": "offered",
          "kind": "bool",
          "description": "this turn's offer has been made"
        }
      ]
    },
    {
      "name": "seat",
      "capacity": 4,
      "fields": [
        {
          "name": "rel",
          "kind": "cat",
          "size": 4,
          "description": "0 = the acting seat, 1 = the next seat in turn order, ..."
        },
        {
          "name": "points",
          "kind": "float",
          "norm": {
            "kind": "scale",
            "scale": 50
          }
        },
        {
          "name": "gems",
          "kind": "float",
          "norm": {
            "kind": "scale",
            "scale": 10
          },
          "description": "gems in hand (public; which colors is hidden)"
        },
        {
          "name": "to_move",
          "kind": "bool",
          "description": "it is this seat's turn"
        },
        {
          "name": "turns_left",
          "kind": "float",
          "norm": {
            "kind": "scale",
            "scale": 8
          },
          "description": "turns this seat has yet to start"
        },
        {
          "name": "stolen",
          "kind": "float",
          "norm": {
            "kind": "scale",
            "scale": 5
          },
          "description": "gems this seat lost to thieves"
        },
        {
          "name": "amber",
          "kind": "float",
          "norm": {
            "kind": "scale",
            "scale": 5
          },
          "privileged": true,
          "description": "the seat's hidden hand: amber gems"
        },
        {
          "name": "jade",
          "kind": "float",
          "norm": {
            "kind": "scale",
            "scale": 5
          },
          "privileged": true,
          "description": "the seat's hidden hand: jade gems"
        },
        {
          "name": "onyx",
          "kind": "float",
          "norm": {
            "kind": "scale",
            "scale": 5
          },
          "privileged": true,
          "description": "the seat's hidden hand: onyx gems"
        }
      ]
    },
    {
      "name": "hold",
      "capacity": 3,
      "names": "gem",
      "description": "the acting seat's own piles",
      "fields": [
        {
          "name": "count",
          "kind": "float",
          "norm": {
            "kind": "scale",
            "scale": 5
          }
        },
        {
          "name": "value",
          "kind": "float",
          "norm": {
            "kind": "scale",
            "scale": 25
          },
          "hint_group": "previews",
          "description": "points for cashing this pile now"
        },
        {
          "name": "largest",
          "kind": "bool",
          "hint_group": "previews",
          "description": "the pile a thief would take"
        }
      ]
    },
    {
      "name": "offer",
      "capacity": 1,
      "description": "the offer the acting seat is answering",
      "fields": [
        {
          "name": "receive",
          "kind": "cat",
          "names": "gem",
          "description": "the gem the actor would get"
        },
        {
          "name": "pay",
          "kind": "cat",
          "names": "gem",
          "description": "the gem the actor would give"
        },
        {
          "name": "from",
          "kind": "ref",
          "target": "seat",
          "description": "the seat making the offer"
        }
      ]
    }
  ],
  "action_fields": [
    {
      "name": "points",
      "kind": "float",
      "norm": {
        "kind": "scale",
        "scale": 25
      },
      "hint_group": "previews",
      "description": "points this action scores"
    }
  ],
  "action_types": [
    {
      "name": "cash",
      "slots": [
        {
          "name": "pile",
          "target": "hold"
        }
      ]
    },
    {
      "name": "offer",
      "names": "gem",
      "description": "id: the gem wanted in return",
      "slots": [
        {
          "name": "give",
          "target": "hold"
        },
        {
          "name": "to",
          "target": "seat"
        }
      ]
    },
    {
      "name": "pass",
      "slots": []
    },
    {
      "name": "accept",
      "slots": [
        {
          "name": "offer",
          "target": "offer"
        }
      ]
    },
    {
      "name": "refuse",
      "slots": [
        {
          "name": "offer",
          "target": "offer"
        }
      ]
    }
  ],
  "max_actions": 22,
  "outcome": {
    "scalars": [
      {
        "name": "points"
      },
      {
        "name": "stolen"
      }
    ]
  }
}
"""


struct Market(Copyable, Movable):
    var rng: UInt64
    var n: Int
    var hands: List[Int]
    var points: List[Int]
    var stolen: List[Int]
    var round: Int
    var seat: Int
    var to_play: Int
    var answering: Bool
    var offered: Bool
    var offer_to: Int
    var give: Int
    var want: Int
    var done: Bool
    var actions: List[Action]

    def __init__(out self, seed: UInt64, players: Int):
        self.rng = seed
        self.n = players
        self.hands = List[Int](length=players * 3, fill=0)
        self.points = List[Int](length=players, fill=0)
        self.stolen = List[Int](length=players, fill=0)
        self.round = 1
        self.seat = 0
        self.to_play = 0
        self.answering = False
        self.offered = False
        self.offer_to = 0
        self.give = 0
        self.want = 0
        self.done = False
        self.actions = []
        for seat in range(players):
            for _ in range(2):
                var gem = draw(self.rng, 3)
                self.hands[seat * 3 + gem] += 1
        self.start_turn()
        self.refresh()

    def largest(self, seat: Int) -> Int:
        var best = -1
        var count = 0
        for color in range(3):
            var size = self.hands[seat * 3 + color]
            if size > count:
                count = size
                best = color
        return best

    def start_turn(mut self):
        if draw(self.rng, 8) == 0:
            var color = self.largest(self.seat)
            if color >= 0:
                var index = self.seat * 3 + color
                self.stolen[self.seat] += self.hands[index]
                self.hands[index] = 0
        else:
            for _ in range(2):
                var gem = draw(self.rng, 3)
                self.hands[self.seat * 3 + gem] += 1
        self.offered = False

    def end_turn(mut self):
        self.seat += 1
        if self.seat == self.n:
            self.seat = 0
            self.round += 1
            if self.round > 8:
                self.done = True
                self.actions.clear()
                self.to_play = 0
                return
        self.start_turn()

    def refresh(mut self):
        self.actions.clear()
        if self.answering:
            self.to_play = self.offer_to
            if self.hands[self.offer_to * 3 + self.want] > 0:
                self.actions.append(Action(3, 0, 0, -1, 0, 0))
            self.actions.append(Action(4, 0, 0, -1, 0, 0))
            return
        self.to_play = self.seat
        var held = List[Int]()
        for color in range(3):
            var count = self.hands[self.seat * 3 + color]
            if count > 0:
                self.actions.append(
                    Action(0, 0, len(held), -1, count * count, color)
                )
                held.append(color)
        if not self.offered:
            for index in range(len(held)):
                for want in range(3):
                    if want != held[index]:
                        for relative in range(1, self.n):
                            self.actions.append(
                                Action(1, want, index, relative, 0, held[index])
                            )
        self.actions.append(Action(2, 0, -1, -1, 0, 0))

    def apply(mut self, index: Int):
        var action = self.actions[index].copy()
        if action.kind == 0:
            self.points[self.seat] += action.value
            self.hands[self.seat * 3 + action.target] = 0
            self.end_turn()
        elif action.kind == 2:
            self.end_turn()
        elif action.kind == 1:
            self.offer_to = (self.seat + action.second) % self.n
            self.give = action.target
            self.want = action.id
            self.offered = True
            self.answering = True
        else:
            if action.kind == 3:
                self.hands[self.seat * 3 + self.give] -= 1
                self.hands[self.offer_to * 3 + self.give] += 1
                self.hands[self.offer_to * 3 + self.want] -= 1
                self.hands[self.seat * 3 + self.want] += 1
            self.answering = False
        if not self.done:
            self.refresh()

    def reference(self) -> Int:
        if self.answering:
            var count = self.hands[self.offer_to * 3 + self.want]
            if count > 0 and self.hands[self.offer_to * 3 + self.give] >= count:
                return 0
            return len(self.actions) - 1
        var large = self.largest(self.seat)
        if large < 0:
            return len(self.actions) - 1
        var count = self.hands[self.seat * 3 + large]
        if count >= 3 or self.round == 8:
            for index in range(len(self.actions)):
                ref action = self.actions[index]
                if action.kind == 0 and action.target == large:
                    return index
        if count >= 2 and not self.offered:
            for index in range(len(self.actions)):
                ref action = self.actions[index]
                if (
                    action.kind == 1
                    and action.id == large
                    and action.second == 1
                    and self.hands[self.seat * 3 + action.target] == 1
                ):
                    return index
        return len(self.actions) - 1

    def frame(self, fault: String) -> Frame:
        var frame = Frame()
        var table = Entities()
        var seats = Entities()
        var hold = Entities()
        var offer = Entities()
        if self.done:
            if fault == "final_to_play":
                frame.to_play = self.n - 1
        else:
            var actor = self.to_play
            frame.to_play = (
                self.n if fault == "to_play" and self.round >= 2 else actor
            )
            append_entity(
                table,
                0,
                [
                    self.round,
                    8 - self.round,
                    self.n,
                    Int(self.answering),
                    Int(self.offered),
                ],
            )
            for relative in range(self.n):
                var seat = (actor + relative) % self.n
                var start = seat * 3
                var rel = (
                    7 if fault == "invalid_frame"
                    and self.round >= 2
                    and relative == 0 else relative
                )
                append_entity(
                    seats,
                    0,
                    [
                        rel,
                        self.points[seat],
                        self.hands[start]
                        + self.hands[start + 1]
                        + self.hands[start + 2],
                        Int(seat == self.seat),
                        8 - self.round + Int(seat > self.seat),
                        self.stolen[seat],
                        self.hands[start],
                        self.hands[start + 1],
                        self.hands[start + 2],
                    ],
                )
            var large = self.largest(actor)
            for color in range(3):
                var count = self.hands[actor * 3 + color]
                if count > 0:
                    append_entity(
                        hold, color, [count, count * count, Int(color == large)]
                    )
            if self.answering:
                append_entity(
                    offer,
                    0,
                    [
                        self.give,
                        self.want,
                        (self.seat + self.n - actor) % self.n,
                    ],
                )
            append_actions(frame, self.actions)
        frame.entities.append(table^)
        frame.entities.append(seats^)
        frame.entities.append(hold^)
        frame.entities.append(offer^)
        return frame^

    def outcome(self, fault: String) -> Outcome:
        var outcome = Outcome()
        outcome.done = self.done
        var best = 0
        var winners = 0
        for score in self.points:
            best = max(best, score)
        for score in self.points:
            winners += Int(score == best)
        for seat in range(4):
            var score = Float32(0)
            var points = 0
            var stolen = 0
            if self.done and seat < self.n:
                var win = self.points[seat] == best
                score = (Float32(1) / Float32(winners)) if win else (
                    Float32(0.25) if fault == "scores" else Float32(0)
                )
                points = self.points[seat]
                stolen = self.stolen[seat]
            outcome.scores.append(score)
            outcome.scalars.append(Float32(points))
            outcome.scalars.append(Float32(stolen))
        return outcome^

    def describe(self) -> String:
        if self.done:
            var outcome = self.outcome("")
            var scores = List[String]()
            for seat in range(self.n):
                scores.append(String(outcome.scores[seat]))
            return String(
                "game over after 8 rounds: points ",
                self.points,
                ", scores [",
                String(", ").join(scores),
                "]",
            )
        var gems: List[String] = ["amber", "jade", "onyx"]
        var result = String(
            "round ", self.round, "/8, seat ", self.seat, "'s turn"
        )
        if self.offered:
            result += ", offer made"
        if self.answering:
            result += String(
                "; seat ",
                self.offer_to,
                " answers seat ",
                self.seat,
                "'s offer: ",
                gems[self.give],
                " for ",
                gems[self.want],
            )
        for seat in range(self.n):
            var marker = String(" *" if seat == self.to_play else "  ")
            result += String(
                "\nseat ",
                seat,
                marker,
                " points ",
                self.points[seat],
                "  hand amber ",
                self.hands[3 * seat],
                " jade ",
                self.hands[3 * seat + 1],
                " onyx ",
                self.hands[3 * seat + 2],
                "  stolen ",
                self.stolen[seat],
            )
        var fallback: List[String] = ["pass", "accept", "refuse"]
        for i in range(len(self.actions)):
            ref action = self.actions[i]
            result += String("\n  [", i, "] ")
            if action.kind == 0:
                result += String(
                    "cash ", gems[action.target], " (", action.value, " points)"
                )
            elif action.kind == 1:
                result += String(
                    "offer ",
                    gems[action.target],
                    " for ",
                    gems[action.id],
                    " to seat ",
                    (self.seat + action.second) % self.n,
                )
            else:
                result += fallback[action.kind - 2]
        return result^
