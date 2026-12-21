"""Tests of the chess adapter itself. They need python-chess, so run them in the adapter's environment:

    uv run --project games/chess python -m unittest discover -s games/chess/tests

Stockfish tests are skipped when no binary is found (games/chess/tools/fetch-stockfish.sh).
"""

import json
import os
import struct
import subprocess
import sys
import unittest
from pathlib import Path

import chess

HERE = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(HERE))

from aa_chess import openings, server  # noqa: E402
from aa_chess.game import EMPTY_FRAME, MAGIC, Game  # noqa: E402
from aa_chess.schema import SCHEMA, parse_settings  # noqa: E402
from aa_chess.sim import Sim  # noqa: E402


def stockfish_path():
    from aa_chess.engine import find_stockfish

    try:
        return find_stockfish()
    except ValueError:
        return None


STOCKFISH = stockfish_path()


def settings(**values):
    return parse_settings(json.dumps(values))


def decode(frame: bytes) -> dict:
    """Decodes one binary frame with the layout of docs/protocol.md section 3.1."""
    magic, length, n_types, n_actions, to_play, n_board, n_piece = struct.unpack_from("<7I", frame)
    assert magic == MAGIC and length == len(frame) and n_types == 2
    pos = 28
    out = {"to_play": to_play, "entities": {}, "actions": []}
    for name, count, width in (("board", n_board, 12), ("piece", n_piece, 6)):
        ids = list(struct.unpack_from(f"<{count}i", frame, pos))
        pos += 4 * count
        flat = struct.unpack_from(f"<{count * width}f", frame, pos)
        pos += 4 * count * width
        if count:
            out["entities"][name] = {"ids": ids, "fields": [list(flat[i * width:(i + 1) * width]) for i in range(count)]}
    types = struct.unpack_from(f"<{n_actions}i", frame, pos)
    ids = struct.unpack_from(f"<{n_actions}i", frame, pos + 4 * n_actions)
    slots = struct.unpack_from(f"<{2 * n_actions}i", frame, pos + 8 * n_actions)
    fields = struct.unpack_from(f"<{5 * n_actions}f", frame, pos + 16 * n_actions)
    assert pos + 36 * n_actions == len(frame)
    for i in range(n_actions):
        assert types[i] == 0 and ids[i] == 0
        out["actions"].append({"type": "move", "id": 0, "slots": list(slots[2 * i:2 * i + 2]),
                               "fields": list(fields[5 * i:5 * i + 5])})
    return out


def play(game: Game, choose) -> list:
    actions = []
    while game.result is None:
        actions.append(choose(game))
        game.step(actions[-1])
    return actions


class Openings(unittest.TestCase):
    def test_lines_are_legal_and_distinct(self):
        for book in ("train", "heldout"):
            finals = [openings.position_key(openings.line_board(line)) for _, line in openings.BOOKS[book]]
            self.assertEqual(len(finals), len(set(finals)), book)

    def test_heldout_shares_no_position_with_train(self):
        train = {key for _, line in openings.TRAIN for key in openings.line_keys(line)[-1:]}
        train_paths = {key for _, line in openings.TRAIN for key in openings.line_keys(line)}
        held = {key for _, line in openings.HELDOUT for key in openings.line_keys(line)[-1:]}
        held_paths = {key for _, line in openings.HELDOUT for key in openings.line_keys(line)}
        # No held-out start is a training start or lies on a training line, and the reverse.
        self.assertFalse(held & train_paths)
        self.assertFalse(train & held_paths)

    def test_seed_pairs_share_an_opening_and_swap_colours(self):
        for book, plies in (("heldout", 0), ("heldout", 4), ("train", 2)):
            fens = set()
            for pair in range(40):
                a = Game(2 * pair, settings(opening=book, random_plies=plies))
                b = Game(2 * pair + 1, settings(opening=book, random_plies=plies))
                self.assertEqual(a.board.fen(), b.board.fen())
                fens.add(a.board.fen())
            # AlphaArena evaluates seat seed % 2 and seat 0 is White: one colour each.
            self.assertGreaterEqual(len(fens), len(openings.BOOKS[book]))
            if plies:
                self.assertGreater(len(fens), len(openings.BOOKS[book]))

    def test_book_cycles_by_pair(self):
        n = len(openings.HELDOUT)
        self.assertEqual([openings.opening_index("heldout", s) for s in (0, 1, 2, 2 * n, 2 * n + 1)], [0, 0, 1, 0, 0])


class Rules(unittest.TestCase):
    def test_frames_match_the_board(self):
        game = Game(7, settings(opening="train"))
        for _ in range(60):
            if game.result is not None:
                break
            frame = decode(game.binary())
            self.assertEqual(frame, json.loads(json.dumps(game.json())))
            board = game.board
            self.assertEqual(frame["to_play"], 0 if board.turn else 1)
            self.assertEqual(len(frame["actions"]), board.legal_moves.count())
            pieces = frame["entities"]["piece"]
            self.assertEqual(len(pieces["ids"]), len(board.piece_map()))
            flip = 0 if board.turn else 56
            seen = set()
            for action in frame["actions"]:
                mover, captured = action["slots"]
                own, file, rank = pieces["fields"][mover][:3]
                self.assertEqual(own, 1.0)
                source = chess.square(int(file), int(rank)) ^ flip
                target = chess.square(int(action["fields"][0]), int(action["fields"][1])) ^ flip
                promotion = int(action["fields"][2]) + 1 if action["fields"][2] else None
                move = chess.Move(source, target, promotion)
                self.assertIn(move, board.legal_moves)
                self.assertEqual(board.is_capture(move), captured >= 0)
                if captured >= 0:
                    self.assertEqual(pieces["fields"][captured][0], 0.0)
                self.assertEqual(bool(action["fields"][3]), board.gives_check(move))
                seen.add(move)
            self.assertEqual(len(seen), len(frame["actions"]))
            game.step(game.random_action())

    def test_black_sees_a_mirrored_board(self):
        white = Game(0, settings())
        black = Game(0, settings())
        black.step(black.moves.index(chess.Move.from_uci("e2e4")))
        black_frame = decode(black.binary())
        self.assertEqual(black_frame["to_play"], 1)
        own_ranks = {row[2] for row in black_frame["entities"]["piece"]["fields"] if row[0] == 1.0}
        self.assertEqual(own_ranks, {0.0, 1.0})
        self.assertEqual(decode(white.binary())["entities"]["board"]["fields"][0][0], 1.0)
        self.assertEqual(black_frame["entities"]["board"]["fields"][0][0], 0.0)

    def test_en_passant_points_at_the_captured_pawn(self):
        game = Game(0, settings())
        for uci in ("e2e4", "a7a6", "e4e5", "d7d5"):
            game.step(game.moves.index(chess.Move.from_uci(uci)))
        frame = decode(game.binary())
        self.assertEqual(frame["entities"]["board"]["fields"][0][10], 4.0)  # d-file + 1
        capture = frame["actions"][game.moves.index(chess.Move.from_uci("e5d6"))]
        pawn = frame["entities"]["piece"]["fields"][capture["slots"][1]]
        self.assertEqual(pawn[:3], [0.0, 3.0, 4.0])  # the black pawn on d5, not the empty d6

    def test_results(self):
        def run(moves, **values):
            game = Game(0, settings(**values))
            for uci in moves.split():
                game.step(game.moves.index(chess.Move.from_uci(uci)))
            return game

        mate = run("f2f3 e7e5 g2g4 d8h4")
        self.assertEqual((mate.result, mate.reason), ((0.0, 1.0), "checkmate"))
        self.assertEqual(mate.scalars()[:4], [4.0, 1.0, 0.0, 0.0])
        self.assertEqual(mate.binary(), EMPTY_FRAME)
        rep = run("g1f3 g8f6 f3g1 f6g8 g1f3 g8f6 f3g1 f6g8")
        self.assertEqual((rep.result, rep.reason), ((0.5, 0.5), "threefold repetition"))
        capped = run("g1f3 g8f6", max_plies=2)
        self.assertEqual((capped.result, capped.reason), ((0.5, 0.5), "ply cap"))
        self.assertEqual(capped.scalars()[2:4], [1.0, 1.0])

    def test_repetition_field_counts_earlier_occurrences(self):
        game = Game(0, settings())
        for uci in "g1f3 g8f6 f3g1 f6g8".split():
            game.step(game.moves.index(chess.Move.from_uci(uci)))
        self.assertEqual(decode(game.binary())["entities"]["board"]["fields"][0][4], 1.0)

    def test_same_seed_same_game_and_snapshots(self):
        for seed in (3, 4):
            a = Game(seed, settings(opening="heldout", random_plies=2, max_plies=80))
            b = Game(seed, settings(opening="heldout", random_plies=2, max_plies=80))
            frames = []
            copy = None
            while a.result is None:
                self.assertEqual(a.binary(), b.binary())
                self.assertEqual(a.key(), b.key())
                if a.ply == 10:
                    copy = a.copy()
                frames.append(a.binary())
                action = a.greedy_action() if a.ply % 3 else a.random_action()
                a.step(action)
                b.step(action)
            self.assertEqual(a.scalars(), b.scalars())
            if copy is not None:
                rest = play(copy, lambda g: g.greedy_action() if g.ply % 3 else g.random_action())
                self.assertEqual(copy.result, a.result)
                self.assertEqual(copy.ply, a.ply)
                self.assertEqual(len(rest), a.ply - 10)

    def test_greedy_bot_beats_random_play(self):
        total = 0.0
        for seed in range(12):
            game = Game(seed, settings(opening="heldout"))
            hero = seed % 2
            play(game, lambda g: g.greedy_action() if g.to_play == hero else g.random_action())
            total += game.result[hero]
        self.assertGreater(total / 12, 0.8)

    def test_heuristic_follows_material(self):
        game = Game(0, settings())
        self.assertEqual(game.heuristic(), (0.5, 0.5))
        for uci in "e2e4 d7d5 e4d5".split():
            game.step(game.moves.index(chess.Move.from_uci(uci)))
        white, black = game.heuristic()
        self.assertGreater(white, 0.5)
        self.assertAlmostEqual(white + black, 1.0)


class Simulator(unittest.TestCase):
    def test_settings_are_checked(self):
        sim = Sim(2)
        for bad in ('{"opening":"nope"}', '{"max_plies":1}', '{"unknown":1}', '{"players":3}', '{"random_plies":true}'):
            with self.assertRaises(ValueError):
                sim.reset_many([0], [1], bad)
        sim.reset_many([0], [1], '{"players":2}')
        with self.assertRaises(ValueError):
            Sim(1, '{"threads":2}')

    def test_errors_end_one_game_only(self):
        sim = Sim(2)
        sim.reset_many([0, 1], [5, 5], "{}")
        done, status, scores, scalars = sim.step_many([0], [999])
        self.assertEqual((done, status, scores), ([1], [-1], [0.0, 0.0]))
        self.assertIn("invalid action", sim.last_error(0))
        self.assertEqual(sim.encode_frames([0])[4:], EMPTY_FRAME)
        self.assertEqual(sim.last_error(1), "")
        self.assertGreater(len(sim.encode_frames([1])), 4 + len(EMPTY_FRAME))
        self.assertEqual(sim.step_many([0], [0])[1], [-1])  # stepping a finished game is also contained
        self.assertEqual(sim.reference_actions([0, 1])[0], -1)
        self.assertEqual(sim.keys([0]), [0])
        self.assertEqual(sim.sample_many([0, 1], [1, 2]), [0, 1])
        with self.assertRaises(ValueError):
            sim.step_many([2], [0])
        sim.reset_many([0], [5], "{}")
        self.assertEqual(sim.last_error(0), "")

    def test_snapshot_restores_into_another_env_and_sampling_changes_nothing(self):
        sim = Sim(2)
        sim.reset_many([0], [9], '{"opening":"train"}')
        for _ in range(5):
            sim.step_many([0], sim.reference_actions([0]))
        (handle,) = sim.snapshot_many([0])
        before = sim.encode_frames([0])
        self.assertEqual(sim.sample_many([0], [123]), [1])
        self.assertEqual(sim.encode_frames([0]), before)
        sim.step_many([0], [0])
        sim.restore_many([1], [handle])
        self.assertEqual(sim.encode_frames([1]), before)
        self.assertEqual(sim.keys([1]), sim.keys([1]))
        self.assertNotEqual(sim.keys([0]), sim.keys([1]))
        sim.release_many([handle])
        with self.assertRaises(ValueError):
            sim.restore_many([1], [handle])

    def test_reference_random_moves_are_a_function_of_the_seed(self):
        picks = []
        for _ in range(2):
            sim = Sim(1)
            sim.reset_many([0], [11], '{"reference_random_pct":100}')
            row = []
            for _ in range(20):
                row += sim.reference_actions([0])
                sim.step_many([0], row[-1:])
            picks.append(row)
        self.assertEqual(picks[0], picks[1])


def call(process, opcode: int, payload: bytes = b"") -> bytes:
    process.stdin.write(struct.pack("<II", 4 + len(payload), opcode) + payload)
    process.stdin.flush()
    length, status = struct.unpack("<II", process.stdout.read(8))
    body = process.stdout.read(length - 4)
    if status:
        raise RuntimeError(body.decode())
    return body


class Wire(unittest.TestCase):
    def setUp(self):
        self.process = subprocess.Popen(
            [sys.executable, "-m", "aa_chess", "--stdio"], cwd=HERE, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
            env={**os.environ, "PYTHONPATH": str(HERE)},
        )
        self.addCleanup(self.stop)

    def stop(self):
        self.process.stdin.close()
        self.process.stdout.close()
        self.process.wait(timeout=10)

    def test_a_game_over_the_pipe(self):
        p = self.process
        schema = json.loads(call(p, server.SCHEMA))
        self.assertEqual(schema, SCHEMA)
        with self.assertRaisesRegex(RuntimeError, "NEW must come before"):
            call(p, server.ENCODE, struct.pack("<Ii", 1, 0))
        call(p, server.NEW, struct.pack("<I", 2) + b"{}")
        call(p, server.RESET, struct.pack("<IQQii", 2, 4, 5, 0, 1) + b'{"opening":"heldout","max_plies":40}')
        ids = struct.pack("<Iii", 2, 0, 1)
        batch = call(p, server.ENCODE, ids)
        self.assertEqual(struct.unpack_from("<I", batch)[0], 2)
        first = decode(batch[4:4 + struct.unpack_from("<I", batch, 8)[0]])
        self.assertEqual(json.loads(call(p, server.ENCODE_JSON, ids))[0], first)
        self.assertIn("opening: Sicilian Alapin", call(p, server.DESCRIBE, struct.pack("<i", 0)).decode())
        n, handle = struct.unpack("<IQ", call(p, server.SNAPSHOT, struct.pack("<Ii", 1, 0)))
        self.assertEqual((n, handle), (1, 1))
        n, key0, key1 = struct.unpack("<IQQ", call(p, server.STATE_KEYS, ids))
        self.assertEqual(struct.unpack("<IQQ", call(p, server.OBSERVATION_KEYS, ids)), (n, key0, key1))
        self.assertEqual(key0, key1)  # seeds 4 and 5 are one opening pair
        self.assertEqual(struct.unpack("<2i", call(p, server.SAMPLE, struct.pack("<IQQii", 2, 1, 2, 0, 1))), (1, 1))
        values = struct.unpack("<4f", call(p, server.HEURISTIC, ids))
        self.assertAlmostEqual(values[0] + values[1], 1.0, places=6)
        with self.assertRaisesRegex(RuntimeError, "terminal_proof"):
            call(p, server.PROOF, ids)
        for _ in range(40):
            action = struct.unpack("<i", call(p, server.REFERENCE, struct.pack("<Ii", 1, 0)))[0]
            reply = call(p, server.STEP_ENCODE, struct.pack("<Iii", 1, 0, action))
            done, status = struct.unpack_from("<2i", reply)
            self.assertEqual(status, 0)
            scores = struct.unpack_from("<2f", reply, 8)
            scalars = struct.unpack_from("<12f", reply, 16)
            self.assertEqual(struct.unpack_from("<I", reply, 64)[0], 1)
            if done:
                self.assertEqual(reply[68:], EMPTY_FRAME)
                self.assertEqual(sum(scores), 1.0)
                self.assertEqual(scalars[0], scalars[6])
                break
            self.assertEqual(scores, (0.0, 0.0))
        else:
            self.fail("game did not end at the ply cap")
        call(p, server.RESTORE, struct.pack("<IQi", 1, handle, 1))
        self.assertEqual(call(p, server.ENCODE, struct.pack("<Ii", 1, 1))[4:], batch[4:4 + struct.unpack_from("<I", batch, 8)[0]])
        call(p, server.RELEASE, struct.pack("<IQ", 1, handle))
        bad = call(p, server.STEP, struct.pack("<Iii", 1, 1, -1))
        self.assertEqual(struct.unpack_from("<2i", bad), (1, -1))
        self.assertIn("invalid action", call(p, server.LAST_ERROR, struct.pack("<i", 1)).decode())
        with self.assertRaisesRegex(RuntimeError, "unknown opcode"):
            call(p, 99)
        self.assertEqual(call(p, server.CLOSE), b"")


@unittest.skipUnless(STOCKFISH, "no Stockfish binary (games/chess/tools/fetch-stockfish.sh)")
class StockfishBots(unittest.TestCase):
    def reference_game(self, seed: int, text: str):
        sim = Sim(1)
        self.addCleanup(sim.close)
        sim.reset_many([0], [seed], text)
        actions = []
        while True:
            actions += sim.reference_actions([0])
            done, status, scores, scalars = sim.step_many([0], actions[-1:])
            self.assertEqual(status, [0])
            if done[0]:
                return actions, scores, scalars

    def test_fixed_node_searches_repeat_exactly(self):
        text = '{"opening":"heldout","reference":"stockfish","reference_nodes":300,"max_plies":40}'
        self.assertEqual(self.reference_game(2, text), self.reference_game(2, text))

    def test_search_does_not_depend_on_earlier_searches(self):
        from aa_chess.engine import Stockfish

        engine = Stockfish(STOCKFISH)
        self.addCleanup(engine.close)
        board = openings.line_board(openings.HELDOUT[0][1])
        first = engine.best_move(board, 500)
        engine.best_move(chess.Board(), 2000)
        engine.analyse(openings.line_board(openings.TRAIN[3][1]), 2000)
        self.assertEqual(engine.best_move(board, 500), first)

    def test_stockfish_beats_the_greedy_bot_and_analysis_scores_moves(self):
        from aa_chess.sim import bot_action

        sim = Sim(1)
        self.addCleanup(sim.close)
        greedy = {"reference": "greedy", "reference_random_pct": 0}
        total = 0.0
        for seed in range(4):
            sim.reset_many([0], [seed], '{"opening":"heldout","reference":"stockfish","reference_nodes":200,"analysis_nodes":200}')
            while True:
                game = sim.games[0]
                if game.to_play == seed % 2:
                    action = sim.reference_actions([0])
                else:
                    action = [bot_action(game, greedy, None)]
                done, status, scores, scalars = sim.step_many([0], action)
                self.assertEqual(status, [0])
                if done[0]:
                    break
            total += scores[seed % 2]
            hero, other = scalars[6 * (seed % 2):][:6], scalars[6 * (1 - seed % 2):][:6]
            self.assertGreater(hero[5], 0)  # analysed moves
            self.assertLess(hero[4], other[4])  # Stockfish loses fewer centipawns per move than the greedy bot
        self.assertEqual(total, 4.0)

    def test_missing_binary_is_a_clear_call_error(self):
        sim = Sim(1, '{"stockfish":"/nonexistent/stockfish"}')
        with self.assertRaisesRegex(ValueError, "not found"):
            sim.reset_many([0], [0], '{"reference":"stockfish"}')
        sim.reset_many([0], [0], '{"reference":"greedy"}')  # the built-in bot needs no engine

    def test_evaluate_tool(self):
        out = subprocess.run(
            [sys.executable, "-m", "aa_chess", "evaluate", "--nodes", "2000", "--fen",
             "6k1/5ppp/8/8/8/8/5PPP/R5K1 w - - 0 1"],
            cwd=HERE, env={**os.environ, "PYTHONPATH": str(HERE)}, capture_output=True, text=True, check=True,
        )
        row = json.loads(out.stdout)
        self.assertEqual(row["budget_nodes"], 2000)
        self.assertGreater(row["white_cp"], 300)
        self.assertGreater(row["expected_score"], 0.9)


if __name__ == "__main__":
    unittest.main()
