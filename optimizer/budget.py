"""Cost ledger and cancellation for native command executions.

A Budget owns one directory. Every attempt to run a command appends events to
``ledger.jsonl`` (fsynced, under an exclusive lock, so concurrent processes can
share one root) and writes its stdout and stderr to ``logs/<key>/<n>.stdout``
and ``.stderr``. The budget is the sum of attempt wall seconds (job seconds),
so two concurrent one-minute jobs spend two minutes. Attempts still running in
another live process are charged their elapsed time so far.

Every attempt is charged exactly once: a ``start`` event reserves the attempt
number, ``spawn`` names the child process, and one terminal ``end`` event
records its cost and status. When a Budget finds a started attempt whose runner
process has died, it kills the orphaned child process group, estimates the
wall time from the log modification times, and appends the missing ``end``
event with status ``interrupted``. Later readers see that event and never
recover the attempt again.

Cost values that could not be measured are ``None``; zero means measured zero.
"""

from __future__ import annotations

import fcntl
import json
import os
import re
import signal
import socket
import subprocess
import sys
import threading
import time
import uuid
from pathlib import Path
from typing import Callable

LEDGER = "ledger.jsonl"
LOCK = "ledger.lock"
POLL_S = 0.05
TERM_GRACE_S = 5.0
TAIL_BYTES = 4096
TAIL_LINES = 40
FAILURES = ("failed", "timeout", "budget", "memory", "error", "interrupted")

_thread_lock = threading.Lock()


def _now_unix() -> float:
    return time.time()


def _proc_start(pid: int | None) -> str | None:
    """Kernel start time of pid, used to tell a live process from a reused pid."""
    if not pid:
        return None
    try:
        stat = Path(f"/proc/{pid}/stat").read_text()
    except OSError:
        try:
            os.kill(pid, 0)
        except ProcessLookupError:
            return None
        except PermissionError:
            return "?"
        return "?"
    return stat.rsplit(")", 1)[1].split()[19]


def _alive(pid: int | None, started: str | None) -> bool:
    current = _proc_start(pid)
    if current is None:
        return False
    return started is None or current == "?" or started == "?" or current == started


def _group_rss_mb(pgid: int) -> float | None:
    """Resident memory of every process in a process group, or None off Linux."""
    try:
        entries = os.listdir("/proc")
    except OSError:
        return None
    page = os.sysconf("SC_PAGE_SIZE")
    total = 0
    for entry in entries:
        if not entry.isdigit():
            continue
        try:
            fields = Path(f"/proc/{entry}/stat").read_text().rsplit(")", 1)[1].split()
        except OSError:
            continue
        if int(fields[2]) == pgid:
            total += int(fields[21]) * page
    return total / (1024 * 1024)


def _maxrss_mb(usage) -> float | None:
    if usage is None or usage.ru_maxrss <= 0:
        return None
    scale = 1024 * 1024 if sys.platform == "darwin" else 1024
    return usage.ru_maxrss / scale


def _kill_group(pgid: int, sig: int) -> None:
    try:
        os.killpg(pgid, sig)
    except (ProcessLookupError, PermissionError):
        pass


def _tail(path: Path) -> str:
    try:
        with path.open("rb") as f:
            f.seek(0, os.SEEK_END)
            f.seek(max(0, f.tell() - TAIL_BYTES))
            data = f.read()
    except OSError:
        return ""
    return "\n".join(data.decode(errors="replace").splitlines()[-TAIL_LINES:])


def _safe(key: str) -> str:
    return re.sub(r"[^A-Za-z0-9._-]", "_", key) or "_"


class Budget:
    """Run commands against a shared wall-time budget with a durable cost ledger.

    ``clock`` supplies accounting time in seconds (tests pass a fake clock);
    timeouts are always enforced in real monotonic time.
    """

    def __init__(
        self,
        root: Path,
        seconds: float,
        memory_mb: int | None = None,
        *,
        clock: Callable[[], float] = time.time,
    ):
        if seconds < 0:
            raise ValueError("budget seconds must be nonnegative")
        if memory_mb is not None and memory_mb <= 0:
            raise ValueError("memory_mb must be positive")
        self.root = Path(root)
        self.seconds = float(seconds)
        self.memory_mb = memory_mb
        self._clock = clock
        self._host = socket.gethostname()
        self._pid = os.getpid()
        self._pid_start = _proc_start(self._pid)
        self.root.mkdir(parents=True, exist_ok=True)
        self._attempts()

    # Ledger ------------------------------------------------------------------

    def _locked(self):
        return _Lock(self.root / LOCK)

    def _read(self) -> list[dict]:
        events = []
        try:
            with (self.root / LEDGER).open() as f:
                for line in f:
                    try:
                        events.append(json.loads(line))
                    except json.JSONDecodeError:
                        pass  # A crash mid-append leaves one torn line.
        except FileNotFoundError:
            pass
        return events

    def _append(self, *events: dict) -> None:
        path = self.root / LEDGER
        fresh = not path.exists()
        data = "".join(json.dumps(e, sort_keys=True) + "\n" for e in events)
        with path.open("a") as f:
            f.write(data)
            f.flush()
            os.fsync(f.fileno())
        if fresh:
            fd = os.open(self.root, os.O_RDONLY)
            try:
                os.fsync(fd)
            finally:
                os.close(fd)

    def _fold(self, events: list[dict]) -> dict[str, dict]:
        attempts: dict[str, dict] = {}
        for event in events:
            entry = attempts.setdefault(event["id"], {})
            if event["event"] == "end" and "end" in entry:
                continue  # Keep the first terminal event only.
            entry[event["event"]] = event
        return attempts

    def _attempts(self) -> dict[str, dict]:
        with self._locked():
            return self._recover()

    def _recover(self) -> dict[str, dict]:
        """Fold the ledger by attempt, closing attempts whose runner died.

        The caller holds the ledger lock.
        """
        attempts = self._fold(self._read())
        orphans = []
        for attempt_id, entry in attempts.items():
            start = entry.get("start")
            if not start or "end" in entry:
                continue
            if start["host"] != self._host:
                continue  # Another machine owns it; leave it running.
            if _alive(start["runner_pid"], start["runner_start"]):
                continue
            orphans.append(self._interrupted(attempt_id, entry))
        if orphans:
            self._append(*orphans)
            for event in orphans:
                attempts[event["id"]]["end"] = event
        return attempts

    def _interrupted(self, attempt_id: str, entry: dict) -> dict:
        start = entry["start"]
        spawn = entry.get("spawn")
        if spawn and _alive(spawn["child_pid"], spawn["child_start"]):
            _kill_group(spawn["child_pid"], signal.SIGKILL)
        mtimes = []
        for name in ("stdout", "stderr"):
            try:
                mtimes.append((self.root / start[name]).stat().st_mtime)
            except OSError:
                pass
        wall = max(0.0, max(mtimes) - start["started_unix"]) if mtimes else None
        return {
            "event": "end",
            "id": attempt_id,
            "key": start["key"],
            "attempt": start["attempt"],
            "status": "interrupted",
            "wall_s": wall,
            "wall_estimated": True,
            "cpu_s": None,
            "peak_mb": None,
            "exit_code": None,
            "ended_unix": _now_unix(),
        }

    # Accounting --------------------------------------------------------------

    def _spent(self, attempts: dict[str, dict]) -> tuple[float, int]:
        spent = 0.0
        running = 0
        now = self._clock()
        for entry in attempts.values():
            if "end" in entry:
                spent += entry["end"].get("wall_s") or 0.0
            elif "start" in entry:
                running += 1
                spent += max(0.0, now - entry["start"]["started_at"])
        return spent, running

    @property
    def remaining(self) -> float:
        """Budget seconds left, negative once overspent."""
        spent, _ = self._spent(self._attempts())
        return self.seconds - spent

    def summary(self) -> dict:
        attempts = self._attempts()
        spent, running = self._spent(attempts)
        statuses = {name: 0 for name in ("ok",) + FAILURES}
        keys: dict[str, dict] = {}
        cpu = None
        peak = None
        steps = 0
        for entry in attempts.values():
            start = entry.get("start")
            if not start:
                continue
            item = keys.setdefault(
                start["key"], {"attempts": 0, "ok": False, "wall_s": 0.0}
            )
            item["attempts"] += 1
            end = entry.get("end")
            if not end:
                continue
            steps += 1
            statuses[end["status"]] = statuses.get(end["status"], 0) + 1
            item["ok"] = item["ok"] or end["status"] == "ok"
            item["wall_s"] += end.get("wall_s") or 0.0
            if end.get("cpu_s") is not None:
                cpu = (cpu or 0.0) + end["cpu_s"]
            if end.get("peak_mb") is not None:
                peak = max(peak or 0.0, end["peak_mb"])
        return {
            "budget_s": self.seconds,
            "spent_s": spent,
            "remaining_s": self.seconds - spent,
            "memory_mb": self.memory_mb,
            "attempts": sum(k["attempts"] for k in keys.values()),
            "finished": steps,
            "running": running,
            **statuses,
            "cpu_s": cpu,
            "peak_mb": peak,
            "keys": keys,
        }

    # Execution ---------------------------------------------------------------

    def run(self, key: str, argv: list[str], *, timeout: float | None = None) -> dict:
        """Run argv to completion and return its cost.

        Raises RuntimeError, with the log tail, when the budget is exhausted,
        the command cannot start, exits nonzero, times out or exceeds memory_mb.
        """
        if not key:
            raise ValueError("run requires a key")
        if timeout is not None and timeout <= 0:
            raise ValueError("timeout must be positive")
        argv = [str(a) for a in argv]
        attempt_id = uuid.uuid4().hex
        with self._locked():
            attempts = self._recover()
            spent, _ = self._spent(attempts)
            left = self.seconds - spent
            if left <= 0:
                raise RuntimeError(
                    f"budget exhausted before {key}: spent {spent:.3f}s of"
                    f" {self.seconds:.3f}s"
                )
            number = 1 + sum(
                1 for e in attempts.values() if e.get("start", {}).get("key") == key
            )
            logs = Path("logs") / _safe(key)
            (self.root / logs).mkdir(parents=True, exist_ok=True)
            stdout = logs / f"{number}.stdout"
            stderr = logs / f"{number}.stderr"
            started_at = self._clock()
            self._append(
                {
                    "event": "start",
                    "id": attempt_id,
                    "key": key,
                    "attempt": number,
                    "argv": argv,
                    "timeout": timeout,
                    "host": self._host,
                    "runner_pid": self._pid,
                    "runner_start": self._pid_start,
                    "stdout": str(stdout),
                    "stderr": str(stderr),
                    "started_at": started_at,
                    "started_unix": _now_unix(),
                }
            )
        limit = left if timeout is None else min(timeout, left)
        cost = {
            "key": key,
            "attempt": number,
            "id": attempt_id,
            "argv": argv,
            "status": "error",
            "wall_s": None,
            "cpu_s": None,
            "peak_mb": None,
            "exit_code": None,
            "stdout": str(self.root / stdout),
            "stderr": str(self.root / stderr),
        }
        detail = ""
        try:
            detail = self._execute(argv, limit, timeout, cost, started_at)
        except Exception as error:
            cost["status"] = "error"
            detail = f"{type(error).__name__}: {error}"
            with open(self.root / stderr, "a") as f:
                f.write(detail + "\n")
            if cost["wall_s"] is None:
                cost["wall_s"] = max(0.0, self._clock() - started_at)
        except BaseException:
            cost["status"] = "interrupted"
            if cost["wall_s"] is None:
                cost["wall_s"] = max(0.0, self._clock() - started_at)
            self._finish(cost)
            raise
        self._finish(cost)
        if cost["status"] != "ok":
            tail = _tail(self.root / stderr) or _tail(self.root / stdout)
            raise RuntimeError(
                f"{key} attempt {number} {cost['status']}"
                f"{': ' + detail if detail else ''}"
                f" (log {cost['stderr']})"
                + (f"\n{tail}" if tail else "")
            )
        return cost

    def _finish(self, cost: dict) -> None:
        with self._locked():
            self._append(
                {
                    "event": "end",
                    **{k: v for k, v in cost.items() if k not in ("argv", "stdout", "stderr")},
                    "ended_unix": _now_unix(),
                }
            )

    def _execute(
        self,
        argv: list[str],
        limit: float,
        timeout: float | None,
        cost: dict,
        started_at: float,
    ) -> str:
        with open(cost["stdout"], "wb") as out, open(cost["stderr"], "wb") as err:
            process = subprocess.Popen(
                argv,
                stdin=subprocess.DEVNULL,
                stdout=out,
                stderr=err,
                start_new_session=True,
            )
        pid = process.pid
        with self._locked():
            self._append(
                {
                    "event": "spawn",
                    "id": cost["id"],
                    "child_pid": pid,
                    "child_start": _proc_start(pid),
                }
            )
        deadline = time.monotonic() + limit
        peak = None
        reason = None
        status = usage = None
        try:
            while True:
                reaped, status, usage = os.wait4(pid, os.WNOHANG)
                if reaped:
                    break
                rss = _group_rss_mb(pid)
                if rss is not None:
                    peak = max(peak or 0.0, rss)
                if reason is None:
                    if self.memory_mb is not None and rss is not None and rss > self.memory_mb:
                        reason = "memory"
                    elif time.monotonic() >= deadline:
                        reason = "timeout" if timeout is not None and timeout <= limit else "budget"
                    if reason:
                        _kill_group(pid, signal.SIGTERM)
                        deadline = time.monotonic() + TERM_GRACE_S
                elif time.monotonic() >= deadline:
                    _kill_group(pid, signal.SIGKILL)
                time.sleep(POLL_S)
        except BaseException:
            _kill_group(pid, signal.SIGKILL)
            _, status, usage = os.wait4(pid, 0)
            raise
        finally:
            process.returncode = 0 if status is None else os.waitstatus_to_exitcode(status)
            _kill_group(pid, signal.SIGKILL)  # Reap stragglers left in the group.
            cost["wall_s"] = max(0.0, self._clock() - started_at)
            if usage is not None:
                cost["cpu_s"] = usage.ru_utime + usage.ru_stime
            rusage_peak = _maxrss_mb(usage)
            known = [p for p in (peak, rusage_peak) if p is not None]
            cost["peak_mb"] = max(known) if known else None
        code = os.waitstatus_to_exitcode(status)
        cost["exit_code"] = code
        if reason == "memory":
            cost["status"] = "memory"
            return f"exceeded {self.memory_mb} MB (peak {cost['peak_mb']:.1f} MB)"
        if reason == "timeout":
            cost["status"] = "timeout"
            return f"timed out after {timeout:g}s"
        if reason == "budget":
            cost["status"] = "budget"
            return f"budget ran out after {limit:.3f}s"
        cost["status"] = "ok" if code == 0 else "failed"
        return "" if code == 0 else f"exit code {code}"


class _Lock:
    """Exclusive lock across threads and processes sharing a Budget root."""

    def __init__(self, path: Path):
        self.path = path

    def __enter__(self):
        _thread_lock.acquire()
        try:
            self.fd = os.open(self.path, os.O_RDWR | os.O_CREAT, 0o644)
            fcntl.flock(self.fd, fcntl.LOCK_EX)
        except BaseException:
            _thread_lock.release()
            raise
        return self

    def __exit__(self, *_):
        try:
            fcntl.flock(self.fd, fcntl.LOCK_UN)
            os.close(self.fd)
        finally:
            _thread_lock.release()
