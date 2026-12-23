import unittest

from .stalls import summarize


class Stalls(unittest.TestCase):
    def test_partial_coverage(self):
        rows: list[dict] = [
            {"version": i + 1, "update_s": v, "env_steps": (i + 1) * 10}
            for i, v in enumerate((1, 8, 1))
        ]
        rows[1]["ppo_timing"] = {
            "device": True,
            "forward_thread_s": 1.5,
            "device_backward_s": 6,
            "max_device_backward_s": 4,
        }
        rows[2]["ppo_timing"] = {
            "device": False,
            "backward_thread_s": 10,
            "forward_thread_s": 20,
        }
        report = summarize(rows)
        self.assertEqual(report["slowest_fraction"], 0.8)
        self.assertEqual(report["slowest"]["version"], 2)
        self.assertEqual(report["phases"]["device_backward_s"]["count"], 1)
        self.assertNotIn("backward_thread_s", report["phases"])
        self.assertEqual(report["phases"]["forward_thread_s"]["max"], 1.5)
        with self.assertRaises(ValueError):
            summarize(rows[::2])
