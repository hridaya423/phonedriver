from __future__ import annotations

from typing import Any, Dict, Optional


class PhonedriverError(Exception):
    """Everything the daemon or the SDK refuses with. `code` is the JSON-RPC code of protocol.md, `kind` its name."""

    def __init__(
        self,
        kind: str,
        reason: str,
        *,
        code: Optional[int] = None,
        hint: Optional[str] = None,
        screen: Optional[str] = None,
        data: Optional[Dict[str, Any]] = None,
    ) -> None:
        self.kind = kind
        self.reason = reason
        self.code = code
        self.hint = hint
        self.screen = screen
        self.data: Dict[str, Any] = data or {}
        message = reason
        if hint:
            message += f"\nhint: {hint}"
        if screen:
            message += f"\nscreen now, against what you last saw:\n{screen}"
        super().__init__(message)


class ServerError(PhonedriverError):
    """The daemon or the binary could not be started, reached, or answered nothing."""

    def __init__(self, reason: str) -> None:
        super().__init__("server", reason)
