from __future__ import annotations

import json
import os
import subprocess
import threading
from typing import Any, Dict, List, Optional, Sequence, Union

from ._errors import PhonedriverError, ServerError
from ._generated import ERROR_CLASSES, ERROR_CODES
from ._results import Reply

_STDERR_KEPT = 4000
# A start is not a call: with a 200 ms call limit a loaded Windows host failed `initialize`.
_START_TIMEOUT = 30.0
_NAME_THE_DEVICE = {"ambiguous_device", "no_device"}
_DEVICE_HINT = "In the SDK, pass `device` to connect() or set PHONEDRIVER_DEVICE."


class Transport:
    """One `phonedriver mcp` child, spoken to in MCP's JSON-RPC lines over stdio. Calls run one at a time."""

    def __init__(
        self,
        bin: Union[str, Sequence[str], None] = None,
        env: Optional[Dict[str, str]] = None,
        cwd: Optional[str] = None,
        call_timeout: float = 300.0,
    ) -> None:
        command: List[str] = [bin] if isinstance(bin, str) else list(bin or [])
        if not command:
            command = [os.environ.get("PHONEDRIVER_BIN", "phonedriver")]
        self._call_timeout = call_timeout
        self._lock = threading.Lock()
        self._cond = threading.Condition()
        self._answers: Dict[int, Dict[str, Any]] = {}
        self._next = 1
        self._stderr = ""
        self._closed: Optional[ServerError] = None
        try:
            self._child = subprocess.Popen(
                [*command, "mcp"],
                stdin=subprocess.PIPE,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                env={**os.environ, **(env or {})},
                cwd=cwd,
                text=True,
                encoding="utf-8",
                errors="replace",
                bufsize=1,
            )
        except FileNotFoundError:
            raise ServerError(
                f"{command[0]} was not found: install phonedriver or pass `bin` (or set PHONEDRIVER_BIN)"
            ) from None
        threading.Thread(target=self._read, daemon=True).start()
        threading.Thread(target=self._drain, daemon=True).start()
        try:
            self._request(
                "initialize",
                {
                    "protocolVersion": "2025-06-18",
                    "capabilities": {},
                    "clientInfo": {"name": "phonedriver-sdk", "version": "0.1.0"},
                },
                max(self._call_timeout, _START_TIMEOUT),
            )
            self._send({"jsonrpc": "2.0", "method": "notifications/initialized"})
        except BaseException:
            self.close()
            raise

    def _read(self) -> None:
        assert self._child.stdout is not None
        try:
            for line in self._child.stdout:
                try:
                    message = json.loads(line)
                except ValueError:
                    continue
                if isinstance(message.get("id"), int):
                    with self._cond:
                        self._answers[message["id"]] = message
                        self._cond.notify_all()
        finally:
            code = self._child.wait()
            with self._cond:
                tail = self._stderr.strip()
                self._closed = ServerError(f"phonedriver mcp exited (code {code})" + (f": {tail}" if tail else ""))
                self._cond.notify_all()

    def _drain(self) -> None:
        assert self._child.stderr is not None
        for chunk in self._child.stderr:
            self._stderr = (self._stderr + chunk)[-_STDERR_KEPT:]

    def _send(self, message: Dict[str, Any]) -> None:
        if self._closed:
            raise self._closed
        assert self._child.stdin is not None
        try:
            self._child.stdin.write(json.dumps(message) + "\n")
            self._child.stdin.flush()
        except (BrokenPipeError, OSError):
            raise self._closed or ServerError("phonedriver mcp is not reading") from None

    def _request(self, method: str, params: Dict[str, Any], timeout: Optional[float] = None) -> Any:
        timeout = self._call_timeout if timeout is None else timeout
        with self._cond:
            ident = self._next
            self._next += 1
        self._send({"jsonrpc": "2.0", "id": ident, "method": method, "params": params})
        with self._cond:
            if not self._cond.wait_for(lambda: ident in self._answers or self._closed, timeout):
                raise ServerError(f"{method} got no answer in {timeout:g} s")
            if ident in self._answers:
                answer = self._answers.pop(ident)
                if "error" in answer:
                    raise ServerError(
                        f"the server answered with a protocol error: {answer['error'].get('message', 'unknown')}"
                    )
                return answer["result"]
            assert self._closed is not None
            raise self._closed

    def call(self, tool: str, args: Dict[str, Any]) -> Reply:
        """Call a tool. A refusal is raised as its typed error; anything else is a Reply."""
        with self._lock:
            return to_reply(self._request("tools/call", {"name": tool, "arguments": args}))

    def close(self) -> None:
        if self._closed:
            return
        assert self._child.stdin is not None
        try:
            self._child.stdin.close()
        except OSError:
            pass
        try:
            self._child.wait(5)
        except subprocess.TimeoutExpired:
            self._child.kill()
            self._child.wait()


def to_reply(result: Dict[str, Any]) -> Reply:
    content = result.get("content", [])
    text = "\n".join(c.get("text", "") for c in content if c.get("type") == "text")
    images = [(c.get("data", ""), c.get("mimeType", "image/png")) for c in content if c.get("type") == "image"]
    meta = (result.get("_meta") or {}).get("phonedriver")
    if meta:
        raise refusal(meta, text)
    if result.get("isError"):
        raise PhonedriverError("failed", text, text=text)
    return Reply(text, images)


def refusal(meta: Dict[str, Any], text: str) -> PhonedriverError:
    code = meta.get("code")
    kind = meta.get("name") or (ERROR_CODES.get(code) if code is not None else None) or "failed"
    cls = ERROR_CLASSES.get(kind, PhonedriverError)
    hint = meta.get("hint")
    if kind in _NAME_THE_DEVICE:
        hint = f"{hint}\n{_DEVICE_HINT}" if hint else _DEVICE_HINT
        text = f"{text}\n{_DEVICE_HINT}"
    error: PhonedriverError = cls(
        kind,
        meta.get("message") or text,
        code=code,
        hint=hint,
        screen=meta.get("screen"),
        data=meta.get("data"),
        text=text,
    )
    return error
