"""Reusable simulator input and result buffers for a fixed group of environments."""
from alphaarena.data import Frame, Json
from alphaarena.sim import Sim
from .backend import FrameBuffers, BatchOutcomes


struct Batch(Movable):
    var native_handle: Int
    var ids: List[Int32]
    var actions: List[Int32]
    var outcomes: BatchOutcomes
    var frames: FrameBuffers
    var fallback_frames: List[Frame]

    def __init__(out self, sim: Sim, count: Int) raises:
        if count <= 0 or count > sim.n_envs:
            raise Error("Batch size must fit the simulator")
        self.native_handle = sim.native.value().sim if sim.native else 0
        self.ids = List[Int32](capacity=count)
        for env in range(count):
            self.ids.append(Int32(env))
        self.actions = List[Int32](length=count, fill=0)
        self.outcomes = BatchOutcomes(sim.schema, count)
        self.frames = FrameBuffers(sim.schema, count)
        self.fallback_frames = []

    def reset(
        self,
        mut sim: Sim,
        ids: List[Int32],
        seeds: List[UInt64],
        settings: Json,
    ) raises:
        if len(ids) != len(seeds) or len(ids) > sim.n_envs:
            raise Error("Reset IDs and seeds must match")
        if len(ids) == 0:
            return
        if sim.native:
            var start = sim.start_call()
            sim.native.value().reset_many(ids, seeds, settings)
            sim.record_call(start)
        else:
            for row in range(len(ids)):
                sim.reset(Int(ids[row]), Int(seeds[row]), settings)

    def check_rows(self, sim: Sim) raises:
        if len(self.ids) > len(self.frames.to_play) or len(self.ids) > len(
            self.actions
        ):
            raise Error("Batch exceeds its buffer capacity")
        if sim.native and sim.native.value().sim != self.native_handle:
            raise Error("Batch buffers belong to another simulator")

    def observe(mut self, mut sim: Sim) raises:
        self.check_rows(sim)
        self.fallback_frames.clear()
        if sim.native and not sim.json_frames:
            var start = sim.start_call()
            sim.native.value().observe_many(self.ids, self.frames)
            sim.record_call(start)
        else:
            for row in range(len(self.ids)):
                var frame = sim.frame(Int(self.ids[row]))
                self.frames.to_play[row] = Int32(frame.to_play)
                self.frames.action_count[row] = Int32(len(frame.action_type))
                self.fallback_frames.append(frame^)

    def frame(self, row: Int) raises -> Frame:
        if len(self.fallback_frames) != 0:
            return self.fallback_frames[row].copy()
        return self.frames.frame(row)

    def reference(mut self, mut sim: Sim) raises:
        self.check_rows(sim)
        sim.need("reference_bot")
        if sim.native:
            sim.native.value().reference_many(self.ids, self.actions)
        else:
            for row in range(len(self.ids)):
                self.actions[row] = Int32(sim.reference(Int(self.ids[row])))

    def step(mut self, mut sim: Sim) raises:
        self.check_rows(sim)
        if sim.native:
            var start = sim.start_call()
            sim.native.value().step_many(self.ids, self.actions, self.outcomes)
            sim.record_call(start)
        else:
            for row in range(len(self.ids)):
                var outcome = sim.step(
                    Int(self.ids[row]), Int(self.actions[row])
                )
                self.outcomes.done[row] = UInt8(Int(outcome.done))
                self.outcomes.status[row] = Int8(outcome.status)
                for i in range(self.outcomes.players):
                    self.outcomes.scores[
                        row * self.outcomes.players + i
                    ] = outcome.scores[i]
                for i in range(self.outcomes.scalar_width):
                    self.outcomes.scalars[
                        row * self.outcomes.scalar_width + i
                    ] = outcome.scalars[i]
