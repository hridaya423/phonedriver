from __future__ import annotations

import asyncio
import threading
from concurrent.futures import Future, ThreadPoolExecutor
from contextlib import asynccontextmanager
from typing import Any, AsyncIterator, Callable, Dict, Mapping, Optional, Sequence, TypeVar, Union

from ._errors import ServerError
from ._generated import AsyncVerbs
from ._results import Reply
from .phone import Phone

T = TypeVar("T")


class AsyncPhone(AsyncVerbs):
    """`Phone` for asyncio: the same calls and replies, awaited, none of them blocking the event loop.

    Calls run one at a time, in the order they are made, on a thread of this phone's own. Cancelling a call that has
    not started drops it; cancelling a running one hangs up on the daemon or stops the command, and the next call
    opens a new session where the connection was closed. Making one does no I/O: `await connect()`, `async with`,
    `async_phone()` or the first call connects.
    """

    def __init__(
        self,
        device: Optional[str] = None,
        *,
        bin: Union[str, Sequence[str], None] = None,
        env: Optional[Mapping[str, Optional[str]]] = None,
        cwd: Optional[str] = None,
        call_timeout: Optional[float] = None,
    ) -> None:
        self._phone = Phone(device, bin=bin, env=env, cwd=cwd, call_timeout=call_timeout)
        self._thread = ThreadPoolExecutor(max_workers=1, thread_name_prefix="phonedriver")
        self._closing: Optional["Future[None]"] = None

    @property
    def device(self) -> Optional[str]:
        return self._phone.device

    @property
    def session(self) -> str:
        """The name the daemon knows this phone's calls by. A reconnect (after a timeout or a lost daemon) takes a new one."""
        return self._phone.session

    def _submit(self, token: threading.Event, work: Callable[[], T]) -> "Future[T]":
        def run() -> T:
            self._phone._daemon.follow(token)
            return work()

        return self._thread.submit(run)

    async def _job(self, work: Callable[[], T]) -> T:
        if self._closing is not None:
            raise ServerError("this phone is closed")
        token = threading.Event()
        job = self._submit(token, work)
        try:
            return await asyncio.wrap_future(job)
        except asyncio.CancelledError:
            if not job.cancel() and not job.done():
                self._phone._daemon.abort(token)
            raise

    async def _run(self, verb: str, positional: Dict[str, Any], options: Dict[str, Any]) -> Any:
        return await self._job(lambda: self._phone._run(verb, positional, options))

    async def call(self, name: str, args: Optional[Dict[str, Any]] = None) -> Reply:
        """A verb by its name with the options as the server's tools name them, or any method of the daemon."""
        return await self._job(lambda: self._phone.call(name, args))

    async def connect(self) -> "AsyncPhone":
        """Connect to the daemon now, starting it if none listens."""
        await self._job(self._phone._daemon.open)
        return self

    async def close(self) -> None:
        """End the session after the calls made before: its lease on the device goes with it."""
        if self._closing is None:
            self._closing = self._submit(threading.Event(), self._phone.close)
            self._thread.shutdown(wait=False)
        await asyncio.shield(asyncio.wrap_future(self._closing))

    async def __aenter__(self) -> "AsyncPhone":
        try:
            return await self.connect()
        except BaseException:
            await self.close()
            raise

    async def __aexit__(self, *_: object) -> None:
        await self.close()


async def async_connect(device: Optional[str] = None, **options: Any) -> AsyncPhone:
    """Connect to the daemon, starting it if none listens, and return the phone."""
    return await AsyncPhone(device, **options).__aenter__()


@asynccontextmanager
async def async_phone(device: Optional[str] = None, **options: Any) -> AsyncIterator[AsyncPhone]:
    """Connect, and always close, so the device is released when the test ends or fails."""
    async with AsyncPhone(device, **options) as phone:
        yield phone
