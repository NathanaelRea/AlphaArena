"""What the policy sees is the acting seat's information state: no more (nothing hidden leaks)
and no less (nothing it knows is forgotten). Checked on every state of Kuhn and Leduc poker."""

import random
import unittest

from aa_openspiel import Sim, load
from helpers import playout


def decision_states(spec):
    return [state for states in spec.infosets().values() for state, _ in states]


class Poker(unittest.TestCase):
    def test_public_frame_is_exactly_the_information_state(self):
        for name, n_infosets in [("kuhn_poker", 12), ("leduc_poker", 936)]:
            with self.subTest(name):
                sim = Sim(load(name))
                by_frame, by_infoset = {}, {}
                states = decision_states(sim.spec)
                self.assertGreater(len(states), n_infosets)
                for state in states:
                    player = state.current_player()
                    entities, actions, _ = sim.spec.encode(state, player)
                    frame = {"to_play": player, "entities": entities, "actions": actions}
                    public, infoset = sim.layout.public_bytes(frame), state.information_state_string()
                    self.assertEqual(by_frame.setdefault(public, infoset), infoset, "two information sets share a frame")
                    self.assertEqual(by_infoset.setdefault(infoset, public), public, "a frame leaks hidden state")
                self.assertEqual((len(by_frame), len(by_infoset)), (n_infosets, n_infosets))

    def test_opponent_card_is_only_in_privileged_fields(self):
        for name in ("kuhn_poker", "leduc_poker"):
            with self.subTest(name):
                sim = Sim(load(name))
                fields = sim.schema["entity_types"][0]["fields"]
                self.assertEqual([f["name"] for f in fields if f.get("privileged")], ["opponent_rank", "opponent_suit"])
                self.assertFalse(any(f.get("privileged") for t in sim.schema["entity_types"][1:] for f in t["fields"]))
                full = set()
                for state in decision_states(sim.spec):
                    entities, _, _ = sim.spec.encode(state, state.current_player())
                    cards, _ = sim.spec.cards(state)
                    other = cards[1 - state.current_player()]
                    self.assertEqual(entities["table"]["fields"][0][5:], [other // sim.spec.n_suits, other % sim.spec.n_suits])
                    full.add(other)
                self.assertGreater(len(full), 2)  # the value head does get the real card

    def test_sampling_keeps_the_frame_and_ignores_the_real_hidden_state(self):
        for name in ("kuhn_poker", "leduc_poker"):
            with self.subTest(name):
                sim = Sim(load(name), 3)
                infosets = [states for states in sim.spec.infosets().values() if len(states) > 1]
                worlds = set()
                for states in infosets[:: max(1, len(infosets) // 40)]:
                    for env, (state, _) in enumerate(states[:2]):  # same knowledge, different hidden card
                        sim.reset_many([env], [env])
                        sim.envs[env].state, sim.envs[env].frame = state.clone(), None
                    public = [sim.layout.public_bytes(sim.frame(e)) for e in (0, 1)]
                    keys = sim.observation_keys([0, 1])
                    self.assertEqual(public[0], public[1])
                    self.assertEqual(keys[0], keys[1])
                    self.assertNotEqual(*sim.state_keys([0, 1]))
                    (handle,) = sim.snapshot_many([0])
                    real = sim.state_keys([0])
                    self.assertEqual(sim.sample_many([0, 1], [77, 77]), [1, 1])
                    self.assertEqual(sim.encode_frames([0]), sim.encode_frames([1]))  # the same world, privileged fields too
                    self.assertEqual(sim.state_keys([0]), sim.state_keys([1]))
                    self.assertEqual(sim.layout.public_bytes(sim.frame(0)), public[0])
                    self.assertEqual(sim.observation_keys([0]), keys[:1])
                    for seed in range(8):
                        sim.sample_many([1], [seed])
                        worlds.add(sim.state_keys([1])[0])
                    sim.restore_many([0], [handle])
                    self.assertEqual(sim.state_keys([0]), real)  # the snapshot still holds the real game
                self.assertGreater(len(worlds), len(infosets[::max(1, len(infosets) // 40)]))  # seeds do vary the world

    def test_sampled_cards_follow_the_deal(self):
        """Holding the jack in Kuhn, the opponent has the queen or the king, equally often."""
        sim = Sim(load("kuhn_poker"))
        state = sim.spec.infosets()["0"][0][0]
        seen = {1: 0, 2: 0}
        for seed in range(400):
            sim.reset_many([0], [0])
            sim.envs[0].state, sim.envs[0].frame = state.clone(), None
            sim.sample_many([0], [seed])
            seen[sim.envs[0].state.history()[1]] += 1
        self.assertGreater(min(seen.values()), 150)

    def test_finished_and_probe_games_decline(self):
        sim = Sim(load("kuhn_poker"))
        playout(sim, 1)
        self.assertEqual(sim.sample_many([0], [5]), [0])
        sim.reset_many([0], [0], {"probe": 1})
        self.assertEqual(sim.sample_many([0], [5]), [0])


class Blackjack(unittest.TestCase):
    def test_policy_never_sees_the_hole_card_or_the_deck(self):
        sim = Sim(load("blackjack"))
        by_view = {}
        for seed in range(400):
            def on_frame(frame, seed=seed):
                state = sim.envs[0].state
                view = (state.observation_string(0), tuple(state.cards(0)))  # the player's own knowledge
                public = sim.layout.public_bytes(frame)
                self.assertEqual(by_view.setdefault(view, public), public)

            playout(sim, seed, on_frame=on_frame)
        self.assertGreater(len(set(by_view.values())), 300)
        table = sim.schema["entity_types"][0]["fields"]
        self.assertEqual([f["name"] for f in table if f.get("privileged")], ["dealer_hole"])

    def test_sampling_redraws_the_hole_card_and_the_future(self):
        sim = Sim(load("blackjack"), 2)
        holes, futures = set(), set()
        for seed in range(60):
            sim.reset_many([0], [3])
            before = sim.frame(0)
            public, key = sim.layout.public_bytes(before), sim.observation_keys([0])
            visible = set(sim.envs[0].state.cards(0)) | {sim.envs[0].state.dealers_visible_card()}
            self.assertEqual(sim.sample_many([0], [seed]), [1])
            state = sim.envs[0].state
            hole = state.history()[sim.spec.HOLE]
            self.assertNotIn(hole, visible)
            self.assertEqual(sim.layout.public_bytes(sim.frame(0)), public)
            self.assertEqual(sim.observation_keys([0]), key)
            holes.add(hole)
            hit = [a["id"] for a in sim.frame(0)["actions"]].index(0)
            sim.step_many([0], [hit])
            if not sim.envs[0].state.is_terminal():
                futures.add(sim.envs[0].state.cards(0)[-1])
            else:
                futures.add(state.history()[-1])
        self.assertGreater(len(holes), 20)
        self.assertGreater(len(futures), 10)

    def test_same_seed_same_world_for_different_real_hole_cards(self):
        sim = Sim(load("blackjack"), 2)
        rng = random.Random(0)
        sim.reset_many([0], [11])
        history = sim.envs[0].state.history()
        seen = set(history)
        other = sim.spec.game.new_initial_state()
        history[sim.spec.HOLE] = rng.choice([c for c in range(52) if c not in seen])
        for a in history:
            other.apply_action(a)
        sim.reset_many([1], [12])
        sim.envs[1].state, sim.envs[1].frame = other, None
        self.assertNotEqual(*sim.state_keys([0, 1]))
        self.assertEqual(sim.sample_many([0, 1], [5, 5]), [1, 1])
        self.assertEqual(sim.state_keys([0]), sim.state_keys([1]))
        for _ in range(3):
            if sim.envs[0].over():
                break
            self.assertEqual(sim.step_many([0], [0]), sim.step_many([1], [0]))
            self.assertEqual(sim.encode_frames([0]), sim.encode_frames([1]))


class PerfectInformation(unittest.TestCase):
    def test_nothing_is_privileged_and_sampling_changes_nothing(self):
        for name in ("othello", "checkers"):
            with self.subTest(name):
                sim = Sim(load(name))
                self.assertFalse(any(f.get("privileged") for t in sim.schema["entity_types"] for f in t["fields"]))
                sim.reset_many([0], [0])
                sim.step_many([0], [1])
                frame, key = sim.encode_frames([0]), sim.state_keys([0])
                self.assertEqual(sim.sample_many([0], [9]), [1])
                self.assertEqual((sim.encode_frames([0]), sim.state_keys([0])), (frame, key))


if __name__ == "__main__":
    unittest.main()
