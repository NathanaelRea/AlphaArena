"""Every game: valid frames, scores, determinism, snapshots, errors, bots, and encoders that
agree with OpenSpiel's own view of the state."""

import json
import random
import unittest

from aa_openspiel import CallError, Sim, load
from aa_openspiel.games.blackjack import RANKS
from helpers import GAMES, playout, validate_frame


def sim_for(name, n_envs=2, **kw):
    return Sim(load(name, **kw), n_envs)


class EveryGame(unittest.TestCase):
    def test_frames_are_valid_and_scores_follow_returns(self):
        for name in GAMES:
            with self.subTest(name):
                sim = sim_for(name)
                for seed in range(12):
                    _, (scores, scalars) = playout(sim, seed, on_frame=lambda f: validate_frame(sim.schema, f))
                    returns = [seat[0] for seat in scalars]
                    self.assertIn(round(sum(scores), 6), (0, 1))
                    self.assertTrue(all(0 <= s <= 1 for s in scores))
                    if sim.players == 2:
                        self.assertAlmostEqual(sum(returns), 0)  # all four are zero-sum
                        want = [0.5, 0.5] if returns[0] == returns[1] else [float(returns[0] > 0), float(returns[1] > 0)]
                        self.assertEqual(scores, want)
                    else:
                        self.assertEqual(scores, [float(returns[0] > 0)])
                    self.assertEqual(sim.frame(0), {"to_play": 0, "entities": {}, "actions": []})

    def test_schema_is_stable_and_well_formed(self):
        for name in GAMES:
            with self.subTest(name):
                schema = sim_for(name).schema
                self.assertEqual(schema, sim_for(name).schema)
                self.assertEqual(schema["protocol_version"], 1)
                self.assertEqual(schema["game"], "openspiel_" + name)
                self.assertEqual(schema["outcome"]["scalars"][0], {"name": "return"})
                for kind in schema["entity_types"]:
                    for field in kind["fields"]:
                        self.assertRegex(field["name"], r"^[a-z][a-z0-9_]*$")

    def test_same_seed_same_game(self):
        for name in GAMES:
            with self.subTest(name):
                a = playout(sim_for(name), 7)
                b = playout(sim_for(name), 7, env=1)
                self.assertEqual(a, b)

    def test_snapshot_restores_the_continuation_in_any_env(self):
        for name in GAMES:
            with self.subTest(name):
                sim = sim_for(name, n_envs=3)
                sim.reset_many([0], [3])
                if name not in ("kuhn_poker", "blackjack"):
                    sim.step_many([0], [0])
                (handle,) = sim.snapshot_many([0])

                def finish(env):
                    rng, frames = random.Random(1), []
                    while True:
                        frame = sim.frame(env)
                        frames.append(sim.layout.binary(frame))
                        done, _, scores, scalars = sim.step_many([env], [rng.randrange(len(frame["actions"]))])
                        if done[0]:
                            return frames, scores, scalars

                first = finish(0)
                sim.restore_many([2], [handle])
                self.assertEqual(finish(2), first)
                sim.restore_many([0], [handle])  # a handle can be restored again
                self.assertEqual(finish(0), first)
                sim.release_many([handle])
                with self.assertRaises(CallError):
                    sim.restore_many([0], [handle])

    def test_a_bad_action_ends_only_its_own_game(self):
        for name in GAMES:
            with self.subTest(name):
                sim = sim_for(name)
                sim.reset_many([0, 1], [1, 2])
                before = sim.encode_frames([1])
                done, status, scores, _ = sim.step_many([0], [999])
                self.assertEqual((done, status, scores[0]), ([1], [-1], [0.0] * sim.players))
                self.assertIn("invalid action index 999", sim.last_error(0))
                self.assertEqual(sim.step_many([0], [0])[1], [-1])  # stepping a finished game
                self.assertEqual(sim.last_error(1), "")
                self.assertEqual(sim.encode_frames([1]), before)
                self.assertEqual(sim.step_many([1], [0])[1], [0])

    def test_call_misuse_raises(self):
        sim = sim_for("othello")
        with self.assertRaises(CallError):
            sim.reset_many([5], [0])
        with self.assertRaises(CallError):
            sim.reset_many([0], [0], {"difficulty": 1})
        with self.assertRaises(CallError):
            sim.reset_many([0], [0], {"probe": 1})  # only games with enumerated information sets
        sim.reset_many([0], [0], {"players": 2})

    def test_json_frames_equal_binary_frames(self):
        for name in GAMES:
            with self.subTest(name):
                sim = sim_for(name)
                sim.reset_many([0, 1], [4, 5])
                frames = json.loads(sim.encode_json([0, 1]))
                self.assertEqual(sim.layout.batch(frames), sim.encode_frames([0, 1]))

    def test_reference_bot_is_legal_seeded_and_better_than_random(self):
        for name, games, floor in [("othello", 30, 0.6), ("checkers", 30, 0.8)]:
            with self.subTest(name):
                sim, total = sim_for(name), 0.0
                for seed in range(games):
                    hero = seed % 2
                    choose = lambda f, rng: sim.reference_actions([0])[0] if f["to_play"] == hero else rng.randrange(len(f["actions"]))  # noqa: E731
                    total += playout(sim, seed, choose=choose)[1][0][hero]
                self.assertGreater(total / games, floor)
        for name in GAMES:
            with self.subTest(name):
                sim = sim_for(name)
                bot = lambda f, rng: sim.reference_actions([0])[0]  # noqa: E731
                self.assertEqual(playout(sim, 5, choose=bot), playout(sim, 5, choose=bot))
                self.assertEqual(sim.reference_actions([0]), [-1])  # finished

    def test_keys(self):
        for name in GAMES:
            with self.subTest(name):
                sim = sim_for(name)
                sim.reset_many([0, 1], [9, 9])
                self.assertEqual(sim.state_keys([0]), sim.state_keys([1]))
                self.assertEqual(sim.observation_keys([0]), sim.observation_keys([1]))
                self.assertNotEqual(sim.state_keys([0]), [0])
                sim.step_many([0], [0])
                self.assertNotEqual(sim.state_keys([0]), sim.state_keys([1]))
                playout(sim, 9)
                self.assertEqual((sim.state_keys([0]), sim.observation_keys([0])), ([0], [0]))


class Encoders(unittest.TestCase):
    def walk(self, name, check, games=6):
        sim = sim_for(name)
        for seed in range(games):
            playout(sim, seed, on_frame=lambda f: check(sim, sim.envs[0].state, f))

    def test_othello_squares_and_moves(self):
        def check(sim, state, frame):
            me = state.current_player()
            rows = str(state).split("\n")[2:10]
            mark = {"-": 0, "xo"[me]: 1, "ox"[me]: 2}
            for r, c, owner in frame["entities"]["square"]["fields"]:
                self.assertEqual(owner, mark[rows[int(r)].split()[1 + int(c)]])
            table = frame["entities"]["table"]["fields"][0]
            self.assertEqual(table[0], me)
            self.assertEqual(table[1] + table[2], sum(row.count("x") + row.count("o") for row in rows))
            for act, a in zip(frame["actions"], state.legal_actions()):
                text = state.action_to_string(me, a)
                if act["type"] == "pass":
                    self.assertEqual((text, act["slots"]), ("pass", [-1]))
                else:
                    r, c, owner = frame["entities"]["square"]["fields"][act["slots"][0]]
                    self.assertEqual((text, owner), ("abcdefgh"[int(c)] + str(int(r) + 1), 0))

        self.walk("othello", check)

    def test_checkers_is_seen_from_the_acting_seat(self):
        seen = set()

        def check(sim, state, frame):
            me = state.current_player()
            squares = frame["entities"]["square"]["fields"]
            lines = str(state).split("\n")
            names = {".": 0, "o": 1, "8": 2, "+": 3, "*": 4} if me == 0 else {".": 0, "+": 1, "*": 2, "o": 3, "8": 4}
            for rank, file, piece in squares:
                r, c = (int(rank), int(file)) if me == 0 else (7 - int(rank), 7 - int(file))
                self.assertEqual(piece, names[lines[7 - r][1 + c]])
            for act, a in zip(frame["actions"], state.legal_actions()):
                (r0, _, piece), (r1, _, target) = squares[act["slots"][0]], squares[act["slots"][1]]
                self.assertIn(piece, (1, 2))   # moves one of its own pieces
                self.assertEqual(target, 0)    # to an empty square
                if piece == 1:
                    self.assertGreater(r1, r0)  # a man moves up the board, whichever seat it is
                seen.add(me)

        self.walk("checkers", check)
        self.assertEqual(seen, {0, 1})

    def test_checkers_shows_the_draw_clock(self):
        """OpenSpiel draws a game after 40 moves without a capture; the frame counts them."""
        sim, draws = sim_for("checkers"), 0
        for seed in range(40):
            clock = []

            def on_frame(frame):
                table = frame["entities"]["table"]["fields"][0]
                pieces = sum(table[1:5])
                if clock and pieces == clock[-1][0]:
                    self.assertEqual(table[6], clock[-1][1] + 1)
                else:
                    self.assertEqual(table[6], 0)
                clock.append((pieces, table[6]))

            _, (scores, _) = playout(sim, seed, on_frame=on_frame)
            self.assertLess(max(q for _, q in clock), 40)
            if scores == [0.5, 0.5]:
                draws += 1
                self.assertEqual(clock[-1][1], 39)  # the 40th quiet move ended it
        self.assertGreater(draws, 0)

    def test_blackjack_totals_and_upcard(self):
        def check(sim, state, frame):
            total, soft, up, hole = frame["entities"]["table"]["fields"][0]
            cards = frame["entities"]["card"]["ids"]
            hard = sum(min(c + 1, 10) for c in cards)
            self.assertEqual(total, hard + 10 if soft else hard)
            self.assertEqual(soft, 0 in cards and hard + 10 <= 21)
            shown = str(state).split("Dealer: Cards: ")[1].split()
            order = "A23456789TJQK"
            self.assertEqual([order[int(hole)], order[int(up)]], [shown[0][1], shown[1][1]])
            self.assertIn("?? " + shown[1], state.observation_string(0))
            self.assertEqual([order[c] for c in cards], [t[1] for t in str(state).split("Player 0: Cards: ")[1].split("\n")[0].split()])

        self.assertEqual(len(RANKS), 13)
        self.walk("blackjack", check, games=40)

    def test_poker_stakes_match_openspiel(self):
        def check(sim, state, frame):
            me = state.current_player()
            _, round_, pot, mine, theirs, _, _ = frame["entities"]["table"]["fields"][0]
            self.assertEqual(pot, mine + theirs)
            self.assertEqual((pot, round_ + 1), (state.pot(), state.round()))
            self.assertEqual([100 - mine, 100 - theirs], [state.money()[me], state.money()[1 - me]])

        self.walk("leduc_poker", check, games=40)

    def test_kuhn_pot_is_what_the_winner_collects(self):
        sim = sim_for("kuhn_poker")
        for seed in range(40):
            stakes = []
            _, (_, scalars) = playout(sim, seed, on_frame=lambda f: stakes.append((f["to_play"], f["entities"]["table"]["fields"][0])))
            self.assertLessEqual(max(abs(seat[0]) for seat in scalars), 2)
            for seat, (who, _, pot, mine, theirs, _, _) in stakes:
                self.assertEqual((who, pot), (seat, mine + theirs))


class TensorFallback(unittest.TestCase):
    def test_any_turn_based_game_is_served(self):
        for name in ("tic_tac_toe", "connect_four", "kuhn_poker", "liars_dice"):
            with self.subTest(name):
                sim = sim_for(name, encoder="tensor")
                self.assertEqual(sim.schema["capabilities"].count("reference_bot"), 0)
                frames, (scores, _) = playout(sim, 2, on_frame=lambda f: validate_frame(sim.schema, f))
                self.assertEqual(frames, playout(sim, 2)[0])
                self.assertAlmostEqual(sum(scores), 1)

    def test_tensor_is_the_players_own_view(self):
        spec = load("kuhn_poker", encoder="tensor")
        state = spec.game.new_initial_state()
        state.apply_action(0)
        state.apply_action(2)
        other = spec.game.new_initial_state()
        other.apply_action(0)
        other.apply_action(1)
        self.assertEqual(spec.encode(state, 0), spec.encode(other, 0))  # seat 0 cannot see seat 1's card

    def test_unsupported_games_are_refused(self):
        with self.assertRaises(ValueError):
            load("matrix_pd")            # simultaneous moves
        with self.assertRaises(ValueError):
            load("chess", encoder="entities")


if __name__ == "__main__":
    unittest.main()
