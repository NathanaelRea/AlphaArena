"""The deterministic single-player card duel simulator."""
from std.collections import Array
from alphaarena.data import Frame, Entities, Outcome
from .game import Action, append_entity, append_actions
from .rng import draw, mix


def schema_json() -> String:
    return """
{
  "protocol_version": 1,
  "game": "toy_duel",
  "game_version": "1",
  "capabilities": [
    "deterministic_seed",
    "snapshot_restore",
    "reference_bot",
    "json_frames",
    "describe",
    "sample_hidden",
    "state_key",
    "observation_key",
    "terminal_proof",
    "heuristic_value"
  ],
  "name_lists": {
    "card": [
      "strike",
      "guard",
      "heavy"
    ],
    "monster": [
      "slime",
      "goblin",
      "brute"
    ]
  },
  "settings": [
    {
      "name": "difficulty",
      "kind": "int",
      "min": 0,
      "max": 2,
      "default": 0
    }
  ],
  "entity_types": [
    {
      "name": "player",
      "capacity": 1,
      "fields": [
        {
          "name": "hp",
          "kind": "float",
          "norm": {
            "kind": "scale",
            "scale": 30
          }
        },
        {
          "name": "block",
          "kind": "float",
          "norm": {
            "kind": "scale",
            "scale": 10
          }
        },
        {
          "name": "energy",
          "kind": "float",
          "norm": "none"
        },
        {
          "name": "turn",
          "kind": "float",
          "norm": {
            "kind": "scale",
            "scale": 10
          }
        },
        {
          "name": "difficulty",
          "kind": "cat",
          "size": 3,
          "description": "the difficulty setting"
        },
        {
          "name": "incoming",
          "kind": "float",
          "norm": {
            "kind": "scale",
            "scale": 10
          },
          "hint_group": "previews",
          "description": "damage the monsters deal at the end of this turn, after block"
        }
      ]
    },
    {
      "name": "card",
      "capacity": 4,
      "names": "card",
      "fields": [
        {
          "name": "cost",
          "kind": "float",
          "norm": "none"
        },
        {
          "name": "power",
          "kind": "float",
          "norm": {
            "kind": "scale",
            "scale": 10
          }
        }
      ]
    },
    {
      "name": "enemy",
      "capacity": 2,
      "names": "monster",
      "fields": [
        {
          "name": "hp",
          "kind": "float",
          "norm": {
            "kind": "scale",
            "scale": 20
          }
        },
        {
          "name": "intent",
          "kind": "float",
          "norm": {
            "kind": "scale",
            "scale": 10
          },
          "description": "damage dealt at the end of this turn"
        },
        {
          "name": "protects",
          "kind": "ref",
          "target": "enemy",
          "description": "the enemy this one protects (damage to it is halved), or -1"
        },
        {
          "name": "next_intent",
          "kind": "float",
          "norm": {
            "kind": "scale",
            "scale": 10
          },
          "privileged": true,
          "description": "next turn's intent (hidden from the player)"
        }
      ]
    }
  ],
  "action_fields": [
    {
      "name": "damage",
      "kind": "float",
      "norm": {
        "kind": "scale",
        "scale": 10
      },
      "hint_group": "previews",
      "description": "damage this action deals to its target"
    }
  ],
  "action_types": [
    {
      "name": "end_turn",
      "slots": []
    },
    {
      "name": "play",
      "slots": [
        {
          "name": "card",
          "target": "card"
        },
        {
          "name": "target",
          "target": "enemy",
          "optional": true
        }
      ]
    }
  ],
  "max_actions": 9,
  "outcome": {
    "scalars": [
      {
        "name": "turns"
      },
      {
        "name": "hp_left"
      }
    ]
  }
}
"""


def COST(index: Int) -> Int:
    var values: Array[Int, 3] = [1, 1, 2]
    return values[index]


def POWER(index: Int) -> Int:
    var values: Array[Int, 3] = [4, 5, 9]
    return values[index]


def HEALTH(index: Int) -> Int:
    var values: Array[Int, 3] = [12, 16, 22]
    return values[index]


def LOW(index: Int) -> Int:
    var values: Array[Int, 3] = [3, 2, 0]
    return values[index]


def HIGH(index: Int) -> Int:
    var values: Array[Int, 3] = [6, 9, 14]
    return values[index]


@fieldwise_init
struct Enemy(Copyable, Movable):
    var kind: Int
    var hp: Int
    var intent: Int
    var next_intent: Int
    var protects: Int


struct Duel(Copyable, Movable):
    var rng: UInt64
    var difficulty: Int
    var hp: Int
    var block: Int
    var energy: Int
    var turn: Int
    var enemies: List[Enemy]
    var hand: List[Int]
    var done: Bool
    var won: Bool
    var actions: List[Action]

    def __init__(out self, seed: UInt64, difficulty: Int):
        self.rng = seed
        self.difficulty = difficulty
        self.hp = 30
        self.block = 0
        self.energy = 3
        self.turn = 1
        self.enemies = []
        self.hand = []
        self.done = False
        self.won = False
        self.actions = []
        for _ in range(2):
            var kind = draw(self.rng, 3)
            self.enemies.append(
                Enemy(kind, HEALTH(kind) + 3 * difficulty, 0, 0, -1)
            )
        for i in range(2):
            var kind = self.enemies[i].kind
            var first = self.roll(kind)
            self.enemies[i].intent = first
            var second = self.roll(kind)
            self.enemies[i].next_intent = second
        if draw(self.rng, 2) != 0:
            self.enemies[1].protects = 0
        self.start_turn()
        self.refresh()

    def roll(mut self, kind: Int) -> Int:
        return (
            LOW(kind)
            + draw(self.rng, HIGH(kind) - LOW(kind) + 1)
            + self.difficulty
        )

    def start_turn(mut self):
        self.block = 0
        self.energy = 3
        self.hand.clear()
        for _ in range(4):
            var roll = draw(self.rng, 20)
            self.hand.append(0 if roll < 9 else (1 if roll < 16 else 2))

    def alive(self) -> List[Int]:
        var alive = List[Int]()
        for i in range(2):
            if self.enemies[i].hp > 0:
                alive.append(i)
        return alive^

    def incoming(self) -> Int:
        var damage = 0
        for enemy in self.enemies:
            if enemy.hp > 0:
                damage += enemy.intent
        return max(0, damage - self.block)

    def end_turn(mut self):
        self.hp -= self.incoming()
        self.turn += 1
        if self.hp <= 0 or self.turn > 10:
            self.done = True
            self.actions.clear()
            return
        for i in self.alive():
            self.enemies[i].intent = self.enemies[i].next_intent
            var roll = self.roll(self.enemies[i].kind)
            self.enemies[i].next_intent = roll
        self.start_turn()

    def refresh(mut self):
        while not self.done:
            self.actions.clear()
            var alive = self.alive()
            for index in range(len(self.hand)):
                var card = self.hand[index]
                if COST(card) > self.energy:
                    continue
                if card == 1:
                    self.actions.append(Action(1, 0, index, -1, 0, -1))
                else:
                    for target in range(len(alive)):
                        var enemy = alive[target]
                        var damage = POWER(card)
                        for protector in alive:
                            if self.enemies[protector].protects == enemy:
                                damage //= 2
                        self.actions.append(
                            Action(1, 0, index, target, damage, enemy)
                        )
            if len(self.actions) > 0:
                self.actions.append(Action(0, 0, -1, -1, 0, -1))
                return
            self.end_turn()

    def apply(mut self, index: Int):
        var action = self.actions[index].copy()
        if action.kind == 0:
            self.end_turn()
        else:
            var card = self.hand.pop(action.first)
            self.energy -= COST(card)
            if card == 1:
                self.block += POWER(card)
            else:
                self.enemies[action.target].hp -= action.value
                if len(self.alive()) == 0:
                    self.done = True
                    self.won = True
                    self.actions.clear()
        self.refresh()

    def reference(self) -> Int:
        var guard = -1
        var best = -1
        var best_kill = False
        var best_damage = 0
        var best_hp = 0
        for i in range(len(self.actions)):
            ref action = self.actions[i]
            if action.kind != 1:
                continue
            if action.target < 0:
                if guard < 0:
                    guard = i
                continue
            var hp = self.enemies[action.target].hp
            var kill = action.value >= hp
            var damage = 2 * action.value // COST(self.hand[action.first])
            if (
                best < 0
                or (kill and not best_kill)
                or (
                    kill == best_kill
                    and (
                        damage > best_damage
                        or (damage == best_damage and hp < best_hp)
                    )
                )
            ):
                best = i
                best_kill = kill
                best_damage = damage
                best_hp = hp
        if guard >= 0 and self.incoming() >= 6:
            return guard
        if best >= 0:
            return best
        if guard >= 0 and self.incoming() > 0:
            return guard
        return len(self.actions) - 1

    def frame(self, fault: String) -> Frame:
        var frame = Frame()
        var player = Entities()
        var cards = Entities()
        var enemies = Entities()
        if not self.done:
            append_entity(
                player,
                0,
                [
                    self.hp,
                    self.block,
                    self.energy,
                    self.turn,
                    self.difficulty,
                    self.incoming(),
                ],
            )
            for card in self.hand:
                append_entity(cards, card, [COST(card), POWER(card)])
            var alive = self.alive()
            for i in range(len(alive)):
                ref enemy = self.enemies[alive[i]]
                var protects = -1
                for target in range(len(alive)):
                    if enemy.protects == alive[target]:
                        protects = target
                if fault == "invalid_frame" and self.turn >= 2 and i == 0:
                    protects = 5
                append_entity(
                    enemies,
                    enemy.kind,
                    [enemy.hp, enemy.intent, protects, enemy.next_intent],
                )
            append_actions(frame, self.actions)
        frame.entities.append(player^)
        frame.entities.append(cards^)
        frame.entities.append(enemies^)
        return frame^

    # ---- planning capabilities (docs/protocol.md section 5.4) --------------------------------

    def resample(mut self, seed: UInt64):
        """Draw again what the player cannot see: each living enemy's already-rolled next intent
        and all later chance. Uses the public state and `seed` only."""
        self.rng = seed
        for i in self.alive():
            var roll = self.roll(self.enemies[i].kind)
            self.enemies[i].next_intent = roll

    def key(self, observation: Bool) -> UInt64:
        """A hash of the state; with `observation`, of what the player sees (no next intents, no
        generator)."""
        var h = UInt64(0xCBF29CE484222325)
        for value in [
            self.difficulty,
            self.hp,
            self.block,
            self.energy,
            self.turn,
            Int(self.done),
            Int(self.won),
        ]:
            h = mix(h, value)
        for enemy in self.enemies:
            h = mix(h, enemy.kind)
            h = mix(h, enemy.hp)
            h = mix(h, enemy.intent)
            h = mix(h, enemy.protects)
            if not observation:
                h = mix(h, enemy.next_intent)
        h = mix(h, len(self.hand))
        for card in self.hand:
            h = mix(h, card)
        if not observation:
            h = mix(h, Int(self.rng >> 32))
            h = mix(h, Int(self.rng & UInt64(0xFFFFFFFF)))
        return max(h, UInt64(1))

    def proof(self) -> List[Float32]:
        """A certain loss: even the most damage the remaining turns allow (13 a turn, the 3 energy
        spent on a heavy and a strike) cannot kill what is left. Otherwise unknown."""
        var left = 0
        for enemy in self.enemies:
            left += max(enemy.hp, 0)
        if not self.done and (11 - self.turn) * 13 < left:
            return [Float32(0)]
        return List[Float32]()

    def heuristic(self) -> List[Float32]:
        """A crude public estimate: health kept against enemy health left."""
        var left = 0
        var full = 0
        for enemy in self.enemies:
            left += max(enemy.hp, 0)
            full += HEALTH(enemy.kind) + 3 * self.difficulty
        var value = 0.5 + 0.5 * (
            Float64(max(self.hp, 0)) / 30.0 - Float64(left) / Float64(full)
        )
        return [Float32(min(1.0, max(0.0, value)))]

    def outcome(self) -> Outcome:
        var outcome = Outcome()
        outcome.done = self.done
        outcome.scores.append(Float32(Int(self.done and self.won)))
        outcome.scalars.append(Float32(min(self.turn, 10) if self.done else 0))
        outcome.scalars.append(Float32(max(self.hp, 0) if self.done else 0))
        return outcome^

    def describe(self) -> String:
        if self.done:
            return String(
                "won" if self.won else "lost",
                " on turn ",
                min(self.turn, 10),
                ", hp ",
                max(self.hp, 0),
            )
        var result = String(
            "turn ",
            self.turn,
            "/10  hp ",
            self.hp,
            "  block ",
            self.block,
            "  energy ",
            self.energy,
            "  difficulty ",
            self.difficulty,
            "  incoming ",
            self.incoming(),
        )
        var monsters: List[String] = ["slime", "goblin", "brute"]
        var cards: List[String] = ["strike", "guard", "heavy"]
        var alive = self.alive()
        for i in range(len(alive)):
            ref enemy = self.enemies[alive[i]]
            result += String(
                "\nenemy ",
                i,
                ": ",
                monsters[enemy.kind],
                " hp ",
                enemy.hp,
                " intent ",
                enemy.intent,
                " (next ",
                enemy.next_intent,
                ")",
            )
            if enemy.protects >= 0 and self.enemies[enemy.protects].hp > 0:
                result += String(
                    "  protects ", monsters[self.enemies[enemy.protects].kind]
                )
        var hand = List[String]()
        for card in self.hand:
            hand.append(String(cards[card], "(", COST(card), ")"))
        result += String("\nhand: ", String(", ").join(hand))
        for i in range(len(self.actions)):
            ref action = self.actions[i]
            result += String("\n  [", i, "] ")
            if action.kind == 0:
                result += "end turn"
            else:
                result += cards[self.hand[action.first]]
                if action.target >= 0:
                    result += String(
                        " -> ",
                        monsters[self.enemies[action.target].kind],
                        " (",
                        action.value,
                        " damage)",
                    )
        return result^
