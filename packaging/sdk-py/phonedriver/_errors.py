from __future__ import annotations

from typing import Any, Dict, Optional


class PhonedriverError(Exception):
    """Everything the server or the SDK refuses with. `code` is the JSON-RPC code of protocol.md, `kind` its name."""

    def __init__(
        self,
        kind: str,
        reason: str,
        *,
        code: Optional[int] = None,
        hint: Optional[str] = None,
        screen: Optional[str] = None,
        data: Optional[Dict[str, Any]] = None,
        text: Optional[str] = None,
    ) -> None:
        self.kind = kind
        self.reason = reason
        self.code = code
        self.hint = hint
        self.screen = screen
        self.data: Dict[str, Any] = data or {}
        message = text
        if message is None:
            message = reason
            if hint:
                message += f"\nhint: {hint}"
            if screen:
                message += f"\nscreen now:\n{screen}"
        super().__init__(message)


class ServerError(PhonedriverError):
    """`phonedriver mcp` could not be started or went away."""

    def __init__(self, reason: str) -> None:
        super().__init__("server", reason)


class NotBuilt(PhonedriverError):
    """A method that waits for a server feature that is not built yet."""

    def __init__(self, what: str) -> None:
        super().__init__(
            "not_built",
            f"{what} is not built yet",
            hint="It arrives with the `assert` command; use `check` for now.",
        )
