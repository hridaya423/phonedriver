from __future__ import annotations

import json
import os
import re
import secrets
import threading
import time
from typing import Any, Callable, Dict, Optional, Set

from ._cli import Binary
from ._errors import PhonedriverError, ServerError
from ._generated import ERROR_CLASSES, ERROR_CODES
from ._socket import Stream, socket_path

VERSION = "0.2.0"

_START_TIMEOUT = 30.0
_READY_WAIT = 3.0
_RELEASE_TIMEOUT = 5.0
_VERSION_MISMATCH = -32010
_OLDEST = (0, 2, 0)
_NAME_THE_DEVICE = {"ambiguous_device", "no_device"}
_DEVICE_HINT = "In the SDK, pass `device` to connect() or set PHONEDRIVER_DEVICE."


def refusal(error: Dict[str, Any], extra: Optional[Dict[str, Any]] = None, screen_now: Optional[str] = None) -> PhonedriverError:
    """The typed error for what the daemon refused with."""
    data = dict(error.get("data") or {})
    code = error.get("code")
    kind = data.pop("code_name", None) or ERROR_CODES.get(code or 0, "failed")
    hint = data.pop("hint", None)
    screen = data.pop("screen", None)
    if kind in _NAME_THE_DEVICE:
        hint = f"{hint}\n{_DEVICE_HINT}" if hint else _DEVICE_HINT
    cls = ERROR_CLASSES.get(kind, PhonedriverError)
    raised: PhonedriverError = cls(
        kind, error.get("message") or kind, code=code, hint=hint, screen=screen_now or screen, data={**data, **(extra or {})}
    )
    return raised


class _Refused(Exception):
    def __init__(self, error: Dict[str, Any]) -> None:
        super().__init__(error.get("message"))
        self.error = error


class _Connection:
    def __init__(self, stream: Stream) -> None:
        self._stream: Optional[Stream] = stream
        self._buffer = bytearray()
        self._next = 1
        self._gone = ServerError("this phone is closed")
        self.overdue: Set[int] = set()
        """Calls still running at the daemon, which runs the calls of a connection one at a time."""

    def request(self, method: str, params: Dict[str, Any], timeout: float) -> Any:
        if self._stream is None:
            raise self._gone
        ident = self._next
        self._next += 1
        deadline = time.monotonic() + timeout
        line = json.dumps({"jsonrpc": "2.0", "id": ident, "method": method, "params": params}) + "\n"
        try:
            self._stream.send(line.encode("utf-8"), deadline)
        except TimeoutError:
            self.hang_up(f"{method} could not be sent in {timeout:g} s")
            raise self._gone from None
        except OSError as e:
            self.hang_up(f"lost the daemon: {e.strerror or e}")
            raise self._gone from None
        while True:
            try:
                answer = self._line(deadline)
            except TimeoutError:
                self.overdue.add(ident)
                raise ServerError(f"{method} got no answer in {timeout:g} s") from None
            if not isinstance(answer.get("id"), int):
                continue
            if answer["id"] != ident:
                self.overdue.discard(answer["id"])
                continue
            if "error" in answer:
                raise _Refused(answer["error"])
            return answer.get("result")

    def _line(self, deadline: float) -> Dict[str, Any]:
        searched = 0
        while True:
            end = self._buffer.find(b"\n", searched)
            if end >= 0:
                line = bytes(self._buffer[:end])
                del self._buffer[: end + 1]
                try:
                    message: Dict[str, Any] = json.loads(line)
                except ValueError:
                    self.hang_up("the daemon sent a line that is not JSON")
                    raise self._gone from None
                return message
            searched = len(self._buffer)
            assert self._stream is not None
            try:
                chunk = self._stream.receive(deadline)
            except TimeoutError:
                raise
            except OSError as e:
                self.hang_up(f"lost the daemon: {e.strerror or e}")
                raise self._gone from None
            if not chunk:
                self.hang_up("the daemon closed the connection")
                raise self._gone
            self._buffer += chunk

    def hang_up(self, why: str) -> None:
        if self._stream is not None:
            self._gone = ServerError(why)
            self._stream.close()
            self._stream = None


def _listening(path: str) -> Optional[Stream]:
    try:
        return Stream(path)
    except OSError:
        return None


def _installed_version(binary: Binary) -> Optional[str]:
    found = re.search(r"phonedriver (\S+)", binary.run(["--version"], _START_TIMEOUT).stdout)
    return found.group(1) if found else None


def _speaks(version: str) -> bool:
    parts = re.match(r"(\d+)\.(\d+)\.(\d+)", version)
    return parts is not None and tuple(map(int, parts.groups())) >= _OLDEST


def _too_old(installed: Optional[str], refused: Optional[Dict[str, Any]] = None) -> PhonedriverError:
    oldest = ".".join(map(str, _OLDEST))
    data = {
        **((refused or {}).get("data") or {}),
        "code_name": "version_mismatch",
        "hint": f"Upgrade phonedriver to {oldest} or newer, or pass `bin` (or set PHONEDRIVER_BIN) to one that is.",
    }
    found = installed or "of no version it names"
    message = f"the installed phonedriver is {found}, and this SDK needs {oldest} or newer"
    return refusal({"code": _VERSION_MISMATCH, "message": message, "data": data})


def _start_daemon(binary: Binary, session: str) -> None:
    env = {k: v for k, v in binary.env.items() if k != "PHONEDRIVER_DEVICE"}
    ran = Binary(binary.command, env, binary.cwd).run(["expect", "--session", session], _START_TIMEOUT)
    if ran.returncode == 0:
        return
    # phonedriver 0.1 has no `expect`, so an old binary fails here before it can be greeted.
    installed = _installed_version(binary)
    if installed is not None and not _speaks(installed):
        raise _too_old(installed)
    raise ServerError(f"the daemon could not be started: {ran.stderr.strip() or f'code {ran.returncode}'}")


def _gone(path: str) -> None:
    deadline = time.monotonic() + _READY_WAIT
    while (old := _listening(path)) is not None:
        old.close()
        if time.monotonic() >= deadline:
            raise ServerError(
                f"the daemon of another version did not stop in {_READY_WAIT:g} s: run `phonedriver daemon stop`, then connect again"
            )
        time.sleep(0.02)


def _join(path: str, binary: Binary, session: str) -> _Connection:
    stream = _listening(path)
    if stream is None:
        _start_daemon(binary, session)
        deadline = time.monotonic() + _READY_WAIT
        while (stream := _listening(path)) is None:
            if time.monotonic() >= deadline:
                raise ServerError(f"the daemon was started and nothing listens at {path}")
            time.sleep(0.02)
    return _Connection(stream)


class Session:
    """One session of the daemon over its socket. Calls run one at a time, as the phone is one shared screen."""

    def __init__(self, binary: Binary, app_scope: str, call_timeout: float) -> None:
        self.id = f"sdk-{os.getpid()}-{secrets.token_hex(4)}"
        self._call_timeout = call_timeout
        self._lock = threading.Lock()
        self._closed = False
        path = socket_path(binary.env)
        timeout = max(call_timeout, _START_TIMEOUT)
        connection = _join(path, binary, self.id)
        greet: Callable[[str], Any] = lambda version: connection.request(
            "hello", {"version": version, "client": "sdk", "progress": False, "session": self.id, "app_scope": app_scope}, timeout
        )
        try:
            try:
                greet(VERSION)
            except _Refused as e:
                if e.error.get("code") != _VERSION_MISMATCH:
                    raise
                installed = _installed_version(binary)
                if installed is None or not _speaks(installed):
                    raise _too_old(installed, e.error)
                try:
                    greet(installed)
                except _Refused as again:
                    if again.error.get("code") != _VERSION_MISMATCH or (again.error.get("data") or {}).get("others", 0) > 0:
                        raise
                    try:
                        connection.request("shutdown", {"session": self.id}, _READY_WAIT)
                    except (_Refused, ServerError):
                        pass
                    connection.hang_up("restarting the daemon")
                    _gone(path)
                    connection = _join(path, binary, self.id)
                    greet(installed)
        except _Refused as e:
            connection.hang_up("the session did not open")
            raise refusal(e.error) from None
        except BaseException:
            connection.hang_up("the session did not open")
            raise
        self._connection = connection

    def request(self, method: str, params: Dict[str, Any]) -> Any:
        with self._lock:
            if self._closed:
                raise ServerError("this phone is closed")
            return self._send(method, params, self._call_timeout)

    def _send(self, method: str, params: Dict[str, Any], timeout: float) -> Any:
        try:
            return self._connection.request(method, {**params, "session": self.id}, timeout)
        except _Refused as e:
            raise refusal(e.error) from None

    def close(self) -> None:
        """Releases the session's leases and hangs up. With a call still running, hanging up alone ends the session."""
        with self._lock:
            if self._closed:
                return
            self._closed = True
            if not self._connection.overdue:
                try:
                    self._send("release", {}, min(self._call_timeout, _RELEASE_TIMEOUT))
                except PhonedriverError:
                    pass
            self._connection.hang_up("this phone is closed")
