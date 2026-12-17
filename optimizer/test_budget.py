"""Budget tests. Run from the repository root: python3 -m unittest optimizer.test_budget"""

import json
import os
import signal
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from pathlib import Path

from optimizer.budget import Budget, _proc_start

PY = sys.executable


class FileClock:
    """Fake clock read from a file, so a child command can advance it."""

    def __init__(self, path: Path):
        self.path = path
        path.write_text("0")

    def __call__(self) -> float:
        return float(self.path.read_text())

    def advance(self, seconds: float) -> list[str]:
        """argv that moves the fake clock forward by seconds."""
        return [
            PY,
            "-c",
            "import sys,pathlib;p=pathlib.Path(sys.argv[1]);"
            "p.write_text(str(float(p.read_text())+float(sys.argv[2])))",
            str(self.path),
            str(seconds),
        ]


def events(root: Path) -> list[dict]:
    return [json.loads(line) for line in (root / "ledger.jsonl").read_text().splitlines()]


class BudgetTest(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.root = Path(self.tmp.name) / "budget"
        self.clock = FileClock(Path(self.tmp.name) / "clock")

    def tearDown(self):
        self.tmp.cleanup()

    def test_success_records_cost_and_logs(self):
        budget = Budget(self.root, 60)
        cost = budget.run("hello", [PY, "-c", "import sys;print('out');print('err',file=sys.stderr)"])
        self.assertEqual(cost["status"], "ok")
        self.assertEqual(cost["attempt"], 1)
        self.assertEqual(cost["exit_code"], 0)
        self.assertGreaterEqual(cost["wall_s"], 0.0)
        self.assertIsNotNone(cost["cpu_s"])
        self.assertGreater(cost["peak_mb"], 0.0)
        self.assertEqual(Path(cost["stdout"]).read_text(), "out\n")
        self.assertEqual(Path(cost["stderr"]).read_text(), "err\n")
        self.assertEqual([e["event"] for e in events(self.root)], ["start", "spawn", "end"])
        summary = budget.summary()
        self.assertEqual((summary["attempts"], summary["ok"], summary["running"]), (1, 1, 0))
        self.assertTrue(summary["keys"]["hello"]["ok"])
        self.assertAlmostEqual(summary["spent_s"] + summary["remaining_s"], 60.0)

    def test_failure_raises_with_log_tail_and_is_charged(self):
        budget = Budget(self.root, 60, clock=self.clock)
        argv = [PY, "-c", "import sys;print('boom detail',file=sys.stderr);sys.exit(3)"]
        with self.assertRaisesRegex(RuntimeError, r"(?s)failed: exit code 3.*boom detail"):
            budget.run("bad", argv)
        with self.assertRaises(RuntimeError):
            budget.run("bad", argv)
        summary = budget.summary()
        self.assertEqual((summary["failed"], summary["keys"]["bad"]["attempts"]), (2, 2))
        self.assertTrue((self.root / "logs/bad/2.stderr").exists())

    def test_exec_failure_leaves_unmeasured_costs_missing(self):
        budget = Budget(self.root, 60, clock=self.clock)
        with self.assertRaisesRegex(RuntimeError, "error: FileNotFoundError"):
            budget.run("missing", ["/nonexistent/alphaarena-binary"])
        end = events(self.root)[-1]
        self.assertEqual((end["status"], end["wall_s"]), ("error", 0.0))
        self.assertIsNone(end["cpu_s"])
        self.assertIsNone(end["peak_mb"])
        self.assertIsNone(budget.summary()["cpu_s"])

    def test_timeout_kills_process_group(self):
        budget = Budget(self.root, 60)
        start = time.monotonic()
        with self.assertRaisesRegex(RuntimeError, "timeout: timed out after 0.3s"):
            budget.run("slow", [PY, "-c", "print('started',flush=True);import time;time.sleep(30)"], timeout=0.3)
        self.assertLess(time.monotonic() - start, 10)
        self.assertEqual(budget.summary()["timeout"], 1)

    def test_budget_exhaustion_with_fake_clock(self):
        budget = Budget(self.root, 60, clock=self.clock)
        self.assertEqual(budget.run("a", self.clock.advance(50))["wall_s"], 50.0)
        self.assertEqual(budget.remaining, 10.0)
        budget.run("b", self.clock.advance(20))
        self.assertEqual(budget.remaining, -10.0)
        before = len(events(self.root))
        with self.assertRaisesRegex(RuntimeError, "budget exhausted before c"):
            budget.run("c", ["true"])
        self.assertEqual(len(events(self.root)), before)

    def test_remaining_budget_caps_the_timeout(self):
        budget = Budget(self.root, 0.3)
        with self.assertRaisesRegex(RuntimeError, "budget: budget ran out"):
            budget.run("long", [PY, "-c", "import time;time.sleep(30)"], timeout=100)
        self.assertEqual(budget.summary()["budget"], 1)

    def test_resume_counts_each_attempt_once(self):
        budget = Budget(self.root, 100, clock=self.clock)
        budget.run("a", self.clock.advance(30))
        with self.assertRaises(RuntimeError):
            budget.run("b", [PY, "-c", "import sys;sys.exit(1)"])
        first = budget.summary()
        for _ in range(2):
            reopened = Budget(self.root, 100, clock=self.clock)
            self.assertEqual(reopened.summary(), first)
        self.assertEqual(reopened.remaining, 70.0)
        self.assertEqual(reopened.run("b", ["true"])["attempt"], 2)

    def test_torn_final_line_is_ignored(self):
        budget = Budget(self.root, 100, clock=self.clock)
        budget.run("a", self.clock.advance(5))
        with (self.root / "ledger.jsonl").open("a") as f:
            f.write('{"event": "st')
        self.assertEqual(Budget(self.root, 100, clock=self.clock).remaining, 95.0)

    def test_killed_runner_is_recovered_once_and_child_is_killed(self):
        child_pid = Path(self.tmp.name) / "child.pid"
        script = (
            "import sys;from pathlib import Path;from optimizer.budget import Budget;"
            "Budget(Path(sys.argv[1]),100).run('stuck',[sys.executable,'-c',"
            "'import os,sys,time;open(sys.argv[1],\"w\").write(str(os.getpid()));time.sleep(60)',sys.argv[2]])"
        )
        repo = Path(__file__).resolve().parent.parent
        runner = subprocess.Popen([PY, "-c", script, str(self.root), str(child_pid)], cwd=repo)
        try:
            deadline = time.monotonic() + 20
            while not (child_pid.exists() and child_pid.read_text()):
                self.assertLess(time.monotonic(), deadline, "runner never started its child")
                time.sleep(0.05)
            pid = int(child_pid.read_text())
            time.sleep(0.2)
        finally:
            runner.send_signal(signal.SIGKILL)
            runner.wait()
        self.assertIsNotNone(_proc_start(pid))
        summary = Budget(self.root, 100).summary()
        self.assertEqual((summary["interrupted"], summary["running"]), (1, 0))
        deadline = time.monotonic() + 5
        while _proc_start(pid) is not None and time.monotonic() < deadline:
            time.sleep(0.05)
        self.assertIsNone(_proc_start(pid), "orphaned child kept running")
        Budget(self.root, 100).summary()
        ends = [e for e in events(self.root) if e["event"] == "end"]
        self.assertEqual(len(ends), 1)
        self.assertTrue(ends[0]["wall_estimated"])
        self.assertIsNone(ends[0]["cpu_s"])

    def test_concurrent_jobs_share_one_ledger(self):
        errors = []

        def job(i):
            try:
                Budget(self.root, 100).run("same" if i % 2 else f"key{i}", [PY, "-c", "pass"])
            except Exception as error:  # pragma: no cover - reported below
                errors.append(error)

        threads = [threading.Thread(target=job, args=(i,)) for i in range(8)]
        for thread in threads:
            thread.start()
        for thread in threads:
            thread.join()
        self.assertEqual(errors, [])
        summary = Budget(self.root, 100).summary()
        self.assertEqual((summary["attempts"], summary["ok"], summary["running"]), (8, 8, 0))
        numbers = sorted(e["attempt"] for e in events(self.root) if e["event"] == "start" and e["key"] == "same")
        self.assertEqual(numbers, [1, 2, 3, 4])

    def test_running_attempt_is_charged_to_other_jobs(self):
        go = Path(self.tmp.name) / "go"
        budget = Budget(self.root, 60, clock=self.clock)
        wait = [PY, "-c", "import sys,time,os\nwhile not os.path.exists(sys.argv[1]): time.sleep(0.02)", str(go)]
        thread = threading.Thread(target=budget.run, args=("long", wait))
        thread.start()
        try:
            deadline = time.monotonic() + 10
            while Budget(self.root, 60, clock=self.clock).summary()["running"] != 1:
                self.assertLess(time.monotonic(), deadline)
                time.sleep(0.02)
            self.clock.path.write_text("25")
            self.assertEqual(Budget(self.root, 60, clock=self.clock).remaining, 35.0)
        finally:
            go.write_text("")
            thread.join()
        self.assertEqual(budget.summary()["running"], 0)

    def test_memory_limit(self):
        budget = Budget(self.root, 60, memory_mb=64)
        hog = [PY, "-c", "import time;x=b'x'*(256<<20);time.sleep(30)"]
        with self.assertRaisesRegex(RuntimeError, "memory: exceeded 64 MB"):
            budget.run("hog", hog)
        end = events(self.root)[-1]
        self.assertEqual(end["status"], "memory")
        self.assertGreater(end["peak_mb"], 64)


if __name__ == "__main__":
    unittest.main()
