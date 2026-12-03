from __future__ import annotations

import json
import os
import tempfile
from contextlib import contextmanager
from typing import Any, Dict, Iterator, List, Mapping, Optional, Sequence, Tuple, Union

from ._cli import Binary, failure
from ._generated import SPECS, Verbs
from ._plan import Context, orders, plan, refuse
from ._results import (
    BatchReply,
    Reading,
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

_CLI_TIMEOUT = 3600.0


def _app_scope(listed: str) -> str:
    apps = sorted({a.strip() for a in listed.split(",") if a.strip()})
    return ",".join(apps) if apps or not listed.strip() else listed


def _flag(name: str, value: Any) -> List[str]:
    return [] if value is None else [name, str(value)]


def _pairs(name: str, values: Optional[Mapping[str, str]]) -> List[str]:
    return [part for k, v in (values or {}).items() for part in (name, f"{k}={v}")]


class Phone(Verbs):
    """A device, driven by one session of the phonedriver daemon. Its lease ends when `close()` runs or the process dies.

    `device` is as `phonedriver devices` names it (default: PHONEDRIVER_DEVICE, else the only one). `bin` is the
    binary, which starts the daemon when none listens (default: PHONEDRIVER_BIN, else `phonedriver`). `env` is added
    to this process's environment, and a value of None removes a variable. `call_timeout` is in seconds.
    """

    def __init__(
        self,
        device: Optional[str] = None,
        *,
        bin: Union[str, Sequence[str], None] = None,
        env: Optional[Mapping[str, Optional[str]]] = None,
        cwd: Optional[str] = None,
        call_timeout: float = 300.0,
    ) -> None:
        merged = {k: v for k, v in {**os.environ, **(env or {})}.items() if v is not None}
        command = [bin] if isinstance(bin, str) else list(bin or [merged.get("PHONEDRIVER_BIN", "phonedriver")])
        self._binary = Binary(command, merged, cwd or os.getcwd())
        self.device = device or merged.get("PHONEDRIVER_DEVICE") or None
        self._last_shot: Optional[Tuple[Optional[str], bytes]] = None
        self._daemon = Session(self._binary, _app_scope(merged.get("PHONEDRIVER_APP_SCOPE", "")), call_timeout)

    @classmethod
    def connect(cls, device: Optional[str] = None, **options: Any) -> "Phone":
        """Connect to the daemon, starting it if none listens."""
        return cls(device, **options)

    @property
    def session(self) -> str:
        """The name the daemon knows this phone's calls by."""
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

    def _dispatch(self, verb: str, args: Dict[str, Any]) -> Any:
        if verb == "replay":
            return self._replayed(args)
        if verb == "assert_pixels":
            return self._pixels(args)
        if verb == "launch" and (args.get("path") is not None or args.get("vars") is not None):
            return self._along_path(args)
        if verb == "screenshot" and args.get("compare"):
            return self._compared(args)
        method = ""
        data: Any = None
        for method, params in plan(verb, args, Context(self._binary.env, self._binary.cwd, self.device)):
            data = self._send(method, params)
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
        return Reply(text_of(method, data), data)

    def _send(self, method: str, params: Dict[str, Any]) -> Any:
        data = self._daemon.request(method, params)
        if isinstance(data, dict):
            screen = (data.get("observation") or {}).get("text")
            if data.get("failed"):
                raise refusal(data["failed"]["error"], {"step": data["failed"]["step"]}, screen)
            if data.get("stopped"):
                raise refusal(data["stopped"]["error"], {"set": data["stopped"].get("set")}, screen)
        return data

    def _command(self, args: List[str], value: str, on: Optional[str] = None, expect: Optional[List[str]] = None) -> Reply:
        tail = [part for order in expect or [] for part in ("--expect", order)]
        named = on or self.device
        device = ["--device", named] if named else []
        ran = self._binary.run([*args, *tail, "--session", self.session, *device, "--", value], _CLI_TIMEOUT)
        if ran.returncode != 0:
            raise failure(ran)
        return Reply(ran.stdout.rstrip(), ran)

    def _kept(self, a: Dict[str, Any]) -> Optional[List[str]]:
        before, expect = orders(a)
        for method, params in before:
            self._send(method, params)
        return expect

    def _replayed(self, a: Dict[str, Any]) -> Reply:
        if a.get("save"):
            other = next((k for k in a if k not in ("file", "save", "device")), None)
            if other is not None:
                raise refuse(f"`save` writes the session's steps to the file and takes no `{other}`")
            return self._command(["save"], a["file"], a.get("device"))
        built = [
            "replay",
            *_flag("--from", a.get("from")),
            *_pairs("--var", a.get("vars")),
            *(["--any-build"] if a.get("any_build") else []),
            *_flag("--screens", a.get("screens")),
            *_pairs("--as", a.get("as")),
        ]
        return self._command(built, a["file"], a.get("device"), self._kept(a))

    def _along_path(self, a: Dict[str, Any]) -> Reply:
        built = [
            "launch",
            *_flag("--path", a.get("path")),
            *_pairs("--var", a.get("vars")),
            *(["--restart"] if a.get("restart") else []),
            *(part for g in a.get("grant") or [] for part in ("--grant", g)),
            *_flag("--timeout", a.get("timeout_ms")),
            *(["--no-settle"] if a.get("no_settle") else []),
        ]
        return self._command(built, a["app"], a.get("device"), self._kept(a))

    def _pixels(self, a: Dict[str, Any]) -> Reply:
        tolerance = a.get("tolerance")
        built = [
            "assert",
            "pixels",
            *_flag("--region", a.get("region")),
            *_flag("--tolerance", tolerance),
            *(["--update"] if a.get("update") else []),
            "--json",
        ]
        data = json.loads(self._command(built, a["baseline"]).text)
        return Reply(text_of("assert", data), data)

    def _compared(self, a: Dict[str, Any]) -> Screenshot:
        plain = {k: v for k, v in a.items() if k != "compare"}
        if any(plain.get(k) for k in ("marks", "within", "unlabeled", "unexplained")):
            raise refuse("`compare` takes the whole screen, so it goes with no other option")
        last = self._last_shot
        before = last[1] if last and last[0] == (a.get("device") or self.device) else None
        shot: Screenshot = self._dispatch("screenshot", plain)
        if before is None:
            raise refuse("`compare` needs an earlier screenshot of this device: take one, act, then compare")
        with tempfile.TemporaryDirectory(prefix="phonedriver-sdk-") as folder:
            files = [os.path.join(folder, "before.png"), os.path.join(folder, "after.png")]
            for path, png in zip(files, (before, shot.png or b"")):
                with open(path, "wb") as f:
                    f.write(png)
            ran = self._binary.run(["screenshot", "--compare", *files], _CLI_TIMEOUT)
            if ran.returncode != 0:
                raise failure(ran)
        report = self._send("mask", {"text": ran.stdout.rstrip()})["text"]
        return Screenshot(report, shot.data, shot.png, shot.width, shot.height)

    def close(self) -> None:
        """End the session: its lease on the device goes with it."""
        self._daemon.close()

    def __enter__(self) -> "Phone":
        return self

    def __exit__(self, *_: object) -> None:
        self.close()


def connect(device: Optional[str] = None, **options: Any) -> Phone:
    """Connect to the daemon, starting it if none listens, and return the phone."""
    return Phone(device, **options)


@contextmanager
def with_phone(device: Optional[str] = None, **options: Any) -> Iterator[Phone]:
    """Connect, and always close, so the device is released when the test ends or fails."""
    phone = Phone(device, **options)
    try:
        yield phone
    finally:
        phone.close()
