from __future__ import annotations

import json
import subprocess
from dataclasses import dataclass
from typing import Any, Dict, List

from ._errors import PhonedriverError, ServerError
from ._generated import ERROR_CLASSES

_KIND_BY_EXIT = {3: "needs_user", 4: "device_gone", 5: "needs_approval", 6: "assert_failed"}


@dataclass(frozen=True)
class Binary:
    command: List[str]
    env: Dict[str, str]
    cwd: str

    def run(self, args: List[str], timeout: float) -> "subprocess.CompletedProcess[str]":
        try:
            return subprocess.run(
                [*self.command, *args],
                stdin=subprocess.DEVNULL,
                capture_output=True,
                encoding="utf-8",
                errors="replace",
                env=self.env,
                cwd=self.cwd,
                timeout=timeout,
            )
        except FileNotFoundError:
            raise ServerError(
                f"{self.command[0]} was not found: install phonedriver or pass `bin` (or set PHONEDRIVER_BIN)"
            ) from None
        except subprocess.TimeoutExpired:
            raise ServerError(f"{args[0]} did not end in {timeout:g} s") from None


def failure(ran: "subprocess.CompletedProcess[str]") -> PhonedriverError:
    """The error of a command that failed, from its exit code and what it printed."""
    said = ran.stderr.splitlines()
    kind = _KIND_BY_EXIT.get(ran.returncode, "failed")
    data: Dict[str, Any] = {}
    if kind == "assert_failed":
        try:
            data = json.loads(ran.stdout)["assertions"][0]
        except (ValueError, KeyError, IndexError):
            pass
    reason = next((l[7:] for l in said if l.startswith("error: ")), None)
    hint = next((l[6:] for l in said if l.startswith("hint: ")), None)
    cls = ERROR_CLASSES.get(kind, PhonedriverError)
    error: PhonedriverError = cls(kind, reason or ran.stderr.strip() or f"phonedriver ended with code {ran.returncode}", hint=hint, data=data)
    return error
