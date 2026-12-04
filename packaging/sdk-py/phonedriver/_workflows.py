"""The verbs the binary does itself: the command line each runs, and what is made of what it prints."""

from __future__ import annotations

import json
import os
import re
import subprocess
from typing import Any, Dict, List, Mapping, Optional, Tuple

from ._cli import failure
from ._errors import PhonedriverError, ServerError
from ._results import BugReport, BuildDiff, DevRound, MatrixReply, ReplayReply, StoreShots

Args = Dict[str, Any]
Command = Tuple[List[str], List[str]]
"""Flags, and what goes after `--`."""
Ran = subprocess.CompletedProcess

_AXES = ("locale", "theme", "font", "size", "tz", "clock", "network", "battery", "wifi", "time", "on")


def flag(name: str, value: Any) -> List[str]:
    return [] if value is None else [name, str(value)]


def pairs(name: str, values: Optional[Mapping[str, str]]) -> List[str]:
    return [part for k, v in (values or {}).items() for part in (name, f"{k}={v}")]


def _listed(name: str, values: Optional[List[Any]]) -> List[str]:
    return [name, ",".join(map(str, values))] if values else []


def _set(name: str, value: Any) -> List[str]:
    return [name] if value else []


def _json(printed: str) -> Optional[Dict[str, Any]]:
    whole = printed.strip()
    for text in (whole, whole[whole.rfind("\n") + 1 :]):
        try:
            value = json.loads(text)
        except ValueError:
            continue
        if isinstance(value, dict):
            return value
    return None


def _answered(ran: "Ran[str]") -> Dict[str, Any]:
    if ran.returncode != 0:
        raise failure(ran)
    data = _json(ran.stdout)
    if data is None:
        raise ServerError(f"phonedriver did not answer in JSON: {ran.stdout.strip()[:200]}")
    return data


def _failed(reason: str, data: Dict[str, Any], screen: Optional[str] = None) -> PhonedriverError:
    return PhonedriverError("failed", reason, data=data, screen=screen)


def _count(n: int, what: str) -> str:
    return f"{n} {what}{'' if n == 1 else 's'}"


def _replay_text(d: Dict[str, Any]) -> str:
    # A replay the binary ran for another command may have printed text, which it hands on as `{"replay": text}`.
    if isinstance(d.get("replay"), str) and d.get("steps") is None:
        return str(d["replay"]).rstrip()
    if d.get("path") is not None:
        return f"saved {_count(d.get('steps') or 0, 'step')} to {d['path']}"
    on = f" on {_count(d['devices'], 'device')}" if d.get("devices") else ""
    ran = f"{_count(d.get('steps') or 0, 'step')}{on} in {(d.get('ms') or 0) / 1000:.1f} s"
    if d.get("verified"):
        ran += f", {_count(d['verified'], 'typed text')} verified"
    if d.get("asserted"):
        ran += f", {_count(d['asserted'], 'assertion')} held"
    lines = [f"arrived at {json.dumps(d['arrived'], ensure_ascii=False)} · {ran}" if d.get("arrived") else f"replayed {ran}"]
    lines += [f"  step {a.get('step')}: {a.get('summary')}" for a in d.get("assertions") or []]
    for l in d.get("latency") or []:
        who = f" ({l['as']})" if l.get("as") else ""
        lines.append(f"  step {l.get('step')}{who}: {l.get('ms')} ms of {l.get('within_ms')} ms")
    if d.get("chaos"):
        lines.append(str(d["chaos"]))
    if d.get("env"):
        lines += [str(d["env"].get("pinned")), str(d["env"].get("after"))]
    return "\n".join(lines)


def replay_command(a: Args) -> Command:
    if a.get("save"):
        return ["save", "--json"], [a["file"]]
    built = [
        "replay",
        *flag("--from", a.get("from")),
        *pairs("--var", a.get("vars")),
        *_set("--any-build", a.get("any_build")),
        *flag("--screens", a.get("screens")),
        *pairs("--as", a.get("as")),
        "--json",
    ]
    return built, [a["file"]]


def replay_reply(ran: "Ran[str]") -> ReplayReply:
    data = _answered(ran)
    return ReplayReply(_replay_text(data), data)


def matrix_command(a: Args) -> Command:
    built = [
        "matrix",
        *(part for axis in _AXES for part in _listed(f"--{axis}", a.get(axis))),
        *_set("--text", a.get("text")),
        *_listed("--keep", a.get("keep")),
        *_set("--layout", a.get("layout")),
        *_set("--all", a.get("all")),
        *flag("--out", a.get("out")),
        *pairs("--var", a.get("vars")),
        "--json",
    ]
    return built, [a["file"]]


def matrix_reply(ran: "Ran[str]") -> MatrixReply:
    data = _json(ran.stdout)
    if data is None or "runs" not in data:
        raise failure(ran)
    if ran.returncode != 0:
        why = "; ".join(f"{f['run']}: {f['why']}" for f in data["failed"])
        raise _failed(f"{len(data['failed'])} of {data['runs']} runs failed: {why}", data)
    found = [f"{f['kind']} at step {f['step']}: {f['what']} · {', '.join(f['runs'])}" for f in data.get("findings") or []]
    return MatrixReply("\n".join([f"matrix: {_count(data['runs'], 'run')}, none failed", *found]), data)


def store_shots_command(a: Args) -> Command:
    built = [
        "store-shots",
        "run",
        *_listed("--sizes", a.get("sizes")),
        *_listed("--locales", a.get("locales")),
        *_listed("--on", a.get("on")),
        *flag("--out", a.get("out")),
        *pairs("--var", a.get("vars")),
        "--json",
    ]
    return built, [a["file"]]


def store_shots_reply(ran: "Ran[str]") -> StoreShots:
    data = _json(ran.stdout)
    if data is None or "shots" not in data:
        raise failure(ran)
    if ran.returncode != 0:
        listed = [" ".join(str(f[k]) for k in ("size", "locale", "why") if f.get(k)) for f in data.get("failures") or []]
        why = "; ".join([*listed, *map(str, data.get("broken") or [])])
        raise _failed(f"store-shots did not take every picture at its store size: {why or ran.stderr.strip() or 'see the manifest'}", data)
    return StoreShots("\n".join(f"{s['file']} {s['width']}x{s['height']}" for s in data["shots"]), data)


def diff_builds_command(a: Args) -> Command:
    built = [
        "diff-builds",
        "--old",
        a["old_build"],
        "--new",
        a["new_build"],
        *flag("--runs", a.get("runs")),
        *_listed("--on", a.get("on")),
        *flag("--out", a.get("out")),
        *pairs("--var", a.get("vars")),
    ]
    return built, [a["file"]]


def diff_builds_reply(ran: "Ran[str]", cwd: str) -> BuildDiff:
    # `diff-builds` prints text even with `--json`, and exits 1 both for a difference and for a failure: only the
    # first names its report.
    named = re.search(r"^report: (.+?)\r?$", ran.stdout, re.MULTILINE)
    if named is None:
        raise failure(ran)
    page = os.path.normpath(os.path.join(cwd, named.group(1)))
    with open(os.path.join(os.path.dirname(page), "report.json"), encoding="utf-8") as f:
        data = json.load(f)
    return BuildDiff(ran.stdout.rstrip(), data, ran.returncode != 0, page)


def bug_command(a: Args) -> Command:
    plain = a.get("text") or a.get("md")
    built = [
        "bug",
        *flag("--output", a.get("output")),
        *flag("--last", a.get("last")),
        *_set("--text", a.get("text")),
        *_set("--md", a.get("md")),
        *([] if plain else ["--json"]),
    ]
    return built, []


def bug_reply(ran: "Ran[str]", a: Args) -> BugReport:
    if a.get("text") or a.get("md"):
        if ran.returncode != 0:
            raise failure(ran)
        wrote = re.search(r"^wrote (.+?)\r?$", ran.stderr, re.MULTILINE)
        return BugReport(ran.stdout.rstrip(), {"steps_path": wrote.group(1) if wrote else None})
    data = _answered(ran)
    steps = f"\nsteps: {data.get('steps')} in {data['steps_path']}" if data.get("steps_path") else ""
    return BugReport(f"wrote {data['path']}{steps}", data)


def dev_command(a: Args) -> Command:
    artifact = a["artifact"]
    built = [
        "dev",
        f"./{artifact}" if artifact.startswith("-") else artifact,
        "--path",
        a["path"],
        "--once",
        *pairs("--var", a.get("vars")),
        *flag("--hot-reload", a.get("hot_reload")),
        *flag("--vm-service", a.get("vm_service")),
        *flag("--metro-port", a.get("metro_port")),
        "--json",
    ]
    return built, list(a.get("build") or [])


def _not_arrived(d: Dict[str, Any]) -> str:
    stopped, crashed, silent, broke = (d.get(k) or {} for k in ("stopped", "crashed", "not_responding", "build_failed"))
    why = stopped.get("error") or crashed.get("what") or silent.get("line") or d.get("error") or d.get("refused")
    if why:
        return str(why)
    return f"the build failed (exit {broke['exit']}):\n" + "\n".join(broke["lines"]) if broke else "see data"


def dev_reply(ran: "Ran[str]") -> DevRound:
    data = _json(ran.stdout)
    if data is None or "arrived" not in data:
        raise failure(ran)
    if not data["arrived"] or ran.returncode != 0:
        screen = (data.get("stopped") or {}).get("screen")
        raise _failed(f"the path {data.get('path')} did not arrive: {_not_arrived(data)}", data, screen)
    changed = data.get("changes") or ([data["screen"]] if data.get("screen") else [])
    return DevRound("\n".join([f"arrived on {data['path']}", *changed]), data)
