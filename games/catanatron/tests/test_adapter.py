"""Smoke tests of the adapter against the real Catanatron library (no mocks).

    games/catanatron/.venv/bin/python -m unittest discover -s games/catanatron/tests -v
"""

import hashlib
import json
import os
import random
import struct
import subprocess
import sys
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT))

from catanatron.models.enums import RESOURCES, ActionPrompt  # noqa: E402

from aa_catanatron import schema as S  # noqa: E402
from aa_catanatron import server  # noqa: E402
from aa_catanatron.sim import FIELD_COUNTS, CallError, Sim  # noqa: E402

TYPE = {t["name"]: i for i, t in enumerate(S.ACTION_TYPES)}
ENTITY = {t["name"]: i for i, t in enumerate(S.ENTITY_TYPES)}
FAST = '{"vps_to_win": 5}'


def new_sim(n=1, bot="weighted"):
    return Sim(n, json.dumps({"bot": bot}))


def play(env, rng, steps, pick=None):
    """Plays up to `steps` random actions; returns the frames seen, as bytes."""
    frames = []
    for _ in range(steps):
        if env.done:
            break
        frames.append(env.frame_bytes())
        action = pick(env) if pick else None
        done, status, _, _ = env.step(rng.randrange(len(env.actions)) if action is None else action)
        assert status == 0, env.error
    return frames


def public_view(env):
    """The frame without privileged fields: what the policy of the acting seat is given."""
    to_play, entities, actions = env.frame()
    out = [to_play, [a[1:] for a in actions]]
    for spec, (ids, rows) in zip(S.ENTITY_TYPES, entities):
        keep = [i for i, field in enumerate(spec["fields"]) if not field.get("privileged")]
        out.append((list(ids), [[row[i] for i in keep] for row in rows]))
    return out


def reach(env, rng, condition, limit=6000):
    for _ in range(limit):
        if env.done:
            return False
        if condition(env):
            return True
        env.step(rng.randrange(len(env.actions)))
    return False


class SchemaTest(unittest.TestCase):
    def test_schema_is_well_formed(self):
        schema = json.loads(S.schema_json("test"))
        names = [t["name"] for t in schema["entity_types"]]
        self.assertEqual(len(names), len(set(names)))
        for spec in schema["entity_types"]:
            for field in spec["fields"]:
                if field["kind"] == "ref":
                    self.assertIn(field["target"], names)
                if field["kind"] == "cat" and "names" in field:
                    self.assertIn(field["names"], schema["name_lists"])
        for action in schema["action_types"]:
            self.assertLessEqual(len(action["slots"]), S.MAX_SLOTS)
            for slot in action["slots"]:
                self.assertIn(slot["target"], names)
        for setting in schema["settings"]:
            if setting["kind"] == "cat":
                self.assertIn(setting["default"], setting["values"])
            else:
                self.assertTrue(setting["min"] <= setting["default"] <= setting["max"])

    def test_frames_obey_the_schema(self):
        for settings in ('{"players": 4}', '{"players": 2, "map": "tournament"}', '{"players": 3, "map": "mini"}'):
            sim = new_sim()
            sim.reset_many([0], [11], settings)
            env = sim.envs[0]
            rng = random.Random(3)
            for _ in range(700):
                if env.done:
                    break
                to_play, entities, actions = env.frame()
                counts = [len(ids) for ids, _ in entities]
                self.assertEqual(to_play, env.game.state.current_player_index)
                self.assertTrue(1 <= len(actions) <= S.MAX_ACTIONS)
                for spec, width, (ids, rows) in zip(S.ENTITY_TYPES, FIELD_COUNTS, entities):
                    self.assertLessEqual(len(ids), spec["capacity"])
                    self.assertEqual(len(ids), len(rows))
                    for row in rows:
                        self.assertEqual(len(row), width, spec["name"])
                        for field, value in zip(spec["fields"], row):
                            self.assertIsInstance(value, float)
                            if field["kind"] == "bool":
                                self.assertIn(value, (0.0, 1.0), field["name"])
                            elif field["kind"] == "cat":
                                size = field.get("size") or len(S.build_schema("x")["name_lists"][field["names"]])
                                self.assertTrue(0 <= value < size and value == int(value), field["name"])
                            elif field["kind"] == "ref":
                                self.assertTrue(-1 <= value < counts[ENTITY[field["target"]]], field["name"])
                for _, kind, *slots, give, get in actions:
                    spec = S.ACTION_TYPES[kind]
                    for i, slot in enumerate(slots):
                        if i >= len(spec["slots"]):
                            self.assertEqual(slot, -1)
                            continue
                        low = -1 if spec["slots"][i].get("optional") else 0
                        self.assertTrue(low <= slot < counts[ENTITY[spec["slots"][i]["target"]]], spec["name"])
                self.assertEqual(len(set(a[1:] for a in actions)), len(actions), "duplicate actions")
                # The binary and JSON encodings describe the same frame.
                data = env.frame_bytes()
                magic, length, n_types, n_actions, seat = struct.unpack_from("<5I", data)
                self.assertEqual((magic, length, n_types), (0x31464141, len(data), len(S.ENTITY_TYPES)))
                as_json = env.frame_json()
                self.assertEqual((seat, n_actions), (as_json["to_play"], len(as_json["actions"])))
                env.step(rng.randrange(len(actions)))
            self.assertEqual(env.error, "")


class DeterminismTest(unittest.TestCase):
    def test_same_seed_same_frames_and_reference_bot_leaves_the_dice_alone(self):
        a, b = new_sim(), new_sim()
        for sim in (a, b):
            sim.reset_many([0], [2026], "{}")
        rng_a, rng_b = random.Random(5), random.Random(5)
        # Sim b also asks the bot before every move; the game must not notice.
        frames_a = play(a.envs[0], rng_a, 600)
        frames_b = play(b.envs[0], rng_b, 600, pick=lambda env: (b.reference_actions([0]), None)[1])
        self.assertEqual(len(frames_a), 600)
        self.assertEqual(frames_a, frames_b)
        other = new_sim()
        other.reset_many([0], [2027], "{}")
        self.assertNotEqual(frames_a[0], other.envs[0].frame_bytes())

    def test_action_order_does_not_depend_on_the_hash_seed(self):
        script = (
            "import sys, random, hashlib; sys.path.insert(0, sys.argv[1]);"
            "from aa_catanatron.sim import Sim; sim = Sim(1); sim.reset_many([0], [7], '{}');"
            "env = sim.envs[0]; rng = random.Random(1); digest = hashlib.sha256();\n"
            "for _ in range(500):\n"
            "    digest.update(env.frame_bytes()); env.step(rng.randrange(len(env.actions)))\n"
            "print(digest.hexdigest())"
        )
        digests = set()
        for seed in ("1", "2", "3"):
            env = dict(os.environ, PYTHONHASHSEED=seed)
            digests.add(subprocess.run([sys.executable, "-c", script, str(ROOT)], env=env, check=True,
                                       capture_output=True, text=True).stdout.strip())
        self.assertEqual(len(digests), 1)

    def test_snapshot_restore_replays_the_same_future(self):
        sim = new_sim(2)
        sim.reset_many([0, 1], [31, 32], "{}")
        play(sim.envs[0], random.Random(9), 250)
        handle = sim.snapshot_many([0])[0]
        first = play(sim.envs[0], random.Random(4), 200)
        sim.restore_many([1], [handle])  # into another env
        second = play(sim.envs[1], random.Random(4), 200)
        sim.restore_many([0], [handle])  # and again into the first
        third = play(sim.envs[0], random.Random(4), 200)
        self.assertEqual(first, second)
        self.assertEqual(first, third)
        sim.release_many([handle])
        with self.assertRaises(CallError):
            sim.restore_many([0], [handle])


class HiddenInformationTest(unittest.TestCase):
    def midgame(self, seed):
        sim = new_sim()
        sim.reset_many([0], [seed], '{"players": 4}')
        env = sim.envs[0]

        def two_rich_opponents(env):
            state = env.game.state
            me = state.current_player_index
            others = [s for s in range(4) if s != me]
            return state.current_prompt == ActionPrompt.PLAY_TURN and any(
                state.player_state[f"P{a}_{x}_IN_HAND"] and state.player_state[f"P{b}_{y}_IN_HAND"]
                for a in others for b in others if a != b for x in RESOURCES for y in RESOURCES if x != y
            )

        self.assertTrue(reach(env, random.Random(seed), two_rich_opponents))
        return env

    def test_policy_view_ignores_opponents_hidden_cards(self):
        for seed in (1, 2, 3):
            env = self.midgame(seed)
            state = env.game.state
            ps = state.player_state
            me = state.current_player_index
            before, before_bytes = public_view(env), env.frame_bytes()
            # Move cards between two opponents so that every public count stays what it was.
            others = [s for s in range(4) if s != me]
            a, b, x, y = next(
                (a, b, x, y) for a in others for b in others if a != b for x in RESOURCES for y in RESOURCES
                if x != y and ps[f"P{a}_{x}_IN_HAND"] and ps[f"P{b}_{y}_IN_HAND"]
            )
            ps[f"P{a}_{x}_IN_HAND"] -= 1
            ps[f"P{a}_{y}_IN_HAND"] += 1
            ps[f"P{b}_{y}_IN_HAND"] -= 1
            ps[f"P{b}_{x}_IN_HAND"] += 1
            # An opponent's unseen development card becomes a victory-point card; the deck is reshuffled.
            ps[f"P{a}_KNIGHT_IN_HAND"] += 1
            ps[f"P{a}_VICTORY_POINT_IN_HAND"] += 2
            ps[f"P{b}_MONOPOLY_IN_HAND"] += 3
            ps[f"P{a}_ACTUAL_VICTORY_POINTS"] += 2
            random.Random(0).shuffle(state.development_listdeck)
            env.refresh()
            after = public_view(env)
            # Only the public development-card counts moved, by exactly what was added.
            seat = ENTITY["seat"] + 2
            dev = [f["name"] for f in S.ENTITY_TYPES[ENTITY["seat"]]["fields"] if not f.get("privileged")].index(
                "dev_cards")
            self.assertEqual(after[seat][1][(a - me) % 4][dev], before[seat][1][(a - me) % 4][dev] + 3)
            self.assertEqual(after[seat][1][(b - me) % 4][dev], before[seat][1][(b - me) % 4][dev] + 3)
            for view in (before, after):
                for row in view[seat][1]:
                    row[dev] = 0.0
            self.assertEqual(before, after)
            self.assertNotEqual(before_bytes, env.frame_bytes(), "privileged fields should show the change")

    def test_only_the_acting_seat_owns_the_hand_entities(self):
        env = self.midgame(4)
        state = env.game.state
        me = state.current_player_index
        _, entities, _ = env.frame()
        held = [row[0] for row in entities[ENTITY["resource"]][1]]
        self.assertEqual(held, [float(state.player_state[f"P{me}_{r}_IN_HAND"]) for r in RESOURCES])
        seats = entities[ENTITY["seat"]][1]
        self.assertEqual([row[0] for row in seats], [0.0, 1.0, 2.0, 3.0])
        self.assertEqual(seats[0][2], sum(held))
        privileged = {f["name"] for f in S.ENTITY_TYPES[ENTITY["seat"]]["fields"] if f.get("privileged")}
        self.assertEqual(privileged, {"actual_points"} | {"hand_" + r for r in S.RESOURCE_NAMES}
                         | {"dev_" + d for d in S.DEVCARD_NAMES})
        text = env.describe()
        self.assertIn(f"Seat {me}'s own cards", text)
        self.assertIn("Hidden from the seat to decide", text)


class SeatsAndTradingTest(unittest.TestCase):
    def test_trades_and_out_of_turn_decisions(self):
        seen = {"offer": 0, "answer": 0, "confirm": 0, "cancel": 0, "discard_off_turn": 0, "capped": 0}
        for seed in range(6):
            sim = new_sim()
            sim.reset_many([0], [seed], '{"players": 4, "trade_offers": 2}')
            env = sim.envs[0]
            rng = random.Random(seed)
            for _ in range(1500):
                if env.done:
                    break
                state = env.game.state
                ps = state.player_state
                me, turn = state.current_player_index, state.current_turn_index
                kinds = {a[1] for a in env.actions}
                # Cards are never created or lost: hands plus bank is the full supply of every resource.
                for i, r in enumerate(RESOURCES):
                    total = state.resource_freqdeck[i] + sum(ps[f"P{s}_{r}_IN_HAND"] for s in range(4))
                    self.assertEqual(total, 19)
                if state.current_prompt == ActionPrompt.DECIDE_TRADE:
                    # Asked seats are never the proposer, and always have a real choice.
                    self.assertNotEqual(me, turn)
                    self.assertEqual(kinds, {TYPE["accept_trade"], TYPE["reject_trade"]})
                    seen["answer"] += 1
                elif state.current_prompt == ActionPrompt.DECIDE_ACCEPTEES:
                    self.assertEqual(me, turn)
                    self.assertTrue(any(state.acceptees))
                    partners = sorted(a[2] for a in env.actions if a[1] == TYPE["confirm_trade"])
                    self.assertEqual(partners, sorted((s - me) % 4 for s in range(4) if state.acceptees[s]))
                elif state.current_prompt == ActionPrompt.DISCARD and me != turn:
                    seen["discard_off_turn"] += 1
                if TYPE["offer_trade"] in kinds:
                    self.assertEqual(me, turn)
                    self.assertLess(env.offers_used, 2)
                    for _, kind, give, get, give_n, get_n in env.actions:
                        if kind == TYPE["offer_trade"]:
                            self.assertNotEqual(give, get)
                            self.assertGreaterEqual(ps[f"P{me}_{RESOURCES[give]}_IN_HAND"], give_n)
                elif state.current_prompt == ActionPrompt.PLAY_TURN and env.offers_used == 2:
                    seen["capped"] += 1
                # Prefer the trade actions so that every branch is exercised.
                wanted = [i for i, a in enumerate(env.actions) if a[1] in (
                    TYPE["offer_trade"], TYPE["accept_trade"], TYPE["confirm_trade"])]
                index = rng.choice(wanted) if wanted and rng.random() < 0.7 else rng.randrange(len(env.actions))
                kind = env.actions[index][1]
                hands = [[ps[f"P{s}_{r}_IN_HAND"] for r in RESOURCES] for s in range(4)]
                trade = state.current_trade
                partner = (me + env.actions[index][2]) % 4
                done, status, _, _ = env.step(index)
                self.assertEqual(status, 0, env.error)
                if kind == TYPE["offer_trade"]:
                    seen["offer"] += 1
                elif kind == TYPE["cancel_trade"]:
                    seen["cancel"] += 1
                elif kind == TYPE["confirm_trade"]:
                    seen["confirm"] += 1
                    for i, r in enumerate(RESOURCES):
                        self.assertEqual(ps[f"P{me}_{r}_IN_HAND"], hands[me][i] - trade[i] + trade[5 + i])
                        self.assertEqual(ps[f"P{partner}_{r}_IN_HAND"], hands[partner][i] + trade[i] - trade[5 + i])
        for name, count in seen.items():
            self.assertGreater(count, 0, name)

    def test_trading_can_be_switched_off(self):
        sim = new_sim()
        sim.reset_many([0], [1], '{"trade_offers": 0}')
        env = sim.envs[0]
        rng = random.Random(1)
        for _ in range(800):
            self.assertNotIn(TYPE["offer_trade"], {a[1] for a in env.actions})
            env.step(rng.randrange(len(env.actions)))

    def test_scores_go_to_the_winning_seat(self):
        sim = new_sim(bot="value")
        sim.reset_many([0], [5], '{"players": 3, "vps_to_win": 5}')
        env = sim.envs[0]
        for _ in range(4000):
            action = sim.reference_actions([0])[0]
            done, status, scores, scalars = env.step(action)
            self.assertEqual(status, 0, env.error)
            if done:
                break
        self.assertTrue(done)
        winner = env.seat_of(env.game.winning_color())
        self.assertEqual(scores, [1.0 if s == winner else 0.0 for s in range(4)])
        self.assertGreaterEqual(scalars[winner * 3], 5.0)
        self.assertEqual(scalars[9:], [0.0, 0.0, 0.0])  # the unused fourth seat
        self.assertEqual(sim.reference_actions([0]), [-1])
        self.assertEqual(struct.unpack_from("<4I", env.frame_bytes())[3], 0)

    def test_turn_limit_ends_without_a_winner(self):
        sim = new_sim()
        sim.reset_many([0], [3], '{"turn_limit": 20}')
        env = sim.envs[0]
        rng = random.Random(0)
        done = 0
        while not done:
            done, status, scores, scalars = env.step(rng.randrange(len(env.actions)))
        self.assertEqual((status, scores, scalars[2]), (0, [0.0] * 4, 1.0))


class BotsAndErrorsTest(unittest.TestCase):
    def test_every_catanatron_bot_plays_legal_moves(self):
        for bot, moves in (("random", 150), ("weighted", 150), ("victory_point", 80), ("value", 80), ("alphabeta", 12)):
            sim = Sim(1, json.dumps({"bot": bot, "alphabeta_depth": 1}))
            sim.reset_many([0], [8], FAST)
            env = sim.envs[0]
            for _ in range(moves):
                if env.done:
                    break
                action = sim.reference_actions([0])[0]
                self.assertTrue(0 <= action < len(env.actions), bot)
                self.assertNotEqual(env.actions[action][1], TYPE["offer_trade"])
                self.assertEqual(env.step(action)[1], 0, env.error)

    def test_errors_stay_in_their_game(self):
        sim = new_sim(2)
        sim.reset_many([0, 1], [1, 2], "{}")
        before = sim.envs[1].frame_bytes()
        (done, status, scores, _), = sim.step_many([0], [9999])
        self.assertEqual((done, status, scores), (1, -1, [0.0] * 4))
        self.assertIn("invalid action index", sim.last_error(0))
        self.assertEqual(sim.step_many([0], [0])[0][:2], (1, -1))
        self.assertEqual(sim.envs[1].frame_bytes(), before)
        self.assertEqual(sim.last_error(1), "")
        for bad in ('{"nope": 1}', '{"players": 5}', '{"map": "moon"}'):
            with self.assertRaises(CallError):
                sim.reset_many([1], [1], bad)
        with self.assertRaises(CallError):
            sim.step_many([7], [0])
        with self.assertRaises(CallError):
            Sim(1, '{"bot": "nope"}')


class WireTest(unittest.TestCase):
    def call(self, proc, opcode, payload=b""):
        proc.stdin.write(struct.pack("<II", 4 + len(payload), opcode) + payload)
        proc.stdin.flush()
        length, status = struct.unpack("<II", proc.stdout.read(8))
        return status, proc.stdout.read(length - 4)

    def test_launcher_speaks_the_pipe_protocol(self):
        proc = subprocess.Popen([str(ROOT / "run.sh"), "--stdio"], stdin=subprocess.PIPE, stdout=subprocess.PIPE)
        try:
            status, body = self.call(proc, server.SCHEMA)
            self.assertEqual(status, 0)
            schema = json.loads(body)
            self.assertEqual((schema["protocol_version"], schema["game"]), (1, "catanatron"))
            self.assertNotIn("sample_hidden", schema["capabilities"])
            self.assertEqual(self.call(proc, server.STEP, struct.pack("<Iii", 1, 0, 0))[0], 1)  # before NEW
            self.assertEqual(self.call(proc, server.NEW, struct.pack("<I", 2) + b'{"bot":"weighted"}')[0], 0)
            reset = struct.pack("<IQQii", 2, 5, 6, 0, 1) + b'{"players":3}'
            self.assertEqual(self.call(proc, server.RESET, reset)[0], 0)
            status, frames = self.call(proc, server.ENCODE, struct.pack("<Iii", 2, 0, 1))
            self.assertEqual((status, struct.unpack_from("<I", frames)[0]), (0, 2))
            status, body = self.call(proc, server.REFERENCE, struct.pack("<Iii", 2, 0, 1))
            actions = struct.unpack("<2i", body)
            status, body = self.call(proc, server.STEP_ENCODE, struct.pack("<Iiiii", 2, 0, 1, *actions))
            self.assertEqual(status, 0)
            done_status = struct.unpack_from("<4i", body)
            self.assertEqual(done_status, (0, 0, 0, 0))
            offset = 16 + 4 * 2 * 4 + 4 * 2 * 4 * 3  # done, status, scores [2*4], scalars [2*4*3]
            self.assertEqual(struct.unpack_from("<II", body, offset), (2, 0x31464141))
            status, body = self.call(proc, server.SNAPSHOT, struct.pack("<Ii", 1, 0))
            count, handle = struct.unpack("<IQ", body)
            self.assertEqual((status, count), (0, 1))
            self.assertEqual(self.call(proc, server.RESTORE, struct.pack("<IQi", 1, handle, 1))[0], 0)
            self.assertEqual(self.call(proc, server.RELEASE, struct.pack("<IQ", 1, handle))[0], 0)
            status, body = self.call(proc, server.ENCODE_JSON, struct.pack("<Iii", 2, 0, 1))
            self.assertEqual(len(json.loads(body)), 2)
            self.assertIn(b"Legal actions", self.call(proc, server.DESCRIBE, struct.pack("<i", 0))[1])
            status, body = self.call(proc, 15, struct.pack("<IQi", 1, 1, 0))  # SAMPLE: not declared
            self.assertEqual(status, 1)
            self.assertIn(b"capability", body)
            self.assertEqual(self.call(proc, server.LAST_ERROR, struct.pack("<i", -1))[1], body)
            self.assertEqual(self.call(proc, server.CLOSE), (0, b""))
            self.assertEqual(proc.wait(timeout=10), 0)
        finally:
            proc.kill()
            proc.stdin.close()
            proc.stdout.close()
            proc.wait()


if __name__ == "__main__":
    unittest.main()
