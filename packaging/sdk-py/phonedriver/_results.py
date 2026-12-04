from __future__ import annotations

import base64
import json
from dataclasses import dataclass
from typing import Any, Dict, List, Optional, Tuple

_ROLE_WORDS = {
    "text_field": "textbox",
    "search_field": "searchbox",
    "secure_field": "password",
    "menu_item": "menuitem",
    "progress_indicator": "progress",
    "web_view": "webview",
    "other": "group",
}
_TEXT_ENTRY = {"textbox", "searchbox", "password"}


@dataclass(frozen=True)
class Bounds:
    x: float
    y: float
    w: float
    h: float


@dataclass(frozen=True)
class Element:
    """One element of a snapshot, as the daemon read it. `ref` (`@e3`) is a target every verb takes."""

    ref: str
    role: str
    label: Optional[str]
    value: Optional[str]
    hint: Optional[str]
    id: Optional[str]
    bounds: Bounds
    state: Tuple[str, ...]
    actions: Tuple[str, ...]
    source: str


class Reply:
    """What a call answered: `text` to read or log, and `data`, the daemon's own object."""

    def __init__(self, text: str, data: Any = None) -> None:
        self.text = text
        self.data = data

    def __contains__(self, text: str) -> bool:
        return text in self.text

    def __str__(self) -> str:
        return self.text


class Snapshot(Reply):
    def __init__(self, text: str, data: Any, elements: List[Element]) -> None:
        super().__init__(text, data)
        self.elements = elements


class Reading(Reply):
    """What `check` read. An element that is shown and has no value has `value` None."""

    shown = True

    def __init__(self, text: str, data: Any, label: str, value: Optional[str]) -> None:
        super().__init__(text, data)
        self.label = label
        self.value = value


class Screenshot(Reply):
    """The screen as a PNG."""

    def __init__(self, text: str, data: Any, png: Optional[bytes], width: int, height: int) -> None:
        super().__init__(text, data)
        self.png = png
        self.width = width
        self.height = height

    def save(self, path: str) -> None:
        if self.png is None:
            raise ValueError("this reply holds no image")
        with open(path, "wb") as f:
            f.write(self.png)


@dataclass(frozen=True)
class Device:
    id: str
    model: str
    os: str
    tier: str
    capabilities: Any
    leased_by: Optional[str]
    lease_idle_s: Optional[int]
    connected: bool


class Devices(Reply):
    def __init__(self, text: str, data: Any, devices: List[Device]) -> None:
        super().__init__(text, data)
        self.devices = devices


@dataclass(frozen=True)
class App:
    name: str
    id: str


class Apps(Reply):
    def __init__(self, text: str, data: Any, apps: List[App]) -> None:
        super().__init__(text, data)
        self.apps = apps


class Logs(Reply):
    def __init__(self, text: str, data: Any, app: Optional[str], output: str, omitted: int, crash: Optional[str]) -> None:
        super().__init__(text, data)
        self.app = app
        self.output = output
        self.omitted = omitted
        self.crash = crash


class ShellReply(Reply):
    """A command that ran in the device's shell. A nonzero `exit` is not an error of the call.

    `stdout` and `stderr` are not the command's raw bytes: ANSI codes, carriage returns and trailing blank lines are
    removed, a line is cut at 300 characters (with `…`), only lines `grep` matches are kept, and `head` (40 by default)
    caps the lines of the two together, standard output first, one of them spent on the `stderr:` mark between them.
    `omitted` counts the lines `head` left out. Pass `head=0` for every line; the 300 character cap stays.
    """

    def __init__(self, text: str, data: Dict[str, Any]) -> None:
        super().__init__(text, data)
        self.exit: int = data["exit"]
        self.stdout: str = data.get("stdout") or ""
        self.stderr: str = data.get("stderr") or ""
        self.timed_out: bool = data["timed_out"]
        self.ms: int = data["ms"]
        self.omitted: int = data["omitted"]


class BatchReply(Reply):
    def __init__(self, text: str, data: Dict[str, Any]) -> None:
        super().__init__(text, data)
        self.steps: List[Dict[str, Any]] = (data or {}).get("steps") or []


@dataclass(frozen=True)
class ForkedDevice:
    id: Optional[str]
    model: Optional[str]
    os: Optional[str]


@dataclass(frozen=True)
class Fork(ForkedDevice):
    of: Optional[str]
    state: Optional[str]
    """`booted` or `off`."""
    leased_by: Optional[str]


def _each(data: Any, key: str) -> List[Dict[str, Any]]:
    return [f for f in (data or {}).get(key) or [] if isinstance(f, dict)]


class Forked(Reply):
    def __init__(self, text: str, data: Dict[str, Any]) -> None:
        super().__init__(text, data)
        data = data or {}
        self.of: Optional[str] = data.get("of")
        """The device that was copied."""
        self.of_model: Optional[str] = data.get("of_model")
        self.forks = [ForkedDevice(f.get("id"), f.get("model"), f.get("os")) for f in _each(data, "forks")]
        self.ms: Optional[int] = data.get("ms")


class Forks(Reply):
    def __init__(self, text: str, data: Dict[str, Any]) -> None:
        super().__init__(text, data)
        self.forks = [
            Fork(f.get("id"), f.get("model"), f.get("os"), f.get("of"), f.get("state"), f.get("leased_by")) for f in _each(data, "forks")
        ]


class Recording(Reply):
    """A recording that began (`path`), or the finished video with its length, size and steps file."""

    def __init__(self, text: str, data: Dict[str, Any]) -> None:
        super().__init__(text, data)
        data = data or {}
        self.path: Optional[str] = data.get("path")
        self.ms: Optional[int] = data.get("ms")
        self.bytes: Optional[int] = data.get("bytes")
        self.frames: Optional[int] = data.get("frames")
        self.width: Optional[int] = data.get("width")
        self.height: Optional[int] = data.get("height")
        self.fps: Optional[int] = data.get("fps")
        self.steps: Optional[int] = data.get("steps")
        """How many steps were done meanwhile."""
        self.steps_path: Optional[str] = data.get("steps_path")
        self.early: Optional[str] = data.get("early")
        """Why the video ended before `stop`, when it did."""


@dataclass(frozen=True)
class Latency:
    """A step with `within_ms`: how long what it waited for took."""

    step: Optional[int]
    as_: Optional[str]
    """The person of a scene, when the step names one."""
    ms: Optional[int]
    within_ms: Optional[int]


class ReplayReply(Reply):
    """What `replay --json` reports: how many steps ran and, one by one, the assertions and the timed (`within_ms`)
    steps. With `save`, `steps` were written to `path` and nothing ran.
    """

    def __init__(self, text: str, data: Dict[str, Any]) -> None:
        super().__init__(text, data)
        data = data or {}
        self.ok: bool = data.get("ok") is not False
        self.steps: int = data.get("steps") or 0
        self.verified: int = data.get("verified") or 0
        self.ms: Optional[int] = data.get("ms")
        self.asserted: int = data.get("asserted") or 0
        self.assertions: List[Dict[str, Any]] = data.get("assertions") or []
        self.latency = [Latency(l.get("step"), l.get("as"), l.get("ms"), l.get("within_ms")) for l in _each(data, "latency")]
        self.arrived: Optional[str] = data.get("arrived")
        """The text the path's last step waited for."""
        self.devices: Optional[int] = data.get("devices")
        """How many devices a scene ran on."""
        self.path: Optional[str] = data.get("path")


class MatrixReply(Reply):
    def __init__(self, text: str, data: Dict[str, Any]) -> None:
        super().__init__(text, data)
        self.runs: int = data["runs"]
        self.failed: List[Dict[str, Any]] = data.get("failed") or []
        self.findings: List[Dict[str, Any]] = data.get("findings") or []


class StoreShots(Reply):
    def __init__(self, text: str, data: Dict[str, Any]) -> None:
        super().__init__(text, data)
        self.shots: List[Dict[str, Any]] = data.get("shots") or []


class BuildDiff(Reply):
    """What `diff_builds` found; `data` is its `report.json`. A difference is an answer, not an error."""

    def __init__(self, text: str, data: Dict[str, Any], differs: bool, report: str) -> None:
        super().__init__(text, data)
        self.differs = differs
        self.differences: List[Dict[str, Any]] = data.get("differences") or []
        self.report = report
        """The report page."""


class BugReport(Reply):
    """A bug report: the page written, or with `md` or `text` the report itself as `text`."""

    def __init__(self, text: str, data: Dict[str, Any]) -> None:
        super().__init__(text, data)
        self.path: Optional[str] = data.get("path")
        self.steps_path: Optional[str] = data.get("steps_path")
        self.steps: Optional[int] = data.get("steps")
        self.calls: Optional[int] = data.get("calls")
        self.crashes: Optional[int] = data.get("crashes")


class DevRound(Reply):
    """A round of `dev` that went down its path."""

    def __init__(self, text: str, data: Dict[str, Any]) -> None:
        super().__init__(text, data)
        self.arrived: bool = data["arrived"]
        self.path: str = data["path"]
        self.changes: List[str] = data.get("changes") or []
        """What changed on the path's screen since `dev` last saw it."""
        self.screen: Optional[str] = data.get("screen")
        """The screen's header, the first time."""


def _flags(raw: Any) -> Tuple[str, ...]:
    return tuple(f.strip().lower() for f in raw.split("|") if f.strip()) if isinstance(raw, str) else ()


def _element(e: Dict[str, Any]) -> Element:
    return Element(
        ref=f"@{e['ref']}",
        role=_ROLE_WORDS.get(e["role"], e["role"]),
        label=e.get("label"),
        value=e.get("value"),
        hint=e.get("hint"),
        id=e.get("id"),
        bounds=Bounds(**{k: e["bounds"][k] for k in ("x", "y", "w", "h")}),
        state=_flags(e.get("state")),
        actions=_flags(e.get("actions")),
        source=e["source"],
    )


def matching(elements: List[Element], query: str) -> List[Element]:
    """The elements a text target names, by the daemon's own rules: label, hint, a field's id and value; else a role word."""
    alternatives = [q.strip() for q in query.split("|") if q.strip()] if "|" in query else []
    queries = [q.lower() for q in (query, *alternatives)]

    def names(e: Element) -> List[str]:
        hints = e.hint.split(" · ") if e.hint else []
        field_id = e.id.split(":id/")[-1] if e.id and e.role in _TEXT_ENTRY else None
        return [n.lower() for n in (e.label, *hints, field_id, e.value) if n]

    named = [[e for e in elements if any(q in n for n in names(e))] for q in queries]
    return [e for e in elements if any(e in found if found else e.role == q for q, found in zip(queries, named))]


def snapshot_of(data: Dict[str, Any], text: Optional[str] = None) -> Snapshot:
    return Snapshot(data.get("text", "") if text is None else text, data, [_element(e) for e in data.get("elements") or []])


def _action_text(data: Dict[str, Any]) -> str:
    head = f"ok {data['summary']}"
    if data.get("verified") is True:
        head += " · verified"
    elif data.get("verified") is False:
        shows = (data.get("unverified") or {}).get("shows")
        head += " · NOT verified" + (f": {shows}" if shows else "")
    if data.get("settled") is False and data.get("settle_ms", 0) > 0:
        head += f" · still animating after {data['settle_ms']}ms"
    lines = [head, *(f"  {row}" for row in data.get("rows") or [])]
    observed = (data.get("observation") or {}).get("text")
    if observed:
        lines.append(observed)
    crashed = data.get("crashed")
    if crashed:
        lines.append(f"{crashed['app']} {'stopped answering' if crashed.get('not_responding') else 'crashed'}: {crashed['what']}")
    return "\n".join(lines)


def text_of(method: str, data: Any) -> str:
    """The text of any answer of the daemon that has no class of its own."""
    if isinstance(data, dict):
        if data.get("observation"):
            if isinstance(data.get("steps"), list):
                lines = [*(f"ok {s['summary']}" for s in data["steps"]), data["observation"].get("text")]
                return "\n".join(l for l in lines if l)
            return _action_text(data)
        if method == "page":
            return f"page \"{data['title']}\" {data['url']}\n{data['text']}"
        if method == "notifications":
            return "\n".join(data["lines"]) or "no notifications"
        if isinstance(data.get("summary"), str):
            return f"ok {data['summary']}"
        if isinstance(data.get("text"), str):
            return str(data["text"])
    return "ok" if data == {} else json.dumps(data, ensure_ascii=False)


def devices_of(data: Any) -> Devices:
    if not isinstance(data, list):
        return Devices(text_of("boot", data), data, [])
    devices = [
        Device(d["id"], d["model"], d["os"], d["tier"], d.get("capabilities"), d.get("leased_by"), d.get("lease_idle_s"), d.get("connected", False))
        for d in data
    ]
    text = "\n".join(f"{d.id}  {d.model}  {d.os}" + (f"  held by {d.leased_by}" if d.leased_by else "") for d in devices)
    return Devices(text, data, devices)


def apps_of(method: str, data: Any) -> Apps:
    if not isinstance(data, list):
        return Apps(text_of(method, data), data, [])
    apps = [App(a["name"], a["id"]) for a in data]
    return Apps("\n".join(f"{a.name}  {a.id}" for a in apps), data, apps)


def logs_of(data: Dict[str, Any]) -> Logs:
    output, crash = data.get("output") or "", data.get("crash")
    text = "\n".join(part for part in (output, f"crash:\n{crash}" if crash else "") if part)
    return Logs(text, data, data.get("app"), output, data.get("omitted", 0), crash)


def shell_of(data: Dict[str, Any]) -> ShellReply:
    ended = f"exit {data['exit']}" + (" (timed out)" if data["timed_out"] else "")
    return ShellReply("\n".join(part for part in (data.get("output"), ended) if part), data)


def screenshot_of(data: Dict[str, Any], text: Optional[str] = None) -> Screenshot:
    line = f"{data.get('width')}x{data.get('height')} at scale {data.get('scale'):g}"
    origin = data.get("origin")
    if origin:
        line += f", top left at screen point {origin['x']:g},{origin['y']:g}: add it to a pixel for `tap x,y`"
    if data.get("marks") is not None:
        line += f", {data['marks']} marked elements"
    if isinstance(data.get("unlabeled"), list):
        line += ", unlabeled: " + (" ".join(f"@{r}" for r in data["unlabeled"]) or "none")
    png = base64.b64decode(data["data_b64"]) if data.get("data_b64") else None
    rest = {k: v for k, v in data.items() if k != "data_b64"}
    return Screenshot(line if text is None else text, rest, png, data.get("width", 0), data.get("height", 0))
