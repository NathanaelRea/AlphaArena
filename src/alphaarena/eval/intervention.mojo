"""Per-game, observation-only controls for paired evaluation."""

from alphaarena.data import Json
from alphaarena.sim import Sim


struct Intervention(Copyable, Movable):
    var spec: Json
    var mode: String
    var first: Int
    var moves: Int
    var fight: Int
    var last_damage: Int
    var hp: Float32

    def __init__(out self, plan: Json, seed: Int):
        self.mode = plan["mode"].s()
        self.spec = plan["branches"][String(seed)] if self.mode == "branch" else plan.copy()
        self.first = -1
        self.moves = 0
        self.fight = -1
        self.last_damage = 1
        self.hp = 0

    def override(mut self, mut sim: Sim, env: Int, step: Int) raises -> Int:
        if self.mode == "":
            return -1
        if self.mode == "branch":
            if self.spec["step"].i(-1) != step:
                return -1
            var action = self.spec["action"].i(-1)
            if action < 0 or action >= len(sim.frame(env).action_id):
                raise Error("illegal branch action")
            self.first = step
            self.moves += 1
            return action
        # Deckbuilder v2 public player.turn, player.fights_won and enemy.hp.
        var frame = sim.frame(env)
        var turn = Int(frame.entities[0].fields[13])
        var fight = Int(frame.entities[0].fields[14])
        var hp = Float32(0)
        ref enemies = frame.entities[2]
        for i in range(len(enemies.ids)):
            hp += enemies.fields[i * (len(enemies.fields) // len(enemies.ids))]
        if fight != self.fight:
            self.fight = fight
            self.last_damage = 1
        elif hp < self.hp:
            self.last_damage = turn
        self.hp = hp
        if self.first < 0:
            if self.mode == "permanent":
                if turn < self.spec["turn"].i(10):
                    return -1
            elif not turn or turn - self.last_damage < self.spec["turns"].i():
                return -1
            self.first = step
        if self.mode == "one-fight" and (not turn or not len(enemies.ids)):
            self.mode = ""
            return -1
        self.moves += 1
        return sim.reference(env)

    def report(self) -> Json:
        var out = Json.obj()
        out.set("first_step", Json(self.first))
        out.set("moves", Json(self.moves))
        return out^
