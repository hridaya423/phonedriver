import json
import sys
from typing import Callable, Dict

from phonedriver import Phone, PhonedriverError, connect

APP = "dev.phonedriver.testbed"
phone: Phone = connect()
phone.launch(APP, restart=True)

cases: Dict[str, Callable[[], object]] = {
    "not_found": lambda: phone.tap("Nothing like this on screen"),
    "stale_ref": lambda: phone.tap("@e999"),
    "timeout": lambda: phone.wait("A text that never shows", timeout_ms=1500),
    "unknown_key": lambda: phone.press("nonsense"),
    "point_off_screen": lambda: phone.tap("9999,9999"),
    "not_reached": lambda: phone.scroll("down", until="A row that is not there", max=2),
    "no_app": lambda: phone.launch("com.not.installed.app"),
    "invalid_params": lambda: phone.call("tap", {"target": "x", "bogus": 1}),
    "not_as_expected": lambda: phone.check("Dark theme", equals="a value it does not have"),
}


def row(kind: str, run: Callable[[], object]) -> bool:
    try:
        run()
    except PhonedriverError as e:
        ok = e.kind == kind and type(e).__name__ != "PhonedriverError"
        print(json.dumps({"want": kind, "class": type(e).__name__, "kind": e.kind, "code": e.code, "hint": e.hint, "screen": bool(e.screen), "ok": ok}))
        return ok
    print(json.dumps({"want": kind, "class": None, "ok": False}))
    return False


def fresh(tab: str = "") -> None:
    phone.launch(APP, restart=True)
    if tab:
        phone.tap(tab)


good = []
for kind, run in cases.items():
    fresh()
    good.append(row(kind, run))
fresh("text")
good.append(row("secret_field", lambda: phone.type("plain text into a password", into="password")))
fresh()
good.append(row("not_focused", lambda: phone.type("nothing is focused")))
fresh("checkout")
good.append(row("needs_approval", lambda: phone.tap("Place order")))
fresh("text")
secret = "pd-secret-" + "x7q2k9"
seen = []
for attempt in (
    lambda: phone.type(secret, into="no such field", secret=True),
    lambda: phone.set([{"field": "no such field", "value": secret, "secret": True}]),
    lambda: phone.type(secret, into="password", secret=True),
):
    try:
        seen.append(attempt().text)
    except PhonedriverError as e:
        seen.append(repr(vars(e)) + str(e))
leaked = any(secret in text for text in seen)
print(json.dumps({"secret_in_replies_or_exceptions": leaked, "calls": len(seen)}))
good.append(not leaked)
phone.close()

sys.exit(0 if all(good) else 1)
