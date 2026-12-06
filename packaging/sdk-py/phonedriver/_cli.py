from __future__ import annotations

import json
import os
import signal
import subprocess
import sys
import threading
import time
from typing import Any, Dict, List, Mapping, Optional

from ._errors import PhonedriverError, ServerError
from ._generated import ERROR_CLASSES

_KIND_BY_EXIT = {3: "needs_user", 4: "device_gone", 5: "needs_approval", 6: "assert_failed"}
_GRACE = 1.0
_GONE = 5.0


def cancelled() -> ServerError:
    return ServerError("the call was cancelled")


if sys.platform == "win32":

    def _end(child: "subprocess.Popen[str]") -> None:
        try:
            subprocess.run(
                ["taskkill", "/T", "/F", "/PID", str(child.pid)],
                stdin=subprocess.DEVNULL,
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
                timeout=_GONE,
                check=False,
            )
        except (OSError, subprocess.SubprocessError):
            pass
        if child.poll() is None:
            child.kill()

else:

    def _group_alive(child: "subprocess.Popen[str]") -> bool:
        child.poll()
        try:
            os.killpg(child.pid, 0)
        except ProcessLookupError:
            return False
        except PermissionError:
            pass
        return True

    def _signal_group(child: "subprocess.Popen[str]", sig: int) -> None:
        try:
            os.killpg(child.pid, sig)
        except OSError:
            pass

    def _until_gone(child: "subprocess.Popen[str]", seconds: float) -> bool:
        deadline = time.monotonic() + seconds
        while _group_alive(child):
            if time.monotonic() >= deadline:
                return False
            time.sleep(0.02)
        return True

    def _end(child: "subprocess.Popen[str]") -> None:
        _signal_group(child, signal.SIGTERM)
        if not _until_gone(child, _GRACE):
            _signal_group(child, signal.SIGKILL)
            _until_gone(child, _GONE)


def _stop(child: "subprocess.Popen[str]") -> None:
    """Stops the command and every process it started (npx's launcher, a build `dev` runs), and waits for them."""
    _end(child)
    child.wait()
    # A process the command started may hold the pipes open after it is gone. On Windows a thread is still
    # reading them, and closing would wait for it.
    if sys.platform != "win32":
        for pipe in (child.stdout, child.stderr):
            if pipe:
                pipe.close()


class Binary:
    def __init__(self, command: List[str], env: Dict[str, str], cwd: str) -> None:
        self.command = command
        self.env = env
        self.cwd = cwd
        self.cancelled = threading.Event()
        """Set to end the call in hand, from another thread."""

    def run(self, args: List[str], timeout: float, env: Optional[Mapping[str, str]] = None) -> "subprocess.CompletedProcess[str]":
        if self.cancelled.is_set():
            raise cancelled()
        try:
            child = subprocess.Popen(
                [*self.command, *args],
                stdin=subprocess.DEVNULL,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                encoding="utf-8",
                errors="replace",
                env=dict(self.env if env is None else env),
                cwd=self.cwd,
                start_new_session=sys.platform != "win32",
            )
        except FileNotFoundError:
            raise ServerError(
                f"{self.command[0]} was not found: install phonedriver (`npx -y phonedriver --version` downloads it) or pass `bin` (or set PHONEDRIVER_BIN)"
            ) from None
        deadline = time.monotonic() + timeout
        try:
            while True:
                try:
                    out, err = child.communicate(timeout=max(0.0, min(0.05, deadline - time.monotonic())))
                    return subprocess.CompletedProcess(child.args, child.returncode, out, err)
                except subprocess.TimeoutExpired:
                    if self.cancelled.is_set():
                        raise cancelled() from None
                    if time.monotonic() >= deadline:
                        raise ServerError(f"{args[0]} did not end in {timeout:g} s, and its process was stopped") from None
        except BaseException:
            _stop(child)
            raise


def failure(ran: "subprocess.CompletedProcess[str]") -> PhonedriverError:
    """The error of a command that failed, from its exit code and what it printed."""
    said = ran.stderr.splitlines()
    kind = _KIND_BY_EXIT.get(ran.returncode, "failed")
    data: Dict[str, Any] = {}
    if kind == "assert_failed":
        try:
            every = json.loads(ran.stdout)["assertions"]
            data = dict(next((a for a in every if a.get("ok") is not True), every[0]))
            if len(every) > 1:
                data["assertions"] = every
        except (ValueError, KeyError, IndexError, TypeError):
            pass
    reason = next((l[7:] for l in said if l.startswith("error: ")), None)
    hint = next((l[6:] for l in said if l.startswith("hint: ")), None)
    cls = ERROR_CLASSES.get(kind, PhonedriverError)
    error: PhonedriverError = cls(kind, reason or ran.stderr.strip() or f"phonedriver ended with code {ran.returncode}", hint=hint, data=data)
    return error
