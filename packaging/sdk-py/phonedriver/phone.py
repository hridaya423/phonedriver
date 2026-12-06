from __future__ import annotations

import json
import os
import subprocess
import tempfile
from contextlib import contextmanager
from typing import Any, Dict, Iterator, List, Mapping, Optional, Sequence, Tuple, Union

from ._cli import Binary, failure
from ._generated import SPECS, Verbs
from ._launcher import default_binary
from ._plan import Context, orders, plan, refuse
from ._results import (
    BatchReply,
    Forked,
    Forks,
    Reading,
    Recording,
    ReplayReply,
    Reply,
    Screenshot,
    apps_of,
    devices_of,
    logs_of,
    matching,
    screenshot_of,
    shell_of,
    snapshot_of,
    text_of,
)
from ._transport import Session, refusal
from ._workflows import (
    Command,
    bug_command,
    bug_reply,
    dev_command,
    dev_reply,
    diff_builds_command,
    diff_builds_reply,
    flag,
    matrix_command,
    matrix_reply,
    pairs,
    replay_command,
    replay_reply,
    store_shots_command,
    store_shots_reply,
)


_CALL_TIMEOUT = 300.0
_LONG_TIMEOUT = 3600.0
_LONG = {"replay", "matrix", "store_shots", "diff_builds", "bug", "dev"}


def _call_timeout(verb: str, given: Optional[float] = None) -> float:
    """The time a verb may take when the call names none: the phone's own, else the default for that verb."""
    if given is not None:
        return given
    return _LONG_TIMEOUT if verb in _LONG else _CALL_TIMEOUT


def _app_scope(listed: str) -> str:
    apps = sorted({a.strip() for a in listed.split(",") if a.strip()})
    return ",".join(apps) if apps or not listed.strip() else listed


class Phone(Verbs):
    """A device, driven by one session of the phonedriver daemon. Its lease ends when `close()` runs or the process dies.

    `Phone(...)` does nothing until its first call or `with`; `connect()` and `with_phone()` connect at once.
    `device` is as `phonedriver devices` names it (default: PHONEDRIVER_DEVICE, else the only one). `bin` is the
    binary, which starts the daemon when none listens (default: PHONEDRIVER_BIN, else `phonedriver` on the path, else the
    one `npx -y phonedriver` downloaded). `env` is added
    to this process's environment, and a value of None removes a variable. `call_timeout` is in seconds and covers
    the commands the SDK runs too (default: 300, and 3600 for `replay`, `matrix`, `store_shots`, `diff_builds`, `bug`
    and `dev`); the verbs that run one take their own `call_timeout`.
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
        merged = {k: v for k, v in {**os.environ, **(env or {})}.items() if v is not None}
        command = [bin] if isinstance(bin, str) else list(bin or [merged.get("PHONEDRIVER_BIN") or default_binary(merged)])
        self._binary = Binary(command, merged, cwd or os.getcwd())
        self.device = device or merged.get("PHONEDRIVER_DEVICE") or None
        self._last_shot: Optional[Tuple[Optional[str], bytes]] = None
        self._call_timeout = call_timeout
        self._daemon = Session(self._binary, _app_scope(merged.get("PHONEDRIVER_APP_SCOPE", "")), _call_timeout("", call_timeout))

    @classmethod
    def connect(cls, device: Optional[str] = None, **options: Any) -> "Phone":
        """Connect to the daemon, starting it if none listens."""
        phone = cls(device, **options)
        phone._daemon.open()
        return phone

    @property
    def session(self) -> str:
        """The name the daemon knows this phone's calls by. A reconnect (after a timeout or a lost daemon) takes a new one."""
        return self._daemon.id

    def call(self, name: str, args: Optional[Dict[str, Any]] = None) -> Reply:
        """A verb by its name with the options as the server's tools name them, or any method of the daemon."""
        args = dict(args or {})
        spec = SPECS.get(name)
        if spec and spec["tool"] == name:
            unknown = next((k for k in args if k != "device" and k not in spec["takes"]), None)
            if unknown is not None:
                raise refuse(f"`{name}` takes no `{unknown}`")
            reply: Reply = self._dispatch(name, args)
            return reply
        if self.device and "device" not in args:
            args["device"] = self.device
        data = self._send(name, args)
        return Reply(text_of(name, data), data)

    def _run(self, verb: str, positional: Dict[str, Any], options: Dict[str, Any]) -> Any:
        return self._dispatch(verb, {k: v for k, v in {**positional, **options}.items() if v is not None})

    def _dispatch(self, verb: str, given: Dict[str, Any]) -> Any:
        args = dict(given)
        own = args.pop("call_timeout", None)
        timeout: float = _call_timeout(verb, self._call_timeout) if own is None else own
        if verb == "replay":
            return self._replayed(args, timeout)
        if verb == "assert_pixels":
            return self._pixels(args, timeout)
        if verb == "matrix":
            return matrix_reply(self._command(matrix_command(args), args, timeout))
        if verb == "store_shots":
            return store_shots_reply(self._command(store_shots_command(args), args, timeout))
        if verb == "diff_builds":
            return diff_builds_reply(self._command(diff_builds_command(args), args, timeout), self._binary.cwd)
        if verb == "bug":
            return bug_reply(self._command(bug_command(args), args, timeout), args)
        if verb == "dev":
            return dev_reply(self._command(dev_command(args), args, timeout))
        if verb == "launch" and (args.get("path") is not None or args.get("vars") is not None):
            return self._along_path(args, timeout)
        if verb == "screenshot" and args.get("compare"):
            return self._compared(args, timeout)
        method = ""
        data: Any = None
        for method, params in plan(verb, args, Context(self._binary.env, self._binary.cwd, self.device)):
            data = self._send(method, params, timeout)
        kind = SPECS[verb]["reply"]
        if kind == "snapshot":
            return snapshot_of(data) if method == "snapshot" else snapshot_of(data, text_of(method, data))
        if kind == "elements":
            return matching(snapshot_of(data).elements, args["find"])
        if kind == "reading":
            read = data["reading"]
            return Reading(text_of(method, data), data, read["label"], read["value"])
        if kind == "screenshot":
            shot = screenshot_of(data)
            if not args.get("marks") and not data.get("origin") and shot.png:
                self._last_shot = (args.get("device") or self.device, shot.png)
            return shot
        if kind == "devices":
            return devices_of(data)
        if kind == "apps":
            return apps_of(method, data)
        if kind == "logs":
            return logs_of(data)
        if kind == "shell":
            return shell_of(data)
        if kind == "batch":
            return BatchReply(text_of(method, data), data)
        if kind == "forked":
            return Forked(text_of(method, data), data)
        if kind == "forks":
            return Forks(text_of(method, data), data)
        if kind == "record":
            return Recording(text_of(method, data), data)
        return Reply(text_of(method, data), data)

    def _send(self, method: str, params: Dict[str, Any], timeout: Optional[float] = None) -> Any:
        data = self._daemon.request(method, params, timeout)
        if isinstance(data, dict):
            screen = (data.get("observation") or {}).get("text")
            if data.get("failed"):
                raise refusal(data["failed"]["error"], {"step": data["failed"]["step"]}, screen)
            if data.get("stopped"):
                raise refusal(data["stopped"]["error"], {"set": data["stopped"].get("set")}, screen)
        return data

    def _command(self, command: Command, a: Dict[str, Any], timeout: float, expect: Optional[List[str]] = None) -> "subprocess.CompletedProcess[str]":
        """Runs the binary in this session, on the call's device, unless its arguments name devices of their own."""
        args, after = command
        named = a.get("device") or (None if a.get("as") or a.get("on") else self.device)
        tail = [part for order in expect or [] for part in ("--expect", order)]
        device = ["--device", named] if named else []
        last = ["--", *after] if after else []

        return self._daemon.exclusive(timeout, lambda _: self._binary.run([*args, *tail, "--session", self.session, *device, *last], timeout))

    def _kept(self, a: Dict[str, Any], timeout: float) -> Optional[List[str]]:
        before, expect = orders(a)
        for method, params in before:
            self._send(method, params, min(timeout, _call_timeout(method, self._call_timeout)))
        return expect

    def _replayed(self, a: Dict[str, Any], timeout: float) -> ReplayReply:
        if a.get("save"):
            other = next((k for k in a if k not in ("file", "save", "device")), None)
            if other is not None:
                raise refuse(f"`save` writes the session's steps to the file and takes no `{other}`")
        expect = None if a.get("save") else self._kept(a, timeout)
        return replay_reply(self._command(replay_command(a), a, timeout, expect))

    def _along_path(self, a: Dict[str, Any], timeout: float) -> Reply:
        built = [
            "launch",
            *flag("--path", a.get("path")),
            *pairs("--var", a.get("vars")),
            *(["--restart"] if a.get("restart") else []),
            *(part for g in a.get("grant") or [] for part in ("--grant", g)),
            *flag("--timeout", a.get("timeout_ms")),
            *(["--no-settle"] if a.get("no_settle") else []),
        ]
        ran = self._command((built, [a["app"]]), a, timeout, self._kept(a, timeout))
        if ran.returncode != 0:
            raise failure(ran)
        return Reply(ran.stdout.rstrip(), ran)

    def _pixels(self, a: Dict[str, Any], timeout: float) -> Reply:
        built = [
            "assert",
            "pixels",
            *flag("--region", a.get("region")),
            *flag("--tolerance", a.get("tolerance")),
            *(["--update"] if a.get("update") else []),
            "--json",
        ]
        ran = self._command((built, [a["baseline"]]), a, timeout)
        if ran.returncode != 0:
            raise failure(ran)
        data = json.loads(ran.stdout)
        return Reply(text_of("assert", data), data)

    def _compared(self, a: Dict[str, Any], timeout: float) -> Screenshot:
        plain = {k: v for k, v in a.items() if k != "compare"}
        if any(plain.get(k) for k in ("marks", "within", "unlabeled", "unexplained")):
            raise refuse("`compare` takes the whole screen, so it goes with no other option")
        last = self._last_shot
        before = last[1] if last and last[0] == (a.get("device") or self.device) else None
        shot: Screenshot = self._dispatch("screenshot", {**plain, "call_timeout": timeout})
        if before is None:
            raise refuse("`compare` needs an earlier screenshot of this device: take one, act, then compare")
        with tempfile.TemporaryDirectory(prefix="phonedriver-sdk-") as folder:
            files = [os.path.join(folder, "before.png"), os.path.join(folder, "after.png")]
            for path, png in zip(files, (before, shot.png or b"")):
                with open(path, "wb") as f:
                    f.write(png)
            ran = self._binary.run(["screenshot", "--compare", *files], timeout)
            if ran.returncode != 0:
                raise failure(ran)
        report = self._send("mask", {"text": ran.stdout.rstrip()}, timeout)["text"]
        return Screenshot(report, shot.data, shot.png, shot.width, shot.height)

    def close(self) -> None:
        """End the session: its lease on the device goes with it."""
        self._daemon.close()

    def __enter__(self) -> "Phone":
        self._daemon.open()
        return self

    def __exit__(self, *_: object) -> None:
        self.close()


def connect(device: Optional[str] = None, **options: Any) -> Phone:
    """Connect to the daemon, starting it if none listens, and return the phone."""
    return Phone.connect(device, **options)


@contextmanager
def with_phone(device: Optional[str] = None, **options: Any) -> Iterator[Phone]:
    """Connect, and always close, so the device is released when the test ends or fails."""
    phone = Phone.connect(device, **options)
    try:
        yield phone
    finally:
        phone.close()
