"""The wire: the binary frame layout against the worked example of docs/protocol.md, and the
real server process over a pipe and a Unix socket."""

import json
import os
import socket
import struct
import subprocess
import tempfile
import time
import unittest

from aa_openspiel import Sim, load
from aa_openspiel.frames import Layout
from helpers import RUN, Client, ids

TINY_DUEL = {
    "entity_types": [
        {"name": "player", "capacity": 1, "fields": [{"name": "hp"}, {"name": "energy"}, {"name": "difficulty"}]},
        {"name": "card", "capacity": 10, "fields": [{"name": "cost"}, {"name": "zone"}]},
        {"name": "enemy", "capacity": 3, "fields": [{"name": "hp"}, {"name": "intent_damage"}]}],
    "action_fields": [{"name": "damage_dealt"}],
    "action_types": [{"name": "end_turn", "slots": []},
                     {"name": "play_card", "slots": [{"name": "card"}, {"name": "target"}]}],
    "max_actions": 8,
}
TINY_FRAME = {
    "to_play": 0,
    "entities": {"player": {"ids": [0], "fields": [[42.0, 3.0, 0.0]]},
                 "card": {"ids": [0, 2], "fields": [[1.0, 0.0], [2.0, 0.0]]},
                 "enemy": {"ids": [1], "fields": [[18.0, 6.0]]}},
    "actions": [{"type": "play_card", "id": 0, "slots": [0, 0], "fields": [6.0]},
                {"type": "play_card", "id": 0, "slots": [1, 0], "fields": [8.0]},
                {"type": "end_turn", "id": 0, "slots": [-1, -1], "fields": [0.0]}],
}
TINY_HEX = """
41414631 90000000 03000000 03000000 00000000 01000000 02000000 01000000
00000000 00002842 00004040 00000000 00000000 02000000 0000803f 00000000
00000040 00000000 01000000 00009041 0000c040 01000000 01000000 00000000
00000000 00000000 00000000 00000000 00000000 01000000 00000000 ffffffff
ffffffff 0000c040 00000041 00000000
"""


class BinaryLayout(unittest.TestCase):
    def test_worked_example_of_the_protocol(self):
        self.assertEqual(Layout(TINY_DUEL).binary(TINY_FRAME), bytes.fromhex(TINY_HEX))

    def test_empty_frame(self):
        sim = Sim(load("othello"))
        self.assertEqual(sim.encode_frames([0]), struct.pack("<8I", 1, 0x31464141, 28, 2, 0, 0, 0, 0))


class Pipe(unittest.TestCase):
    def setUp(self):
        self.client = Client("--game", "kuhn_poker")
        self.addCleanup(self.client.kill)

    def start(self, n_envs=2, settings=b"{}"):
        schema = json.loads(self.client.ok(1))
        self.client.ok(2, struct.pack("<I", n_envs) + b'{"reference_iterations": 50}')
        self.client.ok(3, struct.pack("<I2Q2i", 2, 5, 6, 0, 1) + settings)
        return schema

    def test_a_game_over_the_pipe_matches_the_library(self):
        schema = self.start()
        sim = Sim(load("kuhn_poker"), 2)
        sim.reset_many([0, 1], [5, 6])
        self.assertEqual(schema, sim.schema)
        self.assertEqual(self.client.ok(5, ids(0, 1)), sim.encode_frames([0, 1]))
        self.assertEqual(json.loads(self.client.ok(13, ids(0, 1))), json.loads(sim.encode_json([0, 1])))
        for _ in range(3):
            body = self.client.ok(6, ids(0, 1) + struct.pack("<2i", 0, 0))  # STEP_ENCODE
            done, status, scores, scalars = sim.step_many([0, 1], [0, 0])
            flat = [x for row in scores for x in row] + [x for g in scalars for s in g for x in s]
            want = struct.pack("<4i", *done, *status) + struct.pack(f"<{len(flat)}f", *flat)
            self.assertEqual(body, want + sim.encode_frames([0, 1]))
            if all(done):
                break
        else:
            self.fail("games did not end")
        self.assertEqual(self.client.close(), 0)

    def test_errors_stay_inside_their_game_or_their_call(self):
        self.start()
        frame = self.client.ok(5, ids(1))
        done, status = struct.unpack_from("<2i", self.client.ok(4, ids(0) + struct.pack("<i", 7)))
        self.assertEqual((done, status), (1, -1))
        self.assertIn("invalid action index 7", self.client.ok(11, struct.pack("<i", 0)).decode())
        self.assertEqual(self.client.ok(11, struct.pack("<i", 1)), b"")
        self.assertEqual(self.client.ok(5, ids(1)), frame)
        for opcode, payload in [(3, struct.pack("<IQi", 1, 0, 0) + b'{"nope": 1}'), (5, ids(9)), (4, b"\x01"),
                                (18, ids(0)), (19, ids(0)), (99, b"")]:
            status, message = self.client.call(opcode, payload)
            self.assertEqual(status, 1, opcode)
            self.assertTrue(message)
        self.assertEqual(self.client.ok(5, ids(1)), frame)  # the simulator kept serving

    def test_snapshots_reference_keys_and_sampling(self):
        self.start()
        n, handle = struct.unpack("<IQ", self.client.ok(7, ids(0)))
        self.assertEqual((n, handle > 0), (1, True))
        frame, key = self.client.ok(5, ids(0)), self.client.ok(16, ids(0))
        action = struct.unpack("<i", self.client.ok(10, ids(0)))[0]
        self.assertIn(action, (0, 1))
        self.client.ok(4, ids(0) + struct.pack("<i", action))
        self.assertNotEqual(self.client.ok(5, ids(0)), frame)
        self.client.ok(8, struct.pack("<IQi", 1, handle, 1))  # restore into the other env
        self.assertEqual((self.client.ok(5, ids(1)), self.client.ok(16, ids(1))), (frame, key))
        observation = self.client.ok(17, ids(1))
        self.assertEqual(struct.unpack("<i", self.client.ok(15, struct.pack("<IQi", 1, 3, 1))), (1,))
        self.assertEqual(self.client.ok(17, ids(1)), observation)
        self.client.ok(9, struct.pack("<IQ", 1, handle))
        self.assertEqual(self.client.call(8, struct.pack("<IQi", 1, handle, 1))[0], 1)
        self.assertTrue(self.client.ok(12, struct.pack("<i", 1)).decode().strip())  # DESCRIBE

    def test_calls_before_new_and_a_bad_game(self):
        self.assertEqual(self.client.call(5, ids(0)), (1, b"NEW must come before this call"))
        bad = subprocess.run([RUN, "--stdio", "--game", "no_such_game"], capture_output=True, text=True)
        self.assertNotEqual(bad.returncode, 0)
        self.assertEqual(bad.stdout, "")  # nothing but protocol messages may reach stdout

    def test_schema_flag(self):
        out = subprocess.run([RUN, "--schema", "--game", "blackjack"], capture_output=True, text=True, check=True)
        self.assertEqual(json.loads(out.stdout), Sim(load("blackjack")).schema)


class UnixSocket(unittest.TestCase):
    def test_one_connection_then_exit(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = os.path.join(tmp, "sim.sock")
            server = subprocess.Popen([RUN, "--socket", path, "--once", "--game", "othello"])
            self.addCleanup(lambda: server.kill() if server.poll() is None else None)
            deadline = time.time() + 30
            while not os.path.exists(path):
                self.assertLess(time.time(), deadline, "server did not start listening")
                time.sleep(0.05)
            with socket.socket(socket.AF_UNIX) as conn:
                conn.connect(path)
                stream = conn.makefile("rwb")

                def call(opcode, payload=b""):
                    stream.write(struct.pack("<II", 4 + len(payload), opcode) + payload)
                    stream.flush()
                    length, status = struct.unpack("<II", stream.read(8))
                    return status, stream.read(length - 4)

                self.assertEqual(json.loads(call(1)[1])["game"], "openspiel_othello")
                self.assertEqual(call(2, struct.pack("<I", 1) + b"{}"), (0, b""))
                self.assertEqual(call(3, struct.pack("<IQi", 1, 0, 0) + b"{}"), (0, b""))
                sim = Sim(load("othello"))
                sim.reset_many([0], [0])
                self.assertEqual(call(5, ids(0)), (0, sim.encode_frames([0])))
                self.assertEqual(call(14), (0, b""))
            self.assertEqual(server.wait(timeout=20), 0)
            self.assertFalse(os.path.exists(path))


if __name__ == "__main__":
    unittest.main()
