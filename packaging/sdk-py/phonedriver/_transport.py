from __future__ import annotations

import json
import os
import re
import secrets
import threading
import time
from typing import Any, Callable, Dict, List, Mapping, Optional, Set, TypeVar

from ._cli import Binary, cancelled
from ._errors import PhonedriverError, ServerError
from ._generated import ERROR_CLASSES, ERROR_CODES, VersionMismatch
from ._plan import check_same_plan, refuse
from ._socket import Stream, socket_path

VERSION = "0.2.5"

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


def _check_same_stop(method: str, params: Dict[str, Any], connection: "_Connection") -> Optional[PhonedriverError]:
    """What stops a batch with a `check_same` step before it is written, or None: a daemon that did not answer `true`
    to `check_same` in this connection's own `hello`, or a step held to a reading the call does not bind (D1325).
    Nothing is sent in either case, and neither check is a call of its own."""
    steps = params.get("steps") if method == "batch" else None
    if not isinstance(steps, (list, tuple)):
        return None
    first = next((i for i, step in enumerate(steps) if isinstance(step, Mapping) and step.get("kind") == "check_same"), None)
    if first is None:
        return None
    if not connection.check_same:
        return VersionMismatch(
            "version_mismatch",
            f"step {first + 1}: the daemon on this connection is older than this SDK, and keeps no `check_same` step, "
            "so the value it reads could not be held to; no step ran",
            code=_VERSION_MISMATCH,
            hint="Upgrade the phonedriver binary this SDK runs (`bin`, or PHONEDRIVER_BIN), then run `phonedriver daemon "
            "stop` and send this batch again: the next call starts the new daemon.",
        )
    why = check_same_plan(list(steps))
    return None if why is None else refuse(why)


class _Connection:
    def __init__(self, stream: Stream, cancel: Callable[[], bool]) -> None:
        self._stream: Optional[Stream] = stream
        self._cancel = cancel
        self._buffer = bytearray()
        self._next = 1
        self._gone = ServerError("this phone is closed")
        self._busy = False
        self.check_same = False

    @property
    def alive(self) -> bool:
        if self._stream is None:
            return False
        if self._stream.alive():
            return True
        self.hang_up("the daemon closed the connection")
        return False

    def abort(self) -> None:
        """From another thread: ends the call in flight, and the connection with it."""
        stream = self._stream
        if self._busy and stream is not None:
            stream.abort()

    def request(self, method: str, params: Dict[str, Any], timeout: float) -> Any:
        if self._stream is None:
            raise self._gone
        self._busy = True
        try:
            if self._cancel():
                raise cancelled()
            return self._answer(method, params, timeout)
        except (_Refused, PhonedriverError):
            raise
        except BaseException:
            self.hang_up("the call was interrupted")
            raise
        finally:
            self._busy = False

    def _answer(self, method: str, params: Dict[str, Any], timeout: float) -> Any:
        assert self._stream is not None
        ident = self._next
        self._next += 1
        deadline = time.monotonic() + timeout
        line = json.dumps({"jsonrpc": "2.0", "id": ident, "method": method, "params": params}) + "\n"
        try:
            self._stream.send(line.encode("utf-8"), deadline)
            while True:
                answer = self._line(deadline)
                if answer.get("id") != ident:
                    continue
                if "error" in answer:
                    raise _Refused(answer["error"])
                return answer.get("result")
        except TimeoutError:
            # The daemon runs a connection's calls one at a time, and hanging up is how it is told to stop one.
            self.hang_up(f"{method} got no answer in {timeout:g} s; the connection was closed, and the next call opens a new session")
            raise self._gone from None
        except OSError as e:
            self.hang_up(f"lost the daemon: {e.strerror or e}")
            raise self._gone from None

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
            chunk = self._stream.receive(deadline)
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
    ran = binary.run(["expect", "--session", session], _START_TIMEOUT, env)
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


def _join(path: str, binary: Binary, session: str) -> Stream:
    stream = _listening(path)
    if stream is None:
        _start_daemon(binary, session)
        deadline = time.monotonic() + _READY_WAIT
        while (stream := _listening(path)) is None:
            if time.monotonic() >= deadline:
                raise ServerError(f"the daemon was started and nothing listens at {path}")
            time.sleep(0.02)
    return stream


# Shutting a daemon down ends every session it holds. It is shut down only when it says no other client is connected
# and no device is leased by a session still at work, such as a command line's between two of its commands.
def _unused(connection: _Connection, session: str, refused: Dict[str, Any]) -> bool:
    if (refused.get("data") or {}).get("others") != 0:
        return False
    try:
        listed = connection.request("devices", {"session": session}, _START_TIMEOUT)
    except (_Refused, PhonedriverError):
        return False
    return isinstance(listed, list) and not any(d.get("lease_live") for d in listed)


def _new_session() -> str:
    return f"sdk-{os.getpid()}-{secrets.token_hex(4)}"


T = TypeVar("T")


class Session:
    """One session of the daemon over its socket. Calls run one at a time, as the phone is one shared screen.

    It connects at the first call. A call that times out, or a daemon that goes away, ends the connection; the next
    call opens a new session, with the standing orders the old one kept. A call that was sent is never sent again.
    """

    def __init__(self, binary: Binary, app_scope: str, call_timeout: float) -> None:
        self.id = _new_session()
        self.call_timeout = call_timeout
        self._binary = binary
        self._app_scope = app_scope
        self._path = socket_path(binary.env)
        self._lock = threading.Lock()
        self._closed = False
        self._former: Set[str] = set()
        self._orders: List[str] = []
        self._connection: Optional[_Connection] = None
        self._greeting: Optional[_Connection] = None

    def _cancel(self) -> bool:
        return self._binary.cancelled.is_set()

    def follow(self, token: threading.Event) -> None:
        """The calls from here on end when `token` is set and `abort` is called with it."""
        self._binary.cancelled = token

    def abort(self, token: threading.Event) -> None:
        """From another thread: ends the call that follows `token`."""
        token.set()
        if self._binary.cancelled is token:
            for connection in (self._greeting, self._connection):
                if connection is not None:
                    connection.abort()

    def _dial(self, session: str) -> _Connection:
        self._greeting = _Connection(_join(self._path, self._binary, session), self._cancel)
        return self._greeting

    def _greet(self, session: str) -> _Connection:
        timeout = max(self.call_timeout, _START_TIMEOUT)
        connection = self._dial(session)

        def hello(version: str) -> None:
            params = {"version": version, "client": "sdk", "progress": False, "session": session, "app_scope": self._app_scope}
            greeted = connection.request("hello", params, timeout)
            # Only a `true` says the daemon keeps a `check_same` step: this connection's own greeting, not a remembered one.
            connection.check_same = isinstance(greeted, dict) and greeted.get("check_same") is True

        try:
            try:
                hello(VERSION)
            except _Refused as e:
                if e.error.get("code") != _VERSION_MISMATCH:
                    raise
                installed = _installed_version(self._binary)
                if installed is None or not _speaks(installed):
                    raise _too_old(installed, e.error)
                try:
                    hello(installed)
                except _Refused as again:
                    if again.error.get("code") != _VERSION_MISMATCH:
                        raise
                    if not _unused(connection, session, again.error):
                        hint = (
                            "Another client or a live session may be using this daemon, so the SDK left it running. "
                            "When they are done, run `phonedriver daemon stop`, then connect again."
                        )
                        raise _Refused({**again.error, "data": {**(again.error.get("data") or {}), "hint": hint}}) from None
                    try:
                        connection.request("shutdown", {"session": session}, _READY_WAIT)
                    except (_Refused, ServerError):
                        pass
                    connection.hang_up("restarting the daemon")
                    _gone(self._path)
                    connection = self._dial(session)
                    hello(installed)
        except _Refused as e:
            connection.hang_up("the session did not open")
            raise refusal(e.error) from None
        except BaseException:
            connection.hang_up("the session did not open")
            raise
        finally:
            self._greeting = None
        return connection

    def _connected(self) -> _Connection:
        if self._cancel():
            raise cancelled()
        current = self._connection
        if current is not None and current.alive:
            return current
        session = self.id
        if current is not None:
            self._former.add(self.id)
            session = _new_session()
        connection = self._greet(session)
        if self._orders:
            try:
                connection.request("expect", {"set": self._orders, "session": session}, self.call_timeout)
            except _Refused as e:
                connection.hang_up("the session did not open")
                raise refusal(e.error) from None
            except BaseException:
                connection.hang_up("the session did not open")
                raise
        self._connection = connection
        self.id = session
        return connection

    def _held_by_former(self, error: PhonedriverError) -> bool:
        return any(f"leased by session {former}" in error.reason for former in self._former)

    def _released(self, connection: _Connection, deadline: float) -> None:
        """Waits, within the call's time, until no device is leased by a session this phone was hung up on."""
        while self._former:
            try:
                listed = connection.request("devices", {"session": self.id}, max(0.001, min(_START_TIMEOUT, deadline - time.monotonic())))
            except (_Refused, PhonedriverError):
                return
            self._former &= {d.get("leased_by") for d in listed if isinstance(d, dict)} if isinstance(listed, list) else set()
            if not self._former or time.monotonic() >= deadline:
                return
            if self._binary.cancelled.wait(0.1):
                raise cancelled()

    def exclusive(self, timeout: float, work: Callable[[_Connection], T], again: bool = False) -> T:
        """Runs `work` after the calls before it, on a live connection, once the sessions this phone was hung up on
        have let their devices go. Only a refused request (`again`) is sent again: a command that started is never
        run twice."""
        with self._lock:
            if self._closed:
                raise ServerError("this phone is closed")
            deadline = time.monotonic() + timeout
            while True:
                connection = self._connected()
                self._released(connection, deadline)
                try:
                    return work(connection)
                except PhonedriverError as e:
                    # The daemon lets a session's devices go only once the call it was hung up on has ended.
                    if not again or not self._held_by_former(e) or time.monotonic() >= deadline:
                        raise
                    if self._binary.cancelled.wait(0.1):
                        raise cancelled() from None

    def open(self) -> None:
        self.exclusive(self.call_timeout, lambda _: None)

    def request(self, method: str, params: Dict[str, Any], timeout: Optional[float] = None) -> Any:
        limit = self.call_timeout if timeout is None else timeout

        def send(connection: _Connection) -> Any:
            try:
                stop = _check_same_stop(method, params, connection)
                if stop is not None:
                    raise stop
                result = connection.request(method, {**params, "session": self.id}, limit)
            except _Refused as e:
                raise refusal(e.error) from None
            if method == "expect" and isinstance(result, dict) and isinstance(result.get("orders"), list):
                self._orders = result["orders"]
            return result

        return self.exclusive(limit, send, again=True)

    def close(self) -> None:
        """Ends a call running on another thread, its command's processes with it, then releases the session's leases
        and hangs up."""
        stopped = self._lock.locked()
        if stopped:
            self.abort(self._binary.cancelled)
        with self._lock:
            if self._closed:
                return
            self._closed = True
            if stopped:
                self.follow(threading.Event())
            connection = self._connection
            if connection is None:
                return
            if connection.alive:
                try:
                    connection.request("release", {"session": self.id}, min(self.call_timeout, _RELEASE_TIMEOUT))
                except (_Refused, PhonedriverError):
                    pass
            connection.hang_up("this phone is closed")
