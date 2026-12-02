from __future__ import annotations

import os
from contextlib import contextmanager
from typing import Any, Dict, Iterator, Optional, Sequence, Union

from ._generated import SPECS, SetFields, Verbs
from ._results import Reply, Screenshot, reading_of
from ._transport import Transport


class Phone(Verbs):
    """A device, driven by one `phonedriver mcp` session. Its lease ends when `close()` runs or the process dies."""

    def __init__(
        self,
        device: Optional[str] = None,
        *,
        bin: Union[str, Sequence[str], None] = None,
        env: Optional[Dict[str, str]] = None,
        cwd: Optional[str] = None,
        call_timeout: float = 300.0,
    ) -> None:
        self.device = device or os.environ.get("PHONEDRIVER_DEVICE")
        self._transport = Transport(bin, env, cwd, call_timeout)

    def call(self, tool: str, args: Optional[Dict[str, Any]] = None) -> Reply:
        """Call any tool of the server by name, for what the verbs do not cover."""
        args = dict(args or {})
        if self.device and "device" not in args:
            args["device"] = self.device
        return self._transport.call(tool, args)

    def _run(self, verb: str, positional: Dict[str, Any], options: Dict[str, Any]) -> Any:
        spec = SPECS[verb]
        args: Dict[str, Any] = dict(spec.get("fixed", {}))
        for source in (positional, options):
            for key, value in source.items():
                if value is not None:
                    args[key] = _fields(value) if key == "fields" else value
        if "step" in spec:
            top: Dict[str, Any] = {k: args.pop(k) for k in ("autonomous", "expect", "keep") if k in args}
            reply = self.call(spec["tool"], {"steps": [{"tool": spec["step"], **args}], **top})
        else:
            reply = self.call(spec["tool"], args)
        kind = spec["reply"]
        if kind == "elements":
            return reply.elements
        if kind == "reading":
            return reading_of(reply)
        if kind == "screenshot":
            return Screenshot(reply.text, reply.images)
        return reply

    def close(self) -> None:
        """End the session: its lease on the device goes with it."""
        try:
            self.release()
        except Exception:
            pass
        self._transport.close()

    def __enter__(self) -> "Phone":
        return self

    def __exit__(self, *_: object) -> None:
        self.close()


def _fields(fields: SetFields) -> Any:
    if isinstance(fields, dict):
        return [{"field": k, "value": v} for k, v in fields.items()]
    return list(fields)


def connect(device: Optional[str] = None, **options: Any) -> Phone:
    """Start `phonedriver mcp` and return the phone it drives."""
    return Phone(device, **options)


@contextmanager
def with_phone(device: Optional[str] = None, **options: Any) -> Iterator[Phone]:
    """Connect, and always close, so the device is released when the test ends or fails."""
    phone = Phone(device, **options)
    try:
        yield phone
    finally:
        phone.close()
