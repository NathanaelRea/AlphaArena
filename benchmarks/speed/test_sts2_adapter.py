"""Observation tests that need no game, .NET host, or external game code."""

import importlib.util
import struct
import tempfile
import unittest
from contextlib import closing
from pathlib import Path
from types import SimpleNamespace

if importlib.util.find_spec("numpy"):
    import numpy as np

    from . import sts2_adapter as adapter


@unittest.skipUnless(importlib.util.find_spec("numpy"), "requires the research extra")
class AdapterTests(unittest.TestCase):
    def test_trace_replay_and_live_verification(self):
        reset = struct.pack("<IIQi", 3, 1, 77, 0)
        frame = struct.pack("<IIi", 5, 1, 0)
        step = struct.pack("<IIii", 4, 1, 0, 2)
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp)
            records = [(reset, b""), (frame, b"state"), (step, b"outcome")]
            with closing(adapter.GameTrace(path, "record", True)) as trace:
                for data, reply in records:
                    trace.exchange(data, reply)
            with (
                closing(adapter.GameTrace(path, "record", True)) as trace,
                self.assertRaises(FileExistsError),
            ):
                trace.exchange(reset, b"")
            with closing(adapter.GameTrace(path, "verify", True)) as trace:
                trace.exchange(reset, b"")
                with self.assertRaisesRegex(ValueError, "game reply mismatch"):
                    trace.exchange(frame, b"other state")
            with closing(adapter.GameTrace(path, "replay", True)) as trace:
                for data, reply in records:
                    self.assertEqual(trace.exchange(data), reply)
                with self.assertRaisesRegex(ValueError, "missing game trace"):
                    trace.exchange(frame)
            with closing(adapter.GameTrace(path, "replay", True)) as trace:
                trace.exchange(reset)
                trace.exchange(frame)
                with self.assertRaisesRegex(ValueError, "request mismatch"):
                    trace.exchange(step[:-1] + b"x")
            file = path / "grouped" / "77.bin"
            file.write_bytes(file.read_bytes()[:-1])
            with closing(adapter.GameTrace(path, "replay", True)) as trace:
                trace.exchange(reset)
                trace.exchange(frame)
                with self.assertRaisesRegex(ValueError, "truncated game trace"):
                    trace.exchange(step)

    def observation(self):
        # Two selectable deck cards, two other deck cards, a monster with
        # a move/power, world state with encounter pool, two relics and a hand.
        rows = [
            (1, 0, -1),
            (2, 2, -1),
            (4, 7, -1),
            (4, 7, -1),
            (4, 7, -1),
            (4, 7, -1),
            (3, 2, 1),
            (10, 2, 1),
            (16, 0, -1),
            (5, 1, -1),
            (5, 1, -1),
            (4, 3, -1),
        ]
        ti = np.array(
            [(kind, i, zone, owner, 0) for i, (kind, zone, owner) in enumerate(rows)],
            dtype="<i4",
        )
        header = np.zeros(34, dtype="<i4")
        header[0], header[12] = 28, 17
        return SimpleNamespace(
            done=False,
            header=header,
            tok_ints=ti,
            tok_priv=np.zeros((len(rows), 2), dtype="<f4"),
            tok_feats=np.zeros((len(rows), 22), dtype="<f4"),
            cand_ints=np.array([[0, 2, 1, 0], [0, 3, -1, 0]], dtype="<i4"),
            cand_feats=np.zeros((2, 14), dtype="<f4"),
        )

    def test_groups_and_slot_targets(self):
        o = self.observation()
        groups, sizes = adapter.token_groups(o.tok_ints, o.cand_ints)
        self.assertEqual(groups, [1, 2, 0, 0, 5, 5, 2, 2, 1, 10, 10, 0])
        self.assertEqual(sizes.tolist(), [2, 3, 1, 1, 2, 2, 3, 3, 2, 2, 2, 1])
        for grouped in (True, False):
            buf = adapter.pack(o, 14, grouped)
            self.assertEqual(
                adapter.FRAME.unpack_from(buf),
                (adapter.MAGIC, len(buf), 2, 2, 0, 12, 1),
            )
            width = 30 if grouped else 28
            off = adapter.FRAME.size + 12 * 4
            if grouped:
                data = np.frombuffer(buf, dtype="<f4", offset=off, count=width * 12)
                self.assertEqual(data.reshape(-1, width)[:, 28].tolist(), groups)
                self.assertEqual(
                    data.reshape(-1, width)[:, 29].tolist(), sizes.tolist()
                )
            header = off + width * 12 * 4 + 4
            self.assertEqual(
                struct.unpack_from("<f", buf, header + adapter.COMBATS * 4), (3.0,)
            )
            slots = header + len(adapter.PUBLIC) * 4 + 16
            self.assertEqual(struct.unpack_from("<4i", buf, slots), (2, 1, 3, -1))
            self.assertEqual(o.header[12], 17)

    def test_reset_replies_can_arrive_out_of_order(self):
        ready = iter(
            [
                [(2, SimpleNamespace(combats_won=11))],
                [(0, SimpleNamespace(combats_won=7))],
                [(1, RuntimeError("invalid seed"))],
            ]
        )
        engine = SimpleNamespace(recv_ready=lambda: next(ready))
        pending, obs, wins = {0, 1, 2}, {}, {}
        adapter.finish_resets(engine, pending, obs, wins, [0])
        self.assertEqual(wins, {0: 7, 2: 11})
        self.assertEqual(pending, {1})
        adapter.finish_resets(engine, pending, obs, wins, [2])
        self.assertEqual(obs[2].combats_won, 11)
        with self.assertRaisesRegex(RuntimeError, "invalid seed"):
            adapter.finish_resets(engine, pending, obs, wins, [1])

    def test_privacy_and_terminal(self):
        o = self.observation()
        for kind in (17, 20):
            o.tok_ints[5, 0] = kind
            for grouped in (True, False):
                with self.assertRaisesRegex(ValueError, "future-content"):
                    adapter.pack(o, 0, grouped)
        o.done = True
        self.assertEqual(len(adapter.pack(o, 0, True)), adapter.FRAME.size)
