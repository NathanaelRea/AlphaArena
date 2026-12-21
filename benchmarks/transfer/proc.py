"""Run one native command with a timeout that also stops its children."""

from __future__ import annotations

import os
import signal
import subprocess
import time
from pathlib import Path
from typing import Any

from lib import REPO_ROOT, format_cmd


def run_step(argv: list[str], *, cwd: Path = REPO_ROOT, timeout: float | None = None) -> dict[str, Any]:
    """Run `argv` in its own process group. Never raises for a failed, missing or slow command.

    Returns `ok`, `reason` (empty on success), `command`, `returncode`, `stdout`, `stderr` and
    `wall_s`. On a timeout the whole group is killed, so actors, background evaluators and pipe
    simulators do not outlive the step.
    """
    command = format_cmd(argv)
    t0 = time.monotonic()
    base = {"command": command, "stdout": "", "stderr": "", "returncode": None}
    try:
        proc = subprocess.Popen(
            argv, cwd=str(cwd), stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, start_new_session=True
        )
    except OSError as exc:
        return base | {"ok": False, "reason": f"could not start: {exc}", "wall_s": 0.0}
    try:
        stdout, stderr = proc.communicate(timeout=timeout)
    except subprocess.TimeoutExpired:
        try:
            os.killpg(proc.pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
        stdout, stderr = proc.communicate()
        return base | {
            "ok": False,
            "reason": f"timed out after {timeout:.0f}s",
            "stdout": stdout,
            "stderr": stderr,
            "wall_s": time.monotonic() - t0,
        }
    except BaseException:
        try:
            os.killpg(proc.pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
        raise
    wall_s = time.monotonic() - t0
    reason = ""
    if proc.returncode != 0:
        lines = [line.strip() for line in (stderr or stdout).splitlines() if line.strip()]
        reason = f"exit {proc.returncode}: {lines[-1][:300] if lines else 'no output'}"
    return {"ok": proc.returncode == 0, "reason": reason, "command": command, "returncode": proc.returncode, "stdout": stdout, "stderr": stderr, "wall_s": wall_s}
