"""What each verb sends the daemon. Everything is refused or built here, before anything is sent."""

from __future__ import annotations

import os
import re
from dataclasses import dataclass
from typing import Any, Dict, List, Mapping, Optional, Tuple

from ._generated import InvalidParams

Args = Dict[str, Any]
Call = Tuple[str, Args]

_ASKABLE = ("send", "delete", "install")
_NO_DEVICE = {"devices", "boot", "expect", "fork_list", "fork_rm"}
_ROLES = {
    "textbox": "text_field",
    "searchbox": "search_field",
    "password": "secure_field",
    "menuitem": "menu_item",
    "progress": "progress_indicator",
    "group": "other",
    "webview": "web_view",
}
_ROLE_NAMES = {
    "button", "link", "text", "heading", "switch", "checkbox", "radio", "slider", "image", "list", "cell", "tab", "menu",
    "dialog", "keyboard", "alert", *_ROLES.values(),
}
_NUMBER = re.compile(r"[+-]?(\d+(\.\d*)?|\.\d+)([eE][+-]?\d+)?")
_STEP_KEYS = {
    "tap": ("target", "role", "count", "long", "select", "then"),
    "type": ("text", "into", "mode", "submit", "append", "secret", "then"),
    "swipe": ("direction", "from", "to", "pinch", "distance", "fast"),
    "scroll": ("direction", "in", "until", "max", "collect"),
    "press": ("key",),
    "launch": ("app", "url", "restart", "grant"),
    "wait": ("condition", "vpn", "log", "notification", "human", "app", "timeout_ms"),
    "check": ("target", "equals", "as"),
    "check_same": ("target", "from"),
    "assert": ("that", "target", "text", "equals", "timeout_ms", "jank", "slow_ui", "worst_ms", "mem_mb", "cpu", "threads", "clean", "max_added", "no_secrets"),
    "set": ("fields",),
}


@dataclass(frozen=True)
class Context:
    env: Mapping[str, str]
    cwd: str
    device: Optional[str]


def refuse(reason: str) -> InvalidParams:
    return InvalidParams("invalid_params", reason, code=-32602)


def _compact(params: Args) -> Args:
    return {k: v for k, v in params.items() if v is not None}


def _pick(a: Args, *keys: str) -> Args:
    return _compact({k: a.get(k) for k in keys})


def _string(value: Any, name: str) -> str:
    if not isinstance(value, str):
        raise refuse(f"`{name}` is a string")
    return value


def target(raw: Any) -> Args:
    """A target as the command line reads one: `@e3`, `x,y`, `#id`, or the text an element shows."""
    s = _string(raw, "target")
    body = s[1:] if s.startswith("@") else s
    if re.fullmatch(r"e[0-9]+", body):
        return {"ref": body}
    x, comma, y = s.partition(",")
    if comma and _NUMBER.fullmatch(x.strip()) and _NUMBER.fullmatch(y.strip()):
        return {"point": {"x": _number(x), "y": _number(y)}}
    if re.fullmatch(r"#\S+", s):
        return {"id": s[1:], "text": s}
    return {"text": s}


def _number(text: str) -> float:
    n = float(text)
    return int(n) if n.is_integer() else n


def _maybe_target(raw: Any) -> Optional[Args]:
    return None if raw is None else target(raw)


def _role(word: Any) -> str:
    name = _ROLES.get(_string(word, "role"), word)
    if name not in _ROLE_NAMES:
        raise refuse(f'unknown role "{word}"; use a word from a snapshot line such as button, cell, textbox or switch')
    return str(name)


def _fields(raw: Any) -> List[Args]:
    listed = [{"field": k, "value": v} for k, v in raw.items()] if isinstance(raw, dict) else list(raw)
    out = []
    for f in listed:
        field = target(f.get("field"))
        if "point" in field:
            raise refuse(f"`{f.get('field')}` is a point, and a field is an element named by its text or its ref")
        out.append(_compact({"field": field, "value": f.get("value"), "secret": f.get("secret")}))
    return out


def _tap(a: Args) -> Args:
    aimed = target(a.get("target"))
    if a.get("role") is not None:
        aimed["role"] = _role(a["role"])
    return _compact({"kind": "tap", "target": aimed, **_pick(a, "count", "long", "select")})


def _taps(then: Any) -> List[Args]:
    return [_tap({"target": t}) for t in then or []]


def _type(a: Args) -> Args:
    if a.get("text") == "":
        if a.get("into") is None:
            raise refuse("to clear a field pass `into`: the field to empty")
        return {"kind": "clear", "target": target(a["into"])}
    return _compact(
        {"kind": "type", "text": _string(a.get("text"), "text"), "into": _maybe_target(a.get("into")), **_pick(a, "mode", "submit", "append", "secret")}
    )


def _swipe(a: Args) -> Args:
    to, pinch = a.get("to"), a.get("pinch")
    if to is not None and pinch is None:
        if a.get("from") is None:
            raise refuse("`to` needs `from`: where the drag starts")
        return {"kind": "drag", "from": target(a["from"]), "to": target(to)}
    if pinch is not None and to is None:
        return _compact({"kind": "pinch", "direction": pinch, "at": _maybe_target(a.get("from")), "distance": a.get("distance")})
    if a.get("direction") is None or to is not None:
        raise refuse("pass one of `direction`, `to` or `pinch`")
    return _compact({"kind": "swipe", "direction": a["direction"], "from": _maybe_target(a.get("from")), **_pick(a, "distance", "fast")})


def _scroll(a: Args) -> Args:
    return _compact(
        {"kind": "scroll", "direction": a.get("direction"), "in": _maybe_target(a.get("in")), "until": _maybe_target(a.get("until")), **_pick(a, "max", "collect")}
    )


def _launch(a: Args) -> Args:
    if a.get("url") is not None:
        return _compact({"kind": "open", "url": a["url"], "app": a.get("app")})
    if a.get("app") is None:
        raise refuse("pass app or url")
    return _compact({"kind": "launch", **_pick(a, "app", "grant", "restart")})


def _appears_or_gone(s: str) -> Args:
    return {"gone": target(s[5:])} if s.startswith("gone:") else {"appears": target(s)}


def _condition(s: str, app: Any) -> Args:
    kind, colon, rest = s.partition(":")
    if colon and kind == "vpn":
        return {"vpn": rest}
    if colon and kind in ("log", "notification"):
        return {kind: _compact({"pattern": rest, "app": app})}
    if colon and kind == "request":
        return {"request": rest.strip('"')}
    return {"settled": True} if s == "settled" else _appears_or_gone(s)


def _wait(a: Args) -> Args:
    condition, human = a.get("condition"), a.get("human")
    if human is None and isinstance(condition, str) and condition.startswith("human:"):
        human, condition = condition[6:], None
    if human is not None:
        if any(a.get(k) is not None for k in ("vpn", "log", "notification")):
            raise refuse("`human` goes with `condition` only: the text that ends it")
        what = _string(human, "human").strip()
        if not what:
            raise refuse("`human` needs what the person is to do; nothing was waited for")
        return {"human": _compact({"what": what, "until": None if condition is None else _appears_or_gone(condition)})}
    if sum(a.get(k) is not None for k in ("condition", "vpn", "log", "notification")) != 1:
        raise refuse("give one of `condition`, `vpn`, `log`, `notification` or `human`")
    if condition is not None:
        return _condition(_string(condition, "condition"), None)
    if a.get("vpn") is not None:
        if a["vpn"] not in ("up", "down"):
            raise refuse("`vpn` is `up` or `down`")
        return {"vpn": a["vpn"]}
    kind = "log" if a.get("log") is not None else "notification"
    return _condition(f"{kind}:{a[kind]}", a.get("app"))


def _check(a: Args) -> Args:
    return _compact({"target": target(a.get("target")), **_pick(a, "equals", "as")})


def _check_same(a: Args) -> Args:
    name = _string(a.get("from"), "from")
    if not name.strip():
        raise refuse("`from` is the `as` of an earlier `check` of this batch, and is not empty")
    return {"kind": "check_same", "target": target(a.get("target")), "from": name}


def refused_step(step: int, reason: str) -> str:
    return f"step {step}: {reason}; no step ran"


def check_same_plan(steps: List[Any]) -> Optional[str]:
    """The whole of a batch's `check_same` grammar, as the daemon reads it before its first step (D1325), or None: a
    `from` that names no earlier `check` of the batch with `as`, one that names a later step, a name two checks took,
    and a point target. A batch with no `check_same` step costs one look at each step's kind and nothing else. The
    daemon's own budget of readings per batch is not counted here: that plan costs no step either."""
    if not any(isinstance(step, Mapping) and step.get("kind") == "check_same" for step in steps):
        return None
    named: List[Tuple[str, int]] = []
    for i, step in enumerate(steps):
        name = step.get("as") if isinstance(step, Mapping) and step.get("kind") == "check" else None
        if not isinstance(name, str) or not name:
            continue
        first = next((at for other, at in named if other == name), None)
        if first is not None:
            return refused_step(
                i + 1, f'`as` "{name}" names step {first + 1} of this batch too, and a `check_same` reads one reading'
            )
        named.append((name, i))
    for i, step in enumerate(steps):
        if not isinstance(step, Mapping) or step.get("kind") != "check_same":
            continue
        aimed = step.get("target") if isinstance(step.get("target"), Mapping) else {}
        if "point" in aimed:
            return refused_step(
                i + 1, "a check_same reads an element, so its target is a text, an id or a ref, not a point"
            )
        name = step.get("from")
        if not isinstance(name, str) or not name.strip():
            return refused_step(i + 1, "`from` is the `as` of an earlier `check` of this batch, and is not empty")
        at = next((at for other, at in named if other == name), None)
        if at is None:
            return refused_step(i + 1, f'`from` "{name}" names no earlier `check` of this batch with `as`')
        if at > i:
            return refused_step(
                i + 1,
                f'`from` "{name}" names step {at + 1}, which comes after this one, and a `check_same` reads a step before it',
            )
    return None


def _region(raw: Any) -> Args:
    numbers = [n.strip() for n in _string(raw, "region").split(",")]
    if len(numbers) != 4 or not all(_NUMBER.fullmatch(n) for n in numbers):
        raise refuse(f'`region` is `x,y,width,height` in points, not "{raw}"')
    return dict(zip(("x", "y", "w", "h"), map(_number, numbers)))


def _assert(a: Args) -> Args:
    region = a.get("region")
    return _compact({**a, "target": _maybe_target(a.get("target")), "region": None if region is None else _region(region)})


def _step(step: Any) -> List[Args]:
    if not isinstance(step, Mapping):
        raise refuse("a step is an object with a `tool`")
    a = dict(step)
    tool = a.pop("tool", None)
    if not isinstance(tool, str):
        raise refuse("a step needs `tool`")
    if a.get("device") is not None:
        raise refuse("`device` goes on the batch: every step runs on its device")
    if a.get("autonomous") not in (None, False):
        raise refuse("`autonomous` goes on the batch, not on a step")
    if "expect" in a or "keep" in a:
        raise refuse("`expect` goes on the batch: every step runs under its orders")
    if tool == "assert" and a.get("that") == "pixels":
        raise refuse("`assert` of pixels compares files on this machine: call assert_pixels")
    takes = _STEP_KEYS.get(tool)
    if takes is None:
        raise refuse(f"`{tool}` cannot be a step; use {', '.join(_STEP_KEYS)}")
    unknown = next((k for k in a if k != "autonomous" and k not in takes), None)
    if unknown is not None:
        raise refuse(f"a `{tool}` step takes no `{unknown}`")
    if tool == "tap":
        return [_tap(a), *_taps(a.get("then"))]
    if tool == "type":
        return [_type(a), *_taps(a.get("then"))]
    if tool == "swipe":
        return [_swipe(a)]
    if tool == "scroll":
        return [_scroll(a)]
    if tool == "press":
        return [{"kind": "press", "key": _string(a.get("key"), "key")}]
    if tool == "launch":
        return [_launch(a)]
    if tool == "wait":
        return [_compact({"kind": "wait", "condition": _wait(a), "timeout_ms": a.get("timeout_ms")})]
    if tool == "check":
        return [{"kind": "check", **_check(a)}]
    if tool == "check_same":
        return [_check_same(a)]
    if tool == "assert":
        return [{"kind": "assert", **_assert(a)}]
    return [{"kind": "set", "fields": _fields(a.get("fields"))}]


def _guard_off(env: Mapping[str, str]) -> bool:
    return env.get("PHONEDRIVER_GUARD", "").lower() == "off"


def _approval(a: Args, env: Mapping[str, str]) -> Optional[str]:
    return "autonomous" if a.get("autonomous") is True or _guard_off(env) else None


def _asked(env: Mapping[str, str]) -> Optional[List[str]]:
    words = list(dict.fromkeys(w.strip() for w in env.get("PHONEDRIVER_ASK", "").split(",") if w.strip()))
    bad = next((w for w in words if w not in _ASKABLE), None)
    if bad is not None:
        raise refuse(f'PHONEDRIVER_ASK has "{bad}", which is not a category; use a comma list of {", ".join(_ASKABLE)}')
    return words or None


def orders(a: Args) -> Tuple[List[Call], Optional[List[str]]]:
    """`expect` with `keep` becomes the session's standing orders, set before the call; without it they go with the call."""
    if a.get("expect") is not None and a.get("keep"):
        return [("expect", {"set": a["expect"]})], None
    return [], a.get("expect")


def _acting(a: Args, actions: List[Args], env: Mapping[str, str], batch: bool = False) -> List[Call]:
    before, expect = orders(a)
    common = {"approval": _approval(a, env), "ask": _asked(env), "expect": expect, "timeout_ms": a.get("timeout_ms")}
    if batch or len(actions) > 1:
        if a.get("no_settle"):
            raise refuse("`no_settle` does not apply to a chain of steps")
        return [*before, ("batch", _compact({"steps": actions, **common}))]
    settle = False if a.get("no_settle") else None
    return [*before, ("act", _compact({"action": actions[0], "settle": settle, **common}))]


def _calls(verb: str, a: Args, at: Context) -> List[Call]:
    env = at.env
    if verb == "launch":
        return _acting(a, [{"kind": "launch", **_pick(a, "app", "grant", "restart")}], env)
    if verb == "open":
        return _acting(a, [{"kind": "open", **_pick(a, "url", "app")}], env)
    if verb == "tap":
        return _acting(a, [_tap(a), *_taps(a.get("then"))], env)
    if verb == "type":
        return _acting(a, [_type(a), *_taps(a.get("then"))], env)
    if verb == "set":
        return _acting(a, [{"kind": "set", "fields": _fields(a.get("fields"))}], env)
    if verb == "scroll":
        return _acting(a, [_scroll(a)], env)
    if verb == "swipe":
        return _acting(a, [_swipe(a)], env)
    if verb in ("press", "back"):
        return _acting(a, [{"kind": "press", "key": "back" if verb == "back" else a.get("key")}], env)
    if verb == "clear":
        return _acting(a, [{"kind": "clear", "target": target(a.get("into"))}], env)
    if verb == "batch":
        steps = a.get("steps")
        if not steps:
            raise refuse("a batch needs at least one step")
        return _acting(a, [action for step in steps for action in _step(step)], env, batch=True)
    if verb == "wait":
        return [("wait", _compact({"condition": _wait(a), "timeout_ms": a.get("timeout_ms")}))]
    if verb == "check":
        return [("check", _check(a))]
    if verb.startswith("assert_"):
        return [("assert", _assert({"that": verb[7:].replace("_", "-"), **a}))]
    if verb == "snapshot":
        if a.get("page"):
            return [("page", {})]
        if a.get("notifications"):
            return [("notifications", {})]
        within = a.get("within")
        return [
            (
                "snapshot",
                _compact(
                    {
                        "elements": True,
                        **_pick(a, "diff", "interactive", "max_lines", "pixels", "audit", "source"),
                        "within": None if within is None else within.lstrip("@"),
                        "folder": at.cwd if a.get("source") else None,
                    }
                ),
            )
        ]
    if verb == "find":
        return [("snapshot", {"elements": True})]
    if verb == "screenshot":
        return [("screenshot", _compact({"inline": True, **_pick(a, "marks", "unlabeled", "unexplained"), "within": _maybe_target(a.get("within"))}))]
    if verb == "record":
        path = a.get("path")
        return [("record", _compact({"action": a.get("record"), "path": None if path is None else os.path.join(at.cwd, path), **_pick(a, "fps", "ripples")}))]
    if verb == "mark_shot":
        return [("mark", _pick(a, "name"))]
    if verb == "logs":
        return [("logs", _compact({**_pick(a, "app", "grep", "head", "net", "failed"), "since_s": a.get("since")}))]
    if verb == "shell":
        keys = ("command", "grep", "head", "settle", "secret", "timeout_ms")
        return [("shell", _compact({"streams": True, **_pick(a, *keys), "force": _guard_off(env) or None}))]
    if verb == "apps":
        return [("apps", {})] if a.get("action") is None else [("app", _pick(a, "action", "app", "permissions", "payload"))]
    if verb == "devices":
        return [("devices", {})] if a.get("boot") is None else [("boot", {"name": a["boot"]})]
    if verb == "release":
        return [("release", {})]
    if verb == "rewind":
        return [("checkpoint", {"action": "rewind", "name": a.get("name")})]
    if verb == "files":
        return [("files", _compact({**_pick(a, "push", "pull", "list", "to"), "folder": env.get("PHONEDRIVER_FILES"), "approval": _approval(a, env)}))]
    if verb == "setting":
        params = _pick(a, "find", "value", "values", "open")
        key = a.get("key")
        if a.get("restore"):
            params["restore"] = [] if key is None else [key]
        elif key is not None:
            params["key"] = key
        if a.get("force") or _guard_off(env):
            params["force"] = True
        return [("setting", params)]
    if verb == "where":
        return [("where", {"target": target(a.get("target")), "folder": at.cwd})]
    if verb == "resume":
        return [("resume", _compact({"how": "agent", "approval": _approval(a, env)}))]
    return [(verb, _compact(a))]


def plan(verb: str, args: Args, at: Context) -> List[Call]:
    a = dict(args)
    device = a.pop("device", None) or at.device
    return [(method, params if method in _NO_DEVICE or device is None else {**params, "device": device}) for method, params in _calls(verb, a, at)]
