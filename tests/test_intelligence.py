"""Numerical controls for the optional shared-policy research harness."""

import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

try:
    import numpy as np
except ImportError:
    np = None


@unittest.skipUnless(np is not None, "install --extra research")
class Intelligence(unittest.TestCase):
    def setUp(self):
        from benchmarks.intelligence.model import WIDTH, Observation

        rng = np.random.default_rng(9)
        self.items = [
            Observation(
                str(i),
                rng.normal(size=(i, WIDTH)).astype("f"),
                rng.normal(size=(i + 1, WIDTH)).astype("f"),
                i % 3,
            )
            for i in (1, 2, 3)
        ]

    def test_cache_invalidated_by_learning_and_history(self):
        from benchmarks.intelligence.model import Memory, Policy

        policy = Policy("recurrent")
        mem = Memory()
        a = policy.cached(self.items[0], mem, "A")[0]
        b = policy.cached(self.items[0], mem, "A")[0]
        self.assertFalse(np.allclose(a, b))
        other = Memory()
        self.assertTrue(np.array_equal(policy.cached(self.items[0], other, "A")[0], a))
        self.assertTrue(np.array_equal(policy.cached(self.items[0], other, "A")[0], b))
        policy.cached(self.items[0], Memory(), "B")
        self.assertEqual(len(policy.cache), 3)
        policy.fit([[(o, 0) for o in self.items]], 1, 9)
        self.assertFalse(policy.cache)
        with tempfile.TemporaryDirectory() as directory:
            file = Path(directory) / "model.npz"
            policy.save(file)
            loaded = Policy.load(file)
            self.assertTrue(
                np.array_equal(
                    policy.forward(self.items[0], Memory())[0],
                    loaded.forward(self.items[0], Memory())[0],
                )
            )

    def test_recurrent_gradients(self):
        from benchmarks.intelligence.model import Memory, Policy

        for mode in (
            "none",
            "summary",
            "bounded",
            "recurrent",
            "prediction",
            "embedding",
            "belief",
        ):
            model = Policy(mode)

            def loss(model=model, mode=mode):
                mem = Memory()
                total = 0
                for i, o in enumerate(self.items):
                    probs, bids, _ = model.forward(o, mem)
                    total -= np.log(probs[0])
                    if mode == "prediction" and i + 1 < len(self.items):
                        total -= np.log(bids[self.items[i + 1].revealed])
                return total

            g = model.gradients([(o, 0) for o in self.items])
            for key, matrix in model.w.items():
                index = np.unravel_index(np.abs(g[key]).argmax(), matrix.shape)
                original = matrix[index]
                matrix[index] = original + 0.001
                plus = loss()
                matrix[index] = original - 0.001
                minus = loss()
                matrix[index] = original
                self.assertAlmostEqual(
                    g[key][index],
                    (plus - minus) / 0.002,
                    delta=0.002,
                    msg=f"{mode} {key}",
                )

    @unittest.skipUnless(
        Path("target/release/auction-server").is_file(), "uv run aa build"
    )
    def test_live_jobs_and_matched_transfer(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)

            def run(name, target, *args):
                out = root / name
                subprocess.run(
                    [
                        sys.executable,
                        "-m",
                        "benchmarks.intelligence",
                        name,
                        f"configs/{target}.toml",
                        "--out",
                        str(out),
                        "--examples",
                        "4",
                        "--games",
                        "6",
                        "--epochs",
                        "1",
                        *args,
                    ],
                    check=True,
                    capture_output=True,
                )
                return json.loads((out / "report.json").read_text())["result"]

            perf = run("performance", "auction")
            self.assertTrue(perf["training"]["identical_weights"])
            self.assertTrue(perf["concurrent"]["passed"])
            self.assertEqual(perf["concurrent"]["games"], 12)
            transfer = run(
                "transfer",
                "expedition",
                "--source",
                "configs/dice.toml",
                "configs/dungeon.toml",
                "--replicas",
                "2",
                "--change",
                '{"difficulty":3}',
            )
            self.assertEqual(
                transfer["summary"]["unfamiliar"]["evidence"]["replicas"], 2
            )
            for replica in transfer["replicas"]:
                for condition in replica["adaptation"].values():
                    a = condition["arms"]
                    for key in ("labels", "epochs", "updates"):
                        self.assertEqual(
                            a["fresh"]["adaptation"][key],
                            a["pretrained"]["adaptation"][key],
                        )
                    self.assertEqual(
                        set(a["pretrained"]["forgetting"]), {"dice", "dungeon"}
                    )
                    self.assertEqual(
                        condition["negative_transfer"], condition["delta"] < 0
                    )

    def test_packed_equivalence(self):
        from benchmarks.intelligence.model import Memory, Policy, batch

        first = Policy("none")
        second = Policy("none", 4)
        requests = [
            (first, self.items[0]),
            (second, self.items[2]),
            (first, self.items[1]),
        ]
        reference = [m.forward(o, Memory())[0] for m, o in requests]
        for mode in ({}, {"mixed": True}, {"padded": True}):
            for a, b in zip(reference, batch(requests, **mode), strict=True):
                self.assertTrue(
                    np.allclose(a, b, atol=0.002 if mode.get("mixed") else 1e-6)
                )


if __name__ == "__main__":
    unittest.main()
