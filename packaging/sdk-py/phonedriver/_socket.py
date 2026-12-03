"""The daemon's socket: its path as the binary computes it, and a stream over it with deadlines."""

from __future__ import annotations

import os
import sys
import time
from typing import Mapping

from ._errors import ServerError

# `sun_path` holds 104 bytes on macOS and 108 on Linux, terminator included.
_SUN_PATH_MAX = 100
_U64 = (1 << 64) - 1
_CHUNK = 65536


def _under(base: str, part: str) -> str:
    return f"{base}{part}" if base == "" or base.endswith("/") else f"{base}/{part}"


def socket_path(env: Mapping[str, str] = os.environ) -> str:
    """The daemon's socket, or on Windows its named pipe."""
    if "PHONEDRIVER_SOCKET" in env:
        return env["PHONEDRIVER_SOCKET"]
    own = env.get("PHONEDRIVER_HOME")
    if sys.platform == "win32":
        scope = ""
        if own is not None:
            folded = 0
            for byte in own.encode("utf-8", "replace"):
                folded = (folded * 131 + byte) & _U64
            scope = f"-{folded:x}"
        return rf"\\.\pipe\phonedriver-{env.get('USERNAME', 'user')}{scope}"
    if own is None and "XDG_RUNTIME_DIR" in env:
        return _under(_under(env["XDG_RUNTIME_DIR"], "phonedriver"), "daemon.sock")
    home = own if own is not None else _under(env.get("HOME", env.get("USERPROFILE", ".")), ".phonedriver")
    path = _under(_under(home, "run"), "daemon.sock")
    if len(os.fsencode(path)) <= _SUN_PATH_MAX:
        return path
    hashed = 0xCBF29CE484222325
    for byte in os.fsencode(env.get("USER", "")) + b"\0" + os.fsencode(path):
        hashed = ((hashed ^ byte) * 0x100000001B3) & _U64
    name = f"phonedriver-{hashed:016x}/daemon.sock"
    short = _under(env.get("TMPDIR", "/tmp"), name)
    return short if len(os.fsencode(short)) <= _SUN_PATH_MAX else _under("/tmp", name)


def _left(deadline: float) -> float:
    left = deadline - time.monotonic()
    if left <= 0:
        raise TimeoutError
    return left


if sys.platform == "win32":
    import _winapi

    class Stream:
        def __init__(self, path: str) -> None:
            deadline = time.monotonic() + 5
            while True:
                try:
                    self._handle = _winapi.CreateFile(
                        path,
                        _winapi.GENERIC_READ | _winapi.GENERIC_WRITE,
                        0,
                        _winapi.NULL,
                        _winapi.OPEN_EXISTING,
                        _winapi.FILE_FLAG_OVERLAPPED,
                        _winapi.NULL,
                    )
                    return
                except OSError as e:
                    if e.winerror != _winapi.ERROR_PIPE_BUSY or time.monotonic() > deadline:
                        raise
                    try:
                        _winapi.WaitNamedPipe(path, 100)
                    except OSError:
                        pass

        def _finish(self, operation: "_winapi.Overlapped", started: int, deadline: float) -> int:
            if started == _winapi.ERROR_IO_PENDING:
                milliseconds = max(0, int((deadline - time.monotonic()) * 1000))
                if _winapi.WaitForSingleObject(operation.event, milliseconds) != _winapi.WAIT_OBJECT_0:
                    operation.cancel()
            moved, _ = operation.GetOverlappedResult(True)
            return moved

        def send(self, data: bytes, deadline: float) -> None:
            operation, started = _winapi.WriteFile(self._handle, data, overlapped=True)
            if self._finish(operation, started, deadline) != len(data):
                raise TimeoutError

        def receive(self, deadline: float) -> bytes:
            """Some bytes, or none once the other end is gone."""
            try:
                operation, started = _winapi.ReadFile(self._handle, _CHUNK, overlapped=True)
                if not self._finish(operation, started, deadline):
                    raise TimeoutError
            except BrokenPipeError:
                return b""
            return bytes(operation.getbuffer() or b"")

        def close(self) -> None:
            _winapi.CloseHandle(self._handle)

else:
    import socket
    import stat

    # Decision D105: a socket in a folder another account can write could be that account's listener, which would
    # be sent every request, typed secrets among them.
    def _must_be_private(path: str) -> None:
        folder = os.path.dirname(path) or "."
        meta = os.stat(folder)
        if meta.st_uid != os.geteuid() or stat.S_IMODE(meta.st_mode) & 0o077:
            raise ServerError(
                f"{folder} is not a folder only this user can use (owner {meta.st_uid}, mode "
                f"{stat.S_IMODE(meta.st_mode):o}); the daemon's socket must be in one with mode 0700"
            )

    class Stream:
        def __init__(self, path: str) -> None:
            _must_be_private(path)
            self._socket = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
            try:
                self._socket.connect(path)
            except BaseException:
                self._socket.close()
                raise

        def send(self, data: bytes, deadline: float) -> None:
            self._socket.settimeout(_left(deadline))
            try:
                self._socket.sendall(data)
            except socket.timeout:
                raise TimeoutError from None

        def receive(self, deadline: float) -> bytes:
            """Some bytes, or none once the other end is gone."""
            self._socket.settimeout(_left(deadline))
            try:
                return self._socket.recv(_CHUNK)
            except socket.timeout:
                raise TimeoutError from None
            except ConnectionResetError:
                return b""

        def close(self) -> None:
            self._socket.close()
