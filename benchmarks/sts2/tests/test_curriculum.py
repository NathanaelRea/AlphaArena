import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import curriculum


class Mix(unittest.TestCase):
    def test_every_frontier_fills_the_list_and_keeps_every_level(self):
        for base in curriculum.LEVELS:
            levels = curriculum.mix(base)
            self.assertEqual(len(levels), curriculum.SLOTS)
            self.assertTrue(all(levels.count(a) >= 4 for a in curriculum.LEVELS), base)

    def test_shares_at_frontier_two(self):
        levels = curriculum.mix(2)
        self.assertEqual([levels.count(a) for a in curriculum.LEVELS], [4, 5, 12, 16, 16, 12, 10, 8, 7, 5, 5])

    def test_a_frontier_move_shifts_no_share_far(self):
        for base in range(8):
            before, after = curriculum.mix(base), curriculum.mix(base + 1)
            self.assertLessEqual(max(abs(before.count(a) - after.count(a)) for a in curriculum.LEVELS), 12)


if __name__ == "__main__":
    unittest.main()
